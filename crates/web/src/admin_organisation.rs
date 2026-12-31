//! Page `/admin/organisation` (P2-T34, SPEC F-GDPR-2, D17) : l'association dit qui elle est, et la politique de
//! confidentialité (`privacy_page`) est en ligne dès que tout est rempli. Tout vider la retire, sauf si le formulaire du
//! site y mène. Le nom de l'outil, son logo et sa couleur (P2-T35, F-ADMIN-3), les langues proposées (P2-T41), le fuseau et les
//! horaires de l'équipe (P2-T32c) s'y règlent à part.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::ArticleImageId;
use domain::accent::{Accent, AccentError, Shades};
use domain::authz::{Principal, can_change_settings};
use domain::display_name::DisplayNameError;
use domain::languages::{Languages, LanguagesError, SHIPPED};
use domain::limits;
use domain::organisation::{Organisation, OrganisationError, Typed};
use domain::team_hours::{Opening, TeamHours};
use domain::time_zone::TimeZone;
use domain::tool_name::ToolName;
use store::conversation::RepoError;
use store::service_settings::logo::{Candidate, logo, logo_candidate};
use store::service_settings::team_hours::{save_team_hours, team_hours};
use store::service_settings::{
    SaveError, Saved, accent, languages, organisation, save_accent, save_languages, save_organisation, save_time_zone,
    save_tool_name, time_zone, tool_name,
};

use crate::admin_settings::{field, internal};
use crate::inbox::Nav;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, privacy_page, render, with_nav};

/// Jeton `--action` clair : la couleur d'origine, montrée dans le champ tant qu'aucune n'est choisie.
const ORIGINAL: &str = "#2743b8";

/// Les sept formulaires de la page. Un enregistrement ne remplace que le sien : la saisie de l'autre reste.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    Name,
    Logo,
    Accent,
    Languages,
    Zone,
    Hours,
    Policy,
}

#[derive(Clone, Copy)]
enum Notice {
    Saved,
    Unchanged,
    Stale,
    /// Le formulaire du site mène à la politique : elle reste.
    Needed,
    /// Le champ refusé, et pourquoi.
    Wrong(&'static str, OrganisationError),
    WrongName(DisplayNameError),
    WrongAccent(AccentError),
    WrongLanguages(LanguagesError),
    /// Fuseau illisible ou inconnu de la base.
    WrongZone,
    /// Le rang du jour refusé (lundi : 0).
    WrongHours(usize),
}

impl Notice {
    fn text(self, tr: &i18n::Tr<'_>) -> String {
        match self {
            Self::Saved => tr.msg("settings-saved"),
            Self::Unchanged => tr.msg("settings-unchanged"),
            Self::Stale => tr.msg("settings-stale"),
            Self::Needed => tr.msg("org-needed"),
            Self::WrongZone => tr.msg("org-zone-unknown"),
            Self::WrongHours(rank) => tr.with("org-hours-order", tr.msg(&format!("reports-day-{rank}"))),
            Self::WrongAccent(AccentError::Unreadable(_)) => tr.msg("org-accent-pale"),
            Self::WrongAccent(AccentError::Form) => tr.msg("org-accent-form"),
            Self::WrongLanguages(LanguagesError::Empty) => tr.msg("org-languages-empty"),
            Self::WrongLanguages(_) => tr.msg("org-languages-default"),
            Self::WrongName(DisplayNameError::TooLong) => tr.with("org-long", tr.msg("tool-name")),
            Self::WrongName(_) => tr.with("settings-signature-forbidden", tr.msg("tool-name")),
            Self::Wrong(name, error) => {
                let why = match error {
                    OrganisationError::Missing => "org-missing",
                    OrganisationError::TooLong => "org-long",
                    OrganisationError::TooManyLines => "settings-signature-lines",
                    OrganisationError::Forbidden => "settings-signature-forbidden",
                    OrganisationError::Email => "org-email",
                    OrganisationError::Days => "settings-out-of-range",
                };
                tr.with(why, tr.msg(&format!("org-{name}")))
            }
        }
    }

    fn is_error(self) -> bool {
        !matches!(self, Self::Saved | Self::Unchanged)
    }

    fn is_on(self, field: &str) -> bool {
        match self {
            Self::Wrong(name, _) => name == field,
            Self::WrongName(_) => field == "tool_name",
            Self::WrongZone => field == "time_zone",
            Self::WrongAccent(_) => field == "accent",
            Self::WrongLanguages(LanguagesError::Empty) => field == "language",
            Self::WrongLanguages(_) => field == "default_language",
            _ => false,
        }
    }
}

/// Un jour du formulaire des horaires, tel que tapé.
struct Day {
    open: bool,
    from: String,
    until: String,
    /// Le message d'erreur parle de ce jour.
    refused: bool,
}

impl Day {
    /// Un jour fermé propose des heures courantes : le cocher suffit.
    fn of(opening: Option<Opening>) -> Self {
        let times = opening.map(|opening| [opening.from(), opening.until()].map(|time| time.to_string()));
        let [from, until] = times.unwrap_or_else(|| ["09:00", "18:00"].map(str::to_owned));
        Self { open: opening.is_some(), from, until, refused: false }
    }
}

/// La semaine d'un formulaire. En trop, les champs sont ignorés : sept jours de trois champs, la version et le jeton.
fn typed_days(form: &[u8]) -> (i64, [Day; 7]) {
    let pairs: Vec<_> = url::form_urlencoded::parse(form).collect();
    let value = |name: &str| pairs.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_ref()).unwrap_or("");
    let days = std::array::from_fn(|rank| Day {
        open: pairs.iter().any(|(key, value)| key == "day" && *value == rank.to_string()),
        from: value(&format!("from_{rank}")).to_owned(),
        until: value(&format!("until_{rank}")).to_owned(),
        refused: false,
    });
    (value("hours_version").parse().unwrap_or(-1), days)
}

/// Les heures d'un jour non coché ne comptent pas.
fn team_hours_of(days: &[Day; 7]) -> Result<TeamHours, usize> {
    let mut read = [None; 7];
    for (rank, (slot, day)) in read.iter_mut().zip(days).enumerate().filter(|(_, (_, day))| day.open) {
        *slot = Some(Opening::new(&day.from, &day.until).map_err(|_| rank)?);
    }
    Ok(TeamHours::new(read))
}

#[derive(Template)]
#[template(path = "admin_organisation.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    notice: Option<(Part, Notice)>,
    version: i64,
    typed: Typed,
    tool_version: i64,
    tool_name: String,
    logo_version: i64,
    /// Un envoi prêt, à choisir ou non.
    candidate: Option<ArticleImageId>,
    accent_version: i64,
    /// Celle du champ : en vigueur, ou proposée à la place d'une couleur refusée.
    accent: String,
    /// Les teintes en vigueur ; `None` : couleur d'origine.
    shades: Option<[Shades; 2]>,
    languages_version: i64,
    /// Codes cochés, et celui de la langue par défaut.
    languages: (Vec<String>, String),
    zone_version: i64,
    zone: TimeZone,
    zones: Vec<String>,
    hours_version: i64,
    days: [Day; 7],
    /// Ce que le public lit des horaires enregistrés.
    hours_said: Option<String>,
    /// Adresse de la politique, quand elle est en ligne.
    online: Option<String>,
}

impl Page<'_> {
    fn speaks(&self, code: &str) -> bool {
        self.languages.0.iter().any(|spoken| spoken == code)
    }

    fn wrong(&self, field: &str) -> bool {
        self.notice.is_some_and(|(_, notice)| notice.is_on(field))
    }

    /// Le message du formulaire `part`.
    fn said(&self, part: Part) -> Option<Notice> {
        self.notice.filter(|(about, _)| *about == part).map(|(_, notice)| notice)
    }
}

/// Une saisie refusée et la version de sa page.
enum Draft {
    Organisation(i64, Typed),
    Name(i64, String),
    /// Un logo envoyé, montré avant d'être choisi.
    Logo(ArticleImageId),
    /// La couleur proposée ; `None` : celle en vigueur.
    Accent(i64, Option<Accent>),
    Languages(i64, (Vec<String>, String)),
    /// Le fuseau refusé n'est pas dans la liste : celui en vigueur revient.
    Zone(i64),
    Hours(i64, Box<[Day; 7]>),
}

/// `draft` : montré à la place de ce qui est en base.
async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    status: StatusCode,
    notice: Option<(Part, Notice)>,
    draft: Option<Draft>,
) -> Response {
    let read = async {
        let mut conn = state.pool.acquire().await?;
        let stored = organisation(&mut conn).await?;
        let (name, zone) = (tool_name(&mut *conn).await?, time_zone(&mut *conn).await?);
        let (spoken, colour) = (languages(&mut *conn).await?, accent(&mut *conn).await?);
        let (_, logo_version) = logo(&mut *conn).await?;
        let ((hours, _), [hours_version, _]) = team_hours(&mut *conn).await?;
        drop(conn);
        let zones = store::notices::time_zones(&state.pool).await?;
        Ok::<_, RepoError>((stored, name, (logo_version, colour), spoken, (zone, zones), (hours, hours_version)))
    };
    let (stored, name, (logo_version, colour), spoken, (zone, mut zones), (hours, mut hours_version)) = match read.await
    {
        Ok(stored) => stored,
        Err(error) => return internal(&error),
    };
    let ((name, tool_version), (colour, mut accent_version)) = (name, colour);
    let ((spoken, mut languages_version), (zone, mut zone_version)) = (spoken, zone);
    // Celui en vigueur reste montré, même si la base ne le propose plus.
    if !zones.iter().any(|name| name == zone.as_str()) {
        zones.insert(0, zone.as_str().to_owned());
    }
    let online = stored.organisation.is_some();
    let current = stored.organisation.as_ref().map(Organisation::typed).unwrap_or_default();
    let (mut version, mut typed) = (stored.version, current);
    let (mut tool_version, mut tool_name) = (tool_version, name.chosen().unwrap_or_default().to_owned());
    let mut languages = (spoken.codes().into_iter().map(str::to_owned).collect(), spoken.default_code().to_owned());
    let (mut field_colour, mut candidate) = (colour, None);
    let mut days = hours.days().map(Day::of);
    match draft {
        Some(Draft::Organisation(seen, draft)) => (version, typed) = (seen, draft),
        Some(Draft::Name(seen, draft)) => (tool_version, tool_name) = (seen, draft),
        Some(Draft::Logo(id)) => candidate = Some(id),
        Some(Draft::Accent(seen, proposed)) => (accent_version, field_colour) = (seen, proposed.or(colour)),
        Some(Draft::Languages(seen, draft)) => (languages_version, languages) = (seen, draft),
        Some(Draft::Zone(seen)) => zone_version = seen,
        Some(Draft::Hours(seen, draft)) => (hours_version, days) = (seen, *draft),
        None => {}
    }
    let mut res = with_nav(state, headers, principal, "/admin/organisation", |tr, csrf_token, nav| {
        let online = online.then(|| privacy_page::address(tr.lang()));
        let hours_said = hours.sentence(&zone, tr.lang());
        render(&Page {
            tr,
            nav,
            csrf_token,
            notice,
            version,
            typed,
            tool_version,
            tool_name,
            logo_version,
            candidate,
            accent_version,
            accent: field_colour.map_or_else(|| ORIGINAL.to_owned(), Accent::hex),
            shades: colour.map(|colour| [colour.light(), colour.dark()]),
            languages_version,
            languages,
            zone_version,
            zone,
            zones,
            hours_version,
            days,
            hours_said,
            online,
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
    RawQuery(query): RawQuery,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    // Retour de l'enregistrement des langues ou de la couleur, qui changent toute la page.
    let notice = match query.as_deref() {
        Some("saved=1") => Some((Part::Languages, Notice::Saved)),
        Some("saved=accent") => Some((Part::Accent, Notice::Saved)),
        _ => None,
    };
    // Un logo envoyé, une fois sa copie prête ; sinon la page ordinaire.
    let sent = query.as_deref().and_then(|query| query.strip_prefix("logo="));
    let draft = match sent.and_then(|id| ArticleImageId::parse(id).ok()) {
        None => None,
        Some(id) => match logo_candidate(&state.pool, &cap, id).await {
            Ok(Some(Candidate::Ready(_))) => Some(Draft::Logo(id)),
            Ok(_) => None,
            Err(error) => return internal(&error),
        },
    };
    show(&state, &headers, &principal, StatusCode::OK, notice, draft).await
}

pub(crate) async fn save(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    // Sans version lisible, la page est tenue pour périmée.
    let seen = field(&form, "version").parse().unwrap_or(-1);
    let typed = Typed {
        name: field(&form, "name"),
        address: field(&form, "address"),
        contact: field(&form, "contact"),
        host: field(&form, "host"),
        mail_host: field(&form, "mail_host"),
        backup_days: field(&form, "backup_days"),
        outside_eu: !field(&form, "outside_eu").is_empty(),
    };
    let refuse = async |notice, typed| {
        let (code, draft) = (StatusCode::UNPROCESSABLE_ENTITY, Some(Draft::Organisation(seen, typed)));
        show(&state, &headers, &principal, code, Some((Part::Policy, notice)), draft).await
    };
    let new = match Organisation::parse(&typed) {
        Ok(new) => new,
        Err((name, error)) => return refuse(Notice::Wrong(name, error), typed).await,
    };
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        save_organisation(&mut conn, &cap, (new.as_ref(), &state.door.server()), seen, state.clock.now()).await
    };
    match saved.await {
        Err(SaveError::Policy) => refuse(Notice::Needed, typed).await,
        saved => outcome(&state, &headers, &principal, Part::Policy, saved).await,
    }
}

/// La page après un enregistrement.
pub(crate) async fn outcome(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    part: Part,
    saved: Result<Saved, SaveError>,
) -> Response {
    let (code, notice) = match saved {
        Ok(Saved::Changed) => (StatusCode::OK, Notice::Saved),
        Ok(Saved::Unchanged) => (StatusCode::OK, Notice::Unchanged),
        Err(SaveError::Stale) => (StatusCode::CONFLICT, Notice::Stale),
        Err(error) => return internal(&error),
    };
    show(state, headers, principal, code, Some((part, notice)), None).await
}

/// `POST /admin/organisation/tool-name` : le nom de l'outil ; vide, celui d'origine revient.
pub(crate) async fn save_name(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let (seen, typed) = (field(&form, "tool_version").parse().unwrap_or(-1), field(&form, "tool_name"));
    let new = match ToolName::parse(&typed) {
        Ok(new) => new,
        Err(error) => {
            let (code, notice) = (StatusCode::UNPROCESSABLE_ENTITY, Notice::WrongName(error));
            return show(
                &state,
                &headers,
                &principal,
                code,
                Some((Part::Name, notice)),
                Some(Draft::Name(seen, typed)),
            )
            .await;
        }
    };
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        save_tool_name(&mut conn, &cap, &state.service, new, seen).await
    };
    outcome(&state, &headers, &principal, Part::Name, saved.await).await
}

/// `POST /admin/organisation/accent` : la couleur de l'organisation (P2-T35b), ou celle d'origine (`original`).
pub(crate) async fn save_accent_colour(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let seen = field(&form, "accent_version").parse().unwrap_or(-1);
    let new = if field(&form, "original").is_empty() {
        match Accent::parse(&field(&form, "accent")) {
            Ok(new) => Some(new),
            Err(error) => {
                let proposed = if let AccentError::Unreadable(closest) = error { Some(closest) } else { None };
                let (code, notice) =
                    (StatusCode::UNPROCESSABLE_ENTITY, Some((Part::Accent, Notice::WrongAccent(error))));
                return show(&state, &headers, &principal, code, notice, Some(Draft::Accent(seen, proposed))).await;
            }
        }
    } else {
        None
    };
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        save_accent(&mut conn, &cap, &state.service, new, seen).await
    };
    match saved.await {
        // Toute la page change de couleur : elle revient entière.
        Ok(Saved::Changed) => no_store([("HX-Redirect", "/admin/organisation?saved=accent")].into_response()),
        saved => outcome(&state, &headers, &principal, Part::Accent, saved).await,
    }
}

/// `POST /admin/organisation/languages` : les langues proposées au public et à l'équipe, et celle par défaut (P2-T41).
pub(crate) async fn save_spoken(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let seen = field(&form, "languages_version").parse().unwrap_or(-1);
    // Une de plus que les langues de l'outil suffit à refuser une liste gonflée.
    let checked = url::form_urlencoded::parse(&form).filter(|(name, _)| name == "language").take(SHIPPED.len() + 1);
    let typed = (checked.map(|(_, code)| code.into_owned()).collect::<Vec<_>>(), field(&form, "default_language"));
    let new = match Languages::new(&typed.0, &typed.1) {
        Ok(new) => new,
        Err(error) => {
            let (code, notice) =
                (StatusCode::UNPROCESSABLE_ENTITY, Some((Part::Languages, Notice::WrongLanguages(error))));
            return show(&state, &headers, &principal, code, notice, Some(Draft::Languages(seen, typed))).await;
        }
    };
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        save_languages(&mut conn, &cap, &state.service, new, seen).await
    };
    match saved.await {
        // Le menu du profil et la langue de l'écran suivent aussi : toute la page revient.
        Ok(Saved::Changed) => no_store([("HX-Redirect", "/admin/organisation?saved=1")].into_response()),
        saved => outcome(&state, &headers, &principal, Part::Languages, saved).await,
    }
}

/// `POST /admin/organisation/time-zone` : le fuseau des chiffres de l'équipe (P2-T40a).
pub(crate) async fn save_zone(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let seen = field(&form, "zone_version").parse().unwrap_or(-1);
    let saved = async {
        let new = TimeZone::parse(&field(&form, "time_zone")).map_err(|_| SaveError::Zone)?;
        let mut conn = state.pool.acquire().await?;
        save_time_zone(&mut conn, &cap, &state.service, &new, seen).await
    };
    match saved.await {
        Err(SaveError::Zone) => {
            let (code, notice) = (StatusCode::UNPROCESSABLE_ENTITY, Some((Part::Zone, Notice::WrongZone)));
            show(&state, &headers, &principal, code, notice, Some(Draft::Zone(seen))).await
        }
        saved => outcome(&state, &headers, &principal, Part::Zone, saved).await,
    }
}

/// `POST /admin/organisation/team-hours` : quand l'équipe répond (P2-T32c). Aucun jour coché : plus rien ne se montre au public.
pub(crate) async fn save_hours(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let (seen, mut days) = typed_days(&form);
    let new = match team_hours_of(&days) {
        Ok(new) => new,
        Err(rank) => {
            days.iter_mut().skip(rank).take(1).for_each(|day| day.refused = true);
            let (code, notice) = (StatusCode::UNPROCESSABLE_ENTITY, Some((Part::Hours, Notice::WrongHours(rank))));
            return show(&state, &headers, &principal, code, notice, Some(Draft::Hours(seen, Box::new(days)))).await;
        }
    };
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        save_team_hours(&mut conn, &cap, &state.service, new, seen).await
    };
    outcome(&state, &headers, &principal, Part::Hours, saved.await).await
}
