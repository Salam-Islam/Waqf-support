//! `GET /c/{numéro}/previous?before=` (P1-T23b, AC-INBOX-14) : la demande de la même personne juste avant `before` (sans lui :
//! avant la demande ouverte), à lire dans le même fil. Même règle que l'historique (`inbox::address_history`) : rien pour
//! une adresse non confirmée. Lecture seule : ni renvoi, ni annulation, ni mention marquée lue.

use askama::Template;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::ConversationNumber;
use domain::attachment::CopyExtent;
use domain::authz::can_open_attachment;
use domain::inbox::{neutralize_bidi, utc_day};
use domain::richtext::{Block, Inline};
use store::conversation::RepoError;
use store::inbox::{self, AddressHistory};

use super::{Days, Message, Opens, OriginalLink, Plugged};
use crate::session::Signed;
use crate::{AppState, i18n, no_store, render};

#[derive(Template)]
#[template(path = "previous.html")]
struct Exchange<'a> {
    tr: i18n::Tr<'a>,
    /// La demande ouverte, et celle de cet échange.
    from: String,
    number: String,
    subject: String,
    status: &'static str,
    unconfirmed: bool,
    messages: Vec<Message>,
    /// Messages plus anciens de cet échange, à lire sur sa page.
    older: i64,
    files_truncated: bool,
    /// Un échange encore plus ancien existe.
    more: bool,
    refresh_secs: u64,
}

pub(crate) async fn exchange(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    Path(number): Path<String>,
    uri: Uri,
) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let Ok(from) = ConversationNumber::parse(&number, prefix) else { return StatusCode::NOT_FOUND.into_response() };
    let before = url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
        .find(|(key, _)| key == "before")
        .map_or(Ok(from), |(_, value)| ConversationNumber::parse(&value, prefix));
    let Ok(before) = before else { return StatusCode::NOT_FOUND.into_response() };
    let found = async {
        let mut conn = state.pool.acquire().await?;
        let Some(AddressHistory::Listed { rows, .. }) = inbox::address_history(&mut conn, from, Some(before)).await?
        else {
            return Ok(None);
        };
        let more = rows.len() > 1;
        let Some(row) = rows.into_iter().next() else { return Ok(None) };
        let number = u64::try_from(row.number).ok().and_then(|n| ConversationNumber::new(n).ok());
        let number = number.ok_or(RepoError::Corrupt)?;
        let Some(page) = inbox::conversation(&mut conn, number, None).await? else { return Ok(None) };
        let files = match can_open_attachment(&principal) {
            Ok(cap) => {
                let shown: Vec<String> = page.messages.iter().map(|m| m.id.clone()).collect();
                store::attachments::for_messages(&mut conn, &cap, &shown, state.clock.now()).await?
            }
            Err(_) => store::attachments::PageFiles { files: Vec::new(), truncated: false },
        };
        Ok::<_, RepoError>(Some((number, row, page, files, more)))
    };
    let (number, row, page, files, more) = match found.await {
        Ok(Some(found)) => found,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "échange précédent illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let Some(status) = crate::inbox::status_key(&row.status) else {
        tracing::error!("échange précédent : statut incohérent en base");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let mut days = Days { previous: None, today: utc_day(state.clock.now().as_unix_micros()) };
    let mut author = None;
    let plugged = Plugged::of(&state);
    let person = super::person(&page.head);
    let messages = page.messages.into_iter().map(|row| {
        let (at_us, agent) = (row.at_us, row.author_agent_id.clone());
        let mut message = Message::of(row, &person, &files.files, plugged);
        message.day = days.mark(at_us, &message.at);
        message.group(agent, true, &mut author);
        message.resend = false;
        message
    });
    no_store(render(&Exchange {
        messages: messages.collect(),
        tr: state.i18n.negotiate(&headers),
        from: from.to_text(prefix),
        number: number.to_text(prefix),
        subject: neutralize_bidi(&row.subject),
        status,
        unconfirmed: row.unconfirmed,
        older: page.older,
        files_truncated: files.truncated,
        more,
        refresh_secs: domain::limits::DELIVERY_REFRESH_INTERVAL_SECS,
    }))
}
