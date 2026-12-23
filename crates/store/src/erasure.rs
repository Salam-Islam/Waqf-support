//! Effacement d'un contact (P2-T8b, SPEC F-CONTACT-4, DATA_MODEL « Liste d'effacement RGPD »). La fonction SQL
//! `erase_contact` (migration 0091) traite toute la liste dans la transaction de l'appel, qui écrit aussi la ligne
//! d'audit (identifiant du contact seulement, INV-11). Un effacement exige `CanErasePerson` (D3, ou le rejeu de la
//! liste) ; la base n'ouvre ses droits à l'application que pour un contact effacé.
//!
//! Hors de la transaction, la tâche `effacement` (`jobs::erasure`) copie chaque identifiant effacé dans une liste hors
//! base (`unlisted`, `mark_listed`), rejoue cette liste après une restauration (`not_erased`, puis `erase` avec la
//! capacité de rejeu) et supprime du stockage les contenus qui ne servent plus (`due_blobs`, `clean_blob`).

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget};
use domain::authz::{CanErasePerson, Eraser};
use domain::ports::RawSha256;
use domain::{ContactId, Timestamp, limits};
use sqlx::{Connection, PgConnection, PgPool};

use crate::attachments::{lock, sha_of};
use crate::audit;
use crate::conversation::RepoError;
use crate::sessions::{self, ReauthTokenHash, SessionError, SessionHash};

#[derive(Debug, thiserror::Error)]
pub enum ErasureError {
    #[error("contact inconnu")]
    NotFound,
    /// Une réponse au contact est encore en file, un email reçu attend son traitement, ou un conflit de verrou passager
    /// (interblocage, sérialisation, attente trop longue) : rien n'a changé, réessayer plus tard.
    #[error("réponse en file ou email pas encore traité")]
    Busy,
    /// D3 « clé » : la ré-authentification pour ce geste manque, a servi, a expiré ou ne correspond pas. Rien n'a changé.
    #[error("ré-authentification requise")]
    Reauth,
    #[error(transparent)]
    Store(#[from] RepoError),
    #[error(transparent)]
    Audit(#[from] audit::AuditStoreError),
    #[error(transparent)]
    Session(#[from] SessionError),
}

impl From<sqlx::Error> for ErasureError {
    fn from(error: sqlx::Error) -> Self {
        match error.as_database_error().and_then(|e| e.code()).as_deref() {
            Some("P0002") => Self::NotFound,
            Some(code) if code == "55006" || code == "55P03" || code.starts_with("40") => Self::Busy,
            _ => Self::Store(error.into()),
        }
    }
}

/// Issue d'un effacement : fait maintenant, ou déjà fait avant (rien n'a changé, aucune ligne d'audit).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Erased {
    Now,
    Already,
}

/// Preuve de la ré-authentification récente d'un agent (session complète et jeton pour `ReauthPurpose::ErasePerson`),
/// exigée et consommée par un effacement fait par un agent.
#[derive(Clone, Copy)]
pub struct ErasureReauth<'a> {
    pub session: &'a SessionHash,
    pub token: &'a ReauthTokenHash,
}

/// Efface le contact dans une transaction : ré-authentification consommée (agent), toute la liste, le registre et la
/// ligne d'audit, ou rien. Le rejeu de la liste (`Eraser::Replay`) n'a pas de session : `reauth` n'y sert pas.
pub async fn erase(
    conn: &mut PgConnection,
    cap: &CanErasePerson,
    reauth: Option<ErasureReauth<'_>>,
    contact: ContactId,
    now: Timestamp,
) -> Result<Erased, ErasureError> {
    let mut tx = conn.begin().await?;
    if let Eraser::Agent(agent) = cap.by() {
        let Some(reauth) = reauth else { return Err(ErasureError::Reauth) };
        if !sessions::consume_reauth_only(&mut tx, reauth.session, agent, reauth.token, now).await? {
            return Err(ErasureError::Reauth);
        }
    }
    let (actor, action) = match cap.by() {
        Eraser::Agent(agent) => (AuditActor::Agent(agent), "contact.erased"),
        Eraser::Replay => (AuditActor::System, "contact.erasure.replayed"),
    };
    let done = erase_in(&mut tx, contact, (actor, action), now).await?;
    if done == Erased::Now {
        tx.commit().await?;
    }
    Ok(done)
}

/// Efface un contact de `followups`, avec la capacité de la tâche `effacement` seulement (un agent passe par `erase`). Ce qui
/// l'a fait noter est relu sous le verrou de ses demandes et de sa fiche : déjà effacé, ou une adresse à lui depuis, il ne
/// change pas (`Already`) et sa ligne, sans objet, disparaît.
pub async fn erase_followup(
    conn: &mut PgConnection,
    cap: &CanErasePerson,
    contact: ContactId,
    now: Timestamp,
) -> Result<Erased, ErasureError> {
    if cap.by() != Eraser::Replay {
        return Err(ErasureError::Reauth);
    }
    let mut tx = conn.begin().await?;
    for lock in [
        "SELECT 1 FROM conversations WHERE contact_id = $1::uuid ORDER BY id FOR UPDATE",
        "SELECT 1 FROM contacts WHERE id = $1::uuid FOR UPDATE",
    ] {
        sqlx::query(lock).bind(contact.to_string()).execute(&mut *tx).await?;
    }
    let unproven: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM contacts c WHERE c.id = $1::uuid AND c.erased_at IS NULL AND c.unverified_email IS NULL
                          AND NOT EXISTS (SELECT 1 FROM contact_emails o WHERE o.contact_id = c.id))",
    )
    .bind(contact.to_string())
    .fetch_one(&mut *tx)
    .await?;
    let done = if unproven {
        erase_in(&mut tx, contact, (AuditActor::System, "contact.erasure.followup"), now).await?
    } else {
        forget_followup(&mut tx, contact).await?;
        Erased::Already
    };
    tx.commit().await?;
    Ok(done)
}

async fn forget_followup(tx: &mut PgConnection, contact: ContactId) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM erasure_followups WHERE contact_id = $1::uuid")
        .bind(contact.to_string())
        .execute(tx)
        .await?;
    Ok(())
}

/// Toute la liste d'effacement et la ligne d'audit, dans la transaction de l'appelant ; `Already` : rien n'a changé.
async fn erase_in(
    tx: &mut PgConnection,
    contact: ContactId,
    (actor, action): (AuditActor, &'static str),
    now: Timestamp,
) -> Result<Erased, ErasureError> {
    // Les demandes de la personne d'abord, comme `erase_contact` : plus aucun message n'y entre. Puis ses adresses, qu'il
    // supprime, sauf une adresse non vérifiée qu'un autre contact a prouvée : ces emails-là sont peut-être les siens.
    sqlx::query("SELECT 1 FROM conversations WHERE contact_id = $1::uuid ORDER BY id FOR UPDATE")
        .bind(contact.to_string())
        .execute(&mut *tx)
        .await?;
    let addresses: Vec<String> = sqlx::query_scalar(
        "SELECT email::text FROM contact_emails WHERE contact_id = $1::uuid
         UNION SELECT unverified_email::text FROM contacts c WHERE id = $1::uuid AND unverified_email IS NOT NULL
                  AND NOT EXISTS (SELECT 1 FROM contact_emails o WHERE o.email = c.unverified_email AND o.contact_id <> c.id)",
    )
    .bind(contact.to_string())
    .fetch_all(&mut *tx)
    .await?;
    // Avant : `erase_contact` vide l'expéditeur des messages de ses demandes. Après, encore : un email traité pendant
    // qu'il attendait ses verrous.
    queue_unproven(&mut *tx, &addresses, now).await?;
    let done: bool =
        sqlx::query_scalar("SELECT erase_contact($1::uuid, 'epoch'::timestamptz + $2 * interval '1 microsecond')")
            .bind(contact.to_string())
            .bind(now.as_unix_micros())
            .fetch_one(&mut *tx)
            .await?;
    if !done {
        return Ok(Erased::Already);
    }
    queue_unproven(&mut *tx, &addresses, now).await?;
    forget_followup(&mut *tx, contact).await?;
    let entry = AuditEntry {
        actor,
        action: AuditCode::from_static(action).map_err(|_| RepoError::Corrupt)?,
        target: Some(AuditTarget::new("contact", contact.as_uuid()).map_err(|_| RepoError::Corrupt)?),
        ip_hash: None,
        details: AuditDetails::new(),
    };
    audit::append(tx, &entry).await?;
    Ok(Erased::Now)
}

/// Note, pour les effacer ensuite (tâche `effacement`), les contacts sans adresse à qui la réception a donné un email
/// venu, dit-il, de l'une de ces adresses, sans le prouver (DMARC en échec, `threading::claimed_sender`) : c'est peut-être
/// la personne, et l'adresse est la sienne. Seulement notés : leur nombre dépend de qui envoie.
async fn queue_unproven(tx: &mut PgConnection, addresses: &[String], now: Timestamp) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO erasure_followups (contact_id, queued_at)
         SELECT DISTINCT c.id, 'epoch'::timestamptz + $2 * interval '1 microsecond'
           FROM email_meta e JOIN messages m ON m.id = e.message_id_pk JOIN contacts c ON c.id = m.author_contact_id
          WHERE e.from_address = ANY($1::text[]::citext[]) AND c.erased_at IS NULL AND c.unverified_email IS NULL
            AND NOT EXISTS (SELECT 1 FROM contact_emails o WHERE o.contact_id = c.id)
         ON CONFLICT (contact_id) DO NOTHING",
    )
    .bind(addresses)
    .bind(now.as_unix_micros())
    .execute(tx)
    .await?;
    Ok(())
}

/// Contacts notés par un effacement, les plus anciens d'abord, au plus `ERASURE_FOLLOWUPS_MAX` : à donner chacun à
/// `erase_followup`, qui revérifie.
pub async fn followups(pool: &PgPool) -> Result<Vec<ContactId>, RepoError> {
    let ids: Vec<String> =
        sqlx::query_scalar("SELECT contact_id::text FROM erasure_followups ORDER BY queued_at, contact_id LIMIT $1")
            .bind(i64::from(limits::ERASURE_FOLLOWUPS_MAX))
            .fetch_all(pool)
            .await?;
    contact_ids(ids)
}

/// Fait passer derrière les autres un contact de `followups` qui n'a pas pu être effacé.
pub async fn postpone(pool: &PgPool, contact: ContactId, now: Timestamp) -> Result<(), RepoError> {
    sqlx::query(
        "UPDATE erasure_followups SET queued_at = 'epoch'::timestamptz + $2 * interval '1 microsecond'
         WHERE contact_id = $1::uuid",
    )
    .bind(contact.to_string())
    .bind(now.as_unix_micros())
    .execute(pool)
    .await?;
    Ok(())
}

fn contact_ids(ids: Vec<String>) -> Result<Vec<ContactId>, RepoError> {
    ids.iter().map(|id| ContactId::parse(id).map_err(|_| RepoError::Corrupt)).collect()
}

fn texts(ids: &[ContactId]) -> Vec<String> {
    ids.iter().map(ContactId::to_string).collect()
}

/// Les plus anciens effacés pas encore copiés dans la liste hors base, au plus `ERASURE_BATCH_MAX`.
pub async fn unlisted(pool: &PgPool) -> Result<Vec<ContactId>, RepoError> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT contact_id::text FROM contact_erasures WHERE listed_at IS NULL ORDER BY erased_at, contact_id LIMIT $1",
    )
    .bind(i64::from(limits::ERASURE_BATCH_MAX))
    .fetch_all(pool)
    .await?;
    contact_ids(ids)
}

/// Note que ces identifiants sont écrits dans la liste hors base (après l'écriture et sa synchronisation sur le disque).
pub async fn mark_listed(pool: &PgPool, ids: &[ContactId], now: Timestamp) -> Result<(), RepoError> {
    sqlx::query(
        "UPDATE contact_erasures SET listed_at = 'epoch'::timestamptz + $2 * interval '1 microsecond'
         WHERE contact_id = ANY($1::uuid[]) AND listed_at IS NULL",
    )
    .bind(texts(ids))
    .bind(now.as_unix_micros())
    .execute(pool)
    .await?;
    Ok(())
}

/// Parmi ces identifiants de la liste, ceux d'un contact présent et pas effacé, dans l'ordre de la liste (les plus
/// anciens d'abord) et sans doublon : après une restauration, à effacer de nouveau. Un identifiant inconnu (contact créé
/// après la sauvegarde restaurée) n'a rien à effacer. Borné par la liste (`ERASURE_LIST_MAX_BYTES`).
pub async fn not_erased(pool: &PgPool, ids: &[ContactId]) -> Result<Vec<ContactId>, RepoError> {
    let found: Vec<String> = sqlx::query_scalar(
        "SELECT c.id::text FROM unnest($1::uuid[]) WITH ORDINALITY AS l(id, ord) JOIN contacts c ON c.id = l.id
         WHERE c.erased_at IS NULL GROUP BY c.id ORDER BY min(l.ord)",
    )
    .bind(texts(ids))
    .fetch_all(pool)
    .await?;
    contact_ids(found)
}

/// Contenus à supprimer du stockage, les plus anciens d'abord, au plus `ERASURE_BATCH_MAX`.
pub async fn due_blobs(pool: &PgPool) -> Result<Vec<RawSha256>, RepoError> {
    let rows: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT blob_sha256 FROM erasure_blobs ORDER BY queued_at, blob_sha256 LIMIT $1")
            .bind(i64::from(limits::ERASURE_BATCH_MAX))
            .fetch_all(pool)
            .await?;
    rows.into_iter().map(sha_of).collect()
}

/// Sous le verrou de l'empreinte (celui des pièces jointes et des fichiers joints) : `delete` supprime le contenu s'il
/// ne sert plus à rien, puis la ligne part. Sert encore : une pièce jointe ou une copie non purgée, un fichier joint à
/// une réponse, ou le brut d'un email reçu qui n'est pas purgé. `delete` échoue ⇒ la ligne reste (nouvel essai).
pub async fn clean_blob<F, E>(pool: &PgPool, sha: RawSha256, delete: F) -> Result<(), E>
where
    F: AsyncFnOnce(RawSha256) -> Result<(), E>,
    E: From<RepoError>,
{
    let mut tx = pool.begin().await.map_err(RepoError::from)?;
    lock(&mut tx, sha.as_bytes()).await?;
    let needed: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM attachments WHERE (blob_sha256 = $1 OR rendered_sha256 = $1) AND purged_at IS NULL)
             OR EXISTS (SELECT 1 FROM reply_files WHERE blob_sha256 = $1)
             OR EXISTS (SELECT 1 FROM inbound_emails i WHERE i.raw_sha256 = $1
                         AND NOT EXISTS (SELECT 1 FROM inbound_purges p WHERE p.inbound_id = i.id))",
    )
    .bind(&sha.as_bytes()[..])
    .fetch_one(&mut *tx)
    .await
    .map_err(RepoError::from)?;
    if !needed {
        delete(sha).await?;
    }
    sqlx::query("DELETE FROM erasure_blobs WHERE blob_sha256 = $1")
        .bind(&sha.as_bytes()[..])
        .execute(&mut *tx)
        .await
        .map_err(RepoError::from)?;
    tx.commit().await.map_err(RepoError::from)?;
    Ok(())
}
