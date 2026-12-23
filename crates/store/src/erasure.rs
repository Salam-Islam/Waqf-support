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
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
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
    /// Une autre fiche porte une adresse de ce contact, sans qu'on sache si c'est la même personne (adresse vérifiée, ou
    /// messages sous d'autres adresses) : ce contact n'est pas effacé. L'administrateur l'efface à part si c'est la même.
    #[error("autres fiches liées à ce contact")]
    Linked(Vec<ContactId>),
    /// Trop de fiches « ombres » pour un seul appel (`ERASURE_ROUNDS_MAX`) : une partie est effacée, pas ce contact ;
    /// recommencer.
    #[error("effacement à poursuivre : trop de fiches liées")]
    Unfinished,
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

/// Efface le contact et ses fiches « ombres » (`linked_contacts`, 0094) : ré-authentification consommée (agent), toute la
/// liste, le registre et une ligne d'audit par fiche, dans une transaction, ou rien. Au-delà de
/// `ERASURE_SHADOWS_PER_TX` ombres, des transactions de plus effacent d'abord les premières ; le contact, qui porte les
/// liens, part dans la dernière. Le rejeu de la liste (`Eraser::Replay`) n'a pas de session : `reauth` n'y sert pas.
pub async fn erase(
    conn: &mut PgConnection,
    cap: &CanErasePerson,
    reauth: Option<ErasureReauth<'_>>,
    contact: ContactId,
    now: Timestamp,
) -> Result<Erased, ErasureError> {
    for round in 0..limits::ERASURE_ROUNDS_MAX {
        let mut tx = conn.begin().await?;
        if let (Eraser::Agent(agent), 0) = (cap.by(), round) {
            let Some(reauth) = reauth else { return Err(ErasureError::Reauth) };
            if !sessions::consume_reauth(&mut tx, reauth.session, agent, reauth.token, now).await? {
                return Err(ErasureError::Reauth);
            }
        }
        let mut batch: Vec<ContactId> = linked(&mut tx, contact).await?.into_iter().map(|(id, _)| id).collect();
        batch.truncate(limits::ERASURE_SHADOWS_PER_TX);
        batch.push(contact);
        lock_contacts(&mut tx, &batch).await?;
        // Relus sous verrou : une fiche a pu recevoir une adresse vérifiée, une ombre de plus arriver.
        let links = linked(&mut tx, contact).await?;
        let others: Vec<ContactId> = links.iter().filter(|(_, shadow)| !shadow).map(|(id, _)| *id).collect();
        if !others.is_empty() {
            return Err(ErasureError::Linked(others));
        }
        if round == 0 && matches!(cap.by(), Eraser::Agent(_)) && mail_waiting(&mut tx).await? {
            return Err(ErasureError::Busy);
        }
        let last = links.iter().all(|(id, _)| batch.contains(id));
        batch.retain(|id| if *id == contact { last } else { links.iter().any(|(linked, _)| linked == id) });
        batch.sort();
        let mut erased = Erased::Already;
        for id in batch {
            if erase_one(&mut tx, cap, id, now).await? && id == contact {
                erased = Erased::Now;
            }
        }
        if last && erased == Erased::Already {
            return Ok(Erased::Already);
        }
        tx.commit().await?;
        if last {
            return Ok(erased);
        }
    }
    Err(ErasureError::Unfinished)
}

/// Un email attend son traitement dans une boîte activée, quelle qu'elle soit : il est peut-être de la personne, et
/// traité après l'effacement il la ferait revenir. Une boîte désactivée n'est pas traitée et un email en échec définitif
/// a son issue : ni l'un ni l'autre ne bloque pour toujours. Le rejeu de la liste ne pose pas la question : le
/// traitement l'attend. `erase_contact` refuse en plus, pour tous, sur les boîtes des demandes du contact.
async fn mail_waiting(tx: &mut PgConnection) -> Result<bool, ErasureError> {
    let waiting = "SELECT EXISTS (SELECT 1 FROM inbound_queue q JOIN mailboxes b ON b.id = q.mailbox_id WHERE b.enabled
                     AND NOT EXISTS (SELECT 1 FROM inbound_outcomes o WHERE o.inbound_id = q.inbound_id))";
    Ok(sqlx::query_scalar(waiting).fetch_one(tx).await?)
}

/// Fiches liées au contact ; vrai pour une « ombre », effacée avec lui.
async fn linked(tx: &mut PgConnection, contact: ContactId) -> Result<Vec<(ContactId, bool)>, ErasureError> {
    let rows: Vec<(String, bool)> = sqlx::query_as("SELECT id::text, shadow FROM linked_contacts($1::uuid)")
        .bind(contact.to_string())
        .fetch_all(tx)
        .await?;
    let parse = |(id, shadow): (String, bool)| Ok((ContactId::parse(&id).map_err(|_| RepoError::Corrupt)?, shadow));
    rows.into_iter().map(parse).collect()
}

/// Verrouille ces fiches dans l'ordre de `erase_contact` : leurs demandes, puis elles.
async fn lock_contacts(tx: &mut PgConnection, ids: &[ContactId]) -> Result<(), ErasureError> {
    for lock in [
        "SELECT 1 FROM conversations WHERE contact_id = ANY($1::uuid[]) ORDER BY id FOR UPDATE",
        "SELECT 1 FROM contacts WHERE id = ANY($1::uuid[]) ORDER BY id FOR UPDATE",
    ] {
        sqlx::query(lock).bind(texts(ids)).execute(&mut *tx).await?;
    }
    Ok(())
}

/// Une fiche et sa ligne d'audit ; faux si elle était déjà effacée.
async fn erase_one(
    tx: &mut PgConnection,
    cap: &CanErasePerson,
    id: ContactId,
    now: Timestamp,
) -> Result<bool, ErasureError> {
    // L'adresse annoncée d'une fiche qui n'en a aucune vaut adresse non vérifiée : `erase_contact` purge alors aussi les
    // bruts refusés ou en double de cette adresse (aucune fiche vérifiée ne la porte : `linked_contacts` l'aurait nommée,
    // ou c'est le contact effacé dans la même transaction).
    sqlx::query(
        "UPDATE contacts c SET unverified_email = e.from_address FROM messages m JOIN email_meta e ON e.message_id_pk = m.id
         WHERE c.id = $1::uuid AND c.erased_at IS NULL AND c.unverified_email IS NULL AND m.author_contact_id = c.id
           AND e.from_address::text LIKE '%@%' AND NOT EXISTS (SELECT 1 FROM contact_emails o WHERE o.contact_id = c.id)",
    )
    .bind(id.to_string())
    .execute(&mut *tx)
    .await?;
    let done: bool =
        sqlx::query_scalar("SELECT erase_contact($1::uuid, 'epoch'::timestamptz + $2 * interval '1 microsecond')")
            .bind(id.to_string())
            .bind(now.as_unix_micros())
            .fetch_one(&mut *tx)
            .await?;
    if !done {
        return Ok(false);
    }
    let (actor, action) = match cap.by() {
        Eraser::Agent(agent) => (AuditActor::Agent(agent), "contact.erased"),
        Eraser::Replay => (AuditActor::System, "contact.erasure.replayed"),
    };
    let entry = AuditEntry {
        actor,
        action: AuditCode::from_static(action).map_err(|_| RepoError::Corrupt)?,
        target: Some(AuditTarget::new("contact", id.as_uuid()).map_err(|_| RepoError::Corrupt)?),
        ip_hash: None,
        details: AuditDetails::new(),
    };
    audit::append(tx, &entry).await?;
    Ok(true)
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
             OR EXISTS (SELECT 1 FROM reply_files WHERE blob_sha256 = $1 AND purged_at IS NULL)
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

/// Empreintes des bruts effacés pas encore copiées dans la liste hors base, au plus `ERASURE_BATCH_MAX`.
pub async fn unlisted_raws(pool: &PgPool) -> Result<Vec<RawSha256>, RepoError> {
    let rows: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT raw_sha256 FROM erased_raws WHERE listed_at IS NULL ORDER BY raw_sha256 LIMIT $1")
            .bind(i64::from(limits::ERASURE_BATCH_MAX))
            .fetch_all(pool)
            .await?;
    rows.into_iter().map(sha_of).collect()
}

fn sha_bytes(shas: &[RawSha256]) -> Vec<Vec<u8>> {
    shas.iter().map(|sha| sha.as_bytes().to_vec()).collect()
}

/// Note que ces empreintes sont écrites dans la liste hors base.
pub async fn mark_raws_listed(pool: &PgPool, shas: &[RawSha256], now: Timestamp) -> Result<(), RepoError> {
    sqlx::query(
        "UPDATE erased_raws SET listed_at = 'epoch'::timestamptz + $2 * interval '1 microsecond'
         WHERE raw_sha256 = ANY($1) AND listed_at IS NULL",
    )
    .bind(sha_bytes(shas))
    .bind(now.as_unix_micros())
    .execute(pool)
    .await?;
    Ok(())
}

/// Après une restauration : remet les empreintes de la liste qui manquent en base (déjà listées), sauf celle du message
/// d'un contact en service (la base la refuse : elle ouvrirait la purge de son brut ; `revived` la compte). Rend le
/// nombre d'empreintes remises.
pub async fn restore_raws(pool: &PgPool, shas: &[RawSha256], now: Timestamp) -> Result<usize, RepoError> {
    let restored = sqlx::query(
        "INSERT INTO erased_raws (raw_sha256, listed_at)
         SELECT DISTINCT r, 'epoch'::timestamptz + $2 * interval '1 microsecond' FROM unnest($1::bytea[]) AS r
          WHERE NOT EXISTS (SELECT 1 FROM erased_raws e WHERE e.raw_sha256 = r)
            AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.raw_blob_sha256 = r AND NOT message_of_erased(m.id))
         ON CONFLICT (raw_sha256) DO NOTHING",
    )
    .bind(sha_bytes(shas))
    .bind(now.as_unix_micros())
    .execute(pool)
    .await?
    .rows_affected();
    usize::try_from(restored).map_err(|_| RepoError::Corrupt)
}

/// Purge chaque brut enregistré dont l'empreinte est effacée et qui ne l'est pas encore : empreinte arrivée après lui
/// (liste rejouée), ou en même temps. Marqué au même instant par la rétention : attendu, puis laissé tel quel. Son fichier
/// est mis de côté pour `due_blobs` dans tous les cas.
pub async fn sweep_raws(pool: &PgPool, now: Timestamp) -> Result<(), RepoError> {
    sqlx::query(
        "WITH late AS (
           SELECT i.id, i.raw_sha256 FROM erased_raws r JOIN inbound_emails i ON i.raw_sha256 = r.raw_sha256
            WHERE NOT EXISTS (SELECT 1 FROM inbound_purges p WHERE p.inbound_id = i.id)
         ), purged AS (
           INSERT INTO inbound_purges (inbound_id, reason) SELECT id, 'erasure' FROM late
           ON CONFLICT (inbound_id) DO NOTHING
         )
         INSERT INTO erasure_blobs (blob_sha256, queued_at)
           SELECT raw_sha256, 'epoch'::timestamptz + $1 * interval '1 microsecond' FROM late
         ON CONFLICT (blob_sha256) DO NOTHING",
    )
    .bind(now.as_unix_micros())
    .execute(pool)
    .await?;
    Ok(())
}

/// Messages d'un contact en service venus d'un brut effacé (empreintes de la base et de la liste) : l'email a été traité
/// avant que son empreinte arrive, une personne effacée est peut-être revenue. Rien ne l'efface d'office.
pub async fn revived(pool: &PgPool, shas: &[RawSha256]) -> Result<u32, RepoError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM (SELECT unnest($1::bytea[]) AS sha UNION SELECT raw_sha256 FROM erased_raws) s
         JOIN messages m ON m.raw_blob_sha256 = s.sha
         JOIN conversations v ON v.id = m.conversation_id JOIN contacts o ON o.id = v.contact_id
         LEFT JOIN contacts a ON a.id = m.author_contact_id
         WHERE o.erased_at IS NULL AND a.erased_at IS NULL",
    )
    .bind(sha_bytes(shas))
    .fetch_one(pool)
    .await?;
    u32::try_from(count).map_err(|_| RepoError::Corrupt)
}

/// Une ligne de la liste hors base : un contact effacé, ou l'empreinte d'un brut effacé (boîte IMAP relue après une
/// restauration, P2-T8b1-suite).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListEntry {
    Contact(ContactId),
    Raw(RawSha256),
}

/// Clé qui signe chaque ligne de la liste hors base : sous-clé dérivée d'un secret de l'application (au moins 256
/// bits), jamais du dossier où vit la liste. Une ligne sans signature valide est ignorée. Jamais affichée.
#[derive(Clone)]
pub struct ListKey(Hmac<Sha256>);

#[derive(Debug, thiserror::Error)]
#[error("clé de la liste des effacements illisible ou trop courte")]
pub struct ListKeyError;

/// Contexte de la dérivation : une autre utilisation du même secret ne donne jamais cette sous-clé.
const LIST_KEY_CONTEXT: &[u8] = b"waqf:erasure-list:v1";
const LIST_KEY_MIN_BYTES: usize = 32;

impl ListKey {
    /// Depuis le secret en hexadécimal (`ip_hash_key`).
    pub fn derive_from_hex(hex: &str) -> Result<Self, ListKeyError> {
        let secret = data_encoding::HEXLOWER_PERMISSIVE.decode(hex.trim().as_bytes()).map_err(|_| ListKeyError)?;
        if secret.len() < LIST_KEY_MIN_BYTES {
            return Err(ListKeyError);
        }
        let mut parent = <Hmac<Sha256> as KeyInit>::new_from_slice(&secret).map_err(|_| ListKeyError)?;
        parent.update(LIST_KEY_CONTEXT);
        let subkey = parent.finalize().into_bytes();
        <Hmac<Sha256> as KeyInit>::new_from_slice(&subkey).map(Self).map_err(|_| ListKeyError)
    }

    /// La ligne signée d'une entrée : `contact <uuid> <signature>` ou `raw <empreinte> <signature>` (hexadécimal).
    #[must_use]
    pub fn seal(&self, entry: ListEntry) -> String {
        let body = match entry {
            ListEntry::Contact(id) => format!("contact {id}"),
            ListEntry::Raw(sha) => format!("raw {}", sha.to_hex()),
        };
        let signature = self.sign(&body);
        format!("{body} {signature}")
    }

    /// L'entrée d'une ligne, si sa signature est bonne et son contenu lisible ; sinon rien.
    #[must_use]
    pub fn open(&self, line: &str) -> Option<ListEntry> {
        let (body, signature) = line.rsplit_once(' ')?;
        if !self.verify(body, signature) {
            return None;
        }
        match body.split_once(' ')? {
            ("contact", id) => ContactId::parse(id).ok().map(ListEntry::Contact),
            ("raw", hex) => {
                let bytes = data_encoding::HEXLOWER.decode(hex.as_bytes()).ok()?;
                <[u8; 32]>::try_from(bytes).ok().map(|bytes| ListEntry::Raw(RawSha256::from_bytes(bytes)))
            }
            _ => None,
        }
    }

    fn sign(&self, line: &str) -> String {
        let mut mac = self.0.clone();
        mac.update(line.as_bytes());
        data_encoding::HEXLOWER.encode(&mac.finalize().into_bytes())
    }

    /// Signature vérifiée en temps constant.
    fn verify(&self, line: &str, signature: &str) -> bool {
        let Ok(bytes) = data_encoding::HEXLOWER.decode(signature.as_bytes()) else { return false };
        let mut mac = self.0.clone();
        mac.update(line.as_bytes());
        mac.verify_slice(&bytes).is_ok()
    }
}

impl std::fmt::Debug for ListKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ListKey(<masquée>)")
    }
}
