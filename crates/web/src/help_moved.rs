//! Anciennes adresses du centre d'aide (P4-T3b, SPEC F-HC-4) : une page introuvable dont l'adresse est celle d'un article
//! repris d'un ancien outil mène, par une 301, à cet article s'il est en ligne. Sinon, la même 404 que partout.

use axum::extract::{Request, State};
use axum::http::header::LOCATION;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use domain::old_path::OldPath;
use store::help_public as shelf;

use crate::help_media::{Peer, robots};
use crate::help_public::refused;
use crate::{AppState, HelpCenter, no_store};

/// Autour d'une page publique, qui a déjà compté la requête dans la limite par IP.
pub(crate) async fn or_moved(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let old = OldPath::parse(request.uri().path());
    let response = next.run(request).await;
    match old {
        Ok(old) if response.status() == StatusCode::NOT_FOUND => moved(&state, old).await.unwrap_or(response),
        _ => response,
    }
}

/// Toute adresse qu'aucune route ne connaît.
pub(crate) async fn unknown(
    State(state): State<AppState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    peer: Peer,
) -> Response {
    let missing = StatusCode::NOT_FOUND.into_response();
    let old = OldPath::parse(uri.path()).ok().filter(|_| method == Method::GET || method == Method::HEAD);
    let Some(old) = old.filter(|_| state.help_center() != HelpCenter::Off) else { return missing };
    match state.help.pages.hit(&state, &headers, peer) {
        Ok(_) => moved(&state, old).await.unwrap_or(missing),
        Err(status) => refused(state.i18n.of_address(""), status),
    }
}

/// `None` : aucun article en ligne n'a eu cette adresse.
async fn moved(state: &AppState, old: OldPath) -> Option<Response> {
    if state.help_center() == HelpCenter::Off {
        return None;
    }
    let now = state.clock.now();
    let found = state.help.read(&state.pool, move |conn| Box::pin(async move { shelf::moved(conn, &old, now).await }));
    let response = match found.await {
        Ok(None) => return None,
        // Relue à chaque fois : un article dépublié ne laisse pas de redirection dans les navigateurs.
        Ok(Some(to)) => {
            no_store((StatusCode::MOVED_PERMANENTLY, [(LOCATION, HeaderValue::try_from(to).ok()?)]).into_response())
        }
        Err(status) => refused(state.i18n.of_address(""), status),
    };
    Some(robots(state.help_center(), response))
}
