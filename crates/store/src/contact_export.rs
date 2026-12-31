//! Export des données d'un contact (P2-T8b3, SPEC F-CONTACT-5, droit d'accès RGPD). Tout est lu dans une transaction
//! `REPEATABLE READ` en lecture seule (un instantané), puis écrit dans un dossier neuf : `export.json` (format
//! `contact-export-v1`, DATA_MODEL « Export d'un contact ») et des fichiers nommés par un numéro.
//!
//! Suit la liste d'effacement de DATA_MODEL, sauf ce qui n'est pas la correspondance du contact : ni note interne (celles
//! d'une demande et celle de la fiche), ni brouillon, ni réponse jamais partie, ni message ou adresse d'un autre contact,
//! ni nom d'agent. L'export dit combien de notes et de réponses il a laissées de côté : au propriétaire d'en décider.
//!
//! Le dossier paraît entier sous son nom, ou pas du tout : écriture dans `<nom>.partiel`, ligne d'audit validée
//! (`contact.exported`), puis `rename`. Un export sans ligne d'audit est donc impossible.
//!
//! Depuis l'écran (P2-T8b6), les mêmes fichiers vont dans une archive ZIP faite en mémoire, sans rien écrire sur le disque :
//! `gather`, `Gathered::pack` (bloquant), puis `Packed::release`, seul à rendre l'archive, une fois la clé d'accès de
//! l'agent consommée et l'audit validé.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget, AuditValue};
use domain::authz::{CanExportPerson, Exporter};
use domain::bot::graph::BlockId;
use domain::ports::{BlobStore, RawSha256};
use domain::{ContactId, ConversationNumber, ConversationPrefix, EmailAddress, Locale, Timestamp, limits};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, Postgres, Transaction};

use crate::attachments::sha_of;
use crate::audit;
use crate::bot_trail;
use crate::conversation::RepoError;
use crate::sessions::{self, ReauthTokenHash, SessionError, SessionHash};
use crate::zip::Archive;

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("aucun contact avec cet identifiant ou cette adresse (un contact effacé n'a plus d'adresse)")]
    NotFound,
    #[error("contact effacé : il n'y a plus rien à exporter")]
    Erased,
    #[error("contact fusionné dans {0} : exporter celui-là, il comprend tout")]
    MergedInto(ContactId),
    #[error("export au-delà des bornes (messages, fichiers ou taille) : rien n'est écrit")]
    TooLarge,
    #[error("le dossier de sortie (ou son dossier de travail « .partiel ») existe déjà")]
    Exists,
    #[error("le dossier parent doit exister (chemin complet), être à ce compte et fermé à tous les autres (0700)")]
    Parent,
    #[error("écriture ou lecture d'un fichier impossible ({0})")]
    Files(ErrorKind),
    #[error("contenu rangé illisible ou abîmé")]
    Blob,
    #[error("ré-authentification exigée")]
    Reauth,
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error(transparent)]
    Store(#[from] RepoError),
    #[error(transparent)]
    Audit(#[from] audit::AuditStoreError),
}

impl From<sqlx::Error> for ExportError {
    fn from(error: sqlx::Error) -> Self {
        Self::Store(error.into())
    }
}

impl From<std::io::Error> for ExportError {
    fn from(error: std::io::Error) -> Self {
        Self::Files(error.kind())
    }
}

/// Le contact demandé : par son identifiant, par une adresse de sa fiche, ou par une de ses demandes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Who {
    Contact(ContactId),
    Email(EmailAddress),
    Request(ConversationNumber),
}

/// Bornes d'un export ; celles de `domain::limits` par défaut.
#[derive(Debug, Clone, Copy)]
pub struct Bounds {
    pub messages: usize,
    pub text_bytes: u64,
    pub files: usize,
    pub bytes: u64,
}

impl Default for Bounds {
    fn default() -> Self {
        Self {
            messages: limits::CONTACT_EXPORT_MESSAGES_MAX,
            text_bytes: limits::CONTACT_EXPORT_TEXT_MAX_BYTES,
            files: limits::CONTACT_EXPORT_FILES_MAX,
            bytes: limits::CONTACT_EXPORT_MAX_BYTES,
        }
    }
}

impl Bounds {
    /// Celles de l'écran, bien plus petites : l'archive tient en mémoire.
    #[must_use]
    pub fn screen() -> Self {
        Self {
            messages: limits::CONTACT_EXPORT_SCREEN_MESSAGES_MAX,
            text_bytes: limits::CONTACT_EXPORT_SCREEN_TEXT_MAX_BYTES,
            files: limits::CONTACT_EXPORT_SCREEN_FILES_MAX,
            bytes: limits::CONTACT_EXPORT_SCREEN_MAX_BYTES,
        }
    }
}

/// Ce qui a été exporté, en nombres. `missing` : contenus expirés ou absents du stockage ; `notes` : notes internes, et
/// `replies` : réponses parties ailleurs qu'à une adresse de sa fiche, et `returned` : réponses tentées vers son adresse
/// mais revenues ou refusées, laissées de côté. Le JSON porte les mêmes nombres.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exported {
    pub contact: ContactId,
    pub messages: usize,
    pub files: usize,
    pub missing: usize,
    pub notes: i64,
    pub replies: i64,
    pub returned: i64,
}

/// Où écrire, et avec quelles bornes.
#[derive(Debug, Clone, Copy)]
pub struct Target<'a> {
    pub dir: &'a Path,
    pub bounds: Bounds,
}

/// Exporte le contact dans `target.dir`, qui ne doit pas exister. Commande du serveur : les lectures et écritures de
/// fichiers bloquent le fil, rien d'autre n'y tourne.
pub async fn export<B: BlobStore>(
    conn: &mut PgConnection,
    blobs: &B,
    cap: &CanExportPerson,
    who: &Who,
    prefix: &ConversationPrefix,
    target: Target<'_>,
    now: Timestamp,
) -> Result<Exported, ExportError> {
    let mut folder = Folder::create(target)?;
    let data = read(conn, who, prefix, target.bounds).await?;
    let ids = data.ids.clone();
    let done = Copier::new(&mut folder, target.bounds).fill(blobs, data, now)?;
    record(conn, cap, None, &done, &ids, now).await?;
    folder.publish(target.dir)?;
    Ok(done)
}

/// Preuve de la ré-authentification récente d'un agent : sa session complète, et le jeton rendu pour
/// `ReauthPurpose::ExportPerson` de cette personne.
#[derive(Clone, Copy)]
pub struct ExportReauth<'a> {
    pub session: &'a SessionHash,
    pub token: &'a ReauthTokenHash,
}

/// Ce que la page montre avant l'export. `addresses` : vrai, confirmée ; sinon n'importe qui a pu écrire sous elle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub contact: ContactId,
    pub name: Option<String>,
    pub addresses: Vec<(String, bool)>,
    pub requests: usize,
    pub messages: usize,
    /// Contenus que l'archive aura s'ils sont tous dans le stockage.
    pub files: usize,
    pub notes: i64,
    pub replies: i64,
    pub returned: i64,
}

/// Les données lues en base, bornées, avant la copie des fichiers.
pub struct Gathered {
    data: Snapshot,
    bounds: Bounds,
}

pub async fn gather(
    conn: &mut PgConnection,
    _cap: &CanExportPerson,
    who: &Who,
    prefix: &ConversationPrefix,
    bounds: Bounds,
) -> Result<Gathered, ExportError> {
    Ok(Gathered { data: read(conn, who, prefix, bounds).await?, bounds })
}

impl Gathered {
    #[must_use]
    pub fn contact(&self) -> ContactId {
        self.data.contact
    }

    #[must_use]
    pub fn summary(&self) -> Summary {
        let data = &self.data;
        let text = |json: &Value, key: &str| json.get(key).and_then(Value::as_str).map(str::to_owned);
        let mut addresses: BTreeMap<String, bool> = BTreeMap::new();
        for contact in &data.contacts {
            for email in contact.get("emails").and_then(Value::as_array).into_iter().flatten() {
                if let Some(address) = text(email, "email") {
                    addresses.insert(address.to_lowercase(), text(email, "status").as_deref() == Some("verified"));
                }
            }
        }
        let announced = data.contacts.iter().filter_map(|contact| text(contact, "unverified_email"));
        for address in announced.chain(data.messages.iter().filter_map(|message| text(&message.json, "address"))) {
            addresses.entry(address.to_lowercase()).or_insert(false);
        }
        let id = data.contact.to_string();
        let main = data.contacts.iter().find(|contact| text(contact, "id").as_deref() == Some(id.as_str()));
        let attached = data.files.iter().filter(|file| !file.purged).map(|file| (file.sha, "bin"));
        let written = data.messages.iter().filter(|message| !message.raw_purged).filter_map(|message| message.raw);
        let emails = written.chain(data.raws.iter().map(|(_, sha)| *sha)).map(|sha| (sha, "eml"));
        Summary {
            contact: data.contact,
            name: main.and_then(|contact| text(contact, "name")),
            addresses: addresses.into_iter().collect(),
            requests: data.conversations.len(),
            messages: data.messages.len(),
            files: attached.chain(emails).collect::<HashSet<_>>().len(),
            notes: data.notes,
            replies: data.replies,
            returned: data.returned,
        }
    }

    /// Lit les fichiers et fait l'archive, en mémoire. Bloquant : à faire hors de la boucle des requêtes.
    pub fn pack<B: BlobStore + ?Sized>(self, blobs: &B, now: Timestamp) -> Result<Packed, ExportError> {
        let (mut archive, ids) = (Archive::default(), self.data.ids.clone());
        let done = Copier::new(&mut archive, self.bounds).fill(blobs, self.data, now)?;
        let zip = archive.finish().ok_or(ExportError::TooLarge)?;
        Ok(Packed { zip, done, ids })
    }
}

/// L'archive prête, pas encore accessible.
pub struct Packed {
    zip: Vec<u8>,
    done: Exported,
    ids: Vec<String>,
}

impl Packed {
    /// Consomme la clé d'accès et écrit l'audit dans une transaction ; l'archive n'existe pour l'appelant qu'ensuite.
    pub async fn release(
        self,
        conn: &mut PgConnection,
        cap: &CanExportPerson,
        reauth: ExportReauth<'_>,
        now: Timestamp,
    ) -> Result<(Vec<u8>, Exported), ExportError> {
        record(conn, cap, Some(reauth), &self.done, &self.ids, now).await?;
        Ok((self.zip, self.done))
    }
}

/// La clé d'accès vaut-elle pour cet export ? Rien n'est consommé (`release` le fait) : évite de lire toute une
/// correspondance pour un geste refusé à la fin.
pub async fn check_key(
    conn: &mut PgConnection,
    cap: &CanExportPerson,
    reauth: ExportReauth<'_>,
    now: Timestamp,
) -> Result<(), ExportError> {
    let mut tx = conn.begin().await?;
    author(&mut tx, cap, Some(reauth), now).await?;
    Ok(tx.rollback().await?)
}

/// L'auteur de l'export ; pour un agent, sa ré-authentification est consommée dans `tx`.
async fn author(
    tx: &mut Transaction<'_, Postgres>,
    cap: &CanExportPerson,
    reauth: Option<ExportReauth<'_>>,
    now: Timestamp,
) -> Result<AuditActor, ExportError> {
    let Exporter::Agent(agent) = cap.by() else { return Ok(AuditActor::System) };
    let Some(reauth) = reauth else { return Err(ExportError::Reauth) };
    if !sessions::consume_reauth_only(tx, reauth.session, agent, reauth.token, now).await? {
        return Err(ExportError::Reauth);
    }
    Ok(AuditActor::Agent(agent))
}

/// L'instantané lu en base : les parties du JSON, et les contenus que chacune cite.
struct Snapshot {
    contact: ContactId,
    /// Lui et les contacts fusionnés en lui : revérifiés avant que l'export paraisse.
    ids: Vec<String>,
    contacts: Vec<Value>,
    conversations: Vec<(String, Value)>,
    list_entries: Vec<Value>,
    messages: Vec<Message>,
    files: Vec<Attached>,
    raws: Vec<(Value, RawSha256)>,
    notes: i64,
    replies: i64,
    returned: i64,
}

struct Message {
    id: String,
    /// La demande du contact qui le porte ; `None` : écrit dans la demande de quelqu'un d'autre.
    conversation: Option<String>,
    json: Value,
    raw: Option<RawSha256>,
    raw_purged: bool,
}

struct Attached {
    message: String,
    json: Value,
    sha: RawSha256,
    purged: bool,
}

const DATE: &str = "YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"";

async fn read(
    conn: &mut PgConnection,
    who: &Who,
    prefix: &ConversationPrefix,
    bounds: Bounds,
) -> Result<Snapshot, ExportError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let (contact, ids) = find(&mut tx, who).await?;
    let max = i64::try_from(bounds.messages).unwrap_or(i64::MAX);
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT jsonb_build_object('id', c.id, 'name', c.display_name, 'former_names', c.former_names, 'locale', c.locale, 'mosque_ref', c.mosque_ref,
                  'unverified_email', c.unverified_email, 'created_at', to_char(c.created_at AT TIME ZONE 'UTC', $2),
                  'emails', (SELECT coalesce(jsonb_agg(jsonb_build_object('email', e.email, 'status', e.status,
                                      'bounced_at', to_char(e.bounced_at AT TIME ZONE 'UTC', $2),
                                      'created_at', to_char(e.created_at AT TIME ZONE 'UTC', $2)) ORDER BY e.email), '[]')
                             FROM contact_emails e WHERE e.contact_id = c.id))::text
         FROM contacts c WHERE c.id = ANY ($1::uuid[]) ORDER BY c.id",
    )
    .bind(&ids)
    .bind(DATE)
    .fetch_all(&mut *tx)
    .await?;
    let contacts = rows.iter().map(|row| parse(row)).collect::<Result<_, _>>()?;
    let rows: Vec<(String, i64, String)> = sqlx::query_as(
        "SELECT v.id::text, v.number, jsonb_build_object('subject', v.subject, 'channel', v.channel, 'status', v.status,
                  'language', v.language, 'product', v.product, 'topic', v.topic, 'attributes', v.attributes, 'bot_version', v.bot_version, 'bot_from', v.bot_from, 'bot_path', v.bot_path,
                  'created_at', to_char(v.created_at AT TIME ZONE 'UTC', $2),
                  'tags', (SELECT coalesce(jsonb_agg(t.slug ORDER BY t.slug), '[]')
                           FROM conversation_tags ct JOIN tags t ON t.id = ct.tag_id WHERE ct.conversation_id = v.id))::text
         FROM conversations v WHERE v.contact_id = ANY ($1::uuid[]) ORDER BY v.number LIMIT $3",
    )
    .bind(&ids)
    .bind(DATE)
    .bind(max.saturating_add(1))
    .fetch_all(&mut *tx)
    .await?;
    if rows.len() > bounds.messages {
        return Err(ExportError::TooLarge);
    }
    let mut conversations = Vec::with_capacity(rows.len());
    for (id, number, row) in rows {
        let given = bot_trail::answers(&mut tx, &id).await?;
        let given = given.into_iter().map(
            |answer| json!({ "question": asked(answer.titles), "answer": answer.value, "verified": answer.verified }),
        );
        let json = with(parse(&row)?, "number", number_text(number, prefix)?)?;
        conversations.push((id, with(json, "bot_answers", given.collect())?));
    }
    let list_entries = list_entries(&mut tx, &ids, bounds).await?;
    let messages = messages(&mut tx, &ids, prefix, bounds).await?;
    let files = attached(&mut tx, &messages, bounds).await?;
    let raws = unlinked(&mut tx, &ids, bounds).await?;
    // Les deux lectures s'arrêtent une ligne après la borne : vérifié ici, contenus expirés ou absents compris, sinon une
    // liste coupée passerait pour complète.
    if files.len().saturating_add(raws.len()) > bounds.files {
        return Err(ExportError::TooLarge);
    }
    let (notes, sent, returned): (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM messages m JOIN conversations v ON v.id = m.conversation_id
                  WHERE v.contact_id = ANY ($1::uuid[]) AND m.kind = 'internal_note')
              + (SELECT count(*) FROM contacts WHERE id = ANY ($1::uuid[]) AND notes IS NOT NULL),
                (SELECT count(*) FROM messages m JOIN conversations v ON v.id = m.conversation_id
                  WHERE v.contact_id = ANY ($1::uuid[]) AND m.kind = 'public_reply' AND m.delivery = 'sent'),
                (SELECT count(*) FROM messages m JOIN conversations v ON v.id = m.conversation_id
                  WHERE v.contact_id = ANY ($1::uuid[]) AND m.kind = 'public_reply' AND m.delivery = 'failed'
                    AND EXISTS (SELECT 1 FROM outbound_emails o JOIN contact_emails x ON x.email = o.recipient::citext
                                 WHERE o.message_id = m.id AND x.contact_id = ANY ($1::uuid[])))",
    )
    .bind(&ids)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    let kept = messages.iter().filter(|message| message.json.get("from").is_some_and(|from| from == "support")).count();
    let replies = sent.saturating_sub(i64::try_from(kept).unwrap_or(i64::MAX));
    Ok(Snapshot {
        contact,
        ids,
        contacts,
        conversations,
        list_entries,
        messages,
        files,
        raws,
        notes,
        replies,
        returned,
    })
}

/// L'intitulé d'une question dans chaque langue de la version.
fn asked(titles: Vec<(Locale, String)>) -> Value {
    titles
        .into_iter()
        .map(|(locale, title)| (locale.to_string(), title.into()))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// Réponses d'une entrée, chacune avec le numéro de sa question.
type Given = Vec<(BlockId, String)>;

/// Ce qu'il a envoyé dans les listes sans demande (P5-T16a) en laissant une adresse de sa fiche, avec toutes ses réponses. Ni le nom
/// de la liste, ni l'état, ni la note : ils sont à l'équipe. Pas d'après une adresse seulement déclarée, comme `unlinked`. Bornées à
/// part, dans les mêmes nombre et poids que ses messages, avant de les lire.
async fn list_entries(tx: &mut PgConnection, ids: &[String], bounds: Bounds) -> Result<Vec<Value>, ExportError> {
    let (hers, weight): (Vec<String>, i64) = sqlx::query_as(
        "WITH hers AS (SELECT DISTINCT m.entry_id AS id FROM bot_list_answers m
                         JOIN contact_emails c ON lower(m.value) = lower(c.email::text)
                        WHERE m.is_email AND c.contact_id = ANY ($1::uuid[]) LIMIT $2)
         SELECT (SELECT coalesce(array_agg(id::text), '{}') FROM hers),
                (SELECT coalesce(sum(octet_length(a.value)), 0)::bigint FROM bot_list_answers a JOIN hers ON hers.id = a.entry_id)",
    )
    .bind(ids)
    .bind(i64::try_from(bounds.messages).unwrap_or(i64::MAX).saturating_add(1))
    .fetch_one(&mut *tx)
    .await?;
    if hers.len() > bounds.messages || u64::try_from(weight).map_err(|_| RepoError::Corrupt)? > bounds.text_bytes {
        return Err(ExportError::TooLarge);
    }
    let rows: Vec<(i64, String, Vec<i64>, Vec<String>)> = sqlx::query_as(
        "SELECT e.bot_version, jsonb_build_object('language', e.locale,
                  'created_at', to_char(e.created_at AT TIME ZONE 'UTC', $2))::text,
                array_agg(a.question ORDER BY a.rank), array_agg(a.value ORDER BY a.rank)
         FROM bot_list_entries e JOIN bot_list_answers a ON a.entry_id = e.id
         WHERE e.id = ANY ($1::uuid[]) GROUP BY e.id ORDER BY e.bot_version, e.created_at, e.id",
    )
    .bind(&hers)
    .bind(DATE)
    .fetch_all(&mut *tx)
    .await?;
    // Par version : chacune ne se lit qu'une fois.
    let mut sent: BTreeMap<i64, (Vec<String>, Vec<Given>)> = BTreeMap::new();
    for (version, row, questions, values) in rows {
        let given = questions
            .into_iter()
            .map(|id| u32::try_from(id).ok().and_then(|id| BlockId::new(id).ok()).ok_or(RepoError::Corrupt))
            .zip(values)
            .map(|(id, value)| Ok((id?, value)))
            .collect::<Result<_, RepoError>>()?;
        let (rows, all) = sent.entry(version).or_default();
        rows.push(row);
        all.push(given);
    }
    let mut entries = Vec::with_capacity(hers.len());
    for (version, (rows, all)) in sent {
        let mut titles = bot_trail::titles(tx, version, all.clone()).await?.into_iter();
        for (row, given) in rows.iter().zip(all) {
            let mut titles = titles.next().unwrap_or_default().into_iter();
            let answers = given
                .into_iter()
                .map(|(_, value)| json!({ "question": asked(titles.next().unwrap_or_default()), "answer": value }))
                .collect();
            entries.push(with(parse(row)?, "answers", answers)?);
        }
    }
    Ok(entries)
}

/// Le contact demandé, et les identifiants à lire : lui et ceux qui ont été fusionnés en lui (une seule personne).
async fn find(tx: &mut PgConnection, who: &Who) -> Result<(ContactId, Vec<String>), ExportError> {
    let found: Option<(String, bool, Option<String>)> = match who {
        Who::Contact(id) => sqlx::query_as(
            "SELECT id::text, erased_at IS NOT NULL, merged_into::text FROM contacts WHERE id = $1::uuid",
        )
        .bind(id.to_string()),
        Who::Email(email) => sqlx::query_as(
            "SELECT c.id::text, c.erased_at IS NOT NULL, c.merged_into::text
             FROM contact_emails e JOIN contacts c ON c.id = e.contact_id WHERE e.email = $1::citext",
        )
        .bind(email.as_str().to_owned()),
        Who::Request(number) => sqlx::query_as(
            "SELECT c.id::text, c.erased_at IS NOT NULL, c.merged_into::text
             FROM conversations v JOIN contacts c ON c.id = v.contact_id WHERE v.number = $1",
        )
        .bind(i64::try_from(number.get()).map_err(|_| RepoError::Corrupt)?),
    }
    .fetch_optional(&mut *tx)
    .await?;
    let (id, erased, merged) = found.ok_or(ExportError::NotFound)?;
    let contact = |id: &str| ContactId::parse(id).map_err(|_| RepoError::Corrupt);
    if erased {
        return Err(ExportError::Erased);
    }
    if let Some(into) = merged {
        return Err(ExportError::MergedInto(contact(&into)?));
    }
    let ids = sqlx::query_scalar(
        "WITH RECURSIVE same (id) AS (SELECT $1::uuid UNION SELECT c.id FROM contacts c JOIN same ON c.merged_into = same.id)
         SELECT c.id::text FROM same JOIN contacts c ON c.id = same.id WHERE c.erased_at IS NULL ORDER BY c.id",
    )
    .bind(&id)
    .fetch_all(&mut *tx)
    .await?;
    Ok((contact(&id)?, ids))
}

/// Les messages du contact et les réponses qu'il a reçues : parties vers une adresse de sa fiche, et vers aucune autre
/// (le registre d'envoi fait foi). Une demande peut avoir changé de personne ; un destinataire effacé ou inconnu, ou un
/// envoi sans registre, ne prouve pas que la réponse était pour lui. Comptés et pesés avant d'être lus.
async fn messages(
    tx: &mut PgConnection,
    ids: &[String],
    prefix: &ConversationPrefix,
    bounds: Bounds,
) -> Result<Vec<Message>, ExportError> {
    // La sélection, une seule fois : une vue temporaire n'est pas permise en lecture seule, d'où la même requête pour
    // peser (`$3` : zéro texte rendu) puis lire.
    let max = i64::try_from(bounds.messages).unwrap_or(i64::MAX).saturating_add(1);
    let query = "SELECT m.id::text, CASE WHEN v.contact_id = ANY ($1::uuid[]) THEN v.id::text END, v.number,
                octet_length(m.body_text)::bigint,
                CASE WHEN $3 THEN jsonb_build_object('from', CASE m.kind WHEN 'inbound' THEN 'contact' WHEN 'bot' THEN 'bot' ELSE 'support' END,
                     'address', nullif(e.from_address, ''), 'at', to_char(m.created_at AT TIME ZONE 'UTC', $2),
                     'language', m.language, 'text', m.body_text)::text END,
                m.raw_blob_sha256, EXISTS (SELECT 1 FROM inbound_emails i JOIN inbound_purges p ON p.inbound_id = i.id
                                            WHERE i.raw_sha256 = m.raw_blob_sha256)
         FROM messages m JOIN conversations v ON v.id = m.conversation_id
         LEFT JOIN email_meta e ON e.message_id_pk = m.id AND m.kind = 'inbound'
         WHERE (m.kind = 'inbound' AND m.author_contact_id = ANY ($1::uuid[]))
            OR (v.contact_id = ANY ($1::uuid[]) AND (m.kind = 'bot' OR (m.kind = 'public_reply' AND m.delivery = 'sent'
                AND (SELECT bool_and(EXISTS (SELECT 1 FROM contact_emails x
                                              WHERE x.email = o.recipient::citext AND x.contact_id = ANY ($1::uuid[])))
                     FROM outbound_emails o WHERE o.message_id = m.id))))
         ORDER BY v.number, m.created_at, m.id LIMIT $4";
    type Row = (String, Option<String>, i64, i64, Option<String>, Option<Vec<u8>>, bool);
    let sizes: Vec<Row> = sqlx::query_as(query).bind(ids).bind(DATE).bind(false).bind(max).fetch_all(&mut *tx).await?;
    let text: u64 = sizes.iter().map(|row| u64::try_from(row.3).unwrap_or(0)).sum();
    if sizes.len() > bounds.messages || text > bounds.text_bytes {
        return Err(ExportError::TooLarge);
    }
    let rows: Vec<Row> = sqlx::query_as(query).bind(ids).bind(DATE).bind(true).bind(max).fetch_all(&mut *tx).await?;
    let mut messages = Vec::with_capacity(rows.len());
    for (id, conversation, number, _, row, raw, raw_purged) in rows {
        let mut json = parse(&row.ok_or(RepoError::Corrupt)?)?;
        if conversation.is_none() {
            json = with(json, "conversation", number_text(number, prefix)?)?;
        }
        messages.push(Message { id, conversation, json, raw: raw.map(sha_of).transpose()?, raw_purged });
    }
    Ok(messages)
}

/// Pièces jointes reçues et fichiers joints aux réponses, pour ces messages seulement.
async fn attached(tx: &mut PgConnection, messages: &[Message], bounds: Bounds) -> Result<Vec<Attached>, ExportError> {
    let ids: Vec<&str> = messages.iter().map(|message| message.id.as_str()).collect();
    let rows: Vec<(String, String, Vec<u8>, bool)> = sqlx::query_as(
        "SELECT message_id::text, jsonb_build_object('name', filename, 'mime', sniffed_mime, 'size_bytes', size_bytes,
                  'scan', scan, 'antivirus', antivirus)::text, blob_sha256, purged_at IS NOT NULL FROM (
           SELECT message_id, id, filename, sniffed_mime, size_bytes, scan::text, antivirus::text, blob_sha256, purged_at FROM attachments
           UNION ALL
           SELECT message_id, id, filename, sniffed_mime, size_bytes, NULL, NULL, blob_sha256, purged_at FROM reply_files) AS f
         WHERE message_id = ANY ($1::uuid[]) ORDER BY message_id, id LIMIT $2",
    )
    .bind(ids)
    .bind(file_limit(bounds))
    .fetch_all(&mut *tx)
    .await?;
    rows.into_iter()
        .map(|(message, row, sha, purged)| Ok(Attached { message, json: parse(&row)?, sha: sha_of(sha)?, purged }))
        .collect()
}

/// Emails envoyés depuis une adresse de sa fiche et qui n'ont donné aucun message (refusés, en double, en échec). Pas
/// d'après une adresse non vérifiée : n'importe qui peut en déclarer une, et recevrait les emails de son vrai titulaire.
async fn unlinked(
    tx: &mut PgConnection,
    ids: &[String],
    bounds: Bounds,
) -> Result<Vec<(Value, RawSha256)>, ExportError> {
    let rows: Vec<(String, Vec<u8>)> = sqlx::query_as(
        "SELECT jsonb_build_object('outcome', o.outcome, 'received_at', to_char(i.received_at AT TIME ZONE 'UTC', $2))::text,
                i.raw_sha256
         FROM inbound_outcomes o JOIN inbound_emails i ON i.id = o.inbound_id
         WHERE o.outcome IN ('duplicate', 'refused', 'failed') AND i.raw_sha256 IS NOT NULL
           AND o.sender_sha256 IN (SELECT sha256(convert_to(lower(email::text), 'UTF8')) FROM contact_emails
                                    WHERE contact_id = ANY ($1::uuid[]))
           AND NOT EXISTS (SELECT 1 FROM inbound_purges p WHERE p.inbound_id = i.id)
           AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.raw_blob_sha256 = i.raw_sha256)
         ORDER BY i.received_at, i.id LIMIT $3",
    )
    .bind(ids)
    .bind(DATE)
    .bind(file_limit(bounds))
    .fetch_all(&mut *tx)
    .await?;
    rows.into_iter().map(|(row, sha)| Ok((parse(&row)?, sha_of(sha)?))).collect()
}

fn file_limit(bounds: Bounds) -> i64 {
    i64::try_from(bounds.files).unwrap_or(i64::MAX).saturating_add(1)
}

fn parse(row: &str) -> Result<Value, RepoError> {
    serde_json::from_str(row).map_err(|_| RepoError::Corrupt)
}

fn number_text(number: i64, prefix: &ConversationPrefix) -> Result<Value, RepoError> {
    let number = u64::try_from(number).ok().and_then(|n| ConversationNumber::new(n).ok()).ok_or(RepoError::Corrupt)?;
    Ok(number.to_text(prefix).into())
}

fn with(mut object: Value, key: &str, value: Value) -> Result<Value, RepoError> {
    object.as_object_mut().ok_or(RepoError::Corrupt)?.insert(key.to_owned(), value);
    Ok(object)
}

/// Un dossier que son propriétaire est seul à pouvoir ouvrir.
pub(crate) fn closed(mode: u32) -> bool {
    mode & 0o077 == 0
}

/// Le dossier qui vient d'être créé appartient au compte de la commande : il dit lequel, sans appel système de plus. Si le
/// parent (`owner`) est à un autre, seul ce dossier est retiré, et vide : `remove_dir` n'efface aucun contenu.
fn same_owner(temp: &Path, owner: u32) -> Result<(), ExportError> {
    if fs::symlink_metadata(temp)?.uid() != owner {
        fs::remove_dir(temp)?;
        return Err(ExportError::Parent);
    }
    Ok(())
}

/// Dossier de travail `<nom>.partiel`, à côté du dossier demandé ; supprimé s'il n'est pas publié.
pub(crate) struct Folder {
    pub(crate) temp: PathBuf,
    published: bool,
}

impl Drop for Folder {
    fn drop(&mut self) {
        if !self.published {
            let _ = fs::remove_dir_all(&self.temp);
        }
    }
}

impl Folder {
    pub(crate) fn create(target: Target<'_>) -> Result<Self, ExportError> {
        let above = target.dir.parent().ok_or(ExportError::Parent)?;
        let above = fs::symlink_metadata(above).map_err(|_| ExportError::Parent)?;
        // Avant toute création : dans un parent ouvert, un autre compte pourrait glisser un dossier à la place du nôtre, que
        // le ménage d'un échec viderait.
        if !above.is_dir() || !closed(above.permissions().mode()) {
            return Err(ExportError::Parent);
        }
        // `symlink_metadata` : un lien, même cassé, compte comme existant.
        if fs::symlink_metadata(target.dir).is_ok() {
            return Err(ExportError::Exists);
        }
        let mut name = OsString::from(target.dir.file_name().ok_or(ExportError::Exists)?);
        name.push(".partiel");
        let temp = target.dir.with_file_name(name);
        // `mkdir` ne suit aucun lien et refuse ce qui existe.
        DirBuilder::new().mode(0o700).create(&temp).map_err(|error| match error.kind() {
            ErrorKind::AlreadyExists => ExportError::Exists,
            kind => ExportError::Files(kind),
        })?;
        same_owner(&temp, above.uid())?;
        Ok(Self { temp, published: false })
    }

    /// Donne au dossier complet son nom définitif.
    pub(crate) fn publish(mut self, dir: &Path) -> Result<(), ExportError> {
        File::open(&self.temp)?.sync_all()?;
        fs::rename(&self.temp, dir)?;
        self.published = true;
        Ok(File::open(dir.parent().ok_or(ExportError::Parent)?)?.sync_all()?)
    }
}

/// Où vont les fichiers de l'export : le dossier de la commande, ou l'archive de l'écran.
pub(crate) trait Output {
    fn file(&mut self, name: &str, content: &[u8]) -> Result<(), ExportError>;
}

impl Output for Folder {
    /// Un fichier neuf en 0600. `create_new` (`O_EXCL`) ne suit jamais un lien : `O_NOFOLLOW` n'ajouterait rien.
    fn file(&mut self, name: &str, content: &[u8]) -> Result<(), ExportError> {
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(self.temp.join(name))?;
        file.write_all(content)?;
        Ok(file.sync_all()?)
    }
}

impl Output for Archive {
    fn file(&mut self, name: &str, content: &[u8]) -> Result<(), ExportError> {
        self.add(name, content).ok_or(ExportError::TooLarge)
    }
}

/// Copie les contenus vers `out`, dans les bornes, puis le JSON qui les cite.
struct Copier<'a, O> {
    out: &'a mut O,
    bounds: Bounds,
    bytes: u64,
    /// Contenus déjà écrits : un même contenu cité deux fois n'a qu'un fichier.
    written: HashMap<(RawSha256, &'static str), String>,
    expired: usize,
    absent: usize,
}

impl<'a, O: Output> Copier<'a, O> {
    fn new(out: &'a mut O, bounds: Bounds) -> Self {
        Self { out, bounds, bytes: 0, written: HashMap::new(), expired: 0, absent: 0 }
    }

    fn write(&mut self, name: &str, content: &[u8]) -> Result<(), ExportError> {
        self.bytes = self.bytes.saturating_add(u64::try_from(content.len()).unwrap_or(u64::MAX));
        if self.bytes > self.bounds.bytes {
            return Err(ExportError::TooLarge);
        }
        self.out.file(name, content)
    }

    /// Copie un contenu rangé sous le numéro suivant, et ajoute à `json` son état et le nom du fichier : `present`,
    /// `expired` (purgé, durée de garde passée) ou `absent` (il devrait être dans le stockage et n'y est pas).
    fn copy<B: BlobStore + ?Sized>(
        &mut self,
        blobs: &B,
        json: Value,
        content: (RawSha256, &'static str),
        purged: bool,
    ) -> Result<Value, ExportError> {
        let (state, file) = if purged {
            self.expired = self.expired.saturating_add(1);
            ("expired", Value::Null)
        } else if let Some(name) = self.stored(blobs, content)? {
            ("present", name.into())
        } else {
            self.absent = self.absent.saturating_add(1);
            ("absent", Value::Null)
        };
        Ok(with(with(json, "state", state.into())?, "file", file)?)
    }

    fn stored<B: BlobStore + ?Sized>(
        &mut self,
        blobs: &B,
        (sha, kind): (RawSha256, &'static str),
    ) -> Result<Option<String>, ExportError> {
        if let Some(name) = self.written.get(&(sha, kind)) {
            return Ok(Some(name.clone()));
        }
        let Some(content) = blobs.get(sha).map_err(|_| ExportError::Blob)? else { return Ok(None) };
        if self.written.len() >= self.bounds.files {
            return Err(ExportError::TooLarge);
        }
        let name = format!("{:06}.{kind}", self.written.len().saturating_add(1));
        self.write(&name, &content)?;
        self.written.insert((sha, kind), name.clone());
        Ok(Some(name))
    }

    /// Écrit les fichiers, puis `export.json` qui les cite.
    fn fill<B: BlobStore + ?Sized>(
        mut self,
        blobs: &B,
        data: Snapshot,
        now: Timestamp,
    ) -> Result<Exported, ExportError> {
        let mut files: HashMap<String, Vec<Value>> = HashMap::new();
        for file in data.files {
            let json = self.copy(blobs, file.json, (file.sha, "bin"), file.purged)?;
            files.entry(file.message).or_default().push(json);
        }
        let count = data.messages.len();
        let mut inside: HashMap<String, Vec<Value>> = HashMap::new();
        let mut elsewhere = Vec::new();
        for message in data.messages {
            // `null` : ce message n'est pas un email reçu.
            let raw = match message.raw {
                Some(sha) => self.copy(blobs, json!({}), (sha, "eml"), message.raw_purged)?,
                None => Value::Null,
            };
            let json = with(message.json, "raw_email", raw)?;
            let json = with(json, "files", files.remove(&message.id).unwrap_or_default().into())?;
            match message.conversation {
                Some(conversation) => inside.entry(conversation).or_default().push(json),
                None => elsewhere.push(json),
            }
        }
        let mut conversations = Vec::with_capacity(data.conversations.len());
        for (id, json) in data.conversations {
            conversations.push(with(json, "messages", inside.remove(&id).unwrap_or_default().into())?);
        }
        let mut raws = Vec::with_capacity(data.raws.len());
        for (json, sha) in data.raws {
            raws.push(with(json, "raw_email", self.copy(blobs, json!({}), (sha, "eml"), false)?)?);
        }
        let export = json!({
            "format": "contact-export-v1",
            "exported_at_unix_seconds": now.as_unix_micros() / 1_000_000,
            "counts": {"messages": count, "files_present": self.written.len(), "contents_expired": self.expired,
                       "contents_absent": self.absent},
            "left_out": {"internal_notes": data.notes, "replies_not_sent_to_this_contact": data.replies,
                         "replies_returned": data.returned},
            "contacts": data.contacts,
            "conversations": conversations,
            "list_entries": data.list_entries,
            "messages_in_other_conversations": elsewhere,
            "emails_without_message": raws,
        });
        let text = serde_json::to_vec_pretty(&export).map_err(|_| RepoError::Corrupt)?;
        self.write("export.json", &text)?;
        let (files, missing) = (self.written.len(), self.expired.saturating_add(self.absent));
        let (notes, replies, returned) = (data.notes, data.replies, data.returned);
        Ok(Exported { contact: data.contact, messages: count, files, missing, notes, replies, returned })
    }
}

/// La ligne d'audit, validée avant que l'export paraisse : l'identifiant et des nombres. Une des fiches lues effacée
/// pendant la copie des fichiers fait échouer l'export.
async fn record(
    conn: &mut PgConnection,
    cap: &CanExportPerson,
    reauth: Option<ExportReauth<'_>>,
    done: &Exported,
    ids: &[String],
    now: Timestamp,
) -> Result<(), ExportError> {
    let mut tx = conn.begin().await?;
    let actor = author(&mut tx, cap, reauth, now).await?;
    let lock = "SELECT erased_at IS NOT NULL FROM contacts WHERE id = ANY ($1::uuid[]) ORDER BY id FOR SHARE";
    let erased: Vec<bool> = sqlx::query_scalar(lock).bind(ids).fetch_all(&mut *tx).await?;
    if erased.contains(&true) {
        return Err(ExportError::Erased);
    }
    let corrupt = |_| RepoError::Corrupt;
    let mut details = AuditDetails::new();
    for (name, count) in [("messages", done.messages), ("files", done.files), ("missing", done.missing)] {
        let count = i64::try_from(count).map_err(|_| RepoError::Corrupt)?;
        details.insert(AuditCode::from_static(name).map_err(corrupt)?, AuditValue::Int(count)).map_err(corrupt)?;
    }
    let entry = AuditEntry {
        actor,
        action: AuditCode::from_static("contact.exported").map_err(corrupt)?,
        target: Some(AuditTarget::new("contact", done.contact.as_uuid()).map_err(corrupt)?),
        ip_hash: None,
        details,
    };
    audit::append(&mut tx, &entry).await?;
    Ok(tx.commit().await?)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::MetadataExt;

    use super::{ExportError, closed, same_owner};

    /// Ni le groupe ni les autres, et le compte de la commande seulement ; le refus ne vide jamais un dossier.
    #[test]
    fn ac_p2_t8b_export_parent_is_private_to_its_owner() -> Result<(), ExportError> {
        assert!(closed(0o40700));
        for mode in [0o40710, 0o40720, 0o40740, 0o40701, 0o40702, 0o40704, 0o41777] {
            assert!(!closed(mode), "{mode:o}");
        }
        let temp = std::env::temp_dir().join(format!("waqf-export-owner-{}", std::process::id()));
        fs::create_dir(&temp)?;
        let me = fs::metadata(&temp)?.uid();
        same_owner(&temp, me)?;
        fs::write(temp.join("fichier"), "x")?;
        assert!(same_owner(&temp, me + 1).is_err());
        assert!(temp.join("fichier").exists(), "contenu effacé");
        fs::remove_file(temp.join("fichier"))?;
        assert!(matches!(same_owner(&temp, me + 1), Err(ExportError::Parent)), "parent d'un autre compte");
        assert!(!temp.exists(), "le dossier créé reste");
        Ok(())
    }
}
