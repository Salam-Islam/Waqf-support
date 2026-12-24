//! « Réessayer cette adresse » depuis la fiche contact d'une demande (P2-T27) : deux champs, `email` et `since` (l'échec
//! que montre la page). Il faut pouvoir répondre (`can_reply`), sinon 403. Un échec qui n'est plus là est refusé (409).

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::ConversationNumber;
use domain::authz::can_reply;
use store::conversation::{PgRepo, RepoError};
use store::reply::find;

use crate::inbox::{around, conversation_refresh};
use crate::session::Signed;
use crate::{AppState, no_store};

/// Les champs `email` et `since`, chacun une fois, et rien d'autre.
fn fields(form: &[u8]) -> Option<(String, i64)> {
    // Trois paires lues au plus : deux sont attendues.
    let pairs: Vec<_> = url::form_urlencoded::parse(form).take(3).collect();
    let [_, _] = pairs.as_slice() else { return None };
    let one = |name: &str| pairs.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_ref());
    Some((one("email")?.to_owned(), one("since")?.parse().ok()?))
}

pub(crate) async fn retry(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    Path(number): Path<String>,
    form: Bytes,
) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let Ok(number) = ConversationNumber::parse(&number, prefix) else { return StatusCode::NOT_FOUND.into_response() };
    let Ok(cap) = can_reply(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let Some((email, since)) = fields(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let done = async {
        let Some(id) = find(&state.pool, number).await? else { return Ok(None) };
        let Some(conversation) = PgRepo::new(state.pool.clone()).load(id).await? else { return Ok(None) };
        let lifted = store::bouncing::retry(&state.pool, cap, &id.to_string(), &email, since).await?;
        Ok::<_, RepoError>(Some(lifted.then(|| conversation.version())))
    };
    match done.await {
        // La page est relue sans rechargement (P1-T20c) : le brouillon de réponse reste dans son champ.
        Ok(Some(Some(version))) => match conversation_refresh(&headers, &number.to_text(prefix)) {
            Some(to) => no_store(([("HX-Location", to)], [around(version, version)]).into_response()),
            None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        },
        Ok(Some(None)) => {
            let text = state.i18n.negotiate(&headers).msg("address-retry-stale");
            no_store((StatusCode::CONFLICT, text).into_response())
        }
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "adresse : écriture refusée par la base");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
