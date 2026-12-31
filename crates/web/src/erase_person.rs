//! Page `/c/{numéro}/erase` (P2-T8b2, SPEC F-CONTACT-4, D3) : effacer la personne d'une demande. Elle dit qui, combien
//! de demandes, de messages et de fichiers, ce qui reste, et les autres fiches peut-être de la même personne ; puis une ré-authentification
//! faite pour ce geste et cette personne. `store::erasure::erase` relit tout sous verrou, dans la même transaction.

use askama::Template;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{CanErasePerson, can_erase_person};
use domain::inbox::neutralize_bidi;
use domain::{ContactId, ConversationNumber};
use serde::Deserialize;
use store::erasure::{self, ErasureError, ErasureReauth, Preview};
use store::sessions::ReauthPurpose;

use crate::inbox::Nav;
use crate::login::refused;
use crate::reauth::presented;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

#[derive(Template)]
#[template(path = "erase_person.html")]
struct ErasePage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    /// La demande d'où l'on vient (`WS-12`).
    number: String,
    who: Preview,
    /// Toutes ses adresses sont prouvées et personne d'autre n'a écrit sous l'une d'elles ; sinon la page demande de
    /// vérifier qui demande l'effacement.
    proven: bool,
    /// Les autres fiches qui resteront : leur identifiant, et leur dernière demande si elle existe.
    apart: Vec<(String, Option<String>)>,
}

fn failure(error: &ErasureError) -> StatusCode {
    tracing::error!(%error, "effacement d'une personne : erreur");
    StatusCode::INTERNAL_SERVER_ERROR
}

/// La personne de cette demande, ou le code de refus.
async fn person(state: &AppState, cap: &CanErasePerson, number: &str) -> Result<(String, Preview), StatusCode> {
    let prefix = &state.settings.conversation_prefix;
    let number = ConversationNumber::parse(number, prefix).map_err(|_| StatusCode::NOT_FOUND)?;
    let found = async {
        let mut conn = state.pool.acquire().await?;
        erasure::preview(&mut conn, cap, number).await
    };
    match found.await {
        Ok(Some(who)) => Ok((number.to_text(prefix), who)),
        Ok(None) => Err(StatusCode::NOT_FOUND),
        Err(error) => Err(failure(&error)),
    }
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    Path(number): Path<String>,
) -> Response {
    let Ok(cap) = can_erase_person(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let (number, mut who) = match person(&state, &cap, &number).await {
        Ok(found) => found,
        Err(refusal) => return refusal.into_response(),
    };
    who.name = who.name.map(|name| neutralize_bidi(&name)).filter(|name| !name.trim().is_empty());
    who.addresses = who.addresses.iter().map(|(address, proven)| (neutralize_bidi(address), *proven)).collect();
    let prefix = &state.settings.conversation_prefix;
    let text = |n: i64| Some(ConversationNumber::new(u64::try_from(n).ok()?).ok()?.to_text(prefix));
    let apart = who.apart.iter().map(|(id, last)| (id.to_string(), last.and_then(text))).collect();
    let proven = who.following == 0 && !who.addresses.is_empty() && who.addresses.iter().all(|(_, proven)| *proven);
    with_nav(&state, &headers, &principal, "", |tr, csrf_token, nav| {
        render(&ErasePage { tr, nav, csrf_token, purpose: "erase_person", number, who, proven, apart })
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct EraseRequest {
    /// La fiche montrée par la page : si la demande a changé de personne depuis, rien n'est effacé.
    contact: String,
    /// Les fiches montrées comme laissées entières : une fiche liée (`linked_contacts`) apparue depuis fait refuser.
    apart: Vec<String>,
    /// Les fiches rangées dans la sienne, comptées par la page : une fusion faite depuis fait refuser.
    merged: Vec<String>,
}

/// 204 : effacée (ou elle l'était déjà). 409 : la page ne dit plus vrai (autre personne, fiche liée). 423 : une réponse
/// ou un email est encore en cours, réessayer.
pub(crate) async fn erase(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Path(number): Path<String>,
    Json(req): Json<EraseRequest>,
) -> Response {
    let Ok(cap) = can_erase_person(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let Ok(contact) = ContactId::parse(&req.contact) else { return StatusCode::UNPROCESSABLE_ENTITY.into_response() };
    let Some(token) = presented(&headers, ReauthPurpose::ErasePerson(contact)) else {
        return refused(&state, &headers);
    };
    let who = match person(&state, &cap, &number).await {
        Ok((_, who)) => who,
        Err(refusal) => return refusal.into_response(),
    };
    let ids = |list: &[String]| list.iter().map(|id| ContactId::parse(id)).collect::<Result<Vec<_>, _>>();
    let (Ok(apart), Ok(merged)) = (ids(&req.apart), ids(&req.merged)) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    if contact != who.contact {
        return StatusCode::CONFLICT.into_response();
    }
    let reauth = ErasureReauth { session: &session, token: &token, apart: &apart, merged: &merged };
    let done = async {
        let mut conn = state.pool.acquire().await?;
        erasure::erase(&mut conn, &cap, Some(reauth), who.contact, state.clock.now()).await
    };
    match done.await {
        Ok(_) => no_store(StatusCode::NO_CONTENT.into_response()),
        Err(ErasureError::Reauth) => refused(&state, &headers),
        Err(ErasureError::Linked(_)) => StatusCode::CONFLICT.into_response(),
        Err(ErasureError::Busy) => StatusCode::LOCKED.into_response(),
        Err(ErasureError::NotFound) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => failure(&error).into_response(),
    }
}
