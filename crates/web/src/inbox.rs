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

use crate::conversation_page::priority_key;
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
    /// Date au format ISO 8601 (UTC) pour l'attribut `datetime`.
    datetime: Option<String>,
    marks: Vec<&'static str>,
    /// Clé de traduction de la priorité, seulement si elle n'est pas « normale ».
    priority: Option<&'static str>,
    preview: Option<String>,
    awaiting_reply: bool,
}

/// `AAAA-MM-JJ HH:MI` (UTC, tel que la base le fournit) en `AAAA-MM-JJTHH:MIZ` ; `None` pour toute autre forme.
pub(crate) fn iso_minute(text: &str) -> Option<String> {
    let (date, time) = text.split_once(' ')?;
    let digits = |s: &str, sep: char| s.chars().all(|c| c.is_ascii_digit() || c == sep);
    (date.len() == 10 && time.len() == 5 && digits(date, '-') && digits(time, ':')).then(|| format!("{date}T{time}Z"))
}

/// Aperçu affiché : sans contrôle bidirectionnel, blancs réduits à une espace ; `None` s'il ne reste rien.
fn preview_text(text: &str) -> Option<String> {
    let line = neutralize_bidi(text).split_whitespace().collect::<Vec<_>>().join(" ");
    (!line.is_empty()).then_some(line)
}

impl Row {
    /// `None` : numéro ou statut incohérent en base.
    fn of(row: InboxRow, prefix: &ConversationPrefix) -> Option<Self> {
        let number = ConversationNumber::new(u64::try_from(row.number).ok()?).ok()?;
        let marks = [
            (row.sensitive, "mark-sensitive"),
            (row.suspicious, "mark-suspicious"),
            (row.sender_mismatch, "mark-sender-mismatch"),
            (row.from_junk, "mark-from-junk"),
        ];
        Some(Self {
            number: number.to_text(prefix),
            subject: neutralize_bidi(&row.subject),
            contact: neutralize_bidi(row.contact_name.as_deref().unwrap_or_default()),
            email: neutralize_bidi(row.contact_email.as_deref().unwrap_or_default()),
            status: status_key(&row.status)?,
            assignee: neutralize_bidi(row.assignee.as_deref().unwrap_or_default()),
            datetime: iso_minute(&row.updated),
            updated: row.updated,
            priority: match priority_key(&row.priority)? {
                "priority-normal" => None,
                key => Some(key),
            },
            preview: row.preview.as_deref().and_then(preview_text),
            awaiting_reply: row.awaiting_reply,
            marks: marks.into_iter().filter(|(on, _)| *on).map(|(_, key)| key).collect(),
        })
    }
}

/// Clé de traduction d'un statut lu en base ; `None` pour une valeur inconnue (incohérence, jamais masquée).
pub(crate) fn status_key(status: &str) -> Option<&'static str> {
    match status {
        "open" => Some("status-open"),
        "pending" => Some("status-pending"),
        "snoozed" => Some("status-snoozed"),
        "resolved" => Some("status-resolved"),
        "closed" => Some("status-closed"),
        "spam" => Some("status-spam"),
        _ => None,
    }
}

#[derive(Template)]
#[template(path = "inbox.html")]
struct InboxPage<'a> {
    tr: i18n::Tr<'a>,
    csrf_token: String,
    view: &'static str,
    title: String,
    /// Nom dans l'URL, clé de traduction et compteur affiché (aucun pour *Résolues* et *Spam*) de chaque vue visible.
    views: Vec<(&'static str, String, Option<String>)>,
    /// Raccourcis de la page, pour l'aide : (touche, clé de traduction).
    shortcuts: Vec<(&'static str, &'static str)>,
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
    let listed = async {
        let mut conn = state.pool.acquire().await?;
        let page = inbox::list(&mut conn, view, scope, principal.agent(), after).await?;
        Ok::<_, store::conversation::RepoError>((page, inbox::counts(&mut conn, scope, principal.agent()).await?))
    };
    let (page, counts) = match listed.await {
        Ok(found) => found,
        Err(error) => {
            tracing::error!(%error, "inbox illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let next = page.next.and_then(|n| ConversationNumber::new(u64::try_from(n).ok()?).ok()).map(|n| n.to_text(prefix));
    let Some(rows) = page.rows.into_iter().map(|row| Row::of(row, prefix)).collect::<Option<Vec<_>>>() else {
        tracing::error!("inbox : conversation incohérente en base");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let key = |v: InboxView| (v.as_str(), format!("view-{}", v.as_str()));
    let count = |v: InboxView| match v {
        InboxView::Unassigned => Some(counts.unassigned),
        InboxView::Mine => Some(counts.mine),
        InboxView::Pending => Some(counts.pending),
        InboxView::Open => Some(counts.open),
        InboxView::Sensitive => Some(counts.sensitive),
        InboxView::Resolved | InboxView::Spam => None,
    };
    let views = InboxView::ALL
        .into_iter()
        .filter(visible)
        .map(|v| (key(v).0, key(v).1, count(v).map(domain::inbox::count_label)))
        .collect();
    let shortcuts = vec![("j", "shortcut-next"), ("k", "shortcut-previous"), ("?", "shortcut-help")];
    with_csrf(&state, &headers, |tr, csrf_token| {
        render(&InboxPage { tr, csrf_token, view: view.as_str(), title: key(view).1, views, shortcuts, rows, next })
    })
}
