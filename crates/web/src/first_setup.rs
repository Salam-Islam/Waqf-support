//! Page `/admin/start` (P2-T42a, SPEC F-ADMIN-6) : la première mise en route, pour un propriétaire. Cinq étapes ; chacune ouvre
//! sa page de réglage normale, se passe et se reprend. Tant que le guide n'est pas fermé, la navigation y ramène.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{Principal, can_change_sensitive_settings};
use domain::first_setup::{Progress, Standing, Step};
use domain::inbox::neutralize_bidi;
use store::first_setup::{Gesture, Stored, apply, is_ended, read};

use crate::admin_settings::{field, internal};
use crate::inbox::Nav;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};
use crate::{admin_mailboxes, admin_profiles};

pub(crate) const PATH: &str = "/admin/start";

fn progress(state: &AppState, stored: &Stored) -> Progress {
    let done = |step: &Step| match step {
        Step::Name => stored.named,
        Step::Profile => stored.profile,
        Step::Languages => stored.languages,
        Step::Mailbox => stored.received,
        Step::Form => state.desk().is_some(),
    };
    Progress { done: Step::ALL.into_iter().filter(done).collect(), passed: stored.passed.clone(), ended: stored.ended }
}

/// Étapes qui restent, pour la navigation ; `None` : guide fermé, pas pour cette personne, ou illisible (le guide ne doit pas
/// empêcher d'ouvrir une page).
pub(crate) async fn left(state: &AppState, principal: &Principal) -> Option<usize> {
    can_change_sensitive_settings(principal).ok()?;
    let read = async { if is_ended(&state.pool).await? { Ok(None) } else { read(&state.pool).await.map(Some) } };
    let stored = read.await.unwrap_or_else(|error: store::conversation::RepoError| {
        tracing::error!(%error, "mise en route illisible");
        None
    });
    progress(state, &stored?).left()
}

struct Line {
    name: &'static str,
    /// Clé du titre.
    title: &'static str,
    standing: Standing,
    current: bool,
    /// Ce qui est réglé aujourd'hui.
    now: String,
    /// Clé de l'aide.
    help: &'static str,
    /// La page de réglage, et la clé de son nom.
    page: (&'static str, &'static str),
}

#[derive(Template)]
#[template(path = "first_setup.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    lines: Vec<Line>,
    ended: bool,
    /// Plus rien ne reste.
    ready: bool,
    /// Un geste vient d'être fait : la lecture reprend à l'étape en cours.
    moved: bool,
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    if can_change_sensitive_settings(&principal).is_err() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let stored = match read(&state.pool).await {
        Ok(stored) => stored,
        Err(error) => return internal(&error),
    };
    let profile = match admin_profiles::current(&state).await {
        Ok(profile) => admin_profiles::name(profile),
        Err(error) => return internal(&error),
    };
    let progress = progress(&state, &stored);
    let form = if state.desk().is_some() { "hub-on" } else { "hub-off" };
    with_nav(&state, &headers, &principal, PATH, |tr, csrf_token, nav| {
        let line = |step: Step| {
            let (title, now, help, page) = match step {
                Step::Name => (
                    "tool-name",
                    neutralize_bidi(&tr.app_name()),
                    "start-name-help",
                    ("/admin/organisation#nom-outil", "tool-name"),
                ),
                Step::Profile => {
                    ("start-profile", tr.msg(profile), "start-profile-help", ("/admin/profiles", "profiles-title"))
                }
                Step::Languages => {
                    let names: Vec<_> = tr.languages().iter().map(|language| language.name).collect();
                    let page = ("/admin/organisation#langues", "org-languages");
                    ("org-languages", names.join(" · "), "start-languages-help", page)
                }
                Step::Mailbox => {
                    let help = match (&stored.mailbox, stored.received) {
                        (None, _) => "start-mailbox-missing",
                        (Some(_), false) => "start-mailbox-try",
                        (Some(_), true) => "start-mailbox-help",
                    };
                    let now = stored.mailbox.as_deref().map_or_else(|| tr.msg("start-no-mailbox"), neutralize_bidi);
                    let page = match &stored.mailbox {
                        None => (admin_mailboxes::PATH, "mailboxes-title"),
                        Some(_) => ("/admin/sending", "sending-title"),
                    };
                    ("start-mailbox", now, help, page)
                }
                Step::Form => ("hub-form", tr.msg(form), "start-form-help", ("/admin/public#formulaire", "hub-form")),
            };
            let (standing, current) = (progress.standing(step), progress.current() == Some(step));
            Line { name: step.as_str(), title, standing, current, now, help, page }
        };
        render(&Page {
            lines: Step::ALL.into_iter().map(line).collect(),
            ended: progress.ended,
            ready: progress.left() == Some(0),
            moved: query.as_deref() == Some("next"),
            tr,
            nav,
            csrf_token,
        })
    })
    .await
}

/// `POST /admin/start` : passer une étape, la reprendre, ou fermer le guide.
pub(crate) async fn save(State(state): State<AppState>, Signed { principal, .. }: Signed, form: Bytes) -> Response {
    let Ok(cap) = can_change_sensitive_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let step = Step::parse(&field(&form, "step"));
    let gesture = match (field(&form, "gesture").as_str(), step) {
        ("pass", Some(step)) => Gesture::Pass(step),
        ("resume", Some(step)) => Gesture::Resume(step),
        ("end", _) => Gesture::End,
        _ => return StatusCode::UNPROCESSABLE_ENTITY.into_response(),
    };
    if let Err(error) = apply(&state.pool, &cap, gesture).await {
        return internal(&error);
    }
    // Le compte de la navigation suit aussi : toute la page revient.
    let to = if gesture == Gesture::End { "/inbox".to_owned() } else { format!("{PATH}?next") };
    no_store([("HX-Redirect", to)].into_response())
}
