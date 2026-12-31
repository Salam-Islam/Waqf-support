//! Textes de l'IA dans la page d'une demande (P6-T3, AI §2) : résumé d'un échange, traduction de sa réponse et d'un message reçu, celle-ci demandée d'un clic, vers la langue de l'écran, et montrée « non
//! relue » sous l'original, qui reste tel quel. Rien n'est traduit d'office. Absent de la page tant que l'IA est éteinte.

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::ai_run::Reason;
use domain::ai_use::AiUse;
use domain::authz::{CanReply, can_reply};
use domain::reply::{ReplyBody, ReplyBodyError};
use domain::richtext::{Block, authored_blocks, blocks};
use domain::{ConversationId, ConversationNumber, Locale, MessageId, language};
use sqlx::PgConnection;
use store::ai_runs::Asked;
use store::ai_texts::{self, State as TextState};
use store::conversation::{PgRepo, RepoError};
use store::reply::find;
use store::service_settings;

use crate::i18n::Tr;
use crate::inbox::conversation_refresh;
use crate::response_list::language_name;
use crate::session::Signed;
use crate::{AppState, no_store};

/// Sous un message reçu.
#[derive(Default)]
pub(crate) struct Translation {
    /// Où en est la demande : clé de traduction, vide si rien n'a été demandé.
    pub(crate) said: &'static str,
    /// Le bouton est là tant que rien n'est écrit : pendant l'attente aussi, pour ne pas perdre le focus au clavier.
    pub(crate) ask: bool,
    pub(crate) blocks: Vec<Block>,
    pub(crate) lang: String,
    pub(crate) cut: bool,
    pub(crate) numbers_differ: bool,
}

/// Les traductions de la demande vers `lang` ; `None` : pas de modèle, IA éteinte, ou lecture impossible (la demande s'ouvre quand même).
pub(crate) async fn of_messages(
    state: &AppState,
    conn: &mut PgConnection,
    cap: &CanReply,
    conversation: ConversationId,
    lang: &str,
) -> Option<HashMap<String, TextState>> {
    state.ai.as_ref()?;
    let read = async {
        if !service_settings::ai_drafts(conn).await?.0.runs(AiUse::Translate) {
            return Ok(None);
        }
        let lang = Locale::parse(lang).map_err(|_| RepoError::Corrupt)?;
        Ok::<_, RepoError>(Some(ai_texts::of_messages(conn, cap, conversation, lang).await?.into_iter().collect()))
    };
    read.await.unwrap_or_else(|error| {
        tracing::error!(%error, "conversation : traductions illisibles");
        None
    })
}

impl Translation {
    /// `None` : rien à traduire, le message est déjà dans la langue de l'écran. Trop court pour le savoir : celle de la demande, `usual`.
    pub(crate) fn of(state: Option<&TextState>, text: &str, usual: Option<&str>, lang: &str) -> Option<Self> {
        let Some(state) = state else {
            let same = match language::detect("", text, None) {
                Some(found) => found.as_str() == lang,
                None => usual == Some(lang),
            };
            let words = text.chars().any(char::is_alphabetic);
            return (words && !same).then(|| Self { ask: true, ..Self::default() });
        };
        let said = |said, ask| Self { said, ask, ..Self::default() };
        Some(match state {
            TextState::Waiting => said("ai-text-waiting", true),
            TextState::Running => said("ai-text-running", true),
            TextState::Nothing(reason) => said(why(*reason), true),
            TextState::Written(text) => Self {
                blocks: blocks(&text.body),
                lang: lang.to_owned(),
                cut: text.cut,
                numbers_differ: text.numbers_differ,
                ..said("ai-text-ready", false)
            },
        })
    }
}

/// Au-dessus du champ de réponse : la traduction de ce que l'agent vient d'écrire, vers la langue de la demande.
pub(crate) struct Reply {
    /// Nom de la langue de la demande, dans celle de l'écran.
    pub(crate) to: String,
    pub(crate) lang: String,
    pub(crate) said: &'static str,
    pub(crate) text: Option<ReplyText>,
}

pub(crate) struct ReplyText {
    pub(crate) id: String,
    /// Ce qui a été traduit : le script le compare au champ avant de proposer le remplacement.
    pub(crate) source: String,
    pub(crate) body: String,
    pub(crate) blocks: Vec<Block>,
    pub(crate) numbers_differ: bool,
}

/// `None` : IA éteinte, langue de la demande inconnue, ou déjà celle de l'écran.
pub(crate) async fn reply_panel(
    state: &AppState,
    conn: &mut PgConnection,
    cap: &CanReply,
    conversation: ConversationId,
    (to, tr): (Option<&str>, &Tr<'_>),
) -> Option<Reply> {
    state.ai.as_ref()?;
    let lang = to.filter(|to| *to != tr.lang())?.to_owned();
    let read = async {
        if !service_settings::ai_drafts(conn).await?.0.runs(AiUse::Translate) {
            return Ok(None);
        }
        let asked = ai_texts::reply(conn, cap, conversation).await?.filter(|asked| asked.lang.as_str() == lang);
        let Some(ai_texts::Asking { id, source, state, .. }) = asked else { return Ok(Some(("", None))) };
        Ok::<_, RepoError>(Some(match state {
            TextState::Waiting => ("ai-text-waiting", None),
            TextState::Running => ("ai-text-running", None),
            TextState::Nothing(Reason::Unreadable) => ("ai-reply-unreadable", None),
            TextState::Nothing(reason) => (why(reason), None),
            TextState::Written(text) => {
                let blocks = authored_blocks(&text.body);
                let (id, body) = (id.as_uuid().to_string(), text.body);
                ("ai-reply-ready", Some(ReplyText { id, source, body, blocks, numbers_differ: text.numbers_differ }))
            }
        }))
    };
    let read = read.await.unwrap_or_else(|error| {
        tracing::error!(%error, "conversation : traduction de la réponse illisible");
        None
    });
    read.map(|(said, text)| Reply { to: language_name(tr, &lang), lang, said, text })
}

/// Au-dessus du champ de réponse : le résumé d'un échange long, dans la langue de l'écran, le même pour toute l'équipe.
pub(crate) struct Recap {
    /// Où en est la demande : clé de traduction, vide s'il n'y a rien à en dire de plus que le résumé lui-même.
    pub(crate) said: &'static str,
    /// Le bouton est là tant qu'il n'y a pas de résumé à jour.
    pub(crate) ask: bool,
    pub(crate) lang: String,
    pub(crate) blocks: Vec<Block>,
    pub(crate) cut: bool,
    pub(crate) numbers_differ: bool,
    pub(crate) stale: bool,
    /// Un tiers ou un expéditeur non prouvé a écrit dans l'échange ; posé par la page, qui a lu les messages.
    pub(crate) others: bool,
}

/// `None` : échange court, ou lecture impossible. À n'appeler que si l'IA résume.
pub(crate) async fn recap_panel(
    conn: &mut PgConnection,
    cap: &CanReply,
    conversation: ConversationId,
    lang: &str,
) -> Option<Recap> {
    let locale = Locale::parse(lang).ok()?;
    let found = ai_texts::summary(conn, cap, conversation, locale).await.unwrap_or_else(|error| {
        tracing::error!(%error, "conversation : résumé illisible");
        None
    })?;
    let said = match found.state {
        None | Some(TextState::Written(_)) => "",
        Some(TextState::Waiting) => "ai-recap-waiting",
        Some(TextState::Running) => "ai-recap-running",
        Some(TextState::Nothing(reason)) => match reason {
            Reason::Unreadable => "ai-recap-unreadable",
            Reason::Budget => "ai-recap-budget",
            Reason::Interrupted => "ai-text-interrupted",
            Reason::Unavailable => "ai-recap-unavailable",
            _ => "ai-recap-refused",
        },
    };
    let lang = lang.to_owned();
    let recap = match found.written {
        None => Recap {
            said,
            ask: true,
            lang,
            blocks: Vec::new(),
            cut: false,
            numbers_differ: false,
            stale: false,
            others: false,
        },
        Some((text, stale)) => Recap {
            said,
            ask: stale,
            lang,
            blocks: blocks(&text.body),
            cut: text.cut,
            numbers_differ: text.numbers_differ,
            stale,
            others: false,
        },
    };
    Some(recap)
}

/// Pourquoi il n'y a pas de traduction, et quoi faire.
fn why(reason: Reason) -> &'static str {
    match reason {
        Reason::Unreadable => "ai-text-unreadable",
        Reason::Budget => "ai-text-budget",
        Reason::Interrupted => "ai-text-interrupted",
        Reason::Unavailable => "ai-text-unavailable",
        _ => "ai-text-refused",
    }
}

/// Demande la traduction d'un message ; la page relue montre l'attente.
pub(crate) async fn translate(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    Path((number, message)): Path<(String, String)>,
) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let (Ok(number), Ok(message)) = (ConversationNumber::parse(&number, prefix), MessageId::parse(&message)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(cap) = can_reply(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let tr = state.i18n.negotiate(&headers);
    let refused = |id: &str| no_store((StatusCode::CONFLICT, tr.msg(id)).into_response());
    let asked = async {
        let (settings, _) = service_settings::ai_drafts(&mut *state.pool.acquire().await?).await?;
        if state.ai.is_none() || !settings.runs(AiUse::Translate) {
            return Ok(None);
        }
        let id = find(&state.pool, number).await?.ok_or(RepoError::NotFound)?;
        let lang = Locale::parse(tr.lang()).map_err(|_| RepoError::Corrupt)?;
        Ok(Some(ai_texts::ask_message(&state.pool, &cap, (id, message), lang, state.clock.now()).await?))
    };
    match asked.await {
        Ok(Some(Asked::Full)) => refused("ai-text-full"),
        Ok(Some(_)) => match conversation_refresh(&headers, &number.to_text(prefix)) {
            Some(to) => no_store([("HX-Location", to)].into_response()),
            None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        },
        Ok(None) => refused("ai-draft-off"),
        Err(RepoError::NotFound | RepoError::Erased) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "traduction par l'IA non demandée");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// Le seul champ attendu, `body`.
fn written(form: &[u8]) -> Option<String> {
    let mut fields = url::form_urlencoded::parse(form);
    let (key, body) = fields.next()?;
    (key == "body" && fields.next().is_none()).then(|| body.into_owned())
}

/// Demande la traduction de la réponse en cours d'écriture, vers la langue de la demande. Rien ne part et le champ ne change pas.
pub(crate) async fn translate_reply(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    Path(number): Path<String>,
    form: Bytes,
) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let Ok(number) = ConversationNumber::parse(&number, prefix) else { return StatusCode::NOT_FOUND.into_response() };
    let Ok(cap) = can_reply(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let tr = state.i18n.negotiate(&headers);
    let refused = |code, id: &str| no_store((code, tr.msg(id)).into_response());
    let Some(body) = written(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let body = match ReplyBody::parse(&body) {
        Ok(body) => body,
        Err(ReplyBodyError::Empty) => return refused(StatusCode::UNPROCESSABLE_ENTITY, "ai-reply-empty"),
        Err(ReplyBodyError::TooLong) => return refused(StatusCode::UNPROCESSABLE_ENTITY, "reply-too-long"),
    };
    let asked = async {
        let (settings, _) = service_settings::ai_drafts(&mut *state.pool.acquire().await?).await?;
        if state.ai.is_none() || !settings.runs(AiUse::Translate) {
            return Ok(Err("ai-draft-off"));
        }
        let id = find(&state.pool, number).await?.ok_or(RepoError::NotFound)?;
        let known = PgRepo::new(state.pool.clone()).load(id).await?.ok_or(RepoError::NotFound)?;
        let Some(lang) = known.language().copied() else { return Ok(Err("ai-reply-no-language")) };
        Ok(Ok(ai_texts::ask_reply(&state.pool, &cap, id, (&body, lang), state.clock.now()).await?))
    };
    match asked.await {
        Ok(Ok(Asked::Queued | Asked::Already)) => match conversation_refresh(&headers, &number.to_text(prefix)) {
            Some(to) => no_store([("HX-Location", to)].into_response()),
            None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        },
        Ok(Ok(Asked::Full)) => refused(StatusCode::CONFLICT, "ai-text-full"),
        Ok(Ok(Asked::NoMessage)) => refused(StatusCode::CONFLICT, "ai-draft-no-message"),
        Ok(Ok(Asked::Closed)) => refused(StatusCode::CONFLICT, "reply-closed"),
        Ok(Err(id)) => refused(StatusCode::CONFLICT, id),
        Err(RepoError::NotFound | RepoError::Erased) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "traduction de la réponse non demandée");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// Demande le résumé de l'échange, dans la langue de l'écran ; la page relue montre l'attente.
pub(crate) async fn summarize(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    Path(number): Path<String>,
) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let Ok(number) = ConversationNumber::parse(&number, prefix) else { return StatusCode::NOT_FOUND.into_response() };
    let Ok(cap) = can_reply(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let tr = state.i18n.negotiate(&headers);
    let refused = |id: &str| no_store((StatusCode::CONFLICT, tr.msg(id)).into_response());
    let asked = async {
        let (settings, _) = service_settings::ai_drafts(&mut *state.pool.acquire().await?).await?;
        if state.ai.is_none() || !settings.runs(AiUse::Summary) {
            return Ok(None);
        }
        let id = find(&state.pool, number).await?.ok_or(RepoError::NotFound)?;
        let lang = Locale::parse(tr.lang()).map_err(|_| RepoError::Corrupt)?;
        Ok(Some(ai_texts::ask_summary(&state.pool, &cap, id, lang, state.clock.now()).await?))
    };
    match asked.await {
        Ok(Some(Asked::Full)) => refused("ai-text-full"),
        Ok(Some(Asked::NoMessage)) => refused("ai-recap-short"),
        Ok(Some(_)) => match conversation_refresh(&headers, &number.to_text(prefix)) {
            Some(to) => no_store([("HX-Location", to)].into_response()),
            None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        },
        Ok(None) => refused("ai-draft-off"),
        Err(RepoError::NotFound | RepoError::Erased) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "résumé par l'IA non demandé");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
