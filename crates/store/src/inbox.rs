//! Liste de l'inbox (P1-T8a, SPEC F-INBOX-1 et 2), en lecture seule. Tri par priorité, puis par ancienneté de la
//! dernière activité ; pagination par clé `(priorité, updated_at, id)` après une conversation donnée par son numéro.
//! Limite acceptée : une conversation qui change entre deux pages peut y sauter ou s'y répéter.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget};
use domain::authz::ReadScope;
use domain::inbox::InboxView;
use domain::{AgentId, ConversationNumber, TagId, limits};
use sqlx::PgConnection;

use crate::conversation::RepoError;

/// Une ligne de l'inbox ; textes tels qu'en base, à neutraliser et échapper à l'affichage.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct InboxRow {
    pub number: i64,
    pub subject: String,
    pub contact_name: Option<String>,
    pub contact_email: Option<String>,
    pub status: String,
    pub assignee: Option<String>,
    /// UTC, `AAAA-MM-JJ HH:MI`.
    pub updated: String,
    /// Même instant, en microsecondes UTC depuis l'epoch (heure relative de la liste).
    pub updated_us: i64,
    pub sensitive: bool,
    /// Marques du dernier email reçu.
    pub from_junk: bool,
    pub sender_mismatch: bool,
    pub suspicious: bool,
    /// `conv_priority`, en texte.
    pub priority: String,
    /// Début du dernier message reçu ou de la dernière réponse publique en file ou envoyée (texte nouveau s'il est
    /// stocké et non vide). Toujours `None` pour une conversation sensible : sa lecture est auditée, la liste ne la
    /// contourne pas. Jamais une note interne, ni une réponse annulée ou en échec (elle n'a pas atteint le contact).
    pub preview: Option<String>,
    /// Conversation ouverte dont le dernier message vient du contact (il n'y a pas d'état lu/non lu par agent).
    pub awaiting_reply: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxPage {
    pub rows: Vec<InboxRow>,
    /// Numéro de la dernière ligne s'il reste des conversations après.
    pub next: Option<i64>,
}

pub async fn list(
    conn: &mut PgConnection,
    view: InboxView,
    scope: ReadScope,
    me: AgentId,
    after: Option<ConversationNumber>,
    tag: Option<TagId>,
) -> Result<InboxPage, RepoError> {
    let after = after.map(|n| i64::try_from(n.get())).transpose().map_err(|_| RepoError::Corrupt)?;
    let mut rows: Vec<InboxRow> = sqlx::query_as(
        "WITH cursor AS (SELECT priority, updated_at, id FROM conversations WHERE number = $4
                                 AND (NOT sensitive OR $2 OR ($8 AND assignee_id = $3::uuid)))
         SELECT c.number, c.subject, ct.display_name AS contact_name,
                (SELECT ce.email::text FROM contact_emails ce WHERE ce.contact_id = c.contact_id AND ce.status <> 'bouncing'
                 ORDER BY ce.created_at, ce.email LIMIT 1) AS contact_email,
                c.status::text AS status, a.display_name AS assignee,
                to_char(c.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS updated,
                (extract(epoch FROM c.updated_at) * 1000000)::bigint AS updated_us, c.sensitive,
                coalesce(e.from_junk, false) AS from_junk, coalesce(e.sender_mismatch, false) AS sender_mismatch,
                coalesce(cardinality(e.suspicion) > 0, false) AS suspicious, c.priority::text AS priority,
                CASE WHEN c.sensitive THEN NULL ELSE left(CASE WHEN p.new_text ~ '[^[:space:]]' THEN p.new_text ELSE p.body END, $6) END AS preview,
                coalesce(c.status = 'open' AND p.kind = 'inbound', false) AS awaiting_reply
         FROM conversations c
         JOIN contacts ct ON ct.id = c.contact_id
         LEFT JOIN agents a ON a.id = c.assignee_id
         LEFT JOIN LATERAL (SELECT em.from_junk, em.sender_mismatch, em.suspicion FROM messages m
                            JOIN email_meta em ON em.message_id_pk = m.id
                            WHERE m.conversation_id = c.id ORDER BY m.created_at DESC, m.id DESC LIMIT 1) e ON true
         LEFT JOIN LATERAL (SELECT m.kind::text AS kind, m.body_new_text AS new_text, m.body_text AS body FROM messages m
                            WHERE m.conversation_id = c.id
                              AND (m.kind = 'inbound' OR (m.kind = 'public_reply' AND m.delivery IN ('queued', 'sent')))
                            ORDER BY m.created_at DESC, m.id DESC LIMIT 1) p ON true
         WHERE (NOT c.sensitive OR $2 OR ($8 AND c.assignee_id = $3::uuid))
           AND CASE $1
                 WHEN 'unassigned' THEN c.status = 'open' AND c.assignee_id IS NULL
                 WHEN 'mine' THEN c.assignee_id = $3::uuid AND c.status IN ('open', 'pending', 'snoozed')
                 WHEN 'pending' THEN c.status = 'pending'
                 WHEN 'open' THEN c.status = 'open'
                 WHEN 'resolved' THEN c.status = 'resolved'
                 WHEN 'spam' THEN c.status = 'spam'
                 WHEN 'sensitive' THEN c.sensitive AND c.status IN ('open', 'pending', 'snoozed')
                 ELSE false
               END
           AND ($7::uuid IS NULL OR EXISTS (SELECT 1 FROM conversation_tags t WHERE t.conversation_id = c.id AND t.tag_id = $7::uuid))
           AND ($4::bigint IS NULL OR EXISTS (SELECT 1 FROM cursor k WHERE c.priority < k.priority
                OR (c.priority = k.priority AND (c.updated_at, c.id) > (k.updated_at, k.id))))
         ORDER BY c.priority DESC, c.updated_at, c.id
         LIMIT $5",
    )
    .bind(view.as_str())
    .bind(scope == ReadScope::All)
    .bind(me.to_string())
    .bind(after)
    .bind(i64::from(limits::INBOX_PAGE_MAX) + 1)
    .bind(i32::from(limits::INBOX_PREVIEW_CHARS))
    .bind(tag.map(|t| t.as_uuid().to_string()))
    .bind(scope == ReadScope::AssignedSensitive)
    .fetch_all(conn)
    .await?;
    let full = rows.len() > usize::from(limits::INBOX_PAGE_MAX);
    rows.truncate(usize::from(limits::INBOX_PAGE_MAX));
    let next = if full { rows.last().map(|r| r.number) } else { None };
    Ok(InboxPage { rows, next })
}

/// Étiquettes posées sur une conversation (au plus `limits::MAX_TAGS_PER_CONVERSATION`), lues sur la connexion de la page.
pub async fn conversation_tags(conn: &mut PgConnection, conversation_id: &str) -> Result<Vec<TagId>, RepoError> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT tag_id::text FROM conversation_tags WHERE conversation_id = $1::uuid ORDER BY tag_id LIMIT $2",
    )
    .bind(conversation_id)
    .bind(i64::try_from(limits::MAX_TAGS_PER_CONVERSATION).map_err(|_| RepoError::Corrupt)?)
    .fetch_all(conn)
    .await?;
    ids.iter().map(|id| TagId::parse(id).map_err(|_| RepoError::Corrupt)).collect()
}

/// Nombre de conversations de chaque vue comptée. Pas de compteur pour *Résolues* ni *Spam* : elles grossissent sans borne.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::FromRow)]
pub struct ViewCounts {
    pub unassigned: i64,
    pub mine: i64,
    pub pending: i64,
    pub open: i64,
    pub sensitive: i64,
}

/// Compteurs des vues en une seule requête, sur les conversations `open`, `pending` ou `snoozed` seulement. Mêmes
/// conditions que `list` (un test les compare) ; une conversation sensible n'est comptée que pour l'admin et la personne assignée.
pub async fn counts(conn: &mut PgConnection, scope: ReadScope, me: AgentId) -> Result<ViewCounts, RepoError> {
    let counts = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE c.status = 'open' AND c.assignee_id IS NULL) AS unassigned,
                count(*) FILTER (WHERE c.assignee_id = $2::uuid) AS mine,
                count(*) FILTER (WHERE c.status = 'pending') AS pending,
                count(*) FILTER (WHERE c.status = 'open') AS open,
                count(*) FILTER (WHERE c.sensitive) AS sensitive
         FROM conversations c
         WHERE c.status IN ('open', 'pending', 'snoozed')
           AND (NOT c.sensitive OR $1 OR ($3 AND c.assignee_id = $2::uuid))",
    )
    .bind(scope == ReadScope::All)
    .bind(me.to_string())
    .bind(scope == ReadScope::AssignedSensitive)
    .fetch_one(conn)
    .await?;
    Ok(counts)
}

/// Une conversation et ses derniers messages (P1-T8b), textes tels qu'en base.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ConversationHead {
    pub id: String,
    pub subject: String,
    pub status: String,
    pub sensitive: bool,
    pub contact_name: Option<String>,
    pub contact_email: Option<String>,
    /// `contact_emails.status = 'verified'` pour `contact_email` (faux sans adresse).
    pub contact_email_verified: bool,
    /// Version lue, que le formulaire de réponse renvoie (P1-T9a : une réponse par version).
    pub version: i64,
    /// Agent assigné (P1-T11a), et priorité (`conv_priority`).
    pub assignee_id: Option<String>,
    /// Nom affiché de l'agent assigné (lecture seule d'un `viewer`).
    pub assignee_name: Option<String>,
    pub priority: String,
}

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct MessageRow {
    pub id: String,
    /// UTC, `AAAA-MM-JJ HH:MI`.
    pub at: String,
    /// Même instant, en microsecondes UTC depuis l'epoch (« aujourd'hui » : l'heure seule suffit).
    pub at_us: i64,
    pub kind: String,
    pub body: String,
    pub author_name: Option<String>,
    /// Agent auteur d'une réponse : lui seul peut l'annuler (F-MAIL-OUT-4).
    pub author_agent_id: Option<String>,
    /// Adresse réelle de l'expéditeur d'un email reçu (`email_meta.from_address`).
    pub from_address: Option<String>,
    pub sender_mismatch: bool,
    /// Rattaché par les en-têtes ou le sujet sans DMARC prouvé pour l'expéditeur (relecture du 7 déc., S1).
    pub attached_unverified: bool,
    pub suspicion: Vec<String>,
    pub from_junk: bool,
    /// Texte nouveau (P1-T6a), s'il diffère du corps complet.
    pub new_text: Option<String>,
    /// Un HTML nettoyé existe (affiché par `message_html`, dans une iframe isolée).
    pub has_html: bool,
    /// `message_delivery`, avec `unknown` pour un envoi dont le résultat est inconnu (P1-T9c).
    pub delivery: String,
    /// Fin du délai d'annulation (µs depuis l'epoch) tant que la ligne d'envoi n'est pas réservée ; `None` sinon.
    pub cancel_until_us: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationPage {
    pub head: ConversationHead,
    /// Du plus ancien au plus récent, au plus `CONVERSATION_PAGE_MAX_MESSAGES`.
    pub messages: Vec<MessageRow>,
    /// Messages plus anciens non affichés.
    pub older: i64,
}

/// `None` : numéro inconnu, ou conversation hors de la portée de lecture (un `viewer` et une conversation sensible).
pub async fn conversation(
    conn: &mut PgConnection,
    number: ConversationNumber,
    scope: ReadScope,
    me: AgentId,
) -> Result<Option<ConversationPage>, RepoError> {
    let number = i64::try_from(number.get()).map_err(|_| RepoError::Corrupt)?;
    let head: Option<ConversationHead> = sqlx::query_as(
        "SELECT c.id::text AS id, c.subject, c.status::text AS status, c.sensitive, ct.display_name AS contact_name,
                NULL::text AS contact_email, false AS contact_email_verified, c.version,
                c.assignee_id::text AS assignee_id, a.display_name AS assignee_name, c.priority::text AS priority
         FROM conversations c JOIN contacts ct ON ct.id = c.contact_id LEFT JOIN agents a ON a.id = c.assignee_id
         WHERE c.number = $1 AND (NOT c.sensitive OR $2 OR ($3 AND c.assignee_id = $4::uuid))",
    )
    .bind(number)
    .bind(scope == ReadScope::All)
    .bind(scope == ReadScope::AssignedSensitive)
    .bind(me.to_string())
    .fetch_optional(&mut *conn)
    .await?;
    let Some(mut head) = head else { return Ok(None) };
    // Même lecture que l'envoi (`recipient::primary`) : l'agent voit l'adresse à laquelle sa réponse partira.
    if let Some(recipient) = crate::recipient::primary(&mut *conn, &head.id).await? {
        (head.contact_email, head.contact_email_verified) = (Some(recipient.email), recipient.verified);
    }
    let mut messages: Vec<MessageRow> = sqlx::query_as(
        "SELECT m.id::text AS id, to_char(m.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS at,
                (extract(epoch FROM m.created_at) * 1000000)::bigint AS at_us, m.kind::text AS kind,
                m.body_text AS body, coalesce(a.display_name, ct.display_name) AS author_name, m.author_agent_id::text AS author_agent_id,
                e.from_address::text AS from_address, coalesce(e.sender_mismatch, false) AS sender_mismatch,
                coalesce(e.attached_unverified, false) AS attached_unverified, coalesce(e.suspicion, '{}') AS suspicion, coalesce(e.from_junk, false) AS from_junk,
                m.body_new_text AS new_text, m.body_html_clean IS NOT NULL AS has_html,
                CASE WHEN m.delivery = 'failed' AND EXISTS (SELECT 1 FROM outbox o
                         WHERE o.payload->>'message_id' = m.id::text AND o.send_error = 'unknown_result')
                     THEN 'unknown' ELSE m.delivery::text END AS delivery,
                (SELECT (extract(epoch FROM o.not_before) * 1000000)::bigint FROM outbox o
                 WHERE o.kind = 'send_email' AND o.payload->>'message_id' = m.id::text AND m.delivery = 'queued'
                   AND o.attempts = 0 AND o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL
                 ORDER BY o.created_at DESC LIMIT 1) AS cancel_until_us
         FROM messages m
         LEFT JOIN agents a ON a.id = m.author_agent_id
         LEFT JOIN contacts ct ON ct.id = m.author_contact_id
         LEFT JOIN email_meta e ON e.message_id_pk = m.id
         WHERE m.conversation_id = $1::uuid
         ORDER BY m.created_at DESC, m.id DESC LIMIT $2",
    )
    .bind(&head.id)
    .bind(i64::from(limits::CONVERSATION_PAGE_MAX_MESSAGES))
    .fetch_all(&mut *conn)
    .await?;
    messages.reverse();
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM messages WHERE conversation_id = $1::uuid")
        .bind(&head.id)
        .fetch_one(&mut *conn)
        .await?;
    let older = total - i64::try_from(messages.len()).map_err(|_| RepoError::Corrupt)?;
    Ok(Some(ConversationPage { head, messages, older }))
}

/// Une autre demande du même contact (panneau de détails).
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct RecentRequest {
    pub number: i64,
    /// Toujours `None` pour une conversation sensible : son sujet ne s'affiche qu'à l'ouverture de sa page, qui est auditée.
    pub subject: Option<String>,
    pub status: String,
    pub sensitive: bool,
}

/// Les `RECENT_REQUESTS_MAX` autres conversations du contact de la conversation `id`, les plus récentes d'abord. Hors de
/// l'admin et la personne assignée, une conversation sensible n'est jamais listée.
pub async fn recent_requests(
    conn: &mut PgConnection,
    id: &str,
    scope: ReadScope,
    me: AgentId,
) -> Result<Vec<RecentRequest>, RepoError> {
    let rows = sqlx::query_as(
        "SELECT c.number, CASE WHEN c.sensitive THEN NULL ELSE c.subject END AS subject, c.status::text AS status, c.sensitive
         FROM conversations c JOIN conversations me ON me.contact_id = c.contact_id
         WHERE me.id = $1::uuid AND c.id <> me.id AND (NOT c.sensitive OR $2 OR ($4 AND c.assignee_id = $5::uuid))
         ORDER BY c.updated_at DESC, c.id DESC LIMIT $3",
    )
    .bind(id)
    .bind(scope == ReadScope::All)
    .bind(i64::from(limits::RECENT_REQUESTS_MAX))
    .bind(scope == ReadScope::AssignedSensitive)
    .bind(me.to_string())
    .fetch_all(conn)
    .await?;
    Ok(rows)
}

/// HTML nettoyé d'un message (P1-T6c), à nettoyer de nouveau avant l'affichage.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct MessageHtml {
    pub conversation_id: String,
    pub sensitive: bool,
    pub html: String,
}

/// `None` : message inconnu, sans HTML, d'une autre conversation que `number`, ou hors de la portée de lecture.
/// `message` : UUID déjà validé par l'appelant (sinon la requête échoue, sans rien lire).
pub async fn message_html(
    conn: &mut PgConnection,
    number: ConversationNumber,
    message: &str,
    scope: ReadScope,
    me: AgentId,
) -> Result<Option<MessageHtml>, RepoError> {
    let number = i64::try_from(number.get()).map_err(|_| RepoError::Corrupt)?;
    let found = sqlx::query_as(
        "SELECT c.id::text AS conversation_id, c.sensitive, m.body_html_clean AS html
         FROM messages m JOIN conversations c ON c.id = m.conversation_id
         WHERE c.number = $1 AND m.id = $2::uuid AND (NOT c.sensitive OR $3 OR ($4 AND c.assignee_id = $5::uuid))
           AND m.body_html_clean IS NOT NULL",
    )
    .bind(number)
    .bind(message)
    .bind(scope == ReadScope::All)
    .bind(scope == ReadScope::AssignedSensitive)
    .bind(me.to_string())
    .fetch_optional(conn)
    .await?;
    Ok(found)
}

/// Trace la lecture d'une conversation sensible par `agent` (décision D3 de P1-T8) : appelée avant l'affichage, et
/// une erreur empêche l'affichage. Ni contenu ni sujet : l'agent et la conversation seulement.
pub async fn audit_sensitive_view(
    conn: &mut PgConnection,
    agent: AgentId,
    conversation: &str,
) -> Result<(), RepoError> {
    let id = domain::ConversationId::parse(conversation).map_err(|_| RepoError::Corrupt)?;
    let entry = AuditEntry {
        actor: AuditActor::Agent(agent),
        action: AuditCode::from_static("conversation.sensitive_viewed").map_err(|_| RepoError::Corrupt)?,
        target: Some(AuditTarget::new("conversation", id.as_uuid()).map_err(|_| RepoError::Corrupt)?),
        ip_hash: None,
        details: AuditDetails::default(),
    };
    crate::audit::append(conn, &entry).await?;
    Ok(())
}
