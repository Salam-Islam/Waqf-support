//! Insérer une réponse dans une demande (P1-T12d2, SPEC F-MACRO-2 et F-MACRO-3). `GET /c/{number}/responses` liste
//! les réponses actives pour la palette ; `GET /c/{number}/responses/{id}` rend une réponse pour cette demande : la
//! langue du contact, sinon l'anglais, sinon le français (`fallback` pour l'avertissement), le texte d'email s'il
//! existe, variables remplacées (`empty` : variables restées vides). Rien n'est écrit : l'agent relit le texte dans
//! le champ de réponse avant d'envoyer.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::response::{LanguageChoice, Values, choose_language, render};
use domain::{ConversationNumber, Locale, ResponseId};
use serde_json::json;
use store::responses::{self, ResponseState, ResponsesError};

use crate::responses_page::{internal, rights};
use crate::{AppState, no_store};

/// Prénom d'un nom affiché : son premier mot, s'il ressemble à un prénom. Le nom d'un contact vient de l'en-tête
/// `From`, choisi par l'expéditeur : une adresse, un sigle (« M. ») ou un mot à chiffres ne sont pas un prénom, la
/// variable reste vide et l'agent en est averti.
fn first_name(name: Option<&str>) -> Option<&str> {
    name.and_then(|name| name.split_whitespace().next()).filter(|word| {
        word.chars().filter(|c| c.is_alphabetic()).count() >= 2
            && !word.chars().any(|c| c == '@' || c == '.' || c.is_numeric())
    })
}

pub(crate) async fn list(State(state): State<AppState>, headers: HeaderMap, Path(number): Path<String>) -> Response {
    if let Err(res) = rights(&state, &headers).await {
        return *res;
    }
    let Ok(number) = ConversationNumber::parse(&number, &state.settings.conversation_prefix) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let read = async {
        let mut conn = state.pool.acquire().await.map_err(ResponsesError::from)?;
        match responses::insert_context(&mut conn, number).await? {
            Some(_) => responses::list(&mut conn).await.map(Some),
            None => Ok(None),
        }
    };
    match read.await {
        Ok(Some(listed)) => {
            let rows: Vec<_> = listed
                .rows
                .iter()
                .filter(|row| row.state == ResponseState::Active)
                .map(|row| json!({ "id": row.id.as_uuid().hyphenated().to_string(), "title": row.title.as_str() }))
                .collect();
            no_store(Json(json!({ "rows": rows, "truncated": listed.truncated })).into_response())
        }
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => internal(&error),
    }
}

pub(crate) async fn insert(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((number, id)): Path<(String, String)>,
) -> Response {
    let (reply, _) = match rights(&state, &headers).await {
        Ok(rights) => rights,
        Err(res) => return *res,
    };
    let prefix = &state.settings.conversation_prefix;
    let (Ok(number), Ok(id)) = (ConversationNumber::parse(&number, prefix), ResponseId::parse(&id)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let read = async {
        let mut conn = state.pool.acquire().await.map_err(ResponsesError::from)?;
        let Some(context) = responses::insert_context(&mut conn, number).await? else {
            return Err(ResponsesError::UnknownResponse);
        };
        let response = responses::get(&mut conn, id).await?;
        let agent = store::agents::display_name(&mut conn, reply.agent()).await?;
        Ok((context, response, agent))
    };
    let (context, response, agent) = match read.await {
        Ok(read) => read,
        Err(ResponsesError::UnknownResponse) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return internal(&error),
    };
    if response.state == ResponseState::Archived {
        return (StatusCode::CONFLICT, Json(json!({ "error": "archived" }))).into_response();
    }
    let available: Vec<Locale> = response.revisions.iter().map(|r| r.lang).collect();
    let wanted = context.language.as_deref().and_then(|code| Locale::parse(code).ok());
    let (lang, fallback) = match choose_language(&available, wanted.as_ref()) {
        LanguageChoice::Exact(lang) => (lang, false),
        LanguageChoice::Fallback(lang) => (lang, true),
        LanguageChoice::Missing => return (StatusCode::CONFLICT, Json(json!({ "error": "missing" }))).into_response(),
    };
    let Some(revision) = response.revisions.iter().find(|r| r.lang == lang) else {
        return internal(&ResponsesError::Corrupt);
    };
    // Demande email : le texte d'email s'il existe (formule de politesse, variables), sinon le texte commun.
    let common = revision.translation.common();
    let text = if context.email { revision.translation.email().unwrap_or(common) } else { common };
    let values =
        Values::new(first_name(context.contact_name.as_deref()), first_name(agent.as_deref()), &number, prefix);
    match render(text, &values) {
        Ok(rendered) => no_store(
            Json(json!({
                "lang": lang.as_str(),
                "fallback": fallback,
                "text": rendered.text,
                "empty": rendered.empty,
            }))
            .into_response(),
        ),
        Err(error) => {
            tracing::error!(%error, "réponse : rendu impossible");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
