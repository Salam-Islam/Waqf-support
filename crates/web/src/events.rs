//! Flux du temps réel (P1-T8c, F-INBOX-3) : `GET /events`, en Server-Sent Events. Il dit seulement « telle demande a
//! changé » (`conv`, son identifiant) ou « des changements ont pu manquer, tout relire » (`resync`) ; la page relit
//! ce qu'elle montre, avec les droits de l'agent. Toute l'équipe voit toutes les demandes : aucun filtre par rôle.
//!
//! Bornes : `EVENTS_STREAMS_MAX` flux en tout, `EVENTS_STREAMS_PER_AGENT_MAX` par agent (429 au-delà). Un flux dure
//! `EVENTS_STREAM_MAX_SECS` puis se ferme ; le navigateur le rouvre seul et la session est alors vérifiée de nouveau.
//! Entre-temps, elle est relue avant une annonce, toutes les `EVENTS_SESSION_RECHECK` au plus : une session finie ne
//! reçoit plus rien (P2-T21b).
//! Ouvrir le flux n'est pas une activité de l'agent : la fin de session pour inactivité n'est pas repoussée.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use domain::ports::SecretRng;
use domain::{AgentId, limits};
use store::realtime::Change;
use store::sessions::{Activity, SessionHash};
use tokio::sync::broadcast::error::RecvError;
use tokio::time::Instant;

use crate::os_rng::OsSecretRng;
use crate::session::{Background, Signed};
use crate::{AppState, no_store};

/// Flux ouverts, par agent. La carte a au plus une entrée par compte (nombre de comptes borné par l'équipe).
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
        if let Some(n) = open.get_mut(&self.agent) {
            *n = n.saturating_sub(1);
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

/// Attente au hasard avant de relire la session, `EVENTS_SESSION_SPREAD` au plus. Sans aléa : aucune attente.
fn spread(rng: &mut impl SecretRng) -> Duration {
    let mut raw = [0; 2];
    if rng.fill_secret(&mut raw).is_err() {
        return Duration::ZERO;
    }
    limits::EVENTS_SESSION_SPREAD * u32::from(u16::from_be_bytes(raw)) / u32::from(u16::MAX)
}

/// La session vaut-elle encore ? Une lecture impossible ferme aussi le flux : la page le rouvre d'elle-même.
async fn still_open(state: &AppState, session: &SessionHash) -> bool {
    let read = async {
        let mut conn = state.pool.acquire().await?;
        authn::authenticate_for(&mut conn, session, state.clock.now(), Activity::Background).await
    };
    match read.await {
        Ok(principal) => principal.is_some(),
        Err(error) => {
            tracing::error!(%error, "temps réel : session illisible, flux fermé");
            false
        }
    }
}

pub(crate) async fn stream(
    State(state): State<AppState>,
    Background(Signed { session, principal }): Background,
) -> Response {
    let Some(place) = Streams::take(&state.streams, principal.agent()) else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    // Abonné avant de répondre : aucun changement fait après cette réponse n'est perdu.
    let open = (state.changes.subscribe(), state.changes.closing(), place, state.clock.now());
    let end = deadline(Instant::now());
    let context = Arc::new((state, session));
    let events = futures_util::stream::unfold(open, move |(mut changes, mut closing, place, read_at)| {
        let context = context.clone();
        async move {
            let next = tokio::select! {
                next = tokio::time::timeout_at(end, changes.recv()) => next,
                // Arrêt du serveur : le flux se ferme tout de suite, l'arrêt n'attend pas son échéance.
                _ = closing.wait_for(|closed| *closed) => return None,
            };
            let change = match next {
                Ok(Ok(change)) => change,
                // En retard : des changements sont perdus, la page relit tout.
                Ok(Err(RecvError::Lagged(_))) => Change::Resync,
                // Diffusion arrêtée ou échéance : le flux se ferme, la place est rendue.
                Ok(Err(RecvError::Closed)) | Err(_) => return None,
            };
            let (state, session) = &*context;
            let now = state.clock.now();
            let fresh = now.duration_since(read_at).is_some_and(|age| age < limits::EVENTS_SESSION_RECHECK);
            if !fresh {
                let wait = spread(&mut OsSecretRng);
                let usable = tokio::select! {
                    usable = async { tokio::time::sleep(wait).await; still_open(state, session).await } => usable,
                    _ = closing.wait_for(|closed| *closed) => return None,
                };
                if !usable {
                    return None;
                }
            }
            let read_at = if fresh { read_at } else { now };
            Some((Ok::<_, Infallible>(event(change)), (changes, closing, place, read_at)))
        }
    });
    let keep = KeepAlive::new().interval(Duration::from_secs(limits::EVENTS_KEEPALIVE_SECS));
    no_store(Sse::new(events).keep_alive(keep).into_response())
}

#[cfg(test)]
mod tests {
    use domain::ports::SecretRngError;

    use super::*;

    struct Fixed(Option<u8>);

    impl SecretRng for Fixed {
        fn fill_secret(&mut self, buf: &mut [u8]) -> Result<(), SecretRngError> {
            buf.fill(self.0.ok_or(SecretRngError::Unavailable)?);
            Ok(())
        }
    }

    #[test]
    fn ac_p2_t21b_stream_session_reads_are_spread() {
        assert_eq!(spread(&mut Fixed(Some(0))), Duration::ZERO);
        assert_eq!(spread(&mut Fixed(Some(u8::MAX))), limits::EVENTS_SESSION_SPREAD);
        let half = spread(&mut Fixed(Some(0x80)));
        assert!(half > limits::EVENTS_SESSION_SPREAD / 3 && half < limits::EVENTS_SESSION_SPREAD * 2 / 3, "{half:?}");
        assert_eq!(spread(&mut Fixed(None)), Duration::ZERO, "sans aléa, pas d'attente");
    }
}
