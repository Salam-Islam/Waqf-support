//! Copie reconstruite d'une pièce jointe (P1-T7c1, F-MAIL-IN-8) : `GET /c/WS-n/a/{id}`. Jamais l'original : seulement
//! la copie PNG refaite par le service isolé `render`, ou sa vignette JPEG (`…/thumb`), si la pièce est saine, de cette demande et encore gardée.
//! Connexion exigée ; l'observateur reçoit 403 (D1 « sans les pièces jointes », AC-RBAC-2-2) ; tout autre refus est un
//! 404 qui ne dit pas pourquoi. Servie comme une image enfermée : type exact, CSP `sandbox`, jamais en cache.

use axum::extract::{Path, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_SECURITY_POLICY, CONTENT_TYPE, REFERRER_POLICY};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::ConversationNumber;
use domain::attachment::FileKind;
use domain::authz::{Principal, can_open_attachment};
use domain::ports::RawSha256;
use store::conversation::RepoError;

use crate::AppState;
use crate::frame::OwnPolicy;
use crate::session::Signed;

/// CSP de la copie : ouverte seule dans un onglet, elle ne peut rien exécuter ni rien charger.
pub(crate) const COPY_CSP: &str = "sandbox; default-src 'none'; frame-ancestors 'none'";

/// Ce qui est demandé d'une pièce : la copie entière, ou l'aperçu montré sous le message.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wanted {
    Copy,
    Preview,
}

/// `GET /c/WS-n/a/{id}` : la copie entière.
pub(crate) async fn copy(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    Path((number, id)): Path<(String, String)>,
) -> Response {
    serve(&state, &principal, &number, &id, Wanted::Copy).await
}

/// `GET /c/WS-n/a/{id}/thumb` (audit du 22 déc. 2026, R3) : la vignette JPEG, ou la copie s'il n'y en a pas.
pub(crate) async fn preview(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    Path((number, id)): Path<(String, String)>,
) -> Response {
    serve(&state, &principal, &number, &id, Wanted::Preview).await
}

/// Ce qui a été trouvé : la vignette elle-même, ou l'empreinte de la copie à lire dans le stockage.
enum Found {
    Thumbnail(Vec<u8>),
    Copy(RawSha256),
}

async fn serve(state: &AppState, principal: &Principal, number: &str, id: &str, wanted: Wanted) -> Response {
    let Ok(number) = ConversationNumber::parse(number, &state.settings.conversation_prefix) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(cap) = can_open_attachment(principal) else { return StatusCode::FORBIDDEN.into_response() };
    let (Ok(id), Some(blobs)) = (uuid::Uuid::try_parse(id), state.blobs.clone()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let found = async {
        let mut conn = state.pool.acquire().await.map_err(RepoError::from)?;
        let (id, now) = (id.to_string(), state.clock.now());
        if wanted == Wanted::Preview {
            let thumbnail = store::attachments::thumbnail(&mut conn, &cap, number, &id, now).await?;
            // Seul un JPEG part comme vignette, quoi qu'il y ait en base ; sinon la copie, contrôlée plus bas.
            if let Some(content) = thumbnail.filter(|content| FileKind::sniff(content) == FileKind::Jpeg) {
                return Ok::<_, RepoError>(Some(Found::Thumbnail(content)));
            }
        }
        Ok(store::attachments::rendered_copy(&mut conn, &cap, number, &id, now).await?.map(Found::Copy))
    };
    let sha = match found.await {
        Ok(Some(Found::Copy(sha))) => sha,
        Ok(Some(Found::Thumbnail(content))) => return enclosed("image/jpeg", content),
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
    enclosed("image/png", content)
}

/// Une image servie enfermée : type exact, CSP `sandbox`, jamais en cache.
fn enclosed(mime: &'static str, content: Vec<u8>) -> Response {
    let mut response = (
        [
            (CONTENT_TYPE, HeaderValue::from_static(mime)),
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
