//! Page `/admin/emails` (P1-T2, audit M1) : les emails reçus que l'outil n'a pas pu traiter, en lecture seule, réservée aux
//! administrateurs (`store::inbound::unprocessed` exige `CanReception`, D23). Aucune donnée personnelle : ni expéditeur, ni sujet,
//! ni empreinte. Un agent connecté qui n'est pas admin reçoit 404, un visiteur non connecté est renvoyé à la connexion.

use askama::Template;
use axum::extract::State;
use axum::http::header::LOCATION;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::can_reception;
use domain::limits;
use domain::mailbox::MailFolder;
use store::inbound::{self, Unprocessed, UnprocessedIssue};

use crate::session::signed_in;
use crate::{AppState, assets, i18n, render, with_csrf};

/// Ligne du tableau, déjà prête pour l'affichage.
struct Row {
    received_at: String,
    mailbox: String,
    /// Clés de traduction du dossier et de l'issue.
    folder: &'static str,
    issue: &'static str,
    kib: u64,
    id_tail: String,
}

#[derive(Template)]
#[template(path = "admin_emails.html")]
struct EmailsPage<'a> {
    tr: i18n::Tr<'a>,
    csrf_token: String,
    rows: Vec<Row>,
    max: u16,
}

fn row(email: Unprocessed) -> Row {
    let folder = match email.folder {
        MailFolder::Inbox => "admin-emails-folder-inbox",
        MailFolder::Junk => "admin-emails-folder-junk",
    };
    let issue = match email.issue {
        UnprocessedIssue::TooLarge => "admin-emails-issue-too-large",
        UnprocessedIssue::HeadersTooLarge => "admin-emails-issue-headers-too-large",
        UnprocessedIssue::MimeTooDeep => "admin-emails-issue-mime-too-deep",
        UnprocessedIssue::TooManyParts => "admin-emails-issue-too-many-parts",
        UnprocessedIssue::Unparsable => "admin-emails-issue-unparsable",
        UnprocessedIssue::Failed => "admin-emails-issue-failed",
        UnprocessedIssue::Unknown => "admin-emails-issue-unknown",
    };
    Row {
        received_at: email.received_at,
        mailbox: email.mailbox,
        folder,
        issue,
        kib: email.size_bytes.div_ceil(1024),
        id_tail: email.id_tail,
    }
}

fn internal(error: &dyn std::fmt::Display) -> Response {
    tracing::error!(%error, "emails non traités : erreur");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

pub(crate) async fn page(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let principal = match signed_in(&state, &headers).await {
        Ok(Some((_, principal))) => principal,
        Ok(None) => return (StatusCode::SEE_OTHER, [(LOCATION, HeaderValue::from_static("/login"))]).into_response(),
        Err(error) => return internal(&error),
    };
    let Ok(cap) = can_reception(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let max = limits::UNPROCESSED_EMAILS_PAGE_MAX;
    let rows = match inbound::unprocessed(&state.pool, &cap, max).await {
        Ok(listed) => listed.into_iter().map(row).collect(),
        Err(error) => return internal(&error),
    };
    with_csrf(&state, &headers, |tr, csrf_token| render(&EmailsPage { tr, csrf_token, rows, max }))
}
