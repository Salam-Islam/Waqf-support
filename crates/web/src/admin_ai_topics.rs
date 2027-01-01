//! Page `/admin/ai/topics` (P6-T10, ADR 0014 §3) : les sujets que l'IA laisse toujours à une personne. Ceux de l'application se
//! lisent et ne s'éteignent pas ; l'organisation ajoute les siens, un par ligne.

use askama::Template;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::ai_topics::{Topics, TopicsError};
use domain::authz::{Principal, can_change_settings};
use domain::limits;
use store::ai_topics::{self, TopicsSaveError};
use store::service_settings::Saved;

use crate::admin_settings::{field, internal};
use crate::inbox::Nav;
use crate::session::Signed;
use crate::{AppState, assets, i18n, render, with_nav};

#[derive(Clone, Copy)]
enum Notice {
    Saved,
    Unchanged,
    Stale,
    Wrong(TopicsError),
}

impl Notice {
    fn text(self, tr: &i18n::Tr<'_>) -> String {
        match self {
            Self::Saved => tr.msg("settings-saved"),
            Self::Unchanged => tr.msg("settings-unchanged"),
            Self::Stale => tr.msg("settings-stale"),
            Self::Wrong(TopicsError::TooMany) => tr.with("ai-topics-too-many", limits::AI_TOPICS_MAX),
            Self::Wrong(TopicsError::TooLong(line)) => tr.with("ai-topics-too-long", line),
            Self::Wrong(TopicsError::TooShort(line)) => tr.with("ai-topics-too-short", line),
            Self::Wrong(TopicsError::NoName(line)) => tr.with("ai-topics-no-name", line),
            Self::Wrong(TopicsError::TooCommon(line)) => tr.with("ai-topics-too-common", line),
            Self::Wrong(TopicsError::Sign(line)) => tr.with("ai-topics-sign", line),
        }
    }

    const fn is_error(self) -> bool {
        matches!(self, Self::Stale | Self::Wrong(_))
    }
}

#[derive(Template)]
#[template(path = "admin_ai_topics.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    notice: Option<Notice>,
    version: i64,
    typed: String,
    /// La liste en vigueur, telle que le code la lit : une ligne mal coupée se voit.
    known: Topics,
    /// Saisie refusée parce que la page était périmée : à recopier.
    lost: Option<String>,
}

/// Ce qui a été tapé et pas enregistré.
enum Refused {
    /// Revient dans son champ, avec la version de la page qui l'a envoyé.
    Kept(String, i64),
    /// La liste a changé : montré à part, à recopier.
    Lost(String),
}
async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    (status, notice): (StatusCode, Option<Notice>),
    refused: Option<Refused>,
) -> Response {
    let read = async { ai_topics::stored(&mut *state.pool.acquire().await?).await };
    let (stored, version) = match read.await {
        Ok((lines, version)) => (lines.join("\n"), version),
        Err(error) => return internal(&error),
    };
    // Une liste que le code n'accepte plus arrête l'IA : la page dit la ligne à corriger.
    let read = Topics::parse(&stored);
    let notice = notice.or_else(|| read.as_ref().err().copied().map(Notice::Wrong));
    let known = read.unwrap_or_default();
    let (typed, version, lost) = match refused {
        Some(Refused::Kept(typed, seen)) => (typed, seen, None),
        Some(Refused::Lost(typed)) => (stored, version, Some(typed)),
        None => (stored, version, None),
    };
    let mut res = with_nav(state, headers, principal, "/admin/ai", |tr, csrf_token, nav| {
        render(&Page { tr, nav, csrf_token, notice, version, typed, known, lost })
    })
    .await;
    if res.status().is_success() {
        *res.status_mut() = status;
    }
    res
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
) -> Response {
    if can_change_settings(&principal).is_err() {
        return StatusCode::NOT_FOUND.into_response();
    }
    show(&state, &headers, &principal, (StatusCode::OK, None), None).await
}

pub(crate) async fn save(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let typed = field(&form, "topics");
    // Sans version lisible, la page est tenue pour périmée.
    let seen = field(&form, "version").parse().unwrap_or(-1);
    let new = match Topics::parse(&typed) {
        Ok(new) => new,
        Err(error) => {
            let answer = (StatusCode::UNPROCESSABLE_ENTITY, Some(Notice::Wrong(error)));
            return show(&state, &headers, &principal, answer, Some(Refused::Kept(typed, seen))).await;
        }
    };
    let saved = async { ai_topics::save(&mut *state.pool.acquire().await?, &cap, &new, seen).await };
    let notice = match saved.await {
        Ok(Saved::Changed) => Notice::Saved,
        Ok(Saved::Unchanged) => Notice::Unchanged,
        Err(TopicsSaveError::Stale) => {
            let answer = (StatusCode::CONFLICT, Some(Notice::Stale));
            return show(&state, &headers, &principal, answer, Some(Refused::Lost(typed))).await;
        }
        Err(TopicsSaveError::Store(error)) => return internal(&error),
    };
    show(&state, &headers, &principal, (StatusCode::OK, Some(notice)), None).await
}
