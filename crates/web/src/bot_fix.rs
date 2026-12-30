//! Mettre en ligne une seule correction, ou retirer un sujet (P5-T6, BOT §6.2, §6.3 et §13). `GET /bot/fix/{élément}` montre ce que
//! les visiteurs verraient de différent, `POST /bot/fix` le met en ligne, signé par la clé d'accès d'une personne qui en a le
//! droit (D11). Toutes les règles sont dans `store::bot_fix`, qui les revérifie ; ici, seulement ce qui s'affiche.

use askama::Template;
use axum::Json;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{CanFollowBot, Principal, can_follow_bot, can_publish_bot};
use domain::bot::Message;
use domain::bot::graph::{BlockId, Graph, compare, correct};
use domain::{BotOpId, ResponseId, limits};
use serde::Deserialize;
use store::bot::BotStoreError;
use store::bot_approval::SecondPersonPolicy;
use store::bot_fix::{self, Fix, Proposal, What};
use store::bot_history::{Content, Kept};
use store::bot_key::BotKey;
use store::bot_review::{ContentDigest, Rules};

use crate::admin_bot_rules::in_force;
use crate::bot_canvas::{Names, Reader};
use crate::bot_changes::{Change, Target, changes};
use crate::bot_history::{cited, failed, not_found};
use crate::bot_names::{Cited, ReadError};
use crate::bot_publish::{Go, Second, answer, given, go, mark_unserved, note, second, told};
use crate::bot_switch::{self, Switch};
use crate::help_history::parameter;
use crate::i18n::Tr;
use crate::inbox::Nav;
use crate::login::refused;
use crate::reauth::token;
use crate::session::Signed;
use crate::{AppState, assets, i18n, render, with_nav};

/// `response-{identifiant}`, `block-12` ou `withdraw-12`.
fn what(code: &str) -> Option<What> {
    let (kind, id) = code.split_once('-')?;
    let block = || BlockId::new(id.parse().ok()?).ok();
    match kind {
        "response" => ResponseId::parse(id).ok().map(What::Response),
        "block" => block().map(What::Block),
        "withdraw" => block().map(What::Withdraw),
        _ => None,
    }
}

/// Ce que la page de relecture offre de mettre en ligne seul, de `live` à `draft` : le texte d'une réponse déjà citée en ligne,
/// ou les seuls textes d'un bloc.
pub(crate) fn offer(changes: &mut [Change], live: &Content, draft: &Graph) {
    let all = compare(&live.graph, draft);
    for change in changes {
        change.alone = match change.of {
            Target::Block(id) => correct(&live.graph, draft, &all, id).map(|_| format!("block-{}", id.get())),
            Target::Response(id) => live
                .responses
                .iter()
                .any(|(cited, _)| *cited == id && change.state == "bot-log-changed")
                .then(|| format!("response-{}", id.as_uuid())),
            Target::Flow(_) | Target::Languages => None,
        };
    }
}

#[derive(Template)]
#[template(path = "bot_fix.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    s: Switch,
    code: String,
    /// Un sujet retiré, plutôt qu'une correction.
    withdraws: bool,
    live: u64,
    changes: Vec<Change>,
    second: Option<Second>,
    go: Go,
    note: String,
    told: Option<&'static str>,
}

impl Page<'_> {
    fn title(&self) -> &'static str {
        if self.withdraws { "withdraw-title" } else { "fix-title" }
    }
}

struct Read {
    s: Switch,
    proposal: Proposal,
    policy: SecondPersonPolicy,
    cited: Cited,
}

async fn read(
    state: &AppState,
    cap: &CanFollowBot,
    principal: &Principal,
    what: What,
) -> Result<Option<Read>, ReadError> {
    let s = bot_switch::read(state, cap, principal).await?;
    let mut conn = state.pool.acquire().await?;
    let (links, now) = (state.links(&mut conn).await?, state.clock.now());
    let Some(proposal) = bot_fix::propose(&mut conn, cap, what, &links, now).await? else { return Ok(None) };
    let (before, after) = (Kept::Content(proposal.before.clone()), proposal.after.clone().map(Kept::Content));
    let cited = cited(&mut conn, [Some(&before), after.as_ref()]).await?;
    Ok(Some(Read { s, proposal, policy: in_force(state).await?.second, cited }))
}

/// La note proposée pour un retrait : le nom du sujet, s'il suit les règles d'une note.
fn withdrawn(graph: &Graph, id: BlockId, names: &Names, tr: &Tr<'_>) -> Option<String> {
    let (flow, block) = graph.flows().iter().find_map(|f| Some((f, f.blocks.iter().find(|b| b.id == id)?)))?;
    let said = tr.with("withdraw-note", Reader::new(graph, flow.id, names, tr)?.title(block));
    Message::parse(&said).ok().map(|note| note.as_str().to_owned())
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    Path(code): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    let Ok(cap) = can_follow_bot(&principal) else { return not_found() };
    let Some(what) = what(&code) else { return not_found() };
    let Read { s, proposal: p, policy, cited } = match read(&state, &cap, &principal, what).await {
        Ok(Some(read)) => read,
        Ok(None) => return not_found(),
        Err(error) => return failed(&error),
    };
    let reader = can_publish_bot(&principal).ok().map(|cap| cap.agent());
    let withdraws = matches!(what, What::Withdraw(_));
    with_nav(&state, &headers, &principal, "/bot", |tr, csrf_token, nav| {
        let names = cited.names(&tr);
        let mut changes = p
            .after
            .as_ref()
            .map(|after| changes(Some(p.before.shown()), after.shown(), &names, &tr))
            .unwrap_or_default();
        if let Some(after) = &p.after {
            mark_unserved(&mut changes, &after.languages, &tr);
        }
        let reasons = second(&p.ready, (policy, principal.role()));
        let go = match go(&p.ready, (Some(p.live), false), reader, reasons.is_some()) {
            Go::Blocked(_) if p.link_refused => Go::Blocked("fix-link"),
            Go::Blocked("publish-blocked-fix") if withdraws => Go::Blocked("withdraw-blocked"),
            Go::Blocked("publish-blocked-fix") => Go::Blocked("fix-blocked"),
            Go::Sign(_) | Go::Approve(_) if p.discarded => Go::Blocked("fix-discarded"),
            go => go,
        };
        let purpose = match go {
            Go::Approve(_) => "bot_approve",
            _ if withdraws => "bot_withdraw",
            _ => "bot_fix",
        };
        let note = match what {
            What::Withdraw(id) => withdrawn(&p.before.graph, id, &names, &tr).unwrap_or_default(),
            What::Response(_) | What::Block(_) => note(&changes, &tr),
        };
        let second = reasons.map(|reasons| Second { reasons, given: given(&p.ready, principal.agent()) });
        let told = parameter(query.as_deref(), "approved").and_then(|seen| told(&go, &seen));
        render(&Page {
            purpose,
            s,
            code,
            withdraws,
            live: p.live,
            changes,
            second,
            go,
            note,
            told,
            tr,
            nav,
            csrf_token,
        })
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct FixRequest {
    op: String,
    what: String,
    /// La version en ligne montrée.
    live: String,
    /// Empreinte montrée.
    content: String,
    note: String,
}

impl FixRequest {
    /// `Err` : la note seule est à corriger ; `None` : la page n'est pas la nôtre.
    fn read(&self) -> Option<Result<Fix, ()>> {
        let (op, what) = (BotOpId::parse(&self.op).ok()?, what(&self.what)?);
        let (live, seen) = (self.live.parse().ok()?, ContentDigest::parse_hex(&self.content).ok()?);
        Some(Message::parse(&self.note).map(|note| Fix { op, what, live, seen, note }).map_err(|_| ()))
    }
}

pub(crate) async fn put(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<FixRequest>,
) -> Response {
    let Ok(cap) = can_publish_bot(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let ask = match req.read() {
        Some(Ok(ask)) => ask,
        // Avant la clé : sa signature reste utilisable avec une note corrigée.
        Some(Err(())) => return (StatusCode::UNPROCESSABLE_ENTITY, [("X-Waqf-Refused", "note")]).into_response(),
        None => return StatusCode::UNPROCESSABLE_ENTITY.into_response(),
    };
    let Some(token) = token(&headers) else { return refused(&state, &headers) };
    let done = async {
        let mut reader = match &state.reports {
            Some(pool) => Some(pool.acquire().await?),
            None => None,
        };
        let key = BotKey { session: &session, token: &token };
        let mut conn = state.pool.acquire().await?;
        let rules = Rules { allowed: &state.links(&mut conn).await?, second: state.bot_second };
        bot_fix::put(&mut conn, reader.as_deref_mut(), &cap, key, ask, rules, state.clock.now()).await
    };
    match done.await {
        // Une ligne réécrite en base, que seul le journal d'audit trahit : la page n'a pas pu le voir.
        Err(BotStoreError::Corrupt) => {
            tracing::error!("correction du bot : version en ligne illisible ou réécrite");
            (StatusCode::CONFLICT, [("X-Waqf-Refused", "unreadable")]).into_response()
        }
        done => answer(&state, &headers, done.map(|_| ())),
    }
}

#[cfg(test)]
mod tests {
    use domain::ResponseId;
    use domain::bot::graph::BlockId;

    use super::{What, what};

    #[test]
    fn ac_p5_t6_lone_change_is_read_from_the_address() -> Result<(), Box<dyn std::error::Error>> {
        let id = "0193b5f0-0000-7000-8000-0000000000a1";
        assert_eq!(what("block-12"), Some(What::Block(BlockId::new(12)?)));
        assert_eq!(what("withdraw-12"), Some(What::Withdraw(BlockId::new(12)?)));
        assert_eq!(what(&format!("response-{id}")), Some(What::Response(ResponseId::parse(id)?)));
        for bad in ["block-0", "withdraw-x", "response-12", "flow-1", "block", ""] {
            assert_eq!(what(bad), None, "{bad}");
        }
        Ok(())
    }
}
