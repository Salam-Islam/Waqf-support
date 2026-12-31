//! Historique du bot (P5-T5c, BOT §13) : `GET /bot/history` liste les versions mises en ligne, `GET /bot/history/{numéro}`
//! dit ce qui a changé depuis la version d'avant. Lecture seule, pour qui suit le bot (`CanFollowBot`, D8) ; 404 pour les
//! autres. La liste porte aussi l'état du bot et le geste d'arrêt (`bot_switch`).

use askama::Template;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::ResponseId;
use domain::authz::{CanFollowBot, Principal, can_administer_bot, can_follow_bot, can_publish_bot};
use domain::bot::graph::Graph;
use sqlx::PgConnection;
use store::bot::{BotStoreError, Live};
use store::bot_history::{self, Content, History, Kept, Version};
use store::bot_live;

use crate::bot_changes::{Change, changes, separators, show_drawn};
use crate::bot_names::{Cited, ReadError};
use crate::bot_switch::{self, Resume, Stop, Switch};
use crate::help_history::parameter;
use crate::inbox::{Nav, iso_minute};
use crate::response_list::language_name;
use crate::session::Signed;
use crate::{AppState, assets, i18n, render, with_nav};

/// Une version, prête pour l'affichage.
pub(crate) struct Line {
    pub(crate) v: Version,
    pub(crate) datetime: Option<String>,
    pub(crate) languages: String,
    /// Clé de la phrase qui dit d'où elle vient.
    pub(crate) origin: &'static str,
}

/// Clé de la phrase qui dit d'où vient une version.
fn origin(code: &str) -> &'static str {
    match code {
        "first" => "bot-log-origin-first",
        "rollback" => "bot-log-origin-rollback",
        "fix" => "bot-log-origin-fix",
        "withdraw" => "bot-log-origin-withdraw",
        _ => "bot-log-origin-publish",
    }
}

pub(crate) fn line(tr: &i18n::Tr<'_>, v: Version) -> Line {
    let languages: Vec<String> = v.languages.iter().map(|code| language_name(tr, code)).collect();
    Line { datetime: iso_minute(&v.at), languages: languages.join(separators(tr).0), origin: origin(&v.origin), v }
}

#[derive(Template)]
#[template(path = "bot_history.html")]
struct ListPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    s: Switch,
    lines: Vec<Line>,
    /// Faux sur la première page seulement.
    older: bool,
    next: Option<u64>,
    /// Une version vient d'être mise en ligne depuis `bot_publish` ou `bot_back`.
    done: bool,
    /// La version d'avant celle en ligne, si cette personne peut la remettre.
    back: Option<u64>,
}

/// Ce que la page d'une version montre sous son en-tête.
enum Shown {
    /// Le dit `false` : la version d'avant ne se lit plus, tout le contenu est donné.
    Changes(Vec<Change>, bool),
    First(Vec<Change>),
    Redacted,
    Unreadable,
}

#[derive(Template)]
#[template(path = "bot_version.html")]
struct VersionPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    line: Line,
    shown: Shown,
    /// Son contenu se lit, donc se dessine.
    drawn: bool,
    /// Cette personne peut remettre cette version en ligne.
    back: bool,
    /// Elle peut l'exporter, en effacer les textes (P5-T3g).
    export: bool,
    redact: bool,
}

pub(crate) fn failed(error: &ReadError) -> Response {
    tracing::error!(%error, "historique du bot : erreur");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

pub(crate) fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

pub(crate) async fn list(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let Ok(cap) = can_follow_bot(&principal) else { return not_found() };
    let before = match parameter(query.as_deref(), "before").map(|text| text.parse::<u64>()) {
        None => None,
        Some(Ok(before)) => Some(before),
        Some(Err(_)) => return not_found(),
    };
    let done = parameter(query.as_deref(), "done").is_some();
    let read = async {
        let s = bot_switch::read(&state, &cap, &principal).await?;
        Ok::<_, ReadError>((s, bot_history::versions(&mut *state.pool.acquire().await?, &cap, before).await?))
    };
    let (s, History { versions, more }) = match read.await {
        Ok(history) => history,
        Err(error) => return failed(&error),
    };
    let next = versions.last().filter(|_| more).map(|v| v.number);
    with_nav(&state, &headers, &principal, "/bot", |tr, csrf_token, nav| {
        let previous = |v: &&Version| before.is_none() && v.number.checked_add(1) == s.version;
        let back = versions.iter().find(previous).filter(|v| can_back(&principal, s.version, v)).map(|v| v.number);
        let lines = versions.into_iter().map(|v| line(&tr, v)).collect();
        let older = before.is_some();
        render(&ListPage { purpose: "bot_stop", s, lines, older, next, done, back, tr, nav, csrf_token })
    })
    .await
}

/// Une version plus ancienne que celle en ligne, encore lisible, pour qui peut mettre en ligne (D11).
fn can_back(principal: &Principal, live: Option<u64>, v: &Version) -> bool {
    can_publish_bot(principal).is_ok() && live.is_some_and(|live| v.number < live) && v.intact && !v.redacted
}

/// Ce que ces contenus citent.
pub(crate) async fn cited(conn: &mut PgConnection, kept: [Option<&Kept>; 2]) -> Result<Cited, ReadError> {
    let contents: Vec<&Content> = kept.into_iter().flatten().filter_map(content).collect();
    let ids = contents.iter().flat_map(|content| content.responses.iter().map(|(id, _)| *id));
    let ids: Vec<ResponseId> = ids.collect::<std::collections::BTreeSet<_>>().into_iter().collect();
    let graphs: Vec<&Graph> = contents.iter().map(|content| &content.graph).collect();
    Cited::read(conn, &ids, &graphs).await
}

struct Read {
    /// La version en ligne.
    live: Option<u64>,
    version: Version,
    kept: Kept,
    /// `None` : la première version.
    previous: Option<Kept>,
    cited: Cited,
}

pub(crate) fn content(kept: &Kept) -> Option<&Content> {
    match kept {
        Kept::Content(content) => Some(content),
        Kept::Redacted | Kept::Unreadable => None,
    }
}

/// Une version et ce qui en reste ; `None` : un numéro qui n'existe pas.
pub(crate) async fn held(
    conn: &mut PgConnection,
    cap: &CanFollowBot,
    number: u64,
) -> Result<Option<(Version, Kept)>, BotStoreError> {
    let listed = bot_history::versions(conn, cap, number.checked_add(1)).await?.versions;
    let Some(version) = listed.into_iter().next().filter(|v| v.number == number) else { return Ok(None) };
    let Some(kept) = bot_history::content(conn, cap, number).await? else { return Ok(None) };
    // La liste ne relit pas les textes ; ici, un contenu réécrit retire aussi la note et l'origine.
    Ok(Some((Version { intact: version.intact && kept != Kept::Unreadable, ..version }, kept)))
}

async fn read(state: &AppState, cap: &CanFollowBot, number: u64) -> Result<Option<Read>, ReadError> {
    let mut conn = state.pool.acquire().await?;
    let Some((version, kept)) = held(&mut conn, cap, number).await? else { return Ok(None) };
    let previous = match number.checked_sub(1) {
        Some(before) => bot_history::content(&mut conn, cap, before).await?,
        None => None,
    };
    let cited = cited(&mut conn, [Some(&kept), previous.as_ref()]).await?;
    let live = match bot_live::status(&mut conn, cap).await?.live {
        Live::Running { version } => Some(version),
        Live::Stopped { version } => version,
    };
    Ok(Some(Read { live, version, kept, previous, cited }))
}

pub(crate) async fn version(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    Path(number): Path<String>,
) -> Response {
    let Ok(cap) = can_follow_bot(&principal) else { return not_found() };
    let Ok(number) = number.parse::<u64>() else { return not_found() };
    let Read { live, version, kept, previous, cited } = match read(&state, &cap, number).await {
        Ok(Some(read)) => read,
        Ok(None) => return not_found(),
        Err(error) => return failed(&error),
    };
    let back = can_back(&principal, live, &version);
    let admin = can_administer_bot(&principal).is_ok();
    let export = admin && content(&kept).is_some();
    let redact = admin && !version.redacted && !version.designated;
    with_nav(&state, &headers, &principal, "/bot", |tr, csrf_token, nav| {
        let names = cited.names(&tr);
        let base = format!("/bot?version={}", version.number);
        let listed = |before: Option<&Content>, after: &Content| {
            let mut found = changes(before.map(Content::shown), after.shown(), &names, &tr);
            show_drawn(&mut found, &base, before.map(|before| &before.graph), &after.graph);
            found
        };
        let shown = match (&kept, &previous) {
            (Kept::Redacted, _) => Shown::Redacted,
            (Kept::Unreadable, _) => Shown::Unreadable,
            (Kept::Content(after), None) => Shown::First(listed(None, after)),
            (Kept::Content(after), Some(before)) => {
                let before = content(before);
                Shown::Changes(listed(before, after), before.is_some())
            }
        };
        let drawn = content(&kept).is_some();
        render(&VersionPage { line: line(&tr, version), shown, drawn, back, export, redact, tr, nav, csrf_token })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::origin;

    #[test]
    fn ac_p5_t5_origin_of_each_version() {
        for code in ["first", "publish", "fix", "withdraw", "rollback"] {
            assert_eq!(origin(code), format!("bot-log-origin-{code}"));
        }
    }
}
