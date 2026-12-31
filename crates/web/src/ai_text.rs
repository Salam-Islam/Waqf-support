//! Traduction d'un message reçu dans la page d'une demande (P6-T3, AI §2) : demandée d'un clic, vers la langue de l'écran, et montrée « non
//! relue » sous l'original, qui reste tel quel. Rien n'est traduit d'office. Absent de la page tant que l'IA est éteinte.

use std::collections::HashMap;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::ai_run::Reason;
use domain::authz::{CanReply, can_reply};
use domain::richtext::{Block, blocks};
use domain::{ConversationId, ConversationNumber, Locale, MessageId, language};
use sqlx::PgConnection;
use store::ai_runs::Asked;
use store::ai_texts::{self, State as TextState};
use store::conversation::RepoError;
use store::reply::find;
use store::service_settings;

use crate::inbox::conversation_refresh;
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
    state.ai?;
    let read = async {
        if !service_settings::ai_drafts(conn).await?.0.on() {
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
        if state.ai.is_none() || !settings.on() {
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
