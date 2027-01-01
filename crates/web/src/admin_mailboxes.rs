//! Pages `/admin/mailboxes` (P2-T38c, SPEC AC-ADMIN-5-2) : les boîtes mail, ajoutées et changées sans redémarrer. Un
//! administrateur les lit ; un propriétaire les change après une page de confirmation et sa clé (D20). Le mot de passe ne
//! passe jamais par l'écran : il se tape sur le serveur (`mailbox-secret.sh`) ou vers le cluster (`create-secrets.sh`), et la page dit seulement s'il y est.

use std::collections::HashMap;

use askama::Template;
use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{Principal, can_change_sensitive_settings, can_change_settings};
use domain::ids::MailboxId;
use domain::inbox::neutralize_bidi;
use domain::mailbox::SecretName;
use domain::mailbox_setup::{Field, MailboxSettings, SmtpPort, Typed};
use domain::public_site::FormState;
use domain::{EmailAddress, limits};
use store::bot::BotStoreError;
use store::bot_rules::RulesError;
use store::mailbox_setup::{self, Mailbox, SetupError};
use store::service_settings::SettingsReauth;
use store::sessions::ReauthPurpose;

use crate::admin_bot_rules::{Moment, moment};
use crate::admin_settings::internal;
use crate::bot_switch::{Lock, lock};
use crate::hosting::mailbox_command;
use crate::inbox::Nav;
use crate::login::refused;
use crate::reauth::presented;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

pub(crate) const PATH: &str = "/admin/mailboxes";

/// Une saisie, celle de l'adresse ou celle du script : au plus un champ de chaque nom.
pub(crate) type Form = HashMap<String, String>;

/// Les champs dans l'ordre de l'écran.
fn fields(typed: &Typed) -> [(&'static str, &str); 9] {
    [
        ("imap_host", &typed.imap_host),
        ("smtp_host", &typed.smtp_host),
        ("smtp_port", &typed.smtp_port),
        ("secret", &typed.secret),
        ("send_user", &typed.send_user),
        ("send_secret", &typed.send_secret),
        ("junk_folder", &typed.junk_folder),
        ("sent_folder", &typed.sent_folder),
        ("authserv_id", &typed.authserv_id),
    ]
}

fn switches(typed: &Typed) -> [(&'static str, bool); 3] {
    [("server_copies", typed.server_copies), ("plus_addressing", typed.plus_addressing), ("enabled", typed.enabled)]
}

fn typed(form: &Form) -> Typed {
    let text = |name: &str| form.get(name).map(|value| value.trim().to_owned()).unwrap_or_default();
    let on = |name: &str| form.get(name).is_some_and(|value| value == "1");
    Typed {
        imap_host: text("imap_host"),
        smtp_host: text("smtp_host"),
        smtp_port: text("smtp_port"),
        secret: text("secret"),
        send_user: text("send_user"),
        send_secret: text("send_secret"),
        junk_folder: text("junk_folder"),
        sent_folder: text("sent_folder"),
        authserv_id: text("authserv_id"),
        server_copies: on("server_copies"),
        plus_addressing: on("plus_addressing"),
        enabled: on("enabled"),
    }
}

/// Un mot de passe attendu sur le serveur.
struct Secret {
    name: String,
    present: bool,
    command: String,
    /// Où la lancer, en clé de traduction.
    how: &'static str,
}

/// Le fichier est-il là, lisible et rempli ? Sa valeur n'est pas gardée.
fn present(state: &AppState, name: &SecretName) -> bool {
    state.mail_secrets.as_deref().is_some_and(|dir| mail::SecretRef::check(name.clone(), dir).is_ok())
}

fn secrets(state: &AppState, settings: &Typed) -> Vec<Secret> {
    let names = [&settings.secret, &settings.send_secret].into_iter().filter_map(|name| SecretName::parse(name).ok());
    let secret = |name: SecretName| {
        let (command, how) = mailbox_command(state.cluster.as_deref(), name.as_str());
        Secret { present: present(state, &name), name: name.as_str().to_owned(), command, how }
    };
    names.map(secret).collect()
}

/// Ce qui manque au serveur pour mettre cette boîte en service, en clé de traduction. Sans ce contrôle, l'application
/// refuserait de redémarrer.
fn missing(state: &AppState, new: &MailboxSettings) -> Option<&'static str> {
    let Some(dir) = state.mail_secrets.as_deref().filter(|_| state.blobs.is_some()) else {
        return Some("mailbox-server-missing");
    };
    if new.secrets().any(|name| !present(state, name)) {
        return Some("mailbox-secret-first");
    }
    let signs = || matches!(mail::reply::ReplyKeys::load(dir), Ok(Some(_)));
    (new.plus_addressing && !signs()).then_some("mailbox-reply-key-missing")
}

/// Le formulaire de contact ouvert par la configuration du serveur répond par cette boîte.
fn server_form_uses(state: &AppState, address: &str) -> bool {
    let server = state.door.server().form.state;
    state.service.site().form.is_none() && matches!(server, FormState::Open(from) if from.as_str() == address)
}

struct Line {
    id: String,
    address: String,
    settings: Typed,
    held: bool,
    secrets: Vec<Secret>,
    received: Option<Moment>,
    sent: Option<Moment>,
}

impl Line {
    /// Les derniers emails passés par la boîte : libellé, quand.
    fn passed(&self) -> [(&'static str, Option<&Moment>); 2] {
        [("mailbox-last-received", self.received.as_ref()), ("mailbox-last-sent", self.sent.as_ref())]
    }

    /// Chaque mot de passe attendu est sur le serveur.
    fn ready(&self) -> bool {
        self.secrets.iter().all(|secret| secret.present)
    }
}

#[derive(Template)]
#[template(path = "admin_mailboxes.html")]
struct ListPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    saved: bool,
    owner: bool,
    lines: Vec<Line>,
}

enum Notice {
    Wrong(Field),
    /// Clé de traduction.
    Said(&'static str),
}

#[derive(Template)]
#[template(path = "admin_mailbox_edit.html")]
struct EditPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    notice: Option<Notice>,
    /// Vide : une boîte neuve.
    id: String,
    address: String,
    version: i64,
    typed: Typed,
}

impl EditPage<'_> {
    fn wrong(&self, name: &str) -> bool {
        matches!(&self.notice, Some(Notice::Wrong(field)) if field.name() == name)
    }

    /// Les réglages facultatifs s'ouvrent s'ils servent, ou si l'un d'eux est refusé.
    fn more(&self) -> bool {
        let mut optional = fields(&self.typed).into_iter().skip(4);
        self.typed.server_copies
            || self.typed.plus_addressing
            || optional.any(|(name, v)| name != "authserv_id" && (!v.is_empty() || self.wrong(name)))
    }
}

/// Une ligne de la confirmation : le champ, avant (`None` : boîte neuve), après.
struct Change {
    label: String,
    before: Option<String>,
    after: String,
    /// Un serveur ou un nom de mot de passe.
    binds: bool,
}

#[derive(Template)]
#[template(path = "admin_mailbox_confirm.html")]
struct ConfirmPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    address: String,
    changes: Vec<Change>,
    /// Ce qui empêche de la mettre en service, en clé de traduction.
    missing: Option<&'static str>,
    secrets: Vec<Secret>,
    /// La boîte entre en service.
    starts: bool,
    /// Un nom de mot de passe est lié à ces serveurs.
    binds: bool,
    hidden: Vec<(&'static str, String)>,
    back: String,
    lock: Option<Lock>,
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    if can_change_settings(&principal).is_err() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let boxes = match mailbox_setup::list(&state.pool, None).await {
        Ok(boxes) => boxes,
        Err(error) => return internal(&error),
    };
    let activity = match mailbox_setup::activity(&state.pool).await {
        Ok(activity) => activity,
        Err(error) => return internal(&error),
    };
    let of = |id: MailboxId| activity.iter().find(|(other, _)| *other == id).map(|(_, activity)| *activity);
    let line = |found: Mailbox| Line {
        received: of(found.id).and_then(|a| a.received).map(moment),
        sent: of(found.id).and_then(|a| a.sent).map(moment),
        id: found.id.to_string(),
        address: neutralize_bidi(&found.address),
        held: found.held,
        secrets: secrets(&state, &found.settings),
        settings: found.settings,
    };
    let lines = boxes.into_iter().map(line).collect();
    let owner = can_change_sensitive_settings(&principal).is_ok();
    let saved = query.as_deref() == Some("saved=1");
    with_nav(&state, &headers, &principal, PATH, |tr, csrf_token, nav| {
        render(&ListPage { tr, nav, csrf_token, saved, owner, lines })
    })
    .await
}

/// La boîte que nomme la saisie (`box` : un champ nommé `id` cacherait l'identifiant du formulaire à htmx) : `None`, une boîte neuve ; `Err`, un numéro inconnu ou une base muette.
pub(crate) async fn named(state: &AppState, form: &Form) -> Result<Option<Mailbox>, StatusCode> {
    let Some(id) = form.get("box").filter(|id| !id.is_empty()) else { return Ok(None) };
    let id = MailboxId::parse(id).map_err(|_| StatusCode::NOT_FOUND)?;
    let found = mailbox_setup::list(&state.pool, Some(id)).await.map_err(|error| internal(&error).status())?.pop();
    found.map(Some).ok_or(StatusCode::NOT_FOUND)
}

pub(crate) fn read(query: Option<String>) -> Form {
    let query = query.unwrap_or_default();
    url::form_urlencoded::parse(query.as_bytes()).into_owned().take(limits::MAILBOX_FORM_FIELDS_MAX).collect()
}

/// Le formulaire d'une boîte, neuve ou connue.
pub(crate) async fn edit(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    if can_change_sensitive_settings(&principal).is_err() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let known = match named(&state, &read(query)).await {
        Ok(known) => known,
        Err(status) => return status.into_response(),
    };
    let typed = match &known {
        Some(found) => found.settings.clone(),
        None => match mailbox_setup::free_secret(&state.pool).await {
            Ok(free) => Typed {
                smtp_port: SmtpPort::Tls.number().to_string(),
                secret: free.unwrap_or_default(),
                ..Typed::default()
            },
            Err(error) => return internal(&error),
        },
    };
    let address = known.as_ref().map(|found| found.address.clone()).unwrap_or_default();
    show(&state, &headers, &principal, (StatusCode::OK, None), (known.as_ref(), address, typed)).await
}

async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    (status, notice): (StatusCode, Option<Notice>),
    (known, address, typed): (Option<&Mailbox>, String, Typed),
) -> Response {
    let id = known.map(|found| found.id.to_string()).unwrap_or_default();
    let version = known.map_or(0, |found| found.version);
    let mut res = with_nav(state, headers, principal, PATH, |tr, csrf_token, nav| {
        render(&EditPage { tr, nav, csrf_token, notice, id, address, version, typed })
    })
    .await;
    if res.status().is_success() {
        *res.status_mut() = status;
    }
    res
}

/// La saisie comprise : son adresse et ses réglages.
fn parsed(known: Option<&Mailbox>, form: &Form) -> Result<(EmailAddress, MailboxSettings), Field> {
    let address = known.map(|found| &found.address).or_else(|| form.get("address")).map(|a| a.trim());
    let address = EmailAddress::parse(address.unwrap_or_default()).map_err(|_| Field::Address)?;
    let typed = typed(form);
    let settings = match known {
        Some(found) => MailboxSettings::parse_change(&found.settings, &typed)?,
        None => MailboxSettings::parse(&typed)?,
    };
    Ok((address, settings))
}

/// Un refus que la personne peut corriger, en clé de traduction.
fn said(error: &SetupError) -> Option<&'static str> {
    match error {
        SetupError::Taken => Some("mailbox-taken"),
        SetupError::OtherServer => Some("mailbox-other-server"),
        SetupError::FormUses => Some("mailbox-form-uses"),
        SetupError::Received => Some("mailbox-received"),
        SetupError::TooMany => Some("mailbox-too-many"),
        SetupError::Rules(RulesError::Stale) => Some("mailbox-stale"),
        SetupError::Rules(_) | SetupError::Unknown => None,
    }
}

/// Ce que la base refuserait, dit avant de demander la clé.
async fn check(
    state: &AppState,
    known: Option<&Mailbox>,
    (address, new): (&EmailAddress, &MailboxSettings),
    form: &Form,
) -> Result<(), SetupError> {
    if known.is_some_and(|found| form.get("version") != Some(&found.version.to_string())) {
        return Err(RulesError::Stale.into());
    }
    if !new.enabled && known.is_some_and(|found| found.settings.enabled) && server_form_uses(state, address.as_str()) {
        return Err(SetupError::FormUses);
    }
    let mut conn = state.pool.acquire().await?;
    mailbox_setup::check(&mut conn, known.map(|found| found.id), (address, new)).await
}

fn changes(tr: &i18n::Tr<'_>, old: Option<&Typed>, new: &Typed) -> Vec<Change> {
    let text = |value: &str| if value.is_empty() { tr.msg("mailbox-unset") } else { neutralize_bidi(value) };
    let word = |on: bool| tr.msg(if on { "audit-yes" } else { "audit-no" });
    let all = |typed: &Typed| -> Vec<(&'static str, String)> {
        let texts = fields(typed).map(|(name, value)| (name, text(value)));
        texts.into_iter().chain(switches(typed).map(|(name, on)| (name, word(on)))).collect()
    };
    let before = old.map(all);
    let row = |(i, (name, after)): (usize, (&str, String))| {
        let before = before.as_ref().and_then(|rows| rows.get(i)).map(|(_, value)| value.clone());
        let changed = before.as_ref() != Some(&after);
        changed.then(|| Change {
            label: tr.msg(&format!("mailbox-f-{name}")),
            before,
            after,
            binds: name.ends_with("_host") || name.contains("secret"),
        })
    };
    all(new).into_iter().enumerate().filter_map(row).collect()
}

/// Page de confirmation : rien n'est encore enregistré.
pub(crate) async fn confirm(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    if can_change_sensitive_settings(&principal).is_err() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let form = read(query);
    let known = match named(&state, &form).await {
        Ok(known) => known,
        Err(status) => return status.into_response(),
    };
    let typed = typed(&form);
    let address = known.as_ref().map(|found| &found.address).or_else(|| form.get("address")).cloned();
    let entry = (known.as_ref(), address.unwrap_or_default(), typed.clone());
    let (address, new) = match parsed(known.as_ref(), &form) {
        Ok(read) => read,
        Err(field) => {
            let answer = (StatusCode::UNPROCESSABLE_ENTITY, Some(Notice::Wrong(field)));
            return show(&state, &headers, &principal, answer, entry).await;
        }
    };
    if let Err(error) = check(&state, known.as_ref(), (&address, &new), &form).await {
        let Some(said) = said(&error) else { return internal(&error) };
        let answer = (StatusCode::CONFLICT, Some(Notice::Said(said)));
        return show(&state, &headers, &principal, answer, entry).await;
    }
    if known.as_ref().is_some_and(|found| found.settings == typed) {
        let answer = (StatusCode::OK, Some(Notice::Said("settings-unchanged")));
        return show(&state, &headers, &principal, answer, entry).await;
    }
    let lock = match lock(&state, principal.agent()).await {
        Ok(lock) => lock,
        Err(error) => return internal(&error),
    };
    let missing = if new.enabled { missing(&state, &new) } else { None };
    let starts = new.enabled && !known.as_ref().is_some_and(|found| found.settings.enabled);
    let id = known.as_ref().map(|found| found.id.to_string()).unwrap_or_default();
    let version = known.as_ref().map_or(0, |found| found.version).to_string();
    let head = [("box", id), ("version", version), ("address", address.as_str().to_owned())];
    let texts = fields(&typed).map(|(name, value)| (name, value.to_owned()));
    let ticks = switches(&typed).map(|(name, on)| (name, if on { "1" } else { "" }.to_owned()));
    let hidden: Vec<_> = head.into_iter().chain(texts).chain(ticks).collect();
    let back =
        url::form_urlencoded::Serializer::new(format!("{PATH}/edit?")).extend_pairs(hidden.iter().take(1)).finish();
    let (address, secrets) = (neutralize_bidi(address.as_str()), secrets(&state, &typed));
    with_nav(&state, &headers, &principal, PATH, |tr, csrf_token, nav| {
        let changes = changes(&tr, known.as_ref().map(|found| &found.settings), &typed);
        let binds = changes.iter().any(|change| change.binds);
        let purpose = "sensitive_settings";
        render(&ConfirmPage {
            tr,
            nav,
            csrf_token,
            purpose,
            address,
            changes,
            missing,
            secrets,
            starts,
            binds,
            hidden,
            back,
            lock,
        })
    })
    .await
}

pub(crate) async fn save(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Json(form): Json<Form>,
) -> Response {
    let Ok(cap) = can_change_sensitive_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(token) = presented(&headers, ReauthPurpose::SensitiveSettings) else { return refused(&state, &headers) };
    let known = match named(&state, &form).await {
        Ok(known) => known,
        Err(status) => return status.into_response(),
    };
    let Ok((address, new)) = parsed(known.as_ref(), &form) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    if new.enabled && missing(&state, &new).is_some() {
        return StatusCode::CONFLICT.into_response();
    }
    let reauth = SettingsReauth { session: &session, token: &token };
    let now = state.clock.now();
    let saved = async {
        check(&state, known.as_ref(), (&address, &new), &form).await?;
        let mut conn = state.pool.acquire().await?;
        match &known {
            None => mailbox_setup::add(&mut conn, &cap, reauth, (&address, &new), now).await.map(|_| ()),
            Some(found) => {
                mailbox_setup::change(&mut conn, &cap, reauth, (found.id, &new), found.version, now).await.map(|_| ())
            }
        }
    };
    match saved.await {
        Ok(()) => no_store(StatusCode::NO_CONTENT.into_response()),
        Err(SetupError::Rules(RulesError::Locked)) => {
            (StatusCode::CONFLICT, [("X-Waqf-Refused", "locked")]).into_response()
        }
        Err(SetupError::Rules(RulesError::Reauth)) => refused(&state, &headers),
        Err(error) if said(&error).is_some() => StatusCode::CONFLICT.into_response(),
        Err(error) => internal(&error),
    }
}

/// Boîtes en service.
pub(crate) async fn in_use(state: &AppState) -> Result<usize, BotStoreError> {
    Ok(mailbox_setup::list(&state.pool, None).await?.iter().filter(|found| found.settings.enabled).count())
}
