//! Page `/c/{numéro}/history` (P1-T15b, SPEC F-CONTACT-2) : toutes les demandes de la même personne, la plus récente
//! d'abord, par pages de `limits::HISTORY_PAGE_MAX` (curseur `?before=` : numéro de la dernière demande affichée).
//! Même lecture que la page d'une demande (agent connecté). Adresse non confirmée (F-WIDGET-4b) : le nombre seulement.

use askama::Template;
use axum::extract::{Path, State};
use axum::http::header::LOCATION;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::ConversationNumber;
use domain::inbox::neutralize_bidi;
use store::inbox::{self, AddressHistory, HistoryRow};

use crate::session::signed_in;
use crate::{AppState, assets, i18n, render, with_csrf};

/// Ligne du tableau, déjà prête pour l'affichage.
struct Row {
    number: String,
    subject: String,
    /// Clé de traduction du statut.
    status: &'static str,
    unconfirmed: bool,
    assignee: String,
    received: String,
    current: bool,
}

#[derive(Template)]
#[template(path = "history.html")]
struct HistoryPage<'a> {
    tr: i18n::Tr<'a>,
    csrf_token: String,
    /// Numéro de la demande d'où l'on vient (`WS-12`).
    number: String,
    /// `Some(n)` : adresse non confirmée, `n` autres demandes, rien d'autre.
    hidden: Option<i64>,
    total: i64,
    rows: Vec<Row>,
    /// Curseur de la page suivante ; `first` : on est sur la première page.
    next: Option<String>,
    first: bool,
}

fn row(r: HistoryRow, current: &str, prefix: &domain::ConversationPrefix) -> Option<Row> {
    let number = ConversationNumber::new(u64::try_from(r.number).ok()?).ok()?.to_text(prefix);
    Some(Row {
        current: number == current,
        number,
        subject: neutralize_bidi(&r.subject),
        status: crate::inbox::status_key(&r.status)?,
        unconfirmed: r.unconfirmed,
        assignee: neutralize_bidi(r.assignee_name.as_deref().unwrap_or_default()),
        received: r.received,
    })
}

pub(crate) async fn page(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(number): Path<String>,
    uri: Uri,
) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let Ok(number) = ConversationNumber::parse(&number, prefix) else { return StatusCode::NOT_FOUND.into_response() };
    // `?before=` absent : première page ; présent mais illisible : 404, comme un numéro illisible.
    let before = url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
        .find(|(key, _)| key == "before")
        .map(|(_, value)| ConversationNumber::parse(&value, prefix));
    let before = match before {
        None => None,
        Some(Ok(before)) => Some(before),
        Some(Err(_)) => return StatusCode::NOT_FOUND.into_response(),
    };
    match signed_in(&state, &headers).await {
        Ok(Some(_)) => {}
        Ok(None) => return (StatusCode::SEE_OTHER, [(LOCATION, HeaderValue::from_static("/login"))]).into_response(),
        Err(error) => {
            tracing::error!(%error, "historique : session illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    }
    let found = async {
        let mut conn = state.pool.acquire().await?;
        inbox::address_history(&mut conn, number, before).await
    };
    let history = match found.await {
        Ok(Some(history)) => history,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "historique illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let current = number.to_text(prefix);
    let (hidden, total, rows, next) = match history {
        AddressHistory::Hidden { others } => (Some(others), 0, Vec::new(), None),
        AddressHistory::Listed { total, rows, next } => {
            let next =
                next.and_then(|n| ConversationNumber::new(u64::try_from(n).ok()?).ok()).map(|n| n.to_text(prefix));
            (None, total, rows.into_iter().filter_map(|r| row(r, &current, prefix)).collect(), next)
        }
    };
    let first = before.is_none();
    with_csrf(&state, &headers, |tr, csrf_token| {
        render(&HistoryPage { tr, csrf_token, number: current, hidden, total, rows, next, first })
    })
}
