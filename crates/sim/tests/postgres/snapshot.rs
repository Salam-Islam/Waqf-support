//! L'état complet que le modèle et PostgreSQL doivent partager, lu d'un côté dans `MemoryRepo`, de l'autre par des
//! requêtes directes (jamais par le code testé, sauf la relecture d'une demande, `PgRepo::load`).

use std::collections::{BTreeMap, BTreeSet};

use domain::conversation::Actor;
use domain::decide::{Conversation, Event};
use domain::{ConversationId, Timestamp};
use serde_json::Value;
use sim::memory::{DeadReason, Delivery, MemoryRepo, ReplyState, Subject};
use sqlx::PgPool;
use store::conversation::{OutboxKind, PgRepo, event_record};

use crate::gate::Error;

/// Un email inscrit au registre de réception : combien de débuts restés sans retour, et son issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registered {
    pub sha: Vec<u8>,
    pub starts: i16,
    pub outcome: Option<Settled>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settled {
    Ingested(ConversationId),
    Duplicate,
    Failed,
}

/// Un événement du journal : son type, sa charge, et qui l'a fait (`agent <identifiant>` ou `system`).
pub type Fact = (String, Value, String);

#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub registry: Vec<Registered>,
    pub conversations: BTreeMap<ConversationId, (Conversation, Timestamp)>,
    pub events: BTreeMap<ConversationId, Vec<Fact>>,
    pub inbound: BTreeMap<ConversationId, i64>,
    pub replies: BTreeMap<String, (ConversationId, String)>,
    /// Genre et livraison de chaque ligne, par clé.
    pub outbox: BTreeMap<String, (String, Delivery)>,
    /// Réponses dont la copie attend d'être déposée dans « Envoyés » (P1-T9b3) : celles dont l'envoi est inscrit, aucune
    /// autre. Le dépôt n'est pas simulé : ces lignes ne bougent plus.
    pub copies: BTreeSet<String>,
}

impl Snapshot {
    /// La première différence, assez précise pour la comprendre ; `None` : états égaux.
    pub fn difference(&self, real: &Self) -> Option<String> {
        fn maps<K: Ord + std::fmt::Debug, V: PartialEq + std::fmt::Debug>(
            name: &str,
            model: &BTreeMap<K, V>,
            real: &BTreeMap<K, V>,
        ) -> Option<String> {
            let key = model.keys().chain(real.keys()).find(|k| model.get(k) != real.get(k))?;
            Some(format!("{name} {key:?}\n  modèle : {:?}\n  réel   : {:?}", model.get(key), real.get(key)))
        }
        let registry = || {
            let (model, real) = (&self.registry, &real.registry);
            let index = (0..model.len().max(real.len())).find(|i| model.get(*i) != real.get(*i))?;
            let show = |r: Option<&Registered>| format!("{:?}", r.map(|r| (r.starts, r.outcome)));
            Some(format!("email {index}\n  modèle : {}\n  réel   : {}", show(model.get(index)), show(real.get(index))))
        };
        registry()
            .or_else(|| maps("demande", &self.conversations, &real.conversations))
            .or_else(|| {
                // Seulement à partir du premier événement différent : un journal entier ne se lit pas.
                let (id, model) = self.events.iter().find(|(id, events)| real.events.get(id) != Some(events))?;
                let real = real.events.get(id).cloned().unwrap_or_default();
                let same = model.iter().zip(&real).take_while(|(a, b)| a == b).count();
                Some(format!("journal {id}\n  modèle : {:?}\n  réel   : {:?}", model.get(same..), real.get(same..)))
            })
            .or_else(|| maps("messages reçus", &self.inbound, &real.inbound))
            .or_else(|| maps("réponse", &self.replies, &real.replies))
            .or_else(|| maps("outbox", &self.outbox, &real.outbox))
            .or_else(|| {
                let id = self.copies.symmetric_difference(&real.copies).next()?;
                Some(format!("copie de {id} : modèle {}, réel {}", self.copies.contains(id), real.copies.contains(id)))
            })
    }
}

fn kind_name(kind: OutboxKind) -> &'static str {
    match kind {
        OutboxKind::SendEmail => "send_email",
        OutboxKind::AckEmail => "ack_email",
        OutboxKind::NotifyAgent => "notify_agent",
        OutboxKind::AiTask => "ai_task",
        OutboxKind::Webhook => "webhook",
    }
}

pub fn model(repo: &MemoryRepo, registry: &[Registered]) -> Snapshot {
    let rows = repo.conversations();
    let events = |id: ConversationId| {
        let fact = |(event, by): &(Event, Actor)| {
            let (kind, payload) = event_record(event);
            let by = match by {
                Actor::Agent(id) => format!("agent {id}"),
                Actor::System => "system".to_owned(),
            };
            (kind.to_owned(), payload, by)
        };
        repo.events_of(id).iter().map(fact).collect()
    };
    let mut inbound: BTreeMap<ConversationId, i64> = BTreeMap::new();
    for id in repo.emails().into_values() {
        *inbound.entry(id).or_default() += 1;
    }
    let state = |s: ReplyState| match s {
        ReplyState::Queued => "queued",
        ReplyState::Sent => "sent",
        ReplyState::Failed => "failed",
        ReplyState::Cancelled => "cancelled",
    };
    Snapshot {
        registry: registry.to_vec(),
        events: rows.iter().map(|(id, ..)| (*id, events(*id))).collect(),
        conversations: rows.into_iter().map(|(id, c, since)| (id, (c, since))).collect(),
        inbound,
        replies: repo
            .replies()
            .into_iter()
            .map(|(id, r)| (id.to_string(), (r.conversation, state(r.state).to_owned())))
            .collect(),
        copies: repo
            .outbox()
            .into_iter()
            .filter_map(|o| match (o.subject, o.delivery) {
                (Subject::Reply(message), Delivery::Sent) => Some(message.to_string()),
                _ => None,
            })
            .collect(),
        outbox: repo.outbox().into_iter().map(|o| (o.key, (kind_name(o.kind).to_owned(), o.delivery))).collect(),
    }
}

/// Demandes déjà relues, avec la marque de leur ligne (`xmin`, qui change à **toute** écriture) et leurs tags : seules
/// celles qui ont changé sont relues.
pub type Known = BTreeMap<ConversationId, (String, Conversation)>;

type InboundRow = (Vec<u8>, i16, Option<String>, Option<String>);
type OutboxRow = (String, String, i32, i64, Option<i64>, bool, bool, bool, Option<String>);

/// L'état de la base, par la connexion d'administration (hors du relais). Chaque demande doit commencer par
/// `ConversationOpened`, que le modèle n'écrit pas.
pub async fn real(admin: &PgPool, known: &mut Known) -> Result<Snapshot, Error> {
    let registered: Vec<InboundRow> = sqlx::query_as(
        "SELECT i.raw_sha256, coalesce(s.starts, 0::smallint), o.outcome, m.conversation_id::text
         FROM inbound_emails i LEFT JOIN inbound_starts s ON s.inbound_id = i.id
         LEFT JOIN inbound_outcomes o ON o.inbound_id = i.id LEFT JOIN messages m ON m.id = o.message_id
         ORDER BY i.id",
    )
    .fetch_all(admin)
    .await?;
    let mut registry = Vec::new();
    for (sha, starts, outcome, conversation) in registered {
        let outcome = match (outcome.as_deref(), conversation) {
            (None, None) => None,
            (Some("ingested"), Some(id)) => Some(Settled::Ingested(ConversationId::parse(&id)?)),
            (Some("duplicate"), None) => Some(Settled::Duplicate),
            (Some("failed"), None) => Some(Settled::Failed),
            other => return Err(format!("issue de réception imprévue : {other:?}").into()),
        };
        registry.push(Registered { sha, starts, outcome });
    }
    let repo = PgRepo::new(admin.clone());
    let rows: Vec<(String, i64, String)> = sqlx::query_as(
        "SELECT c.id::text, (extract(epoch FROM c.status_since) * 1000000)::bigint,
                c.xmin::text || ' ' || coalesce((SELECT string_agg(t.tag_id::text, ' ' ORDER BY t.tag_id)
                                                 FROM conversation_tags t WHERE t.conversation_id = c.id), '')
         FROM conversations c",
    )
    .fetch_all(admin)
    .await?;
    let mut conversations = BTreeMap::new();
    let mut events: BTreeMap<ConversationId, Vec<Fact>> = BTreeMap::new();
    for (id, since, mark) in rows {
        let id = ConversationId::parse(&id)?;
        let conversation = match known.get(&id) {
            Some((same, conversation)) if *same == mark => conversation.clone(),
            _ => repo.load(id).await?.ok_or("demande disparue")?,
        };
        known.insert(id, (mark, conversation.clone()));
        conversations.insert(id, (conversation, Timestamp::from_unix_micros(since)?));
        events.insert(id, Vec::new());
    }
    let journal: Vec<(String, String, Value, String)> = sqlx::query_as(
        "SELECT conversation_id::text, type, payload, concat_ws(' ', actor_kind, actor_id::text)
         FROM conversation_events ORDER BY id",
    )
    .fetch_all(admin)
    .await?;
    for (id, kind, payload, by) in journal {
        events.entry(ConversationId::parse(&id)?).or_default().push((kind, payload, by));
    }
    for (id, journal) in &mut events {
        if journal.first().is_none_or(|(kind, ..)| kind != "ConversationOpened") {
            return Err(format!("journal de {id} sans ouverture").into());
        }
        journal.remove(0);
    }
    let counts: Vec<(String, i64)> = sqlx::query_as(
        "SELECT conversation_id::text, count(*) FROM messages WHERE kind = 'inbound' GROUP BY conversation_id",
    )
    .fetch_all(admin)
    .await?;
    let inbound = counts.into_iter().map(|(id, n)| Ok((ConversationId::parse(&id)?, n)));
    let replies: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT id::text, conversation_id::text, delivery::text FROM messages WHERE kind = 'public_reply'",
    )
    .fetch_all(admin)
    .await?;
    let replies = replies.into_iter().map(|(id, c, state)| Ok((id, (ConversationId::parse(&c)?, state))));
    let rows: Vec<OutboxRow> = sqlx::query_as(
        "SELECT idempotency_key, kind::text, attempts, (extract(epoch FROM next_attempt_at) * 1000000)::bigint,
                (extract(epoch FROM lease_until) * 1000000)::bigint, sent_at IS NOT NULL, cancelled_at IS NOT NULL,
                dead_at IS NOT NULL, send_error FROM outbox WHERE kind <> 'sent_copy'",
    )
    .fetch_all(admin)
    .await?;
    let mut outbox = BTreeMap::new();
    for (key, kind, attempts, next, lease, sent, cancelled, dead, error) in rows {
        let attempts = u32::try_from(attempts)?;
        let delivery = match (sent, cancelled, dead, lease) {
            (true, false, false, None) => Delivery::Sent,
            (false, true, false, None) => Delivery::Cancelled,
            (false, false, true, _) => Delivery::Dead(match error.as_deref().unwrap_or_default() {
                "unknown_result" => DeadReason::Unknown,
                code if code.starts_with("smtp_permanent") => DeadReason::Permanent,
                _ => DeadReason::Exhausted,
            }),
            (false, false, false, Some(at)) => {
                let (not_before, lease_until) = (Timestamp::from_unix_micros(next)?, Timestamp::from_unix_micros(at)?);
                Delivery::Claimed { attempts, not_before, lease_until }
            }
            (false, false, false, None) => {
                Delivery::Queued { attempts, not_before: Timestamp::from_unix_micros(next)? }
            }
            other => return Err(format!("ligne d'outbox {key} incohérente : {other:?}").into()),
        };
        outbox.insert(key, (kind, delivery));
    }
    let copies: Vec<(String,)> = sqlx::query_as(
        "SELECT message_id::text FROM outbox WHERE kind = 'sent_copy' AND idempotency_key = 'sent_copy:' || message_id
           AND attempts = 0 AND sent_at IS NULL AND cancelled_at IS NULL AND dead_at IS NULL AND lease_until IS NULL",
    )
    .fetch_all(admin)
    .await?;
    let copies = copies.into_iter().map(|(id,)| id).collect();
    let inbound = inbound.collect::<Result<_, Error>>()?;
    let replies = replies.collect::<Result<_, Error>>()?;
    Ok(Snapshot { registry, conversations, events, inbound, replies, outbox, copies })
}
