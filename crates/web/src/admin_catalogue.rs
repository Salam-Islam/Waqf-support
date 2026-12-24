//! Page `/admin/catalogue` (P2-T33b) : les produits, plateformes et thèmes, réservée aux réglages courants (D17). Sans ce
//! droit : 404, sans rien écrire. Vide au départ.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::CatalogueItemId;
use domain::authz::{CanChangeSettings, Principal, can_change_settings};
use domain::catalogue::{CatalogueCode, CatalogueKind, CataloguePosition, labels};
use store::catalogue::{self, CatalogueItem, CatalogueStoreError};

use crate::admin_tags::field;
use crate::inbox::Nav;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

struct Item {
    id: String,
    code: String,
    fr: String,
    ar: String,
    en: String,
    position: u16,
    retired: bool,
}

struct Section {
    kind: &'static str,
    title: &'static str,
    items: Vec<Item>,
}

/// Saisie de l'ajout, réaffichée après un refus ; le gabarit échappe les textes.
#[derive(Default)]
struct Draft {
    kind: String,
    code: String,
    fr: String,
    ar: String,
    en: String,
    position: String,
}

#[derive(Template)]
#[template(path = "admin_catalogue.html")]
struct CataloguePage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    sections: Vec<Section>,
    error: Option<&'static str>,
    draft: Draft,
}

/// Droit D17, extrait après la session ; 404 sans ce droit.
pub(crate) struct Admin(CanChangeSettings, Principal);

impl FromRequestParts<AppState> for Admin {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let Signed { principal, .. } = Signed::from_request_parts(parts, state).await?;
        let can = can_change_settings(&principal).map_err(|_| StatusCode::NOT_FOUND.into_response())?;
        Ok(Self(can, principal))
    }
}

fn title(kind: CatalogueKind) -> &'static str {
    match kind {
        CatalogueKind::Product => "catalogue-products",
        CatalogueKind::Platform => "catalogue-platforms",
        CatalogueKind::Theme => "catalogue-themes",
    }
}

fn item(found: &CatalogueItem) -> Item {
    Item {
        id: found.id.as_uuid().hyphenated().to_string(),
        code: found.code.as_str().to_owned(),
        fr: found.labels.fr().to_owned(),
        ar: found.labels.ar().to_owned(),
        en: found.labels.en().to_owned(),
        position: found.position.get(),
        retired: found.retired,
    }
}

fn internal(error: &dyn std::fmt::Display) -> Response {
    tracing::error!(%error, "catalogue : erreur");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

/// Après une écriture, htmx recharge la page.
fn to_page() -> Response {
    no_store([("HX-Redirect", "/admin/catalogue")].into_response())
}

async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    status: StatusCode,
    error: Option<&'static str>,
    draft: Draft,
) -> Response {
    let listed = async { catalogue::list(&mut *state.pool.acquire().await?).await };
    let listed = match listed.await {
        Ok(listed) => listed,
        Err(error) => return internal(&error),
    };
    let sections = CatalogueKind::ALL
        .into_iter()
        .map(|kind| Section {
            kind: kind.as_str(),
            title: title(kind),
            items: listed.iter().filter(|found| found.kind == kind).map(item).collect(),
        })
        .collect();
    let mut res = with_nav(state, headers, principal, "/admin/settings", |tr, csrf_token, nav| {
        render(&CataloguePage { tr, nav, csrf_token, sections, error, draft })
    })
    .await;
    if res.status().is_success() {
        *res.status_mut() = status;
    }
    res
}

pub(crate) async fn page(State(state): State<AppState>, Admin(_, principal): Admin, headers: HeaderMap) -> Response {
    show(&state, &headers, &principal, StatusCode::OK, None, Draft::default()).await
}

pub(crate) async fn add(
    State(state): State<AppState>,
    Admin(cap, principal): Admin,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let draft = Draft {
        kind: field(&form, "kind"),
        code: field(&form, "code"),
        fr: field(&form, "fr"),
        ar: field(&form, "ar"),
        en: field(&form, "en"),
        position: field(&form, "position"),
    };
    let parsed = (
        CatalogueKind::parse(&draft.kind),
        CatalogueCode::parse(&draft.code),
        labels(&draft.fr, &draft.ar, &draft.en),
        CataloguePosition::parse(&draft.position),
    );
    let (Ok(kind), Ok(code), Ok(names), Ok(position)) = parsed else {
        let error = Some("catalogue-invalid");
        return show(&state, &headers, &principal, StatusCode::UNPROCESSABLE_ENTITY, error, draft).await;
    };
    let added = async { catalogue::add(&mut *state.pool.acquire().await?, &cap, kind, &code, &names, position).await };
    let refused = match added.await {
        Ok(_) => return to_page(),
        Err(CatalogueStoreError::CodeTaken) => "catalogue-taken",
        Err(CatalogueStoreError::Full) => "catalogue-full",
        Err(error) => return internal(&error),
    };
    show(&state, &headers, &principal, StatusCode::CONFLICT, Some(refused), draft).await
}

fn written(done: Result<(), CatalogueStoreError>) -> Response {
    match done {
        Ok(()) => to_page(),
        Err(CatalogueStoreError::Unknown) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => internal(&error),
    }
}

pub(crate) async fn save(
    State(state): State<AppState>,
    Admin(cap, principal): Admin,
    Path(id): Path<String>,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(id) = CatalogueItemId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let parsed = (
        labels(&field(&form, "fr"), &field(&form, "ar"), &field(&form, "en")),
        CataloguePosition::parse(&field(&form, "position")),
    );
    let (Ok(names), Ok(position)) = parsed else {
        let error = Some("catalogue-invalid");
        return show(&state, &headers, &principal, StatusCode::UNPROCESSABLE_ENTITY, error, Draft::default()).await;
    };
    written(async { catalogue::update(&mut *state.pool.acquire().await?, &cap, id, &names, position).await }.await)
}

async fn set(state: AppState, cap: CanChangeSettings, id: &str, retired: bool) -> Response {
    let Ok(id) = CatalogueItemId::parse(id) else { return StatusCode::NOT_FOUND.into_response() };
    written(async { catalogue::set_retired(&mut *state.pool.acquire().await?, &cap, id, retired).await }.await)
}

pub(crate) async fn retire(State(state): State<AppState>, Admin(cap, _): Admin, Path(id): Path<String>) -> Response {
    set(state, cap, &id, true).await
}

pub(crate) async fn restore(State(state): State<AppState>, Admin(cap, _): Admin, Path(id): Path<String>) -> Response {
    set(state, cap, &id, false).await
}
