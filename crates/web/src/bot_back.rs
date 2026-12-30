//! Revenir à une version (P5-T6d, BOT §6.5 et §13). `GET /bot/history/{numéro}/back` montre ce que les visiteurs verraient de
//! différent, `POST /bot/rollback` remet ce contenu en ligne sous un nouveau numéro, signé par la clé d'accès d'une personne
//! qui peut mettre en ligne (D11). Toutes les règles sont dans `store::bot_rollback`, qui les revérifie ; ici, seulement ce
//! qui s'affiche. Le geste par défaut est de laisser la version en ligne.

use std::collections::BTreeSet;

use askama::Template;
use axum::Json;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{CanFollowBot, Principal, can_follow_bot, can_publish_bot};
use domain::bot::Message;
use domain::{BotOpId, limits};
use serde::Deserialize;
use store::bot::BotStoreError;
use store::bot_approval::SecondPersonPolicy;
use store::bot_history::Kept;
use store::bot_key::BotKey;
use store::bot_proposal::Ready;
use store::bot_review::{ContentDigest, Rules};
use store::bot_rollback::{self, Proposal, Rollback};

use crate::admin_bot_rules::in_force;
use crate::bot_changes::{Change, changes};
use crate::bot_history::{cited, content, failed, not_found};
use crate::bot_names::{Cited, ReadError};
use crate::bot_publish::{Go, Second, answer, given, go, told};
use crate::bot_switch::{self, Switch};
use crate::help_history::parameter;
use crate::inbox::Nav;
use crate::login::refused;
use crate::reauth::token;
use crate::session::Signed;
use crate::{AppState, assets, i18n, render, with_nav};

#[derive(Template)]
#[template(path = "bot_back.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    s: Switch,
    number: u64,
    live: u64,
    /// Faux : la version en ligne ne se lit plus, tout le contenu est donné.
    compared: bool,
    changes: Vec<Change>,
    second: Option<Second>,
    go: Go,
    told: Option<&'static str>,
}

impl Page<'_> {
    fn here(&self) -> String {
        format!("/bot/history/{}/back", self.number)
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
    number: u64,
) -> Result<Option<Read>, ReadError> {
    let s = bot_switch::read(state, cap, principal).await?;
    let mut conn = state.pool.acquire().await?;
    let rules = Rules { allowed: &state.links(&mut conn).await?, second: state.bot_second };
    let found = bot_rollback::propose(&mut conn, cap, number, rules, state.clock.now()).await?;
    let Some(proposal) = found.filter(|p| p.after != Kept::Redacted) else { return Ok(None) };
    let cited = cited(&mut conn, [Some(&proposal.after), Some(&proposal.before)]).await?;
    Ok(Some(Read { s, proposal, policy: in_force(state).await?.second, cited }))
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    Path(number): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    let Ok(cap) = can_follow_bot(&principal) else { return not_found() };
    let Ok(number) = number.parse::<u64>() else { return not_found() };
    let Read { s, proposal: p, policy, cited } = match read(&state, &cap, &principal, number).await {
        Ok(Some(read)) => read,
        Ok(None) => return not_found(),
        Err(error) => return failed(&error),
    };
    let reader = can_publish_bot(&principal).ok().map(|cap| cap.agent());
    with_nav(&state, &headers, &principal, "/bot", |tr, csrf_token, nav| {
        let (before, after) = (content(&p.before), content(&p.after));
        let names = cited.names(&tr);
        let changes = after.map_or_else(Vec::new, |after| {
            changes(before.map(store::bot_history::Content::shown), after.shown(), &names, &tr)
        });
        let ready = match after {
            Some(after) => {
                Ready::Yes { digest: after.digest, second: Some(BTreeSet::new()), approvals: p.approvals.clone() }
            }
            None => Ready::Unreadable,
        };
        let same = before.is_some() && after.is_some() && changes.is_empty();
        let go = if after.is_none() {
            Go::Blocked("bot-log-unreadable")
        } else if p.link_refused {
            Go::Blocked("back-link")
        } else {
            go(&ready, (Some(p.live), same), reader, p.second)
        };
        let reason = if policy == SecondPersonPolicy::Always { "publish-second-always" } else { "back-older" };
        let asked = p.second && matches!(go, Go::ReadOnly | Go::Sign(_) | Go::Approve(_) | Go::Approved);
        let second = asked.then(|| Second { reasons: vec![reason], given: given(&ready, principal.agent()) });
        let purpose = if matches!(go, Go::Approve(_)) { "bot_approve" } else { "bot_rollback" };
        let compared = before.is_some();
        let told = parameter(query.as_deref(), "approved").and_then(|seen| told(&go, &seen));
        render(&Page { purpose, s, number, live: p.live, compared, changes, second, go, told, tr, nav, csrf_token })
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct BackRequest {
    op: String,
    target: String,
    /// La version en ligne montrée.
    live: String,
    /// Empreinte montrée.
    content: String,
    note: String,
}

impl BackRequest {
    /// `Err` : la note seule est à corriger ; `None` : la page n'est pas la nôtre.
    fn read(&self) -> Option<Result<Rollback, ()>> {
        let op = BotOpId::parse(&self.op).ok()?;
        let (target, live) = (self.target.parse().ok()?, self.live.parse().ok()?);
        let seen = ContentDigest::parse_hex(&self.content).ok()?;
        Some(Message::parse(&self.note).map(|note| Rollback { op, target, live, seen, note }).map_err(|_| ()))
    }
}

pub(crate) async fn rollback(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<BackRequest>,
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
        bot_rollback::rollback(&mut conn, reader.as_deref_mut(), &cap, key, ask, rules, state.clock.now()).await
    };
    match done.await {
        // Une ligne réécrite en base, que seul le journal d'audit trahit : la page n'a pas pu le voir.
        Err(BotStoreError::Corrupt) => {
            tracing::error!("retour du bot : version illisible ou réécrite");
            (StatusCode::CONFLICT, [("X-Waqf-Refused", "unreadable")]).into_response()
        }
        done => answer(&state, &headers, done.map(|_| ())),
    }
}
