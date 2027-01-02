//! Images du centre d'aide et du bot (P4-T1e, P5-T15f, SPEC F-KB-1 et F-BOT-15), en base (migrations 0107 et 0143). Une image envoyée attend sa copie, faite par
//! la tâche `jobs::article_images` ; l'original est alors effacé et seule la copie est servie. Le public ne reçoit que les
//! images d'un article en ligne ou du bot en marche ; publier lie les images citées à la version, et la base refuse
//! ensuite de les effacer.

use domain::article::{ArticleBody, ArticleVersion};
use domain::article_image::{ArticleImageFile, ImageCopy, Refusal, cited};
use domain::audit::{AuditTarget, AuditValue};
use domain::authz::CanAddImages;
use domain::{AgentId, ArticleId, ArticleImageId, Timestamp, limits};
use sqlx::{Connection, PgConnection, PgExecutor, PgPool};

use crate::articles::{ArticlesError, record, room};
use crate::bot_live;
use crate::conversation::RepoError;
use crate::service_settings::image_room;

/// Où en est une image, pour son auteur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageState {
    Pending,
    Ready { width: u32, height: u32 },
    Refused(Refusal),
}

/// Images gardées, en attente et refusées comprises.
pub async fn held(db: impl PgExecutor<'_>) -> Result<u32, RepoError> {
    let held: i64 = sqlx::query_scalar("SELECT count(*) FROM article_images").fetch_one(db).await?;
    u32::try_from(held).map_err(|_| RepoError::Corrupt)
}

/// Range une image envoyée (`article_image.added`) ; sa copie suit en tâche de fond. `TooMany` : la place manque ; `TooManyOwn` :
/// celle de cette personne.
pub async fn add(
    conn: &mut PgConnection,
    editor: &CanAddImages,
    file: &ArticleImageFile,
    now: Timestamp,
) -> Result<ArticleImageId, ArticlesError> {
    add_by(conn, editor.agent(), file, now).await
}

/// Comme `add`, pour l'auteur que l'appelant a autorisé.
pub(crate) async fn add_by(
    conn: &mut PgConnection,
    author: AgentId,
    file: &ArticleImageFile,
    now: Timestamp,
) -> Result<ArticleImageId, ArticlesError> {
    put(conn, (author, By::Hand), file, now).await
}

/// Comme `add`, pour une reprise lancée sur le serveur : elle apporte en une fois les images de toute une équipe, donc sans la limite
/// par personne. La place en tout vaut pour elle aussi.
pub(crate) async fn add_imported(
    conn: &mut PgConnection,
    editor: &CanAddImages,
    file: &ArticleImageFile,
    now: Timestamp,
) -> Result<ArticleImageId, ArticlesError> {
    put(conn, (editor.agent(), By::Import), file, now).await
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum By {
    Hand,
    Import,
}

/// Toutes les images de `author`, citées ou non.
async fn sent(tx: &mut PgConnection, author: AgentId) -> Result<i64, ArticlesError> {
    Ok(sqlx::query_scalar("SELECT count(*) FROM article_images WHERE author_id = $1::uuid")
        .bind(author.as_uuid().to_string())
        .fetch_one(tx)
        .await?)
}

/// Images de `author` qui ne sont ni dans un article (version ou copie de travail) ni dans le bot (version, changement en attente ou
/// geste annulable) : captures des réponses types, et envois sans suite, effacés par `purge_unused`.
async fn loose(tx: &mut PgConnection, author: AgentId) -> Result<i64, ArticlesError> {
    Ok(sqlx::query_scalar(
        r#"WITH cited AS MATERIALIZED (
             SELECT found[1] AS id FROM articles, regexp_matches(body_md, '/media/([0-9a-f-]{36})', 'g') AS found
             UNION SELECT found[1]
             FROM (SELECT plan FROM bot_draft UNION ALL SELECT previous FROM bot_draft_ops) AS p (plan),
                  regexp_matches(p.plan, '"image": "([0-9a-f-]{36})"', 'g') AS found)
           SELECT count(*) FROM article_images i WHERE author_id = $1::uuid
             AND NOT EXISTS (SELECT 1 FROM article_version_images v WHERE v.image_id = i.id)
             AND NOT EXISTS (SELECT 1 FROM bot_version_images v WHERE v.image_id = i.id)
             AND NOT EXISTS (SELECT 1 FROM cited WHERE cited.id = i.id::text)"#,
    )
    .bind(author.as_uuid().to_string())
    .fetch_one(tx)
    .await?)
}

async fn put(
    conn: &mut PgConnection,
    (author, by): (AgentId, By),
    file: &ArticleImageFile,
    now: Timestamp,
) -> Result<ArticleImageId, ArticlesError> {
    let mut tx = conn.begin().await?;
    let (limit, _) = image_room(&mut *tx).await.map_err(|error| match error {
        RepoError::Database { sqlstate } => ArticlesError::Database { code: sqlstate },
        _ => ArticlesError::Corrupt,
    })?;
    let total = usize::try_from(limit.total()).map_err(|_| ArticlesError::Corrupt)?;
    room(&mut tx, "SELECT count(*) FROM article_images", total).await?;
    let own_max = i64::from(limit.per_person());
    // Chercher les citations relit tous les articles : seulement pour qui a déjà envoyé assez d'images.
    if by == By::Hand && sent(&mut tx, author).await? >= own_max && loose(&mut tx, author).await? >= own_max {
        return Err(ArticlesError::TooManyOwn);
    }
    // Une image en attente compte pour sa plus grande copie possible : la copie ne fera jamais dépasser la borne.
    let fits: bool = sqlx::query_scalar(
        "SELECT coalesce(sum(CASE WHEN state = 'pending' THEN greatest(octet_length(source), $2)
                                  ELSE coalesce(octet_length(png), 0) END), 0) + greatest($1, $2) <= $3
         FROM article_images",
    )
    .bind(i64::try_from(file.as_bytes().len()).unwrap_or(i64::MAX))
    .bind(i64::try_from(limits::ARTICLE_IMAGE_COPY_MAX_BYTES).unwrap_or(i64::MAX))
    .bind(limits::ARTICLE_IMAGES_STORED_MAX_BYTES)
    .fetch_one(&mut *tx)
    .await?;
    if !fits {
        return Err(ArticlesError::TooMany);
    }
    let id: String = sqlx::query_scalar(
        "INSERT INTO article_images (source, author_id, created_at)
         VALUES ($1, $2::uuid, 'epoch'::timestamptz + $3 * interval '1 microsecond') RETURNING id::text",
    )
    .bind(file.as_bytes())
    .bind(author.as_uuid().to_string())
    .bind(now.as_unix_micros())
    .fetch_one(&mut *tx)
    .await?;
    let id = ArticleImageId::parse(&id)?;
    let detail = ("bytes", AuditValue::Int(i64::try_from(file.as_bytes().len()).unwrap_or(i64::MAX)));
    let target = AuditTarget::new("article_image", id.as_uuid());
    record(&mut tx, author, "article_image.added", Some(target), Some(detail)).await?;
    tx.commit().await?;
    Ok(id)
}

/// État, largeur, hauteur, raison du refus.
type StateRow = (String, Option<i32>, Option<i32>, Option<String>);

/// `None` : image inconnue ou effacée.
pub async fn state(
    conn: &mut PgConnection,
    _editor: &CanAddImages,
    id: ArticleImageId,
) -> Result<Option<ImageState>, ArticlesError> {
    let row: Option<StateRow> =
        sqlx::query_as("SELECT state::text, width, height, refusal::text FROM article_images WHERE id = $1::uuid")
            .bind(id.as_uuid().to_string())
            .fetch_optional(conn)
            .await?;
    let Some((state, width, height, refusal)) = row else { return Ok(None) };
    let side = |n: Option<i32>| n.and_then(|n| u32::try_from(n).ok()).ok_or(ArticlesError::Corrupt);
    Ok(Some(match state.as_str() {
        "pending" => ImageState::Pending,
        "ready" => ImageState::Ready { width: side(width)?, height: side(height)? },
        _ => ImageState::Refused(refusal.as_deref().and_then(Refusal::parse).ok_or(ArticlesError::Corrupt)?),
    }))
}

/// La copie PNG, pour l'aperçu d'un brouillon ; `None` tant qu'elle n'est pas prête.
pub async fn for_editor(
    conn: &mut PgConnection,
    _editor: &CanAddImages,
    id: ArticleImageId,
) -> Result<Option<Vec<u8>>, ArticlesError> {
    let png: Option<Option<Vec<u8>>> = sqlx::query_scalar("SELECT png FROM article_images WHERE id = $1::uuid")
        .bind(id.as_uuid().to_string())
        .fetch_optional(conn)
        .await?;
    Ok(png.flatten())
}

/// Ce que ce serveur montre au public, d'après sa configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Open {
    /// Le centre d'aide.
    pub help: bool,
    /// Le bot rangé en base (pas le bot d'exemple).
    pub bot: bool,
}

/// Le public voit-il cette image ? Seulement si un article en ligne, dans sa période de validité à `now`, ou la version
/// du bot en marche la montre : dépublier l'article ou arrêter le bot la cache. La copie n'est pas lue.
pub async fn is_public(
    conn: &mut PgConnection,
    id: ArticleImageId,
    open: Open,
    now: Timestamp,
) -> Result<bool, ArticlesError> {
    Ok(public(conn, id, open, now, false).await?.is_some())
}

/// La copie PNG, pour le public, sous la même règle que [`is_public`].
pub async fn for_public(
    conn: &mut PgConnection,
    id: ArticleImageId,
    open: Open,
    now: Timestamp,
) -> Result<Option<Vec<u8>>, ArticlesError> {
    Ok(public(conn, id, open, now, true).await?.flatten())
}

async fn public(
    conn: &mut PgConnection,
    id: ArticleImageId,
    open: Open,
    now: Timestamp,
    read: bool,
) -> Result<Option<Option<Vec<u8>>>, ArticlesError> {
    let running = if open.bot { bot_live::pointer(conn).await? } else { None };
    Ok(sqlx::query_scalar(
        "SELECT CASE WHEN $3 THEN png END FROM article_images i WHERE id = $1::uuid AND png IS NOT NULL AND ($4 AND EXISTS (
           SELECT 1 FROM article_version_images l JOIN articles a ON a.id = l.article_id AND a.live_version = l.number
             JOIN article_versions v ON v.article_id = l.article_id AND v.number = l.number
           WHERE l.image_id = i.id
             AND (v.valid_from IS NULL OR v.valid_from <= 'epoch'::timestamptz + $2 * interval '1 microsecond')
             AND (v.valid_until IS NULL OR v.valid_until > 'epoch'::timestamptz + $2 * interval '1 microsecond'))
           OR EXISTS (SELECT 1 FROM bot_version_images b WHERE b.image_id = i.id AND b.version = $5))",
    )
    .bind(id.as_uuid().to_string())
    .bind(now.as_unix_micros())
    .bind(read)
    .bind(open.help)
    .bind(running.map(|bot| bot.version()))
    .fetch_optional(conn)
    .await?)
}

/// Lie à une version qui vient d'être écrite les images que cite son texte ; toutes doivent être prêtes (`Image`).
pub(crate) async fn link(
    tx: &mut PgConnection,
    (id, version): (ArticleId, ArticleVersion),
    body: &str,
) -> Result<(), ArticlesError> {
    let body = ArticleBody::parse(body).map_err(|_| ArticlesError::Corrupt)?;
    let images = cited(&body).map_err(ArticlesError::Refused)?;
    let linked = sqlx::query(
        "INSERT INTO article_version_images (article_id, number, image_id)
         SELECT $1::uuid, $2, id FROM article_images WHERE id = ANY($3::text[]::uuid[]) AND state = 'ready'",
    )
    .bind(id.as_uuid().to_string())
    .bind(version.get())
    .bind(images.iter().map(|image| image.as_uuid().to_string()).collect::<Vec<_>>())
    .execute(tx)
    .await?;
    if usize::try_from(linked.rows_affected()) == Ok(images.len()) { Ok(()) } else { Err(ArticlesError::Image) }
}

/// Efface au plus `ARTICLE_IMAGE_PURGE_BATCH_MAX` images que rien ne cite (version ou copie de travail d'un
/// article ; réponse type ; version du bot, ses changements en attente ou un geste encore annulable), `ARTICLE_IMAGE_UNUSED_AFTER` après leur envoi ; rend leur nombre. Une image publiée au même moment fait échouer le
/// passage (clé étrangère) : rien n'est effacé, le suivant ne la voit plus. Un brouillon enregistré au même moment peut
/// perdre son image : la publication le verra.
pub async fn purge_unused(pool: &PgPool, now: Timestamp) -> Result<u64, RepoError> {
    let before = now.checked_sub(limits::ARTICLE_IMAGE_UNUSED_AFTER).map_err(|_| RepoError::Corrupt)?;
    let done = sqlx::query(
        r#"WITH bot AS MATERIALIZED (
           SELECT DISTINCT cited[1] AS id
           FROM (SELECT plan FROM bot_draft UNION ALL SELECT previous FROM bot_draft_ops) AS p (plan),
                regexp_matches(p.plan, '"image": "([0-9a-f-]{36})"', 'g') AS cited)
         DELETE FROM article_images WHERE id IN (
           SELECT id FROM article_images i
           WHERE created_at <= 'epoch'::timestamptz + $1 * interval '1 microsecond'
             AND NOT EXISTS (SELECT 1 FROM article_version_images v WHERE v.image_id = i.id)
             AND NOT EXISTS (SELECT 1 FROM bot_version_images v WHERE v.image_id = i.id)
             AND NOT EXISTS (SELECT 1 FROM response_images r WHERE r.image_id = i.id)
             AND NOT EXISTS (SELECT 1 FROM bot WHERE bot.id = i.id::text)
             AND NOT EXISTS (SELECT 1 FROM articles a WHERE strpos(a.body_md, '/media/' || i.id::text) > 0)
           ORDER BY id LIMIT $2 FOR UPDATE SKIP LOCKED)"#,
    )
    .bind(before.as_unix_micros())
    .bind(i64::from(limits::ARTICLE_IMAGE_PURGE_BATCH_MAX))
    .execute(pool)
    .await?;
    Ok(done.rows_affected())
}

/// File des copies : au plus `RENDER_BATCH_MAX` images en attente, les moins essayées puis les plus anciennes d'abord.
pub async fn pending(pool: &PgPool) -> Result<Vec<ArticleImageId>, RepoError> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id::text FROM article_images WHERE state = 'pending' ORDER BY attempts, id LIMIT $1",
    )
    .bind(i64::from(limits::RENDER_BATCH_MAX))
    .fetch_all(pool)
    .await?;
    ids.iter().map(|id| ArticleImageId::parse(id).map_err(|_| RepoError::Corrupt)).collect()
}

/// L'original d'une image encore en attente.
pub async fn source(pool: &PgPool, id: ArticleImageId) -> Result<Option<Vec<u8>>, RepoError> {
    let source: Option<Option<Vec<u8>>> = sqlx::query_scalar("SELECT source FROM article_images WHERE id = $1::uuid")
        .bind(id.as_uuid().to_string())
        .fetch_optional(pool)
        .await?;
    Ok(source.flatten())
}

/// Suite définitive d'une image en attente : sa copie, ou la raison du refus. L'original est effacé.
pub async fn settle(
    pool: &PgPool,
    id: ArticleImageId,
    outcome: &Result<ImageCopy, Refusal>,
    now: Timestamp,
) -> Result<(), RepoError> {
    let copy = outcome.as_ref().ok();
    let side = |n: u32| i32::try_from(n).map_err(|_| RepoError::Corrupt);
    let (width, height) = copy.map(ImageCopy::size).map_or((None, None), |(w, h)| (Some(w), Some(h)));
    sqlx::query(
        "UPDATE article_images SET state = CASE WHEN $2::bytea IS NULL THEN 'refused' ELSE 'ready' END::article_image_state,
                source = NULL, png = $2, width = $3, height = $4, refusal = $5::article_image_refusal,
                settled_at = 'epoch'::timestamptz + $6 * interval '1 microsecond'
         WHERE id = $1::uuid AND state = 'pending'",
    )
    .bind(id.as_uuid().to_string())
    .bind(copy.map(ImageCopy::png))
    .bind(width.map(side).transpose()?)
    .bind(height.map(side).transpose()?)
    .bind(outcome.as_ref().err().map(|refusal| refusal.as_str()))
    .bind(now.as_unix_micros())
    .execute(pool)
    .await?;
    Ok(())
}

/// Requête prise par le service sans réponse : un essai de plus, refusée à `RENDER_MAX_ATTEMPTS`.
pub async fn note_attempt(pool: &PgPool, id: ArticleImageId, now: Timestamp) -> Result<(), RepoError> {
    let attempts: Option<i16> = sqlx::query_scalar(
        "UPDATE article_images SET attempts = attempts + 1 WHERE id = $1::uuid AND state = 'pending' RETURNING attempts",
    )
    .bind(id.as_uuid().to_string())
    .fetch_optional(pool)
    .await?;
    if attempts.is_some_and(|n| n >= limits::RENDER_MAX_ATTEMPTS) {
        settle(pool, id, &Err(Refusal::Unreadable), now).await?;
    }
    Ok(())
}
