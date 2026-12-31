//! Page `/admin/ai/sandbox` (P6-T7, F-AI-SANDBOX) : un administrateur tape une question inventée et voit ce que l'IA en ferait : la
//! réponse ou la raison de passer la main, la vérification qui a refusé, les fiches lues. Rien n'est envoyé ni ajouté aux demandes.
//! Elle sert aussi quand l'IA est éteinte, pour la juger avant de l'allumer.

use askama::Template;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::ai_run::{Proposal, SandboxQuestion, SandboxQuestionError};
use domain::authz::{Principal, can_change_settings, can_edit_help_center};
use domain::inbox::neutralize_bidi;
use domain::richtext::{Block, Inline, authored_blocks};
use domain::{Locale, limits};
use store::ai_sandbox::{self, Latest, State as Step, Tried};
use store::bot::BotStoreError;
use store::conversation::RepoError;

use crate::admin_settings::{field, internal};
use crate::ai_draft::{page as card_page, why};
use crate::inbox::Nav;
use crate::session::{Reread, Signed};
use crate::{AiPlace, AppState, assets, i18n, render, with_nav};

/// Une fiche lue : son titre, sa page si la personne peut l'ouvrir, et si la réponse la cite.
struct Card {
    title: String,
    page: Option<String>,
    cited: bool,
}

struct Shown {
    question: String,
    /// Clé de traduction : l'attente, la réponse, ou pourquoi il n'y en a pas.
    said: &'static str,
    done: Option<Done>,
}

struct Done {
    blocks: Vec<Block>,
    /// Ce qui a été vérifié, en clé de traduction ; absente quand il n'y avait rien à vérifier.
    checks: Option<String>,
    /// Le texte exact parti vers le service extérieur.
    sent: Option<String>,
    raw: Option<String>,
    masked: Option<String>,
    cut: bool,
    cards: Vec<Card>,
    /// Appels au modèle, jetons lus, jetons écrits.
    used: [u32; 3],
}

#[derive(Template)]
#[template(path = "admin_ai_sandbox.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    /// Un modèle est configuré.
    model: bool,
    /// La saisie refusée, en clé de traduction.
    error: Option<&'static str>,
    typed: String,
    /// Code, nom, sens d'écriture, choisie.
    languages: Vec<(&'static str, &'static str, &'static str, bool)>,
    last: Option<Shown>,
    place: AiPlace,
    /// L'essai vient d'être demandé : le clavier va à son état, le formulaire a disparu.
    asked: bool,
}

impl Page<'_> {
    fn waiting(&self) -> bool {
        self.last.as_ref().is_some_and(|last| last.done.is_none())
    }

    /// Un service est choisi, et le modèle du serveur a écrit cette réponse : aucune fiche ne décrivait la question.
    fn stayed(&self) -> bool {
        let done = self.last.as_ref().and_then(|last| last.done.as_ref());
        matches!(self.place, AiPlace::Outside(_)) && done.is_some_and(|done| !done.blocks.is_empty())
    }

    /// Rien à attendre sans modèle ; et relire effacerait une saisie refusée.
    fn rereads(&self) -> bool {
        self.waiting() && self.model && self.error.is_none()
    }
}

/// Un texte de plusieurs lignes, sans signe qui retourne l'affichage.
fn plain(text: &str) -> String {
    text.lines().map(neutralize_bidi).collect::<Vec<_>>().join("\n")
}

fn shown(latest: Latest, editor: bool) -> Shown {
    let question = plain(latest.question.as_str());
    let tried = match latest.state {
        Step::Waiting => return Shown { question, said: "ai-sandbox-waiting", done: None },
        Step::Running => return Shown { question, said: "ai-sandbox-running", done: None },
        Step::Done(tried) => tried,
    };
    let Tried { outcome, failed_check, masked, question_cut, sent, raw, cards } = tried;
    let (said, blocks, passed) = match &outcome {
        Ok((Proposal::Answer, body)) => ("ai-draft-ready", authored_blocks(body), true),
        Ok((Proposal::Question, body)) => ("ai-draft-question", authored_blocks(body), true),
        Err(reason) => (why(*reason), Vec::new(), false),
    };
    let checks = failed_check.map(|check| format!("ai-check-{check}"));
    let cards = cards.into_iter().map(|one| Card {
        title: neutralize_bidi(&one.card.title),
        page: card_page(one.card.source, editor),
        cited: one.cited,
    });
    let used = latest.used;
    let done = Done {
        blocks,
        checks: checks.or_else(|| passed.then(|| "ai-check-passed".to_owned())),
        sent: sent.as_deref().map(plain),
        raw: raw.as_deref().map(plain),
        masked: masked.as_deref().filter(|_| used.calls > 0).map(plain),
        cut: question_cut,
        cards: cards.collect(),
        used: [used.calls, used.input_tokens, used.output_tokens],
    };
    Shown { question, said, done: Some(done) }
}

/// `asked` : un essai vient d'être noté. `refused` : pourquoi la saisie est refusée, avec son texte et sa langue.
async fn show(
    state: &AppState,
    headers: &HeaderMap,
    principal: &Principal,
    asked: bool,
    refused: Option<(StatusCode, &'static str, String, String)>,
) -> Response {
    let Ok(cap) = can_change_settings(principal) else { return StatusCode::NOT_FOUND.into_response() };
    let read = async {
        let mut conn = state.pool.acquire().await?;
        Ok::<_, RepoError>((
            ai_sandbox::latest(&mut conn, &cap).await?,
            AiPlace::now(state.ai.as_ref(), &mut conn).await?,
        ))
    };
    let (latest, place) = match read.await {
        Ok(latest) => latest,
        Err(error) => return internal(&error),
    };
    let offered = state.service.languages();
    let (status, error, typed, lang) = match refused {
        Some((status, error, typed, lang)) => (status, Some(error), typed, lang),
        None => {
            let lang = latest.as_ref().map_or(offered.default_code(), |last| last.lang.as_str()).to_owned();
            (StatusCode::OK, None, String::new(), lang)
        }
    };
    let languages = offered.offered().iter().map(|l| (l.code, l.name, l.dir, l.code == lang)).collect();
    let last = latest.map(|latest| shown(latest, can_edit_help_center(principal).is_ok()));
    let model = state.ai.is_some();
    let mut res = with_nav(state, headers, principal, "/admin/ai", |tr, csrf_token, nav| {
        render(&Page { tr, nav, csrf_token, model, error, typed, languages, last, place, asked })
    })
    .await;
    if res.status().is_success() {
        *res.status_mut() = status;
    }
    res
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Reread(Signed { principal, .. }, _): Reread,
    headers: HeaderMap,
) -> Response {
    show(&state, &headers, &principal, false, None).await
}

pub(crate) async fn ask(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_change_settings(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let (typed, lang) = (field(&form, "question"), field(&form, "lang"));
    let invalid = StatusCode::UNPROCESSABLE_ENTITY;
    let offered = state.service.languages().find(&lang).and_then(|code| Locale::parse(code).ok());
    let refusal = match (state.ai.is_some(), SandboxQuestion::parse(&typed), offered) {
        (false, ..) => (StatusCode::CONFLICT, "ai-no-model"),
        (_, Err(SandboxQuestionError::Empty), _) => (invalid, "ai-sandbox-empty"),
        (_, Err(SandboxQuestionError::TooLong), _) => (invalid, "ai-sandbox-long"),
        (_, _, None) => (invalid, "ai-sandbox-language"),
        (true, Ok(question), Some(lang)) => {
            let asked = async {
                let mut conn = state.pool.acquire().await.map_err(BotStoreError::from)?;
                ai_sandbox::ask(&mut conn, &cap, &question, &lang, state.clock.now()).await
            };
            match asked.await {
                Ok(true) => return show(&state, &headers, &principal, true, None).await,
                Ok(false) => (StatusCode::CONFLICT, "ai-sandbox-busy"),
                Err(error) => return internal(&error),
            }
        }
    };
    show(&state, &headers, &principal, false, Some((refusal.0, refusal.1, typed, lang))).await
}
