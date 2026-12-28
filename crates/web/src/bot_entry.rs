//! Envoi du visiteur vers une liste sans demande (P5-T16b, F-BOT-17, BOT §17) : `POST /w/v1/entries`, appelé par la page du bot
//! (`waqf-parcours.js`) et elle seule. Ni cookie ni session. Même origine, même preuve de travail et même champ piège que le
//! formulaire, avec ses propres compteurs ([`Desk::entries`]). La liste vient du parcours que le serveur rejoue, jamais du navigateur.
//! Rien de ce qui est reçu ne va au journal.

use axum::Json;
use axum::body::{Body, BodyDataStream};
use axum::extract::State;
use axum::http::header::ORIGIN;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::audit::IpHash;
use domain::bot::list::{ListRefusal, ListSubmission};
use domain::contact_form::IdempotencyKey;
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::json;
use store::bot_lists::Sent;

use crate::AppState;
use crate::contact_files::first_line;
use crate::contact_form::{Desk, IDEMPOTENCY_KEY, No, Peer, failed, finish, forbidden, in_time, joined, spent};

/// Corps d'un envoi. Pas de `Debug` : ce qui est lu à part contient les réponses.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    locale: String,
    from: String,
    /// Lus par `joined`, comme pour une demande ; mal écrits, l'envoi est refusé ensuite.
    #[serde(default, rename = "path")]
    _path: IgnoredAny,
    #[serde(default, rename = "answers")]
    _answers: IgnoredAny,
    /// Champ caché du formulaire : vide chez une vraie personne.
    #[serde(default)]
    website: String,
    challenge: String,
    solution: String,
}

/// 202, sans numéro, que l'entrée soit neuve ou déjà rangée ; le remerciement est dans la page.
pub(crate) async fn submit(State(state): State<AppState>, peer: Peer, headers: HeaderMap, body: Body) -> Response {
    let Some(desk) = state.desk() else { return StatusCode::NOT_FOUND.into_response() };
    if headers.get(ORIGIN).is_none_or(|from| from != state.settings.public_origin.as_str()) {
        return forbidden();
    }
    let mut parts = body.into_data_stream();
    let done = match desk.entries().pass(&state, &headers, peer) {
        Ok(network) => in_time(receive(&state, &desk, &headers, network, &mut parts)).await,
        Err(no) => Err(no),
    };
    spent(&mut parts, &done).await;
    let done = done.map(|()| (StatusCode::ACCEPTED, Json(json!({ "status": "received" }))).into_response());
    finish(&state, &desk, &headers, done)
}

async fn receive(
    state: &AppState,
    desk: &Desk,
    headers: &HeaderMap,
    network: IpHash,
    parts: &mut BodyDataStream,
) -> Result<(), No> {
    let (json, rest) = first_line(parts).await?;
    let sent: Entry = serde_json::from_slice(&json).map_err(|_| No::Refused)?;
    let key = headers.get(IDEMPOTENCY_KEY).and_then(|v| v.to_str().ok()).ok_or(No::Refused)?;
    let key = IdempotencyKey::parse(key).map_err(|_| No::Refused)?;
    if !rest.is_empty() {
        return Err(No::Refused);
    }
    let Entry { locale, from, website: trap, challenge, solution, .. } = sent;
    let submission = ListSubmission { locale, from, joined: joined(&json), trap, challenge, solution };
    let entry = submission.admit(desk.key()).map_err(|refusal| match refusal {
        ListRefusal::Trap | ListRefusal::Incomplete => No::Refused,
        ListRefusal::Proof(_) => No::Challenge,
    })?;
    let now = state.clock.now();
    if !desk.entries().has_room(&network, now) {
        return Err(No::TooMany);
    }
    match store::bot_lists::send(&state.pool, &entry, &key, now).await.map_err(failed)? {
        Sent::Created => {
            desk.entries().count(network, now);
            if let Err(error) = store::contact_form::purge(&state.pool, now).await {
                tracing::warn!(%error, "listes sans demande : défis échus non oubliés");
            }
            Ok(())
        }
        Sent::Replayed => Ok(()),
        Sent::Unlisted => Err(No::Unlisted),
        Sent::Full => {
            tracing::error!("une liste du bot est pleine : envoi refusé");
            Err(No::ListFull)
        }
        Sent::ProofSpent | Sent::ProofExpired => Err(No::Challenge),
    }
}
