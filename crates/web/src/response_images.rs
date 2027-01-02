//! Captures d'écran d'une réponse type (P1-T21f6, SPEC F-MACRO-7). Envoyées depuis la page de la réponse en corps brut, comme le
//! logo (`logo`), puis attachées une fois leur copie prête (`response_manage`). À l'insertion de la réponse dans une
//! demande, le script du champ les joint une à une à la réponse de l'agent, comme ses propres fichiers (`reply_files`).

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use domain::article_image::{ArticleImageFile, ImageFileError};
use domain::attachment::{FileKind, FileName};
use domain::{ArticleImageId, ResponseId};
use store::articles::ArticlesError;
use store::conversation::RepoError;
use store::reply_files::{self, Added, NewFile};
use store::response_images::{self, ImagesError, Sent};
use store::responses::{self, ResponseState, ResponsesError};

use crate::help_media::{picture, place};
use crate::reply_files::{FileError, allowed, put, received};
use crate::responses_page::{Rights, internal};
use crate::{AppState, no_store};

/// `POST /responses/{id}/images/new` : `201` et l'identifiant de l'image rangée. Mêmes refus que `help_images::upload`.
pub(crate) async fn upload(
    State(state): State<AppState>,
    rights: Rights,
    Path(id): Path<String>,
    body: Body,
) -> Response {
    let Ok(id) = ResponseId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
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
        response_images::add(&mut conn, rights.editor(), id, &file, state.clock.now()).await
    };
    let refused = match added.await {
        Ok(image) => return no_store((StatusCode::CREATED, image.as_uuid().to_string()).into_response()),
        Err(ImagesError::Response(ResponsesError::Denied)) => StatusCode::FORBIDDEN,
        Err(ImagesError::Response(ResponsesError::UnknownResponse)) => StatusCode::NOT_FOUND,
        Err(ImagesError::Response(ResponsesError::Busy) | ImagesError::Library(ArticlesError::Busy)) => {
            StatusCode::TOO_MANY_REQUESTS
        }
        // La raison, pour le script de la page (`waqf-image.js`) ; sans elle, c'est la bibliothèque qui est pleine.
        Err(ImagesError::TooMany) => return (StatusCode::CONFLICT, "many").into_response(),
        Err(ImagesError::Library(ArticlesError::TooManyOwn)) => {
            return (StatusCode::CONFLICT, "person").into_response();
        }
        Err(ImagesError::Response(ResponsesError::Archived)) => {
            return (StatusCode::CONFLICT, "archived").into_response();
        }
        Err(ImagesError::Library(ArticlesError::TooMany)) => StatusCode::CONFLICT,
        Err(error) => return internal(&error),
    };
    refused.into_response()
}

/// `GET /responses/{id}/images/{image}` : la copie d'une capture attachée, pour qui lit les réponses types. Pas encore attachée,
/// son état, pour qui l'a envoyée : `200` prête, `202` en préparation, `422` et la raison d'un refus.
pub(crate) async fn show(
    State(state): State<AppState>,
    rights: Rights,
    Path((id, image)): Path<(String, String)>,
) -> Response {
    let (Ok(id), Ok(image)) = (ResponseId::parse(&id), ArticleImageId::parse(&image)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Peu d'images en mémoire à la fois, comme celles des brouillons du centre d'aide.
    let place = match place(&state.help.drafts).await {
        Ok(place) => place,
        Err(full) => return full.into_response(),
    };
    let read = async {
        let mut conn = state.pool.acquire().await?;
        Ok(match response_images::read(&mut conn, id, image).await? {
            Some((_, png)) => Ok(png),
            None => Err(response_images::sent(&mut conn, rights.editor(), image).await?),
        })
    };
    let res = match read.await {
        Ok(Ok(png)) => picture(png, place).unwrap_or_else(|| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
        Ok(Err(Some(Sent::Ready))) => StatusCode::OK.into_response(),
        Ok(Err(Some(Sent::Pending))) => StatusCode::ACCEPTED.into_response(),
        Ok(Err(Some(Sent::Refused(why)))) => (StatusCode::UNPROCESSABLE_ENTITY, why.as_str()).into_response(),
        Ok(Err(None)) => StatusCode::NOT_FOUND.into_response(),
        Err::<_, ResponsesError>(error) => return internal(&error),
    };
    no_store(res)
}

/// `POST /c/{number}/responses/{id}/images/{image}` : joint la capture à la réponse que l'agent écrit. `201` et l'identifiant du
/// fichier joint ; `204` si ce contenu y était déjà. `404` : réponse pas en service ou capture retirée ; `409` : trop
/// de fichiers ou trop lourd en tout ; `503` : sans stockage, ou trop d'images lues à la fois.
pub(crate) async fn join(
    State(state): State<AppState>,
    rights: Rights,
    Path((number, id, image)): Path<(String, String, String)>,
) -> Response {
    let (Ok(id), Ok(image)) = (ResponseId::parse(&id), ArticleImageId::parse(&image)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (cap, _, conversation) = match allowed(&state, &rights.principal, &number).await {
        Ok(found) => found,
        Err(refused) => return refused.into_response(),
    };
    let Some(blobs) = state.blobs.clone() else { return StatusCode::SERVICE_UNAVAILABLE.into_response() };
    let _place = match place(&state.help.drafts).await {
        Ok(place) => place,
        Err(full) => return full.into_response(),
    };
    let read = async {
        let mut conn = state.pool.acquire().await?;
        // Même règle que l'insertion du texte (F-MACRO-4).
        let (response, _) = responses::macro_of(&mut conn, id, &state.settings.allowed_links).await?;
        if response.state != ResponseState::Active {
            return Ok(None);
        }
        response_images::read(&mut conn, id, image).await
    };
    let (name, png) = match read.await {
        Ok(Some(found)) => found,
        Ok(None) | Err(ResponsesError::UnknownResponse) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return internal(&error),
    };
    let name = FileName::clean(Some(&name), FileKind::Png);
    let sha = store::blobs::sha256(&png);
    let size = u64::try_from(png.len()).unwrap_or(u64::MAX);
    let file = NewFile { sha, name: &name, kind: FileKind::Png, size };
    let stored = async || put(blobs, png, sha).await;
    match reply_files::add_once(&state.pool, &cap, conversation, file, state.clock.now(), stored).await {
        Ok(Added::Added { id }) => no_store((StatusCode::CREATED, id).into_response()),
        Ok(Added::Already) => no_store(StatusCode::NO_CONTENT.into_response()),
        Ok(Added::TooMany | Added::TooLarge) => StatusCode::CONFLICT.into_response(),
        Err(FileError::Store(RepoError::NotFound)) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => internal(&error),
    }
}
