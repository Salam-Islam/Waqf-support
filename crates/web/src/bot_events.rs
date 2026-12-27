//! Chiffres anonymes du bot (P5-T8a, F-BOT-10, BOT §11) : `POST /w/v1/bot/events`, envoyé par la page du bot (`waqf-parcours.js`) quand
//! le visiteur la quitte. Ni cookie ni session ; l'IP ne sert qu'à la limite, en mémoire. La réponse est toujours la même : elle ne dit
//! ni ce qui a compté, ni pourquoi. Rien de ce qui est reçu ne va au journal.

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::extract::State;
use axum::http::header::ORIGIN;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::bot::count::Batch;
use domain::limits;
use serde::Deserialize;
use store::bot_stats;

use crate::contact_form::Peer;
use crate::help_media::place;
use crate::{AppState, no_store};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sent {
    version: String,
    lang: String,
    channel: String,
    events: Vec<String>,
}

pub(crate) async fn count(State(state): State<AppState>, peer: Peer, headers: HeaderMap, body: Body) -> Response {
    if state.contact_form.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    // Refus, délai et panne se taisent : le visiteur est déjà parti.
    let _ = tokio::time::timeout(limits::WIDGET_REQUEST_TIMEOUT, counted(&state, peer, &headers, body)).await;
    no_store(StatusCode::NO_CONTENT.into_response())
}

/// `None` : rien n'a été compté.
async fn counted(state: &AppState, peer: Peer, headers: &HeaderMap, body: Body) -> Option<()> {
    let desk = state.contact_form.as_ref()?;
    // Le bot d'exemple et la démonstration ne comptent rien.
    state.bot.as_ref().filter(|source| source.is_live())?;
    headers.get(ORIGIN).filter(|from| *from == state.settings.public_origin.as_str())?;
    desk.counting(state, headers, peer).ok()?;
    let body = to_bytes(body, limits::BOT_EVENTS_MAX_BYTES).await.ok()?;
    let Sent { version, lang, channel, events } = serde_json::from_slice(&body).ok()?;
    let batch = Batch::read(&version, &lang, &channel, &events)?;
    // Une place à part d'abord : une vague d'envois n'en prend jamais plus d'une à l'aide et au bot.
    let turn = place(&desk.counters).await.ok()?;
    let (known, now) = (Arc::clone(&desk.counted), state.clock.now());
    let write = state.help.write(&state.pool, move |conn| {
        Box::pin(async move {
            // Rendue avec l'écriture, même si le visiteur est parti.
            let _turn = turn;
            bot_stats::record(conn, &known, &batch, now).await
        })
    });
    let done = write.await.inspect_err(|status| tracing::warn!(%status, "chiffres du bot : envoi non compté"));
    done.ok().map(|_| ())
}
