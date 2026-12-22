//! Marche parallèle d'une boîte (P2-T10a, EMAIL §4.6) : le mode d'envoi se change seulement par une commande lancée sur
//! le serveur (`app mailbox-send-mode`), jamais par une route. Dans une seule transaction : le mode, la retenue de toutes
//! les réponses de la boîte qui attendent encore (dans un sens comme dans l'autre : rien de ce qui a été écrit avant le
//! geste ne part après lui) et la ligne d'audit. Une réponse déjà remise au travailleur d'envoi (bail en cours) n'est
//! pas touchée : elle finit son envoi.
//!
//! Limite connue : le rôle SQL `app_rw` peut écrire `mailboxes.send_mode` ; la règle tient au code (aucune route ne
//! l'écrit), comme pour les propriétaires (`store::owners`).

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget, AuditValue};
use domain::ids::MailboxId;
use domain::mailbox::SendMode;
use domain::{EmailAddress, Timestamp};
use sqlx::{Connection, PgConnection};

use crate::audit;

#[derive(Debug, thiserror::Error)]
pub enum SendModeError {
    #[error("aucune boîte avec cette adresse")]
    NoMailbox,
    #[error("la boîte est déjà dans ce mode")]
    AlreadySet,
    #[error("base de données ({code:?})")]
    Database { code: Option<String> },
    #[error(transparent)]
    Audit(#[from] audit::AuditStoreError),
    #[error("ligne illisible ou audit refusé")]
    Corrupt,
}

impl From<sqlx::Error> for SendModeError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database { code: error.as_database_error().and_then(|e| e.code()).map(|c| c.into_owned()) }
    }
}

/// Ce que le geste a changé : la boîte et le nombre de réponses retenues.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendModeChange {
    pub mailbox: MailboxId,
    pub held: u64,
}

/// Passe la boîte de cette adresse dans le mode `mode`. Refusé sans rien écrire si la boîte n'existe pas ou y est déjà.
pub async fn set(
    conn: &mut PgConnection,
    address: &EmailAddress,
    mode: SendMode,
    now: Timestamp,
) -> Result<SendModeChange, SendModeError> {
    let mut tx = conn.begin().await?;
    // Verrou de la boîte : deux gestes simultanés se suivent, et le second voit le mode écrit par le premier.
    let row: Option<(String, String)> =
        sqlx::query_as("SELECT id::text, send_mode FROM mailboxes WHERE address = $1 FOR UPDATE")
            .bind(address.as_str())
            .fetch_optional(&mut *tx)
            .await?;
    let (id, from) = row.ok_or(SendModeError::NoMailbox)?;
    let from = SendMode::parse(&from).map_err(|_| SendModeError::Corrupt)?;
    if from == mode {
        return Err(SendModeError::AlreadySet);
    }
    let mailbox = MailboxId::parse(&id).map_err(|_| SendModeError::Corrupt)?;
    sqlx::query("UPDATE mailboxes SET send_mode = $2 WHERE id = $1::uuid")
        .bind(&id)
        .bind(mode.as_str())
        .execute(&mut *tx)
        .await?;
    let held = sqlx::query(
        "WITH held AS (UPDATE outbox o SET cancelled_at = ('epoch'::timestamptz + $2::bigint * interval '1 microsecond'), held_at = ('epoch'::timestamptz + $2::bigint * interval '1 microsecond')
                       FROM messages m JOIN conversations c ON c.id = m.conversation_id
                       WHERE m.id = o.message_id AND c.mailbox_id = $1::uuid AND m.delivery = 'queued'
                         AND o.kind = 'send_email' AND o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL AND o.lease_until IS NULL
                       RETURNING o.message_id)
         UPDATE messages SET delivery = 'held' FROM held WHERE messages.id = held.message_id",
    )
    .bind(&id)
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let corrupt = |_| SendModeError::Corrupt;
    let mut details = AuditDetails::new();
    let code = |text: &'static str| AuditCode::from_static(text).map_err(corrupt);
    details.insert(code("from")?, AuditValue::Code(code(from.as_str())?)).map_err(corrupt)?;
    details.insert(code("to")?, AuditValue::Code(code(mode.as_str())?)).map_err(corrupt)?;
    details
        .insert(code("held")?, AuditValue::Int(i64::try_from(held).map_err(|_| SendModeError::Corrupt)?))
        .map_err(corrupt)?;
    let entry = AuditEntry {
        actor: AuditActor::System,
        action: code("mailbox.send_mode.changed")?,
        target: Some(AuditTarget::new("mailbox", mailbox.as_uuid()).map_err(corrupt)?),
        ip_hash: None,
        details,
    };
    audit::append(&mut tx, &entry).await?;
    tx.commit().await?;
    Ok(SendModeChange { mailbox, held })
}
