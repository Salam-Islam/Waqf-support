//! Recherche de demandes (P1-T21e1, SPEC F-SEARCH-2), en lecture seule. Les mots, déjà normalisés par
//! `domain::search::Query`, sont cherchés tels quels, n'importe où, dans la forme normalisée stockée (colonnes `*_search`
//! calculées par `search_normalize` à l'écriture, migration 0062, P2-T5a) de l'objet, le nom et les adresses du contact,
//! et le texte des messages échangés : reçus, et réponses publiques en file ou envoyées. Jamais une note interne, ni une
//! réponse annulée ou en échec ; jamais une demande indésirable. Filtres `tag:` (slug), `lang:` (langue de la demande) et
//! `from:` (une adresse du contact), F-SEARCH-1. Une demande dont le numéro est cherché est trouvée hors de la période aussi, et en tête
//! (P1-T22j).
//! P2-T5b (ADR 0023) : `LIKE '%…%'` avec `\`, `%` et `_` échappés (même sens que `strpos`, test d'équivalence), que les
//! index GIN de `pg_trgm` (migration 0065) servent dès que les mots contiennent un trigramme de lettres ou de chiffres ; le planificateur choisit entre l'index et
//! la lecture des seules demandes de la période. La période et `limits::SEARCH_RESULTS_MAX` bornent le résultat, les plus
//! récentes d'abord.

use domain::search::Query;
use domain::tag::TagSlug;
use domain::{EmailAddress, Locale, Timestamp, limits};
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

pub async fn find(conn: &mut PgConnection, query: &Query, since: Option<Timestamp>) -> Result<SearchPage, RepoError> {
    let mut rows: Vec<SearchRow> = sqlx::query_as(
        "WITH hit AS (
           SELECT c.id FROM conversations c
           WHERE c.status <> 'spam'
             AND ($2::bigint IS NULL OR c.number = $9 OR c.updated_at >= 'epoch'::timestamptz + $2::bigint * interval '1 microsecond')
             AND ($1::text IS NULL OR c.number = $9
                  OR c.subject_search LIKE $1
                  OR EXISTS (SELECT 1 FROM contacts ct WHERE ct.id = c.contact_id AND ct.name_search LIKE $1)
                  OR EXISTS (SELECT 1 FROM contact_emails ce WHERE ce.contact_id = c.contact_id
                             AND ce.email_search LIKE $1)
                  OR EXISTS (SELECT 1 FROM messages m WHERE m.conversation_id = c.id
                             AND (m.kind = 'inbound' OR (m.kind = 'public_reply' AND m.delivery IN ('queued', 'sent')))
                             AND m.body_search LIKE $1))
             AND ($6::text IS NULL OR EXISTS (SELECT 1 FROM conversation_tags t JOIN tags g ON g.id = t.tag_id
                                              WHERE t.conversation_id = c.id AND g.slug = $6))
             AND ($7::text IS NULL OR c.language = $7)
             AND ($8::text IS NULL OR EXISTS (SELECT 1 FROM contact_emails ce WHERE ce.contact_id = c.contact_id
                                              AND ce.email = $8::citext)
                  OR (c.channel = 'widget' AND EXISTS (SELECT 1 FROM contacts ct WHERE ct.id = c.contact_id
                                                       AND ct.unverified_email = $8::citext)))
           ORDER BY (c.number = $9) DESC NULLS LAST, c.updated_at DESC, c.id DESC
           LIMIT $3)
         SELECT c.number, c.subject, ct.display_name AS contact_name,
                coalesce((SELECT ce.email::text FROM contact_emails ce WHERE ce.contact_id = c.contact_id AND ce.status <> 'bouncing'
                          ORDER BY ce.email = c.confirmed_email DESC NULLS LAST, ce.email = c.reply_email DESC NULLS LAST, ce.created_at, ce.email LIMIT 1),
                         CASE WHEN c.channel = 'widget' THEN ct.unverified_email::text END) AS contact_email,
                c.status::text AS status, c.assignee_id::text AS assignee_id, a.display_name AS assignee, c.language,
                (extract(epoch FROM c.updated_at) * 1000000)::bigint AS updated_us,
                (SELECT count(*) FROM messages m WHERE m.conversation_id = c.id
                   AND (m.kind = 'inbound' OR (m.kind = 'public_reply' AND m.delivery IN ('queued', 'sent')))) AS messages,
                (SELECT left(CASE WHEN m.body_new_text ~ '[^[:space:]]' THEN m.body_new_text ELSE m.body_text END, $4)
                 FROM messages m WHERE m.conversation_id = c.id AND m.kind = 'inbound'
                   AND EXISTS (SELECT 1 FROM contacts k WHERE k.id = m.author_contact_id
                                 AND (k.id = c.contact_id OR k.merged_into = c.contact_id))
                 ORDER BY m.created_at DESC, m.id DESC LIMIT 1) AS preview,
                array(SELECT t.tag_id::text FROM conversation_tags t WHERE t.conversation_id = c.id
                      ORDER BY t.tag_id LIMIT $5) AS tags, c.version
         FROM hit h
         JOIN conversations c ON c.id = h.id
         JOIN contacts ct ON ct.id = c.contact_id
         LEFT JOIN agents a ON a.id = c.assignee_id
         ORDER BY (c.number = $9) DESC NULLS LAST, c.updated_at DESC, c.id DESC",
    )
    .bind(query.words().map(contains_pattern))
    .bind(since.map(|t| t.as_unix_micros()))
    .bind(i64::from(limits::SEARCH_RESULTS_MAX) + 1)
    .bind(i32::from(limits::SEARCH_PREVIEW_CHARS))
    .bind(i64::try_from(limits::MAX_TAGS_PER_CONVERSATION).map_err(|_| RepoError::Corrupt)?)
    .bind(query.tag().map(TagSlug::as_str))
    .bind(query.lang().map(Locale::as_str))
    .bind(query.from().map(EmailAddress::as_str))
    .bind(query.number().map(|n| i64::try_from(n.get())).transpose().map_err(|_| RepoError::Corrupt)?)
    // Requête préparée sans nom, donc planifiée à chaque fois avec les vraies valeurs : le plan générique que PostgreSQL
    // peut choisir après cinq exécutions d'une requête nommée ignore le motif et la période et lit l'index des messages
    // une fois par demande (0,47 s mesurées sur 100 000 messages pour un mot rare, contre 6 ms).
    .persistent(false)
    .fetch_all(conn)
    .await?;
    let more = rows.len() > usize::from(limits::SEARCH_RESULTS_MAX);
    rows.truncate(usize::from(limits::SEARCH_RESULTS_MAX));
    Ok(SearchPage { rows, more })
}

/// Motif `LIKE` qui trouve `words` n'importe où : `\`, `%` et `_` échappés (caractère d'échappement par défaut, `\`),
/// pour que `LIKE` dise exactement ce que disait `strpos` ; une valeur liée, jamais du SQL construit.
pub(crate) fn contains_pattern(words: &str) -> String {
    let mut pattern = String::with_capacity(words.len() + 2);
    pattern.push('%');
    for c in words.chars() {
        if matches!(c, '\\' | '%' | '_') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push('%');
    pattern
}
