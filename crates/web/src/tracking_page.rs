//! Page de suivi d'une demande du formulaire (P3-T3b, SPEC F-WIDGET-4b et 5), ouverte par le lien reçu par email. Ni compte,
//! ni cookie, ni script : le jeton de l'adresse est le seul secret. Ouvrir la page ne change rien, car les antivirus de
//! messagerie ouvrent les liens tout seuls ; chaque geste est un `POST` venu de notre propre page. Un lien inconnu, échu ou
//! révoqué a la même réponse. L'adresse n'est jamais montrée ni journalisée (`access_log` garde le gabarit de la route).

use askama::Template;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, State};
use axum::http::header::ORIGIN;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use domain::contact_form::{ContactMessage, ContactMessageError};
use domain::richtext::{Block, Inline, authored_blocks};
use domain::tracking::TrackingToken;
use domain::{ConversationNumber, limits};
use store::conversation::RepoError;
use store::tracking::{self, Replied, Tracked, TrackedMessage};

use crate::contact_form::{Desk, No, Peer};
use crate::{AppState, assets, i18n, no_store, render};

/// Ce que la page montre.
enum View {
    /// L'adresse n'est pas encore confirmée : la demande, puis « c'est bien ma demande » ou « ce n'est pas moi ».
    Ask(Vec<TrackedMessage>),
    /// La demande confirmée ; `draft` : le texte refusé, rendu à la personne (à copier si la demande est fermée).
    Talk {
        messages: Vec<TrackedMessage>,
        /// Où en est la demande, dit en premier.
        stage: Stage,
        draft: String,
    },
    /// « Ce n'est pas moi » vient d'être dit.
    Disowned,
    Gone,
    /// Refus passager, sans rien dire de la demande.
    Later,
}

/// Où en est une demande confirmée, vue par la personne.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Son message attend notre réponse.
    Waiting,
    /// Notre réponse est partie en dernier.
    Answered,
    /// L'équipe la tient pour réglée ; un message la rouvre.
    Resolved,
    Closed,
}

impl Stage {
    fn of(tracked: &Tracked) -> Self {
        match tracked {
            Tracked { closed: true, .. } => Self::Closed,
            Tracked { resolved: true, .. } => Self::Resolved,
            _ if tracked.messages.last().is_some_and(|message| message.ours) => Self::Answered,
            _ => Self::Waiting,
        }
    }
}

#[derive(Template)]
#[template(path = "suivi.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    number: String,
    view: View,
    /// Issue du geste qui vient d'être fait : (texte, erreur).
    notice: Option<(String, bool)>,
    contact: &'a str,
    /// Quand l'équipe répond (P2-T32c) ; `None` : elle ne le dit pas.
    hours: Option<String>,
}

impl Page<'_> {
    /// Date ISO 8601 (UTC) de l'attribut `datetime`.
    fn iso(&self, message: &TrackedMessage) -> String {
        message.at.replace(' ', "T") + "Z"
    }

    /// Le jour seul : l'heure du serveur (UTC) tromperait une personne qui n'est pas à cette heure (P3-T6b).
    fn date<'m>(&self, message: &'m TrackedMessage) -> &'m str {
        message.at.split(' ').next().unwrap_or_default()
    }

    fn hour<'m>(&self, message: &'m TrackedMessage) -> &'m str {
        message.at.split(' ').nth(1).unwrap_or_default()
    }

    /// Le texte de l'équipe, mis en forme comme dans l'outil et dans l'email.
    fn formatted(&self, message: &TrackedMessage) -> Vec<Block> {
        authored_blocks(&message.body)
    }

    /// Le message tapé vient d'être refusé.
    fn refused(&self) -> bool {
        matches!(self.notice, Some((_, true)))
    }
}

/// Issue d'une requête : la page à montrer, ou un renvoi vers elle.
enum Done {
    Show(StatusCode, Shown),
    Back(&'static str),
}

struct Shown {
    number: String,
    view: View,
    /// Clé du message d'issue, et si c'est une erreur.
    notice: Option<(&'static str, bool)>,
}

impl Shown {
    fn only(view: View) -> Self {
        Self { number: String::new(), view, notice: None }
    }

    fn of(state: &AppState, tracked: Tracked) -> Result<Self, RepoError> {
        let number = ConversationNumber::new(tracked.number).map_err(|_| RepoError::Corrupt)?;
        let stage = Stage::of(&tracked);
        let Tracked { confirmed, messages, .. } = tracked;
        let view = if confirmed { View::Talk { messages, stage, draft: String::new() } } else { View::Ask(messages) };
        Ok(Self { number: number.to_text(&state.settings.conversation_prefix), view, notice: None })
    }
}

fn gone() -> Done {
    Done::Show(StatusCode::NOT_FOUND, Shown::only(View::Gone))
}

fn later(status: StatusCode) -> Done {
    Done::Show(status, Shown::only(View::Later))
}

fn answer(state: &AppState, desk: &Desk, headers: &HeaderMap, token: &str, done: Done) -> Response {
    match done {
        // Le jeton a été relu : trente-deux chiffres hexadécimaux, rien d'autre.
        Done::Back(outcome) => no_store(Redirect::to(&format!("/w/v1/track/{token}?{outcome}")).into_response()),
        Done::Show(status, Shown { number, view, notice }) => {
            let tr = state.i18n.negotiate_browser(headers);
            let contact = desk.contact();
            let notice = notice.map(|(key, error)| (tr.with(key, contact.to_owned()), error));
            let page = {
                let hours = state.service.hours_said(tr.lang());
                render(&Page { tr, number, view, notice, contact, hours })
            };
            no_store(if page.status() == StatusCode::OK { (status, page).into_response() } else { page })
        }
    }
}

/// Débit, forme du jeton, durée bornée, puis `work`. Une panne ne dit rien de la demande.
async fn serve(
    state: &AppState,
    desk: &Desk,
    headers: &HeaderMap,
    peer: Peer,
    token: &str,
    work: impl AsyncFnOnce(TrackingToken) -> Result<Done, RepoError>,
) -> Response {
    let done = match (desk.tracking(state, headers, peer), TrackingToken::parse(token)) {
        (Err(No::TooMany), _) => later(StatusCode::TOO_MANY_REQUESTS),
        (Err(_), _) => later(StatusCode::SERVICE_UNAVAILABLE),
        (Ok(()), None) => gone(),
        (Ok(()), Some(read)) => match tokio::time::timeout(limits::WIDGET_REQUEST_TIMEOUT, work(read)).await {
            Ok(Ok(done)) => done,
            Ok(Err(error)) => {
                tracing::error!(%error, "page de suivi indisponible");
                later(StatusCode::SERVICE_UNAVAILABLE)
            }
            Err(_) => later(StatusCode::SERVICE_UNAVAILABLE),
        },
    };
    answer(state, desk, headers, token, done)
}

async fn current(state: &AppState, token: &TrackingToken) -> Result<Option<Shown>, RepoError> {
    let tracked = tracking::read(&state.pool, token, state.clock.now()).await?;
    tracked.map(|tracked| Shown::of(state, tracked)).transpose()
}

pub(crate) async fn page(
    State(state): State<AppState>,
    peer: Peer,
    Path(token): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let Some(desk) = state.desk() else { return StatusCode::NOT_FOUND.into_response() };
    let work = async |token: TrackingToken| {
        let Some(mut shown) = current(&state, &token).await? else { return Ok(gone()) };
        shown.notice = match (&shown.view, uri.query()) {
            // L'adresse garde « ?sent » : une fois la demande répondue, réglée ou close, l'étape le dit à sa place.
            (View::Talk { stage: Stage::Waiting, .. }, Some("sent")) => Some(("track-sent", false)),
            (View::Talk { .. }, Some("confirmed")) => Some(("track-confirmed", false)),
            _ => None,
        };
        Ok(Done::Show(StatusCode::OK, shown))
    };
    serve(&state, &desk, &headers, peer, &token, work).await
}

/// Un geste de la page : `do=confirm`, `do=disown`, ou `do=reply` avec `message`.
pub(crate) async fn act(
    State(state): State<AppState>,
    peer: Peer,
    Path(token): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let Some(desk) = state.desk() else { return StatusCode::NOT_FOUND.into_response() };
    if headers.get(ORIGIN).is_none_or(|from| from != state.settings.public_origin.as_str()) {
        return no_store(StatusCode::FORBIDDEN.into_response());
    }
    let work = async |token: TrackingToken| {
        let Ok(body) = to_bytes(body, limits::WIDGET_BODY_MAX_BYTES).await else {
            return refused(&state, &token, StatusCode::UNPROCESSABLE_ENTITY, "contact-form-message-too-long", "")
                .await;
        };
        let field = |name: &str| {
            url::form_urlencoded::parse(&body).find(|(key, _)| key == name).map(|(_, value)| value.into_owned())
        };
        match field("do").as_deref() {
            Some("confirm") => {
                let done = tracking::confirm(&state.pool, &token, state.clock.now()).await?;
                Ok(if done { Done::Back("confirmed") } else { gone() })
            }
            Some("disown") => {
                let done = tracking::disown(&state.pool, &token, state.clock.now()).await?;
                if done {
                    return Ok(Done::Show(StatusCode::OK, Shown::only(View::Disowned)));
                }
                // Déjà confirmée dans un autre onglet : la page le montre.
                Ok(current(&state, &token).await?.map_or_else(gone, |shown| Done::Show(StatusCode::CONFLICT, shown)))
            }
            Some("reply") => reply(&state, &token, &field("message").unwrap_or_default()).await,
            _ => Ok(later(StatusCode::BAD_REQUEST)),
        }
    };
    serve(&state, &desk, &headers, peer, &token, work).await
}

async fn reply(state: &AppState, token: &TrackingToken, typed: &str) -> Result<Done, RepoError> {
    let unreadable = StatusCode::UNPROCESSABLE_ENTITY;
    let message = match ContactMessage::parse(typed) {
        Ok(message) => message,
        Err(ContactMessageError::Empty) => {
            return refused(state, token, unreadable, "contact-form-message-empty", "").await;
        }
        Err(ContactMessageError::TooLong) => {
            return refused(state, token, unreadable, "contact-form-message-too-long", typed).await;
        }
    };
    match tracking::reply(&state.pool, token, &message, state.clock.now()).await? {
        Replied::Received => Ok(Done::Back("sent")),
        Replied::Gone => Ok(gone()),
        // La page relue montre pourquoi : la question sur l'adresse, ou la demande fermée.
        Replied::Unconfirmed | Replied::Closed => {
            refused(state, token, StatusCode::CONFLICT, "track-not-sent", message.as_str()).await
        }
        Replied::TooMany => {
            refused(state, token, StatusCode::TOO_MANY_REQUESTS, "track-too-many", message.as_str()).await
        }
    }
}

/// La page, avec la raison du refus et le texte tapé, jamais perdu.
async fn refused(
    state: &AppState,
    token: &TrackingToken,
    status: StatusCode,
    why: &'static str,
    typed: &str,
) -> Result<Done, RepoError> {
    let Some(mut shown) = current(state, token).await? else { return Ok(gone()) };
    if let View::Talk { draft, .. } = &mut shown.view {
        typed.clone_into(draft);
        shown.notice = Some((why, true));
    }
    Ok(Done::Show(status, shown))
}
