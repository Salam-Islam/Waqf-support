//! Page `/admin/tags` (P1-T11b1b, SPEC F-COLLAB-3) : le catalogue des tags, réservé aux administrateurs. Création,
//! archivage et restauration passent par `store::tags`, qui exige `CanManageTags` (D6) et audite. Un agent connecté qui n'est
//! pas admin reçoit 404 (la page n'existe pas pour lui), sans rien écrire.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::TagId;
use domain::authz::{CanManageTags, Principal, can_manage_tags};
use domain::limits;
use domain::tag::{TagColor, TagLabels, TagSlug};
use store::tag_proposals;
use store::tags::{self, CatalogueChange, CatalogueTag, TagCatalogueError, TagState};

use crate::inbox::Nav;
use crate::session::Signed;
use crate::tag_proposals::{self as tag_proposals_page, Item};
use crate::{AppState, assets, i18n, no_store, render, with_nav};

/// Ligne du tableau, déjà prête pour l'affichage.
struct Row {
    id: String,
    slug: String,
    fr: String,
    ar: String,
    en: String,
    color: String,
    archived: bool,
    description: String,
    /// Slug de l'étiquette qui a reçu les demandes de celle-ci (fusion).
    merged_into: Option<String>,
}

#[derive(Template)]
#[template(path = "admin_tags.html")]
struct TagsPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    rows: Vec<Row>,
    /// Clé de traduction du message d'erreur du formulaire.
    error: Option<&'static str>,
    draft: Draft,
    /// Propositions en attente (P2-T26b), et le refus d'une décision sur l'une d'elles.
    proposals: Vec<Item>,
    proposal_error: Option<&'static str>,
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
        description: tag.description.as_str().to_owned(),
        merged_into: None,
    }
}

/// Après une écriture réussie, htmx recharge la page du catalogue (comme les actions d'une conversation).
pub(crate) fn to_list() -> Response {
    no_store([("HX-Redirect", "/admin/tags")].into_response())
}

pub(crate) fn internal(error: &dyn std::fmt::Display) -> Response {
    tracing::error!(%error, "catalogue des tags : erreur");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

/// Droit de gérer le catalogue, extrait après la session (`Signed`, sans elle : son refus), et qui l'a ; 404 sans ce
/// droit.
pub(crate) struct Admin(pub(crate) CanManageTags, pub(crate) Principal);

impl FromRequestParts<AppState> for Admin {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let Signed { principal, .. } = Signed::from_request_parts(parts, state).await?;
        let can = can_manage_tags(&principal).map_err(|_| StatusCode::NOT_FOUND.into_response())?;
        Ok(Self(can, principal))
    }
}

fn rows(listed: Vec<CatalogueTag>) -> Vec<Row> {
    let slugs: Vec<(TagId, String)> = listed.iter().map(|t| (t.id, t.slug.as_str().to_owned())).collect();
    listed
        .into_iter()
        .map(|tag| {
            let into = tag.merged_into.and_then(|id| slugs.iter().find(|(known, _)| *known == id));
            Row { merged_into: into.map(|(_, slug)| slug.clone()), ..row(tag) }
        })
        .collect()
}

/// La liste avec un refus venu d'une autre page du catalogue.
pub(crate) async fn refused(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    status: StatusCode,
    error: &'static str,
) -> Response {
    show(state, headers, principal, status, Some(error), Draft::empty()).await
}

/// La liste avec le refus d'une décision sur une proposition, montré au-dessus des propositions.
pub(crate) async fn not_decided(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    status: StatusCode,
    error: &'static str,
) -> Response {
    render_list(state, headers, principal, status, (None, Some(error)), Draft::empty()).await
}

/// La page avec le code `status` ; `error` est la clé du message à montrer au-dessus du formulaire, `draft` la saisie.
async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    status: StatusCode,
    error: Option<&'static str>,
    draft: Draft,
) -> Response {
    render_list(state, headers, principal, status, (error, None), draft).await
}

/// `errors` : refus de la création, puis d'une décision sur une proposition.
async fn render_list(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    status: StatusCode,
    (error, proposal_error): (Option<&'static str>, Option<&'static str>),
    draft: Draft,
) -> Response {
    let Ok(cap) = can_manage_tags(principal) else { return StatusCode::NOT_FOUND.into_response() };
    let listed = async {
        let mut conn = state.pool.acquire().await.map_err(TagCatalogueError::from)?;
        Ok::<_, TagCatalogueError>((tags::list(&mut conn).await?, tag_proposals::pending(&mut conn, &cap).await?))
    };
    let (rows, proposals) = match listed.await {
        Ok((listed, pending)) => (rows(listed), pending.into_iter().map(tag_proposals_page::item).collect()),
        Err(error) => return internal(&error),
    };
    let mut res = with_nav(state, headers, principal, "/admin/tags", |tr, csrf_token, nav| {
        render(&TagsPage { tr, nav, csrf_token, rows, error, draft, proposals, proposal_error })
    })
    .await;
    if res.status().is_success() {
        *res.status_mut() = status;
    }
    res
}

pub(crate) async fn page(State(state): State<AppState>, Admin(_, principal): Admin, headers: HeaderMap) -> Response {
    show(&state, &headers, &principal, StatusCode::OK, None, Draft::empty()).await
}

/// Valeur du champ `name` (la première), vide s'il manque ; au plus `FORM_MAX_FIELDS` champs lus.
pub(crate) fn field(form: &[u8], name: &str) -> String {
    field_among(form, name, limits::FORM_MAX_FIELDS)
}

/// De même, avec la borne propre à ce formulaire.
pub(crate) fn field_among(form: &[u8], name: &str, max: usize) -> String {
    url::form_urlencoded::parse(form)
        .take(max)
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
        .unwrap_or_default()
}

pub(crate) async fn create(
    State(state): State<AppState>,
    Admin(cap, principal): Admin,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let draft = Draft::read(&form);
    let parsed = (
        TagSlug::parse(&draft.slug),
        TagLabels::parse(&draft.fr, &draft.ar, &draft.en),
        TagColor::parse(&field(&form, "color")),
    );
    let (Ok(slug), Ok(labels), Ok(color)) = parsed else {
        return show(&state, &headers, &principal, StatusCode::UNPROCESSABLE_ENTITY, Some("admin-tags-invalid"), draft)
            .await;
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
            show(&state, &headers, &principal, StatusCode::CONFLICT, Some("admin-tags-taken"), draft).await
        }
        Err(TagCatalogueError::CatalogueFull) => {
            show(&state, &headers, &principal, StatusCode::CONFLICT, Some("admin-tags-full"), draft).await
        }
        Err(error) => internal(&error),
    }
}

pub(crate) async fn archive(state: State<AppState>, cap: Admin, id: Path<String>, body: Bytes) -> Response {
    set_state(state, cap, id, body, TagState::Archived).await
}

pub(crate) async fn restore(state: State<AppState>, cap: Admin, id: Path<String>, body: Bytes) -> Response {
    set_state(state, cap, id, body, TagState::Active).await
}

async fn set_state(
    State(state): State<AppState>,
    Admin(cap, _): Admin,
    Path(id): Path<String>,
    _body: Bytes,
    wanted: TagState,
) -> Response {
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
        // Restaurer une étiquette fusionnée : la fusion ne se défait pas.
        Err(TagCatalogueError::NotActive) => StatusCode::CONFLICT.into_response(),
        Err(error) => internal(&error),
    }
}
