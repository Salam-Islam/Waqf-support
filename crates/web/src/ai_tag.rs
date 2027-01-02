//! Étiquette proposée par l'IA à l'arrivée (P6-T4a), dans le panneau de la demande : un agent l'ajoute par le geste habituel
//! (`triage::tag`), ou l'écarte ici pour toute l'équipe. L'IA n'en pose aucune.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::ai_use::AiUse;
use domain::authz::can_assign;
use domain::{ConversationId, ConversationNumber, TagId};
use sqlx::PgConnection;
use store::conversation::RepoError;
use store::reply::find;
use store::{ai_tags, service_settings};

use crate::inbox::conversation_refresh;
use crate::session::Signed;
use crate::{AppState, no_store};

/// L'étiquette proposée ; `None` aussi si l'agent ne classe pas, si la fonction est éteinte, ou si la lecture échoue : la demande
/// s'ouvre quand même.
pub(crate) async fn proposed(
    state: &AppState,
    conn: &mut PgConnection,
    principal: &domain::authz::Principal,
    conversation: &str,
) -> Option<TagId> {
    let cap = can_assign(principal).ok()?;
    state.ai.as_ref()?;
    let read = async {
        if !service_settings::ai_drafts(conn).await?.0.runs(AiUse::Tags) {
            return Ok(None);
        }
        let conversation = ConversationId::parse(conversation).map_err(|_| RepoError::Corrupt)?;
        ai_tags::proposed(conn, &cap, conversation).await
    };
    read.await.unwrap_or_else(|error| {
        tracing::error!(%error, "conversation : étiquette proposée illisible");
        None
    })
}

/// Le seul champ attendu, `value` : l'étiquette que l'agent a sous les yeux.
fn shown(form: &[u8]) -> Option<TagId> {
    let mut fields = url::form_urlencoded::parse(form);
    let (key, tag) = fields.next()?;
    TagId::parse(&tag).ok().filter(|_| key == "value" && fields.next().is_none())
}

/// Écarte la proposition affichée ; la page relue ne la montre plus.
pub(crate) async fn dismiss(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    Path(number): Path<String>,
    form: Bytes,
) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let Ok(number) = ConversationNumber::parse(&number, prefix) else { return StatusCode::NOT_FOUND.into_response() };
    let Ok(cap) = can_assign(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let Some(tag) = shown(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let done = async {
        let id = find(&state.pool, number).await?.ok_or(RepoError::NotFound)?;
        ai_tags::dismiss(&mut *state.pool.acquire().await?, &cap, id, tag, state.clock.now()).await
    };
    match done.await {
        Ok(true) => match conversation_refresh(&headers, &number.to_text(prefix)) {
            Some(to) => no_store([("HX-Location", to)].into_response()),
            None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        },
        // Un collègue l'a écartée, ou elle est oubliée depuis l'ouverture de la page.
        Ok(false) => {
            no_store((StatusCode::CONFLICT, state.i18n.negotiate(&headers).msg("ai-tag-gone")).into_response())
        }
        Err(RepoError::NotFound) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "étiquette proposée non écartée");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
