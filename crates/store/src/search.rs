//! Recherche de demandes (P1-T21e1, SPEC F-SEARCH-2), en lecture seule. Les mots sont cherchés tels quels, sans tenir
//! compte de la casse (`lower`, règles Unicode de la base), dans l'objet, le nom et les adresses du contact, et le texte
//! des messages échangés : reçus, et réponses publiques en file ou envoyées. Jamais une note interne, ni une réponse
//! annulée ou en échec ; jamais une demande indésirable. `strpos` ne connaît pas de joker : `%` et `_` sont des
//! caractères. Sans index (P2-T5 apportera le plein texte) : la période et `limits::SEARCH_RESULTS_MAX` bornent la lecture.

use domain::search::SearchText;
use domain::{Timestamp, limits};
use sqlx::PgConnection;

use crate::conversation::RepoError;

/// Un résultat, du plus récent au plus ancien (dernière activité) ; textes tels qu'en base, à neutraliser et échapper à l'affichage.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct SearchRow {
    pub number: i64,
    pub subject: String,
    pub contact_name: Option<String>,
    pub contact_email: Option<String>,
    /// `conv_status`, en texte.
    pub status: String,
    pub assignee_id: Option<String>,
    pub assignee: Option<String>,
    pub language: Option<String>,
    /// Dernière activité, en microsecondes UTC depuis l'epoch.
    pub updated_us: i64,
    /// Messages échangés (mêmes règles que la recherche).
    pub messages: i64,
    /// Début du dernier message reçu du contact (texte nouveau s'il est stocké et non vide).
    pub preview: Option<String>,
    /// Identifiants des étiquettes posées.
    pub tags: Vec<String>,
    /// Version de la demande (verrou optimiste) : un geste en lot la renvoie telle que la page l'a montrée.
    pub version: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchPage {
    pub rows: Vec<SearchRow>,
    /// D'autres demandes répondent aussi, au-delà de la borne.
    pub more: bool,
}

pub async fn find(
    conn: &mut PgConnection,
    text: Option<&SearchText>,
    since: Option<Timestamp>,
) -> Result<SearchPage, RepoError> {
    let mut rows: Vec<SearchRow> = sqlx::query_as(
        "WITH hit AS (
           SELECT c.id FROM conversations c
           WHERE c.status <> 'spam'
             AND ($2::bigint IS NULL OR c.updated_at >= 'epoch'::timestamptz + $2::bigint * interval '1 microsecond')
             AND ($1::text IS NULL OR strpos(lower(c.subject), lower($1)) > 0
                  OR EXISTS (SELECT 1 FROM contacts ct WHERE ct.id = c.contact_id
                             AND strpos(lower(coalesce(ct.display_name, '')), lower($1)) > 0)
                  OR EXISTS (SELECT 1 FROM contact_emails ce WHERE ce.contact_id = c.contact_id
                             AND strpos(lower(ce.email::text), lower($1)) > 0)
                  OR EXISTS (SELECT 1 FROM messages m WHERE m.conversation_id = c.id
                             AND (m.kind = 'inbound' OR (m.kind = 'public_reply' AND m.delivery IN ('queued', 'sent')))
                             AND strpos(lower(m.body_text), lower($1)) > 0))
           ORDER BY c.updated_at DESC, c.id DESC
           LIMIT $3)
         SELECT c.number, c.subject, ct.display_name AS contact_name,
                (SELECT ce.email::text FROM contact_emails ce WHERE ce.contact_id = c.contact_id AND ce.status <> 'bouncing'
                 ORDER BY ce.created_at, ce.email LIMIT 1) AS contact_email,
                c.status::text AS status, c.assignee_id::text AS assignee_id, a.display_name AS assignee, c.language,
                (extract(epoch FROM c.updated_at) * 1000000)::bigint AS updated_us,
                (SELECT count(*) FROM messages m WHERE m.conversation_id = c.id
                   AND (m.kind = 'inbound' OR (m.kind = 'public_reply' AND m.delivery IN ('queued', 'sent')))) AS messages,
                (SELECT left(CASE WHEN m.body_new_text ~ '[^[:space:]]' THEN m.body_new_text ELSE m.body_text END, $4)
                 FROM messages m WHERE m.conversation_id = c.id AND m.kind = 'inbound' AND m.author_contact_id = c.contact_id
                 ORDER BY m.created_at DESC, m.id DESC LIMIT 1) AS preview,
                array(SELECT t.tag_id::text FROM conversation_tags t WHERE t.conversation_id = c.id
                      ORDER BY t.tag_id LIMIT $5) AS tags, c.version
         FROM hit h
         JOIN conversations c ON c.id = h.id
         JOIN contacts ct ON ct.id = c.contact_id
         LEFT JOIN agents a ON a.id = c.assignee_id
         ORDER BY c.updated_at DESC, c.id DESC",
    )
    .bind(text.map(SearchText::as_str))
    .bind(since.map(|t| t.as_unix_micros()))
    .bind(i64::from(limits::SEARCH_RESULTS_MAX) + 1)
    .bind(i32::from(limits::SEARCH_PREVIEW_CHARS))
    .bind(i64::try_from(limits::MAX_TAGS_PER_CONVERSATION).map_err(|_| RepoError::Corrupt)?)
    .fetch_all(conn)
    .await?;
    let more = rows.len() > usize::from(limits::SEARCH_RESULTS_MAX);
    rows.truncate(usize::from(limits::SEARCH_RESULTS_MAX));
    Ok(SearchPage { rows, more })
}
