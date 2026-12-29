//! Choix de la langue de l'interface par l'agent (P1-T20d) : `POST /preferences/language`, valeur : une langue proposée par
//! l'organisation (P2-T41).
//! Le choix vit dans un cookie du navigateur (`__Host-waqf-lang`, un an), lu avant `Accept-Language` ; aucune donnée
//! personnelle, rien en base. Le retour se fait sur la page de l'application d'où vient la demande.
//!
//! Emails d'avis (P2-T12f1, F-NOTIF-2) : `POST /preferences/notices`, un champ `notice` par case cochée. Gardé en base,
//! pour le seul compte de la session.
//!
//! Quand les recevoir (F-NOTIF-2) : `POST /preferences/schedule`, `quiet=on` avec `from` et `until` (heures calmes, P2-T12f2),
//! `digest=on` avec `digest_at` (résumé quotidien, P2-T12d), et `zone` pour les deux.
//!
//! Présence (P1-T13a, F-COLLAB-6) : `POST /preferences/availability`, valeur `here` ou `away`.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::header::SET_COOKIE;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::Role;
use domain::authz::can_assign;
use domain::notice::{MutedNotices, Notice};
use domain::quiet_hours::{DailyDigest, QuietHours, QuietHoursError, Schedule};
use domain::routing::Availability;

use crate::AppState;
use crate::i18n::LANGUAGE_COOKIE;
use crate::session::Signed;

/// Un an, en secondes.
const LANGUAGE_COOKIE_MAX_AGE: u32 = 31_536_000;

/// Page de l'application à recharger : chemin et requête de `HX-Current-URL` si c'est une page qui porte la navigation,
/// sinon la boîte de réception. Jamais une autre origine ni une adresse sans schéma (`//…`).
fn back(headers: &HeaderMap) -> String {
    let current = headers.get("HX-Current-URL").and_then(|v| v.to_str().ok()).and_then(|t| url::Url::parse(t).ok());
    let path = current.as_ref().map(url::Url::path).unwrap_or_default();
    let inside = ["/c/", "/admin/", "/kb/", "/responses/", "/passkeys/"].iter().any(|start| path.starts_with(start))
        || ["/inbox", "/search", "/reports", "/responses", "/kb", "/passkeys", "/recovery-codes"].contains(&path);
    match (inside, current.as_ref().and_then(url::Url::query)) {
        (false, _) => "/inbox".to_owned(),
        (true, Some(query)) => format!("{path}?{query}"),
        (true, None) => path.to_owned(),
    }
}

/// Le seul champ `value` d'un formulaire à un choix ; `None` s'il en manque ou s'il y en a d'autres.
fn only_value(form: &[u8]) -> Option<String> {
    // Deux champs suffisent pour refuser un formulaire qui en a trop.
    let pairs: Vec<_> = url::form_urlencoded::parse(form).take(2).collect();
    match pairs.as_slice() {
        [(key, value)] if key == "value" => Some(value.to_string()),
        _ => None,
    }
}

/// Présent ou en absence (P1-T13a, F-COLLAB-6) : l'agent ne change que sa propre présence, puis la page se recharge.
pub(crate) async fn availability(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_assign(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let Some(to) = only_value(&form).as_deref().and_then(Availability::parse) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let saved = async { store::agents::set_availability(&mut *state.pool.acquire().await?, &cap, to).await };
    match saved.await {
        Ok(()) => (StatusCode::OK, [("hx-redirect", back(&headers))]).into_response(),
        Err(error) => {
            tracing::error!(%error, "présence : erreur interne");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

pub(crate) async fn language(State(state): State<AppState>, headers: HeaderMap, form: Bytes) -> Response {
    let Some(code) = only_value(&form).as_deref().and_then(|code| state.service.languages().find(code)) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let cookie =
        format!("{LANGUAGE_COOKIE}={code}; Path=/; Max-Age={LANGUAGE_COOKIE_MAX_AGE}; Secure; HttpOnly; SameSite=Lax");
    let Ok(to) = axum::http::HeaderValue::from_str(&back(&headers)) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Ok(cookie) = axum::http::HeaderValue::from_str(&cookie) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    (StatusCode::OK, [(axum::http::HeaderName::from_static("hx-redirect"), to), (SET_COOKIE, cookie)]).into_response()
}

/// Une case de la section « Emails d'avis » de « Mon compte et sécurité ».
pub(crate) struct NoticeChoice {
    pub(crate) value: &'static str,
    pub(crate) key: &'static str,
    pub(crate) on: bool,
}

/// Les cases, dans l'ordre de `Notice::ABOUT_CONVERSATION`.
pub(crate) fn notice_choices(muted: &MutedNotices) -> Vec<NoticeChoice> {
    Notice::ABOUT_CONVERSATION
        .into_iter()
        .filter_map(|notice| {
            let key = match notice {
                Notice::Mentioned => "notices-mentioned",
                Notice::Assigned => "notices-assigned",
                Notice::ReplyFailed => "notices-reply-failed",
                Notice::SlaWarning => "notices-sla-warning",
                _ => return None,
            };
            Some(NoticeChoice { value: notice.as_str(), key, on: !muted.contains(notice) })
        })
        .collect()
}

pub(crate) async fn notices(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    // Un lecteur ne reçoit aucun de ces avis : la page ne lui propose rien.
    if principal.role() == Role::Viewer {
        return StatusCode::FORBIDDEN.into_response();
    }
    // Une case de plus que la liste suffit pour refuser un formulaire trop long.
    let pairs: Vec<_> = url::form_urlencoded::parse(&form).take(Notice::ABOUT_CONVERSATION.len() + 1).collect();
    let fits = pairs.len() <= Notice::ABOUT_CONVERSATION.len() && pairs.iter().all(|(key, _)| key == "notice");
    let Some(muted) = fits.then(|| MutedNotices::all_but(pairs.iter().map(|(_, value)| value.as_ref()))).flatten()
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    match store::notices::set_muted(&state.pool, principal.agent(), &muted).await {
        Ok(()) => (StatusCode::OK, state.i18n.negotiate(&headers).msg("notices-saved")).into_response(),
        Err(error) => {
            tracing::error!(%error, "emails d'avis : erreur interne");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// La section « Quand recevoir ces avis » de « Mon compte et sécurité » : heures calmes et résumé quotidien. Sans choix,
/// les heures proposées : la nuit, et huit heures.
pub(crate) struct ScheduleForm {
    pub(crate) quiet: bool,
    pub(crate) from: String,
    pub(crate) until: String,
    pub(crate) digest: bool,
    pub(crate) digest_at: String,
    /// Un seul fuseau à l'écran, pour les deux. Vide : la page propose celui du navigateur (`waqf-time.js`).
    pub(crate) zone: String,
    pub(crate) zones: Vec<String>,
}

impl ScheduleForm {
    pub(crate) fn new(schedule: &Schedule, zones: Vec<String>) -> Self {
        let (quiet, digest) = (schedule.quiet.as_ref(), schedule.digest.as_ref());
        let (from, until) =
            quiet.map_or_else(|| ("22:00".into(), "07:00".into()), |h| (h.from().to_string(), h.until().to_string()));
        Self {
            quiet: quiet.is_some(),
            from,
            until,
            digest: digest.is_some(),
            digest_at: digest.map_or_else(|| "08:00".into(), |d| d.at().to_string()),
            zone: quiet.map(QuietHours::zone).or(digest.map(DailyDigest::zone)).unwrap_or_default().to_owned(),
            zones,
        }
    }
}

/// Champs du formulaire, chacun une fois au plus.
#[derive(Default)]
struct ScheduleFields {
    quiet: Option<String>,
    from: Option<String>,
    until: Option<String>,
    digest: Option<String>,
    digest_at: Option<String>,
    zone: Option<String>,
}

impl ScheduleFields {
    /// `None` : un champ inconnu ou répété, ou une case qui ne vaut pas `on`.
    fn parse(form: &[u8]) -> Option<Self> {
        let mut fields = Self::default();
        for (key, value) in url::form_urlencoded::parse(form) {
            let slot = match key.as_ref() {
                "quiet" => &mut fields.quiet,
                "from" => &mut fields.from,
                "until" => &mut fields.until,
                "digest" => &mut fields.digest,
                "digest_at" => &mut fields.digest_at,
                "zone" => &mut fields.zone,
                _ => return None,
            };
            if slot.replace(value.into_owned()).is_some() {
                return None;
            }
        }
        [&fields.quiet, &fields.digest].iter().all(|b| b.as_deref().is_none_or(|v| v == "on")).then_some(fields)
    }

    /// Une case décochée : ses heures ne comptent pas. Sinon, la clé de la phrase qui dit pourquoi rien n'est enregistré.
    fn schedule(&self) -> Result<Schedule, &'static str> {
        let text = |field: &Option<String>| field.clone().unwrap_or_default();
        let zone = text(&self.zone);
        let refused = |error, bad_time| match error {
            QuietHoursError::Time => bad_time,
            QuietHoursError::TooLong => "quiet-too-long",
            QuietHoursError::Zone => "quiet-bad-zone",
        };
        let quiet = self.quiet.as_ref().map(|_| QuietHours::parse(&text(&self.from), &text(&self.until), &zone));
        let digest = self.digest.as_ref().map(|_| DailyDigest::parse(&text(&self.digest_at), &zone));
        Ok(Schedule {
            quiet: quiet.transpose().map_err(|error| refused(error, "quiet-bad-time"))?,
            digest: digest.transpose().map_err(|error| refused(error, "digest-bad-time"))?,
        })
    }
}

pub(crate) async fn schedule(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    // Un lecteur ne reçoit aucun avis de demande : rien à retenir ni à réunir.
    if principal.role() == Role::Viewer {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(fields) = ScheduleFields::parse(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let tr = state.i18n.negotiate(&headers);
    let refused = |key: &str| (StatusCode::UNPROCESSABLE_ENTITY, tr.msg(key)).into_response();
    let schedule = match fields.schedule() {
        Ok(schedule) => schedule,
        Err(key) => return refused(key),
    };
    match store::notices::set_schedule(&state.pool, principal.agent(), &schedule).await {
        Ok(true) => tr.msg("schedule-saved").into_response(),
        Ok(false) => refused("quiet-bad-zone"),
        Err(error) => {
            tracing::error!(%error, "horaires des avis : erreur interne");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
