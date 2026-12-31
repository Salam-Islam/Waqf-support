//! Marche parallèle d'une boîte (P2-T10a, EMAIL §4.6) : le mode d'envoi se change seulement par une commande lancée sur
//! le serveur (`app mailbox-send-mode`), jamais par une route. Dans une seule transaction : la boîte prise `FOR UPDATE`
//! en premier (le travailleur d'envoi et la mise en file la prennent en partage : ils attendent la fin du changement),
//! le mode, la retenue de toutes les réponses de la boîte qui attendent encore (dans un sens comme dans l'autre : rien de
//! ce qui a été écrit avant le geste ne part après lui ; au plus `SEND_MODE_HOLD_MAX`) et la ligne d'audit. Couper
//! l'envoi alors que des réponses attendent est refusé sans `Waiting::Hold`. Une réponse déjà remise au travailleur
//! d'envoi (bail en cours) n'est pas touchée : elle finit son envoi.
//!
//! Garanti par la base (migration 0064) : une retenue est définitive, même pour le rôle de l'application. Limite connue :
//! ce rôle peut écrire `mailboxes.send_mode` et de nouvelles lignes d'outbox ; un web compromis pourrait donc rallumer
//! l'envoi d'une boîte et faire partir de nouvelles réponses, jamais une réponse déjà retenue. La règle « seulement par
//! la commande » tient au code (aucune route ne l'écrit), comme pour les propriétaires (`store::owners`).

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget, AuditValue};
use domain::ids::MailboxId;
use domain::mailbox::SendMode;
use domain::{EmailAddress, Timestamp, limits};
use sqlx::{Connection, PgConnection};

use crate::audit;

#[derive(Debug, thiserror::Error)]
pub enum SendModeError {
    #[error("aucune boîte avec cette adresse")]
    NoMailbox,
    #[error("la boîte est déjà dans ce mode")]
    AlreadySet,
    /// Couper l'envoi retiendrait pour toujours ces réponses en attente : refus sans accord explicite (`Waiting::Hold`).
    #[error(
        "{0} réponse(s) en attente seraient retenues pour toujours : vider la file d'abord, ou confirmer (--force)"
    )]
    Waiting(u64),
    /// Plus de réponses en attente que `SEND_MODE_HOLD_MAX` : refus sans rien écrire. Le message dit comment en sortir.
    #[error(
        "plus de {max} réponses en attente pour cette boîte : rien n'a changé. Le travailleur d'envoi (envoi allumé) \
         les envoie si la boîte est en service, ou les retient par {batch} à chaque passage si elle est en marche parallèle ; \
         relancer la commande quand il en reste {max} au plus. Envoi éteint (à l'écran, ou par send_replies = false), rien ne bouge : voir OPERATIONS §2",
        max = limits::SEND_MODE_HOLD_MAX,
        batch = limits::HOLD_BATCH_MAX
    )]
    TooMany,
    #[error("base de données ({code:?})")]
    Database { code: Option<String> },
    #[error(transparent)]
    Audit(#[from] audit::AuditStoreError),
    #[error("ligne illisible ou audit refusé")]
    Corrupt,
}

impl From<sqlx::Error> for SendModeError {
    fn from(error: sqlx::Error) -> Self {
        crate::tally::note_error(&error);
        Self::Database { code: error.as_database_error().and_then(|e| e.code()).map(|c| c.into_owned()) }
    }
}

/// Que faire des réponses en attente quand on coupe l'envoi (vers `Parallel`) : refuser le changement, ou les retenir.
/// Vers `Live`, ce qui attend a été écrit pendant la marche parallèle et est toujours retenu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Waiting {
    Refuse,
    Hold,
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
    waiting: Waiting,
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
    let max = i64::from(limits::SEND_MODE_HOLD_MAX);
    // Réponses en attente de la boîte, comptées jusqu'à la borne + 1. La mise en file prend la boîte en partage : aucune
    // nouvelle réponse ne s'ajoute tant que ce verrou est tenu.
    // Même sélection que la retenue plus bas : réponses de la boîte qui attendent encore, hors bail en cours.
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM (SELECT o.id FROM outbox o JOIN messages m ON m.id = o.message_id JOIN conversations c ON c.id = m.conversation_id
                      WHERE c.mailbox_id = $1::uuid AND m.delivery = 'queued' AND o.kind = 'send_email'
                        AND o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL AND o.lease_until IS NULL
                      ORDER BY o.id LIMIT $2) AS pending",
    )
        .bind(&id)
        .bind(max + 1)
        .fetch_one(&mut *tx)
        .await?;
    if pending > max {
        return Err(SendModeError::TooMany);
    }
    if mode == SendMode::Parallel && waiting == Waiting::Refuse && pending > 0 {
        return Err(SendModeError::Waiting(u64::try_from(pending).map_err(|_| SendModeError::Corrupt)?));
    }
    sqlx::query("UPDATE mailboxes SET send_mode = $2 WHERE id = $1::uuid")
        .bind(&id)
        .bind(mode.as_str())
        .execute(&mut *tx)
        .await?;
    let held: Vec<String> = sqlx::query_scalar(
        "WITH due AS (SELECT o.id FROM outbox o JOIN messages m ON m.id = o.message_id JOIN conversations c ON c.id = m.conversation_id
                      WHERE c.mailbox_id = $1::uuid AND m.delivery = 'queued' AND o.kind = 'send_email'
                        AND o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL AND o.lease_until IS NULL
                      ORDER BY o.id LIMIT $2 FOR UPDATE OF o),
              held AS (UPDATE outbox o SET cancelled_at = ('epoch'::timestamptz + $3::bigint * interval '1 microsecond'),
                                           held_at = ('epoch'::timestamptz + $3::bigint * interval '1 microsecond')
                       FROM due WHERE o.id = due.id RETURNING o.message_id)
         UPDATE messages SET delivery = 'held' FROM held WHERE messages.id = held.message_id RETURNING messages.id::text",
    )
    .bind(&id)
    .bind(max)
    .bind(now.as_unix_micros())
    .fetch_all(&mut *tx)
    .await?;
    // Accusés de réception en file (P1-T16a) : retenus aussi, sans être comptés ni demander `--force`.
    sqlx::query(
        "UPDATE outbox o SET cancelled_at = t.now, held_at = t.now
         FROM (SELECT 'epoch'::timestamptz + $2::bigint * interval '1 microsecond' AS now) t, messages m
              JOIN conversations c ON c.id = m.conversation_id
         WHERE m.id = o.message_id AND c.mailbox_id = $1::uuid AND o.kind = 'ack_email' AND o.sent_at IS NULL
           AND o.cancelled_at IS NULL AND o.dead_at IS NULL AND o.lease_until IS NULL",
    )
    .bind(&id)
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    crate::send::audit_held(&mut tx, &held).await.map_err(|_| SendModeError::Corrupt)?;
    let held = u64::try_from(held.len()).map_err(|_| SendModeError::Corrupt)?;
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
