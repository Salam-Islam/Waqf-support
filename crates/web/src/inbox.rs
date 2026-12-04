//! Liste de l'inbox (P1-T8a, SPEC F-INBOX-1), en lecture seule pour tout rôle connecté. Un `viewer` ne voit aucune
//! conversation sensible : la vue *Sensibles* lui répond 404. Textes reçus sans contrôle bidirectionnel, chacun dans
//! un `<bdi>`, échappés par askama ; l'adresse du contact est toujours à côté de son nom affiché.

use askama::Template;
use axum::extract::State;
use axum::http::header::LOCATION;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::authz::{ReadScope, read_scope};
use domain::inbox::{InboxView, neutralize_bidi};
use domain::{ConversationNumber, ConversationPrefix};
use store::inbox::{self, InboxRow};

use crate::session::signed_in;
use crate::{AppState, assets, i18n, render, with_csrf};

struct Row {
    number: String,
    subject: String,
    contact: String,
    email: String,
    status: &'static str,
    assignee: String,
    updated: String,
    marks: Vec<&'static str>,
}

impl Row {
    fn of(row: InboxRow, prefix: &ConversationPrefix) -> Self {
        let number = u64::try_from(row.number).ok().and_then(|n| ConversationNumber::new(n).ok());
        let marks = [
            (row.sensitive, "mark-sensitive"),
            (row.suspicious, "mark-suspicious"),
            (row.sender_mismatch, "mark-sender-mismatch"),
            (row.from_junk, "mark-from-junk"),
        ];
        Self {
            number: number.map(|n| n.to_text(prefix)).unwrap_or_default(),
            subject: neutralize_bidi(&row.subject),
            contact: neutralize_bidi(row.contact_name.as_deref().unwrap_or_default()),
            email: neutralize_bidi(row.contact_email.as_deref().unwrap_or_default()),
            status: status_key(&row.status),
            assignee: neutralize_bidi(row.assignee.as_deref().unwrap_or_default()),
            updated: row.updated,
            marks: marks.into_iter().filter(|(on, _)| *on).map(|(_, key)| key).collect(),
        }
    }
}

fn status_key(status: &str) -> &'static str {
    match status {
        "open" => "status-open",
        "pending" => "status-pending",
        "snoozed" => "status-snoozed",
        "resolved" => "status-resolved",
        "closed" => "status-closed",
        _ => "status-spam",
    }
}

#[derive(Template)]
#[template(path = "inbox.html")]
struct InboxPage<'a> {
    tr: i18n::Tr<'a>,
    csrf_token: String,
    view: &'static str,
    title: String,
    /// Nom dans l'URL et clé de traduction de chaque vue visible.
    views: Vec<(&'static str, String)>,
    rows: Vec<Row>,
    next: Option<String>,
}

pub(crate) async fn page(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let (mut view, mut after) = (Some(InboxView::Unassigned), None);
    for (key, value) in url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()) {
        match key.as_ref() {
            "view" => view = InboxView::parse(&value),
            "after" => after = Some(ConversationNumber::parse(&value, prefix).ok()),
            _ => {}
        }
    }
    let principal = match signed_in(&state, &headers).await {
        Ok(Some((_, principal))) => principal,
        Ok(None) => return (StatusCode::SEE_OTHER, [(LOCATION, HeaderValue::from_static("/login"))]).into_response(),
        Err(error) => {
            tracing::error!(%error, "inbox : session illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let scope = read_scope(&principal);
    let visible = |v: &InboxView| scope == ReadScope::All || *v != InboxView::Sensitive;
    let (Some(view), Some(after)) = (view.filter(visible), after.map_or(Some(None), |a| a.map(Some))) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let listed = async { inbox::list(&mut *state.pool.acquire().await?, view, scope, principal.agent(), after).await };
    let page = match listed.await {
        Ok(page) => page,
        Err(error) => {
            tracing::error!(%error, "inbox illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let next = page.next.and_then(|n| ConversationNumber::new(u64::try_from(n).ok()?).ok()).map(|n| n.to_text(prefix));
    let rows = page.rows.into_iter().map(|row| Row::of(row, prefix)).collect();
    let key = |v: InboxView| (v.as_str(), format!("view-{}", v.as_str()));
    let views = InboxView::ALL.into_iter().filter(visible).map(key).collect();
    with_csrf(&state, &headers, |tr, csrf_token| {
        render(&InboxPage { tr, csrf_token, view: view.as_str(), title: key(view).1, views, rows, next })
    })
}
