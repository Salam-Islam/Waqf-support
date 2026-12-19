//! Page `/responses` (P1-T12c1, SPEC F-MACRO, BOT §4 et §5) : la bibliothèque, lue par qui peut répondre, et sa
//! création. Une réponse publique se crée avec `CanEditSharedResponses` (D5) ; une réponse réservée aux agents, par tout agent, qui en
//! devient le responsable (la marque « procédure officielle » se pose ensuite, T12c3). Les règles du texte sont celles
//! de `domain::response`, appliquées à l'enregistrement ; un refus réaffiche la saisie.

use askama::Template;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::header::LOCATION;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{CanEditSharedResponses, CanReply, can_edit_shared_responses, can_reply};
use domain::response::{ResponseError, ResponseScope, ResponseText, ResponseTitle, TextKind, Translation};
use store::responses::{self, Editor, ResponseState, ResponsesError, Summary};

use crate::admin_tags::field;
use crate::session::signed_in;
use crate::{AppState, assets, i18n, no_store, render, with_csrf};

/// Saisie du formulaire, réaffichée après un refus. Le gabarit échappe tout.
#[derive(Default)]
struct Draft {
    title: String,
    public: bool,
    body: String,
    email: String,
}

#[derive(Template)]
#[template(path = "responses.html")]
struct ResponsesPage<'a> {
    tr: i18n::Tr<'a>,
    csrf_token: String,
    rows: Vec<Summary>,
    truncated: bool,
    /// Un rédacteur peut choisir « publique ».
    kb_editor: bool,
    /// Champ en cause (clé de traduction) et clé du message.
    error: Option<(&'static str, &'static str)>,
    draft: Draft,
}

pub(crate) fn internal(error: &dyn std::fmt::Display) -> Response {
    tracing::error!(%error, "bibliothèque de réponses : erreur");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

/// Droits de la personne connectée : répondre, et peut-être rédiger. Connexion si non connecté, 404 sans droit de
/// répondre (observateur).
pub(crate) async fn rights(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(CanReply, Option<CanEditSharedResponses>), Box<Response>> {
    match signed_in(state, headers).await {
        Ok(Some((_, principal))) => {
            let reply = can_reply(&principal).map_err(|_| Box::new(StatusCode::NOT_FOUND.into_response()))?;
            Ok((reply, can_edit_shared_responses(&principal).ok()))
        }
        Ok(None) => {
            Err(Box::new((StatusCode::SEE_OTHER, [(LOCATION, HeaderValue::from_static("/login"))]).into_response()))
        }
        Err(error) => Err(Box::new(internal(&error))),
    }
}

async fn show(
    state: &AppState,
    headers: &HeaderMap,
    status: StatusCode,
    kb_editor: bool,
    error: Option<(&'static str, &'static str)>,
    draft: Draft,
) -> Response {
    let listed = async { responses::list(&mut *state.pool.acquire().await.map_err(ResponsesError::from)?).await };
    let (rows, truncated) = match listed.await {
        Ok(listed) => (listed.rows, listed.truncated),
        Err(error) => return internal(&error),
    };
    let mut res = with_csrf(state, headers, |tr, csrf_token| {
        render(&ResponsesPage { tr, csrf_token, rows, truncated, kb_editor, error, draft })
    });
    if res.status().is_success() {
        *res.status_mut() = status;
    }
    res
}

pub(crate) async fn page(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match rights(&state, &headers).await {
        Ok((_, kb)) => show(&state, &headers, StatusCode::OK, kb.is_some(), None, Draft::default()).await,
        Err(res) => *res,
    }
}

/// Clé du message d'un texte refusé.
fn text_error(error: ResponseError) -> &'static str {
    match error {
        ResponseError::Empty | ResponseError::TooLong => "responses-error-length",
        ResponseError::ForbiddenChar | ResponseError::TooManyMarks => "responses-error-chars",
        ResponseError::WebAddress | ResponseError::EmailAddress | ResponseError::Number => "responses-error-details",
        ResponseError::UnknownVariable | ResponseError::VariableNotAllowed => "responses-error-variable",
        ResponseError::TooManyLinks
        | ResponseError::LinkNotAllowed
        | ResponseError::Malformed
        | ResponseError::Title
        | ResponseError::AllowedLink => "responses-error-links",
    }
}

/// Le formulaire lu en types du domaine, ou le champ en cause et le message.
fn parse(state: &AppState, draft: &Draft) -> Result<(ResponseTitle, Translation), (&'static str, &'static str)> {
    let title = ResponseTitle::parse(&draft.title).map_err(|_| ("responses-field-title", "responses-error-title"))?;
    Ok((title, translation(state, &draft.body, &draft.email)?))
}

/// Texte commun et texte d'email facultatif (vide = absent), ou le champ en cause et le message.
pub(crate) fn translation(
    state: &AppState,
    body: &str,
    email: &str,
) -> Result<Translation, (&'static str, &'static str)> {
    let allowed = &state.settings.allowed_links;
    let body = ResponseText::parse(body, TextKind::Common, allowed)
        .map_err(|error| ("responses-field-body", text_error(error)))?;
    let email = if email.trim().is_empty() {
        None
    } else {
        let parsed = ResponseText::parse(email, TextKind::Email, allowed);
        Some(parsed.map_err(|error| ("responses-field-email", text_error(error)))?)
    };
    Translation::new(body, email).map_err(|_| ("responses-field-body", "responses-error-links"))
}

pub(crate) async fn create(State(state): State<AppState>, headers: HeaderMap, form: Bytes) -> Response {
    let (reply, kb) = match rights(&state, &headers).await {
        Ok(rights) => rights,
        Err(res) => return *res,
    };
    let draft = Draft {
        title: field(&form, "title"),
        public: field(&form, "scope") == ResponseScope::Public.as_str(),
        body: field(&form, "body"),
        email: field(&form, "email"),
    };
    let (title, translation) = match parse(&state, &draft) {
        Ok(parsed) => parsed,
        Err(error) => {
            return show(&state, &headers, StatusCode::UNPROCESSABLE_ENTITY, kb.is_some(), Some(error), draft).await;
        }
    };
    let scope = if draft.public { ResponseScope::Public } else { ResponseScope::Agents };
    let editor = kb.as_ref().map_or(Editor::Agent(&reply), Editor::Kb);
    let created = async {
        let mut conn = state.pool.acquire().await.map_err(ResponsesError::from)?;
        responses::create(&mut conn, editor, &title, scope, false, &translation, state.clock.now()).await
    };
    match created.await {
        Ok(_) => no_store([("HX-Redirect", "/responses")].into_response()),
        Err(ResponsesError::Denied) => {
            let error = Some(("responses-field-scope", "responses-error-denied"));
            show(&state, &headers, StatusCode::FORBIDDEN, kb.is_some(), error, draft).await
        }
        Err(error) => internal(&error),
    }
}
