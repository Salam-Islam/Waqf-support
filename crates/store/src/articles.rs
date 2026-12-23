//! Articles du centre d'aide (P4-T1b, SPEC F-KB-2 et F-KB-4) : copie de travail par langue, versions publiées en ajout
//! seul (la base refuse à `app_rw` de les modifier ou de les supprimer). Écrire exige `CanEditHelpCenter` (D13), publier,
//! dépublier, archiver ou créer une collection `CanPublishHelpCenter` (D14). Chaque geste part de la révision lue : si
//! elle n'est plus la dernière, il est refusé sans rien écraser ; il est décidé par `domain::article`, puis écrit et
//! audité dans la même transaction.
//!
//! Un geste public (D14) relit sous verrou le compte et le droit de son auteur : un compte désactivé ou un droit retiré
//! pendant que la page était ouverte ne publie plus. Un brouillon (D13) ne le fait pas, comme `store::responses` : la
//! session est relue à chaque requête, et rien n'atteint le public sans un geste D14.

use domain::article::{
    ArticleBody, ArticleError, ArticleSlug, ArticleState, ArticleText, ArticleTitle, ArticleVersion, EditStep,
    PublishStep, may_cite,
};
use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditError, AuditTarget, AuditValue};
use domain::authz::{CanEditHelpCenter, CanPublishHelpCenter};
use domain::rights::{Access, Right, active_extras};
use domain::{AgentId, ArticleId, CollectionId, IdError, Locale, Role, Timestamp, Version, limits};
use sqlx::{Connection, PgConnection};

use crate::agents;
use crate::audit;

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ArticlesError {
    #[error("article inconnu")]
    UnknownArticle,
    #[error("collection inconnue")]
    UnknownCollection,
    /// La révision lue n'est plus la dernière : rien n'est écrasé.
    #[error("révision périmée")]
    Conflict,
    #[error("adresse déjà prise dans cette langue")]
    SlugTaken,
    #[error("article déjà écrit dans cette langue")]
    LanguageTaken,
    /// Une borne de `domain::limits` est atteinte : langues, collections, articles ou versions.
    #[error("trop de langues, de collections, d'articles ou de versions")]
    TooMany,
    /// Compte désactivé ou droit de publier retiré depuis l'ouverture de la page.
    #[error("droit de publier perdu")]
    Denied,
    /// Version de l'original absente pour une traduction, donnée pour un original, ou ni la dernière ni celle déjà citée.
    #[error("version de l'original invalide")]
    Source,
    #[error("geste refusé : {0}")]
    Refused(ArticleError),
    /// L'article est verrouillé par une autre écriture au-delà du délai d'attente.
    #[error("article occupé")]
    Busy,
    #[error("journal d'audit indisponible")]
    Audit,
    /// Une valeur lue en base ne passe pas le domaine.
    #[error("article illisible en base")]
    Corrupt,
    /// Seul le code SQLSTATE est gardé : le détail de PostgreSQL peut citer une valeur.
    #[error("erreur de base de données (SQLSTATE {code:?})")]
    Database { code: Option<String> },
}

impl From<sqlx::Error> for ArticlesError {
    fn from(error: sqlx::Error) -> Self {
        if matches!(error, sqlx::Error::ColumnDecode { .. } | sqlx::Error::Decode(_)) {
            return Self::Corrupt;
        }
        let database = error.as_database_error();
        match database.and_then(|e| e.constraint()) {
            Some("articles_locale_slug_key" | "kb_collections_slug_key") => return Self::SlugTaken,
            Some("articles_translation_group_locale_key") => return Self::LanguageTaken,
            Some("articles_collection_id_fkey") => return Self::UnknownCollection,
            _ => {}
        }
        match database.and_then(|e| e.code()).map(|code| code.into_owned()) {
            Some(code) if code == "55P03" => Self::Busy,
            code => Self::Database { code },
        }
    }
}

impl From<IdError> for ArticlesError {
    fn from(_: IdError) -> Self {
        Self::Corrupt
    }
}

/// Un article et sa copie de travail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Article {
    pub id: ArticleId,
    pub collection: CollectionId,
    pub locale: Locale,
    pub slug: ArticleSlug,
    pub text: ArticleText,
    pub link: Link,
    pub state: ArticleState,
    /// À rendre avec le geste suivant (`expected`).
    pub revision: Version,
    /// Dernière personne qui a écrit le texte.
    pub author: AgentId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Original,
    /// Traduit la version `source` de l'original `of`.
    Translation {
        of: ArticleId,
        source: ArticleVersion,
        freshness: Freshness,
    },
}

/// Où en est la copie de travail d'une traduction ; déduit à la lecture, jamais écrit (ADR 0022).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    UpToDate,
    /// À mettre à jour : la dernière version publiée de l'original n'a plus le texte traduit.
    Late,
    /// L'original n'est plus visible (dépublié ou archivé) ; la traduction, elle, reste en ligne : à une personne de voir.
    OriginalWithdrawn,
}

/// Une version publiée, telle que figée.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Published {
    pub text: ArticleText,
    pub source: Option<ArticleVersion>,
    pub author: AgentId,
    /// Qui a publié, si ce n'est pas l'auteur du texte.
    pub reviewed_by: Option<AgentId>,
}

fn text(title: &str, body: &str) -> Result<ArticleText, ArticlesError> {
    let parsed = ArticleTitle::parse(title).ok().zip(ArticleBody::parse(body).ok());
    // Une forme que le domaine corrigerait (espaces de bord, `\r\n`) est une ligne abîmée.
    let same = parsed.filter(|(t, b)| t.as_str() == title && b.as_str() == body);
    same.map(|(title, body)| ArticleText { title, body }).ok_or(ArticlesError::Corrupt)
}

fn number(n: Option<i64>) -> Result<Option<ArticleVersion>, ArticlesError> {
    n.map(ArticleVersion::new).transpose().map_err(|_| ArticlesError::Corrupt)
}

fn stored_revision(n: i64) -> Result<Version, ArticlesError> {
    u64::try_from(n).ok().and_then(|n| Version::new(n).ok()).ok_or(ArticlesError::Corrupt)
}

fn state(status: &str, live: Option<i64>) -> Result<ArticleState, ArticlesError> {
    ArticleState::from_parts(status, number(live)?).map_err(|_| ArticlesError::Corrupt)
}

async fn record(
    tx: &mut PgConnection,
    agent: AgentId,
    action: &'static str,
    target: Result<AuditTarget, AuditError>,
    detail: Option<(&'static str, AuditValue)>,
) -> Result<(), ArticlesError> {
    let entry = || {
        let mut details = AuditDetails::new();
        if let Some((key, value)) = detail {
            details.insert(AuditCode::from_static(key)?, value)?;
        }
        Ok(AuditEntry {
            actor: AuditActor::Agent(agent),
            action: AuditCode::from_static(action)?,
            target: Some(target?),
            ip_hash: None,
            details,
        })
    };
    let entry = entry().map_err(|_: AuditError| ArticlesError::Audit)?;
    audit::append(tx, &entry).await.map(|_| ()).map_err(|_| ArticlesError::Audit)
}

/// Verrou des créations (collections, articles) : les bornes tiennent aussi quand deux personnes créent en même temps.
const CREATE_LOCK: i64 = 0x7773_5f6b_6200; // « ws_kb »

/// Prend le verrou des créations et compte les lignes déjà là ; `TooMany` à `max`.
async fn room(tx: &mut PgConnection, count: &'static str, max: usize) -> Result<(), ArticlesError> {
    sqlx::query("SET LOCAL lock_timeout = '2s'").execute(&mut *tx).await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(CREATE_LOCK).execute(&mut *tx).await?;
    let found: i64 = sqlx::query_scalar(count).fetch_one(tx).await?;
    if usize::try_from(found).is_ok_and(|n| n < max) { Ok(()) } else { Err(ArticlesError::TooMany) }
}

/// L'auteur est encore un compte actif qui peut publier (D14). Sa ligne reste verrouillée en partage jusqu'au COMMIT :
/// une désactivation ou un retrait de droit (`store::team` verrouille la même ligne) attend, ou est déjà vu ici.
async fn still_publisher(
    tx: &mut PgConnection,
    publisher: &CanPublishHelpCenter,
    now: Timestamp,
) -> Result<(), ArticlesError> {
    sqlx::query("SET LOCAL lock_timeout = '2s'").execute(&mut *tx).await?;
    let role: Option<String> =
        sqlx::query_scalar("SELECT role::text FROM agents WHERE id = $1::uuid AND disabled_at IS NULL FOR SHARE")
            .bind(publisher.agent().to_string())
            .fetch_optional(&mut *tx)
            .await?;
    let role = Role::parse(&role.ok_or(ArticlesError::Denied)?).ok_or(ArticlesError::Corrupt)?;
    let grants = agents::grants(tx, publisher.agent()).await.map_err(|_| ArticlesError::Corrupt)?;
    let access = Access::new(role, active_extras(&grants, now)).map_err(|_| ArticlesError::Denied)?;
    if access.allows(Right::PublishHelpCenter) { Ok(()) } else { Err(ArticlesError::Denied) }
}

/// Crée une collection (`kb_collection.created`), titre en une langue au moins. Son titre n'est pas relu : d'où D14.
pub async fn create_collection(
    conn: &mut PgConnection,
    publisher: &CanPublishHelpCenter,
    slug: &ArticleSlug,
    titles: &[(Locale, ArticleTitle)],
    now: Timestamp,
) -> Result<CollectionId, ArticlesError> {
    if titles.len() > limits::ARTICLE_LANGUAGES_MAX {
        return Err(ArticlesError::TooMany);
    }
    if titles.is_empty() {
        return Err(ArticlesError::Refused(ArticleError::Title));
    }
    let titles: serde_json::Map<String, serde_json::Value> =
        titles.iter().map(|(lang, title)| (lang.as_str().to_owned(), title.as_str().into())).collect();
    let mut tx = conn.begin().await?;
    still_publisher(&mut tx, publisher, now).await?;
    room(&mut tx, "SELECT count(*) FROM kb_collections", limits::KB_COLLECTIONS_MAX).await?;
    let id: String =
        sqlx::query_scalar("INSERT INTO kb_collections (slug, titles) VALUES ($1, $2::jsonb) RETURNING id::text")
            .bind(slug.as_str())
            .bind(serde_json::Value::Object(titles).to_string())
            .fetch_one(&mut *tx)
            .await?;
    let id = CollectionId::parse(&id)?;
    record(&mut tx, publisher.agent(), "kb_collection.created", AuditTarget::new("kb_collection", id.as_uuid()), None)
        .await?;
    tx.commit().await?;
    Ok(id)
}

/// Où va un nouvel article : un original dans une collection, ou la traduction d'un original déjà publié une fois.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Original(CollectionId),
    Translation { of: ArticleId, source: ArticleVersion },
}

pub struct NewArticle {
    pub place: Place,
    pub locale: Locale,
    pub slug: ArticleSlug,
    pub text: ArticleText,
}

/// Crée un article en brouillon (`article.created`).
pub async fn create(
    conn: &mut PgConnection,
    editor: &CanEditHelpCenter,
    new: &NewArticle,
    now: Timestamp,
) -> Result<ArticleId, ArticlesError> {
    let mut tx = conn.begin().await?;
    room(&mut tx, "SELECT count(*) FROM articles", limits::ARTICLES_MAX).await?;
    let (collection, group, source) = match new.place {
        Place::Original(collection) => (collection.as_uuid().to_string(), None, None),
        Place::Translation { of, source } => {
            let original = lock(&mut tx, of).await?;
            if original.group != of || !may_cite(source, None, original.latest) {
                return Err(ArticlesError::Source);
            }
            original.state.revised().map_err(ArticlesError::Refused)?;
            let (collection, languages): (String, i64) = sqlx::query_as(
                "SELECT collection_id::text, (SELECT count(*) FROM articles t WHERE t.translation_group = a.id)
                 FROM articles a WHERE id = $1::uuid",
            )
            .bind(of.as_uuid().to_string())
            .fetch_one(&mut *tx)
            .await?;
            if usize::try_from(languages).map_or(true, |n| n >= limits::ARTICLE_LANGUAGES_MAX) {
                return Err(ArticlesError::TooMany);
            }
            (collection, Some(of.as_uuid().to_string()), Some(source.get()))
        }
    };
    let id: String = sqlx::query_scalar(
        "INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, source_version,
                               author_id, updated_at)
         SELECT n.id, $2::uuid, coalesce($3::uuid, n.id), $4, $5, $6, $7, $8, $9::uuid,
                to_timestamp(0) + ($1 / 1000000) * interval '1 second' + ($1 % 1000000) * interval '1 microsecond'
         FROM (SELECT uuidv7() AS id) n RETURNING id::text",
    )
    .bind(now.as_unix_micros())
    .bind(collection)
    .bind(group)
    .bind(new.locale.as_str())
    .bind(new.slug.as_str())
    .bind(new.text.title.as_str())
    .bind(new.text.body.as_str())
    .bind(source)
    .bind(editor.agent().as_uuid().to_string())
    .fetch_one(&mut *tx)
    .await?;
    let id = ArticleId::parse(&id)?;
    let detail = ("translation", AuditValue::Bool(source.is_some()));
    record(&mut tx, editor.agent(), "article.created", AuditTarget::new("article", id.as_uuid()), Some(detail)).await?;
    tx.commit().await?;
    Ok(id)
}

/// Ce qu'un geste relit sous le verrou de l'article.
struct Locked {
    state: ArticleState,
    revision: Version,
    group: ArticleId,
    source: Option<ArticleVersion>,
    /// Dernière version publiée de l'article.
    latest: Option<ArticleVersion>,
}

/// État, version visible, révision, groupe, source.
type LockedRow = (String, Option<i64>, i64, String, Option<i64>);

async fn lock(tx: &mut PgConnection, id: ArticleId) -> Result<Locked, ArticlesError> {
    sqlx::query("SET LOCAL lock_timeout = '2s'").execute(&mut *tx).await?;
    let row: Option<LockedRow> = sqlx::query_as(
        "SELECT status::text, live_version::bigint, revision, translation_group::text, source_version::bigint
         FROM articles WHERE id = $1::uuid FOR UPDATE",
    )
    .bind(id.as_uuid().to_string())
    .fetch_optional(&mut *tx)
    .await?;
    let (status, live, revision, group, source) = row.ok_or(ArticlesError::UnknownArticle)?;
    Ok(Locked {
        state: state(&status, live)?,
        revision: stored_revision(revision)?,
        group: ArticleId::parse(&group)?,
        source: number(source)?,
        latest: latest(tx, id).await?,
    })
}

async fn latest(tx: &mut PgConnection, id: ArticleId) -> Result<Option<ArticleVersion>, ArticlesError> {
    let sql = "SELECT max(number)::bigint FROM article_versions WHERE article_id = $1::uuid";
    number(sqlx::query_scalar(sql).bind(id.as_uuid().to_string()).fetch_one(tx).await?)
}

/// L'article verrouillé, à la révision lue par la personne ; `Conflict` sinon.
async fn lock_at(tx: &mut PgConnection, id: ArticleId, expected: Version) -> Result<Locked, ArticlesError> {
    let locked = lock(tx, id).await?;
    if locked.revision == expected { Ok(locked) } else { Err(ArticlesError::Conflict) }
}

/// Écrit le nouvel état et la révision suivante, qu'il rend.
async fn write_state(
    tx: &mut PgConnection,
    id: ArticleId,
    to: ArticleState,
    from: Version,
    now: Timestamp,
) -> Result<Version, ArticlesError> {
    let next = from.next().map_err(|_| ArticlesError::Conflict)?;
    sqlx::query(
        "UPDATE articles SET status = $3::kb_status, live_version = $4, revision = $5,
                updated_at = to_timestamp(0) + ($1 / 1000000) * interval '1 second' + ($1 % 1000000) * interval '1 microsecond'
         WHERE id = $2::uuid",
    )
    .bind(now.as_unix_micros())
    .bind(id.as_uuid().to_string())
    .bind(to.status())
    .bind(to.live().map(ArticleVersion::get))
    .bind(i64::try_from(next.get()).map_err(|_| ArticlesError::Conflict)?)
    .execute(tx)
    .await?;
    Ok(next)
}

/// Remplace la copie de travail (`article.revised`) ; l'article redevient un brouillon, la version visible reste.
/// `source` : pour une traduction, la version de l'original qu'elle traduit (`may_cite`) ; `None` pour un original.
pub async fn revise(
    conn: &mut PgConnection,
    editor: &CanEditHelpCenter,
    (id, expected): (ArticleId, Version),
    text: &ArticleText,
    source: Option<ArticleVersion>,
    now: Timestamp,
) -> Result<Version, ArticlesError> {
    let mut tx = conn.begin().await?;
    let locked = lock_at(&mut tx, id, expected).await?;
    let to = locked.state.revised().map_err(ArticlesError::Refused)?;
    let source_ok = match source {
        None => locked.group == id,
        Some(given) => locked.group != id && may_cite(given, locked.source, latest(&mut tx, locked.group).await?),
    };
    if !source_ok {
        return Err(ArticlesError::Source);
    }
    sqlx::query(
        "UPDATE articles SET title = $2, body_md = $3, source_version = $4, author_id = $5::uuid WHERE id = $1::uuid",
    )
    .bind(id.as_uuid().to_string())
    .bind(text.title.as_str())
    .bind(text.body.as_str())
    .bind(source.map(ArticleVersion::get))
    .bind(editor.agent().as_uuid().to_string())
    .execute(&mut *tx)
    .await?;
    let next = write_state(&mut tx, id, to, locked.revision, now).await?;
    record(&mut tx, editor.agent(), "article.revised", AuditTarget::new("article", id.as_uuid()), None).await?;
    tx.commit().await?;
    Ok(next)
}

/// Propose à la relecture (`article.submitted`) ou remet en brouillon (`article.sent_back`).
pub async fn edit_step(
    conn: &mut PgConnection,
    editor: &CanEditHelpCenter,
    (id, expected): (ArticleId, Version),
    step: EditStep,
    now: Timestamp,
) -> Result<Version, ArticlesError> {
    let action = match step {
        EditStep::Submit => "article.submitted",
        EditStep::SendBack => "article.sent_back",
    };
    let mut tx = conn.begin().await?;
    let next = move_to(&mut tx, editor.agent(), (id, expected), |s| s.edit_step(step), action, now).await?;
    tx.commit().await?;
    Ok(next)
}

/// Dépublie, archive ou restaure (`article.unpublished`, `article.archived`, `article.restored`) ; rien n'est supprimé.
pub async fn publish_step(
    conn: &mut PgConnection,
    publisher: &CanPublishHelpCenter,
    (id, expected): (ArticleId, Version),
    step: PublishStep,
    now: Timestamp,
) -> Result<Version, ArticlesError> {
    let action = match step {
        PublishStep::Unpublish => "article.unpublished",
        PublishStep::Archive => "article.archived",
        PublishStep::Restore => "article.restored",
    };
    let mut tx = conn.begin().await?;
    still_publisher(&mut tx, publisher, now).await?;
    let next = move_to(&mut tx, publisher.agent(), (id, expected), |s| s.publish_step(step), action, now).await?;
    tx.commit().await?;
    Ok(next)
}

async fn move_to(
    tx: &mut PgConnection,
    agent: AgentId,
    (id, expected): (ArticleId, Version),
    change: impl FnOnce(ArticleState) -> Result<ArticleState, ArticleError>,
    action: &'static str,
    now: Timestamp,
) -> Result<Version, ArticlesError> {
    let locked = lock_at(tx, id, expected).await?;
    let to = change(locked.state).map_err(ArticlesError::Refused)?;
    let next = write_state(tx, id, to, locked.revision, now).await?;
    record(tx, agent, action, AuditTarget::new("article", id.as_uuid()), None).await?;
    Ok(next)
}

/// Publie la copie relue (`article.published`) : une version immuable de plus, que le public voit aussitôt.
pub async fn publish(
    conn: &mut PgConnection,
    publisher: &CanPublishHelpCenter,
    (id, expected): (ArticleId, Version),
    now: Timestamp,
) -> Result<ArticleVersion, ArticlesError> {
    let mut tx = conn.begin().await?;
    still_publisher(&mut tx, publisher, now).await?;
    let locked = lock_at(&mut tx, id, expected).await?;
    let version = ArticleVersion::after(locked.latest).map_err(ArticlesError::Refused)?;
    if version.get() > limits::ARTICLE_VERSIONS_MAX {
        return Err(ArticlesError::TooMany);
    }
    let to = locked.state.published(version).map_err(ArticlesError::Refused)?;
    sqlx::query(
        "INSERT INTO article_versions (article_id, number, title, body_md, source_version, author_id, reviewed_by, created_at)
         SELECT id, $3, title, body_md, source_version, author_id, nullif($4::uuid, author_id),
                to_timestamp(0) + ($1 / 1000000) * interval '1 second' + ($1 % 1000000) * interval '1 microsecond'
         FROM articles WHERE id = $2::uuid",
    )
    .bind(now.as_unix_micros())
    .bind(id.as_uuid().to_string())
    .bind(version.get())
    .bind(publisher.agent().as_uuid().to_string())
    .execute(&mut *tx)
    .await?;
    write_state(&mut tx, id, to, locked.revision, now).await?;
    let detail = ("version", AuditValue::Int(i64::from(version.get())));
    record(&mut tx, publisher.agent(), "article.published", AuditTarget::new("article", id.as_uuid()), Some(detail))
        .await?;
    tx.commit().await?;
    Ok(version)
}

/// Identifiant, collection, groupe, langue, adresse, titre, texte, source, texte source périmé,
/// original visible, état, version visible, révision, auteur.
type Row =
    (String, String, String, String, String, String, String, Option<i64>, bool, bool, String, Option<i64>, i64, String);

fn article(row: Row) -> Result<Article, ArticlesError> {
    let (id, collection, group, locale, slug, title, body, source, late, original_live, status, live, revision, author) =
        row;
    let (id, group) = (ArticleId::parse(&id)?, ArticleId::parse(&group)?);
    let freshness = match (original_live, late) {
        (false, _) => Freshness::OriginalWithdrawn,
        (true, true) => Freshness::Late,
        (true, false) => Freshness::UpToDate,
    };
    Ok(Article {
        id,
        collection: CollectionId::parse(&collection)?,
        locale: Locale::parse(&locale).map_err(|_| ArticlesError::Corrupt)?,
        slug: ArticleSlug::parse(&slug).map_err(|_| ArticlesError::Corrupt)?,
        text: text(&title, &body)?,
        link: number(source)?.map_or(Link::Original, |source| Link::Translation { of: group, source, freshness }),
        state: state(&status, live)?,
        revision: stored_revision(revision)?,
        author: AgentId::parse(&author)?,
    })
}

/// Les articles du groupe de `$1`, ou lui seul (`$2` faux) : l'original d'abord, puis par code de langue.
const READ: &str = "SELECT a.id::text, a.collection_id::text, a.translation_group::text, a.locale, a.slug, a.title, a.body_md,
        a.source_version::bigint, (s.title, s.body_md) IS DISTINCT FROM (o.title, o.body_md),
        g.live_version IS NOT NULL, a.status::text, a.live_version::bigint, a.revision, a.author_id::text
     FROM articles a
     JOIN articles g ON g.id = a.translation_group
     LEFT JOIN article_versions s ON s.article_id = a.translation_group AND s.number = a.source_version
     LEFT JOIN article_versions o ON o.article_id = s.article_id
          AND o.number = (SELECT max(number) FROM article_versions WHERE article_id = s.article_id)
     WHERE a.translation_group = (SELECT translation_group FROM articles WHERE id = $1::uuid) AND ($2 OR a.id = $1::uuid)
     ORDER BY a.original_id IS NULL, a.locale LIMIT $3";

async fn read(conn: &mut PgConnection, id: ArticleId, all: bool) -> Result<Vec<Article>, ArticlesError> {
    let rows: Vec<Row> = sqlx::query_as(READ)
        .bind(id.as_uuid().to_string())
        .bind(all)
        .bind(i64::try_from(limits::ARTICLE_LANGUAGES_MAX).unwrap_or(i64::MAX))
        .fetch_all(conn)
        .await?;
    if rows.is_empty() {
        return Err(ArticlesError::UnknownArticle);
    }
    rows.into_iter().map(article).collect()
}

/// Un article et toutes les langues du même groupe : l'original d'abord, puis par code de langue.
pub async fn group(conn: &mut PgConnection, id: ArticleId) -> Result<Vec<Article>, ArticlesError> {
    read(conn, id, true).await
}

/// Un article seul : une autre langue illisible ne le bloque pas.
pub async fn get(conn: &mut PgConnection, id: ArticleId) -> Result<Article, ArticlesError> {
    read(conn, id, false).await?.pop().ok_or(ArticlesError::UnknownArticle)
}

/// Titre, texte, source, auteur, relecteur.
type VersionRow = (String, String, Option<i64>, String, Option<String>);

/// Une version publiée d'un article, visible ou non ; `None` si ce numéro n'existe pas.
pub async fn version(
    conn: &mut PgConnection,
    id: ArticleId,
    wanted: ArticleVersion,
) -> Result<Option<Published>, ArticlesError> {
    let row: Option<VersionRow> = sqlx::query_as(
        "SELECT title, body_md, source_version::bigint, author_id::text, reviewed_by::text FROM article_versions
         WHERE article_id = $1::uuid AND number = $2",
    )
    .bind(id.as_uuid().to_string())
    .bind(wanted.get())
    .fetch_optional(conn)
    .await?;
    let Some((title, body, source, author, reviewer)) = row else { return Ok(None) };
    Ok(Some(Published {
        text: text(&title, &body)?,
        source: number(source)?,
        author: AgentId::parse(&author)?,
        reviewed_by: reviewer.as_deref().map(AgentId::parse).transpose()?,
    }))
}
