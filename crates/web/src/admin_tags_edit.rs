//! Page `/admin/tags/{id}` (P2-T26a, F-COLLAB-3) : modifier une étiquette active. Même droit que créer et archiver (`admin_tags::Admin`) ; une page périmée est refusée (409).

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::Principal;
use domain::tag::{TagColor, TagDescription, TagLabels};
use domain::{TagId, limits};
use store::tags::{self, CatalogueTag, TagCatalogueError, TagState};

use crate::admin_tags::{self, Admin, field, internal, to_list};
use crate::inbox::Nav;
use crate::{AppState, assets, i18n, render, with_nav};

/// Valeurs du formulaire de modification.
struct Fields {
    fr: String,
    ar: String,
    en: String,
    color: String,
    description: String,
}

#[derive(Template)]
#[template(path = "admin_tag_edit.html")]
struct EditPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    id: String,
    slug: String,
    version: i64,
    fields: Fields,
    error: Option<&'static str>,
    description_max: usize,
}

fn uuid(id: TagId) -> String {
    id.as_uuid().hyphenated().to_string()
}

async fn catalogue(state: &AppState) -> Result<Vec<CatalogueTag>, TagCatalogueError> {
    tags::list(&mut *state.pool.acquire().await.map_err(TagCatalogueError::from)?).await
}

/// La page de modification avec le code `status`. Étiquette inconnue : 404 ; archivée : la liste, avec un message
/// (409). `draft` garde la saisie d'un formulaire invalide ; sinon les valeurs en base.
async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    id: TagId,
    status: StatusCode,
    error: Option<&'static str>,
    draft: Option<Fields>,
) -> Response {
    let all = match catalogue(state).await {
        Ok(all) => all,
        Err(error) => return internal(&error),
    };
    let Some(tag) = all.iter().find(|t| t.id == id) else { return StatusCode::NOT_FOUND.into_response() };
    if tag.state == TagState::Archived {
        return admin_tags::refused(state, headers, principal, StatusCode::CONFLICT, "admin-tags-not-active").await;
    }
    let mut res = with_nav(state, headers, principal, "/admin/tags", |tr, csrf_token, nav| {
        let fields = draft.unwrap_or_else(|| Fields {
            fr: tag.labels.fr().to_owned(),
            ar: tag.labels.ar().to_owned(),
            en: tag.labels.en().to_owned(),
            color: tag.color.as_str().to_owned(),
            description: tag.description.as_str().to_owned(),
        });
        render(&EditPage {
            tr,
            nav,
            csrf_token,
            id: uuid(id),
            slug: tag.slug.as_str().to_owned(),
            version: tag.version,
            fields,
            error,
            description_max: limits::TAG_DESCRIPTION_MAX_CHARS,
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
    Admin(_, principal): Admin,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Ok(id) = TagId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    show(&state, &headers, &principal, id, StatusCode::OK, None, None).await
}

pub(crate) async fn save(
    State(state): State<AppState>,
    Admin(cap, principal): Admin,
    Path(id): Path<String>,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(id) = TagId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    // Sans version lisible, la page est tenue pour périmée.
    let version = field(&form, "version").parse().unwrap_or(-1);
    let draft = Fields {
        fr: field(&form, "fr"),
        ar: field(&form, "ar"),
        en: field(&form, "en"),
        color: field(&form, "color"),
        description: field(&form, "description"),
    };
    let parsed = (
        TagLabels::parse(&draft.fr, &draft.ar, &draft.en),
        TagColor::parse(&draft.color),
        TagDescription::parse(&draft.description),
    );
    let (Ok(labels), Ok(color), Ok(description)) = parsed else {
        let status = StatusCode::UNPROCESSABLE_ENTITY;
        return show(&state, &headers, &principal, id, status, Some("admin-tags-edit-invalid"), Some(draft)).await;
    };
    let saved = async {
        let mut conn = state.pool.acquire().await.map_err(TagCatalogueError::from)?;
        tags::update(&mut conn, &cap, id, version, &labels, &color, &description).await
    };
    match saved.await {
        Ok(()) => to_list(),
        Err(error) => refusal(&state, &headers, &principal, id, error).await,
    }
}

/// Réponse à un refus du catalogue : la page de l'étiquette telle qu'elle est maintenant, avec le motif.
async fn refusal(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    id: TagId,
    error: TagCatalogueError,
) -> Response {
    let key = match error {
        TagCatalogueError::UnknownTag => return StatusCode::NOT_FOUND.into_response(),
        TagCatalogueError::Stale => "admin-tags-stale",
        TagCatalogueError::NotActive => "admin-tags-not-active",
        other => return internal(&other),
    };
    show(state, headers, principal, id, StatusCode::CONFLICT, Some(key), None).await
}
