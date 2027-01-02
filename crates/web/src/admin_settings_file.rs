//! Page `/admin/settings-file` (P2-T42b, SPEC F-ADMIN-6) : télécharger les réglages, ou reprendre ceux d'une autre installation. Un
//! administrateur télécharge (D17) ; un propriétaire reprend un fichier, après avoir vu avant et après, avec sa clé (D20).

use askama::Template;
use axum::Json;
use axum::body::Bytes;
use axum::extract::{RawQuery, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::accent::Accent;
use domain::authz::{Principal, can_change_sensitive_settings, can_change_settings};
use domain::inbox::neutralize_bidi;
use domain::languages::Languages;
use domain::limits;
use domain::organisation::Organisation;
use domain::pause::Pauses;
use domain::routing::{FollowUps, Routing};
use domain::service_settings::{BOT_REVIEW, Everyday, Field, ImageRoom, Lasting, Reminders, SessionRule};
use domain::settings_copy::SettingsCopy;
use kb::settings_file::{self, FileError};
use serde::Deserialize;
use store::conversation::RepoError;
use store::service_settings::copy::{CopyError, apply, current, mark, zone_known};
use store::service_settings::{SaveError, SettingsReauth, sessions_ended};
use store::sessions::ReauthPurpose;

use crate::admin_home::spoken;
use crate::admin_settings::{field, internal, touched};
use crate::inbox::Nav;
use crate::login::refused;
use crate::reauth::presented;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

/// Un réglage que le fichier changerait.
struct Row {
    label: String,
    before: String,
    after: String,
    /// Éléments que la nouvelle durée emporterait tout de suite.
    now: Option<String>,
}

/// Ce que l'enregistrement fait à la politique de confidentialité publique.
enum Policy {
    Same,
    /// Sans association, elle n'était pas en ligne.
    Published,
    Changed,
}

struct Review {
    rows: Vec<Row>,
    /// Le fichier tel que le serveur l'a compris, et l'empreinte des réglages comparés : ce que la clé confirme.
    content: String,
    seen: String,
    policy: Policy,
    /// Une durée de fermeture ou de suppression change.
    lasting: bool,
    never_closed: bool,
    /// Les vieilles demandes deviendront anonymes.
    anonymise: bool,
    /// Connexions que la nouvelle durée arrêterait, si elle change.
    ended: Option<i64>,
}

enum Shown {
    Nothing,
    Refused(String),
    /// Le fichier donne les réglages en vigueur.
    Same,
    Review(Box<Review>),
}

#[derive(Template)]
#[template(path = "admin_settings_file.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    saved: bool,
    owner: bool,
    max: usize,
    shown: Shown,
}

/// Clé du libellé d'un réglage ou d'un groupe du fichier.
fn label(name: &str) -> String {
    let key = match name {
        "tool_name" => "tool-name",
        "accent" => "org-accent",
        "languages" => "org-languages",
        "time_zone" => "org-zone",
        "team_hours" => "org-hours",
        "routing" => "settings-routing",
        "follow_ups" => "settings-follow",
        "signatures" => "settings-signature",
        "everyday" => "settings-everyday",
        "reminders" => "settings-reminders",
        "pauses" => "settings-pauses",
        "lasting" => "settings-lasting",
        "sessions" => "sessions-title",
        "settings" => "settings-title",
        "name" | "address" | "contact" | "host" | "mail_host" | "backup_days" | "outside_eu" => {
            return format!("org-{name}");
        }
        _ => return crate::admin_settings::label(name),
    };
    key.to_owned()
}

fn why(tr: &i18n::Tr<'_>, error: FileError) -> String {
    match error {
        FileError::TooLarge => tr.msg("file-large"),
        FileError::Unreadable { .. } | FileError::OtherKind => tr.msg("file-other"),
        FileError::Newer => tr.msg("file-newer"),
        FileError::Refused(name) => tr.with("file-refused", tr.msg(&label(name))),
    }
}

fn languages(languages: &Languages) -> [String; 2] {
    let name = |code: &str| languages.offered().iter().find(|l| l.code == code).map_or("", |l| l.name).to_owned();
    let offered: Vec<_> = languages.offered().iter().map(|language| language.name).collect();
    [offered.join(" · "), name(languages.default_code())]
}

/// Les champs de l'association, dans l'ordre de la page « Organisation » ; tous vides sans association.
fn organisation(tr: &i18n::Tr<'_>, organisation: Option<&Organisation>) -> [(&'static str, String); 7] {
    let typed = organisation.map(Organisation::typed).unwrap_or_default();
    let outside = organisation.map(|_| tr.msg(if typed.outside_eu { "file-yes" } else { "file-no" }));
    [
        ("name", typed.name),
        ("address", typed.address),
        ("contact", typed.contact),
        ("host", typed.host),
        ("mail_host", typed.mail_host),
        ("backup_days", typed.backup_days),
        ("outside_eu", outside.unwrap_or_default()),
    ]
}

fn numbers<const N: usize>(
    tr: &i18n::Tr<'_>,
    fields: &'static [Field; N],
    values: [u32; N],
) -> Vec<(&'static str, String)> {
    fields.iter().zip(values).map(|(field, value)| (field.name, spoken(tr, field, value))).collect()
}

/// Chaque réglage et sa valeur en toutes lettres, toujours dans le même ordre.
fn values(tr: &i18n::Tr<'_>, copy: &SettingsCopy) -> Vec<(&'static str, String)> {
    let [offered, default] = languages(&copy.languages);
    let mut all = vec![
        ("tool_name", copy.tool.chosen().unwrap_or_default().to_owned()),
        ("accent", copy.accent.map(Accent::hex).unwrap_or_default()),
        ("languages", offered),
        ("language-default", default),
        ("time_zone", copy.zone.spoken()),
        ("team_hours", copy.hours.spoken(tr.lang()).unwrap_or_default()),
    ];
    all.extend(organisation(tr, copy.organisation.as_ref()));
    let signatures = copy.signatures.texts().map(|text| text.unwrap_or_default().to_owned());
    all.extend(["signature_fr", "signature_ar", "signature_en"].into_iter().zip(signatures));
    all.push(("routing", tr.msg(if copy.routing == Routing::On { "hub-routing-on" } else { "hub-routing-off" })));
    let follow = if copy.follow_ups == FollowUps::SamePerson { "settings-follow-same" } else { "settings-follow-new" };
    all.push(("follow_ups", tr.msg(follow)));
    all.extend(numbers(tr, &Everyday::FIELDS, copy.everyday.values()));
    all.extend(numbers(tr, &Reminders::FIELDS, copy.reminders.values()));
    all.extend(numbers(tr, &Pauses::FIELDS, copy.pauses.values()));
    all.push((BOT_REVIEW.name, spoken(tr, &BOT_REVIEW, copy.bot_review.days())));
    all.extend(numbers(tr, &ImageRoom::FIELDS, copy.images.values()));
    all.extend(numbers(tr, &Lasting::FIELDS, copy.lasting.values()));
    all.extend(numbers(tr, &SessionRule::FIELDS, copy.sessions.values()));
    all
}

/// Les lignes du tableau : seulement ce qui change. `touched` : dans l'ordre de `Lasting::FIELDS`.
fn rows(tr: &i18n::Tr<'_>, (old, new): (&SettingsCopy, &SettingsCopy), touched: [Option<i64>; 10]) -> Vec<Row> {
    let said = |text: String| if text.is_empty() { tr.msg("file-empty") } else { neutralize_bidi(&text) };
    let changed = values(tr, old).into_iter().zip(values(tr, new)).filter(|(old, new)| old != new);
    changed
        .map(|((name, before), (_, after))| Row {
            // L'unité est dans la valeur : « (heures) » ne sert que devant un champ vide.
            label: match name {
                "language-default" => tr.msg("org-language-default"),
                _ => tr.msg(&label(name)).split(" (").next().unwrap_or_default().to_owned(),
            },
            before: said(before),
            after: said(after),
            now: Lasting::FIELDS
                .iter()
                .zip(touched)
                .find(|(field, _)| field.name == name)
                .map(|(_, count)| count.map_or_else(|| tr.msg("settings-not-counted"), |count| count.to_string())),
        })
        .collect()
}

#[derive(Debug, thiserror::Error)]
enum ReviewError {
    #[error(transparent)]
    File(#[from] FileError),
    #[error(transparent)]
    Repo(#[from] RepoError),
}

/// Ce que ce fichier changerait ; rien n'est enregistré.
async fn compare(state: &AppState, tr: &i18n::Tr<'_>, file: &str) -> Result<Review, ReviewError> {
    let mut conn = state.pool.acquire().await.map_err(RepoError::from)?;
    let old = current(&mut conn, &state.service).await?;
    let new = settings_file::read(file, &old)?;
    if new.zone != old.zone && !zone_known(&mut *conn, &new.zone).await? {
        return Err(FileError::Refused("time_zone").into());
    }
    let ended = match new.sessions == old.sessions {
        true => None,
        false => Some(sessions_ended(&mut conn, new.sessions, state.clock.now()).await?),
    };
    drop(conn);
    let lasting = new.lasting != old.lasting;
    let touched = if lasting { touched(state, new.lasting).await? } else { [None; 10] };
    let policy = match (&old.organisation, &new.organisation) {
        (None, Some(_)) => Policy::Published,
        (Some(before), Some(after)) if lasting || before != after => Policy::Changed,
        _ => Policy::Same,
    };
    let [close, _, sent, ..] = new.lasting.values();
    Ok(Review {
        rows: rows(tr, (&old, &new), touched),
        content: settings_file::write(&new)?,
        seen: mark(&old)?,
        policy,
        lasting,
        never_closed: close == 0 && sent > 0,
        anonymise: new.lasting.kept().anonymise().is_some(),
        ended,
    })
}

async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    (status, saved, shown): (StatusCode, bool, Shown),
) -> Response {
    let owner = can_change_sensitive_settings(principal).is_ok();
    let max = limits::SETTINGS_FILE_MAX_BYTES;
    let mut res = with_nav(state, headers, principal, "/admin/settings-file", |tr, csrf_token, nav| {
        render(&Page { tr, nav, csrf_token, purpose: "sensitive_settings", saved, owner, max, shown })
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
    let saved = query.as_deref() == Some("saved=1");
    show(&state, &headers, &principal, (StatusCode::OK, saved, Shown::Nothing)).await
}

pub(crate) async fn download(State(state): State<AppState>, Signed { principal, .. }: Signed) -> Response {
    if can_change_settings(&principal).is_err() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let file = async {
        let copy = current(&mut *state.pool.acquire().await.map_err(RepoError::from)?, &state.service).await?;
        Ok::<_, ReviewError>(settings_file::write(&copy)?)
    };
    let file = match file.await {
        Ok(file) => file,
        Err(error) => return internal(&error),
    };
    let named =
        [(CONTENT_TYPE, "application/json"), (CONTENT_DISPOSITION, "attachment; filename=\"waqf-settings.json\"")];
    no_store((named, file).into_response())
}

pub(crate) async fn review(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    if can_change_sensitive_settings(&principal).is_err() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let tr = state.i18n.negotiate(&headers);
    let answer = match compare(&state, &tr, &field(&form, "content")).await {
        Ok(review) if review.rows.is_empty() => (StatusCode::OK, false, Shown::Same),
        Ok(review) => (StatusCode::OK, false, Shown::Review(Box::new(review))),
        Err(ReviewError::File(error)) => (StatusCode::UNPROCESSABLE_ENTITY, false, Shown::Refused(why(&tr, error))),
        Err(error) => return internal(&error),
    };
    show(&state, &headers, &principal, answer).await
}

#[derive(Deserialize)]
pub(crate) struct FileRequest {
    content: String,
    seen: String,
}

pub(crate) async fn save(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<FileRequest>,
) -> Response {
    let Ok(cap) = can_change_sensitive_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(token) = presented(&headers, ReauthPurpose::SensitiveSettings) else { return refused(&state, &headers) };
    let reauth = SettingsReauth { session: &session, token: &token };
    let saved = async {
        let mut conn = state.pool.acquire().await?;
        apply(&mut conn, &cap, reauth, &state.service, (&req.content, &req.seen), state.clock.now()).await
    };
    match saved.await {
        Ok(_) => {}
        Err(CopyError::Save(SaveError::Stale)) => return StatusCode::CONFLICT.into_response(),
        Err(CopyError::Save(SaveError::Reauth)) => return refused(&state, &headers),
        Err(CopyError::File(_) | CopyError::Save(SaveError::Zone)) => {
            return StatusCode::UNPROCESSABLE_ENTITY.into_response();
        }
        Err(error) => return internal(&error),
    }
    // Enregistré : si cette lecture échoue, la tâche des échéances la refait dans la minute.
    if let Err(error) = state.service.reload(&state.pool).await {
        tracing::warn!(%error, "réglages repris, mais pas encore relus");
    }
    no_store(StatusCode::NO_CONTENT.into_response())
}

#[cfg(test)]
mod tests {
    use super::label;

    /// Un refus qui ne nomme aucun réglage précis garde un nom lisible, celui de la page des réglages.
    #[test]
    fn ac_p2_t42_settings_file_unnamed_refusal_labelled() {
        assert_eq!(label("settings"), "settings-title");
        assert_eq!(label("raw_days"), "setting-raw_days");
    }
}
