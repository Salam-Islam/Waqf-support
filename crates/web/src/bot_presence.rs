//! Présence dans l'éditeur du bot (P5-T12b, BOT §17) : `POST /bot/presence`, le battement qu'envoie seule la page de qui modifie le bot
//! (`waqf-collegues.js`), avec le parcours, le bloc ouvert et s'il est modifié. La réponse nomme les autres personnes et porte
//! l'empreinte du bot en préparation : une page qui en montre une autre se relit. Rien n'est journalisé ni audité.

use askama::Template;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{CanEditBot, can_edit_bot};
use domain::bot::graph::{BlockId, FlowId};
use domain::inbox::neutralize_bidi;
use domain::presence::PresenceKind;
use store::bot::BotStoreError;
use store::bot_presence::{self, Present, Spot};

use crate::session::{Background, Signed};
use crate::{AppState, i18n, no_store, render};

/// `flow`, `block` (vide : aucun bloc ouvert), `kind` et `moved` (`1` : autre endroit qu'au battement d'avant de cette page), chacun une
/// fois, et rien d'autre.
fn spot(form: &[u8]) -> Option<(Spot, bool)> {
    let pairs: Vec<_> = url::form_urlencoded::parse(form).take(5).collect();
    let [(a, flow), (b, block), (c, kind), (d, moved)] = pairs.as_slice() else { return None };
    if (a.as_ref(), b.as_ref(), c.as_ref(), d.as_ref()) != ("flow", "block", "kind", "moved") {
        return None;
    }
    let moved = match moved.as_ref() {
        "1" => true,
        "0" => false,
        _ => return None,
    };
    let block = match block.as_ref() {
        "" => None,
        id => Some(BlockId::new(id.parse().ok()?).ok()?),
    };
    Some((Spot { flow: FlowId::new(flow.parse().ok()?).ok()?, block, kind: PresenceKind::parse(kind)? }, moved))
}

#[derive(Template)]
#[template(path = "bot_presence.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    stamp: String,
    present: Vec<Present>,
}

async fn seen(
    state: &AppState,
    editor: &CanEditBot,
    at: (Spot, bool),
) -> Result<(String, Vec<Present>), BotStoreError> {
    let mut conn = state.pool.acquire().await?;
    let present = bot_presence::beat(&mut conn, editor, at, state.clock.now()).await?;
    Ok((bot_presence::stamp(&mut conn).await?, present))
}

pub(crate) async fn beat(
    State(state): State<AppState>,
    Background(Signed { principal, .. }): Background,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(editor) = can_edit_bot(&principal) else { return no_store(StatusCode::FORBIDDEN.into_response()) };
    let Some(at) = spot(&form) else { return no_store(StatusCode::BAD_REQUEST.into_response()) };
    match seen(&state, &editor, at).await {
        Ok((stamp, mut present)) => {
            for other in &mut present {
                other.name = neutralize_bidi(&other.name);
            }
            no_store(render(&Page { tr: state.i18n.negotiate(&headers), stamp, present }))
        }
        Err(error) => {
            tracing::error!(%error, "présence dans l'éditeur du bot non enregistrée");
            no_store(StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
    }
}
