//! Page `/kb/bulletins/{id}/reply` (P4-T4c, SPEC F-BULLETIN-3) : la même réponse, dans la langue de chacun, aux demandes
//! liées à un bulletin clos. 404 sans D24. Trois temps : écrire, relire l'aperçu, confirmer ; rien n'est gardé entre eux,
//! le formulaire porte tout. L'envoi passe par `domain::decide` puis `store::reply::queue_bulletin_reply`, une demande à
//! la fois : celle qui a changé depuis l'aperçu, ou qui ne peut plus recevoir, reste telle quelle sans bloquer les autres.

use std::collections::BTreeMap;

use askama::Template;
use axum::body::Bytes;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{CanBulkReply, Principal, can_bulk_reply, can_edit_help_center, can_reply};
use domain::bulletin::BulletinState;
use domain::conversation::DomainError;
use domain::decide::{Command, State as Conversation, decide};
use domain::inbox::neutralize_bidi;
use domain::reply::{ReplyBody, ReplyBodyError};
use domain::response_actions::MacroActions;
use domain::search::{Pick, PicksError, picks};
use domain::{BulletinId, ConversationNumber, Locale, Timestamp, limits};
use store::bulletin_reply::{Linked, waiting};
use store::bulletins::{self, BulletinsError};
use store::conversation::{PgRepo, RepoError};
use store::reply::{QueuedReply, find, new_message_id, queue_bulletin_reply};

use crate::bulletins_page::title;
use crate::help_article::{Refusal, direction, invalid, with_status};
use crate::help_center::internal;
use crate::inbox::Nav;
use crate::response_list::language_name;
use crate::session::Signed;
use crate::{AppState, assets, i18n, render, with_nav};

/// Droit de répondre en groupe (D24), extrait après la session (`Signed`).
pub(crate) struct Announcer {
    cap: CanBulkReply,
    principal: Principal,
}

impl FromRequestParts<AppState> for Announcer {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Response> {
        let Signed { principal, .. } = Signed::from_request_parts(parts, state).await?;
        let cap = can_bulk_reply(&principal).map_err(|_| StatusCode::NOT_FOUND.into_response())?;
        Ok(Self { cap, principal })
    }
}

/// Les textes, par langue de demande ; `NO_LANGUAGE` : demandes sans langue connue.
type Texts = BTreeMap<String, String>;
const NO_LANGUAGE: &str = "none";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Edit,
    Preview,
    Send,
}

/// Le formulaire : le temps demandé, les cases cochées et les textes ; chacun une fois, rien d'inconnu.
fn fields(body: &[u8]) -> Option<(Step, Vec<String>, Texts)> {
    let pairs: Vec<_> = url::form_urlencoded::parse(body).take(limits::BULLETIN_REPLY_FORM_MAX_FIELDS + 1).collect();
    if pairs.len() > limits::BULLETIN_REPLY_FORM_MAX_FIELDS {
        return None;
    }
    let (mut step, mut picked, mut texts) = (None, Vec::new(), Texts::new());
    for (key, value) in pairs {
        let fresh = match (key.as_ref(), value.as_ref()) {
            ("pick", _) => {
                picked.push(value.into_owned());
                true
            }
            ("do", "edit") => step.replace(Step::Edit).is_none(),
            ("do", "preview") => step.replace(Step::Preview).is_none(),
            ("do", "send") => step.replace(Step::Send).is_none(),
            (key, _) => {
                let lang = key.strip_prefix("text-")?;
                if lang != NO_LANGUAGE && Locale::parse(lang).ok()?.as_str() != lang {
                    return None;
                }
                texts.insert(lang.to_owned(), value.into_owned()).is_none()
            }
        };
        if !fresh {
            return None;
        }
    }
    Some((step?, picked, texts))
}

/// Compte rendu d'un envoi : parties, restées telles quelles, et arrêté avant la fin (panne, droit retiré).
#[derive(Default, Clone, Copy)]
struct Done {
    sent: usize,
    left: usize,
    stopped: bool,
}

#[derive(Default)]
struct View {
    texts: Texts,
    /// `None` : cochées d'office, sauf une personne déjà servie ou une réponse déjà en file (première ouverture).
    picks: Option<Vec<Pick>>,
    preview: bool,
    error: Option<Refusal>,
    done: Option<Done>,
}

struct Row {
    pick: String,
    number: String,
    contact: String,
    email: String,
    subject: String,
    /// Pourquoi elle n'est pas cochée d'office (clé de traduction).
    note: Option<&'static str>,
    checked: bool,
}

/// Les demandes d'une langue, et leur texte.
struct Group {
    key: String,
    /// Vide sans langue connue.
    language: String,
    dir: &'static str,
    text: String,
    rows: Vec<Row>,
}

#[derive(Template)]
#[template(path = "bulletin_reply.html")]
struct ReplyPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    id: String,
    name: String,
    /// Bulletin clos : on peut répondre.
    closed: bool,
    /// La page des bulletins, pour qui la voit (D13) ; sinon la page « Demandes ».
    back: &'static str,
    groups: Vec<Group>,
    total: i64,
    /// D'autres demandes attendent au-delà de celles qui sont montrées.
    more: bool,
    left_out: i64,
    preview: bool,
    /// Aperçu : demandes qui recevront un email, et cochées qui n'en recevront pas (sans texte, ou modifiées depuis).
    recipients: usize,
    skipped: usize,
    /// Cochées sans texte dans leur langue : gardées pour que « Modifier » ne les décoche pas.
    kept: Vec<String>,
    said: View,
}

fn key_of(language: Option<&str>) -> &str {
    language.unwrap_or(NO_LANGUAGE)
}

fn row(linked: &Linked, state: &AppState, picks: Option<&[Pick]>) -> Option<Row> {
    let number = ConversationNumber::new(u64::try_from(linked.number).ok()?).ok()?;
    let version = u64::try_from(linked.version).ok()?;
    let text = number.to_text(&state.settings.conversation_prefix);
    let note = match (linked.twin, linked.busy) {
        (true, _) => Some("kb-bulletin-reply-twin"),
        (false, true) => Some("kb-bulletin-reply-busy"),
        (false, false) => None,
    };
    Some(Row {
        pick: format!("{text}:{version}"),
        number: text,
        contact: neutralize_bidi(&linked.contact),
        email: neutralize_bidi(&linked.email),
        subject: neutralize_bidi(&linked.subject),
        note,
        checked: picks
            .map_or(note.is_none(), |all| all.iter().any(|p| p.number == number && p.version.get() == version)),
    })
}

/// Les demandes par langue, la plus demandée d'abord. Dans l'aperçu : seulement celles qui partiraient.
fn grouped(tr: &i18n::Tr<'_>, state: &AppState, rows: &[Linked], view: &View) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for linked in rows {
        let Some(row) = row(linked, state, view.picks.as_deref()) else { continue };
        let key = key_of(linked.language.as_deref());
        let text = view.texts.get(key).map(String::as_str).unwrap_or_default();
        if view.preview && (!row.checked || text.trim().is_empty()) {
            continue;
        }
        if let Some(group) = groups.iter_mut().find(|g| g.key == key) {
            group.rows.push(row);
            continue;
        }
        groups.push(Group {
            key: key.to_owned(),
            language: linked.language.as_deref().map(|code| language_name(tr, code)).unwrap_or_default(),
            dir: direction(key),
            text: text.to_owned(),
            rows: vec![row],
        });
    }
    groups.sort_by_key(|g| std::cmp::Reverse(g.rows.len()));
    groups
}

async fn show(state: &AppState, headers: &HeaderMap, who: &Announcer, id: BulletinId, mut view: View) -> Response {
    let read = async {
        let mut conn = state.pool.acquire().await.map_err(BulletinsError::from)?;
        let bulletin = bulletins::get(&mut conn, id).await?;
        let waiting = waiting(&mut conn, id).await;
        Ok::<_, BulletinsError>(bulletin.map(|bulletin| (bulletin, waiting)))
    };
    let (bulletin, waiting) = match read.await {
        Ok(Some((bulletin, Ok(waiting)))) if bulletin.state != BulletinState::Draft => (bulletin, waiting),
        Ok(Some((_, Err(error)))) => return internal(&error),
        Ok(_) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return internal(&error),
    };
    let mut refused = view.error;
    let page = with_nav(state, headers, &who.principal, "/kb", |tr, csrf_token, nav| {
        let mut groups = grouped(&tr, state, &waiting.rows, &view);
        let recipients: usize = groups.iter().map(|g| g.rows.len()).sum();
        if view.preview && recipients == 0 {
            // Rien ne partirait : la saisie revient, avec la raison.
            view.preview = false;
            view.error = Some(invalid("", "kb-bulletin-reply-nobody"));
            refused = view.error;
            groups = grouped(&tr, state, &waiting.rows, &view);
        }
        let picked = view.picks.as_ref().map_or(0, Vec::len);
        let checked = waiting.rows.iter().filter_map(|l| row(l, state, view.picks.as_deref())).filter(|r| r.checked);
        let going = |pick: &str| groups.iter().any(|g| g.rows.iter().any(|r| r.pick == pick));
        let kept = checked.map(|r| r.pick).filter(|pick| view.preview && !going(pick)).collect();
        render(&ReplyPage {
            name: title(&tr, &bulletin),
            id: id.as_uuid().to_string(),
            closed: bulletin.state == BulletinState::Resolved,
            back: if can_edit_help_center(&who.principal).is_ok() { "/kb/bulletins" } else { "/search" },
            groups,
            more: usize::try_from(waiting.total).is_ok_and(|total| total > waiting.rows.len()),
            kept,
            total: waiting.total,
            left_out: waiting.left_out,
            preview: view.preview,
            recipients,
            skipped: picked.saturating_sub(recipients),
            tr,
            nav,
            csrf_token,
            said: std::mem::take(&mut view),
        })
    });
    let page = page.await;
    with_status(page, refused)
}

pub(crate) async fn page(
    State(state): State<AppState>,
    who: Announcer,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let Ok(id) = BulletinId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    show(&state, &headers, &who, id, View::default()).await
}

/// Une demande : `true` si la réponse est en file, `false` si elle reste telle quelle (modifiée, fermée, déjà servie,
/// déliée, sans boîte qui envoie ni adresse, sans texte dans sa langue, ou prise par une autre écriture).
async fn one(
    state: &AppState,
    who: &Announcer,
    bulletin: BulletinId,
    pick: Pick,
    bodies: &BTreeMap<String, ReplyBody>,
    now: Timestamp,
) -> Result<bool, RepoError> {
    let Some(id) = find(&state.pool, pick.number).await? else { return Ok(false) };
    let Some(conversation) = PgRepo::new(state.pool.clone()).load(id).await? else { return Ok(false) };
    let Some(body) = bodies.get(key_of(conversation.language().map(Locale::as_str))) else { return Ok(false) };
    let cap = can_reply(&who.principal).map_err(|_| RepoError::BulkReplyDenied)?;
    let message = new_message_id(&state.pool).await?;
    let command = Command::SendPublicReply { cap, expected: pick.version, message };
    let decided = match decide(&Conversation::Opened(Box::new(conversation)), command, now) {
        Ok(decided) => decided,
        Err(DomainError::StaleVersion | DomainError::ReplyNotAllowed) => return Ok(false),
        Err(error) => return Err(RepoError::Domain(error)),
    };
    let (cancel, actions) = (state.service.get().cancel, MacroActions::none());
    let reply = QueuedReply { decided: &decided, body, now, actions: &actions, cancel, files: &[] };
    match queue_bulletin_reply(&state.pool, reply, &who.cap, bulletin).await {
        Ok(_) => Ok(true),
        Err(
            RepoError::StaleVersion
            | RepoError::NotFound
            | RepoError::NoMailbox
            | RepoError::NoRecipient
            | RepoError::NotAwaitingBulletin,
        ) => Ok(false),
        Err(error) if error.is_contention() => Ok(false),
        Err(error) => Err(error),
    }
}

pub(crate) async fn post(
    State(state): State<AppState>,
    who: Announcer,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: Bytes,
) -> Response {
    let Ok(id) = BulletinId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let Some((step, picked, mut texts)) = fields(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let (found, mut error) = match picks(&picked, &state.settings.conversation_prefix) {
        Ok(found) => (found, None),
        Err(PicksError::Empty) => (Vec::new(), Some(invalid("", "search-bulk-none"))),
        Err(PicksError::TooMany) => (Vec::new(), Some(invalid("", "search-bulk-too-many"))),
        Err(PicksError::Malformed | PicksError::Conflict) => return StatusCode::BAD_REQUEST.into_response(),
    };
    let mut bodies = BTreeMap::new();
    // L'aperçu montre le texte nettoyé, celui qui part.
    for (lang, text) in &mut texts {
        match ReplyBody::parse(text) {
            Ok(body) => {
                body.as_str().clone_into(text);
                bodies.insert(lang.clone(), body);
            }
            Err(ReplyBodyError::Empty) => text.clear(),
            Err(ReplyBodyError::TooLong) => error = Some(invalid("", "reply-too-long")),
        }
    }
    if step != Step::Send || error.is_some() {
        let error = error.filter(|_| step != Step::Edit);
        let preview = step == Step::Preview && error.is_none();
        let view = View { texts, picks: Some(found), preview, error, done: None };
        return show(&state, &headers, &who, id, view).await;
    }
    let mut done = Done::default();
    for pick in &found {
        // L'heure de chaque réponse : son délai d'annulation est entier, même après une attente.
        match one(&state, &who, id, *pick, &bodies, state.clock.now()).await {
            Ok(true) => done.sent += 1,
            Ok(false) => done.left += 1,
            Err(error) => {
                // Panne, ou droit retiré entre-temps : ce qui est en file le reste (une transaction chacune), la page le dit.
                tracing::error!(%error, sent = done.sent, "réponse groupée interrompue");
                done = Done { left: found.len() - done.sent, stopped: true, ..done };
                break;
            }
        }
    }
    let view = View { texts, done: Some(done), ..View::default() };
    show(&state, &headers, &who, id, view).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ac_p4_t4_group_form_is_strict() {
        let read = |form: &str| fields(form.as_bytes());
        assert!(
            read("do=preview&pick=WS-1%3A0&text-fr=Bonjour&text-none=Hi").is_some_and(|(step, picks, texts)| {
                step == Step::Preview && picks == ["WS-1:0"] && texts.len() == 2
            })
        );
        for bad in
            ["", "pick=a", "do=x", "do=send&do=send", "do=send&text-fr=a&text-fr=b", "do=send&text-FR=a", "do=send&z=1"]
        {
            assert!(read(bad).is_none(), "{bad}");
        }
        let picks = |n: usize| format!("do=send{}", "&pick=a".repeat(n));
        assert!(read(&picks(limits::BULLETIN_REPLY_FORM_MAX_FIELDS - 1)).is_some());
        assert!(read(&picks(limits::BULLETIN_REPLY_FORM_MAX_FIELDS)).is_none());
    }
}
