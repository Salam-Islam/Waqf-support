//! Page `/admin/public` (P2-T37a, F-ADMIN-1, D17) : ce que le public trouve. Le centre d'aide (éteint, aperçu, public), le
//! bot (P2-T37d) et le formulaire de contact (ouvert, boîte, sites, adresses jetables) s'y règlent sans redémarrer ; jamais
//! enregistrés, ils suivent la configuration du serveur. Ouvrir au public est au propriétaire (D20) ; fermer, à un administrateur aussi.

use askama::Template;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{Principal, can_change_sensitive_settings, can_change_settings};
use domain::contact_form::{DisposableDomains, DomainListError};
use domain::public_site::{FormSettings, FormState, PublicBot};
use domain::{EmailAddress, limits};
use store::conversation::RepoError;
use store::mailboxes::{self, MailboxError};
use store::service_settings::{SaveError, Saved, organisation, save_contact_form, save_help_center, save_public_bot};

use crate::admin_settings::{field, internal};
use crate::bot_page::Door;
use crate::contact_form::{ContactForm, ContactFormError};
use crate::inbox::Nav;
use crate::session::Signed;
use crate::{AppState, HelpCenter, assets, i18n, render, with_nav};

/// Les trois formulaires de la page. Un enregistrement ne remplace que le sien : la saisie des autres reste.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Help,
    Bot,
    Form,
}

enum Notice {
    Saved,
    Unchanged,
    Stale,
    OwnerOnly,
    /// Aucun état choisi.
    Mode,
    /// La configuration du serveur décide pour le bot.
    Server,
    /// La base ne se lit pas au rôle `app_ro` : aucune version du bot ne se contrôle.
    Reader,
    /// Aucune boîte choisie, ou une boîte hors service.
    Mailbox,
    /// Le serveur n'envoie pas les accusés de réception.
    Acks,
    /// Aucune politique de confidentialité à montrer.
    Policy,
    ManySites,
    ManyDomains,
    /// La ligne refusée.
    Site(String),
    Domain(String),
}

impl Notice {
    fn text(&self, tr: &i18n::Tr<'_>) -> String {
        match self {
            Self::Saved => tr.msg("settings-saved"),
            Self::Unchanged => tr.msg("settings-unchanged"),
            Self::Stale => tr.msg("settings-stale"),
            Self::OwnerOnly => tr.msg("public-owner"),
            Self::Mode => tr.msg("public-mode"),
            Self::Server => tr.msg("public-bot-server"),
            Self::Reader => tr.msg("public-bot-reader"),
            Self::Mailbox => tr.msg("public-mailbox-missing"),
            Self::Acks => tr.msg("public-no-acks"),
            Self::Policy => tr.msg("public-no-policy"),
            Self::ManySites => tr.with("public-many-sites", limits::WIDGET_ORIGINS_MAX),
            Self::ManyDomains => tr.with("public-many-domains", limits::WIDGET_DISPOSABLE_DOMAINS_MAX),
            Self::Site(line) => tr.with("public-bad-site", line.clone()),
            Self::Domain(line) => tr.with("public-bad-domain", line.clone()),
        }
    }

    fn is_error(&self) -> bool {
        !matches!(self, Self::Saved | Self::Unchanged)
    }

    fn is_on(&self, field: &str) -> bool {
        match self {
            Self::Mode => field == "help",
            Self::Mailbox => field == "mailbox",
            Self::ManySites | Self::Site(_) => field == "sites",
            Self::ManyDomains | Self::Domain(_) => field == "disposable",
            Self::Acks | Self::Policy => field == "open",
            Self::Saved | Self::Unchanged | Self::Stale | Self::OwnerOnly | Self::Server | Self::Reader => false,
        }
    }
}

/// Le formulaire tel que tapé.
#[derive(Clone)]
struct Typed {
    version: i64,
    open: bool,
    mailbox: String,
    sites: String,
    disposable: String,
}

impl Typed {
    fn read(form: &[u8]) -> Self {
        Self {
            // Sans version lisible, la page est tenue pour périmée.
            version: field(form, "form_version").parse().unwrap_or(-1),
            open: !field(form, "open").is_empty(),
            mailbox: field(form, "mailbox"),
            sites: field(form, "sites"),
            disposable: field(form, "disposable"),
        }
    }

    fn stored(form: &FormSettings, version: i64) -> Self {
        Self {
            version,
            open: form.state.is_open(),
            mailbox: form.state.mailbox().map(|address| address.as_str().to_owned()).unwrap_or_default(),
            sites: form.sites.join("\n"),
            disposable: form.disposable.join("\n"),
        }
    }

    fn parse(&self) -> Result<FormSettings, Notice> {
        let mailbox = EmailAddress::parse(&self.mailbox).ok();
        let state = match (self.open, mailbox) {
            (true, mailbox) => FormState::Open(mailbox.ok_or(Notice::Mailbox)?),
            (false, mailbox) => FormState::Closed(mailbox),
        };
        // Un site tapé sans protocole est en `https`.
        let whole = |line: &str| if line.contains("://") { line.to_owned() } else { format!("https://{line}") };
        let sites: Vec<String> = lines(&self.sites).map(whole).collect();
        let refused = |list: &[String], rank: usize| list.get(rank.saturating_sub(1)).cloned().unwrap_or_default();
        let sites = ContactForm::origins(&sites).map_err(|error| match error {
            ContactFormError::Origin(rank) => Notice::Site(refused(&sites, rank)),
            _ => Notice::ManySites,
        })?;
        let domains: Vec<String> = lines(&self.disposable).map(str::to_owned).collect();
        let disposable = DisposableDomains::parse(&domains).map_err(|error| match error {
            DomainListError::Invalid { entry } => Notice::Domain(refused(&domains, entry)),
            DomainListError::TooMany => Notice::ManyDomains,
        })?;
        let sites = sites.iter().map(|site| site.as_str().to_owned()).collect();
        Ok(FormSettings { state, sites, disposable: disposable.to_sorted() })
    }
}

fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim).filter(|line| !line.is_empty())
}

#[derive(Template)]
#[template(path = "admin_public.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    notice: Option<(Part, Notice)>,
    /// Peut-il ouvrir au public ?
    owner: bool,
    help_version: i64,
    help: HelpCenter,
    bot_version: i64,
    /// `None` : le serveur décide, avec le bot d'exemple (`example`) ou rien.
    bot: Option<PublicBot>,
    example: bool,
    /// Peut-on l'allumer sur ce serveur ?
    reader: bool,
    form: Typed,
    /// Le formulaire est-il ouvert en ce moment ?
    open: bool,
    /// Un administrateur ne peut pas l'ouvrir : il était fermé.
    locked: bool,
    /// Boîtes en service, et celle déjà choisie (`false` : hors service).
    mailboxes: Vec<(String, bool)>,
    /// Ce qui empêche d'ouvrir le formulaire.
    missing: Option<Notice>,
    /// Adresse de l'outil, pour la ligne à poser sur un site.
    origin: &'a str,
}

impl Page<'_> {
    fn wrong(&self, field: &str) -> bool {
        self.notice.as_ref().is_some_and(|(_, notice)| notice.is_on(field))
    }

    /// Le message du formulaire `part`.
    fn said(&self, part: Part) -> Option<&Notice> {
        self.notice.as_ref().filter(|(about, _)| *about == part).map(|(_, notice)| notice)
    }
}

#[derive(Debug, thiserror::Error)]
enum ReadError {
    #[error(transparent)]
    Repo(#[from] RepoError),
    #[error(transparent)]
    Mailbox(#[from] MailboxError),
}

/// Ce qui manque au serveur ou à l'association pour ouvrir le formulaire.
async fn missing(state: &AppState) -> Result<Option<Notice>, RepoError> {
    if !state.can_open_form() {
        return Ok(Some(Notice::Acks));
    }
    let policy = organisation(&mut *state.pool.acquire().await?).await?.organisation.is_some();
    Ok((state.door.server().our_policy && !policy).then_some(Notice::Policy))
}

/// `typed` : montré à la place de ce qui est en base.
async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    status: StatusCode,
    notice: Option<(Part, Notice)>,
    typed: Option<Typed>,
) -> Response {
    let read = async {
        state.service.reload(&state.pool).await?;
        Ok::<_, ReadError>((missing(state).await?, mailboxes::live(&state.pool).await?))
    };
    let (missing, live) = match read.await {
        Ok(read) => read,
        Err(error) => return internal(&error),
    };
    let site = state.service.site();
    let stored = site.form.as_deref().cloned().unwrap_or_else(|| state.door.server().form);
    let form = typed.unwrap_or_else(|| Typed::stored(&stored, site.form_version));
    let chosen = stored.state.mailbox().map(|address| address.as_str().to_owned());
    let out = chosen.filter(|chosen| !live.contains(chosen)).map(|chosen| (chosen, false));
    let mailboxes: Vec<_> = live.into_iter().map(|address| (address, true)).chain(out).collect();
    let owner = can_change_sensitive_settings(principal).is_ok();
    let (help, open) = (state.help_center(), state.desk().is_some());
    let (bot, reader) = match &*state.bot {
        Door::Server(_) => (None, false),
        door @ Door::Screen { reader, .. } => (Some(door.chosen(&site)), *reader),
    };
    let example = state.bot().is_some_and(|source| !source.is_live());
    let locked = !owner && !stored.state.is_open();
    let mut res = with_nav(state, headers, principal, "/admin/public", |tr, csrf_token, nav| {
        let (help_version, origin) = (site.help_version, state.settings.public_origin.as_str());
        render(&Page {
            tr,
            nav,
            csrf_token,
            notice,
            owner,
            help_version,
            help,
            bot_version: site.bot_version,
            bot,
            example,
            reader,
            form,
            open,
            locked,
            mailboxes,
            missing,
            origin,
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
) -> Response {
    if can_change_settings(&principal).is_err() {
        return StatusCode::NOT_FOUND.into_response();
    }
    show(&state, &headers, &principal, StatusCode::OK, None, None).await
}

/// La page après un enregistrement.
async fn outcome(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    part: Part,
    saved: Result<Saved, SaveError>,
    typed: Option<Typed>,
) -> Response {
    let (code, notice, typed) = match saved {
        Ok(Saved::Changed) => (StatusCode::OK, Notice::Saved, None),
        Ok(Saved::Unchanged) => (StatusCode::OK, Notice::Unchanged, None),
        Err(SaveError::Stale) => (StatusCode::CONFLICT, Notice::Stale, None),
        Err(SaveError::OwnerOnly) => (StatusCode::FORBIDDEN, Notice::OwnerOnly, typed),
        Err(SaveError::Policy) => (StatusCode::UNPROCESSABLE_ENTITY, Notice::Policy, typed),
        Err(SaveError::Mailbox) => (StatusCode::UNPROCESSABLE_ENTITY, Notice::Mailbox, typed),
        Err(error) => return internal(&error),
    };
    show(state, headers, principal, code, Some((part, notice)), typed).await
}

/// `POST /admin/public/help`.
pub(crate) async fn save_help(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let owner = can_change_sensitive_settings(&principal).ok();
    let Some(to) = HelpCenter::parse(&field(&form, "help")) else {
        let code = StatusCode::UNPROCESSABLE_ENTITY;
        return show(&state, &headers, &principal, code, Some((Part::Help, Notice::Mode)), None).await;
    };
    let seen = field(&form, "help_version").parse().unwrap_or(-1);
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        let change = (state.help.server, to);
        save_help_center(&mut conn, (&cap, owner.as_ref()), &state.service, change, seen).await
    };
    outcome(&state, &headers, &principal, Part::Help, saved.await, None).await
}

/// `POST /admin/public/bot` (P2-T37d).
pub(crate) async fn save_bot(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let owner = can_change_sensitive_settings(&principal).ok();
    let refused = match (&*state.bot, PublicBot::parse(&field(&form, "bot"))) {
        (Door::Server(_), _) => Err(Notice::Server),
        (_, None) => Err(Notice::Mode),
        (Door::Screen { reader: false, .. }, Some(PublicBot::Live)) => Err(Notice::Reader),
        (Door::Screen { start, .. }, Some(to)) => Ok((*start, to)),
    };
    let change = match refused {
        Ok(change) => change,
        Err(notice) => {
            let code = StatusCode::UNPROCESSABLE_ENTITY;
            return show(&state, &headers, &principal, code, Some((Part::Bot, notice)), None).await;
        }
    };
    let seen = field(&form, "bot_version").parse().unwrap_or(-1);
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        save_public_bot(&mut conn, (&cap, owner.as_ref()), &state.service, change, seen).await
    };
    outcome(&state, &headers, &principal, Part::Bot, saved.await, None).await
}

/// `POST /admin/public/form`.
pub(crate) async fn save_form(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let owner = can_change_sensitive_settings(&principal).ok();
    let typed = Typed::read(&form);
    let refuse = async |notice, typed| {
        let code = StatusCode::UNPROCESSABLE_ENTITY;
        show(&state, &headers, &principal, code, Some((Part::Form, notice)), Some(typed)).await
    };
    let new = match typed.parse() {
        Ok(new) => new,
        Err(notice) => return refuse(notice, typed).await,
    };
    if new.state.is_open() && !state.can_open_form() {
        return refuse(Notice::Acks, typed).await;
    }
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        let server = state.door.server();
        let change = (&server, new);
        save_contact_form(&mut conn, (&cap, owner.as_ref()), &state.service, change, typed.version).await
    };
    let saved = saved.await;
    outcome(&state, &headers, &principal, Part::Form, saved, Some(typed)).await
}
