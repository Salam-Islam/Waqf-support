//! Le bot comme un visiteur le trouve (P5-T5e, BOT §9) : `GET /bot/site?lang=&version=`, la page d'accueil d'un site inventé, son
//! bouton « Aide » et la fenêtre du bot, en ordinateur ou en téléphone. Pour qui suit le bot, comme l'aperçu : la page n'a aucun texte
//! du bot, la fenêtre est le cadre isolé de `bot_preview`. Rien n'est lu en base ici, rien n'est envoyé.

use askama::Template;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::can_follow_bot;

use crate::bot_page::LANGUAGES;
use crate::bot_preview::language;
use crate::help_history::parameter;
use crate::session::Signed;
use crate::{AppState, assets, i18n, render, with_csrf};

#[derive(Template)]
#[template(path = "bot_site.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    csrf_token: String,
    /// La langue du site inventé, pas celle de l'équipe.
    site: i18n::Tr<'a>,
    example: bool,
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    if can_follow_bot(&principal).is_err() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let asked = parameter(query.as_deref(), "lang");
    let example = parameter(query.as_deref(), "version").as_deref() == Some("example");
    with_csrf(&state, &headers, |tr, csrf_token| {
        let site = state.i18n.of_address(language(asked.as_deref(), tr.lang()));
        render(&Page { tr, csrf_token, site, example })
    })
}
