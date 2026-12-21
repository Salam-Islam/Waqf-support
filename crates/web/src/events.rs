//! Flux du temps réel (P1-T8c, F-INBOX-3) : `GET /events`, en Server-Sent Events. Il dit seulement « telle demande a
//! changé » (`conv`, son identifiant) ou « des changements ont pu manquer, tout relire » (`resync`) ; la page relit
//! ce qu'elle montre, avec les droits de l'agent. Toute l'équipe voit toutes les demandes : aucun filtre par rôle.
//!
//! Bornes : `EVENTS_STREAMS_MAX` flux en tout, `EVENTS_STREAMS_PER_AGENT_MAX` par agent (429 au-delà). Un flux dure
//! `EVENTS_STREAM_MAX_SECS` puis se ferme ; le navigateur le rouvre seul et la session est alors vérifiée de nouveau.
//! Ouvrir le flux n'est pas une activité de l'agent : la fin de session pour inactivité n'est pas repoussée.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use domain::{AgentId, limits};
use store::realtime::Change;
use store::sessions::Activity;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::Instant;

use crate::session::signed_in_for;
use crate::{AppState, no_store};

/// Flux ouverts, par agent. La carte ne garde que les agents qui ont au moins un flux ouvert.
#[derive(Default)]
pub(crate) struct Streams(Mutex<HashMap<AgentId, usize>>);

/// Place d'un flux ouvert, rendue quand le flux se ferme (le navigateur part ou l'échéance arrive).
pub(crate) struct Place {
    streams: Arc<Streams>,
    agent: AgentId,
}

impl Streams {
    fn take(streams: &Arc<Streams>, agent: AgentId) -> Option<Place> {
        let mut open = streams.0.lock().ok()?;
        let total: usize = open.values().sum();
        let mine = open.get(&agent).copied().unwrap_or(0);
        if total >= limits::EVENTS_STREAMS_MAX || mine >= limits::EVENTS_STREAMS_PER_AGENT_MAX {
            return None;
        }
        open.insert(agent, mine + 1);
        Some(Place { streams: streams.clone(), agent })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let Ok(mut open) = self.streams.0.lock() else { return };
        match open.get(&self.agent).copied() {
            Some(n) if n > 1 => {
                open.insert(self.agent, n - 1);
            }
            _ => {
                open.remove(&self.agent);
            }
        }
    }
}

/// Échéance d'un flux ouvert à `now`.
fn deadline(now: Instant) -> Instant {
    now + Duration::from_secs(limits::EVENTS_STREAM_MAX_SECS)
}

fn event(change: Change) -> Event {
    match change {
        Change::Conversation(id) => Event::default().event("conv").data(id.to_string()),
        Change::Resync => Event::default().event("resync").data(""),
    }
}

pub(crate) async fn stream(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let principal = match signed_in_for(&state, &headers, Activity::Background).await {
        Ok(Some((_, principal))) => principal,
        Ok(None) => return StatusCode::UNAUTHORIZED.into_response(),
        Err(error) => {
            tracing::error!(%error, "temps réel : session illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let Some(place) = Streams::take(&state.streams, principal.agent()) else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    // Abonné avant de répondre : aucun changement fait après cette réponse n'est perdu.
    let changes = state.changes.subscribe();
    let end = deadline(Instant::now());
    let events = futures_util::stream::unfold((changes, place), move |(mut changes, place)| async move {
        let next = tokio::time::timeout_at(end, changes.recv()).await;
        let change = match next {
            Ok(Ok(change)) => change,
            // En retard : des changements sont perdus, la page relit tout.
            Ok(Err(RecvError::Lagged(_))) => Change::Resync,
            // Diffusion arrêtée (le serveur s'arrête) ou échéance : le flux se ferme, la place est rendue.
            Ok(Err(RecvError::Closed)) | Err(_) => return None,
        };
        Some((Ok::<_, Infallible>(event(change)), (changes, place)))
    });
    let keep = KeepAlive::new().interval(Duration::from_secs(limits::EVENTS_KEEPALIVE_SECS));
    no_store(Sse::new(events).keep_alive(keep).into_response())
}
