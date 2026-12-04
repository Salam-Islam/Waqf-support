//! Liste de l'inbox (P1-T8a, SPEC F-INBOX-1 et 2), en lecture seule. Tri par priorité, puis par ancienneté de la
//! dernière activité ; pagination par clé `(priorité, updated_at, id)` après une conversation donnée par son numéro.
//! Limite acceptée : une conversation qui change entre deux pages peut y sauter ou s'y répéter.

use domain::authz::ReadScope;
use domain::inbox::InboxView;
use domain::{AgentId, ConversationNumber, limits};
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
    pub sensitive: bool,
    /// Marques du dernier email reçu.
    pub from_junk: bool,
    pub sender_mismatch: bool,
    pub suspicious: bool,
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
) -> Result<InboxPage, RepoError> {
    let after = after.map(|n| i64::try_from(n.get())).transpose().map_err(|_| RepoError::Corrupt)?;
    let mut rows: Vec<InboxRow> = sqlx::query_as(
        "WITH cursor AS (SELECT priority, updated_at, id FROM conversations WHERE number = $4 AND ($2 OR NOT sensitive))
         SELECT c.number, c.subject, ct.display_name AS contact_name,
                (SELECT ce.email::text FROM contact_emails ce WHERE ce.contact_id = c.contact_id
                 ORDER BY ce.created_at, ce.email LIMIT 1) AS contact_email,
                c.status::text AS status, a.display_name AS assignee,
                to_char(c.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS updated, c.sensitive,
                coalesce(e.from_junk, false) AS from_junk, coalesce(e.sender_mismatch, false) AS sender_mismatch,
                coalesce(cardinality(e.suspicion) > 0, false) AS suspicious
         FROM conversations c
         JOIN contacts ct ON ct.id = c.contact_id
         LEFT JOIN agents a ON a.id = c.assignee_id
         LEFT JOIN LATERAL (SELECT em.from_junk, em.sender_mismatch, em.suspicion FROM messages m
                            JOIN email_meta em ON em.message_id_pk = m.id
                            WHERE m.conversation_id = c.id ORDER BY m.created_at DESC, m.id DESC LIMIT 1) e ON true
         WHERE ($2 OR NOT c.sensitive)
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
    .fetch_all(conn)
    .await?;
    let full = rows.len() > usize::from(limits::INBOX_PAGE_MAX);
    rows.truncate(usize::from(limits::INBOX_PAGE_MAX));
    let next = if full { rows.last().map(|r| r.number) } else { None };
    Ok(InboxPage { rows, next })
}
