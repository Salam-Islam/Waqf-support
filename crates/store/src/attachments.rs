//! Pièces jointes des emails reçus (P1-T7a, EMAIL §2 étape 8). `insert` s'exécute dans la transaction de
//! `commit_inbound` ; le contenu est déjà rangé dans le stockage des blobs. La purge (`due`, `needed`, `mark_purged`)
//! garde la ligne (nom, taille) et ne concerne jamais la copie brute de l'email. Rôle `app_rw`.

use domain::ConversationNumber;
use domain::antivirus::{Antivirus, Original, original};
use domain::attachment::{CopyExtent, FileKind, FileName, Rendered, Retention, Scan, Shown, shown};
use domain::authz::CanOpenAttachment;
use domain::limits;
use domain::ports::RawSha256;
use domain::timestamp::Timestamp;
use sqlx::{PgConnection, PgPool};

use crate::conversation::RepoError;

/// Une pièce jointe dont le contenu est rangé.
#[derive(Debug, Clone)]
pub struct StoredFile {
    pub name: FileName,
    pub kind: FileKind,
    /// Type annoncé par l'expéditeur (vide pour un fichier du formulaire) : gardé pour mémoire, jamais servi.
    pub declared_mime: String,
    pub size: usize,
    pub sha: RawSha256,
}

/// Une pièce jointe dont la garde est finie.
#[derive(Debug, Clone)]
pub struct Expired {
    pub id: String,
    pub sha: RawSha256,
    /// Copie reconstruite (P1-T7b2b), supprimée avec l'original.
    pub rendered: Option<RawSha256>,
}

/// Une image reçue dont la copie reconstruite reste à demander.
#[derive(Debug, Clone)]
pub struct PendingImage {
    pub id: String,
    pub sha: RawSha256,
}

pub(crate) fn sha_of(bytes: Vec<u8>) -> Result<RawSha256, RepoError> {
    Ok(RawSha256::from_bytes(bytes.try_into().map_err(|_| RepoError::Corrupt)?))
}

/// Verrou de chaque contenu, pris dans l'ordre des empreintes (pas d'interblocage) et tenu jusqu'au COMMIT : la purge
/// (`purge_one`) prend le même verrou, donc ne peut pas supprimer un contenu entre sa vérification et nos lignes.
pub(crate) async fn lock_all(tx: &mut PgConnection, files: &[StoredFile]) -> Result<(), RepoError> {
    let mut shas: Vec<[u8; 32]> = files.iter().map(|f| *f.sha.as_bytes()).collect();
    shas.sort_unstable();
    shas.dedup();
    for sha in &shas {
        lock(&mut *tx, sha).await?;
    }
    Ok(())
}

/// Écrit les lignes des fichiers de `message`, sous le verrou de chaque contenu. La durée réglée est lue sous verrou partagé :
/// un changement en cours attend ces lignes, puis recalcule leur échéance avec les autres (migration 0171).
pub(crate) async fn insert(
    tx: &mut PgConnection,
    message: &str,
    files: &[StoredFile],
    received: Timestamp,
) -> Result<(), RepoError> {
    lock_all(&mut *tx, files).await?;
    if files.is_empty() {
        return Ok(());
    }
    let days: i32 =
        sqlx::query_scalar("SELECT received_file_days FROM service_settings FOR SHARE").fetch_one(&mut *tx).await?;
    for file in files.iter().take(limits::MAX_MIME_PARTS) {
        let size = i64::try_from(file.size).map_err(|_| RepoError::Corrupt)?;
        // Un format hors de la liste fermée n'ira jamais à l'écran : refusé d'emblée (quarantaine).
        let scan = if file.kind == FileKind::Other { "rejected" } else { "pending" };
        sqlx::query(
            "INSERT INTO attachments (message_id, blob_sha256, filename, declared_mime, sniffed_mime, size_bytes, scan,
                                      expires_at)
             VALUES ($1::uuid, $2, $3, $4, $5, $6, $7::scan_status,
                     attachment_expiry('epoch'::timestamptz + $8 * interval '1 microsecond', $9))",
        )
        .bind(message)
        .bind(&file.sha.as_bytes()[..])
        .bind(file.name.as_str())
        .bind(file.declared_mime.chars().take(255).collect::<String>())
        .bind(file.kind.mime())
        .bind(size)
        .bind(scan)
        .bind(received.as_unix_micros())
        .bind(days)
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// Les plus anciennes pièces jointes expirées à `now` et pas encore purgées, au plus `limit`.
pub async fn due(pool: &PgPool, now: Timestamp, limit: u16) -> Result<Vec<Expired>, RepoError> {
    let rows: Vec<(String, Vec<u8>, Option<Vec<u8>>)> = sqlx::query_as(
        "SELECT id::text, blob_sha256, rendered_sha256 FROM attachments
         WHERE purged_at IS NULL AND expires_at <= 'epoch'::timestamptz + $1 * interval '1 microsecond'
         ORDER BY expires_at, id LIMIT $2",
    )
    .bind(now.as_unix_micros())
    .bind(i64::from(limit))
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|(id, sha, rendered)| Ok(Expired { id, sha: sha_of(sha)?, rendered: rendered.map(sha_of).transpose()? }))
        .collect()
}

/// Les images non expirées dont la copie n'a pas été tentée (`pending`, formats de `FileKind::RENDERED` : images et PDF), au plus
/// `limit`, hors `tried`. À tour de rôle entre les messages : la première image de chaque message (les plus anciens
/// d'abord), puis la deuxième de chacun, etc. Une image déjà essayée compte dans le tour de son message ; un message chargé d'images ne retarde pas ceux des autres. Les PDF
/// passent après toutes les images : un PDF piégé peut tenir `render` dix secondes.
pub async fn pending_images(
    pool: &PgPool,
    now: Timestamp,
    tried: &[String],
    limit: u16,
) -> Result<Vec<PendingImage>, RepoError> {
    let rows: Vec<(String, Vec<u8>)> = sqlx::query_as(
        "SELECT id::text, blob_sha256 FROM (
           SELECT id, blob_sha256, sniffed_mime = 'application/pdf' AS pdf, row_number() OVER (PARTITION BY message_id ORDER BY id) AS turn FROM attachments
         WHERE scan = 'pending' AND purged_at IS NULL AND sniffed_mime = ANY($4)
           AND expires_at > 'epoch'::timestamptz + $2 * interval '1 microsecond'
         ) AS waiting WHERE id <> ALL($3::text[]::uuid[])
         ORDER BY pdf, turn, id LIMIT $1",
    )
    .bind(i64::from(limit))
    .bind(now.as_unix_micros())
    .bind(tried)
    .bind(FileKind::RENDERED.map(FileKind::mime))
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(|(id, sha)| Ok(PendingImage { id, sha: sha_of(sha)? })).collect()
}

/// Marque la pièce `clean` avec sa copie et sa vignette, s'il y en a une. Ordre des verrous (le même que `purge_rendered_one`) : la ligne, puis
/// l'empreinte de la copie ; `put` range le contenu pendant que ce verrou est tenu, donc une purge de la même copie
/// (autre message) ne peut pas la supprimer entre le rangement et la ligne. Rien n'est rangé (faux) si la pièce n'est
/// plus `pending` ou a expiré : aucune copie orpheline.
pub async fn set_rendered<F, E>(
    pool: &PgPool,
    id: &str,
    copy: RawSha256,
    thumbnail: Option<&[u8]>,
    now: Timestamp,
    put: F,
) -> Result<bool, E>
where
    F: AsyncFnOnce() -> Result<(), E>,
    E: From<RepoError>,
{
    let mut tx = pool.begin().await.map_err(RepoError::from)?;
    let open: Option<i32> = sqlx::query_scalar(
        "SELECT 1 FROM attachments WHERE id = $1::uuid AND scan = 'pending' AND purged_at IS NULL
           AND expires_at > 'epoch'::timestamptz + $2 * interval '1 microsecond' FOR UPDATE",
    )
    .bind(id)
    .bind(now.as_unix_micros())
    .fetch_optional(&mut *tx)
    .await
    .map_err(RepoError::from)?;
    if open.is_none() {
        return Ok(false);
    }
    lock(&mut tx, copy.as_bytes()).await?;
    put().await?;
    sqlx::query("UPDATE attachments SET scan = 'clean', rendered_sha256 = $2, thumbnail = $3 WHERE id = $1::uuid")
        .bind(id)
        .bind(&copy.as_bytes()[..])
        .bind(thumbnail)
        .execute(&mut *tx)
        .await
        .map_err(RepoError::from)?;
    tx.commit().await.map_err(RepoError::from)?;
    Ok(true)
}

/// Image illisible ou réponse suspecte : `error`, sans relance.
pub async fn set_error(pool: &PgPool, id: &str) -> Result<(), RepoError> {
    sqlx::query("UPDATE attachments SET scan = 'error' WHERE id = $1::uuid AND scan = 'pending'")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// L'image est peut-être en cause (requête prise sans réponse, contenu absent ou abîmé) : un essai de plus ; `error` à
/// `RENDER_MAX_ATTEMPTS`. Une panne du service ou du stockage ne passe jamais par ici.
pub async fn note_attempt(pool: &PgPool, id: &str) -> Result<(), RepoError> {
    sqlx::query(
        "UPDATE attachments SET render_attempts = render_attempts + 1,
                scan = CASE WHEN render_attempts + 1 >= $2 THEN 'error'::scan_status ELSE scan END
         WHERE id = $1::uuid AND scan = 'pending'",
    )
    .bind(id)
    .bind(limits::RENDER_MAX_ATTEMPTS)
    .execute(pool)
    .await?;
    Ok(())
}

/// Remet en attente, au plus `RENDER_RETRY_MAX`, les images condamnées faute de réponse (`error` avec tous leurs essais
/// comptés) et encore gardées ; une image refusée par le service, elle, n'a pas tous ses essais comptés. Rend leur nombre. La base
/// n'admet ce retour que pour `migrator` (migration 0070) : commande `app images-retry`.
pub async fn retry_unanswered(conn: &mut PgConnection, now: Timestamp) -> Result<u64, RepoError> {
    let done = sqlx::query(
        "UPDATE attachments SET scan = 'pending', render_attempts = 0 WHERE id IN (
           SELECT id FROM attachments WHERE scan = 'error' AND render_attempts >= $1 AND purged_at IS NULL
             AND expires_at > 'epoch'::timestamptz + $2 * interval '1 microsecond' ORDER BY id LIMIT $3)",
    )
    .bind(limits::RENDER_MAX_ATTEMPTS)
    .bind(now.as_unix_micros())
    .bind(i64::from(limits::RENDER_RETRY_MAX))
    .execute(conn)
    .await?;
    Ok(done.rows_affected())
}

/// Supprime la copie reconstruite d'une pièce expirée, sous le verrou de son contenu, puis la détache de la ligne (la
/// base retire alors la vignette, migration 0105). Le
/// contenu reste tant qu'une autre ligne non purgée le référence comme copie. Appelée avant `purge_one`.
pub async fn purge_rendered_one<F, E>(pool: &PgPool, file: &Expired, now: Timestamp, remove: F) -> Result<(), E>
where
    F: AsyncFnOnce() -> Result<(), E>,
    E: From<RepoError>,
{
    let mut tx = pool.begin().await.map_err(RepoError::from)?;
    let current = still_due(&mut tx, file, now).await?;
    let Some(copy) = current.flatten().map(sha_of).transpose()? else { return Ok(()) };
    lock(&mut tx, copy.as_bytes()).await?;
    let needed: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM attachments WHERE rendered_sha256 = $1 AND id <> $2::uuid AND purged_at IS NULL
                        AND rendered_sha256 IS NOT NULL)
             OR EXISTS (SELECT 1 FROM attachments WHERE blob_sha256 = $1 AND purged_at IS NULL)
             OR EXISTS (SELECT 1 FROM reply_files WHERE blob_sha256 = $1 AND purged_at IS NULL) OR raw_in_use($1)",
    )
    .bind(&copy.as_bytes()[..])
    .bind(&file.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(RepoError::from)?;
    if !needed {
        remove().await?;
    }
    sqlx::query("UPDATE attachments SET rendered_sha256 = NULL WHERE id = $1::uuid")
        .bind(&file.id)
        .execute(&mut *tx)
        .await
        .map_err(RepoError::from)?;
    tx.commit().await.map_err(RepoError::from)?;
    Ok(())
}

/// La copie de la pièce, relue sous le verrou de la ligne (pas l'instantané de `due`) ; `None` : déjà purgée, ou gardée plus
/// longtemps depuis (P2-T40b). La durée réglée ne change pas avant la fin de la transaction : son verrou vient avant celui
/// de la ligne, comme à l'enregistrement.
async fn still_due(
    conn: &mut PgConnection,
    file: &Expired,
    now: Timestamp,
) -> Result<Option<Option<Vec<u8>>>, RepoError> {
    sqlx::query("SELECT 1 FROM service_settings FOR SHARE").execute(&mut *conn).await?;
    let row = sqlx::query_scalar(
        "SELECT rendered_sha256 FROM attachments WHERE id = $1::uuid AND purged_at IS NULL
           AND expires_at <= 'epoch'::timestamptz + $2 * interval '1 microsecond' FOR UPDATE",
    )
    .bind(&file.id)
    .bind(now.as_unix_micros())
    .fetch_optional(conn)
    .await?;
    Ok(row)
}

pub(crate) async fn lock(conn: &mut PgConnection, sha: &[u8; 32]) -> Result<(), RepoError> {
    sqlx::query("SELECT pg_advisory_xact_lock(('x' || encode(substr($1, 1, 8), 'hex'))::bit(64)::bigint)")
        .bind(&sha[..])
        .execute(conn)
        .await?;
    Ok(())
}

/// Purge une pièce dans une transaction qui tient le verrou de son contenu : si `needed` est faux, `remove` supprime le
/// contenu, puis la ligne est marquée. `remove` échoue ⇒ rien n'est marqué (la transaction est annulée).
/// Un contenu est nécessaire tant qu'une autre pièce pas encore purgée (même échue : le réglage peut la garder plus longtemps
/// avant son tour) ou un fichier joint à une réponse (P1-T7d) le
/// référence, ou si c'est la copie brute, pas purgée, d'un email.
pub async fn purge_one<F, E>(pool: &PgPool, file: &Expired, now: Timestamp, remove: F) -> Result<(), E>
where
    F: AsyncFnOnce() -> Result<(), E>,
    E: From<RepoError>,
{
    let mut tx = pool.begin().await.map_err(RepoError::from)?;
    lock(&mut tx, file.sha.as_bytes()).await?;
    let Some(rendered) = still_due(&mut tx, file, now).await? else { return Ok(()) };
    // Une copie rangée depuis la lecture de `due` n'est pas encore supprimée : la pièce est reprise au passage suivant
    // (`purge_rendered_one` d'abord), jamais purgée avec une copie orpheline.
    if rendered.is_some() {
        return Ok(());
    }
    let needed: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM attachments WHERE blob_sha256 = $1 AND id <> $2::uuid AND purged_at IS NULL)
             OR EXISTS (SELECT 1 FROM attachments WHERE rendered_sha256 = $1 AND purged_at IS NULL)
             OR EXISTS (SELECT 1 FROM reply_files WHERE blob_sha256 = $1 AND purged_at IS NULL) OR raw_in_use($1)",
    )
    .bind(&file.sha.as_bytes()[..])
    .bind(&file.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(RepoError::from)?;
    if !needed {
        remove().await?;
    }
    sqlx::query(
        "UPDATE attachments SET purged_at = 'epoch'::timestamptz + $2 * interval '1 microsecond'
         WHERE id = $1::uuid AND purged_at IS NULL",
    )
    .bind(&file.id)
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await
    .map_err(RepoError::from)?;
    tx.commit().await.map_err(RepoError::from)?;
    Ok(())
}

/// Une pièce jointe telle que la page d'une demande la montre (P1-T7c1). Le nom est celui rangé (déjà nettoyé).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownFile {
    pub id: String,
    pub message_id: String,
    pub name: String,
    pub size: u64,
    pub shown: Shown,
    pub extent: CopyExtent,
    /// L'original (P1-T7c2) ; ne compte que si un antivirus est installé.
    pub original: Original,
}

/// Les pièces jointes lues pour une page, et si d'autres, plus anciennes, ont été laissées de côté.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageFiles {
    pub files: Vec<ShownFile>,
    pub truncated: bool,
}

/// Les pièces jointes des messages `messages` (du plus ancien au plus récent), message par message dans l'ordre
/// d'arrivée, et les fichiers partis avec nos réponses (P1-T7d3, `Shown::Sent`), dans leur ordre d'ajout. Au plus
/// `ATTACHMENTS_SHOWN_MAX` : les plus récentes sont gardées, et `truncated` dit qu'il en manque.
/// Exige la capacité d'ouvrir une pièce jointe (D2) : l'observateur n'en voit pas même le nom (D1).
pub async fn for_messages(
    conn: &mut PgConnection,
    _cap: &CanOpenAttachment,
    messages: &[String],
    now: Timestamp,
) -> Result<PageFiles, RepoError> {
    if messages.is_empty() {
        return Ok(PageFiles { files: Vec::new(), truncated: false });
    }
    type Row = (String, String, String, String, i64, Option<String>, Option<String>, bool, bool);
    let max = i64::try_from(limits::ATTACHMENTS_SHOWN_MAX).map_err(|_| RepoError::Corrupt)?;
    // Une seule requête pour les pièces reçues et nos fichiers envoyés (P1-T7d3, budget SQL de la page) : un fichier
    // envoyé n'a pas d'analyse (`scan` NULL) ; il se range dans son ordre d'ajout, comme dans l'email.
    let mut rows: Vec<Row> = sqlx::query_as(
        "SELECT id, message_id::text, filename, sniffed_mime, size_bytes, scan, antivirus, copy, ended FROM (
           SELECT id::text, message_id, filename, sniffed_mime, size_bytes, scan::text AS scan, antivirus::text AS antivirus,
                  rendered_sha256 IS NOT NULL AS copy,
                  purged_at IS NOT NULL OR expires_at <= 'epoch'::timestamptz + $2 * interval '1 microsecond' AS ended,
                  '-infinity'::timestamptz AS added, id AS tie
             FROM attachments WHERE message_id = ANY($1::uuid[])
           UNION ALL
           SELECT id::text, message_id, filename, sniffed_mime, size_bytes, NULL, NULL, false, purged_at IS NOT NULL, created_at, id
             FROM reply_files WHERE message_id = ANY($1::uuid[])
         ) f
         ORDER BY array_position($1::uuid[], message_id) DESC, added DESC, tie DESC LIMIT $3 + 1",
    )
    .bind(messages)
    .bind(now.as_unix_micros())
    .bind(max)
    .fetch_all(conn)
    .await?;
    let truncated = rows.len() > limits::ATTACHMENTS_SHOWN_MAX;
    rows.truncate(limits::ATTACHMENTS_SHOWN_MAX);
    rows.reverse();
    let files = rows
        .into_iter()
        .map(|(id, message_id, name, mime, size, scan, antivirus, copy, ended)| {
            let size = u64::try_from(size).map_err(|_| RepoError::Corrupt)?;
            let extent = CopyExtent::of(&mime);
            let (Some(scan), Some(antivirus)) = (scan, antivirus) else {
                let shown = if ended { Shown::Expired } else { Shown::Sent };
                return Ok(ShownFile { id, message_id, name, size, shown, extent, original: Original::Closed });
            };
            let scan = Scan::parse(&scan).ok_or(RepoError::Corrupt)?;
            let antivirus = Antivirus::parse(&antivirus).ok_or(RepoError::Corrupt)?;
            let copy = if copy { Rendered::Yes } else { Rendered::No };
            let retention = if ended { Retention::Ended } else { Retention::Kept };
            let original = original(scan, antivirus, retention);
            Ok(ShownFile {
                id,
                message_id,
                name,
                size,
                shown: shown(scan, antivirus, copy, retention),
                extent,
                original,
            })
        })
        .collect::<Result<_, RepoError>>()?;
    Ok(PageFiles { files, truncated })
}

/// Empreinte de la copie reconstruite de la pièce `id` de la demande `number`, si elle peut être montrée : saine, avec
/// une copie, pas refusée par l'antivirus, ni purgée ni expirée à `now`. Exige la capacité d'ouvrir une pièce jointe (D2).
pub async fn rendered_copy(
    conn: &mut PgConnection,
    _cap: &CanOpenAttachment,
    number: ConversationNumber,
    id: &str,
    now: Timestamp,
) -> Result<Option<RawSha256>, RepoError> {
    let number = i64::try_from(number.get()).map_err(|_| RepoError::Corrupt)?;
    let copy: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT a.rendered_sha256 FROM attachments a
           JOIN messages m ON m.id = a.message_id JOIN conversations c ON c.id = m.conversation_id
         WHERE a.id = $1::uuid AND c.number = $2 AND a.scan = 'clean' AND a.rendered_sha256 IS NOT NULL
           AND a.antivirus <> 'infected'
           AND a.purged_at IS NULL AND a.expires_at > 'epoch'::timestamptz + $3 * interval '1 microsecond'",
    )
    .bind(id)
    .bind(number)
    .bind(now.as_unix_micros())
    .fetch_optional(conn)
    .await?;
    copy.map(sha_of).transpose()
}

/// Vignette de la pièce `id` de la demande `number`, aux mêmes conditions que `rendered_copy`. `None` aussi pour une image
/// copiée sans vignette (avant la migration 0105) : l'appelant montre alors la copie.
pub async fn thumbnail(
    conn: &mut PgConnection,
    _cap: &CanOpenAttachment,
    number: ConversationNumber,
    id: &str,
    now: Timestamp,
) -> Result<Option<Vec<u8>>, RepoError> {
    let number = i64::try_from(number.get()).map_err(|_| RepoError::Corrupt)?;
    let found: Option<Option<Vec<u8>>> = sqlx::query_scalar(
        "SELECT a.thumbnail FROM attachments a
           JOIN messages m ON m.id = a.message_id JOIN conversations c ON c.id = m.conversation_id
         WHERE a.id = $1::uuid AND c.number = $2 AND a.scan = 'clean' AND a.rendered_sha256 IS NOT NULL
           AND a.antivirus <> 'infected'
           AND a.purged_at IS NULL AND a.expires_at > 'epoch'::timestamptz + $3 * interval '1 microsecond'",
    )
    .bind(id)
    .bind(number)
    .bind(now.as_unix_micros())
    .fetch_optional(conn)
    .await?;
    Ok(found.flatten())
}
