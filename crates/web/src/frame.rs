//! HTML d'un email dans une iframe isolée (P1-T6c, EMAIL §6, plan P1-T6 D1 et D3) : `GET /c/WS-n/m/{message}/html`.
//! Réservé à un agent connecté, message vérifié dans la conversation. Le HTML stocké est nettoyé de nouveau avec la règle en vigueur. CSP propre, avec `sandbox` : enfermé même ouvert hors de l'iframe.

use axum::extract::{Path, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, LOCATION, REFERRER_POLICY};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::ConversationNumber;
use mail::html::{Sanitized, sanitize};
use store::conversation::RepoError;
use store::inbox;

use crate::AppState;
use crate::session::signed_in;

/// CSP exacte de cette route (plan P1-T6, ajout 2 de l'architecte au point D3).
pub(crate) const FRAME_CSP: &str = "default-src 'none'; img-src data:; style-src 'unsafe-inline'; form-action 'none'; \
     base-uri 'none'; frame-ancestors 'self'; sandbox allow-popups allow-popups-to-escape-sandbox";

/// Marque une réponse qui porte sa propre CSP et sa politique de Referer : `security_headers` ne les remplace pas.
#[derive(Debug, Clone, Copy)]
pub(crate) struct OwnPolicy;

pub(crate) async fn html(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((number, message)): Path<(String, String)>,
) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let (Ok(number), Ok(message)) = (ConversationNumber::parse(&number, prefix), uuid::Uuid::try_parse(&message))
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Connexion exigée ; tout agent connecté lit toutes les conversations.
    match signed_in(&state, &headers).await {
        Ok(Some(_)) => {}
        Ok(None) => return (StatusCode::SEE_OTHER, [(LOCATION, HeaderValue::from_static("/login"))]).into_response(),
        Err(error) => {
            tracing::error!(%error, "html d'un message : session illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    }
    let found = async {
        let mut conn = state.pool.acquire().await.map_err(RepoError::from)?;
        inbox::message_html(&mut conn, number, &message.to_string()).await
    };
    let html = match found.await {
        Ok(Some(found)) => found,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "html d'un message illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    // Nettoyer coûte du calcul : hors de la boucle asynchrone, pour ne pas ralentir les autres écrans.
    let html = match tokio::task::spawn_blocking(move || sanitize(&html)).await {
        Ok(Sanitized::Clean { html, .. }) => html,
        Ok(Sanitized::TooLarge) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "html d'un message non nettoyé");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let body = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"referrer\" content=\"no-referrer\"></head>\
         <body dir=\"auto\">{}</body></html>",
        html.as_str()
    );
    document(body)
}

/// Un document HTML enfermé : CSP de cette route, jamais gardé en cache, aucun `Referer`.
pub(crate) fn document(body: String) -> Response {
    let mut response = (
        [
            (CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8")),
            (CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (CONTENT_SECURITY_POLICY, HeaderValue::from_static(FRAME_CSP)),
            (REFERRER_POLICY, HeaderValue::from_static("no-referrer")),
        ],
        body,
    )
        .into_response();
    response.extensions_mut().insert(OwnPolicy);
    response
}
