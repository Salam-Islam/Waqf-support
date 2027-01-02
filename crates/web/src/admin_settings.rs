//! Page `/admin/settings` (P2-T8a, SPEC F-ADMIN-1) : les réglages que l'équipe change sans toucher au serveur. Le
//! quotidien (D17) s'enregistre d'un geste. Ce qui ferme ou supprime pour toujours (D20, propriétaire) passe par une page
//! de confirmation, qui dit combien d'éléments partiraient tout de suite, puis par une ré-authentification.
//! La signature des réponses (P2-T32b) a son formulaire dans le quotidien : même droit, sa propre version.

use std::time::Duration;

use askama::Template;
use axum::Json;
use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{Principal, can_change_sensitive_settings, can_change_settings};
use domain::bot::review::ReviewEvery;
use domain::limits;
use domain::pause::Pauses;
use domain::routing::{FollowUps, Routing};
use domain::service_settings::{ANONYMISE, BOT_REVIEW, Everyday, Field, ImageRoom, Lasting, Reminders, SettingError};
use domain::signature::{SignatureError, Signatures};
use serde::Deserialize;
use store::article_images::held;
use store::conversation::{Aging, PgRepo, RepoError};
use store::service_settings::{
    SaveError, Saved, SettingsReauth, image_room, save_bot_review as store_review, save_everyday, save_image_room,
    save_lasting as store_lasting, save_pauses as store_pauses, save_reminders as store_reminders, save_signatures,
    signatures,
};
use store::sessions::ReauthPurpose;
use store::{anonymise, retention};

use crate::admin_home::{SELDOM, spoken, taken};
use crate::inbox::Nav;
use crate::login::refused;
use crate::reauth::presented;
use crate::session::Signed;
use crate::triage::spoken_pause;
use crate::{AppState, admin_bot_rules, assets, i18n, no_store, render, with_nav};

const EVERYDAY: &[Field; 10] = &Everyday::FIELDS;
const LASTING: &[Field; 10] = &Lasting::FIELDS;
const REMINDERS: &[Field; 5] = &Reminders::FIELDS;
const PAUSES: &[Field; 5] = &Pauses::FIELDS;
const REVIEW: &[Field; 1] = &[BOT_REVIEW];
const IMAGES: &[Field; 2] = &ImageRoom::FIELDS;

/// Un champ prêt pour l'affichage : `value` vide veut dire « jamais » (`Field::never`).
pub(crate) struct Input {
    pub(crate) field: &'static Field,
    pub(crate) label: String,
    pub(crate) value: String,
    pub(crate) wrong: bool,
}

/// Champs des signatures, dans l'ordre de `Signatures` : nom, langue, sens d'écriture.
const SIGNATURES: [(&str, &str, &str); 3] =
    [("signature_fr", "fr", "ltr"), ("signature_ar", "ar", "rtl"), ("signature_en", "en", "ltr")];

struct Sign {
    name: &'static str,
    lang: &'static str,
    dir: &'static str,
    label: String,
    value: String,
    wrong: bool,
}

/// Clé de traduction du libellé d'un réglage.
pub(crate) fn label(name: &str) -> String {
    format!("setting-{name}")
}

/// Message au-dessus d'un formulaire : sa clé, et le réglage dont il parle.
#[derive(Clone, Copy)]
pub(crate) enum Notice {
    Saved,
    /// Assouplissement des protections du bot annulé (P5-T17).
    BotKept,
    Unchanged,
    Stale,
    Wrong(SettingError),
    /// Signature refusée : le nom de son champ, et pourquoi.
    Signature(&'static str, SignatureError),
}

impl Notice {
    fn text(self, tr: &i18n::Tr<'_>) -> String {
        match self {
            Notice::Saved => tr.msg("settings-saved"),
            Notice::BotKept => tr.msg("bot-rules-cancelled"),
            Notice::Unchanged => tr.msg("settings-unchanged"),
            Notice::Stale => tr.msg("settings-stale"),
            Notice::Wrong(SettingError::OutOfRange(name)) => tr.with("settings-out-of-range", tr.msg(&label(name))),
            Notice::Wrong(SettingError::FirstAfterResolution(name)) => {
                tr.with("settings-first-late", tr.msg(&label(name)))
            }
            Notice::Wrong(SettingError::Refused) => tr.msg("settings-refused"),
            Notice::Signature(name, error) => {
                let why = match error {
                    SignatureError::TooLong => "settings-signature-long",
                    SignatureError::TooManyLines => "settings-signature-lines",
                    SignatureError::Forbidden => "settings-signature-forbidden",
                };
                tr.with(why, tr.msg(&label(name)))
            }
        }
    }

    fn is_error(self) -> bool {
        matches!(self, Notice::Stale | Notice::Wrong(_) | Notice::Signature(..))
    }

    /// Le champ à corriger.
    fn wrong(self) -> Option<&'static str> {
        match self {
            Notice::Wrong(SettingError::OutOfRange(name) | SettingError::FirstAfterResolution(name))
            | Notice::Signature(name, _) => Some(name),
            _ => None,
        }
    }
}

#[derive(Template)]
#[template(path = "admin_settings.html")]
struct SettingsPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    notice: Option<Notice>,
    routing: Routing,
    follow_ups: FollowUps,
    version: i64,
    /// Résolution automatique et annulation d'une réponse.
    everyday: Vec<Input>,
    /// Objectifs par priorité, la plus pressée d'abord : libellé, première réponse, résolution.
    targets: Vec<(&'static str, Input, Input)>,
    lasting: Vec<Input>,
    /// Durées qui servent rarement, sous un repli (P1-T29).
    seldom: Vec<Input>,
    /// Rendre anonymes les vieilles demandes (P2-T8b5) : la case, et ses mois.
    anonymise_on: bool,
    anonymise: Option<Input>,
    anonymise_usual: u32,
    /// Seuil « bientôt en retard » et relectures (P2-T40a).
    reminders_version: i64,
    reminders: Vec<Input>,
    /// Durées de « Mettre en pause » (P2-T40a).
    pauses_version: i64,
    pauses: Vec<Input>,
    signature_version: i64,
    signatures: Vec<Sign>,
    signature_max: usize,
    bot: admin_bot_rules::Section,
    /// Jours entre deux revues du bot (P5-T8b3b).
    review: Vec<Input>,
    /// Place des images gardées (P2-T58).
    images_version: i64,
    images: Vec<Input>,
    /// La personne peut changer les réglages sensibles (D20) : fermeture, suppression, protections du bot.
    owner: bool,
    /// Rappels, pauses, signature, revue, images : ce qui est en place, dit sur le repli (P1-T27).
    folded: [String; 5],
    /// Une saisie refusée se lit : les replis restent ouverts.
    unfolded: bool,
}

/// Une ligne de la page de confirmation.
struct Effect {
    label: String,
    before: String,
    after: String,
    /// Éléments déjà au-delà de la nouvelle durée : ils partent en premier, par lots. `None` : seul le serveur de
    /// messagerie peut les compter.
    now: Option<i64>,
    /// Ce qu'il faut savoir avant (clé de traduction).
    warning: Option<&'static str>,
}

/// Ce qu'il faut savoir avant de changer cette durée ; l'anonymisation a son propre avertissement, en rouge.
fn warning(name: &str) -> Option<&'static str> {
    match name {
        "auto_close_hours" => Some("settings-warn-close"),
        "raw_days" => Some("settings-warn-raw"),
        "sent_file_days" => Some("settings-warn-sent"),
        "received_file_days" => Some("settings-warn-received"),
        "mailbox_archive_months" => Some("settings-warn-archive"),
        _ => None,
    }
}

#[derive(Template)]
#[template(path = "admin_settings_confirm.html")]
struct ConfirmPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    /// Les durées qui changent ; toutes, si aucune ne change (jamais enregistrées).
    effects: Vec<Effect>,
    /// Il y a d'autres durées, qui ne changent pas.
    partial: bool,
    version: i64,
    values: Vec<(&'static str, u32)>,
    /// Fichiers envoyés à durée limitée, mais clôture automatique éteinte : aucune demande ne se ferme, rien ne part.
    never_closed: bool,
    /// Les vieilles demandes deviendront anonymes, ce qu'elles ne faisaient pas, ou pas au même âge.
    anonymise: bool,
}

pub(crate) fn internal(error: &dyn std::fmt::Display) -> Response {
    tracing::error!(%error, "page des réglages : erreur");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

/// La valeur d'un champ. Un champ de plus que le quotidien : la version ; le reste n'est pas lu.
pub(crate) fn field(form: &[u8], name: &str) -> String {
    let mut pairs = url::form_urlencoded::parse(form).take(EVERYDAY.len() + 1);
    pairs.find(|(key, _)| key == name).map(|(_, value)| value.into_owned()).unwrap_or_default()
}

/// Les saisies d'un formulaire, telles que tapées (réaffichées après un refus).
pub(crate) fn typed<const N: usize>(fields: &'static [Field; N], form: &[u8]) -> [String; N] {
    std::array::from_fn(|i| fields.get(i).map(|f| field(form, f.name).trim().to_owned()).unwrap_or_default())
}

/// Les nombres d'un formulaire ; vide vaut 0 (« jamais ») où c'est permis.
pub(crate) fn numbers<const N: usize>(
    fields: &'static [Field; N],
    typed: &[String; N],
) -> Result<[u32; N], SettingError> {
    let mut values = [0; N];
    for ((value, field), text) in values.iter_mut().zip(fields).zip(typed) {
        if !(field.never && text.is_empty()) {
            *value = text.parse().map_err(|_| SettingError::OutOfRange(field.name))?;
        }
    }
    Ok(values)
}

pub(crate) fn shown<const N: usize>(fields: &'static [Field; N], values: [u32; N]) -> [String; N] {
    let mut texts = values.map(|value| value.to_string());
    for (text, field) in texts.iter_mut().zip(fields) {
        if field.never && text == "0" {
            text.clear();
        }
    }
    texts
}

/// Ce que la page montre à la place des valeurs en vigueur : la saisie refusée d'un formulaire.
#[derive(Default)]
pub(crate) struct Draft {
    /// Version de la page qui a envoyé la saisie : corriger un champ ne doit pas effacer le changement d'un collègue.
    seen: Option<i64>,
    everyday: Option<[String; 10]>,
    /// La case de l'anonymisation, et les durées.
    lasting: Option<(bool, [String; 10])>,
    /// Version vue et saisie des rappels.
    reminders: Option<(i64, [String; 5])>,
    /// Version vue et saisie des durées de pause.
    pauses: Option<(i64, [String; 5])>,
    /// Version vue et saisie des signatures.
    signatures: Option<(i64, [String; 3])>,
    /// Protections du bot.
    bot: Option<admin_bot_rules::Typed>,
    review: Option<[String; 1]>,
    /// Version vue et saisie de la place des images.
    images: Option<(i64, [String; 2])>,
}

impl Draft {
    pub(crate) fn bot(typed: admin_bot_rules::Typed) -> Self {
        Self { bot: Some(typed), ..Self::default() }
    }
}

pub(crate) async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    status: StatusCode,
    notice: Option<Notice>,
    draft: Draft,
) -> Response {
    let loaded = match state.service.reload(&state.pool).await {
        Ok(loaded) => loaded,
        Err(error) => return internal(&error),
    };
    let set = loaded.settings;
    let version = draft.seen.unwrap_or(loaded.versions.0);
    let read = async {
        let mut conn = state.pool.acquire().await?;
        let routing = store::routing::state(&mut conn).await?;
        let every = store::bot_reviews::every(&mut conn).await?;
        let shared = (routing, store::routing::follow_ups(&mut conn).await?);
        let images = (image_room(&mut *conn).await?, held(&mut *conn).await?);
        Ok::<_, RepoError>((signatures(&mut conn).await?, shared, (every, images)))
    };
    let ((signed, signature_version), (routing, follow_ups), (every, ((room, room_version), held))) = match read.await {
        Ok(((signed, current), shared, beside)) => {
            let typed = draft.signatures.unwrap_or_else(|| (current, signed.texts().map(|t| t.unwrap_or("").into())));
            ((typed.1, typed.0), shared, beside)
        }
        Err(error) => return internal(&error),
    };
    let bot = match admin_bot_rules::section(state, draft.bot).await {
        Ok(bot) => bot,
        Err(error) => return internal(&error),
    };
    let wrong = notice.and_then(Notice::wrong);
    let input = |(field, value): (&'static Field, String)| Input {
        field,
        label: label(field.name),
        value,
        wrong: wrong == Some(field.name),
    };
    let day = draft.everyday.unwrap_or_else(|| shown(EVERYDAY, set.everyday().values()));
    let mut fields = EVERYDAY.iter().zip(day).map(input);
    let everyday: Vec<Input> = fields.by_ref().take(2).collect();
    let mut targets = Vec::new();
    for key in ["priority-low", "priority-normal", "priority-high", "priority-urgent"] {
        if let (Some(first), Some(resolution)) = (fields.next(), fields.next()) {
            targets.insert(0, (key, first, resolution));
        }
    }
    let (anonymise_on, lasting) =
        draft.lasting.unwrap_or_else(|| (set.kept.anonymise().is_some(), shown(LASTING, set.lasting().values())));
    let mut lasting: Vec<Input> = LASTING.iter().zip(lasting).map(input).collect();
    let mut anonymise = lasting.pop();
    if let Some(months) = anonymise.as_mut().filter(|months| !anonymise_on && months.value.is_empty()) {
        months.value = limits::ANONYMISE_USUAL_MONTHS.to_string();
    }
    let (seldom, lasting) = lasting.into_iter().partition(|f: &Input| SELDOM.contains(&f.field.name));
    let (reminders_version, reminders) =
        draft.reminders.unwrap_or_else(|| (loaded.reminders_version, shown(REMINDERS, set.reminders.values())));
    let reminders = REMINDERS.iter().zip(reminders).map(input).collect();
    let (pauses_version, pauses) =
        draft.pauses.unwrap_or_else(|| (loaded.pauses_version, shown(PAUSES, set.pauses.values())));
    let pauses = PAUSES.iter().zip(pauses).map(input).collect();
    let review = draft.review.unwrap_or_else(|| shown(REVIEW, [every.days()]));
    let review = REVIEW.iter().zip(review).map(input).collect();
    let (images_version, images) = draft.images.unwrap_or_else(|| (room_version, shown(IMAGES, room.values())));
    let images = IMAGES.iter().zip(images).map(input).collect();
    let signatures: Vec<Sign> = SIGNATURES
        .into_iter()
        .zip(signed)
        .map(|((name, lang, dir), value)| Sign {
            name,
            lang,
            dir,
            label: label(name),
            value,
            wrong: wrong == Some(name),
        })
        .collect();
    let owner = can_change_sensitive_settings(principal).is_ok();
    let signed_in = signatures.iter().filter(|sign| !sign.value.trim().is_empty()).count();
    let unfolded = notice.is_some_and(Notice::is_error);
    let mut res = with_nav(state, headers, principal, "/admin/settings", |tr, csrf_token, nav| {
        let soon = REMINDERS.iter().zip(set.reminders.values()).next();
        let soon = soon.map(|(field, value)| spoken(&tr, field, value)).unwrap_or_default();
        let offered: Vec<_> = set.pauses.choices().into_iter().map(|pause| spoken_pause(&tr, pause)).collect();
        let folded = [
            tr.with("settings-reminders-now", soon),
            offered.join(" · "),
            tr.with("hub-languages", u32::try_from(signed_in).unwrap_or_default()),
            spoken(&tr, &BOT_REVIEW, every.days()),
            taken(&tr, held, room),
        ];
        render(&SettingsPage {
            tr,
            nav,
            csrf_token,
            notice,
            routing,
            follow_ups,
            version,
            everyday,
            targets,
            lasting,
            seldom,
            anonymise_on,
            anonymise,
            anonymise_usual: limits::ANONYMISE_USUAL_MONTHS,
            reminders_version,
            reminders,
            pauses_version,
            pauses,
            signature_version,
            signatures,
            signature_max: limits::TEAM_SIGNATURE_MAX_CHARS,
            bot,
            review,
            images_version,
            images,
            owner,
            folded,
            unfolded,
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
    if can_change_settings(&principal).is_err() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let notice = (query.as_deref() == Some("saved=1")).then_some(Notice::Saved);
    show(&state, &headers, &principal, StatusCode::OK, notice, Draft::default()).await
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
    let typed = typed(EVERYDAY, &form);
    let new = match numbers(EVERYDAY, &typed).and_then(Everyday::from_values) {
        Ok(new) => new,
        Err(error) => {
            let draft = Draft { seen: Some(seen), everyday: Some(typed), ..Draft::default() };
            let (code, notice) = (StatusCode::UNPROCESSABLE_ENTITY, Some(Notice::Wrong(error)));
            return show(&state, &headers, &principal, code, notice, draft).await;
        }
    };
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        save_everyday(&mut conn, &cap, &state.service, new, seen).await
    };
    let (code, notice) = match saved.await {
        Ok(Saved::Changed) => (StatusCode::OK, Notice::Saved),
        Ok(Saved::Unchanged) => (StatusCode::OK, Notice::Unchanged),
        Err(SaveError::Stale) => (StatusCode::CONFLICT, Notice::Stale),
        Err(error) => return internal(&error),
    };
    show(&state, &headers, &principal, code, Some(notice), Draft::default()).await
}

/// Répartition des nouvelles demandes (P1-T13d) : un bouton qui l'allume ou la coupe.
pub(crate) async fn save_routing(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(to) = Routing::parse(&field(&form, "routing")) else { return StatusCode::BAD_REQUEST.into_response() };
    let saved = async { store::service_settings::save_routing(&mut *state.pool.acquire().await?, &cap, to).await };
    let notice = match saved.await {
        Ok(Saved::Changed) => Notice::Saved,
        Ok(Saved::Unchanged) => Notice::Unchanged,
        Err(error) => return internal(&error),
    };
    show(&state, &headers, &principal, StatusCode::OK, Some(notice), Draft::default()).await
}

/// Suite d'une demande fermée (P1-T24) : un bouton la rend à la même personne, ou la donne comme une demande nouvelle.
pub(crate) async fn save_follow_ups(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(to) = FollowUps::parse(&field(&form, "follow_ups")) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let saved = async { store::service_settings::save_follow_ups(&mut *state.pool.acquire().await?, &cap, to).await };
    let notice = match saved.await {
        Ok(Saved::Changed) => Notice::Saved,
        Ok(Saved::Unchanged) => Notice::Unchanged,
        Err(error) => return internal(&error),
    };
    show(&state, &headers, &principal, StatusCode::OK, Some(notice), Draft::default()).await
}

/// Seuil « bientôt en retard » et relectures (P2-T40a) : enregistrés d'un geste, avec leur propre version.
pub(crate) async fn save_reminders(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let seen = field(&form, "reminders_version").parse().unwrap_or(-1);
    let typed = typed(REMINDERS, &form);
    let new = match numbers(REMINDERS, &typed).and_then(Reminders::from_values) {
        Ok(new) => new,
        Err(error) => {
            let draft = Draft { reminders: Some((seen, typed)), ..Draft::default() };
            let (code, notice) = (StatusCode::UNPROCESSABLE_ENTITY, Some(Notice::Wrong(error)));
            return show(&state, &headers, &principal, code, notice, draft).await;
        }
    };
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        store_reminders(&mut conn, &cap, &state.service, new, seen).await
    };
    let (code, notice) = match saved.await {
        Ok(Saved::Changed) => (StatusCode::OK, Notice::Saved),
        Ok(Saved::Unchanged) => (StatusCode::OK, Notice::Unchanged),
        Err(SaveError::Stale) => (StatusCode::CONFLICT, Notice::Stale),
        Err(error) => return internal(&error),
    };
    show(&state, &headers, &principal, code, Some(notice), Draft::default()).await
}

/// Durées de « Mettre en pause » (P2-T40a) : comme les rappels.
pub(crate) async fn save_pauses(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let seen = field(&form, "pauses_version").parse().unwrap_or(-1);
    let typed = typed(PAUSES, &form);
    let new = match numbers(PAUSES, &typed).and_then(Pauses::from_values) {
        Ok(new) => new,
        Err(error) => {
            let draft = Draft { pauses: Some((seen, typed)), ..Draft::default() };
            let (code, notice) = (StatusCode::UNPROCESSABLE_ENTITY, Some(Notice::Wrong(error)));
            return show(&state, &headers, &principal, code, notice, draft).await;
        }
    };
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        store_pauses(&mut conn, &cap, &state.service, new, seen).await
    };
    let (code, notice) = match saved.await {
        Ok(Saved::Changed) => (StatusCode::OK, Notice::Saved),
        Ok(Saved::Unchanged) => (StatusCode::OK, Notice::Unchanged),
        Err(SaveError::Stale) => (StatusCode::CONFLICT, Notice::Stale),
        Err(error) => return internal(&error),
    };
    show(&state, &headers, &principal, code, Some(notice), Draft::default()).await
}

/// Jours entre deux revues du bot (P5-T8b3b) ; vide : jamais.
pub(crate) async fn save_bot_review(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let typed = typed(REVIEW, &form);
    let every = match numbers(REVIEW, &typed).and_then(|[days]| ReviewEvery::from_days(days)) {
        Ok(every) => every,
        Err(error) => {
            let draft = Draft { review: Some(typed), ..Draft::default() };
            let (code, notice) = (StatusCode::UNPROCESSABLE_ENTITY, Some(Notice::Wrong(error)));
            return show(&state, &headers, &principal, code, notice, draft).await;
        }
    };
    let saved = async { store_review(&mut *state.pool.acquire().await?, &cap, every).await };
    let notice = match saved.await {
        Ok(Saved::Changed) => Notice::Saved,
        Ok(Saved::Unchanged) => Notice::Unchanged,
        Err(error) => return internal(&error),
    };
    show(&state, &headers, &principal, StatusCode::OK, Some(notice), Draft::default()).await
}

/// Place des images gardées (P2-T58) : comme les rappels.
pub(crate) async fn save_images(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let seen = field(&form, "images_version").parse().unwrap_or(-1);
    let typed = typed(IMAGES, &form);
    let new = match numbers(IMAGES, &typed).and_then(ImageRoom::from_values) {
        Ok(new) => new,
        Err(error) => {
            let draft = Draft { images: Some((seen, typed)), ..Draft::default() };
            let (code, notice) = (StatusCode::UNPROCESSABLE_ENTITY, Some(Notice::Wrong(error)));
            return show(&state, &headers, &principal, code, notice, draft).await;
        }
    };
    let saved = async { save_image_room(&mut *state.pool.acquire().await?, &cap, new, seen).await };
    let (code, notice) = match saved.await {
        Ok(Saved::Changed) => (StatusCode::OK, Notice::Saved),
        Ok(Saved::Unchanged) => (StatusCode::OK, Notice::Unchanged),
        Err(SaveError::Stale) => (StatusCode::CONFLICT, Notice::Stale),
        Err(error) => return internal(&error),
    };
    show(&state, &headers, &principal, code, Some(notice), Draft::default()).await
}

/// La signature des réponses (P2-T32b) : enregistrée d'un geste, comme le reste du quotidien.
pub(crate) async fn save_signature(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let seen = field(&form, "signature_version").parse().unwrap_or(-1);
    let typed = SIGNATURES.map(|(name, ..)| field(&form, name));
    let new = match Signatures::parse(typed.each_ref().map(String::as_str)) {
        Ok(new) => new,
        Err((rank, error)) => {
            let name = SIGNATURES.get(rank).map_or("signature_fr", |(name, ..)| name);
            let draft = Draft { signatures: Some((seen, typed)), ..Draft::default() };
            let (code, notice) = (StatusCode::UNPROCESSABLE_ENTITY, Some(Notice::Signature(name, error)));
            return show(&state, &headers, &principal, code, notice, draft).await;
        }
    };
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        save_signatures(&mut conn, &cap, &new, seen).await
    };
    let (code, notice) = match saved.await {
        Ok(Saved::Changed) => (StatusCode::OK, Notice::Saved),
        Ok(Saved::Unchanged) => (StatusCode::OK, Notice::Unchanged),
        Err(SaveError::Stale) => (StatusCode::CONFLICT, Notice::Stale),
        Err(error) => return internal(&error),
    };
    show(&state, &headers, &principal, code, Some(notice), Draft::default()).await
}

/// Ce que chaque durée emporterait tout de suite, dans l'ordre de `Lasting::FIELDS`.
pub(crate) async fn touched(state: &AppState, new: Lasting) -> Result<[Option<i64>; 10], RepoError> {
    let now = state.clock.now();
    let [close, raw, sent, ..] = new.values();
    let cutoff = |hours: u64| (hours > 0).then(|| now.checked_sub(Duration::from_hours(hours)).ok()).flatten();
    let mut counts = [0; 8];
    let [closed, raws, files, kept @ ..] = &mut counts;
    if let Some(cutoff) = cutoff(u64::from(close)) {
        *closed = PgRepo::new(state.pool.clone()).count_aged(Aging::Resolved, cutoff).await?;
    }
    if let Some(cutoff) = cutoff(u64::from(raw) * 24) {
        *raws = retention::due_raws(&state.pool, cutoff).await?.items;
    }
    if let Some(cutoff) = cutoff(u64::from(sent) * 24) {
        *files = retention::due_sent_files(&state.pool, cutoff).await?.items;
    }
    *kept = retention::due_kept(&state.pool, new.kept(), now).await?;
    let anonymised = match new.kept().anonymise().and_then(|keep| now.checked_sub(keep).ok()) {
        Some(before) => anonymise::due(&state.pool, before).await?,
        None => 0,
    };
    // Le rangement des emails se compte au passage.
    let [a, b, c, d, e, f, g, h] = counts.map(Some);
    Ok([a, b, c, d, e, f, g, h, None, Some(anonymised)])
}

/// Les durées du formulaire. L'anonymisation ne vaut que cochée ; cochée, il lui faut ses mois : vide ne veut pas dire « jamais ».
fn lasting(on: bool, typed: &[String; 10]) -> Result<Lasting, SettingError> {
    let [kept @ .., _] = numbers(LASTING, typed)?;
    let [a, b, c, d, e, f, g, h, i] = kept;
    let months = match (on, typed.last()) {
        (true, Some(text)) => text.parse().ok().filter(|months| *months > 0),
        _ => Some(0),
    };
    let months = months.ok_or(SettingError::OutOfRange(ANONYMISE.name))?;
    Lasting::from_values([a, b, c, d, e, f, g, h, i, months])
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
    let form = query.as_deref().unwrap_or_default().as_bytes();
    let (on, typed) = (field(form, "anonymise_on") == "on", typed(LASTING, form));
    let new = match lasting(on, &typed) {
        Ok(new) => new,
        Err(error) => {
            let draft = Draft { lasting: Some((on, typed)), ..Draft::default() };
            let (code, notice) = (StatusCode::UNPROCESSABLE_ENTITY, Some(Notice::Wrong(error)));
            return show(&state, &headers, &principal, code, notice, draft).await;
        }
    };
    let read = async { Ok::<_, RepoError>((state.service.reload(&state.pool).await?, touched(&state, new).await?)) };
    let (old, touched) = match read.await {
        Ok(read) => read,
        Err(error) => return internal(&error),
    };
    // Jamais enregistrées, les mêmes valeurs s'enregistrent : elles ne suivront plus la configuration du serveur.
    if old.versions.1 > 0 && old.settings.lasting() == new {
        return show(&state, &headers, &principal, StatusCode::OK, Some(Notice::Unchanged), Draft::default()).await;
    }
    let version = old.versions.1;
    let [close, _, sent, ..] = new.values();
    let never_closed = close == 0 && sent > 0;
    let (before, after) = (old.settings.lasting().values(), new.values());
    let partial = before != after;
    let anonymise = new.kept().anonymise();
    let anonymise = anonymise.is_some() && anonymise != old.settings.lasting().kept().anonymise();
    with_nav(&state, &headers, &principal, "/admin/settings", |tr, csrf_token, nav| {
        let effects = LASTING
            .iter()
            .zip(before.into_iter().zip(after))
            .zip(touched)
            .filter(|((_, (before, after)), _)| !partial || before != after)
            .map(|((field, (before, after)), now)| Effect {
                label: label(field.name),
                before: spoken(&tr, field, before),
                after: spoken(&tr, field, after),
                now,
                warning: warning(field.name),
            })
            .collect();
        let values = LASTING.iter().map(|field| field.name).zip(after).collect();
        render(&ConfirmPage {
            nav,
            csrf_token,
            purpose: "sensitive_settings",
            effects,
            partial,
            version,
            values,
            never_closed,
            anonymise,
            tr,
        })
    })
    .await
}

#[derive(Deserialize)]
pub(crate) struct LastingRequest {
    version: i64,
    auto_close_hours: u32,
    raw_days: u32,
    sent_file_days: u32,
    received_file_days: u32,
    bot_list_email_months: u32,
    bot_list_settled_months: u32,
    bot_report_days: u32,
    article_feedback_days: u32,
    mailbox_archive_months: u32,
    anonymise_months: u32,
}

pub(crate) async fn save_lasting(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<LastingRequest>,
) -> Response {
    let Ok(cap) = can_change_sensitive_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(token) = presented(&headers, ReauthPurpose::SensitiveSettings) else { return refused(&state, &headers) };
    let new = Lasting::from_values([
        req.auto_close_hours,
        req.raw_days,
        req.sent_file_days,
        req.received_file_days,
        req.bot_list_email_months,
        req.bot_list_settled_months,
        req.bot_report_days,
        req.article_feedback_days,
        req.mailbox_archive_months,
        req.anonymise_months,
    ]);
    let Ok(new) = new else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let reauth = SettingsReauth { session: &session, token: &token };
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        store_lasting(&mut conn, &cap, reauth, &state.service, new, req.version, state.clock.now()).await
    };
    match saved.await {
        Ok(_) => no_store(StatusCode::NO_CONTENT.into_response()),
        Err(SaveError::Stale) => StatusCode::CONFLICT.into_response(),
        Err(SaveError::Reauth) => refused(&state, &headers),
        Err(error) => internal(&error),
    }
}
