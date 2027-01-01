//! Lecture des entrées des listes sans demande (P5-T16c, F-BOT-17, BOT §17), pour l'écran « Listes ». Les gestes sont dans
//! [`crate::bot_lists`].

use std::collections::BTreeMap;

use domain::authz::CanHandleLists;
use domain::bot::graph::BlockId;
use domain::bot::list::{EntryStatus, ListName};
use domain::search::{SearchText, normalize};
use domain::{BotListId, ConversationNumber, ListEntryId, Locale, Timestamp, limits};
use sqlx::PgConnection;

use crate::bot_lists::Seen;
use crate::bot_trail::{self, GivenAnswer};
use crate::conversation::RepoError;
use crate::search::contains_pattern;

/// Une entrée, avec tout ce que l'équipe en voit. Pas de `Debug` : données personnelles.
#[derive(Clone, PartialEq, Eq)]
pub struct Entry {
    pub seen: Seen,
    pub list: BotListId,
    pub list_name: ListName,
    pub locale: Locale,
    /// UTC, à la minute.
    pub at: String,
    /// Place dans la suite des pages.
    pub place: Place,
    pub status: EntryStatus,
    pub note: Option<String>,
    /// L'entrée gardée, si celle-ci est un doublon rangé.
    pub under: Option<ListEntryId>,
    /// Doublons rangés sous elle.
    pub duplicates: i64,
    /// Numéro de la demande qu'elle est devenue.
    pub request: Option<ConversationNumber>,
    /// La personne a laissé son adresse et un texte : on peut en faire une demande.
    pub answerable: bool,
    /// Dans l'ordre du parcours, toujours jugées sur leur version.
    pub answers: Vec<GivenAnswer>,
}

/// Où une page s'arrête : la suivante commence juste après cette entrée, qu'elle existe encore ou non.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    sent_us: i64,
    id: ListEntryId,
}

impl Place {
    pub fn parse(text: &str) -> Option<Self> {
        let (sent_us, id) = text.split_once('.')?;
        let sent_us = Timestamp::from_unix_micros(sent_us.parse().ok()?).ok()?.as_unix_micros();
        Some(Self { sent_us, id: ListEntryId::parse(id).ok()? })
    }

    pub fn code(&self) -> String {
        format!("{}.{}", self.sent_us, self.id.as_uuid())
    }
}

/// Les entrées demandées, de la plus récente à la plus ancienne.
#[derive(Default, Clone)]
pub struct Asked {
    pub list: Option<BotListId>,
    pub status: Option<EntryStatus>,
    /// Cherchés dans les réponses (email compris) et la note, comme dans la recherche de demandes. Une recherche montre aussi les
    /// doublons rangés : tout ce qu'une personne a envoyé se retrouve.
    pub words: Option<SearchText>,
    pub after: Option<Place>,
    /// Seulement les entrées sous lesquelles celle-ci peut se ranger : ni elle, ni un doublon déjà rangé.
    pub beside: Option<ListEntryId>,
}

pub struct Page {
    pub entries: Vec<Entry>,
    /// Il y en a de plus anciennes.
    pub more: bool,
}

/// Une page d'au plus `BOT_LIST_PAGE` entrées ; sans recherche, les doublons rangés n'y sont pas.
pub async fn page(conn: &mut PgConnection, _cap: &CanHandleLists, asked: &Asked) -> Result<Page, RepoError> {
    if finds_nothing(asked) {
        return Ok(Page { entries: Vec::new(), more: false });
    }
    let rows = rows(conn, asked, None, None, limits::BOT_LIST_PAGE).await?;
    cut(conn, rows).await
}

/// Une ligne de l'export CSV. Pas de `Debug` : données personnelles.
pub struct Line {
    pub at: String,
    pub list_name: String,
    pub status: EntryStatus,
    pub locale: Locale,
    /// Elle-même un doublon rangé : seule une recherche de mots en montre.
    pub grouped: bool,
    /// Doublons rangés sous elle.
    pub duplicates: i64,
    pub text: String,
    pub email: String,
    pub note: Option<String>,
}

/// Toutes les entrées de cette recherche, celles que l'écran montre page à page, lues par paquets ; `None` : plus de
/// `BOT_LIST_EXPORT_MAX`, ou plus de `BOT_LIST_EXPORT_MAX_BYTES` de textes. Elles ne sortent que par [`crate::bot_lists::export`].
pub(crate) async fn export(
    conn: &mut PgConnection,
    _cap: &CanHandleLists,
    asked: &Asked,
) -> Result<Option<Vec<Line>>, RepoError> {
    if finds_nothing(asked) {
        return Ok(Some(Vec::new()));
    }
    let line = |row: Row| -> Result<Line, RepoError> {
        let said = |email: bool, between: &str| {
            let of_kind = row.answers.iter().zip(&row.emails).filter(|(_, is_email)| **is_email == email);
            of_kind.map(|(value, _)| value.as_str()).collect::<Vec<_>>().join(between)
        };
        Ok(Line {
            text: said(false, "\n\n"),
            email: said(true, ", "),
            at: row.at,
            list_name: row.list_name,
            status: EntryStatus::parse(&row.status).ok_or(RepoError::Corrupt)?,
            locale: Locale::parse(&row.locale).map_err(|_| RepoError::Corrupt)?,
            grouped: row.under.is_some(),
            duplicates: row.duplicates,
            note: row.note,
        })
    };
    let (mut lines, mut bytes, mut asked) = (Vec::new(), 0_usize, asked.clone());
    loop {
        let rows = rows(conn, &asked, None, None, limits::BOT_LIST_EXPORT_BATCH).await?;
        let Some(last) = rows.last() else { return Ok(Some(lines)) };
        let id = ListEntryId::parse(&last.id).map_err(|_| RepoError::Corrupt)?;
        asked.after = Some(Place { sent_us: last.sent_us, id });
        for row in rows {
            let line = line(row)?;
            bytes =
                bytes.saturating_add(line.text.len() + line.email.len() + line.note.as_ref().map_or(0, String::len));
            lines.push(line);
        }
        if lines.len() > limits::BOT_LIST_EXPORT_MAX || bytes > limits::BOT_LIST_EXPORT_MAX_BYTES {
            return Ok(None);
        }
    }
}

/// Des mots faits seulement de signes que la recherche ignore ne trouvent rien, plutôt que tout.
fn finds_nothing(asked: &Asked) -> bool {
    asked.words.as_ref().is_some_and(|words| normalize(words.as_str()).trim().is_empty())
}

async fn cut(conn: &mut PgConnection, mut rows: Vec<Row>) -> Result<Page, RepoError> {
    let more = rows.len() > limits::BOT_LIST_PAGE;
    rows.truncate(limits::BOT_LIST_PAGE);
    Ok(Page { entries: titled(conn, rows).await?, more })
}

/// Cette entrée, rangée ou non ; `None` : supprimée ou effacée.
pub async fn one(conn: &mut PgConnection, _cap: &CanHandleLists, id: ListEntryId) -> Result<Option<Entry>, RepoError> {
    let rows = rows(conn, &Asked::default(), Some(id), None, 1).await?;
    Ok(titled(conn, rows).await?.pop())
}

/// Les plus récents doublons rangés sous cette entrée, au plus `BOT_LIST_PAGE`.
pub async fn duplicates(conn: &mut PgConnection, _cap: &CanHandleLists, kept: ListEntryId) -> Result<Page, RepoError> {
    let rows = rows(conn, &Asked::default(), None, Some(kept), limits::BOT_LIST_PAGE).await?;
    cut(conn, rows).await
}

#[derive(sqlx::FromRow)]
struct Row {
    id: String,
    revision: i64,
    list_id: String,
    list_name: String,
    bot_version: i64,
    locale: String,
    at: String,
    sent_us: i64,
    status: String,
    note: Option<String>,
    under: Option<String>,
    duplicates: i64,
    request: Option<i64>,
    questions: Vec<i64>,
    answers: Vec<String>,
    emails: Vec<bool>,
}

/// Une de plus que `limit` : il y en a donc d'autres.
async fn rows(
    conn: &mut PgConnection,
    asked: &Asked,
    only: Option<ListEntryId>,
    under: Option<ListEntryId>,
    limit: usize,
) -> Result<Vec<Row>, RepoError> {
    let uuid = |id: ListEntryId| id.as_uuid().to_string();
    let rows = sqlx::query_as(
        "SELECT e.id::text, e.revision, e.list_id::text, l.name AS list_name, e.bot_version, e.locale,
                to_char(e.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS at,
                (extract(epoch FROM e.created_at) * 1000000)::bigint AS sent_us, e.status, e.note, e.merged_into::text AS under,
                (SELECT count(*) FROM bot_list_entries d WHERE d.merged_into = e.id) AS duplicates,
                array(SELECT a.question FROM bot_list_answers a WHERE a.entry_id = e.id ORDER BY a.rank) AS questions,
                array(SELECT a.value FROM bot_list_answers a WHERE a.entry_id = e.id ORDER BY a.rank) AS answers,
                array(SELECT a.is_email FROM bot_list_answers a WHERE a.entry_id = e.id ORDER BY a.rank) AS emails,
                (SELECT c.number FROM conversations c WHERE c.id = e.conversation_id) AS request
         FROM bot_list_entries e JOIN bot_lists l ON l.id = e.list_id
         WHERE ($1::uuid IS NULL OR e.list_id = $1::uuid) AND ($2::text IS NULL OR e.status = $2)
           AND ($3::text IS NULL OR e.id IN (SELECT a.entry_id FROM bot_list_answers a WHERE a.value_search LIKE $3
                                             UNION SELECT n.id FROM bot_list_entries n WHERE n.note_search LIKE $3))
           AND ($4::bigint IS NULL OR (e.created_at, e.id) < ('epoch'::timestamptz + $4 * interval '1 microsecond', $5::uuid))
           AND ($6::uuid IS NULL OR e.id = $6::uuid) AND ($7::uuid IS NULL OR e.merged_into = $7::uuid)
           AND (e.merged_into IS NULL OR $3 IS NOT NULL OR $6 IS NOT NULL OR $7 IS NOT NULL)
           AND ($9::uuid IS NULL OR (e.merged_into IS NULL AND e.id <> $9::uuid))
         ORDER BY e.created_at DESC, e.id DESC LIMIT $8",
    )
    .bind(asked.list.map(|id| id.as_uuid().to_string()))
    .bind(asked.status.map(EntryStatus::as_str))
    .bind(asked.words.as_ref().map(|words| contains_pattern(normalize(words.as_str()).trim_matches(' '))))
    .bind(asked.after.map(|place| place.sent_us))
    .bind(asked.after.map(|place| uuid(place.id)))
    .bind(only.map(uuid))
    .bind(under.map(uuid))
    .bind(i64::try_from(limit).unwrap_or(i64::MAX).saturating_add(1))
    .bind(asked.beside.map(uuid))
    // Planifiée avec les vraies valeurs, comme la recherche de demandes : la plupart des filtres sont absents.
    .persistent(false)
    .fetch_all(conn)
    .await?;
    Ok(rows)
}

pub(crate) fn number(read: i64) -> Result<ConversationNumber, RepoError> {
    u64::try_from(read).ok().and_then(|n| ConversationNumber::new(n).ok()).ok_or(RepoError::Corrupt)
}

/// Les entrées dans le même ordre, leurs intitulés lus une fois par version suivie.
async fn titled(conn: &mut PgConnection, rows: Vec<Row>) -> Result<Vec<Entry>, RepoError> {
    let mut by_version: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
    let mut entries = Vec::with_capacity(rows.len());
    let mut given = Vec::with_capacity(rows.len());
    for (at, row) in rows.into_iter().enumerate() {
        by_version.entry(row.bot_version).or_default().push(at);
        let (entry, questions) = entry(row)?;
        entries.push(entry);
        given.push(questions);
    }
    for (version, places) in by_version {
        let sent = places.iter().filter_map(|at| given.get(*at).cloned()).collect();
        let titles = bot_trail::titles(conn, version, sent).await?;
        for (at, titles) in places.into_iter().zip(titles) {
            let answers = entries.get_mut(at).into_iter().flat_map(|entry| &mut entry.answers);
            for (answer, titles) in answers.zip(titles) {
                answer.titles = titles;
            }
        }
    }
    Ok(entries)
}

/// L'entrée sans ses intitulés, et ses réponses avec le numéro de leur question.
fn entry(row: Row) -> Result<(Entry, Vec<(BlockId, String)>), RepoError> {
    let id = ListEntryId::parse(&row.id).map_err(|_| RepoError::Corrupt)?;
    let question = |id: &i64| u32::try_from(*id).ok().and_then(|id| BlockId::new(id).ok()).ok_or(RepoError::Corrupt);
    let questions = row.questions.iter().map(question).collect::<Result<Vec<_>, _>>()?;
    let given = questions.into_iter().zip(row.answers.iter().cloned()).collect();
    let entry = Entry {
        seen: Seen { id, revision: row.revision },
        list: BotListId::parse(&row.list_id).map_err(|_| RepoError::Corrupt)?,
        list_name: ListName::parse(&row.list_name).map_err(|_| RepoError::Corrupt)?,
        locale: Locale::parse(&row.locale).map_err(|_| RepoError::Corrupt)?,
        at: row.at,
        place: Place { sent_us: row.sent_us, id },
        status: EntryStatus::parse(&row.status).ok_or(RepoError::Corrupt)?,
        note: row.note,
        under: row.under.map(|id| ListEntryId::parse(&id).map_err(|_| RepoError::Corrupt)).transpose()?,
        duplicates: row.duplicates,
        request: row.request.map(number).transpose()?,
        answerable: row.emails.contains(&true) && row.emails.contains(&false),
        answers: row
            .answers
            .into_iter()
            .map(|value| GivenAnswer { titles: Vec::new(), value, verified: true })
            .collect(),
    };
    Ok((entry, given))
}
