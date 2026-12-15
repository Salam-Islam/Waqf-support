//! Présence sur une demande (P1-T11c, SPEC F-COLLAB-4) : la page envoie un battement toutes les
//! `limits::PRESENCE_BEAT_SECS` (`kind=viewing`, ou `composing` quand le champ de réponse n'est pas vide, voir
//! `waqf-compose.js`) et reçoit en retour les collègues présents (« consulte », « écrit une réponse »). Purement
//! informative ; un `viewer` ne peut que consulter (403 sinon). Rien n'est journalisé ni audité.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::http::header::ACCEPT_LANGUAGE;
use axum::response::{IntoResponse, Response};
use domain::ConversationNumber;
use domain::authz::can_reply;
use domain::inbox::neutralize_bidi;
use domain::presence::PresenceKind;
use store::presence::{beat as record, others};
use store::reply::find;
use store::sessions::Activity;

use crate::session::signed_in_for;
use crate::{AppState, i18n, no_store, render};

/// Champ `kind`, présent une seule fois, et rien d'autre (deux paires lues suffisent à refuser un champ de trop).
fn kind(form: &[u8]) -> Option<PresenceKind> {
    let pairs: Vec<_> = url::form_urlencoded::parse(form).take(2).collect();
    match pairs.as_slice() {
        [(key, value)] if key == "kind" => PresenceKind::parse(value),
        _ => None,
    }
}

/// Un collègue présent : nom neutralisé, et s'il écrit.
pub(crate) struct Colleague {
    pub(crate) name: String,
    pub(crate) composing: bool,
}

#[derive(Template)]
#[template(path = "presence.html")]
struct Present<'a> {
    tr: i18n::Tr<'a>,
    colleagues: Vec<Colleague>,
}

pub(crate) async fn beat(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(number): Path<String>,
    form: Bytes,
) -> Response {
    let Ok(number) = ConversationNumber::parse(&number, &state.settings.conversation_prefix) else {
        return no_store(StatusCode::NOT_FOUND.into_response());
    };
    // Le battement part sans action de l'agent : il n'entretient pas la session (fin après 12 h d'inactivité).
    let principal = match signed_in_for(&state, &headers, Activity::Background).await {
        Ok(Some((_, principal))) => principal,
        Ok(None) => return no_store(StatusCode::UNAUTHORIZED.into_response()),
        Err(error) => {
            tracing::error!(%error, "présence : session illisible");
            return no_store(StatusCode::INTERNAL_SERVER_ERROR.into_response());
        }
    };
    let Some(kind) = kind(&form) else { return no_store(StatusCode::BAD_REQUEST.into_response()) };
    if kind == PresenceKind::Composing && can_reply(&principal).is_err() {
        return no_store(StatusCode::FORBIDDEN.into_response());
    }
    let now = state.clock.now();
    let me = principal.agent();
    let seen = async {
        let Some(id) = find(&state.pool, number).await? else { return Ok(None) };
        record(&state.pool, id, me, kind, now).await?;
        others(&state.pool, id, me, now).await.map(Some)
    };
    match seen.await {
        Ok(Some(present)) => {
            let colleagues = present
                .into_iter()
                .map(|p| Colleague { name: neutralize_bidi(&p.name), composing: p.kind == PresenceKind::Composing })
                .collect();
            no_store(render(&Present { tr: state.i18n.negotiate(headers.get(ACCEPT_LANGUAGE)), colleagues }))
        }
        Ok(None) => no_store(StatusCode::NOT_FOUND.into_response()),
        Err(error) => {
            tracing::error!(%error, "présence non enregistrée");
            no_store(StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
    }
}
