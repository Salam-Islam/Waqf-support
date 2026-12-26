//! Historique du bot (P5-T5c, BOT §13) : les versions mises en ligne, de la plus récente à la plus ancienne, et le contenu
//! de l'une d'elles. Lecture seule. Le contenu n'est rendu que si ses empreintes correspondent à la ligne ; ses liens ne sont
//! pas revérifiés : il se lit et se compare, il ne se sert pas.

use domain::authz::CanFollowBot;
use domain::bot::graph::Graph;
use domain::bot::graph::risk::Shown;
use domain::{Locale, ResponseId, limits};
use sqlx::{FromRow, PgConnection};

use crate::bot::BotStoreError;
use crate::bot_review::{ContentDigest, Stored, content_of, number_u64, read_shown, record_digest};

/// Une version, sans ses textes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub number: u64,
    /// `first`, `publish`, `fix`, `withdraw` ou `rollback`.
    pub origin: String,
    pub languages: Vec<String>,
    /// Vide pour une version caviardée.
    pub note: String,
    /// `None` : la première version, faite par le serveur.
    pub author: Option<String>,
    pub approver: Option<String>,
    /// `AAAA-MM-JJ HH:MI`, UTC.
    pub at: String,
    pub redacted: bool,
    /// Désignée par le pointeur, bot en marche ou arrêté.
    pub designated: bool,
    /// Faux : la note ou l'origine ne correspond plus à l'empreinte de la ligne. Les textes sont vérifiés par `content`.
    pub intact: bool,
}

#[derive(FromRow)]
struct Row {
    number: i64,
    origin: String,
    languages: Vec<String>,
    note: String,
    author: Option<String>,
    approver: Option<String>,
    at: String,
    redacted: bool,
    designated: bool,
    content_digest: Vec<u8>,
    record_digest: Vec<u8>,
}

impl Row {
    fn read(self) -> Result<Version, BotStoreError> {
        let Row { number, origin, languages, note, author, approver, at, redacted, designated, .. } = self;
        let content = ContentDigest::from_stored(&self.content_digest)?;
        // Le caviardage vide la note et garde les empreintes d'origine.
        let intact = redacted || record_digest(number, &origin, &content, &note).as_slice() == self.record_digest;
        let number = number_u64(number)?;
        Ok(Version { number, origin, languages, note, author, approver, at, redacted, designated, intact })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct History {
    pub versions: Vec<Version>,
    /// Il y en a de plus anciennes que la dernière rendue.
    pub more: bool,
}

/// `BOT_HISTORY_PAGE` versions au plus, plus anciennes que `before`.
pub async fn versions(
    conn: &mut PgConnection,
    _: &CanFollowBot,
    before: Option<u64>,
) -> Result<History, BotStoreError> {
    let before = before.map_or(i64::MAX, |n| i64::try_from(n).unwrap_or(i64::MAX));
    let page = i64::try_from(limits::BOT_HISTORY_PAGE).map_err(|_| BotStoreError::Corrupt)?;
    let mut rows: Vec<Row> = sqlx::query_as(
        "SELECT v.number, v.origin, v.languages, v.note, a.display_name AS author, p.display_name AS approver,
                to_char(v.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS at,
                v.redacted_at IS NOT NULL AS redacted, coalesce(v.number = l.version, false) AS designated,
                v.content_digest, v.record_digest
         FROM bot_versions v CROSS JOIN bot_live l
              LEFT JOIN agents a ON a.id = v.author_id LEFT JOIN agents p ON p.id = v.approver_id
         WHERE v.number < $1 ORDER BY v.number DESC LIMIT $2",
    )
    .bind(before)
    .bind(page + 1)
    .fetch_all(conn)
    .await?;
    let more = rows.len() > limits::BOT_HISTORY_PAGE;
    rows.truncate(limits::BOT_HISTORY_PAGE);
    Ok(History { versions: rows.into_iter().map(Row::read).collect::<Result<_, _>>()?, more })
}

/// Ce que montre une version : graphe, langues servies, textes des réponses citées, réponses marquées « officielle ».
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Content {
    pub digest: ContentDigest,
    pub languages: Vec<Locale>,
    pub graph: Graph,
    pub responses: Vec<(ResponseId, Vec<(Locale, String)>)>,
    pub official: Vec<ResponseId>,
}

impl Content {
    #[must_use]
    pub fn shown(&self) -> Shown<'_> {
        Shown { graph: &self.graph, languages: &self.languages, responses: &self.responses, official: &self.official }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kept {
    Content(Content),
    Redacted,
    /// Ligne réécrite en base, ou qui ne se lit plus.
    Unreadable,
}

/// origine, langues, textes, empreinte du contenu, empreinte de l'enregistrement, note, caviardée.
type Texts = (String, Vec<String>, String, Vec<u8>, Vec<u8>, String, bool);

/// `None` : un numéro qui n'existe pas.
pub async fn content(conn: &mut PgConnection, _: &CanFollowBot, version: u64) -> Result<Option<Kept>, BotStoreError> {
    let Ok(number) = i64::try_from(version) else { return Ok(None) };
    let row: Option<Texts> = sqlx::query_as(
        "SELECT origin, languages, texts, content_digest, record_digest, note, redacted_at IS NOT NULL
         FROM bot_versions WHERE number = $1",
    )
    .bind(number)
    .fetch_optional(conn)
    .await?;
    let Some((origin, languages, texts, content, record, note, redacted)) = row else { return Ok(None) };
    if redacted {
        return Ok(Some(Kept::Redacted));
    }
    let codes: Vec<&str> = languages.iter().map(String::as_str).collect();
    let digest = content_of(&codes, texts.as_bytes());
    if digest.as_bytes().as_slice() != content.as_slice()
        || record_digest(number, &origin, &digest, &note).as_slice() != record.as_slice()
    {
        return Ok(Some(Kept::Unreadable));
    }
    Ok(Some(match read_shown(&Stored { languages, texts }) {
        Ok((graph, languages, responses, official)) => {
            Kept::Content(Content { digest, languages, graph, responses, official })
        }
        Err(_) => Kept::Unreadable,
    }))
}
