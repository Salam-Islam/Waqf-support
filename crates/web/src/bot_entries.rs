//! Une entrée d'une liste sans demande (P5-T16c, BOT §17) : sa ligne dans la liste, où son état se change sur place, et sa page
//! `GET /bot/lists/entries/{id}` (note, doublons, suppression). Tout est revérifié par `store::bot_lists`.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::bot::list::EntryStatus;
use domain::note::NoteBody;
use domain::search::SearchText;
use domain::{ConversationNumber, ConversationPrefix, ListEntryId};
use store::bot_entries::{self, Asked, Entry};
use store::bot_lists::{self, ListError, Seen};
use store::conversation::RepoError;

use crate::admin_tags::field;
use crate::bot_lists::{Team, explained, go, internal, status_key};
use crate::conversation_page::{Given, given};
use crate::help_history::parameter;
use crate::inbox::{Nav, iso_minute};
use crate::response_list::language_name;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

/// Une entrée prête pour l'affichage.
pub(crate) struct Row {
    pub(crate) id: String,
    pub(crate) revision: i64,
    pub(crate) list: String,
    /// Nom de la liste, si la page en mêle plusieurs.
    pub(crate) list_name: Option<String>,
    pub(crate) language: String,
    pub(crate) at: String,
    pub(crate) datetime: Option<String>,
    /// L'état posé est vrai.
    pub(crate) statuses: [(&'static str, &'static str, bool); 4],
    pub(crate) status: &'static str,
    pub(crate) note: Option<String>,
    /// L'entrée gardée, si celle-ci est un doublon rangé.
    pub(crate) under: Option<String>,
    pub(crate) duplicates: i64,
    /// Numéro de la demande qu'elle est devenue.
    pub(crate) request: Option<String>,
    /// On peut encore en faire une demande.
    pub(crate) askable: bool,
    pub(crate) answers: Vec<Given>,
    /// Sur la page de l'entrée : pas de lien vers elle-même.
    pub(crate) alone: bool,
    /// Le geste sur cette ligne vient d'être refusé.
    pub(crate) stale: bool,
}

pub(crate) fn row(tr: &i18n::Tr<'_>, prefix: &ConversationPrefix, entry: Entry, mixed: bool) -> Row {
    Row {
        id: entry.seen.id.as_uuid().to_string(),
        revision: entry.seen.revision,
        list: entry.list.as_uuid().to_string(),
        list_name: mixed.then(|| entry.list_name.as_str().to_owned()),
        language: language_name(tr, entry.locale.as_str()),
        datetime: iso_minute(&entry.at),
        at: entry.at,
        statuses: EntryStatus::ALL.map(|status| (status.as_str(), status_key(status), status == entry.status)),
        status: status_key(entry.status),
        note: entry.note,
        under: entry.under.map(|id| id.as_uuid().to_string()),
        duplicates: entry.duplicates,
        askable: entry.answerable && entry.request.is_none(),
        request: entry.request.map(|number| number.to_text(prefix)),
        answers: entry.answers.iter().map(|answer| given(tr, answer)).collect(),
        alone: false,
        stale: false,
    }
}

#[derive(Template)]
#[template(path = "bot_entry_row.html")]
struct RowPart<'a> {
    tr: i18n::Tr<'a>,
    r: Row,
}

#[derive(Template)]
#[template(path = "bot_entry.html")]
struct EntryPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    r: Row,
    /// Note à montrer dans le champ : celle tapée si elle vient d'être refusée.
    note: String,
    /// Note enregistrée, si le champ en montre une autre : l'écraser se fait en la voyant.
    saved: Option<String>,
    duplicates: Vec<Row>,
    more_duplicates: bool,
    typed: String,
    /// Entrées de la même liste sous lesquelles ranger celle-ci ; `None` : rien n'est cherché.
    found: Option<Vec<Row>>,
    more_found: bool,
    error: Option<&'static str>,
}

/// Ce qu'un refus fait réafficher.
#[derive(Default)]
struct Again {
    error: Option<(StatusCode, &'static str)>,
    note: Option<String>,
}

async fn show(
    state: &AppState,
    headers: &HeaderMap,
    team: &Team,
    id: ListEntryId,
    (typed, again): (String, Again),
) -> Response {
    let words = SearchText::parse(&typed);
    let read = async {
        let mut conn = state.pool.acquire().await?;
        let Some(entry) = bot_entries::one(&mut conn, &team.handle, id).await? else { return Ok(None) };
        let duplicates = bot_entries::duplicates(&mut conn, &team.handle, id).await?;
        let found = match &words {
            Ok(Some(words)) => {
                let (list, words) = (Some(entry.list), Some(words.clone()));
                let asked = Asked { list, words, beside: Some(id), ..Asked::default() };
                Some(bot_entries::page(&mut conn, &team.handle, &asked).await?)
            }
            Ok(None) | Err(_) => None,
        };
        Ok::<_, RepoError>(Some((entry, duplicates, found)))
    };
    let (entry, duplicates, found) = match read.await {
        Ok(Some(read)) => read,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return internal(&error),
    };
    let (status, error) = match (again.error, &words) {
        (Some((status, why)), _) => (status, Some(why)),
        (None, Err(_)) => (StatusCode::OK, Some("search-too-long")),
        (None, Ok(_)) => (StatusCode::OK, None),
    };
    let prefix = &state.settings.conversation_prefix;
    let mut page = with_nav(state, headers, &team.principal, "/bot", |tr, csrf_token, nav| {
        let rows = |entries: Vec<Entry>| entries.into_iter().map(|entry| row(&tr, prefix, entry, false)).collect();
        let more_found = found.as_ref().is_some_and(|page| page.more);
        let (more_duplicates, duplicates) = (duplicates.more, rows(duplicates.entries));
        let found = found.map(|page| rows(page.entries));
        let r = Row { alone: true, ..row(&tr, prefix, entry, true) };
        let note = again.note.or_else(|| r.note.clone()).unwrap_or_default();
        let saved = r.note.clone().filter(|saved| *saved != note);
        render(&EntryPage {
            r,
            note,
            saved,
            duplicates,
            more_duplicates,
            typed,
            found,
            more_found,
            error,
            tr,
            nav,
            csrf_token,
        })
    })
    .await;
    if page.status().is_success() {
        *page.status_mut() = status;
    }
    page
}

pub(crate) async fn page(
    State(state): State<AppState>,
    team: Team,
    Path(id): Path<String>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let Ok(id) = ListEntryId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let typed = parameter(query.as_deref(), "q").unwrap_or_default();
    show(&state, &headers, &team, id, (typed, Again::default())).await
}

/// L'état changé depuis la liste : la ligne seule revient, à jour, même si le filtre de la page ne la montrerait plus : le geste se
/// défait au même endroit.
async fn line(
    state: &AppState,
    headers: &HeaderMap,
    team: &Team,
    id: ListEntryId,
    mixed: bool,
    stale: bool,
) -> Response {
    let read = async { bot_entries::one(&mut *state.pool.acquire().await?, &team.handle, id).await };
    let entry = match read.await {
        Ok(Some(entry)) => entry,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return internal(&error),
    };
    let tr = state.i18n.negotiate(headers);
    let prefix = &state.settings.conversation_prefix;
    let r = Row { stale, ..row(&tr, prefix, entry, mixed) };
    let mut part = render(&RowPart { tr, r });
    if stale && part.status().is_success() {
        *part.status_mut() = StatusCode::CONFLICT;
    }
    no_store(part)
}

/// Un geste demandé sur une entrée.
enum Asks {
    Status(EntryStatus),
    Note(Option<NoteBody>),
    /// La ranger sous celle-ci.
    Group(Seen),
    Ungroup,
    Delete,
}

fn asks(gesture: &str, form: &[u8]) -> Option<Asks> {
    match gesture {
        "status" => EntryStatus::parse(&field(form, "status")).map(Asks::Status),
        "note" => {
            let note = field(form, "note");
            // Un champ vidé efface la note.
            if note.trim().is_empty() {
                Some(Asks::Note(None))
            } else {
                NoteBody::parse(&note).ok().map(|n| Asks::Note(Some(n)))
            }
        }
        "group" => Some(Asks::Group(seen(&field(form, "kept"), &field(form, "kept_revision"))?)),
        "ungroup" => Some(Asks::Ungroup),
        "delete" => Some(Asks::Delete),
        _ => None,
    }
}

fn seen(id: &str, revision: &str) -> Option<Seen> {
    Some(Seen { id: ListEntryId::parse(id).ok()?, revision: revision.parse().ok()? })
}

/// `status`, `note`, `group`, `ungroup`, `delete` ou `request` (en faire une demande).
pub(crate) async fn gesture(
    State(state): State<AppState>,
    team: Team,
    Path((id, gesture)): Path<(String, String)>,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Some(entry) = seen(&id, &field(&form, "revision")) else { return StatusCode::NOT_FOUND.into_response() };
    // Les autres gestes de la page portent aussi la note tapée : refusés, ils la remontrent. Laissée telle qu'elle a été lue, elle ne
    // cache pas celle qu'un collègue vient d'écrire.
    let read = field(&form, "noted").replace("\r\n", "\n");
    let typed = Some(field(&form, "note")).filter(|note| gesture == "note" || note.replace("\r\n", "\n") != read);
    if gesture == "request" {
        let (status, why) = match request(&state, &team, entry).await {
            Ok(number) => return go(&format!("/c/{}", number.to_text(&state.settings.conversation_prefix))),
            Err((status, None)) => return status.into_response(),
            Err((status, Some(why))) => (status, why),
        };
        let again = Again { error: Some((status, why)), note: typed };
        return show(&state, &headers, &team, entry.id, (String::new(), again)).await;
    }
    let Some(asks) = asks(&gesture, &form) else {
        if gesture != "note" {
            return StatusCode::NOT_FOUND.into_response();
        }
        let error = Some((StatusCode::UNPROCESSABLE_ENTITY, "lists-note-long"));
        return show(&state, &headers, &team, entry.id, (String::new(), Again { error, note: typed })).await;
    };
    // Sur une ligne de la liste, et cette liste mêle-t-elle plusieurs listes ?
    let place = field(&form, "row");
    let (now, cap) = (state.clock.now(), &team.handle);
    let done = async {
        let mut conn = state.pool.acquire().await?;
        match &asks {
            Asks::Status(status) => bot_lists::set_status(&mut conn, cap, entry, *status, now).await,
            Asks::Note(note) => bot_lists::set_note(&mut conn, cap, entry, note.as_ref()).await,
            Asks::Group(kept) => bot_lists::group(&mut conn, cap, entry, *kept).await,
            Asks::Ungroup => bot_lists::ungroup(&mut conn, cap, entry).await,
            Asks::Delete => bot_lists::delete(&mut conn, cap, entry).await,
        }
    };
    let done: Result<(), ListError> = done.await;
    let error = match done.as_ref().map_err(explained) {
        Ok(()) => None,
        // L'une ou l'autre des deux entrées a changé.
        Err((status, Some("lists-stale"))) if matches!(asks, Asks::Group(_)) => Some((status, "lists-stale-group")),
        Err((status, Some(why))) => Some((status, why)),
        Err((status, None)) => return status.into_response(),
    };
    if !place.is_empty() {
        return line(&state, &headers, &team, entry.id, place == "mixed", error.is_some()).await;
    }
    match (error, &asks) {
        (Some(_), _) => {
            // Le doublon périmé se sortait depuis la page de l'entrée gardée : c'est elle qui revient.
            let id = ListEntryId::parse(&field(&form, "back")).unwrap_or(entry.id);
            show(&state, &headers, &team, id, (field(&form, "q"), Again { error, note: typed })).await
        }
        (None, Asks::Delete) => go("/bot/lists?gone=1"),
        // Un doublon se sort depuis la page de l'entrée gardée, une entrée rangée mène à celle qui la garde.
        (None, Asks::Group(kept)) => go(&address(kept.id)),
        (None, _) => {
            let back = ListEntryId::parse(&field(&form, "back")).unwrap_or(entry.id);
            go(&address(back))
        }
    }
}

/// « En faire une demande » : son numéro, ou le refus à dire. Sans boîte en service pour le formulaire, aucune réponse ne partirait.
async fn request(
    state: &AppState,
    team: &Team,
    entry: Seen,
) -> Result<ConversationNumber, (StatusCode, Option<&'static str>)> {
    let off = (StatusCode::CONFLICT, Some("lists-request-off"));
    let mailbox = state.desk().ok_or(off)?.mailbox().clone();
    let failed = |error: &dyn std::fmt::Display| {
        tracing::error!(%error, "listes sans demande : demande impossible");
        (StatusCode::INTERNAL_SERVER_ERROR, None)
    };
    if !store::mailboxes::is_live(&state.pool, &mailbox).await.map_err(|error| failed(&error))? {
        return Err(off);
    }
    let mut conn = state.pool.acquire().await.map_err(|error| failed(&error))?;
    let done = bot_lists::request(&mut conn, &team.handle, entry, &mailbox, state.clock.now()).await;
    done.map_err(|error| explained(&error))
}

fn address(id: ListEntryId) -> String {
    format!("/bot/lists/entries/{}", id.as_uuid())
}
