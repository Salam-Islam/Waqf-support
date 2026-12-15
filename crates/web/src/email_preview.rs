//! « Aperçu de l'email » avant l'envoi (P1-T19c2) : `POST /c/WS-n/preview` fabrique le HTML que `mail::compose`
//! enverrait et rend une iframe ; `GET /c/WS-n/preview` sert ce HTML à l'iframe, enfermé comme un email reçu
//! (`frame::document`). Deux temps, parce qu'une iframe ne peut pas porter le jeton CSRF et qu'un document glissé dans
//! la page hériterait de sa CSP, qui interdit les styles en ligne d'un email. Entre les deux, l'aperçu attend en
//! mémoire (jamais en base), rangé sous la session et la conversation qui l'ont demandé, servi une seule fois. Rien du
//! contenu n'est journalisé.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::header::{ACCEPT_LANGUAGE, LOCATION};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::can_reply;
use domain::reply::{ReplyBody, ReplyBodyError};
use domain::{ConversationNumber, Locale};
use mail::compose::{DEFAULT_LOCALE, EmailPreview, preview_html};
use store::conversation::RepoError;

use crate::session::signed_in;
use crate::{AppState, frame, i18n, no_store, render, reply};

/// Clé d'un aperçu en attente : empreinte de la session qui l'a demandé, numéro de la conversation.
pub(crate) type Key = ([u8; 32], u64);

#[derive(Template)]
#[template(path = "email_preview.html")]
struct Frame<'a> {
    tr: i18n::Tr<'a>,
    number: String,
}

#[derive(Template)]
#[template(path = "email_preview_gone.html")]
struct Gone<'a> {
    tr: i18n::Tr<'a>,
}

/// Refus expliqué dans le message d'état du formulaire de réponse, pas dans le dialogue.
fn refused(state: &AppState, headers: &HeaderMap, id: &str) -> Response {
    let text = state.i18n.negotiate(headers.get(ACCEPT_LANGUAGE)).msg(id);
    no_store((StatusCode::UNPROCESSABLE_ENTITY, [("HX-Retarget", "#reply-status")], text).into_response())
}

pub(crate) async fn post(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(number): Path<String>,
    form: Bytes,
) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let Ok(number) = ConversationNumber::parse(&number, prefix) else { return StatusCode::NOT_FOUND.into_response() };
    let (session, principal) = match signed_in(&state, &headers).await {
        Ok(Some(found)) => found,
        Ok(None) => return (StatusCode::SEE_OTHER, [(LOCATION, HeaderValue::from_static("/login"))]).into_response(),
        Err(error) => {
            tracing::error!(%error, "aperçu : session illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    // Même droit que pour répondre ; le jeton ne sert à rien d'autre, l'aperçu n'agit pas.
    if can_reply(&principal).is_err() {
        return StatusCode::FORBIDDEN.into_response();
    }
    // Le bouton est dans le formulaire de réponse : htmx envoie les mêmes champs, la version n'est pas lue.
    let Some((_, body, _)) = reply::fields(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let body = match ReplyBody::parse(&body) {
        Ok(body) => body,
        Err(ReplyBodyError::Empty) => return refused(&state, &headers, "reply-empty"),
        Err(ReplyBodyError::TooLong) => return refused(&state, &headers, "reply-too-long"),
    };
    let read = async {
        let Some(id) = store::reply::find(&state.pool, number).await? else { return Ok(None) };
        let mut conn = state.pool.acquire().await.map_err(RepoError::from)?;
        let Some(context) = store::send::preview_context(&mut conn, &id).await? else { return Ok(None) };
        let agent = store::agents::display_name(&mut conn, principal.agent()).await?.unwrap_or_default();
        Ok::<_, RepoError>(Some((context, agent)))
    };
    let (context, agent) = match read.await {
        Ok(Some(found)) => found,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "aperçu : conversation illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    // La langue de l'email, choisie comme à l'envoi (`jobs::outbox`).
    let language = context.language.as_deref().and_then(|l| Locale::parse(l).ok());
    let Some(locale) = language.or_else(|| Locale::parse(DEFAULT_LOCALE).ok()) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let number_text = number.to_text(prefix);
    let html = preview_html(&EmailPreview {
        locale: &locale,
        agent_name: &agent,
        number: &number_text,
        body: &body,
        quoted: context.quoted.as_deref(),
    });
    if !state.previews.put_evicting((*session.as_bytes(), number.get()), html, state.clock.now()) {
        tracing::error!("aperçu : table des aperçus inutilisable");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    let tr = state.i18n.negotiate(headers.get(ACCEPT_LANGUAGE));
    no_store(render(&Frame { tr, number: number_text }))
}

/// Le document chargé par l'iframe : l'aperçu demandé par cette session pour cette conversation, retiré en le servant.
pub(crate) async fn frame(State(state): State<AppState>, headers: HeaderMap, Path(number): Path<String>) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let Ok(number) = ConversationNumber::parse(&number, prefix) else { return StatusCode::NOT_FOUND.into_response() };
    let session = match signed_in(&state, &headers).await {
        Ok(Some((session, _))) => session,
        Ok(None) => return (StatusCode::SEE_OTHER, [(LOCATION, HeaderValue::from_static("/login"))]).into_response(),
        Err(error) => {
            tracing::error!(%error, "aperçu : session illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    match state.previews.take(&(*session.as_bytes(), number.get()), state.clock.now()) {
        // Seul ajout à l'email : un lien cliqué s'ouvre dans un autre onglet. Sans cela il remplacerait l'aperçu, ce
        // que la CSP de la page interdit (`frame-src 'self'`).
        Some(html) => frame::document(html.replacen("<head>", "<head><base target=\"_blank\">", 1)),
        // Aperçu périmé, déjà servi ou jamais demandé : une explication lisible dans l'iframe, pas une page d'erreur
        // du navigateur (un 404 ordinaire interdit tout affichage en iframe).
        None => {
            let tr = state.i18n.negotiate(headers.get(ACCEPT_LANGUAGE));
            let mut gone = match (Gone { tr }).render() {
                Ok(html) => frame::document(html),
                Err(_) => StatusCode::NOT_FOUND.into_response(),
            };
            *gone.status_mut() = StatusCode::NOT_FOUND;
            gone
        }
    }
}
