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
use crate::{AiPlace, AppState, assets, i18n, no_store, render};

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
    /// Une IA peut lire les messages : la page le dit, et où elle est.
    ai: Option<AiPlace>,
    /// Elle lit aussi chaque nouvelle demande dès son arrivée.
    ai_arrivals: bool,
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
    let (live, model) = (state.service.clone(), state.ai.clone());
    let read = state.help.read(&state.pool, move |conn| {
        Box::pin(async move {
            Ok::<_, store::conversation::RepoError>((
                service_settings::privacy(conn, &live).await?,
                AiPlace::now(model.as_ref(), conn).await?,
            ))
        })
    });
    let (Privacy { organisation: stored, settings, ai_on, ai_arrivals, ai_kept }, place) = read.await?;
    // Allumée pour la seule voix (`[voice]` sans `[ai]`), aucune IA ne lit un message.
    let ai_on = ai_on && (state.ai.is_some() || state.voice.is_none());
    let org = stored.organisation.ok_or(StatusCode::NOT_FOUND)?;
    let tr = state.i18n.of_address(lang);
    let [_, raw, sent, received, list_email, list_settled, _, feedback, _, anonymised] = settings.lasting().values();
    let raw = if raw == 0 { tr.msg("privacy-kept-asked") } else { tr.with("privacy-kept-received", raw) };
    let sent = if sent == 0 { tr.msg("privacy-kept-asked") } else { tr.with("privacy-kept-closed", sent) };
    let received = if received == 0 { tr.msg("privacy-kept-asked") } else { tr.with("privacy-kept-files", received) };
    let request =
        if anonymised == 0 { tr.msg("privacy-kept-asked") } else { tr.with("privacy-kept-request", anonymised) };
    let days = |time: std::time::Duration| time.as_secs() / 86_400;
    let mut kept = vec![
        ("privacy-keep-request", request),
        ("privacy-keep-received", received),
        ("privacy-keep-raw", raw),
        ("privacy-keep-mailbox", tr.msg("privacy-kept-mailbox")),
        ("privacy-keep-sent", sent),
        ("privacy-keep-link", tr.with("privacy-kept-link", days(limits::TRACKING_TOKEN_VALIDITY))),
        ("privacy-keep-list-email", tr.with("privacy-kept-list-email", list_email)),
        ("privacy-keep-list", tr.with("privacy-kept-list", list_settled)),
        ("privacy-keep-feedback", tr.with("settings-days", feedback)),
        ("privacy-keep-backups", tr.with("privacy-kept-most", org.backup_days())),
    ];
    // Éteinte, l'IA ne lit plus rien, mais ses derniers textes restent jusqu'à leur terme.
    if ai_on || ai_kept {
        kept.push(("privacy-keep-ai", tr.with("privacy-kept-most", days(limits::DRAFT_KEEP))));
    }
    let updated = tr.day(&stored.updated.unwrap_or_default());
    Ok(Page {
        lang,
        dir: tr.dir(),
        noindex: true,
        org: org.typed(),
        updated,
        kept,
        ai: ai_on.then_some(place),
        ai_arrivals: ai_arrivals && state.ai.is_some(),
        tr,
    })
}
