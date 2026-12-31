//! Persistance transactionnelle des conversations (P0-T5c, ARCHITECTURE §7). Le store n'écrit qu'une décision du domaine
//! (`Decided`, que seul `decide` fabrique). En une transaction : verrou de ligne, comparaison avec la version sur laquelle
//! la décision a été prise, `apply`, état, événements, outbox, `NOTIFY`, puis l'audit en dernier. Rôle `app_rw`.

use domain::audit::{AuditActor, AuditEntry};
use domain::catalogue::CatalogueField;
use domain::conversation::{Actor, ConversationStatus, DomainError, Priority};
use domain::decide::{Conversation, Decided, Event, SinceQueued, State, apply};
use domain::{
    AgentId, BulletinId, CatalogueItemId, ConversationId, Locale, MessageId, TagId, Timestamp, Version, limits,
};
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgPool, Row};

use crate::audit::{self, AuditStoreError};

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error("conversation introuvable")]
    NotFound,
    /// Quelqu'un a modifié la conversation depuis sa lecture : recharger et redemander.
    #[error("version périmée")]
    StaleVersion,
    /// Ouverture (P1, ingestion) et réponses (`reply`, `send`) ne passent pas par `PgRepo::commit`.
    #[error("commande pas encore persistée")]
    Unsupported,
    /// `apply` refuse les événements décidés : impossible si la version concorde, signalé plutôt que paniquer.
    #[error(transparent)]
    Domain(#[from] DomainError),
    /// Une ligne lue viole un invariant du domaine : alerte, jamais de panique.
    #[error("conversation incohérente en base")]
    Corrupt,
    /// La ligne d'audit n'est pas au nom de l'auteur de la décision.
    #[error("auteur de l'audit différent de celui de la décision")]
    ActorMismatch,
    /// Réponse publique (P1-T9a) : la conversation n'a pas de boîte mail d'où partir.
    #[error("conversation sans boîte mail")]
    NoMailbox,
    /// Renvoi (P1-T9c2) : le message n'est pas (ou plus) un envoi au résultat inconnu de cette conversation, ou la limite de renvois est atteinte.
    #[error("message non renvoyable")]
    NotResendable,
    /// Annulation (P1-T9c3) : trop tard (délai d'annulation passé, ou envoi déjà réservé) ou plus en file.
    #[error("réponse non annulable")]
    NotCancellable,
    /// Réponse publique (P1-T9a) : le contact n'a aucun email utilisable (expéditeur illisible, usurpé, ou qui rebondit).
    #[error("contact sans email utilisable")]
    NoRecipient,
    /// Tag (P1-T11b) inconnu ou archivé : il ne s'ajoute plus (il reste affiché là où il est déjà).
    #[error("tag inconnu ou archivé")]
    TagUnavailable,
    /// Entrée du catalogue (P2-T29b) inconnue, retirée ou d'une autre sorte : elle ne se choisit plus.
    #[error("entrée du catalogue inconnue ou retirée")]
    CatalogueItemUnavailable,
    /// L'agent à assigner est inconnu, désactivé ou `viewer` au moment de l'écriture : rien n'est écrit.
    #[error("agent non assignable")]
    AssigneeUnavailable,
    /// Réponse avec fichiers joints (P1-T7d2) : le lot trouvé sous le verrou n'est pas celui que l'agent a vu.
    #[error("fichiers joints modifiés depuis l'affichage")]
    FilesChanged,
    /// Réponse avec fichiers joints (P1-T7d2) : le lot dépasse `REPLY_FILES_MAX` ou `REPLY_FILES_TOTAL_MAX_BYTES`.
    #[error("fichiers joints au-delà des bornes")]
    FilesTooLarge,
    /// Réponse groupée (P4-T4c) : compte désactivé ou droit D24 retiré depuis l'ouverture de la page.
    #[error("droit de répondre en groupe perdu")]
    BulkReplyDenied,
    /// Réponse groupée (P4-T4c) : bulletin pas clos, demande plus liée à lui, ou déjà servie.
    #[error("demande sans réponse de bulletin à recevoir")]
    NotAwaitingBulletin,
    /// La demande, ou le contact, a été effacé (P2-T8b, SQLSTATE 55000 levé par la base) : rien ne s'y écrit plus.
    #[error("demande effacée")]
    Erased,
    /// Seul le SQLSTATE est gardé : le DETAIL de PostgreSQL peut répéter une donnée.
    #[error("base de données (SQLSTATE {})", sqlstate.as_deref().unwrap_or("inconnu"))]
    Database { sqlstate: Option<String> },
}

impl RepoError {
    /// Panne de la base entière : injoignable (pas de SQLSTATE), connexion perdue (classe 08), ressources épuisées (53),
    /// arrêt ou redémarrage (57P). Rien ne passera : le lot en cours s'arrête et se rejoue plus tard, sans compter d'essai.
    pub fn is_outage(&self) -> bool {
        match self {
            Self::Database { sqlstate: None } => true,
            Self::Database { sqlstate: Some(code) } => ["08", "53", "57P"].iter().any(|class| code.starts_with(class)),
            _ => false,
        }
    }

    /// Gêne passagère propre à un élément : requête annulée par son délai (57014), attente de verrou dépassée (55P03),
    /// conflit de transactions (classe 40), transaction inactive coupée (25P03). L'élément attend le passage suivant sans
    /// compter d'essai, et les suivants sont traités : un élément gêné ne bloque jamais la file. Aussi : une demande
    /// effacée entre la lecture et l'écriture (P2-T8b) ; au passage suivant, l'email ouvre une demande neuve.
    pub fn is_contention(&self) -> bool {
        match self {
            Self::Erased => true,
            Self::Database { sqlstate: Some(code) } => {
                matches!(code.as_str(), "57014" | "55P03" | "25P03") || code.starts_with("40")
            }
            _ => false,
        }
    }

    /// L'une ou l'autre : rejouer plus tard peut réussir. Tout le reste (contrainte, droit, donnée) ne se réparera pas seul.
    pub fn is_transient(&self) -> bool {
        self.is_outage() || self.is_contention()
    }
}

impl From<sqlx::Error> for RepoError {
    fn from(error: sqlx::Error) -> Self {
        crate::tally::note_error(&error);
        match error.as_database_error().and_then(|e| e.code()) {
            Some(code) if code == "55000" => Self::Erased,
            code => Self::Database { sqlstate: code.map(|c| c.into_owned()) },
        }
    }
}

impl From<AuditStoreError> for RepoError {
    fn from(error: AuditStoreError) -> Self {
        match error {
            AuditStoreError::Database { sqlstate } => Self::Database { sqlstate },
            // Erreurs de l'export (P0-T6c), jamais renvoyées par `append`.
            AuditStoreError::KeyTooShort | AuditStoreError::AnchorMissing => Self::Corrupt,
        }
    }
}

/// Genre d'effet externe (`outbox_kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutboxKind {
    SendEmail,
    AckEmail,
    NotifyAgent,
    AiTask,
    Webhook,
}

impl OutboxKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::SendEmail => "send_email",
            Self::AckEmail => "ack_email",
            Self::NotifyAgent => "notify_agent",
            Self::AiTask => "ai_task",
            Self::Webhook => "webhook",
        }
    }
}

/// Effet externe à exécuter après le COMMIT, une seule fois par clé d'idempotence.
#[derive(Debug, Clone, PartialEq)]
pub struct OutboxItem {
    pub kind: OutboxKind,
    pub idempotency_key: String,
    pub payload: Value,
    /// Le message visé : obligatoire pour `SendEmail` (la base le refuse sinon), clé étrangère vérifiée au COMMIT.
    pub message_id: Option<MessageId>,
    /// Destinataire figé d'un `SendEmail`, déjà validé par l'appelant ; `None` pour les autres genres.
    pub recipient: Option<String>,
}

/// Une décision du domaine à écrire, avec ses effets et sa ligne d'audit éventuelle. L'auteur est celui de la décision,
/// tiré de la capacité de la commande : il ne se fournit pas à part.
#[derive(Debug, Clone)]
pub struct Change<'a> {
    pub decided: &'a Decided,
    pub now: Timestamp,
    pub outbox: &'a [OutboxItem],
    pub audit: Option<&'a AuditEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Committed {
    pub version: Version,
    pub events: Vec<Event>,
}

fn actor_json(actor: Actor) -> (&'static str, Option<String>) {
    match actor {
        Actor::Agent(id) => ("agent", Some(id.to_string())),
        Actor::System => ("system", None),
    }
}

/// Type et contenu d'un événement : identifiants, codes et nombres seulement, jamais de donnée personnelle (INV-11).
pub fn event_record(event: &Event) -> (&'static str, Value) {
    match event {
        Event::ConversationOpened { id } => ("ConversationOpened", json!({ "conversation_id": id.to_string() })),
        Event::MessageReceived => ("MessageReceived", json!({})),
        Event::InternalNoteAdded { author } => ("InternalNoteAdded", json!({ "author_id": author.to_string() })),
        Event::Untagged { tag } => ("Untagged", json!({ "tag_id": tag.as_uuid().to_string() })),
        Event::Assigned { agent, rule: None } => ("Assigned", json!({ "agent_id": agent.to_string() })),
        Event::Assigned { agent, rule: Some(rule) } => {
            ("Assigned", json!({ "agent_id": agent.to_string(), "rule_id": rule.as_uuid().to_string() }))
        }
        Event::GivenBack { agent } => ("Assigned", json!({ "agent_id": agent.to_string(), "follow_up": true })),
        Event::Unassigned { agent } => ("Unassigned", json!({ "agent_id": agent.to_string() })),
        Event::PriorityChanged { to, rule: None } => ("PriorityChanged", json!({ "priority": to.as_str() })),
        Event::PriorityChanged { to, rule: Some(rule) } => {
            ("PriorityChanged", json!({ "priority": to.as_str(), "rule_id": rule.as_uuid().to_string() }))
        }
        Event::LanguageChanged { to } => ("LanguageChanged", json!({ "language": to.as_str() })),
        Event::LinkedToBulletin { bulletin } => {
            ("LinkedToBulletin", json!({ "bulletin_id": bulletin.map(|b| b.as_uuid().to_string()) }))
        }
        Event::Classified { field, item } => {
            let kind = match field {
                CatalogueField::Product => "ProductChanged",
                CatalogueField::Theme => "ThemeChanged",
            };
            (kind, json!({ "item_id": item.map(|i| i.as_uuid().to_string()) }))
        }
        Event::Tagged { tag } => ("Tagged", json!({ "tag_id": tag.as_uuid().to_string() })),
        Event::PublicReplyQueued { author, message } => {
            ("PublicReplyQueued", json!({ "author_id": author.to_string(), "message_id": message.to_string() }))
        }
        Event::PublicReplySent { message } => ("PublicReplySent", json!({ "message_id": message.to_string() })),
        Event::PublicReplyFailed { message } => ("PublicReplyFailed", json!({ "message_id": message.to_string() })),
        Event::StatusChanged { to } => {
            let c = StatusColumns::of(to, None);
            let mut payload = Map::new();
            payload.insert("status".into(), json!(c.status));
            payload.insert("since_us".into(), json!(c.since));
            payload.insert("until_us".into(), json!(c.until));
            payload.insert("by_kind".into(), json!(c.by_kind));
            payload.insert("by_id".into(), json!(c.by_agent));
            ("StatusChanged", Value::Object(payload))
        }
    }
}

/// Colonnes `status*` d'un statut. `since` vaut `now` pour un statut sans date propre (ouvert, en attente de réveil).
struct StatusColumns {
    status: &'static str,
    since: Option<i64>,
    until: Option<i64>,
    by_kind: Option<&'static str>,
    by_agent: Option<String>,
}

impl StatusColumns {
    fn of(status: &ConversationStatus, now: Option<Timestamp>) -> Self {
        let now = now.map(|t| t.as_unix_micros());
        let at = |t: &Timestamp| Some(t.as_unix_micros());
        let (status, since, until, by) = match status {
            ConversationStatus::Open => ("open", now, None, None),
            ConversationStatus::Pending { since } => ("pending", at(since), None, None),
            ConversationStatus::Snoozed { until } => ("snoozed", now, at(until), None),
            ConversationStatus::Resolved { at: t, by } => ("resolved", at(t), None, Some(*by)),
            ConversationStatus::Closed { at: t } => ("closed", at(t), None, None),
            ConversationStatus::Spam { at: t, by } => ("spam", at(t), None, Some(*by)),
        };
        let (by_kind, by_agent) = by.map(actor_json).map_or((None, None), |(k, id)| (Some(k), id));
        Self { status, since, until, by_kind, by_agent }
    }
}

fn timestamp(micros: Option<i64>) -> Result<Timestamp, RepoError> {
    micros.and_then(|m| Timestamp::from_unix_micros(m).ok()).ok_or(RepoError::Corrupt)
}

/// Lit une conversation ; `None` si elle n'existe pas.
pub(crate) async fn read(conn: &mut PgConnection, id: &str) -> Result<Option<Conversation>, RepoError> {
    let id_text = id;
    let Some(row) = sqlx::query(
        "SELECT id::text AS id, status::text AS status, (extract(epoch FROM status_since) * 1000000)::bigint AS since_us,
                (extract(epoch FROM snoozed_until) * 1000000)::bigint AS until_us, status_by_kind,
                status_by_agent::text AS by_agent, assignee_id::text AS assignee, priority::text AS priority, version,
                language, bulletin_id::text AS bulletin,
                (SELECT i.id::text FROM catalogue_items i WHERE i.kind = 'product' AND i.slug = product) AS product_item,
                (SELECT i.id::text FROM catalogue_items i WHERE i.kind = 'theme' AND i.slug = topic) AS theme_item
         FROM conversations WHERE id = $1::uuid",
    )
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };
    let agent = |column: &str| -> Result<Option<AgentId>, RepoError> {
        let text: Option<String> = row.try_get(column)?;
        text.map(|t| AgentId::parse(&t).map_err(|_| RepoError::Corrupt)).transpose()
    };
    let by = match (row.try_get::<Option<String>, _>("status_by_kind")?.as_deref(), agent("by_agent")?) {
        (Some("agent"), Some(agent)) => Some(Actor::Agent(agent)),
        (Some("system"), None) => Some(Actor::System),
        (None, None) => None,
        _ => return Err(RepoError::Corrupt),
    };
    let since = || timestamp(row.try_get("since_us").ok());
    let status = match (row.try_get::<String, _>("status")?.as_str(), by) {
        ("open", None) => ConversationStatus::Open,
        ("pending", None) => ConversationStatus::Pending { since: since()? },
        ("snoozed", None) => ConversationStatus::Snoozed { until: timestamp(row.try_get("until_us")?)? },
        ("resolved", Some(by)) => ConversationStatus::Resolved { at: since()?, by },
        ("closed", None) => ConversationStatus::Closed { at: since()? },
        ("spam", Some(by)) => ConversationStatus::Spam { at: since()?, by },
        _ => return Err(RepoError::Corrupt),
    };
    let id = ConversationId::parse(&row.try_get::<String, _>("id")?).map_err(|_| RepoError::Corrupt)?;
    let version = u64::try_from(row.try_get::<i64, _>("version")?).ok().and_then(|v| Version::new(v).ok());
    let version = version.ok_or(RepoError::Corrupt)?;
    let priority = Priority::parse(&row.try_get::<String, _>("priority")?).ok_or(RepoError::Corrupt)?;
    let language = row.try_get::<Option<String>, _>("language")?;
    let language = language.map(|l| Locale::parse(&l).map_err(|_| RepoError::Corrupt)).transpose()?;
    let bulletin = row.try_get::<Option<String>, _>("bulletin")?;
    let bulletin = bulletin.map(|b| BulletinId::parse(&b).map_err(|_| RepoError::Corrupt)).transpose()?;
    let item = |column: &str| -> Result<Option<CatalogueItemId>, RepoError> {
        let text: Option<String> = row.try_get(column)?;
        text.map(|t| CatalogueItemId::parse(&t).map_err(|_| RepoError::Corrupt)).transpose()
    };
    let (product, theme) = (item("product_item")?, item("theme_item")?);
    let tags: Vec<String> = sqlx::query_scalar(
        "SELECT tag_id::text FROM conversation_tags WHERE conversation_id = $1::uuid ORDER BY tag_id LIMIT $2",
    )
    .bind(id_text)
    .bind(i64::try_from(limits::MAX_TAGS_PER_CONVERSATION + 1).map_err(|_| RepoError::Corrupt)?)
    .fetch_all(&mut *conn)
    .await?;
    let tags = tags.iter().map(|t| TagId::parse(t).map_err(|_| RepoError::Corrupt)).collect::<Result<Vec<_>, _>>()?;
    let conversation = Conversation::restore(id, status, agent("assignee")?, priority, &tags, language, version);
    Ok(Some(conversation.map_err(|_| RepoError::Corrupt)?.in_bulletin(bulletin).classified(product, theme)))
}

/// Une demande et l'instant qui la classe : l'échéance de son report (`PgRepo::due_snoozed`), ou le début de son statut
/// (`PgRepo::due_aged`). Sert aussi de repère pour lire la page suivante.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Due {
    pub id: ConversationId,
    pub until: Timestamp,
}

/// Statut qui a une échéance automatique (P2-T4, F-CONV-4) : en attente du client, ou résolue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Aging {
    Pending,
    Resolved,
}

/// Dépôt des conversations. Le pool agit en `app_rw`.
#[derive(Debug, Clone)]
pub struct PgRepo {
    pool: PgPool,
}

impl PgRepo {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn load(&self, id: ConversationId) -> Result<Option<Conversation>, RepoError> {
        let mut conn = self.pool.acquire().await?;
        read(&mut conn, &id.to_string()).await
    }

    /// Demandes reportées dont l'échéance est passée à `now` (P2-T4a), la plus ancienne d'abord, au plus `limit`,
    /// strictement après `after` (la dernière de la page précédente) s'il est donné.
    pub async fn due_snoozed(&self, now: Timestamp, after: Option<Due>, limit: u16) -> Result<Vec<Due>, RepoError> {
        let rows: Vec<(String, Option<i64>)> = sqlx::query_as(
            "SELECT id::text, (extract(epoch FROM snoozed_until) * 1000000)::bigint FROM conversations
             WHERE status = 'snoozed' AND snoozed_until <= 'epoch'::timestamptz + $1 * interval '1 microsecond'
               AND ($2::bigint IS NULL OR (snoozed_until, id) > ('epoch'::timestamptz + $2 * interval '1 microsecond', $3::uuid))
             ORDER BY snoozed_until, id LIMIT $4",
        )
        .bind(now.as_unix_micros())
        .bind(after.map(|due| due.until.as_unix_micros()))
        .bind(after.map(|due| due.id.to_string()))
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        let due = |(id, until): &(String, Option<i64>)| {
            Ok(Due { id: ConversationId::parse(id).map_err(|_| RepoError::Corrupt)?, until: timestamp(*until)? })
        };
        rows.iter().map(due).collect()
    }

    /// Demandes encore à traiter dont l'assigné ne peut plus les traiter (désactivé ou observateur : l'inverse de
    /// `agents::assignable`), par identifiant, au plus `limit`, strictement après `after`. Une présélection : l'écriture
    /// le revérifie sous le verrou du compte (`write_change`).
    pub async fn orphaned(&self, after: Option<ConversationId>, limit: u16) -> Result<Vec<ConversationId>, RepoError> {
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT c.id::text FROM conversations c JOIN agents a ON a.id = c.assignee_id
             WHERE c.status IN ('open', 'pending', 'snoozed') AND ($1::uuid IS NULL OR c.id > $1::uuid)
               AND (a.disabled_at IS NOT NULL OR a.role NOT IN ('owner', 'admin', 'agent', 'kb_editor'))
             ORDER BY c.id LIMIT $2",
        )
        .bind(after.map(|id| id.to_string()))
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        ids.iter().map(|id| ConversationId::parse(id).map_err(|_| RepoError::Corrupt)).collect()
    }

    /// Demandes dans le statut `status` depuis `cutoff` au plus tard (P2-T4), la plus ancienne d'abord, au plus `limit`,
    /// strictement après `after` s'il est donné, sans celles où un message du contact est entré depuis (comme
    /// `commit_aged`, qui le revérifie sous verrou). Une simple présélection : c'est `decide` qui juge l'échéance.
    pub async fn due_aged(
        &self,
        status: Aging,
        cutoff: Timestamp,
        after: Option<Due>,
        limit: u16,
    ) -> Result<Vec<Due>, RepoError> {
        let status = match status {
            Aging::Pending => "pending",
            Aging::Resolved => "resolved",
        };
        let rows: Vec<(String, Option<i64>)> = sqlx::query_as(
            "SELECT id::text, (extract(epoch FROM status_since) * 1000000)::bigint FROM conversations
             WHERE status = $1::conv_status AND status_since <= 'epoch'::timestamptz + $2 * interval '1 microsecond'
               AND NOT EXISTS (SELECT 1 FROM messages m LEFT JOIN email_meta e ON e.message_id_pk = m.id
                               WHERE m.conversation_id = conversations.id AND m.kind = 'inbound'
                                 AND m.created_at > conversations.status_since
                                 AND e.category IS DISTINCT FROM 'auto_reply_header'
                                 AND e.category IS DISTINCT FROM 'read_receipt' AND e.category IS DISTINCT FROM 'loop'
                                 AND e.category IS DISTINCT FROM 'ack_bounce')
               AND ($3::bigint IS NULL OR (status_since, id) > ('epoch'::timestamptz + $3 * interval '1 microsecond', $4::uuid))
             ORDER BY status_since, id LIMIT $5",
        )
        .bind(status)
        .bind(cutoff.as_unix_micros())
        .bind(after.map(|due| due.until.as_unix_micros()))
        .bind(after.map(|due| due.id.to_string()))
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await?;
        let due = |(id, since): &(String, Option<i64>)| {
            Ok(Due { id: ConversationId::parse(id).map_err(|_| RepoError::Corrupt)?, until: timestamp(*since)? })
        };
        rows.iter().map(due).collect()
    }

    /// Nombre de demandes que `due_aged` rendrait, toutes pages comprises (page des réglages, P2-T8a). Lecture seule.
    pub async fn count_aged(&self, status: Aging, cutoff: Timestamp) -> Result<i64, RepoError> {
        let status = match status {
            Aging::Pending => "pending",
            Aging::Resolved => "resolved",
        };
        Ok(sqlx::query_scalar(
            "SELECT count(*) FROM conversations
             WHERE status = $1::conv_status AND status_since <= 'epoch'::timestamptz + $2 * interval '1 microsecond'
               AND NOT EXISTS (SELECT 1 FROM messages m LEFT JOIN email_meta e ON e.message_id_pk = m.id
                               WHERE m.conversation_id = conversations.id AND m.kind = 'inbound'
                                 AND m.created_at > conversations.status_since
                                 AND e.category IS DISTINCT FROM 'auto_reply_header'
                                 AND e.category IS DISTINCT FROM 'read_receipt' AND e.category IS DISTINCT FROM 'loop'
                                 AND e.category IS DISTINCT FROM 'ack_bounce')",
        )
        .bind(status)
        .bind(cutoff.as_unix_micros())
        .fetch_one(&self.pool)
        .await?)
    }

    /// Écrit une décision. Tout est écrit ou rien : une erreur, même après l'état, annule la transaction.
    pub async fn commit(&self, change: Change<'_>) -> Result<Committed, RepoError> {
        let (actor, expected) = writable(&change)?;
        let mut tx = self.pool.begin().await?;
        let committed = write_change(&mut tx, change, actor, expected).await?;
        tx.commit().await?;
        Ok(committed)
    }

    /// Écrit une échéance automatique (P2-T4b, `AutoResolve`, `AutoClose`) comme `commit`, sauf si un message du
    /// contact est entré dans la demande depuis le début de son statut sans la rouvrir (rangé en indésirable, avis de
    /// retard de remise) : `None`, rien n'est écrit, un agent doit le voir. Une auto-réponse reconnue à ses en-têtes,
    /// un accusé de lecture ou une boucle ne comptent pas (ils ne changent pas le statut, AC-MAIL-IN-3). Contrôlé sous
    /// le verrou de la ligne, dans la transaction d'écriture.
    pub async fn commit_aged(&self, change: Change<'_>) -> Result<Option<Committed>, RepoError> {
        let (actor, expected) = writable(&change)?;
        let id = change.decided.conversation().to_string();
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT 1 FROM conversations WHERE id = $1::uuid FOR UPDATE").bind(&id).execute(&mut *tx).await?;
        if unread_since(&mut tx, &id, None).await? {
            return Ok(None);
        }
        let committed = write_change(&mut tx, change, actor, expected).await?;
        tx.commit().await?;
        Ok(Some(committed))
    }

    /// Écrit le changement de statut demandé avec la réponse `reply` (macro, P1-T12e3) comme `commit`, sauf si quelque
    /// chose l'a dépassé depuis la mise en file de cette réponse (`since_queued`), ou si un message est entré depuis sans
    /// rouvrir la demande (même garde que `commit_aged`) : `None`, rien n'est écrit. Contrôlé sous le verrou de la ligne,
    /// dans la transaction d'écriture.
    pub async fn commit_after_reply(
        &self,
        change: Change<'_>,
        reply: &MessageId,
    ) -> Result<Option<Committed>, RepoError> {
        let (actor, expected) = writable(&change)?;
        let id = change.decided.conversation().to_string();
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT 1 FROM conversations WHERE id = $1::uuid FOR UPDATE").bind(&id).execute(&mut *tx).await?;
        if since_queued(&mut tx, &id, reply).await? == SinceQueued::Superseded
            || unread_since(&mut tx, &id, Some(reply)).await?
        {
            return Ok(None);
        }
        let committed = write_change(&mut tx, change, actor, expected).await?;
        tx.commit().await?;
        Ok(Some(committed))
    }
}

/// Un message est-il entré dans la demande depuis la réponse `reply` (ordre des écritures, voir `since_queued`), ou sans
/// elle depuis le début du statut ? Ceux qui ne demandent rien à l'équipe ne comptent pas (AC-MAIL-IN-3).
async fn unread_since(tx: &mut PgConnection, id: &str, reply: Option<&MessageId>) -> Result<bool, RepoError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM messages m JOIN conversations c ON c.id = m.conversation_id
                        LEFT JOIN email_meta e ON e.message_id_pk = m.id
                        WHERE c.id = $1::uuid AND m.kind = 'inbound'
                          AND CASE WHEN $2::uuid IS NULL THEN m.created_at > c.status_since ELSE m.id > $2::uuid END
                          AND e.category IS DISTINCT FROM 'auto_reply_header'
                          AND e.category IS DISTINCT FROM 'read_receipt' AND e.category IS DISTINCT FROM 'loop'
                                 AND e.category IS DISTINCT FROM 'ack_bounce')",
    )
    .bind(id)
    .bind(reply.map(ToString::to_string))
    .fetch_one(tx)
    .await?)
}

/// Ce qui est entré dans la demande depuis la mise en file de la réponse `reply` : un message du client, l'échec d'une
/// autre réponse qui n'est toujours pas partie, ou un statut choisi par un agent (résolue, reportée, rouverte) depuis la
/// dernière mise en file, renvoi compris, et que rien n'a changé ensuite. Le « résoudre » de la macro d'une autre réponse compte
/// aussi : il est écrit au nom de son auteur. L'ordre est celui des écritures, pas celui des dates : l'identifiant de la
/// réponse et ceux du journal sont des `uuidv7()` de la même base, tirés à l'écriture. Un message entré entre le tirage de
/// l'identifiant et la mise en file fait refuser celle-ci (version périmée). Un message rangé en indésirable n'écrit pas
/// `MessageReceived` : il compte aussi, sinon la demande attendrait le client puis se résoudrait seule sans que personne
/// l'ait lu ; un rebond ou une réponse automatique ne compte pas (AC-MAIL-IN-3). L'appelant tient le verrou de la demande.
pub(crate) async fn since_queued(
    tx: &mut PgConnection,
    conversation: &str,
    reply: &MessageId,
) -> Result<SinceQueued, RepoError> {
    let superseded: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM conversation_events e
                        WHERE e.conversation_id = $1::uuid AND e.id > $2::uuid
                          AND (e.type = 'MessageReceived'
                               OR (e.type = 'PublicReplyFailed' AND EXISTS (
                                     SELECT 1 FROM messages m WHERE m.id = (e.payload->>'message_id')::uuid
                                        AND m.id <> $2::uuid AND m.delivery = 'failed'))))
             OR EXISTS (SELECT 1 FROM messages m JOIN email_meta e ON e.message_id_pk = m.id
                        WHERE m.conversation_id = $1::uuid AND m.kind = 'inbound' AND m.id > $2::uuid AND e.category = 'spam')
             OR coalesce((SELECT e.actor_kind = 'agent' FROM conversation_events e
                          WHERE e.conversation_id = $1::uuid AND e.type = 'StatusChanged'
                            AND e.id > (SELECT o.id FROM outbox o WHERE o.kind = 'send_email' AND o.message_id = $2::uuid
                                        ORDER BY o.created_at DESC, o.id DESC LIMIT 1)
                          ORDER BY e.id DESC LIMIT 1), false)",
    )
    .bind(conversation)
    .bind(reply.to_string())
    .fetch_one(tx)
    .await?;
    Ok(if superseded { SinceQueued::Superseded } else { SinceQueued::Nothing })
}

/// Prévient les pages ouvertes au COMMIT (temps réel, P1-T8c) que la demande `id` a changé.
pub(crate) async fn notify(tx: &mut PgConnection, id: &str) -> Result<(), RepoError> {
    sqlx::query("SELECT pg_notify('conv_changed', $1)").bind(id).execute(tx).await?;
    Ok(())
}

/// Ce que `PgRepo::commit` exige d'une décision avant d'ouvrir la transaction : l'auteur et la version attendue.
fn writable(change: &Change<'_>) -> Result<(AuditActor, Version), RepoError> {
    let decided = change.decided;
    // Une réponse passe par `reply::queue_public_reply` (son message) et son envoi par `send` (même transaction que `delivery`).
    let tagged = decided.events().iter().any(|e| {
        matches!(e, Event::PublicReplyQueued { .. } | Event::PublicReplySent { .. } | Event::PublicReplyFailed { .. })
    });
    let Some(expected) = decided.expected_version().filter(|_| !tagged) else {
        return Err(RepoError::Unsupported);
    };
    let actor = match decided.actor() {
        Actor::Agent(agent) => AuditActor::Agent(agent),
        Actor::System => AuditActor::System,
    };
    if change.audit.is_some_and(|entry| entry.actor != actor) {
        return Err(RepoError::ActorMismatch);
    }
    Ok((actor, expected))
}

/// L'événement compte-t-il comme activité (`updated_at`, qui range la file, F-INBOX-2) ? Ranger une demande (note,
/// assignation, étiquette, priorité, langue, produit, thème, bulletin) n'en est pas une pour le contact : la demande garde sa place. Sans `_` :
/// un nouvel événement oblige à choisir.
fn is_activity(event: &Event) -> bool {
    match event {
        Event::ConversationOpened { .. }
        | Event::MessageReceived
        | Event::StatusChanged { .. }
        | Event::PublicReplyQueued { .. }
        | Event::PublicReplySent { .. }
        | Event::PublicReplyFailed { .. } => true,
        Event::InternalNoteAdded { .. }
        | Event::Assigned { .. }
        | Event::GivenBack { .. }
        | Event::Unassigned { .. }
        | Event::Tagged { .. }
        | Event::Untagged { .. }
        | Event::PriorityChanged { .. }
        | Event::LanguageChanged { .. }
        | Event::LinkedToBulletin { .. }
        | Event::Classified { .. } => false,
    }
}

/// Le corps de `PgRepo::commit`, dans une transaction déjà ouverte (réception d'un email, P1-T5b) : rien n'est validé ici.
pub(crate) async fn write_change(
    tx: &mut PgConnection,
    change: Change<'_>,
    actor: AuditActor,
    expected: Version,
) -> Result<Committed, RepoError> {
    let decided = change.decided;
    let id = decided.conversation().to_string();
    sqlx::query("SELECT 1 FROM conversations WHERE id = $1::uuid FOR UPDATE").bind(&id).execute(&mut *tx).await?;
    let current = read(tx, &id).await?.ok_or(RepoError::NotFound)?;
    if current.version() != expected {
        return Err(RepoError::StaleVersion);
    }
    let before = current.status();
    let state = State::Opened(Box::new(current));
    let State::Opened(next) = apply(&state, decided.events())? else {
        return Err(RepoError::Corrupt);
    };
    let version = i64::try_from(next.version().get()).map_err(|_| RepoError::Corrupt)?;
    for event in decided.events() {
        // Le système ne retire une demande qu'à quelqu'un qui ne peut plus la traiter : compte réactivé ou rôle rendu
        // depuis la lecture, il la garde.
        if let Event::Unassigned { agent } = event
            && actor == AuditActor::System
            && crate::agents::lock_assignable(tx, &agent.to_string()).await?
        {
            return Err(RepoError::StaleVersion);
        }
        // Échec définitif d'une réponse, envoi ou non-remise (P2-T31) : une annonce pour son auteur, sinon pour l'agent
        // assigné, s'il est actif, pas lecteur et n'a pas décoché cet avis. La clé porte le message : une seule fois par
        // réponse, même renvoyée.
        if let Event::PublicReplyFailed { message } = event {
            sqlx::query(
                "INSERT INTO outbox (kind, idempotency_key, payload)
                 SELECT 'notify_agent', 'conversation_reply_failed:' || m.id,
                        jsonb_build_object('template', 'conversation_reply_failed', 'agent_id', a.id::text,
                                           'about', a.id::text, 'at_us', $2::bigint, 'conversation', c.number)
                 FROM messages m JOIN conversations c ON c.id = m.conversation_id
                 JOIN agents a ON a.id IN (m.author_agent_id, c.assignee_id) AND a.disabled_at IS NULL AND a.role <> 'viewer'
                     AND NOT 'conversation_reply_failed' = ANY(a.muted_notices)
                 WHERE m.id = $1::uuid
                 ORDER BY a.id = m.author_agent_id DESC LIMIT 1
                 ON CONFLICT (idempotency_key) DO NOTHING",
            )
            .bind(message.to_string())
            .bind(change.now.as_unix_micros())
            .execute(&mut *tx)
            .await?;
        }
        if let Event::Assigned { agent, .. } | Event::GivenBack { agent } = event {
            if !crate::agents::lock_assignable(tx, &agent.to_string()).await? {
                return Err(RepoError::AssigneeUnavailable);
            }
            // Assignée par quelqu'un d'autre : une annonce pour l'agent (P1-T10c), sans texte, jamais à soi-même.
            if actor != AuditActor::Agent(*agent) {
                sqlx::query(
                    "INSERT INTO outbox (kind, idempotency_key, payload)
                     SELECT 'notify_agent', 'conversation_assigned:' || id || ':' || $3::bigint,
                            jsonb_build_object('template', 'conversation_assigned', 'agent_id', $2::text,
                                               'about', $2::text, 'at_us', $4::bigint, 'conversation', number)
                     FROM conversations WHERE id = $1::uuid AND NOT EXISTS
                         (SELECT 1 FROM agents WHERE id = $2::uuid AND 'conversation_assigned' = ANY(muted_notices))",
                )
                .bind(&id)
                .bind(agent.to_string())
                .bind(version)
                .bind(change.now.as_unix_micros())
                .execute(&mut *tx)
                .await?;
            }
        }
    }
    sqlx::query(
        "UPDATE conversations SET assignee_id = $2::uuid, priority = $4::conv_priority, language = $5, version = $3,
                bulletin_id = $7::uuid, updated_at = CASE WHEN $6 THEN updated_at ELSE now() END
         WHERE id = $1::uuid",
    )
    .bind(&id)
    .bind(next.assignee().map(|a| a.to_string()))
    .bind(version)
    .bind(next.priority().as_str())
    .bind(next.language().map(Locale::as_str))
    .bind(!decided.events().iter().any(is_activity))
    .bind(next.bulletin().map(|b| b.as_uuid().to_string()))
    .execute(&mut *tx)
    .await?;
    // `status_since` ne bouge que si le statut change (une assignation ne remet pas l'horloge des SLA à zéro).
    if next.status() != before {
        let c = StatusColumns::of(&next.status(), Some(change.now));
        sqlx::query(
            "UPDATE conversations SET status = $2::conv_status,
                    status_since = 'epoch'::timestamptz + $3 * interval '1 microsecond',
                    snoozed_until = 'epoch'::timestamptz + $4 * interval '1 microsecond',
                    status_by_kind = $5, status_by_agent = $6::uuid
             WHERE id = $1::uuid",
        )
        .bind(&id)
        .bind(c.status)
        .bind(c.since)
        .bind(c.until)
        .bind(c.by_kind)
        .bind(c.by_agent)
        .execute(&mut *tx)
        .await?;
    }
    write_tags(tx, &id, decided.events()).await?;
    write_choices(tx, &id, decided.events()).await?;
    insert_events(tx, &id, decided.events(), actor, change.now).await?;
    insert_outbox(tx, &id, change.outbox).await?;
    // La notification ne part qu'au COMMIT ; l'audit vient en dernier, pour tenir le verrou de chaîne le moins longtemps.
    notify(tx, &id).await?;
    if let Some(entry) = change.audit {
        audit::append(tx, entry).await?;
    }
    Ok(Committed { version: next.version(), events: decided.events().to_vec() })
}

/// Effets externes de la transaction en cours sur la conversation `id` (texte d'UUID), exécutés après le COMMIT. Une réponse fige
/// ici la signature, le nom de l'outil et la langue de son email : celle de la demande, sinon celle réglée (P1-T22n).
pub(crate) async fn insert_outbox(tx: &mut PgConnection, id: &str, items: &[OutboxItem]) -> Result<(), RepoError> {
    for item in items {
        sqlx::query(
            "INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, signatures, tool_name, language)
             VALUES ($1::outbox_kind, $2, $3::jsonb, $4::uuid, $5, CASE WHEN $1::outbox_kind = 'send_email' THEN
                     (SELECT ARRAY[signature_fr, signature_ar, signature_en]::text[] FROM service_settings) END,
                     CASE WHEN $1::outbox_kind = 'send_email' THEN (SELECT tool_name FROM service_settings) END,
                     CASE WHEN $1::outbox_kind = 'send_email' THEN
                     (SELECT coalesce(c.language, t.responses_unknown_lang) FROM conversations c, team_settings t
                      WHERE c.id = $6::uuid) END)",
        )
        .bind(item.kind.as_str())
        .bind(&item.idempotency_key)
        .bind(item.payload.to_string())
        .bind(item.message_id.map(|m| m.to_string()))
        .bind(item.recipient.as_deref())
        .bind(id)
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// Journal d'événements de la conversation `id` (texte d'UUID).
pub(crate) async fn insert_events(
    tx: &mut PgConnection,
    id: &str,
    events: &[Event],
    actor: AuditActor,
    now: Timestamp,
) -> Result<(), RepoError> {
    for event in events {
        let (kind, payload) = event_record(event);
        sqlx::query(
            "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, actor_id, at)
             VALUES ($1::uuid, $2, $3::jsonb, $4, $5::uuid, 'epoch'::timestamptz + $6 * interval '1 microsecond')",
        )
        .bind(id)
        .bind(kind)
        .bind(payload.to_string())
        .bind(actor.kind())
        .bind(actor.id().map(|u| u.to_string()))
        .bind(now.as_unix_micros())
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// Tags de la décision (P1-T11b) : un tag inconnu ou archivé ne s'ajoute pas, même si l'écran l'offrait ; la clé primaire
/// (conversation, tag) refuse un doublon en cas de course. Un retrait de ce qui n'y est plus ne change rien.
async fn write_tags(tx: &mut PgConnection, conversation: &str, events: &[Event]) -> Result<(), RepoError> {
    for event in events {
        match event {
            Event::Tagged { tag } => {
                let added = sqlx::query(
                    "INSERT INTO conversation_tags (conversation_id, tag_id)
                     SELECT $1::uuid, id FROM tags WHERE id = $2::uuid AND archived_at IS NULL FOR SHARE",
                )
                .bind(conversation)
                .bind(tag.as_uuid().to_string())
                .execute(&mut *tx)
                .await?
                .rows_affected();
                if added != 1 {
                    return Err(RepoError::TagUnavailable);
                }
            }
            Event::Untagged { tag } => {
                sqlx::query("DELETE FROM conversation_tags WHERE conversation_id = $1::uuid AND tag_id = $2::uuid")
                    .bind(conversation)
                    .bind(tag.as_uuid().to_string())
                    .execute(&mut *tx)
                    .await?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// Produit et thème choisis (P2-T29b), écrits par leur code. L'entrée est relue ici, sous verrou : inconnue, retirée
/// entre-temps ou d'une autre sorte, rien n'est écrit. Seul le champ choisi est touché.
async fn write_choices(tx: &mut PgConnection, conversation: &str, events: &[Event]) -> Result<(), RepoError> {
    for event in events {
        let Event::Classified { field, item } = event else { continue };
        let code: Option<String> = match item {
            None => None,
            Some(item) => Some(
                sqlx::query_scalar(
                    "SELECT slug FROM catalogue_items WHERE id = $1::uuid AND kind = $2 AND NOT retired FOR SHARE",
                )
                .bind(item.as_uuid().to_string())
                .bind(field.kind().as_str())
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(RepoError::CatalogueItemUnavailable)?,
            ),
        };
        let update = match field {
            CatalogueField::Product => "UPDATE conversations SET product = $2 WHERE id = $1::uuid",
            CatalogueField::Theme => "UPDATE conversations SET topic = $2 WHERE id = $1::uuid",
        };
        sqlx::query(update).bind(conversation).bind(code).execute(&mut *tx).await?;
    }
    Ok(())
}
