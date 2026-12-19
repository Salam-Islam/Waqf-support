//! Page `/admin/tags` (P1-T11b1b, SPEC F-COLLAB-3) : le catalogue des tags, réservé aux administrateurs. Création,
//! archivage et restauration passent par `store::tags`, qui exige `CanManageTags` (D6) et audite. Un agent connecté qui n'est
//! pas admin reçoit 404 (la page n'existe pas pour lui), sans rien écrire.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::header::LOCATION;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::TagId;
use domain::authz::{CanManageTags, can_manage_tags};
use domain::limits;
use domain::tag::{TagColor, TagLabels, TagSlug};
use store::tags::{self, CatalogueChange, CatalogueTag, TagCatalogueError, TagState};

use crate::session::signed_in;
use crate::{AppState, assets, i18n, no_store, render, with_csrf};

/// Ligne du tableau, déjà prête pour l'affichage.
struct Row {
    id: String,
    slug: String,
    fr: String,
    ar: String,
    en: String,
    color: String,
    archived: bool,
}

#[derive(Template)]
#[template(path = "admin_tags.html")]
struct TagsPage<'a> {
    tr: i18n::Tr<'a>,
    csrf_token: String,
    rows: Vec<Row>,
    /// Clé de traduction du message d'erreur du formulaire.
    error: Option<&'static str>,
    draft: Draft,
}

/// Couleur proposée dans un formulaire vide.
const DEFAULT_COLOR: &str = "#2e7d32";

/// Saisie du formulaire de création, réaffichée après un refus pour que l'admin n'ait rien à retaper. Le gabarit
/// échappe les textes ; la couleur n'est recopiée que si elle est valide.
struct Draft {
    slug: String,
    fr: String,
    ar: String,
    en: String,
    color: String,
}

impl Draft {
    fn empty() -> Self {
        Self::read(&[])
    }

    fn read(form: &[u8]) -> Self {
        let color = TagColor::parse(&field(form, "color")).map(|c| c.as_str().to_owned());
        Self {
            slug: field(form, "slug"),
            fr: field(form, "fr"),
            ar: field(form, "ar"),
            en: field(form, "en"),
            color: color.unwrap_or_else(|_| DEFAULT_COLOR.to_owned()),
        }
    }
}

fn row(tag: CatalogueTag) -> Row {
    Row {
        id: tag.id.as_uuid().hyphenated().to_string(),
        slug: tag.slug.as_str().to_owned(),
        fr: tag.labels.fr().to_owned(),
        ar: tag.labels.ar().to_owned(),
        en: tag.labels.en().to_owned(),
        color: tag.color.as_str().to_owned(),
        archived: tag.state == TagState::Archived,
    }
}

fn to_login() -> Response {
    (StatusCode::SEE_OTHER, [(LOCATION, HeaderValue::from_static("/login"))]).into_response()
}

/// Après une écriture réussie, htmx recharge la page du catalogue (comme les actions d'une conversation).
fn to_list() -> Response {
    no_store([("HX-Redirect", "/admin/tags")].into_response())
}

fn internal(error: &dyn std::fmt::Display) -> Response {
    tracing::error!(%error, "catalogue des tags : erreur");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

/// Capacité d'administration, ou la réponse à renvoyer : connexion si non connecté, 404 si pas admin.
async fn admin(state: &AppState, headers: &HeaderMap) -> Result<CanManageTags, Box<Response>> {
    match signed_in(state, headers).await {
        Ok(Some((_, principal))) => {
            can_manage_tags(&principal).map_err(|_| Box::new(StatusCode::NOT_FOUND.into_response()))
        }
        Ok(None) => Err(Box::new(to_login())),
        Err(error) => Err(Box::new(internal(&error))),
    }
}

/// La page avec le code `status` ; `error` est la clé du message à montrer au-dessus du formulaire, `draft` la saisie.
async fn show(
    state: &AppState,
    headers: &HeaderMap,
    status: StatusCode,
    error: Option<&'static str>,
    draft: Draft,
) -> Response {
    let listed = async { tags::list(&mut *state.pool.acquire().await.map_err(TagCatalogueError::from)?).await };
    let rows = match listed.await {
        Ok(listed) => listed.into_iter().map(row).collect(),
        Err(error) => return internal(&error),
    };
    let mut res = with_csrf(state, headers, |tr, csrf_token| render(&TagsPage { tr, csrf_token, rows, error, draft }));
    if res.status().is_success() {
        *res.status_mut() = status;
    }
    res
}

pub(crate) async fn page(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match admin(&state, &headers).await {
        Ok(_) => show(&state, &headers, StatusCode::OK, None, Draft::empty()).await,
        Err(res) => *res,
    }
}

/// Valeur du champ `name` (la première), vide s'il manque ; au plus `FORM_MAX_FIELDS` champs lus.
pub(crate) fn field(form: &[u8], name: &str) -> String {
    url::form_urlencoded::parse(form)
        .take(limits::FORM_MAX_FIELDS)
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
        .unwrap_or_default()
}

pub(crate) async fn create(State(state): State<AppState>, headers: HeaderMap, form: Bytes) -> Response {
    let cap = match admin(&state, &headers).await {
        Ok(cap) => cap,
        Err(res) => return *res,
    };
    let draft = Draft::read(&form);
    let parsed = (
        TagSlug::parse(&draft.slug),
        TagLabels::parse(&draft.fr, &draft.ar, &draft.en),
        TagColor::parse(&field(&form, "color")),
    );
    let (Ok(slug), Ok(labels), Ok(color)) = parsed else {
        return show(&state, &headers, StatusCode::UNPROCESSABLE_ENTITY, Some("admin-tags-invalid"), draft).await;
    };
    let created = async {
        tags::create(
            &mut *state.pool.acquire().await.map_err(TagCatalogueError::from)?,
            &cap,
            &slug,
            &labels,
            &color,
            state.clock.now(),
        )
        .await
    };
    match created.await {
        Ok(_) => to_list(),
        Err(TagCatalogueError::SlugTaken) => {
            show(&state, &headers, StatusCode::CONFLICT, Some("admin-tags-taken"), draft).await
        }
        Err(TagCatalogueError::CatalogueFull) => {
            show(&state, &headers, StatusCode::CONFLICT, Some("admin-tags-full"), draft).await
        }
        Err(error) => internal(&error),
    }
}

pub(crate) async fn archive(state: State<AppState>, headers: HeaderMap, id: Path<String>, body: Bytes) -> Response {
    set_state(state, headers, id, body, TagState::Archived).await
}

pub(crate) async fn restore(state: State<AppState>, headers: HeaderMap, id: Path<String>, body: Bytes) -> Response {
    set_state(state, headers, id, body, TagState::Active).await
}

async fn set_state(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    _body: Bytes,
    wanted: TagState,
) -> Response {
    let cap = match admin(&state, &headers).await {
        Ok(cap) => cap,
        Err(res) => return *res,
    };
    let Ok(id) = TagId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let done = async {
        let mut conn = state.pool.acquire().await.map_err(TagCatalogueError::from)?;
        let now = state.clock.now();
        match wanted {
            TagState::Archived => tags::archive(&mut conn, &cap, id, now).await,
            TagState::Active => tags::restore(&mut conn, &cap, id, now).await,
        }
    };
    match done.await {
        Ok(CatalogueChange::Changed | CatalogueChange::Unchanged) => to_list(),
        Err(TagCatalogueError::UnknownTag) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => internal(&error),
    }
}
