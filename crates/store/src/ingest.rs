//! Écriture d'un email reçu (P1-T5b, EMAIL §2 étapes 6 à 9). Le job de réception analyse, classe et rattache l'email
//! (purs, `domain`), puis `commit_inbound` écrit **en une transaction** : contact, conversation (ouverte ou changée
//! seulement par `decide`), message, `email_meta` et l'issue dans `inbound_outcomes`. Une erreur annule tout. Rôle `app_rw`.

use domain::auth::AuthResults;
use domain::authz::CanIngest;
use domain::classify::{AutoReplySignal, Category, StatusEffect, effects};
use domain::conversation::{DomainError, Sensitivity};
use domain::decide::{Command, State, apply, decide};
use domain::mailbox::MailFolder;
use domain::parsed::{ParsedEmail, Sender, SuspicionReason};
use domain::ports::RawSha256;
use domain::threading::{SenderCheck, ThreadDecision};
use domain::{ConversationId, EmailAddress, MailboxId, Timestamp};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Row};

use crate::conversation::{Change, RepoError, insert_events, read, write_change};
use domain::audit::AuditActor;

/// Un email stocké qui n'a pas encore d'issue (file durable du job de réception).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    id: String,
    pub mailbox: MailboxId,
    pub folder: MailFolder,
    pub raw: RawSha256,
}

/// Les plus anciens emails stockés sans issue, au plus `limit`.
pub async fn pending(conn: &mut PgConnection, limit: u16) -> Result<Vec<Pending>, RepoError> {
    let rows = sqlx::query(
        "SELECT i.id::text AS id, i.mailbox_id::text AS mailbox, i.folder, i.raw_sha256 FROM inbound_emails i
         WHERE i.status = 'stored' AND NOT EXISTS (SELECT 1 FROM inbound_outcomes o WHERE o.inbound_id = i.id)
         ORDER BY i.received_at, i.id LIMIT $1",
    )
    .bind(i64::from(limit))
    .fetch_all(conn)
    .await?;
    let pending = |row: &sqlx::postgres::PgRow| -> Result<Pending, RepoError> {
        let mailbox = MailboxId::parse(&row.try_get::<String, _>("mailbox")?).map_err(|_| RepoError::Corrupt)?;
        let folder = match row.try_get::<String, _>("folder")?.as_str() {
            "inbox" => MailFolder::Inbox,
            "junk" => MailFolder::Junk,
            _ => return Err(RepoError::Corrupt),
        };
        let raw: Vec<u8> = row.try_get("raw_sha256")?;
        let raw = RawSha256::from_bytes(raw.try_into().map_err(|_| RepoError::Corrupt)?);
        Ok(Pending { id: row.try_get("id")?, mailbox, folder, raw })
    };
    rows.iter().map(pending).collect()
}

/// Un email analysé, classé et rattaché, prêt à écrire.
#[derive(Debug, Clone)]
pub struct Received<'a> {
    pub pending: &'a Pending,
    pub email: &'a ParsedEmail,
    pub category: Category,
    pub thread: ThreadDecision,
    pub now: Timestamp,
}

/// Capacités du job de réception : une pour ouvrir la conversation, une pour son statut (spam système ou réouverture).
#[derive(Debug)]
pub struct ReceptionCaps {
    pub open: CanIngest,
    pub status: CanIngest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ingested {
    Message {
        conversation: ConversationId,
    },
    /// Même clé d'idempotence qu'un email déjà ingéré : gardé dans le registre, sans nouveau message (AC-MAIL-IN-2).
    Duplicate,
    /// Cet email a déjà une issue (deux traitements du même email).
    AlreadyDone,
}

pub async fn commit_inbound(pool: &PgPool, r: Received<'_>, caps: ReceptionCaps) -> Result<Ingested, RepoError> {
    let key: [u8; 32] = Sha256::digest(r.email.key.material(r.pending.raw.as_bytes())).into();
    let mut tx = pool.begin().await?;
    // Deux emails de même clé s'attendent : le second voit le premier et devient un doublon.
    sqlx::query("SELECT pg_advisory_xact_lock(('x' || encode(substr($1, 1, 8), 'hex'))::bit(64)::bigint)")
        .bind(&key[..])
        .execute(&mut *tx)
        .await?;
    let done = sqlx::query("SELECT 1 FROM inbound_outcomes WHERE inbound_id = $1::uuid").bind(&r.pending.id);
    if done.fetch_optional(&mut *tx).await?.is_some() {
        return Ok(Ingested::AlreadyDone);
    }
    if sqlx::query("SELECT 1 FROM email_meta WHERE message_id_hash = $1")
        .bind(&key[..])
        .fetch_optional(&mut *tx)
        .await?
        .is_some()
    {
        sqlx::query("INSERT INTO inbound_outcomes (inbound_id, outcome) VALUES ($1::uuid, 'duplicate')")
            .bind(&r.pending.id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Ok(Ingested::Duplicate);
    }
    let contact = contact(&mut tx, &r.email.from).await?;
    let status = effects(r.category).status;
    let (conversation, mismatch) = match r.thread {
        ThreadDecision::Attach { conversation, sender, .. } => {
            let id = conversation.to_string();
            let Some(current) = read(&mut tx, &id).await? else { return Err(RepoError::NotFound) };
            // Spam (D3 de P1-T4) et « inchangé » n'entrent qu'en message ; un fil fermé entre-temps fait recommencer.
            if status == StatusEffect::Reopen {
                let version = current.version();
                match decide(&State::Opened(Box::new(current)), Command::ReceiveMessage { cap: caps.status }, r.now) {
                    Ok(decided) => {
                        let change = Change { decided: &decided, now: r.now, outbox: &[], audit: None };
                        write_change(&mut tx, change, AuditActor::System, version).await?;
                    }
                    Err(DomainError::NoChange) => {}
                    Err(DomainError::InvalidTransition) => return Err(RepoError::StaleVersion),
                    Err(e) => return Err(e.into()),
                }
            }
            (conversation, sender == SenderCheck::Mismatch)
        }
        ThreadDecision::NewLinked { previous, sender } => {
            (open(&mut tx, &r, &contact, Some(previous), caps).await?, sender == SenderCheck::Mismatch)
        }
        // Un expéditeur illisible n'est le contact de personne (D4) : rien d'automatique ne lui répond.
        ThreadDecision::New => (open(&mut tx, &r, &contact, None, caps).await?, r.email.from.address.is_none()),
    };
    let id = conversation.to_string();
    sqlx::query("UPDATE conversations SET updated_at = now() WHERE id = $1::uuid").bind(&id).execute(&mut *tx).await?;
    let message: String = sqlx::query_scalar(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, raw_blob_sha256, created_at)
         VALUES ($1::uuid, 'inbound', $2::uuid, $3, $4, 'epoch'::timestamptz + $5 * interval '1 microsecond')
         RETURNING id::text",
    )
    .bind(&id)
    .bind(&contact)
    .bind(r.email.text.as_deref().unwrap_or_default())
    .bind(&r.pending.raw.as_bytes()[..])
    .bind(r.now.as_unix_micros())
    .fetch_one(&mut *tx)
    .await?;
    let from = r.email.from.address.as_ref().map(EmailAddress::as_str);
    let from = from.or(r.email.from.raw.as_deref()).unwrap_or_default();
    sqlx::query(
        "INSERT INTO email_meta (message_id_pk, rfc_message_id, message_id_hash, raw_sha256, in_reply_to, references_ids,
                                 from_address, to_addresses, auth_results, suspicion, sender_mismatch, category, from_junk,
                                 received_at)
         VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, $8::citext[], $9::jsonb, $10, $11, $12, $13,
                 'epoch'::timestamptz + $14 * interval '1 microsecond')",
    )
    .bind(&message)
    .bind(r.email.message_id.as_deref())
    .bind(&key[..])
    .bind(&r.pending.raw.as_bytes()[..])
    .bind(r.email.in_reply_to.first())
    .bind(&r.email.references)
    .bind(from.chars().take(998).collect::<String>())
    .bind(&r.email.recipients)
    .bind(auth_json(&r.email.auth).to_string())
    .bind(r.email.suspicion.iter().map(|s| suspicion_name(*s)).collect::<Vec<_>>())
    .bind(mismatch)
    .bind(category_name(r.category))
    .bind(r.pending.folder == MailFolder::Junk)
    .bind(r.now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO inbound_outcomes (inbound_id, outcome, message_id) VALUES ($1::uuid, 'ingested', $2::uuid)",
    )
    .bind(&r.pending.id)
    .bind(&message)
    .execute(&mut *tx)
    .await?;
    sqlx::query("SELECT pg_notify('conv_changed', $1)").bind(&id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Ingested::Message { conversation })
}

/// Le contact de l'adresse validée, créé avec un email non vérifié s'il est inconnu (D5) ; sans adresse lisible, un
/// contact sans email, au nom affiché (D4). Aucune fusion automatique.
async fn contact(tx: &mut PgConnection, from: &Sender) -> Result<String, RepoError> {
    let name = from.display_name.as_deref();
    let Some(address) = from.address.as_ref().map(EmailAddress::as_str) else {
        let insert = sqlx::query_scalar("INSERT INTO contacts (display_name) VALUES ($1) RETURNING id::text");
        return Ok(insert.bind(name).fetch_one(&mut *tx).await?);
    };
    // Deux premiers emails d'un même inconnu, traités en même temps, ne créent qu'un contact.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))").bind(address).execute(&mut *tx).await?;
    let known = sqlx::query_scalar("SELECT contact_id::text FROM contact_emails WHERE email = $1::citext");
    if let Some(id) = known.bind(address).fetch_optional(&mut *tx).await? {
        return Ok(id);
    }
    let id: String = sqlx::query_scalar("INSERT INTO contacts (display_name) VALUES ($1) RETURNING id::text")
        .bind(name)
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO contact_emails (email, contact_id) VALUES ($1::citext, $2::uuid)")
        .bind(address)
        .bind(&id)
        .execute(&mut *tx)
        .await?;
    Ok(id)
}

/// Ouvre une conversation par `decide` ; une catégorie spam la passe ensuite en spam système, toujours par `decide`.
async fn open(
    tx: &mut PgConnection,
    r: &Received<'_>,
    contact: &str,
    previous: Option<ConversationId>,
    caps: ReceptionCaps,
) -> Result<ConversationId, RepoError> {
    let id: String = sqlx::query_scalar("SELECT uuidv7()::text").fetch_one(&mut *tx).await?;
    let id = ConversationId::parse(&id).map_err(|_| RepoError::Corrupt)?;
    let command = Command::Open { cap: caps.open, id, sensitivity: Sensitivity::Normal };
    let opened = decide(&State::NotOpened, command, r.now)?;
    let state = apply(&State::NotOpened, opened.events())?;
    let State::Opened(conversation) = &state else { return Err(RepoError::Corrupt) };
    let version = i64::try_from(conversation.version().get()).map_err(|_| RepoError::Corrupt)?;
    sqlx::query(
        "INSERT INTO conversations (id, contact_id, mailbox_id, channel, subject, status, status_since, version,
                                    previous_conversation_id)
         VALUES ($1::uuid, $2::uuid, $3::uuid, 'email', $4, 'open', 'epoch'::timestamptz + $5 * interval '1 microsecond',
                 $6, $7::uuid)",
    )
    .bind(id.to_string())
    .bind(contact)
    .bind(r.pending.mailbox.to_string())
    .bind(&r.email.subject)
    .bind(r.now.as_unix_micros())
    .bind(version)
    .bind(previous.map(|p| p.to_string()))
    .execute(&mut *tx)
    .await?;
    insert_events(tx, &id.to_string(), opened.events(), AuditActor::System, r.now).await?;
    if effects(r.category).status == StatusEffect::MarkSpam {
        let spam = decide(&state, Command::MarkSpamBySystem { cap: caps.status }, r.now)?;
        let change = Change { decided: &spam, now: r.now, outbox: &[], audit: None };
        write_change(tx, change, AuditActor::System, conversation.version()).await?;
    }
    Ok(id)
}

fn category_name(category: Category) -> &'static str {
    match category {
        Category::Human => "human",
        Category::AutoReply(AutoReplySignal::Header) => "auto_reply_header",
        Category::AutoReply(AutoReplySignal::Subject) => "auto_reply_subject",
        Category::Bulk => "bulk",
        Category::Bounce => "bounce",
        Category::ReadReceipt => "read_receipt",
        Category::Spam => "spam",
        Category::Loop => "loop",
    }
}

fn suspicion_name(reason: SuspicionReason) -> &'static str {
    match reason {
        SuspicionReason::DmarcNotPass => "dmarc_not_pass",
        SuspicionReason::AmbiguousFrom => "ambiguous_from",
        SuspicionReason::DisplayNameImpersonation => "display_name_impersonation",
    }
}

/// Verdicts du serveur de confiance en minuscules (`SoftFail` donne `softfail`) ; `{}` si rien n'est vérifié.
fn auth_json(auth: &AuthResults) -> Value {
    let AuthResults::Trusted(verified) = auth else { return json!({}) };
    let mut map = Map::new();
    let verdicts = [("spf", verified.spf), ("dkim", verified.dkim), ("dmarc", verified.dmarc), ("arc", verified.arc)];
    for (method, verdict) in verdicts {
        if let Some(v) = verdict {
            map.insert(method.into(), json!(format!("{v:?}").to_ascii_lowercase()));
        }
    }
    if let Some(domain) = &verified.dmarc_from {
        map.insert("dmarc_from".into(), json!(domain));
    }
    Value::Object(map)
}
