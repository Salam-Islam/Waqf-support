//! Page `/admin/emails` (P1-T2, audit M1) : les emails reçus que l'outil n'a pas pu traiter, en lecture seule, réservée aux
//! administrateurs (`store::inbound::unprocessed` exige `CanReception`, D23). Aucune donnée personnelle : ni expéditeur, ni sujet,
//! ni empreinte. Un agent connecté qui n'est pas admin reçoit 404, un visiteur non connecté est renvoyé à la connexion.

use askama::Template;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::can_reception;
use domain::limits;
use domain::mailbox::MailFolder;
use store::inbound::{self, Unprocessed, UnprocessedIssue};

use crate::inbox::Nav;
use crate::session::Signed;
use crate::{AppState, assets, i18n, render, with_nav};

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
    nav: Nav,
    csrf_token: String,
    rows: Vec<Row>,
    max: usize,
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

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
) -> Response {
    let Ok(cap) = can_reception(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let max = limits::UNPROCESSED_EMAILS_PAGE_MAX;
    let rows = match inbound::unprocessed(&state.pool, &cap, max).await {
        Ok(listed) => listed.into_iter().map(row).collect(),
        Err(error) => return internal(&error),
    };
    with_nav(&state, &headers, &principal, "/admin/emails", |tr, csrf_token, nav| {
        render(&EmailsPage { nav, tr, csrf_token, rows, max: usize::from(max) })
    })
    .await
}
