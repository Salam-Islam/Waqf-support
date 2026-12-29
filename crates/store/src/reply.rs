//! Réponse publique mise en file (P1-T9a, EMAIL §4). En une transaction : la décision (`write_change` : verrou, version,
//! événement), l'effet `send_email` de l'outbox et le message `public_reply` en file. Le destinataire n'est pas choisi
//! ici, seulement vérifié : un email du contact de la conversation, qui ne rebondit pas (jamais le `From` ni le
//! `Reply-To` d'un message reçu). L'outbox ne porte que des identifiants : ni adresse, ni corps.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget};
use domain::authz::{CanBulkReply, CanReply};
use domain::decide::{Decided, Event};
use domain::reply::{CancelWindow, ReplyBody};
use domain::response_actions::MacroActions;
use domain::{
    AgentId, BulletinId, ConversationId, ConversationNumber, EmailAddress, MessageId, TagId, Timestamp, Version, limits,
};
use serde_json::json;
use sqlx::{PgConnection, PgPool};

use crate::bulletin_reply;
use crate::conversation::{Change, Committed, OutboxItem, OutboxKind, RepoError, notify, write_change};

/// La conversation `number` (`None` : numéro inconnu).
pub async fn find(pool: &PgPool, number: ConversationNumber) -> Result<Option<ConversationId>, RepoError> {
    let number = i64::try_from(number.get()).map_err(|_| RepoError::Corrupt)?;
    let id: Option<String> = sqlx::query_scalar("SELECT id::text FROM conversations WHERE number = $1")
        .bind(number)
        .fetch_optional(pool)
        .await?;
    id.map(|id| ConversationId::parse(&id).map_err(|_| RepoError::Corrupt)).transpose()
}

/// Une réponse publique est partie, en file, ou au résultat inconnu (en échec, mais peut-être arrivée : une ligne
/// d'outbox `unknown_result`, EMAIL §4.4). Un échec définitif, une réponse retenue (marche parallèle) ou annulée ne
/// comptent pas : le contact n'a rien reçu de l'application.
pub async fn answered(pool: &PgPool, id: ConversationId) -> Result<bool, RepoError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM messages m
          WHERE m.conversation_id = $1::uuid AND m.kind = 'public_reply'
            AND (m.delivery IN ('queued', 'sent')
              OR m.delivery = 'failed' AND EXISTS (SELECT 1 FROM outbox o
                   WHERE o.kind = 'send_email' AND o.message_id = m.id AND o.send_error = 'unknown_result')))",
    )
    .bind(id.to_string())
    .fetch_one(pool)
    .await?)
}

/// Identifiant du futur message, tiré par la base (`uuidv7()`) avant la décision, qui le porte.
pub async fn new_message_id(pool: &PgPool) -> Result<MessageId, RepoError> {
    let id: String = sqlx::query_scalar("SELECT uuidv7()::text").fetch_one(pool).await?;
    MessageId::parse(&id).map_err(|_| RepoError::Corrupt)
}

#[derive(Debug, Clone)]
pub struct QueuedReply<'a> {
    /// Une décision `SendPublicReply` : un seul événement `PublicReplyQueued`.
    pub decided: &'a Decided,
    pub body: &'a ReplyBody,
    pub now: Timestamp,
    /// Actions de la macro insérée (P1-T12e2), gardées avec la réponse et exécutées à la fin du délai d'annulation.
    pub actions: &'a MacroActions,
    /// Délai d'annulation de l'instance (configuration) : la ligne d'outbox ne part pas avant sa fin.
    pub cancel: CancelWindow,
    /// Identifiants des fichiers joints que l'agent a vus sous le champ (P1-T7d2) : le lot doit être celui-là.
    pub files: &'a [String],
}

/// Refusée sans boîte (`NoMailbox`) ou sans email utilisable du contact (`NoRecipient`), avant toute écriture.
pub async fn queue_public_reply(pool: &PgPool, reply: QueuedReply<'_>) -> Result<Committed, RepoError> {
    queue(pool, reply, None).await
}

/// La même réponse, envoyée à toutes les demandes d'un bulletin clos (P4-T4c), une demande par appel : `bulletin_reply`
/// revérifie sous le verrou le droit D24, le lien et l'absence d'une réponse déjà donnée. Le brouillon et les fichiers que
/// l'auteur préparait sur cette demande restent : ils ne partent pas avec elle.
pub async fn queue_bulletin_reply(
    pool: &PgPool,
    reply: QueuedReply<'_>,
    cap: &CanBulkReply,
    bulletin: BulletinId,
) -> Result<Committed, RepoError> {
    queue(pool, reply, Some((cap, bulletin))).await
}

async fn queue(
    pool: &PgPool,
    reply: QueuedReply<'_>,
    group: Option<(&CanBulkReply, BulletinId)>,
) -> Result<Committed, RepoError> {
    let [Event::PublicReplyQueued { author, message }] = reply.decided.events() else {
        return Err(RepoError::Unsupported);
    };
    let expected = reply.decided.expected_version().ok_or(RepoError::Unsupported)?;
    if group.is_some_and(|(cap, _)| cap.agent() != *author) {
        return Err(RepoError::ActorMismatch);
    }
    let audit = group.map(|(cap, bulletin)| bulletin_reply::audit_entry(cap, bulletin)).transpose()?;
    let id = reply.decided.conversation().to_string();
    let mut tx = pool.begin().await?;
    let found: Option<(Option<String>,)> = sqlx::query_as(
        "SELECT m.reply_domain FROM conversations c LEFT JOIN mailboxes m ON m.id = c.mailbox_id
         WHERE c.id = $1::uuid FOR UPDATE OF c",
    )
    .bind(&id)
    .fetch_optional(&mut *tx)
    .await?;
    let (domain,) = found.ok_or(RepoError::NotFound)?;
    let domain = domain.ok_or(RepoError::NoMailbox)?;
    // Marche parallèle (P2-T10a) : verrou partagé de la boîte ; un changement de mode en cours se termine avant, et
    // celui qui suit voit cette réponse (il la retient s'il faut).
    sqlx::query(
        "SELECT 1 FROM mailboxes WHERE id = (SELECT mailbox_id FROM conversations WHERE id = $1::uuid) FOR KEY SHARE",
    )
    .bind(&id)
    .execute(&mut *tx)
    .await?;
    if let Some((cap, bulletin)) = group {
        bulletin_reply::check(&mut tx, cap, bulletin, &id, reply.now).await?;
    }
    // Le destinataire est celui que la page affiche ; une adresse que l'envoi refuserait ne met rien en file. Il est
    // figé dans la ligne d'outbox : la réponse part à l'adresse que l'agent a vue, même si le contact change ensuite.
    let recipient = crate::recipient::primary(&mut tx, &id).await?.map(|r| r.email);
    let recipient = recipient.filter(|r| EmailAddress::parse(r).is_ok()).ok_or(RepoError::NoRecipient)?;
    // `Message-ID` fixé avant la mise en file (EMAIL §4.1) : un renvoi après un résultat inconnu garde le même.
    let item = OutboxItem {
        kind: OutboxKind::SendEmail,
        idempotency_key: format!("send_email:{message}"),
        payload: json!({
            "message_id": message.to_string(),
            "conversation_id": id,
            "rfc_message_id": format!("<{message}@{domain}>"),
        }),
        message_id: Some(*message),
        recipient: Some(recipient),
    };
    let outbox = std::slice::from_ref(&item);
    let change = Change { decided: reply.decided, now: reply.now, outbox, audit: audit.as_ref() };
    let committed = write_change(&mut tx, change, AuditActor::Agent(*author), expected).await?;
    // Le brouillon de l'IA dont vient ce texte (P6-T5b2c) ; jamais pour une réponse groupée.
    let draft = match group {
        Some(_) => None,
        None => crate::ai_runs::borrowed(&mut tx, &id, reply.body.as_str()).await?,
    };
    sqlx::query(
        "INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery, created_at, bulletin_id, ai_draft_run_id)
         VALUES ($1::uuid, $2::uuid, 'public_reply', $3::uuid, $4, 'queued',
                 'epoch'::timestamptz + $5 * interval '1 microsecond', $6::uuid, $7::uuid)",
    )
    .bind(message.to_string())
    .bind(&id)
    .bind(author.to_string())
    .bind(reply.body.as_str())
    .bind(reply.now.as_unix_micros())
    .bind(group.map(|(_, bulletin)| bulletin.as_uuid().to_string()))
    .bind(draft)
    .execute(&mut *tx)
    .await?;
    // Délai d'annulation (F-MAIL-OUT-4) : la ligne ne part pas avant sa fin.
    sqlx::query(
        "UPDATE outbox SET not_before = 'epoch'::timestamptz + $2 * interval '1 microsecond' + $3 * interval '1 second',
                           next_attempt_at = 'epoch'::timestamptz + $2 * interval '1 microsecond' + $3 * interval '1 second'
         WHERE idempotency_key = $1",
    )
    .bind(&item.idempotency_key)
    .bind(reply.now.as_unix_micros())
    .bind(i64::try_from(reply.cancel.secs()).map_err(|_| RepoError::Corrupt)?)
    .execute(&mut *tx)
    .await?;
    if !reply.actions.is_empty() {
        let (tags, assign, status) = reply.actions.to_parts();
        sqlx::query(
            "INSERT INTO reply_actions (message_id, agent_id, tags, assign, status) VALUES ($1::uuid, $2::uuid, $3::uuid[], $4, $5)",
        )
        .bind(message.to_string())
        .bind(author.to_string())
        .bind(&tags)
        .bind(assign)
        .bind(status)
        .execute(&mut *tx)
        .await?;
    }
    if group.is_none() {
        // Les fichiers joints par l'auteur partent avec elle (P1-T7d2).
        crate::reply_files::attach(&mut tx, *author, reply.decided.conversation(), *message, reply.files).await?;
        // Le brouillon de l'auteur est parti avec la réponse (P1-T12f).
        crate::drafts::sent(&mut tx, *author, reply.decided.conversation(), committed.version, reply.now).await?;
    }
    tx.commit().await?;
    Ok(committed)
}

/// Version de la demande, que renvoi et annulation ne changent pas : la page saura si un collègue l'a changée.
async fn version(tx: &mut sqlx::PgConnection, conversation: &str) -> Result<Version, RepoError> {
    let version: i64 = sqlx::query_scalar("SELECT version FROM conversations WHERE id = $1::uuid")
        .bind(conversation)
        .fetch_one(tx)
        .await?;
    u64::try_from(version).ok().and_then(|v| Version::new(v).ok()).ok_or(RepoError::Corrupt)
}

/// Renvoi humain d'une réponse dont le résultat d'envoi est inconnu (P1-T9c2, EMAIL §4.4). Réservé à ce seul cas : le
/// message est en échec, sa dernière ligne d'outbox est terminée en `unknown_result`, la limite de renvois n'est pas
/// atteinte, et la boîte envoie (refus en marche parallèle, P2-T10a). Une nouvelle ligne d'outbox reprend la charge utile, donc le même `Message-ID` (le client ne verra qu'un
/// message si le premier est arrivé). Le verrou de la conversation sérialise deux clics ; l'audit est dans la même
/// transaction, sans contenu : l'agent et le message seulement.
pub async fn resend_unknown(
    pool: &PgPool,
    cap: &CanReply,
    conversation: &ConversationId,
    message: &MessageId,
    now: Timestamp,
) -> Result<Version, RepoError> {
    let target = AuditTarget::new("message", message.as_uuid()).map_err(|_| RepoError::Corrupt)?;
    let (conversation, message) = (conversation.to_string(), message.to_string());
    let mut tx = pool.begin().await?;
    let locked: Option<i32> = sqlx::query_scalar("SELECT 1 FROM conversations WHERE id = $1::uuid FOR UPDATE")
        .bind(&conversation)
        .fetch_optional(&mut *tx)
        .await?;
    locked.ok_or(RepoError::NotFound)?;
    // Marche parallèle (P2-T10a) : verrou partagé de la boîte, comme la mise en file ; un changement de mode en cours se
    // termine avant, et le mode lu ensuite est le sien.
    sqlx::query(
        "SELECT 1 FROM mailboxes WHERE id = (SELECT mailbox_id FROM conversations WHERE id = $1::uuid) FOR KEY SHARE",
    )
    .bind(&conversation)
    .execute(&mut *tx)
    .await?;
    let last: Option<(serde_json::Value, Option<String>, i64)> = sqlx::query_as(
        "SELECT o.payload, o.recipient, (SELECT count(*) FROM outbox r WHERE r.kind = 'send_email' AND r.message_id = m.id)
         FROM messages m
         JOIN LATERAL (SELECT payload, recipient, send_error, dead_at FROM outbox
                       WHERE kind = 'send_email' AND message_id = m.id
                       ORDER BY created_at DESC, id DESC LIMIT 1) o ON true
         WHERE m.id = $1::uuid AND m.conversation_id = $2::uuid AND m.kind = 'public_reply' AND m.delivery = 'failed'
           AND o.send_error = 'unknown_result' AND o.dead_at IS NOT NULL
           AND EXISTS (SELECT 1 FROM conversations c JOIN mailboxes b ON b.id = c.mailbox_id
                       WHERE c.id = m.conversation_id AND b.send_mode = 'live')",
    )
    .bind(&message)
    .bind(&conversation)
    .fetch_optional(&mut *tx)
    .await?;
    let (payload, frozen, rows) = last.ok_or(RepoError::NotResendable)?;
    if rows > i64::from(limits::REPLY_RESEND_MAX) {
        return Err(RepoError::NotResendable);
    }
    // Le renvoi garde l'adresse figée de la ligne précédente ; une ancienne ligne (sans adresse figée) prend celle du moment.
    // Une adresse figée qui n'est plus une adresse utilisable de ce contact (retirée, ou qui rebondit) ne reçoit rien.
    let recipient = match frozen {
        Some(frozen) => {
            let usable: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM contact_emails e JOIN conversations c ON c.contact_id = e.contact_id
                                WHERE c.id = $1::uuid AND e.email = $2::citext AND e.status <> 'bouncing')
                     OR EXISTS (SELECT 1 FROM contacts k JOIN conversations c ON c.contact_id = k.id
                                WHERE c.id = $1::uuid AND c.channel = 'widget' AND k.unverified_email = $2::citext)",
            )
            .bind(&conversation)
            .bind(&frozen)
            .fetch_one(&mut *tx)
            .await?;
            usable.then_some(frozen)
        }
        None => crate::recipient::primary(&mut tx, &conversation).await?.map(|r| r.email),
    };
    let recipient = recipient.filter(|r| EmailAddress::parse(r).is_ok()).ok_or(RepoError::NoRecipient)?;
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, not_before, next_attempt_at, signatures,
                             tool_name, language)
         SELECT 'send_email', $1, $2, $4::uuid, $5, 'epoch'::timestamptz + $3 * interval '1 microsecond',
                'epoch'::timestamptz + $3 * interval '1 microsecond',
                ARRAY[signature_fr, signature_ar, signature_en]::text[], tool_name,
                (SELECT coalesce(c.language, t.responses_unknown_lang) FROM conversations c, team_settings t WHERE c.id = $6::uuid)
         FROM service_settings",
    )
    .bind(format!("send_email:{message}:{rows}"))
    .bind(&payload)
    .bind(now.as_unix_micros())
    .bind(&message)
    .bind(&recipient)
    .bind(&conversation)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE messages SET delivery = 'queued' WHERE id = $1::uuid").bind(&message).execute(&mut *tx).await?;
    let entry = AuditEntry {
        actor: AuditActor::Agent(cap.agent()),
        action: AuditCode::from_static("reply.resent").map_err(|_| RepoError::Corrupt)?,
        target: Some(target),
        ip_hash: None,
        details: AuditDetails::default(),
    };
    notify(&mut tx, &conversation).await?;
    crate::audit::append(&mut tx, &entry).await?;
    let version = version(&mut tx, &conversation).await?;
    tx.commit().await?;
    Ok(version)
}

/// Annulation d'une réponse mise en file (P1-T9c3, F-MAIL-OUT-4) : seulement par son auteur, avant la fin du délai de 10 s et avant
/// qu'un travailleur ait réservé la ligne (`attempts = 0`). Le verrou de ligne de PostgreSQL tranche la course : si le
/// travailleur réserve en premier, cette mise à jour ne trouve plus la ligne ; sinon il l'ignore (`SKIP LOCKED`).
/// L'audit est dans la même transaction, sans contenu.
pub async fn cancel_queued(
    pool: &PgPool,
    cap: &CanReply,
    conversation: &ConversationId,
    message: &MessageId,
    now: Timestamp,
) -> Result<Version, RepoError> {
    let target = AuditTarget::new("message", message.as_uuid()).map_err(|_| RepoError::Corrupt)?;
    let mut tx = pool.begin().await?;
    let done: Option<String> = sqlx::query_scalar(
        "UPDATE outbox o SET cancelled_at = 'epoch'::timestamptz + $3 * interval '1 microsecond'
         FROM messages m
         WHERE o.kind = 'send_email' AND o.message_id = $1::uuid AND m.id = $1::uuid AND m.conversation_id = $2::uuid
           AND m.kind = 'public_reply' AND m.delivery = 'queued' AND m.author_agent_id = $4::uuid
           AND o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL AND o.attempts = 0
           AND o.not_before > 'epoch'::timestamptz + $3 * interval '1 microsecond'
         RETURNING o.id::text",
    )
    .bind(message.to_string())
    .bind(conversation.to_string())
    .bind(now.as_unix_micros())
    .bind(cap.agent().to_string())
    .fetch_optional(&mut *tx)
    .await?;
    done.ok_or(RepoError::NotCancellable)?;
    sqlx::query("UPDATE messages SET delivery = 'cancelled' WHERE id = $1::uuid")
        .bind(message.to_string())
        .execute(&mut *tx)
        .await?;
    // Les fichiers joints reviennent au brouillon de l'auteur, avec le texte (P1-T7d2).
    crate::reply_files::release(&mut tx, &message.to_string(), now).await?;
    let entry = AuditEntry {
        actor: AuditActor::Agent(cap.agent()),
        action: AuditCode::from_static("reply.cancelled").map_err(|_| RepoError::Corrupt)?,
        target: Some(target),
        ip_hash: None,
        details: AuditDetails::default(),
    };
    notify(&mut tx, &conversation.to_string()).await?;
    crate::audit::append(&mut tx, &entry).await?;
    let version = version(&mut tx, &conversation.to_string()).await?;
    tx.commit().await?;
    Ok(version)
}

/// Actions de macro d'une réponse, prises pour être exécutées (P1-T12e3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakenActions {
    pub author: AgentId,
    pub conversation: ConversationId,
    pub actions: MacroActions,
}

/// Ligne lue de `reply_actions` : auteur, demande, étiquettes, assignation, statut.
type TakenRow = (String, String, Vec<String>, Option<String>, Option<String>);

/// Les réponses parties depuis un jour au plus (`SETTLE_GIVE_UP_SECS`) dont les actions de macro n'ont pas été prises, la
/// plus ancienne d'abord, au plus `SETTLE_BATCH_MAX`. Au-delà d'un jour, la demande a vécu : les appliquer surprendrait.
pub async fn waiting_actions(pool: &PgPool, now: Timestamp) -> Result<Vec<String>, RepoError> {
    Ok(sqlx::query_scalar(
        "SELECT r.message_id::text FROM reply_actions r JOIN messages m ON m.id = r.message_id AND m.delivery = 'sent'
         JOIN conversation_events e ON e.conversation_id = m.conversation_id AND e.type = 'PublicReplySent'
              AND e.payload->>'message_id' = m.id::text
         WHERE r.applied_at IS NULL
           AND e.at > 'epoch'::timestamptz + $1 * interval '1 microsecond' - $2 * interval '1 second'
         ORDER BY e.at, e.id LIMIT $3",
    )
    .bind(now.as_unix_micros())
    .bind(i64::try_from(limits::SETTLE_GIVE_UP_SECS).map_err(|_| RepoError::Corrupt)?)
    .bind(i64::from(limits::SETTLE_BATCH_MAX))
    .fetch_all(pool)
    .await?)
}

/// La demande a-t-elle été assignée depuis la mise en file de la réponse `reply` ? Même ordre que `since_queued`.
pub async fn assigned_since(pool: &PgPool, conversation: ConversationId, reply: &MessageId) -> Result<bool, RepoError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM conversation_events
                        WHERE conversation_id = $1::uuid AND type = 'Assigned' AND id > $2::uuid)",
    )
    .bind(conversation.to_string())
    .bind(reply.to_string())
    .fetch_one(pool)
    .await?)
}

/// Un collègue a-t-il retiré l'étiquette `tag` (ou une étiquette fusionnée en elle) depuis la mise en file de la réponse
/// `reply` ? Même ordre que `since_queued`. Les retraits écrits par une fusion ne comptent pas.
pub async fn untagged_since(
    pool: &PgPool,
    conversation: ConversationId,
    reply: &MessageId,
    tag: TagId,
) -> Result<bool, RepoError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM conversation_events WHERE conversation_id = $1::uuid AND type = 'Untagged'
                        AND id > $2::uuid AND NOT payload ? 'merged'
                        AND payload->>'tag_id' IN (SELECT id::text FROM tags WHERE id = $3::uuid OR merged_into = $3::uuid))",
    )
    .bind(conversation.to_string())
    .bind(reply.to_string())
    .bind(tag.as_uuid().to_string())
    .fetch_one(pool)
    .await?)
}

/// Prend les actions de la réponse `message` qui n'ont pas encore été prises (`applied_at` écrit) : une seule fois,
/// même si deux travailleurs passent, et seulement pour une réponse partie (`delivery = 'sent'`) de leur auteur.
/// `None` sans action, déjà prises, ou réponse pas encore partie, annulée ou en échec. Une forme illisible est `Corrupt`.
/// Dans la transaction de l'appelant, qui valide une fois le compte de l'auteur lu : une gêne passagère rend la ligne.
pub async fn take_actions(
    tx: &mut PgConnection,
    message: &str,
    now: Timestamp,
) -> Result<Option<TakenActions>, RepoError> {
    let row: Option<TakenRow> = sqlx::query_as(
        "UPDATE reply_actions r SET applied_at = 'epoch'::timestamptz + $2 * interval '1 microsecond'
         FROM messages m
         WHERE r.message_id = $1::uuid AND m.id = r.message_id AND r.applied_at IS NULL
           AND m.kind = 'public_reply' AND m.delivery = 'sent' AND m.author_agent_id = r.agent_id
         RETURNING r.agent_id::text, m.conversation_id::text,
             ARRAY(SELECT coalesce(g.merged_into, x.tag)::text FROM unnest(r.tags) WITH ORDINALITY AS x(tag, n)
                   LEFT JOIN tags g ON g.id = x.tag ORDER BY x.n),
             r.assign, r.status",
    )
    .bind(message)
    .bind(now.as_unix_micros())
    .fetch_optional(tx)
    .await?;
    let Some((author, conversation, tags, assign, status)) = row else { return Ok(None) };
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    let actions = MacroActions::parse(&tags, assign.as_deref(), status.as_deref()).map_err(|_| RepoError::Corrupt)?;
    Ok(Some(TakenActions {
        author: AgentId::parse(&author).map_err(|_| RepoError::Corrupt)?,
        conversation: ConversationId::parse(&conversation).map_err(|_| RepoError::Corrupt)?,
        actions,
    }))
}
