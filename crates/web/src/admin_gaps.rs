//! Page `/admin/gaps` (P2-T10c) : écarts du rapprochement, par jour et par boîte, et réponses retenues en marche
//! parallèle. Lecture seule, réservée à `CanReception`, comme `/admin/emails`. Aucune donnée personnelle.

use askama::Template;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::can_reception;
use domain::limits::{GAP_BOARD_DAYS, GAP_BOARD_ROWS};
use store::gap_board::{self, Board, Gap};

use crate::inbox::Nav;
use crate::session::Signed;
use crate::{AppState, assets, i18n, render, with_nav};

#[derive(Template)]
#[template(path = "admin_gaps.html")]
struct GapsPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    prefix: String,
    board: Board,
    days: i64,
    max: i64,
}

/// Clé de traduction de la sorte d'écart.
fn kind_key(gap: &Gap) -> &'static str {
    match gap.kind.as_str() {
        "missing" => "gaps-missing",
        "unprocessed" => "gaps-unprocessed",
        _ => "gaps-refused",
    }
}

fn folder_key(gap: &Gap) -> &'static str {
    match gap.folder.as_deref() {
        Some("junk") => "admin-emails-folder-junk",
        _ => "admin-emails-folder-inbox",
    }
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
) -> Response {
    let Ok(cap) = can_reception(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let board = match gap_board::read(&state.pool, &cap, state.clock.now()).await {
        Ok(board) => board,
        Err(error) => {
            tracing::error!(%error, "tableau d'écarts : erreur");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let prefix = state.settings.conversation_prefix.as_str().to_owned();
    with_nav(&state, &headers, &principal, "/admin/gaps", |tr, csrf_token, nav| {
        render(&GapsPage { tr, nav, csrf_token, prefix, board, days: GAP_BOARD_DAYS, max: GAP_BOARD_ROWS })
    })
    .await
}
