//! Brouillon de l'IA dans la page d'une demande (P6-T5b2c, AI §4) : l'agent le demande, le relit avec les fiches qu'il cite, puis
//! l'insère dans son champ. Rien ne part : « Envoyer » reste son geste. Absent de la page tant que l'IA est éteinte.

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::ai_run::{Proposal, Reason};
use domain::ai_use::AiUse;
use domain::authz::{CanReply, Principal, can_edit_help_center, can_reply};
use domain::inbox::neutralize_bidi;
use domain::richtext::{Block, authored_blocks};
use domain::source::SourceId;
use domain::{ConversationId, ConversationNumber};
use sqlx::PgConnection;
use store::ai_runs::{self, Asked, Latest};
use store::conversation::RepoError;
use store::reply::find;
use store::service_settings;

use crate::inbox::conversation_refresh;
use crate::session::Signed;
use crate::{AiPlace, AppState, no_store};

/// Ce que la page montre au-dessus du champ de réponse.
#[derive(Default)]
pub(crate) struct Panel {
    /// Où elle les écrit : l'aide du bouton le dit.
    pub(crate) place: AiPlace,
    /// L'IA propose des réponses ; sinon, seulement ce qui suit.
    pub(crate) drafts: bool,
    /// Elle résume les échanges.
    pub(crate) summary: bool,
    /// Où en est le dernier brouillon demandé : clé de traduction, vide si rien n'a été demandé.
    pub(crate) said: &'static str,
    /// Le dernier brouillon écrit, gardé pendant qu'un autre se prépare.
    pub(crate) draft: Option<Draft>,
    /// La traduction de sa réponse (P6-T3b), vers la langue de la demande.
    pub(crate) reply: Option<crate::ai_text::Reply>,
    /// Le résumé de l'échange (P6-T3c), s'il est assez long.
    pub(crate) recap: Option<crate::ai_text::Recap>,
}

pub(crate) struct Draft {
    /// Clé de traduction : une réponse, ou une question.
    pub(crate) title: &'static str,
    pub(crate) run: String,
    pub(crate) text: String,
    pub(crate) blocks: Vec<Block>,
    /// La fin du message n'a pas été lue par le modèle.
    pub(crate) cut: bool,
    /// La personne a écrit de nouveau depuis.
    pub(crate) outdated: bool,
    /// Titre des fiches citées, et leur page si l'agent peut l'ouvrir.
    pub(crate) sources: Vec<(String, Option<String>)>,
}

/// `None` : pas de modèle, IA éteinte ou aucune fonction allumée, ou lecture impossible (la demande s'ouvre quand même).
pub(crate) async fn panel(
    state: &AppState,
    conn: &mut PgConnection,
    principal: &Principal,
    cap: &CanReply,
    conversation: ConversationId,
) -> Option<Panel> {
    state.ai.as_ref()?;
    let read = async {
        let (settings, _) = service_settings::ai_drafts(conn).await?;
        if ![AiUse::Drafts, AiUse::Translate, AiUse::Summary].into_iter().any(|of| settings.runs(of)) {
            return Ok(None);
        }
        let (drafts, summary) = (settings.runs(AiUse::Drafts), settings.runs(AiUse::Summary));
        if !drafts {
            return Ok(Some(Panel { summary, ..Panel::default() }));
        }
        let place = AiPlace::now(state.ai.as_ref(), conn).await?;
        let Some(latest) = ai_runs::latest(conn, cap, conversation).await? else {
            return Ok(Some(Panel { place, drafts, summary, ..Panel::default() }));
        };
        let written = ai_runs::last_written(conn, cap, conversation).await?;
        let said = said(&latest.state);
        Ok::<_, RepoError>(Some(Panel {
            place,
            drafts,
            summary,
            said,
            draft: written.and_then(|written| shown(written, principal)),
            reply: None,
            recap: None,
        }))
    };
    match read.await {
        Ok(panel) => panel,
        Err(error) => {
            tracing::error!(%error, "conversation : brouillon de l'IA illisible");
            None
        }
    }
}

/// Où en est un passage.
fn said(state: &ai_runs::State) -> &'static str {
    match state {
        ai_runs::State::Waiting => "ai-draft-waiting",
        ai_runs::State::Running => "ai-draft-running",
        ai_runs::State::Nothing(reason) => why(*reason),
        ai_runs::State::Written(written) => title(written.proposal),
    }
}

fn title(proposal: Proposal) -> &'static str {
    match proposal {
        Proposal::Answer => "ai-draft-ready",
        Proposal::Question => "ai-draft-question",
    }
}

fn shown(latest: Latest, principal: &Principal) -> Option<Draft> {
    let ai_runs::State::Written(written) = latest.state else { return None };
    let editor = can_edit_help_center(principal).is_ok();
    let sources =
        written.sources.iter().map(|cited| (neutralize_bidi(&cited.title), page(cited.source, editor))).collect();
    Some(Draft {
        title: title(written.proposal),
        run: latest.id.as_uuid().to_string(),
        blocks: authored_blocks(&written.body),
        text: written.body,
        cut: written.question_cut,
        outdated: latest.outdated,
        sources,
    })
}

/// La page d'une fiche ; celles du centre d'aide ne s'ouvrent qu'à qui peut l'écrire.
pub(crate) fn page(source: SourceId, editor: bool) -> Option<String> {
    match source {
        SourceId::Response(id) => Some(format!("/responses/{}", id.as_uuid())),
        SourceId::Article { id, .. } => editor.then(|| format!("/kb/{}", id.as_uuid())),
        SourceId::Bulletin(_) => editor.then(|| "/kb/bulletins".to_owned()),
    }
}

/// Pourquoi il n'y a pas de proposition, et quoi faire.
pub(crate) fn why(reason: Reason) -> &'static str {
    match reason {
        Reason::PrayerTime => "ai-draft-prayer-time",
        Reason::Religious => "ai-draft-religious",
        Reason::MosqueAccount => "ai-draft-mosque-account",
        Reason::Topic => "ai-draft-topic",
        Reason::NotCovered => "ai-draft-not-covered",
        Reason::Unclear => "ai-draft-unclear",
        Reason::Unreadable => "ai-draft-unreadable",
        Reason::Refused => "ai-draft-refused",
        Reason::Budget => "ai-draft-budget",
        Reason::Unavailable => "ai-draft-unavailable",
        Reason::Interrupted => "ai-draft-interrupted",
    }
}

/// Demande un brouillon pour le dernier message reçu ; la page relue montre l'attente.
pub(crate) async fn ask(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    Path(number): Path<String>,
) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let Ok(number) = ConversationNumber::parse(&number, prefix) else { return StatusCode::NOT_FOUND.into_response() };
    let Ok(cap) = can_reply(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let refused = |code, id: &str| no_store((code, state.i18n.negotiate(&headers).msg(id)).into_response());
    let asked = async {
        let (settings, _) = service_settings::ai_drafts(&mut *state.pool.acquire().await?).await?;
        if state.ai.is_none() || !settings.runs(AiUse::Drafts) {
            return Ok(None);
        }
        let id = find(&state.pool, number).await?.ok_or(RepoError::NotFound)?;
        Ok(Some(ai_runs::ask(&state.pool, &cap, id, state.clock.now()).await?))
    };
    match asked.await {
        Ok(Some(Asked::Queued | Asked::Already)) => match conversation_refresh(&headers, &number.to_text(prefix)) {
            Some(to) => no_store([("HX-Location", to)].into_response()),
            None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        },
        Ok(Some(Asked::Full)) => refused(StatusCode::CONFLICT, "ai-draft-full"),
        Ok(Some(Asked::NoMessage)) => refused(StatusCode::CONFLICT, "ai-draft-no-message"),
        Ok(Some(Asked::Closed)) => refused(StatusCode::CONFLICT, "reply-closed"),
        Ok(None) => refused(StatusCode::CONFLICT, "ai-draft-off"),
        Err(RepoError::NotFound | RepoError::Erased) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "brouillon de l'IA non demandé");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
