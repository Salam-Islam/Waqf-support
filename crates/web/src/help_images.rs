//! Images envoyées depuis l'éditeur d'un article (P4-T1f3b, SPEC F-KB-1) : `POST /kb/images` range l'image et rend son
//! adresse, `GET /kb/images/{id}` dit où en est sa copie. Réservé comme l'éditeur (D13), session vérifiée avant de lire le
//! corps. Corps brut, sans formulaire `multipart` : le script n'envoie ni le nom du fichier ni son type, jugé ici par les
//! octets. Le texte de remplacement ne vient pas ici non plus : il vit dans le Markdown de l'article.

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use domain::ArticleImageId;
use domain::article_image::{ArticleImageFile, ImageFileError, address};
use store::article_images::{self, ImageState};
use store::articles::ArticlesError;

use crate::help_center::{BackgroundEditor, Editor, internal};
use crate::reply_files::received;
use crate::{AppState, no_store};

/// `201` et l'adresse de l'image (`/media/{id}`), à citer dans le texte. Refus : `408` (envoi figé), `409` (trop d'images
/// gardées), `413` (trop lourde), `415` (pas une image), `429` (trop d'envois à la fois, ou base occupée : à refaire).
pub(crate) async fn upload(State(state): State<AppState>, editor: Editor, body: Body) -> Response {
    // Mêmes places que les fichiers d'une réponse : la mémoire que prennent les envois a une seule borne.
    let Ok(_slot) = state.uploads.try_acquire() else { return StatusCode::TOO_MANY_REQUESTS.into_response() };
    let content = match received(body).await {
        Ok(content) => content,
        Err(refused) => return refused.into_response(),
    };
    let file = match ArticleImageFile::parse(content) {
        Ok(file) => file,
        Err(ImageFileError::TooLarge) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
        Err(ImageFileError::Format) => return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response(),
    };
    let added = async {
        let mut conn = state.pool.acquire().await?;
        article_images::add(&mut conn, &editor.edit, &file, state.clock.now()).await
    };
    match added.await {
        Ok(id) => no_store((StatusCode::CREATED, address(id)).into_response()),
        Err(ArticlesError::TooMany) => StatusCode::CONFLICT.into_response(),
        Err(ArticlesError::Busy) => StatusCode::TOO_MANY_REQUESTS.into_response(),
        Err(error) => internal(&error),
    }
}

/// `pending`, `ready`, ou la raison du refus (`too_heavy`, `unreadable`) ; 404 si l'image n'existe pas ou plus. La page le
/// demande d'elle-même : ce n'est pas une activité de la personne.
pub(crate) async fn progress(
    State(state): State<AppState>,
    BackgroundEditor(edit): BackgroundEditor,
    Path(id): Path<String>,
) -> Response {
    let Ok(id) = ArticleImageId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let read = async {
        let mut conn = state.pool.acquire().await?;
        article_images::state(&mut conn, &edit, id).await
    };
    match read.await {
        Ok(Some(ImageState::Pending)) => no_store("pending".into_response()),
        Ok(Some(ImageState::Ready { .. })) => no_store("ready".into_response()),
        Ok(Some(ImageState::Refused(refusal))) => no_store(refusal.as_str().into_response()),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => internal(&error),
    }
}
