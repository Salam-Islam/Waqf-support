//! Le logo de l'organisation (P2-T35b, SPEC F-ADMIN-3, D17). Envoyé depuis « Organisation », en corps brut comme une image d'article
//! (`help_images`) ; montré à qui l'a envoyé, puis choisi. En service, il se lit sans session à `/logo/{version}`.

use axum::body::{Body, Bytes};
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::ArticleImageId;
use domain::article_image::{ArticleImageFile, ImageFileError};
use domain::authz::can_change_settings;
use store::articles::ArticlesError;
use store::service_settings::logo::{Candidate, add_logo, logo_candidate, logo_png, save_logo};

use crate::admin_organisation::{Part, outcome};
use crate::admin_settings::{field, internal};
use crate::help_media::{Peer, come_back, noindex, picture, public_png};
use crate::reply_files::received;
use crate::session::{Background, Signed};
use crate::{AppState, no_store};

/// `POST /admin/organisation/logo/new` : `201` et l'identifiant du fichier rangé. Mêmes refus que `help_images::upload`.
pub(crate) async fn upload(State(state): State<AppState>, Signed { principal, .. }: Signed, body: Body) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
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
        add_logo(&mut conn, &cap, &file, state.clock.now()).await
    };
    match added.await {
        Ok(id) => no_store((StatusCode::CREATED, id.as_uuid().to_string()).into_response()),
        Err(ArticlesError::TooMany) => StatusCode::CONFLICT.into_response(),
        // La raison, pour le script de la page.
        Err(ArticlesError::TooManyOwn) => (StatusCode::CONFLICT, "person").into_response(),
        Err(ArticlesError::Busy) => StatusCode::TOO_MANY_REQUESTS.into_response(),
        Err(error) => internal(&error),
    }
}

/// `GET /admin/organisation/logo/{id}`, que la page demande d'elle-même : `202` tant que la copie n'est pas prête, `422` et la
/// raison d'un refus, sinon la copie. `404` pour l'envoi d'une autre personne.
pub(crate) async fn candidate(
    State(state): State<AppState>,
    Background(Signed { principal, .. }): Background,
    Path(id): Path<String>,
) -> Response {
    let (Ok(cap), Ok(id)) = (can_change_settings(&principal), ArticleImageId::parse(&id)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match logo_candidate(&state.pool, &cap, id).await {
        Ok(Some(Candidate::Pending)) => no_store(StatusCode::ACCEPTED.into_response()),
        Ok(Some(Candidate::Refused(why))) => no_store((StatusCode::UNPROCESSABLE_ENTITY, why.as_str()).into_response()),
        Ok(Some(Candidate::Ready(png))) => {
            no_store(picture(png, ()).unwrap_or_else(|| StatusCode::INTERNAL_SERVER_ERROR.into_response()))
        }
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => internal(&error),
    }
}

/// `POST /admin/organisation/logo` : choisit l'envoi `logo`, ou retire le logo (`remove`).
pub(crate) async fn save(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let seen = field(&form, "logo_version").parse().unwrap_or(-1);
    let new = if field(&form, "remove").is_empty() {
        match ArticleImageId::parse(&field(&form, "logo")) {
            Ok(id) => Some(id),
            Err(_) => return StatusCode::BAD_REQUEST.into_response(),
        }
    } else {
        None
    };
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        save_logo(&mut conn, &cap, &state.service, new, seen).await
    };
    outcome(&state, &headers, &principal, Part::Logo, saved.await).await
}

/// `GET /logo/{version}` : le logo en service, pour tous. Une autre version n'existe pas.
pub(crate) async fn public(
    State(state): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    path: Result<Path<String>, PathRejection>,
) -> Response {
    let shown = state.service.logo();
    let Some(version) = shown.filter(|version| path.is_ok_and(|Path(asked)| asked == version.to_string())) else {
        return no_store(StatusCode::NOT_FOUND.into_response());
    };
    let tag = format!("\"logo-{version}\"");
    let read =
        public_png(&state, &headers, peer, &tag, move |conn| Box::pin(async move { logo_png(conn, version).await }));
    match read.await {
        Ok(Some(res)) => noindex(res),
        Ok(None) => no_store(StatusCode::NOT_FOUND.into_response()),
        Err(status) => come_back(no_store(status.into_response())),
    }
}
