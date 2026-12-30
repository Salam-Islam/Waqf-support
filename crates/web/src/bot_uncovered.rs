//! Sujets que le bot ne couvre pas (P6-T8, F-AI-GAPS, BOT §11) : `GET /bot/uncovered?weeks=4|13`, pour qui suit le bot (`CanFollowBot`, D8).
//! Les demandes venues du bot, regroupées par l'endroit d'où le visiteur l'a quitté ; seules celles que le bot aurait pu régler
//! (`domain::bot::handoff`), chacune avec ses derniers messages et ce qu'on peut faire. Rien ne change tout seul. Lecture seule.

use std::cmp::Reverse;
use std::time::Duration;

use askama::Template;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{CanFollowBot, Principal, can_follow_bot};
use domain::bot::graph::walk::Origin;
use domain::bot::graph::{Graph, trail};
use domain::bot::handoff::Reason;
use domain::inbox::neutralize_bidi;
use domain::{ConversationNumber, ConversationPrefix, Timestamp, limits};
use store::bot_stats::{self, Handed, Request};

use crate::bot_canvas::{Names, Reader};
use crate::bot_editor::live;
use crate::bot_figures::asked_weeks;
use crate::bot_history::not_found;
use crate::bot_names::ReadError;
use crate::conversation_page::bot_way;
use crate::inbox::Nav;
use crate::reports::date;
use crate::session::Signed;
use crate::{AppState, assets, i18n, render, with_nav};

/// Une demande citée.
struct Quote {
    /// `WS-12`.
    number: String,
    day: String,
    said: String,
}

/// Un endroit où le bot n'a pas suffi.
struct Gap {
    flow: u32,
    block: u32,
    title: String,
    count: u64,
    /// Ce qui s'y passe, et ce qu'on peut faire.
    what: &'static str,
    advice: &'static str,
    /// Les boutons qui y mènent, au plus court : langue et texte. Vide : plus rien n'y mène.
    way: Vec<(String, String)>,
    quotes: Vec<Quote>,
    /// La réponse à compléter.
    answer: Option<String>,
}

/// `asked`, `reserved` : demandes qui ne sont pas des manques ; `gone` : parties d'un bloc que le bot n'a plus.
#[derive(Default)]
struct Found {
    gaps: Vec<Gap>,
    /// Endroits de plus que `BOT_GAPS_MAX`.
    more: usize,
    asked: u64,
    reserved: u64,
    gone: u64,
}

#[derive(Template)]
#[template(path = "bot_uncovered.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    weeks: u8,
    /// Premier jour et aujourd'hui.
    days: [String; 2],
    /// Pourquoi il n'y a rien à montrer.
    missing: Option<&'static str>,
    found: Found,
}

fn quote(tr: &i18n::Tr<'_>, prefix: &ConversationPrefix, request: Request) -> Option<Quote> {
    let number = ConversationNumber::new(u64::try_from(request.number).ok()?).ok()?.to_text(prefix);
    Some(Quote { number, day: tr.day(&request.day), said: neutralize_bidi(&request.said) })
}

/// Les demandes d'un même écran, pour une même raison.
struct Spot {
    origin: Origin,
    what: &'static str,
    advice: &'static str,
    count: u64,
    latest: Vec<Request>,
}

/// `handed` : l'endroit qui a le plus de demandes d'abord. Un écran où l'on arrive de plusieurs façons ne compte qu'une fois.
fn sorted(tr: &i18n::Tr<'_>, graph: &Graph, names: &Names, prefix: &ConversationPrefix, handed: Vec<Handed>) -> Found {
    let mut found = Found::default();
    let mut spots: Vec<Spot> = Vec::new();
    for Handed { origin, filed, count, latest } in handed {
        let at = origin.at();
        let reader = Reader::new(graph, at.flow, names, tr);
        let block = reader.as_ref().and_then(|reader| reader.flow.blocks.iter().find(|block| block.id == at.block));
        let Some(block) = block else {
            found.gone = found.gone.saturating_add(count);
            continue;
        };
        // Une étiquette archivée ne se pose plus : le chemin dit encore que l'équipe attend ce sujet.
        let filed = filed || trail::tagged(graph, origin);
        let (what, advice) = match (Reason::of(origin, &block.kind, filed), origin) {
            (Reason::Asked, _) => {
                found.asked = found.asked.saturating_add(count);
                continue;
            }
            (Reason::Reserved, _) => {
                found.reserved = found.reserved.saturating_add(count);
                continue;
            }
            (Reason::NotHelpful, _) => ("uncovered-answer", "uncovered-answer-do"),
            (Reason::Other, Origin::DontKnow(_)) => ("uncovered-unknown", "uncovered-unknown-do"),
            (Reason::Other, _) => ("uncovered-team", "uncovered-team-do"),
        };
        let same = |spot: &&mut Spot| {
            let other = spot.origin.at();
            (other.flow, other.block, spot.what) == (at.flow, at.block, what)
        };
        match spots.iter_mut().find(same) {
            Some(spot) => {
                spot.count = spot.count.saturating_add(count);
                spot.latest.extend(latest);
            }
            None => spots.push(Spot { origin, what, advice, count, latest }),
        }
    }
    spots.sort_by_key(|spot| Reverse(spot.count));
    found.more = spots.len().saturating_sub(limits::BOT_GAPS_MAX);
    for Spot { origin, what, advice, count, mut latest } in spots.into_iter().take(limits::BOT_GAPS_MAX) {
        let at = origin.at();
        let Some(reader) = Reader::new(graph, at.flow, names, tr) else { continue };
        let Some(block) = reader.flow.blocks.iter().find(|block| block.id == at.block) else { continue };
        latest.sort_by(|a, b| (a.said.is_empty(), &b.day, b.number).cmp(&(b.said.is_empty(), &a.day, a.number)));
        latest.truncate(usize::from(limits::BOT_GAP_REQUESTS_MAX));
        // Sans chemin : plus rien n'y mène dans la version en ligne.
        let labels = trail::way(graph, origin).map(|labels| labels.into_iter().cloned().collect::<Vec<_>>());
        found.gaps.push(Gap {
            flow: at.flow.get(),
            block: at.block.get(),
            title: reader.title(block),
            count,
            what,
            advice,
            way: labels.map(|labels| bot_way(tr, &labels, origin)).unwrap_or_default(),
            quotes: latest.into_iter().filter_map(|request| quote(tr, prefix, request)).collect(),
            answer: block.kind.response().map(|id| id.as_uuid().to_string()),
        });
    }
    found
}

/// `None` : pas d'accès au journal des imports.
async fn handed(
    state: &AppState,
    follows: &CanFollowBot,
    between: (Timestamp, Timestamp),
) -> Result<Option<Vec<Handed>>, ReadError> {
    let Some(reports) = &state.reports else { return Ok(None) };
    let (mut journal, mut conn) = (reports.acquire().await?, state.pool.acquire().await?);
    Ok(Some(bot_stats::handed(&mut conn, &mut journal, follows, between).await?))
}

async fn read(
    state: &AppState,
    principal: &Principal,
    follows: &CanFollowBot,
    between: (Timestamp, Timestamp),
) -> Result<((&'static str, Option<(Graph, crate::bot_names::Cited)>), Option<Vec<Handed>>), ReadError> {
    Ok((live(state, principal).await?, handed(state, follows, between).await?))
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let Ok(follows) = can_follow_bot(&principal) else { return not_found() };
    let [first, _] = limits::REPORT_PERIODS;
    let weeks = asked_weeks(query.as_deref()).unwrap_or(first);
    // Jusqu'à maintenant : une demande de ce matin compte déjà.
    let now = state.clock.now();
    let read = async {
        let since = now.checked_sub(Duration::from_secs(u64::from(weeks) * 7 * 86_400))?;
        Ok::<_, ReadError>((since, read(&state, &principal, &follows, (since, now)).await?))
    };
    let (since, ((says, version), handed)) = match read.await {
        Ok(read) => read,
        Err(error) => {
            tracing::error!(%error, "sujets non couverts du bot : erreur");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let prefix = &state.settings.conversation_prefix;
    with_nav(&state, &headers, &principal, "/bot", |tr, csrf_token, nav| {
        let days = [since, now].map(|at| tr.day(&date(at.as_unix_micros())));
        let missing = match (&handed, &version) {
            (None, _) => Some("reports-unavailable"),
            (_, None) => Some(says),
            _ => None,
        };
        let found = version.zip(handed).map(|((graph, cited), handed)| {
            let names = cited.names(&tr);
            sorted(&tr, &graph, &names, prefix, handed)
        });
        render(&Page { tr, nav, csrf_token, weeks, days, missing, found: found.unwrap_or_default() })
    })
    .await
}
