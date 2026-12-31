//! Arrêter et relancer le bot (P5-T5c2, BOT §6.6 et §7). `/bot/history` montre l'état et le geste ; `GET /bot/resume` montre ce
//! qui a changé depuis la dernière version vue du public, puis la relance se signe avec la clé d'accès, pour l'empreinte
//! montrée. Toutes les règles sont dans `store::bot_live`, qui les revérifie ; ici, seulement ce qui s'affiche.

use askama::Template;
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use domain::AgentId;
use domain::authz::{CanFollowBot, Principal, can_change_settings, can_follow_bot, can_resume_bot, can_stop_bot};
use domain::bot::StopReason;
use serde::Deserialize;
use store::bot::{BotStoreError, Live};
use store::bot_history::{self, Kept};
use store::bot_key::{self, BotKey};
use store::bot_live::{self, Status};
use store::bot_review::{ContentDigest, Rules};

use crate::bot_changes::{Change, changes};
use crate::bot_history::{cited, content, failed, not_found};
use crate::bot_names::{Cited, ReadError};
use crate::inbox::{Nav, iso_minute};
use crate::login::refused;
use crate::reauth::token;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

/// Fin du blocage du compte (G6), dite avant de demander la clé d'accès : tout geste signé serait refusé.
pub(crate) struct Lock {
    /// Heure pour `datetime`, puis telle qu'écrite (UTC).
    pub(crate) iso: Option<String>,
    pub(crate) at: String,
}

pub(crate) async fn lock(state: &AppState, agent: AgentId) -> Result<Option<Lock>, BotStoreError> {
    let mut conn = state.pool.acquire().await?;
    let until = bot_key::locked_until(&mut conn, agent, state.clock.now()).await?;
    Ok(until.map(|at| Lock { iso: iso_minute(&at), at }))
}

/// L'état du bot et ce que la personne peut y faire.
pub(crate) struct Switch {
    /// Version désignée.
    pub(crate) version: Option<u64>,
    pub(crate) running: bool,
    /// Clé du motif de l'arrêt.
    pub(crate) reason: Option<&'static str>,
    /// Compte peut-être volé : la personne nommée l'a signalé, le bot était peut-être déjà arrêté par une autre.
    pub(crate) risky: bool,
    pub(crate) by: Option<String>,
    /// Heure pour `datetime`, puis telle qu'écrite (UTC).
    pub(crate) at: Option<(Option<String>, String)>,
    /// Faux : ce serveur ne montre pas la version en ligne au public, quel que soit l'état.
    pub(crate) public: bool,
    pub(crate) stop: Stop,
    pub(crate) resume: Resume,
    pub(crate) last_served: Option<u64>,
    /// Arrêt montré : la relance ne vaut que pour lui.
    pub(crate) changed: i64,
    /// Ce compte est bloqué : la page le dit à la place de la clé d'accès.
    pub(crate) lock: Option<Lock>,
    /// Un assouplissement des protections attend, et cette personne peut l'annuler.
    pub(crate) loosening: bool,
}

/// Le geste d'arrêt offert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stop {
    No,
    /// Sans clé. Sur un bot déjà arrêté pour un autre motif : dire que le compte est peut-être volé.
    Plain,
    /// Deuxième arrêt en 24 heures : la clé d'accès signe pour cette empreinte.
    WithKey(ContentDigest),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Resume {
    No,
    Yes,
    /// Après un arrêt « compte à risque », seulement un administrateur (G11).
    AdminOnly,
    /// Il faut deux administrateurs actifs : dit ici, avant la page et la clé d'accès (P1-T22r).
    TooFewAdmins,
}

pub(crate) fn reason_key(reason: StopReason) -> &'static str {
    match reason {
        StopReason::AccountAtRisk => "bot-stop-account",
        StopReason::WrongAnswer => "bot-stop-answer",
        StopReason::Broken => "bot-stop-broken",
        StopReason::Other => "bot-stop-other",
    }
}

/// `needs_key` : ce compte a déjà arrêté le bot il y a moins de 24 heures.
fn switch(status: Status, principal: &Principal, (needs_key, lock): (bool, Option<Lock>), public: bool) -> Switch {
    let (version, running) = match status.live {
        Live::Running { version } => (Some(version), true),
        Live::Stopped { version } => (version, false),
    };
    let risky = status.reason == Some(StopReason::AccountAtRisk);
    let stop = match status.content {
        Some(content) if running && needs_key => Stop::WithKey(content),
        // En marche, il n'y a pas de motif.
        Some(_) if !risky => Stop::Plain,
        _ => Stop::No,
    };
    let resume = match can_resume_bot(principal) {
        Ok(_) if running || version.is_none() => Resume::No,
        Ok(cap) if risky && !cap.administers() => Resume::AdminOnly,
        Ok(_) => Resume::Yes,
        Err(_) => Resume::No,
    };
    Switch {
        version,
        running,
        reason: status.reason.map(reason_key),
        risky,
        by: status.stopped_by,
        at: status.stopped_at.map(|at| (iso_minute(&at), at)),
        public,
        stop: if can_stop_bot(principal).is_ok() { stop } else { Stop::No },
        resume,
        last_served: status.last_served,
        changed: status.changed,
        lock,
        loosening: false,
    }
}

/// L'état, lu pour cette personne.
pub(crate) async fn read(state: &AppState, cap: &CanFollowBot, principal: &Principal) -> Result<Switch, ReadError> {
    let lock = lock(state, principal.agent()).await?;
    let mut conn = state.pool.acquire().await?;
    let status = bot_live::status(&mut conn, cap).await?;
    let needs_key = match can_stop_bot(principal) {
        Ok(cap) => bot_live::stop_needs_key(&mut conn, &cap, state.clock.now()).await?,
        Err(_) => false,
    };
    // Sans formulaire de contact, la page publique du bot n'existe pas non plus.
    let public = state.desk().is_some() && state.bot().is_some_and(crate::bot_page::Source::is_live);
    let loosening = can_change_settings(principal).is_ok() && crate::admin_bot_rules::waits(state).await?;
    let mut switch = switch(status, principal, (needs_key, lock), public);
    if let (Resume::Yes, Ok(resumer)) = (switch.resume, can_resume_bot(principal))
        && bot_live::resume_lacks_admins(&mut conn, &resumer, state.bot_second, state.clock.now()).await?
    {
        switch.resume = Resume::TooFewAdmins;
    }
    Ok(Switch { loosening, ..switch })
}

/// Ce que la relance remettrait en ligne.
enum Shown {
    /// Rien n'a bougé depuis l'arrêt.
    Same,
    /// Depuis la version en marche au moment de l'arrêt.
    Since(u64, Vec<Change>),
    /// Rien n'était en marche, ou l'ancienne version ne se lit plus : tout le contenu.
    Whole(Vec<Change>),
}

#[derive(Template)]
#[template(path = "bot_resume.html")]
struct ResumePage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    s: Switch,
    /// Ce que la clé signe et ce qui change ; `None` : la version désignée ne se lit pas, elle ne se relance pas.
    ready: Option<(ContentDigest, Shown)>,
}

struct Read {
    s: Switch,
    after: Option<Kept>,
    before: Option<Kept>,
    cited: Cited,
}

async fn read_resume(state: &AppState, cap: &CanFollowBot, principal: &Principal) -> Result<Read, ReadError> {
    let s = read(state, cap, principal).await?;
    let mut conn = state.pool.acquire().await?;
    let mut kept = [None, None];
    for (kept, number) in kept.iter_mut().zip([s.version, s.last_served]) {
        if let Some(number) = number {
            *kept = bot_history::content(&mut conn, cap, number).await?;
        }
    }
    let [after, before] = kept;
    let cited = cited(&mut conn, [after.as_ref(), before.as_ref()]).await?;
    Ok(Read { s, after, before, cited })
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
) -> Response {
    let (Ok(cap), Ok(_)) = (can_follow_bot(&principal), can_resume_bot(&principal)) else { return not_found() };
    let Read { s, after, before, cited } = match read_resume(&state, &cap, &principal).await {
        Ok(read) => read,
        Err(error) => return failed(&error),
    };
    if s.resume != Resume::Yes {
        return no_store(Redirect::to("/bot/history").into_response());
    }
    with_nav(&state, &headers, &principal, "/bot", |tr, csrf_token, nav| {
        let names = cited.names(&tr);
        let ready = after.as_ref().and_then(content).map(|after| {
            let shown = match (s.last_served, before.as_ref().and_then(content)) {
                (last, _) if last == s.version => Shown::Same,
                (Some(last), Some(before)) => {
                    Shown::Since(last, changes(Some(before.shown()), after.shown(), &names, &tr))
                }
                _ => Shown::Whole(changes(None, after.shown(), &names, &tr)),
            };
            (after.digest, shown)
        });
        render(&ResumePage { purpose: "bot_resume", s, ready, tr, nav, csrf_token })
    })
    .await
}

/// Le code d'un échec et, pour un refus que la page explique, le nom de son message. Sans nom, un 409 veut dire que la page
/// n'est plus à jour. Ce qui n'est pas la faute de la personne est journalisé.
fn failure(error: &BotStoreError) -> (StatusCode, Option<&'static str>) {
    let why = match error {
        BotStoreError::KeyRequired | BotStoreError::NoVersion | BotStoreError::Conflict => {
            return (StatusCode::CONFLICT, None);
        }
        BotStoreError::Denied => return (StatusCode::FORBIDDEN, None),
        BotStoreError::KeyLocked => "locked",
        BotStoreError::AdminOnly => "admin",
        BotStoreError::TooFewAdmins => "admins",
        BotStoreError::LinkRefused => "link",
        BotStoreError::Corrupt => {
            tracing::error!(%error, "arrêt ou relance du bot : version illisible");
            "unreadable"
        }
        _ => {
            tracing::error!(%error, "arrêt ou relance du bot : erreur");
            return (StatusCode::INTERNAL_SERVER_ERROR, None);
        }
    };
    (StatusCode::CONFLICT, Some(why))
}

/// `signed` : la requête portait une signature.
fn answer(state: &AppState, headers: &HeaderMap, signed: bool, done: Result<Live, BotStoreError>) -> Response {
    let error = match done {
        Ok(_) => return no_store(StatusCode::NO_CONTENT.into_response()),
        Err(BotStoreError::KeyRequired) if signed => return refused(state, headers),
        Err(error) => error,
    };
    match failure(&error) {
        (status, Some(why)) => (status, [("X-Waqf-Refused", why)]).into_response(),
        (status, None) => status.into_response(),
    }
}

/// La version désignée est-elle encore celle que la page montrait ?
async fn unchanged(state: &AppState, cap: &CanFollowBot, content: Option<&str>) -> Result<bool, BotStoreError> {
    let status = bot_live::status(&mut *state.pool.acquire().await?, cap).await?;
    Ok(status.content.map(|digest| digest.to_hex()).as_deref() == content)
}

#[derive(Deserialize)]
pub(crate) struct StopRequest {
    reason: String,
    /// Empreinte montrée, seulement avec une signature.
    content: Option<String>,
}

pub(crate) async fn stop(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<StopRequest>,
) -> Response {
    let (Ok(follow), Ok(cap)) = (can_follow_bot(&principal), can_stop_bot(&principal)) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let Some(reason) = StopReason::parse(&req.reason) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let token = token(&headers);
    let done = async {
        if token.is_some() && !unchanged(&state, &follow, req.content.as_deref()).await? {
            return Err(BotStoreError::NoVersion);
        }
        let key = token.as_ref().map(|token| BotKey { session: &session, token });
        bot_live::stop(&mut *state.pool.acquire().await?, &cap, key, reason, state.clock.now()).await
    };
    let done = done.await;
    answer(&state, &headers, token.is_some(), done)
}

#[derive(Deserialize)]
pub(crate) struct ResumeRequest {
    content: String,
    /// L'arrêt montré (`Status::changed`).
    changed: String,
}

pub(crate) async fn resume(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<ResumeRequest>,
) -> Response {
    let (Ok(follow), Ok(cap)) = (can_follow_bot(&principal), can_resume_bot(&principal)) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let Ok(seen) = req.changed.parse::<i64>() else { return StatusCode::UNPROCESSABLE_ENTITY.into_response() };
    let Some(token) = token(&headers) else { return refused(&state, &headers) };
    let done = async {
        if !unchanged(&state, &follow, Some(&req.content)).await? {
            return Err(BotStoreError::NoVersion);
        }
        let mut reader = match &state.reports {
            Some(pool) => Some(pool.acquire().await?),
            None => None,
        };
        let key = BotKey { session: &session, token: &token };
        let mut conn = state.pool.acquire().await?;
        let rules = Rules { allowed: &state.links(&mut conn).await?, second: state.bot_second };
        bot_live::resume(&mut conn, reader.as_deref_mut(), &cap, (key, seen), rules, state.clock.now()).await
    };
    let done = done.await;
    answer(&state, &headers, true, done)
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use store::bot::BotStoreError;

    use super::failure;

    #[test]
    fn ac_p5_t5_each_failure_has_its_answer() {
        let (stale, refused) = (StatusCode::CONFLICT, StatusCode::CONFLICT);
        for (error, said) in [
            (BotStoreError::KeyRequired, (stale, None)),
            (BotStoreError::NoVersion, (stale, None)),
            (BotStoreError::Conflict, (stale, None)),
            (BotStoreError::Denied, (StatusCode::FORBIDDEN, None)),
            (BotStoreError::KeyLocked, (refused, Some("locked"))),
            (BotStoreError::AdminOnly, (refused, Some("admin"))),
            (BotStoreError::TooFewAdmins, (refused, Some("admins"))),
            (BotStoreError::LinkRefused, (refused, Some("link"))),
            (BotStoreError::Corrupt, (refused, Some("unreadable"))),
            (BotStoreError::TooLarge, (StatusCode::INTERNAL_SERVER_ERROR, None)),
        ] {
            assert_eq!(failure(&error), said, "{error}");
        }
    }
}
