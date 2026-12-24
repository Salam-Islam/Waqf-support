//! P2-T26b (F-COLLAB-3) : `/tags/propose`, où qui pose des étiquettes en propose une, et la décision du titulaire depuis
//! `/admin/tags`. Droits : `CanProposeTags` et `CanManageTags` ; sans eux, 404.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::TagProposalId;
use domain::authz::{CanProposeTags, Principal, can_propose_tags};
use domain::tag::{TagColor, TagLabels, TagSlug};
use store::tag_proposals::{self, Proposal};
use store::tags::TagCatalogueError;

use crate::admin_tags::{self, Admin, field, internal, to_list};
use crate::inbox::Nav;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};
use domain::inbox::neutralize_bidi;

/// Proposition prête pour l'affichage : texte non fiable, échappé par le gabarit.
pub(crate) struct Item {
    pub(crate) id: String,
    pub(crate) fr: String,
    pub(crate) ar: String,
    pub(crate) en: String,
    pub(crate) author: String,
}

pub(crate) fn item(proposal: Proposal) -> Item {
    Item {
        id: proposal.id.as_uuid().hyphenated().to_string(),
        fr: neutralize_bidi(proposal.labels.fr()),
        ar: neutralize_bidi(proposal.labels.ar()),
        en: neutralize_bidi(proposal.labels.en()),
        author: neutralize_bidi(&proposal.author),
    }
}

/// Saisie réaffichée après un refus.
#[derive(Default)]
struct Draft {
    fr: String,
    ar: String,
    en: String,
}

#[derive(Template)]
#[template(path = "tag_propose.html")]
struct ProposePage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    mine: Vec<Item>,
    error: Option<&'static str>,
    draft: Draft,
}

pub(crate) struct Proposer(CanProposeTags, Principal);

impl FromRequestParts<AppState> for Proposer {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let Signed { principal, .. } = Signed::from_request_parts(parts, state).await?;
        let can = can_propose_tags(&principal).map_err(|_| StatusCode::NOT_FOUND.into_response())?;
        Ok(Self(can, principal))
    }
}

async fn show(
    state: &AppState,
    headers: &HeaderMap,
    (cap, principal): (&CanProposeTags, &Principal),
    status: StatusCode,
    error: Option<&'static str>,
    draft: Draft,
) -> Response {
    let listed =
        async { tag_proposals::mine(&mut *state.pool.acquire().await.map_err(TagCatalogueError::from)?, cap).await };
    let mine = match listed.await {
        Ok(listed) => listed.into_iter().map(item).collect(),
        Err(error) => return internal(&error),
    };
    let mut res = with_nav(state, headers, principal, "/tags/propose", |tr, csrf_token, nav| {
        render(&ProposePage { tr, nav, csrf_token, mine, error, draft })
    })
    .await;
    if res.status().is_success() {
        *res.status_mut() = status;
    }
    res
}

/// Retour à la page de proposition après une écriture.
fn to_propose() -> Response {
    no_store([("HX-Redirect", "/tags/propose")].into_response())
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Proposer(cap, principal): Proposer,
    headers: HeaderMap,
) -> Response {
    show(&state, &headers, (&cap, &principal), StatusCode::OK, None, Draft::default()).await
}

pub(crate) async fn propose(
    State(state): State<AppState>,
    Proposer(cap, principal): Proposer,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let draft = Draft { fr: field(&form, "fr"), ar: field(&form, "ar"), en: field(&form, "en") };
    let who = (&cap, &principal);
    let Ok(labels) = TagLabels::parse(&draft.fr, &draft.ar, &draft.en) else {
        let status = StatusCode::UNPROCESSABLE_ENTITY;
        return show(&state, &headers, who, status, Some("tags-propose-invalid"), draft).await;
    };
    let done = async {
        let mut conn = state.pool.acquire().await.map_err(TagCatalogueError::from)?;
        tag_proposals::propose(&mut conn, &cap, &labels, state.clock.now()).await
    };
    let key = match done.await {
        Ok(_) => return to_propose(),
        Err(TagCatalogueError::DuplicateTag) => "tags-propose-duplicate-tag",
        Err(TagCatalogueError::DuplicateProposal) => "tags-propose-duplicate",
        Err(TagCatalogueError::TooManyMine) => "tags-propose-too-many-mine",
        Err(TagCatalogueError::TooMany) => "tags-propose-too-many",
        Err(error) => return internal(&error),
    };
    show(&state, &headers, who, StatusCode::CONFLICT, Some(key), draft).await
}

pub(crate) async fn withdraw(
    State(state): State<AppState>,
    Proposer(cap, principal): Proposer,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Ok(id) = TagProposalId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let done = async {
        let mut conn = state.pool.acquire().await.map_err(TagCatalogueError::from)?;
        tag_proposals::withdraw(&mut conn, &cap, id).await
    };
    match done.await {
        Ok(()) => to_propose(),
        Err(TagCatalogueError::ProposalGone) => {
            let key = Some("tags-proposal-gone");
            show(&state, &headers, (&cap, &principal), StatusCode::CONFLICT, key, Draft::default()).await
        }
        Err(error) => internal(&error),
    }
}

pub(crate) async fn accept(
    State(state): State<AppState>,
    Admin(cap, principal): Admin,
    Path(id): Path<String>,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(id) = TagProposalId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let (Ok(slug), Ok(color)) = (TagSlug::parse(&field(&form, "slug")), TagColor::parse(&field(&form, "color"))) else {
        let status = StatusCode::UNPROCESSABLE_ENTITY;
        return admin_tags::not_decided(&state, &headers, &principal, status, "admin-tags-accept-invalid").await;
    };
    let done = async {
        let mut conn = state.pool.acquire().await.map_err(TagCatalogueError::from)?;
        tag_proposals::accept(&mut conn, &cap, id, &slug, &color, state.clock.now()).await
    };
    let key = match done.await {
        Ok(_) => return to_list(),
        Err(TagCatalogueError::ProposalGone) => "tags-proposal-gone",
        Err(TagCatalogueError::SlugTaken) => "admin-tags-taken",
        Err(TagCatalogueError::CatalogueFull) => "admin-tags-full",
        Err(error) => return internal(&error),
    };
    admin_tags::not_decided(&state, &headers, &principal, StatusCode::CONFLICT, key).await
}

pub(crate) async fn refuse(
    State(state): State<AppState>,
    Admin(cap, principal): Admin,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Ok(id) = TagProposalId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let done = async {
        let mut conn = state.pool.acquire().await.map_err(TagCatalogueError::from)?;
        tag_proposals::refuse(&mut conn, &cap, id).await
    };
    match done.await {
        Ok(()) => to_list(),
        Err(TagCatalogueError::ProposalGone) => {
            admin_tags::not_decided(&state, &headers, &principal, StatusCode::CONFLICT, "tags-proposal-gone").await
        }
        Err(error) => internal(&error),
    }
}
