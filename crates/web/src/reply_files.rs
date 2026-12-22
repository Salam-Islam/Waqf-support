//! Fichiers joints à une réponse (P1-T7d1, SPEC F-MAIL-OUT-7). Le script du champ envoie chaque fichier en corps brut
//! (`POST /c/WS-n/files/new`, `application/octet-stream`, nom en base64 dans `X-Waqf-File-Name`), sans formulaire
//! `multipart` (aucune dépendance de plus) ; la liste sous le champ se relit (`GET /c/WS-n/files`) et chaque fichier se
//! retire (`POST /c/WS-n/files/{id}/remove`). Réservé à qui peut répondre (`CanReply`), privé à son auteur. Le jeton
//! CSRF et l'origine sont vérifiés par la couche commune ; la session est vérifiée avant de lire le corps.

use askama::Template;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use data_encoding::BASE64;
use domain::attachment::{FileName, OutgoingError, SizeUnit, outgoing_kind, size_label};
use domain::authz::{CanReply, can_reply};
use domain::inbox::neutralize_bidi;
use domain::ports::{BlobError, BlobStore, RawSha256};
use domain::{ConversationId, ConversationNumber, limits};
use futures_util::StreamExt;
use store::conversation::RepoError;
use store::reply::find;
use store::reply_files::{self, Added, NewFile, Removed};

use crate::session::signed_in;
use crate::{AppState, i18n, no_store, render};

/// En-tête du nom de fichier, encodé en base64 (UTF-8) par le script.
const NAME_HEADER: &str = "x-waqf-file-name";

type Blobs = std::sync::Arc<dyn BlobStore + Send + Sync>;

/// Un fichier joint, sous le champ de réponse : nom (neutralisé), taille et bouton « Retirer ».
pub(crate) struct ReplyFileChip {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) size: u64,
    pub(crate) unit: &'static str,
}

impl ReplyFileChip {
    pub(crate) fn of(file: reply_files::ReplyFile) -> Self {
        let (size, unit) = size_label(file.size);
        Self {
            id: file.id,
            name: neutralize_bidi(&file.name),
            size,
            unit: match unit {
                SizeUnit::Bytes => "size-bytes",
                SizeUnit::Kib => "size-kib",
                SizeUnit::Mib => "size-mib",
            },
        }
    }
}

/// Les fichiers montrés sous le champ, au plus `REPLY_FILES_MAX`, et s'il y en a d'autres (P1-T7d2 : l'agent doit en
/// retirer avant d'envoyer).
pub(crate) fn chips(files: Vec<reply_files::ReplyFile>) -> (Vec<ReplyFileChip>, bool) {
    let more = files.len() > limits::REPLY_FILES_MAX;
    (files.into_iter().take(limits::REPLY_FILES_MAX).map(ReplyFileChip::of).collect(), more)
}

#[derive(Template)]
#[template(path = "reply_files.html")]
struct ReplyFilesFragment<'a> {
    tr: i18n::Tr<'a>,
    number: String,
    reply_files: Vec<ReplyFileChip>,
    reply_files_more: bool,
}

/// Panne du stockage ou de la base pendant un ajout ou un retrait.
#[derive(Debug, thiserror::Error)]
enum FileError {
    #[error(transparent)]
    Store(#[from] RepoError),
    #[error(transparent)]
    Blob(#[from] BlobError),
}

/// Agent connecté, autorisé à répondre, et la demande : sinon le statut du refus.
async fn allowed(
    state: &AppState,
    headers: &HeaderMap,
    number: &str,
) -> Result<(CanReply, ConversationNumber, ConversationId), StatusCode> {
    let Ok(number) = ConversationNumber::parse(number, &state.settings.conversation_prefix) else {
        return Err(StatusCode::NOT_FOUND);
    };
    let principal = match signed_in(state, headers).await {
        Ok(Some((_, principal))) => principal,
        Ok(None) => return Err(StatusCode::UNAUTHORIZED),
        Err(error) => {
            tracing::error!(%error, "fichiers joints : session illisible");
            return Err(StatusCode::INTERNAL_SERVER_ERROR);
        }
    };
    let Ok(cap) = can_reply(&principal) else { return Err(StatusCode::FORBIDDEN) };
    match find(&state.pool, number).await {
        Ok(Some(id)) => Ok((cap, number, id)),
        Ok(None) => Err(StatusCode::NOT_FOUND),
        Err(error) => {
            tracing::error!(%error, "fichiers joints : demande illisible");
            Err(StatusCode::INTERNAL_SERVER_ERROR)
        }
    }
}

/// Nom annoncé par le script : absent (nom par défaut), ou base64 d'un texte UTF-8 de taille bornée ; sinon refus.
fn announced_name(headers: &HeaderMap) -> Result<Option<String>, ()> {
    let Some(value) = headers.get(NAME_HEADER) else { return Ok(None) };
    if value.len() > limits::REPLY_FILE_NAME_HEADER_MAX_BYTES {
        return Err(());
    }
    let bytes = BASE64.decode(value.as_bytes()).map_err(drop)?;
    String::from_utf8(bytes).map(Some).map_err(drop)
}

/// La liste rendue (fragment `#reply-files`), en `no-store`.
async fn listed(
    state: &AppState,
    headers: &HeaderMap,
    cap: &CanReply,
    number: ConversationNumber,
    id: ConversationId,
) -> Response {
    let files = async {
        let mut conn = state.pool.acquire().await.map_err(RepoError::from)?;
        reply_files::list(&mut conn, cap, id).await
    };
    match files.await {
        Ok(files) => {
            let (reply_files, reply_files_more) = chips(files);
            no_store(render(&ReplyFilesFragment {
                tr: state.i18n.negotiate(headers),
                number: number.to_text(&state.settings.conversation_prefix),
                reply_files,
                reply_files_more,
            }))
        }
        Err(error) => {
            tracing::error!(%error, "fichiers joints : liste illisible");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

async fn put(blobs: Blobs, content: Vec<u8>, sha: RawSha256) -> Result<(), FileError> {
    let stored =
        tokio::task::spawn_blocking(move || blobs.put(&content)).await.unwrap_or(Err(BlobError::Unavailable))?;
    if stored != sha {
        return Err(BlobError::Corrupted.into());
    }
    Ok(())
}

async fn delete(blobs: Blobs, sha: RawSha256) -> Result<(), FileError> {
    Ok(tokio::task::spawn_blocking(move || blobs.delete(sha)).await.unwrap_or(Err(BlobError::Unavailable))?)
}

/// Le corps du fichier, borné en taille (413) et en temps (408) : `REPLY_FILE_STALL_MAX` entre deux morceaux et
/// `REPLY_FILE_UPLOAD_MAX` en tout, pour qu'une connexion figée rende sa place. Une lecture coupée donne 400.
async fn received(body: Body) -> Result<Vec<u8>, StatusCode> {
    let end = tokio::time::Instant::now() + limits::REPLY_FILE_UPLOAD_MAX;
    let mut parts = body.into_data_stream();
    let mut content = Vec::new();
    loop {
        let next = tokio::time::timeout(limits::REPLY_FILE_STALL_MAX, parts.next());
        let Ok(Ok(part)) = tokio::time::timeout_at(end, next).await else { return Err(StatusCode::REQUEST_TIMEOUT) };
        let Some(part) = part else { return Ok(content) };
        let part = part.map_err(|_| StatusCode::BAD_REQUEST)?;
        if content.len().saturating_add(part.len()) > limits::REPLY_FILE_MAX_BYTES {
            return Err(StatusCode::PAYLOAD_TOO_LARGE);
        }
        content.extend_from_slice(&part);
    }
}

/// `204` quand le fichier est joint : le script relit alors la liste. Refus : `400` (vide, nom illisible), `409` (trop
/// de fichiers ou trop lourd en tout), `408` (envoi figé ou sans fin), `413` (fichier trop lourd), `415` (format hors liste), `429` (trop d'envois en
/// même temps sur le serveur), `503` (sans stockage).
pub(crate) async fn upload(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(number): Path<String>,
    body: Body,
) -> Response {
    let (cap, _, id) = match allowed(&state, &headers, &number).await {
        Ok(found) => found,
        Err(refused) => return refused.into_response(),
    };
    let Some(blobs) = state.blobs.clone() else { return StatusCode::SERVICE_UNAVAILABLE.into_response() };
    let Ok(name) = announced_name(&headers) else { return StatusCode::BAD_REQUEST.into_response() };
    // Gardé jusqu'à la fin de l'envoi : au plus `REPLY_FILE_UPLOADS_MAX` corps en mémoire et connexions prises.
    let Ok(_slot) = state.uploads.try_acquire() else { return StatusCode::TOO_MANY_REQUESTS.into_response() };
    let content = match received(body).await {
        Ok(content) => content,
        Err(refused) => return refused.into_response(),
    };
    let kind = match outgoing_kind(&content) {
        Ok(kind) => kind,
        Err(OutgoingError::Empty) => return StatusCode::BAD_REQUEST.into_response(),
        Err(OutgoingError::TooLarge) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
        Err(OutgoingError::Refused) => return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response(),
    };
    let name = FileName::clean(name.as_deref(), kind);
    let sha = store::blobs::sha256(&content);
    let size = u64::try_from(content.len()).unwrap_or(u64::MAX);
    let file = NewFile { sha, name: &name, kind, size };
    match reply_files::add(&state.pool, &cap, id, file, state.clock.now(), async || put(blobs, content, sha).await)
        .await
    {
        Ok(Added::Added { .. }) => no_store(StatusCode::NO_CONTENT.into_response()),
        Ok(Added::TooMany | Added::TooLarge) => StatusCode::CONFLICT.into_response(),
        Err(FileError::Store(RepoError::NotFound)) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "fichier non joint");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// La liste des fichiers joints par l'agent, relue par le script après un envoi.
pub(crate) async fn list(State(state): State<AppState>, headers: HeaderMap, Path(number): Path<String>) -> Response {
    match allowed(&state, &headers, &number).await {
        Ok((cap, number, id)) => listed(&state, &headers, &cap, number, id).await,
        Err(refused) => refused.into_response(),
    }
}

/// Retire un fichier de l'agent et rend la liste ; `404` si ce fichier n'est pas le sien sur cette demande.
pub(crate) async fn remove(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((number, file)): Path<(String, String)>,
) -> Response {
    let (cap, number, id) = match allowed(&state, &headers, &number).await {
        Ok(found) => found,
        Err(refused) => return refused.into_response(),
    };
    let Some(blobs) = state.blobs.clone() else { return StatusCode::SERVICE_UNAVAILABLE.into_response() };
    match reply_files::remove(&state.pool, &cap, id, &file, async |sha| delete(blobs, sha).await).await {
        Ok(Removed::Removed) => listed(&state, &headers, &cap, number, id).await,
        Ok(Removed::Missing) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "fichier joint non retiré");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
