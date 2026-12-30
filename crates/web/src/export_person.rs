//! Page `/c/{numéro}/export` (P2-T8b6, SPEC F-CONTACT-5, D3) : les données de la personne d'une demande, en une archive
//! ZIP. La page dit qui, ce que le fichier contient et ce qui reste ici ; puis une ré-authentification faite pour ce geste
//! et cette personne. L'archive est faite en mémoire (bornes `Bounds::screen`), rien n'est écrit sur le disque.

use std::io::ErrorKind;

use askama::Template;
use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{CanExportPerson, can_export_person};
use domain::inbox::neutralize_bidi;
use domain::{ContactId, ConversationNumber};
use serde::Deserialize;
use store::contact_export::{self, Bounds, ExportError, ExportReauth, Gathered, Summary, Who};
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};
use tokio::sync::OwnedSemaphorePermit;

use crate::inbox::Nav;
use crate::login::refused;
use crate::reauth::presented;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

enum View {
    Ready(Summary),
    TooLarge,
    Erased,
}

#[derive(Template)]
#[template(path = "export_person.html")]
struct ExportPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    /// La demande d'où l'on vient (`WS-12`).
    number: String,
    view: View,
}

fn failure(error: &ExportError) -> StatusCode {
    tracing::error!(%error, "export d'une personne : erreur");
    StatusCode::INTERNAL_SERVER_ERROR
}

async fn gather(state: &AppState, cap: &CanExportPerson, number: ConversationNumber) -> Result<Gathered, ExportError> {
    let mut conn = state.pool.acquire().await?;
    let prefix = &state.settings.conversation_prefix;
    contact_export::gather(&mut conn, cap, &Who::Request(number), prefix, Bounds::screen()).await
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    Path(number): Path<String>,
) -> Response {
    let Ok(cap) = can_export_person(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let prefix = &state.settings.conversation_prefix;
    let Ok(number) = ConversationNumber::parse(&number, prefix) else { return StatusCode::NOT_FOUND.into_response() };
    let view = match gather(&state, &cap, number).await {
        Ok(gathered) => {
            let mut who = gathered.summary();
            who.name = who.name.map(|name| neutralize_bidi(&name)).filter(|name| !name.trim().is_empty());
            who.addresses = who.addresses.iter().map(|(address, sure)| (neutralize_bidi(address), *sure)).collect();
            View::Ready(who)
        }
        Err(ExportError::TooLarge) => View::TooLarge,
        Err(ExportError::Erased) => View::Erased,
        Err(ExportError::NotFound) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return failure(&error).into_response(),
    };
    let number = number.to_text(prefix);
    with_nav(&state, &headers, &principal, "", |tr, csrf_token, nav| {
        render(&ExportPage { tr, nav, csrf_token, purpose: "export_person", number, view })
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct ExportRequest {
    /// La fiche montrée par la page : si la demande a changé de personne depuis, rien n'est exporté.
    contact: String,
}

/// Le fichier et la place prise : la place est rendue quand la réponse est envoyée, ou que le client a coupé.
pub(crate) struct Download {
    file: Vec<u8>,
    _slot: OwnedSemaphorePermit,
}

impl Download {
    pub(crate) fn new(file: Vec<u8>, slot: OwnedSemaphorePermit) -> Self {
        Self { file, _slot: slot }
    }
}

impl AsRef<[u8]> for Download {
    fn as_ref(&self) -> &[u8] {
        &self.file
    }
}

/// Clé vérifiée, lecture, archive, puis clé consommée et audit. `None` : la demande est à une autre personne.
async fn prepare(
    state: &AppState,
    cap: &CanExportPerson,
    session: &SessionHash,
    token: &ReauthTokenHash,
    number: ConversationNumber,
    contact: ContactId,
) -> Result<Option<Vec<u8>>, ExportError> {
    let (reauth, now) = (ExportReauth { session, token }, state.clock.now());
    contact_export::check_key(&mut *state.pool.acquire().await?, cap, reauth, now).await?;
    let gathered = gather(state, cap, number).await?;
    if gathered.contact() != contact {
        return Ok(None);
    }
    let blobs = state.blobs.clone().ok_or(ExportError::Blob)?;
    let packed = tokio::task::spawn_blocking(move || gathered.pack(blobs.as_ref(), now))
        .await
        .map_err(|_| ExportError::Files(ErrorKind::Other))??;
    let (zip, done) = packed.release(&mut *state.pool.acquire().await?, cap, reauth, now).await?;
    tracing::info!(messages = done.messages, files = done.files, missing = done.missing, "contact exporté");
    Ok(Some(zip))
}

/// 200 : l'archive. 409 : la page ne dit plus vrai (autre personne, fiche effacée). 413 : trop gros pour l'écran. 423 : un
/// autre export est en cours.
pub(crate) async fn export(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Path(number): Path<String>,
    Json(req): Json<ExportRequest>,
) -> Response {
    let Ok(cap) = can_export_person(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let prefix = &state.settings.conversation_prefix;
    let Ok(number) = ConversationNumber::parse(&number, prefix) else { return StatusCode::NOT_FOUND.into_response() };
    let Ok(contact) = ContactId::parse(&req.contact) else { return StatusCode::UNPROCESSABLE_ENTITY.into_response() };
    let Some(token) = presented(&headers, ReauthPurpose::ExportPerson(contact)) else {
        return refused(&state, &headers);
    };
    let Ok(slot) = state.person_exports.clone().try_acquire_owned() else {
        return StatusCode::LOCKED.into_response();
    };
    // Une tâche à part : si le client coupe, la copie en cours finit et garde sa place jusque-là.
    let work = {
        let state = state.clone();
        async move {
            let zip = prepare(&state, &cap, &session, &token, number, contact).await?;
            Ok(zip.map(|zip| Download::new(zip, slot)))
        }
    };
    let done = tokio::spawn(work).await.unwrap_or(Err(ExportError::Files(ErrorKind::Other)));
    match done {
        Ok(Some(download)) => {
            let name = format!("attachment; filename=\"export-{}.zip\"", number.to_text(prefix));
            let body = Body::from(Bytes::from_owner(download));
            no_store(
                ([(CONTENT_TYPE, "application/zip".to_owned()), (CONTENT_DISPOSITION, name)], body).into_response(),
            )
        }
        Ok(None) | Err(ExportError::Erased) => StatusCode::CONFLICT.into_response(),
        Err(ExportError::Reauth) => refused(&state, &headers),
        Err(ExportError::TooLarge) => StatusCode::PAYLOAD_TOO_LARGE.into_response(),
        Err(ExportError::NotFound) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => failure(&error).into_response(),
    }
}
