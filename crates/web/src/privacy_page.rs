//! Politique de confidentialité (P2-T34, SPEC F-GDPR-2) : `GET /privacy/{fr|ar|en}`. Un texte neutre, rempli par ce que
//! l'association a saisi (`admin_organisation`) et par les durées de conservation en vigueur : la page ne promet que ce que
//! l'outil fait. 404 tant que rien n'est saisi. Ni cookie, ni script ; mêmes limites que le centre d'aide public.

use askama::Template;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::limits;
use domain::organisation::Typed;
use store::service_settings::{self, Privacy};

use crate::contact_form::Peer;
use crate::help_media::noindex;
use crate::help_public::refused;
use crate::{AppState, assets, i18n, no_store, render};

/// Adresse de la politique dans une langue livrée.
pub(crate) fn address(lang: &str) -> String {
    format!("/privacy/{lang}")
}

#[derive(Template)]
#[template(path = "confidentialite.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    lang: &'static str,
    dir: &'static str,
    noindex: bool,
    org: Typed,
    updated: String,
    /// Une IA peut lire les messages : la page le dit.
    ai: bool,
    /// Ce qui est gardé, et combien de temps.
    kept: Vec<(&'static str, String)>,
}

pub(crate) async fn page(
    State(state): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    Path(lang): Path<String>,
) -> Response {
    let Some(lang) = i18n::shipped(&lang) else { return StatusCode::NOT_FOUND.into_response() };
    noindex(no_store(match read(&state, &headers, peer, lang).await {
        Ok(page) => render(&page),
        Err(status) => refused(state.i18n.of_address(lang), status),
    }))
}

async fn read<'a>(
    state: &'a AppState,
    headers: &HeaderMap,
    peer: Peer,
    lang: &'static str,
) -> Result<Page<'a>, StatusCode> {
    state.help.pages.hit(state, headers, peer)?;
    let live = state.service.clone();
    let read =
        state.help.read(&state.pool, move |conn| Box::pin(async move { service_settings::privacy(conn, &live).await }));
    let Privacy { organisation: stored, settings, ai_on, ai_kept } = read.await?;
    let org = stored.organisation.ok_or(StatusCode::NOT_FOUND)?;
    let tr = state.i18n.of_address(lang);
    let [_, raw, sent] = settings.lasting().values();
    let raw = if raw == 0 { tr.msg("privacy-kept-asked") } else { tr.with("privacy-kept-received", raw) };
    let sent = if sent == 0 { tr.msg("privacy-kept-asked") } else { tr.with("privacy-kept-closed", sent) };
    let days = |time: std::time::Duration| time.as_secs() / 86_400;
    // Des mois pleins, arrondis vers le bas : 731 et 1 096 jours, bissextiles comprises.
    let months = |time| days(time) / 30;
    let mut kept = vec![
        ("privacy-keep-request", tr.msg("privacy-kept-asked")),
        ("privacy-keep-received", tr.with("privacy-kept-files", days(limits::ATTACHMENT_RETENTION))),
        ("privacy-keep-raw", raw),
        ("privacy-keep-mailbox", tr.msg("privacy-kept-mailbox")),
        ("privacy-keep-sent", sent),
        ("privacy-keep-link", tr.with("privacy-kept-link", days(limits::TRACKING_TOKEN_VALIDITY))),
        ("privacy-keep-list-email", tr.with("privacy-kept-list-email", months(limits::BOT_LIST_EMAIL_KEEP))),
        ("privacy-keep-list", tr.with("privacy-kept-list", months(limits::BOT_LIST_SETTLED_KEEP))),
        ("privacy-keep-feedback", tr.with("settings-days", days(limits::ARTICLE_FEEDBACK_KEEP))),
        ("privacy-keep-backups", tr.with("privacy-kept-most", org.backup_days())),
    ];
    // Éteinte, l'IA ne lit plus rien, mais ses derniers textes restent jusqu'à leur terme.
    if ai_on || ai_kept {
        kept.push(("privacy-keep-ai", tr.with("privacy-kept-most", days(limits::DRAFT_KEEP))));
    }
    let updated = tr.day(&stored.updated.unwrap_or_default());
    Ok(Page { lang, dir: tr.dir(), noindex: true, org: org.typed(), updated, kept, ai: ai_on, tr })
}
