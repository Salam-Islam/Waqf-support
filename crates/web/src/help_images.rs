//! Images envoyées depuis l'éditeur d'un article ou du bot (P4-T1f3b, P5-T15f, SPEC F-KB-1 et F-BOT-15) : `POST /kb/images` range l'image et rend son
//! adresse, `GET /kb/images/{id}` dit où en est sa copie. Réservé à qui écrit le centre d'aide (D13) ou le bot (D10), session vérifiée avant de lire le
//! corps. Corps brut, sans formulaire `multipart` : le script n'envoie ni le nom du fichier ni son type, jugé ici par les
//! octets. Le texte de remplacement ne vient pas ici non plus : il vit dans le Markdown de l'article, ou dans le bloc du bot.

use axum::body::Body;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use domain::ArticleImageId;
use domain::article_image::{ArticleImageFile, ImageFileError, address};
use domain::authz::{CanAddImages, can_add_images};
use store::article_images::{self, ImageState};
use store::articles::ArticlesError;

use crate::help_center::internal;
use crate::reply_files::received;
use crate::session::{Background, Signed};
use crate::{AppState, no_store};

/// Droit d'envoyer une image (D13 ou D10) ; 404 sans lui.
pub(crate) struct Sender(CanAddImages);

impl FromRequestParts<AppState> for Sender {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let Signed { principal, .. } = Signed::from_request_parts(parts, state).await?;
        can_add_images(&principal).map(Self).map_err(|_| StatusCode::NOT_FOUND.into_response())
    }
}

/// Le même droit, pour une lecture que la page fait seule : elle ne repousse pas la fin de session.
pub(crate) struct BackgroundSender(CanAddImages);

impl FromRequestParts<AppState> for BackgroundSender {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let Background(Signed { principal, .. }) = Background::from_request_parts(parts, state).await?;
        can_add_images(&principal).map(Self).map_err(|_| StatusCode::NOT_FOUND.into_response())
    }
}

/// `201` et l'adresse de l'image (`/media/{id}`), à citer dans le texte. Refus : `408` (envoi figé), `409` (trop d'images
/// gardées ; corps `person` : par cette personne), `413` (trop lourde), `415` (pas une image), `429` (trop d'envois à la fois, ou base occupée : à refaire).
pub(crate) async fn upload(State(state): State<AppState>, Sender(cap): Sender, body: Body) -> Response {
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
        article_images::add(&mut conn, &cap, &file, state.clock.now()).await
    };
    match added.await {
        Ok(id) => no_store((StatusCode::CREATED, address(id)).into_response()),
        Err(ArticlesError::TooMany) => StatusCode::CONFLICT.into_response(),
        // La raison, pour le script de la page.
        Err(ArticlesError::TooManyOwn) => (StatusCode::CONFLICT, "person").into_response(),
        Err(ArticlesError::Busy) => StatusCode::TOO_MANY_REQUESTS.into_response(),
        Err(error) => internal(&error),
    }
}

/// `pending`, `ready`, ou la raison du refus (`too_heavy`, `unreadable`) ; 404 si l'image n'existe pas ou plus. La page le
/// demande d'elle-même : ce n'est pas une activité de la personne.
pub(crate) async fn progress(
    State(state): State<AppState>,
    BackgroundSender(cap): BackgroundSender,
    Path(id): Path<String>,
) -> Response {
    let Ok(id) = ArticleImageId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let read = async {
        let mut conn = state.pool.acquire().await?;
        article_images::state(&mut conn, &cap, id).await
    };
    match read.await {
        Ok(Some(ImageState::Pending)) => no_store("pending".into_response()),
        Ok(Some(ImageState::Ready { .. })) => no_store("ready".into_response()),
        Ok(Some(ImageState::Refused(refusal))) => no_store(refusal.as_str().into_response()),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => internal(&error),
    }
}
