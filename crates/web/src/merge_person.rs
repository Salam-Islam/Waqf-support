//! Page `/c/{numéro}/merge` (P1-T16b, SPEC F-CONTACT-3, D2) : ranger une autre fiche contact dans celle de la demande. L'agent
//! désigne l'autre fiche (une de ses adresses, ou une de ses demandes), compare les deux, puis confirme. L'adresse tapée
//! part toujours dans le corps, jamais dans l'URL. `store::contact_merge::merge` relit tout sous verrou.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{CanMergeContacts, Principal, can_merge_contacts};
use domain::inbox::neutralize_bidi;
use domain::{ContactId, ConversationNumber, ConversationPrefix, EmailAddress, limits};
use store::contact_merge::{self, Card, MergeError, Wanted};
use store::conversation::RepoError;

use crate::admin_tags::field;
use crate::inbox::Nav;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

/// Une fiche telle que la page la montre : textes neutralisés.
struct Shown {
    id: String,
    name: Option<String>,
    addresses: Vec<String>,
    conversations: i64,
    last: Option<(String, String)>,
}

#[derive(Template)]
#[template(path = "merge_person.html")]
struct MergePage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    number: String,
    /// Vide, ou les deux fiches à comparer : celle qui est gardée, puis l'autre.
    cards: Vec<Shown>,
    /// Ce que l'agent avait tapé, et pourquoi rien ne lui correspond.
    typed: String,
    error: Option<&'static str>,
    field_max: usize,
}

fn shown(card: &Card, prefix: &ConversationPrefix) -> Shown {
    let last = card.last.as_ref().and_then(|(number, subject)| {
        let number = ConversationNumber::new(u64::try_from(*number).ok()?).ok()?;
        Some((number.to_text(prefix), neutralize_bidi(subject)))
    });
    Shown {
        id: card.contact.to_string(),
        name: card.name.as_deref().map(neutralize_bidi).filter(|name| !name.trim().is_empty()),
        addresses: card.addresses.iter().map(|address| neutralize_bidi(address)).collect(),
        conversations: card.conversations,
        last,
    }
}

/// Le message d'un refus que l'agent peut comprendre ; `None` : une erreur de la base.
fn told(error: &MergeError) -> Option<&'static str> {
    Some(match error {
        MergeError::NotFound => "merge-not-found",
        MergeError::Same => "merge-same",
        MergeError::Erased => "merge-erased",
        MergeError::Unconfirmed => "merge-unconfirmed",
        MergeError::TooLarge => "merge-too-large",
        MergeError::Stale => "merge-stale",
        MergeError::Busy => "merge-busy",
        MergeError::Denied | MergeError::Store(_) | MergeError::Audit(_) => return None,
    })
}

fn failure(error: &MergeError) -> Response {
    tracing::error!(%error, "fusion de deux fiches : erreur");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

async fn read(state: &AppState, cap: &CanMergeContacts, wanted: &Wanted) -> Result<Card, MergeError> {
    let mut conn = state.pool.acquire().await.map_err(RepoError::from)?;
    contact_merge::card(&mut conn, cap, wanted).await
}

/// Une adresse, ou un numéro de demande avec ou sans son préfixe (`WS-12`, `ws-12`, `12`).
fn wanted(typed: &str, prefix: &ConversationPrefix) -> Option<Wanted> {
    if typed.contains('@') {
        return EmailAddress::parse(typed).ok().map(Wanted::Email);
    }
    let text = typed.to_ascii_uppercase();
    let full = if text.starts_with(prefix.as_str()) { text } else { format!("{}-{text}", prefix.as_str()) };
    ConversationNumber::parse(&full, prefix).ok().map(Wanted::Request)
}

/// La page, avec la comparaison si `typed` désigne une autre fiche ; `refused` : pourquoi la fusion n'a pas eu lieu.
async fn show(
    state: &AppState,
    headers: &HeaderMap,
    (cap, principal): (&CanMergeContacts, &Principal),
    number: ConversationNumber,
    typed: Option<String>,
    refused: Option<&'static str>,
) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let kept = match read(state, cap, &Wanted::Request(number)).await {
        Ok(kept) => kept,
        // La page n'est proposée que pour une fiche qui peut être gardée.
        Err(error) if told(&error).is_some() => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return failure(&error),
    };
    let typed = typed.unwrap_or_default();
    let mut cards = Vec::new();
    let mut error = refused;
    if !typed.is_empty() {
        let found = match wanted(&typed, prefix) {
            Some(wanted) => read(state, cap, &wanted).await,
            None => Err(MergeError::NotFound),
        };
        match found.and_then(|card| contact_merge::check(&kept, &card).map(|()| card)) {
            Ok(card) => cards = vec![shown(&kept, prefix), shown(&card, prefix)],
            Err(refusal) => match told(&refusal) {
                Some(key) => error = error.or(Some(key)),
                None => return failure(&refusal),
            },
        }
    }
    let status = match error {
        None => StatusCode::OK,
        Some(_) if refused.is_some() => StatusCode::CONFLICT,
        Some(_) => StatusCode::UNPROCESSABLE_ENTITY,
    };
    let mut res = with_nav(state, headers, principal, "", |tr, csrf_token, nav| {
        render(&MergePage {
            tr,
            nav,
            csrf_token,
            number: number.to_text(prefix),
            cards,
            typed,
            error,
            field_max: limits::CONTACT_MERGE_FIELD_MAX_CHARS,
        })
    })
    .await;
    if res.status().is_success() {
        *res.status_mut() = status;
    }
    res
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    Path(number): Path<String>,
) -> Response {
    let Ok(cap) = can_merge_contacts(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let Ok(number) = ConversationNumber::parse(&number, &state.settings.conversation_prefix) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    show(&state, &headers, (&cap, &principal), number, None, None).await
}

/// Une fiche telle que la comparaison l'a montrée : son identifiant et son nombre d'adresses.
fn seen(form: &[u8], id: &str, count: &str) -> Option<(ContactId, usize)> {
    Some((ContactId::parse(&field(form, id)).ok()?, field(form, count).parse().ok()?))
}

/// Sans `kept` : la comparaison, rien n'est écrit. Avec : la fusion des deux fiches qu'elle a montrées.
pub(crate) async fn post(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    Path(number): Path<String>,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_merge_contacts(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let prefix = &state.settings.conversation_prefix;
    let Ok(number) = ConversationNumber::parse(&number, prefix) else { return StatusCode::NOT_FOUND.into_response() };
    let typed = field(&form, "with").trim().to_owned();
    if field(&form, "kept").is_empty() {
        let refused = typed.is_empty().then_some("merge-not-found");
        return show(&state, &headers, (&cap, &principal), number, Some(typed), refused).await;
    }
    let (Some(kept), Some(other)) = (seen(&form, "kept", "kept_count"), seen(&form, "other", "other_count")) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let merged = async {
        // La demande a pu changer de fiche depuis la page : c'est toujours sa fiche que l'on garde.
        if read(&state, &cap, &Wanted::Request(number)).await?.contact != kept.0 {
            return Err(MergeError::Stale);
        }
        let mut conn = state.pool.acquire().await.map_err(RepoError::from)?;
        contact_merge::merge(&mut conn, &cap, kept, other, state.clock.now()).await
    };
    match merged.await {
        Ok(_) => no_store([("HX-Redirect", format!("/c/{}?fiche=merged", number.to_text(prefix)))].into_response()),
        Err(MergeError::Denied) => StatusCode::FORBIDDEN.into_response(),
        Err(error) => match told(&error) {
            Some(key) => show(&state, &headers, (&cap, &principal), number, Some(typed), Some(key)).await,
            None => failure(&error),
        },
    }
}
