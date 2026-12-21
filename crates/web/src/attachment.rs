//! Copie reconstruite d'une pièce jointe (P1-T7c1, F-MAIL-IN-8) : `GET /c/WS-n/a/{id}`. Jamais l'original : seulement
//! la copie PNG refaite par le service isolé `render`, si la pièce est saine, de cette demande et encore gardée.
//! Connexion exigée ; l'observateur reçoit 403 (D1 « sans les pièces jointes », AC-RBAC-2-2) ; tout autre refus est un
//! 404 qui ne dit pas pourquoi. Servie comme une image enfermée : type exact, CSP `sandbox`, jamais en cache.

use axum::extract::{Path, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_SECURITY_POLICY, CONTENT_TYPE, LOCATION, REFERRER_POLICY,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::ConversationNumber;
use domain::attachment::FileKind;
use domain::authz::can_open_attachment;
use store::conversation::RepoError;

use crate::AppState;
use crate::frame::OwnPolicy;
use crate::session::signed_in;

/// CSP de la copie : ouverte seule dans un onglet, elle ne peut rien exécuter ni rien charger.
const COPY_CSP: &str = "sandbox; default-src 'none'; frame-ancestors 'none'";

pub(crate) async fn copy(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((number, id)): Path<(String, String)>,
) -> Response {
    let Ok(number) = ConversationNumber::parse(&number, &state.settings.conversation_prefix) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let principal = match signed_in(&state, &headers).await {
        Ok(Some((_, principal))) => principal,
        Ok(None) => return (StatusCode::SEE_OTHER, [(LOCATION, HeaderValue::from_static("/login"))]).into_response(),
        Err(error) => {
            tracing::error!(%error, "pièce jointe : session illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let Ok(cap) = can_open_attachment(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let (Ok(id), Some(blobs)) = (uuid::Uuid::try_parse(&id), state.blobs.clone()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let found = async {
        let mut conn = state.pool.acquire().await.map_err(RepoError::from)?;
        store::attachments::rendered_copy(&mut conn, &cap, number, &id.to_string(), state.clock.now()).await
    };
    let sha = match found.await {
        Ok(Some(sha)) => sha,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "pièce jointe : lecture impossible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    // Lecture disque hors de la boucle des requêtes.
    let content = match tokio::task::spawn_blocking(move || blobs.get(sha)).await {
        Ok(Ok(Some(content))) => content,
        // Purgée entre la lecture en base et celle du disque (course normale avec la purge) : introuvable.
        Ok(Ok(None)) => {
            tracing::warn!("pièce jointe : copie absente du stockage");
            return StatusCode::NOT_FOUND.into_response();
        }
        Ok(Err(error)) => {
            tracing::error!(%error, "pièce jointe : stockage illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        Err(error) => {
            tracing::error!(%error, "pièce jointe : lecture interrompue");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    // Défense en profondeur : seule une image PNG part, quoi qu'il y ait sous cette empreinte.
    if FileKind::sniff(&content) != FileKind::Png {
        tracing::error!("pièce jointe : la copie rangée n'est pas un PNG");
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut response = (
        [
            (CONTENT_TYPE, HeaderValue::from_static("image/png")),
            (CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (CONTENT_DISPOSITION, HeaderValue::from_static("inline")),
            (CONTENT_SECURITY_POLICY, HeaderValue::from_static(COPY_CSP)),
            (REFERRER_POLICY, HeaderValue::from_static("no-referrer")),
        ],
        content,
    )
        .into_response();
    response.extensions_mut().insert(OwnPolicy);
    response
}
