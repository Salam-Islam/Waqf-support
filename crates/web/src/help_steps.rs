//! Gestes sur un article du centre d'aide (P4-T1f2, SPEC F-KB-2) : `POST /kb/{id}/step/{geste}`. Chaque geste porte la
//! révision lue et le texte affiché : si l'un n'est plus ce qui est enregistré, rien n'est fait. On publie donc exactement
//! le texte que la personne a sous les yeux, avec les informations qu'elle voit. Le rendu est contrôlé avant de publier ; retirer au public demande une
//! confirmation, que le serveur exige.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::article::{ArticleState, ArticleVersion, EditStep, PublishStep};
use domain::{ArticleId, Version};
use store::articles::{self, Article, ArticlesError};
use store::{article_shelf, bot_live};

use crate::help_article::{Refusal, expected_in, failed, field, revision_in, show, text, with_status};
use crate::help_center::Editor;
use crate::help_info;
use crate::help_preview::{Lost, check};
use crate::help_translate::version_in;
use crate::{AppState, i18n, no_store, render};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Edit(EditStep),
    Publish,
    /// Relu, toujours juste : seule la date de relecture change.
    Confirm,
    /// Traduction à jour : elle suit désormais la version de l'original que la personne a vue. Offert à part, à côté du texte.
    UpToDate,
    Public(PublishStep),
}

/// Dans l'ordre de l'écran.
const STEPS: [Step; 8] = [
    Step::Edit(EditStep::Submit),
    Step::Publish,
    Step::Public(PublishStep::Restore),
    Step::Edit(EditStep::SendBack),
    Step::Confirm,
    Step::UpToDate,
    Step::Public(PublishStep::Unpublish),
    Step::Public(PublishStep::Archive),
];

/// Un geste offert ; `label` : clé de traduction.
pub(crate) struct Offered {
    pub(crate) path: &'static str,
    pub(crate) label: &'static str,
}

/// Les gestes offerts : le suivant (seul bouton plein), à côté, et dans le menu.
#[derive(Default)]
pub(crate) struct Steps {
    pub(crate) next: Option<Offered>,
    pub(crate) beside: Option<Offered>,
    pub(crate) menu: Vec<Offered>,
    /// En relecture, chez quelqu'un qui ne peut pas publier.
    pub(crate) waits: bool,
    /// En relecture, mais à comparer à son original avant d'être publiée.
    pub(crate) compare: bool,
}

impl Step {
    /// Morceau d'adresse, libellé, et ce qui est dit une fois fait.
    fn words(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Edit(EditStep::Submit) => ("submit", "kb-step-submit", "kb-done-submit"),
            Self::Edit(EditStep::SendBack) => ("send-back", "kb-step-send-back", "kb-done-send-back"),
            Self::Publish => ("publish", "kb-step-publish", "kb-done-publish"),
            Self::Confirm => ("confirm", "kb-step-confirm", "kb-done-confirm"),
            Self::UpToDate => ("up-to-date", "kb-step-up-to-date", "kb-done-up-to-date"),
            Self::Public(PublishStep::Unpublish) => ("unpublish", "kb-step-unpublish", "kb-done-unpublish"),
            Self::Public(PublishStep::Archive) => ("archive", "kb-step-archive", "kb-done-archive"),
            Self::Public(PublishStep::Restore) => ("restore", "kb-step-restore", "kb-done-restore"),
        }
    }

    fn parse(path: &str) -> Option<Self> {
        STEPS.into_iter().find(|step| step.words().0 == path)
    }

    /// Demande le droit de publier (D14).
    fn is_public(self) -> bool {
        matches!(self, Self::Publish | Self::Public(_))
    }

    fn possible(self, state: ArticleState) -> bool {
        match self {
            Self::Edit(step) => state.edit_step(step).is_ok(),
            Self::Publish => matches!(state, ArticleState::Review { .. }),
            Self::Confirm => matches!(state, ArticleState::Published { .. }),
            Self::UpToDate => state.revised().is_ok(),
            Self::Public(step) => state.publish_step(step).is_ok(),
        }
    }
}

/// `pending` : traduction reprise d'un ancien outil, pas encore dite à jour ; la publier serait refusé (P1-T22r).
pub(crate) fn offered(state: ArticleState, may_publish: bool, pending: bool) -> Steps {
    let review = matches!(state, ArticleState::Review { .. });
    let mut steps =
        Steps { waits: !may_publish && review, compare: may_publish && review && pending, ..Steps::default() };
    let open = |s: &Step| s.possible(state) && (may_publish || !s.is_public()) && !(pending && *s == Step::Publish);
    for step in STEPS.into_iter().filter(open) {
        let (path, label, _) = step.words();
        let offer = Offered { path, label };
        match step {
            Step::Edit(EditStep::Submit) | Step::Publish | Step::Public(PublishStep::Restore) => {
                steps.next = Some(offer);
            }
            Step::Edit(EditStep::SendBack) => steps.beside = Some(offer),
            Step::Confirm | Step::Public(PublishStep::Unpublish | PublishStep::Archive) => steps.menu.push(offer),
            Step::UpToDate => {}
        }
    }
    steps
}

/// Ce qu'un refus dit à la personne ; `None` : une panne, ou un article disparu.
pub(crate) fn refusal(error: &ArticlesError) -> Option<Refusal> {
    let (status, key) = match error {
        ArticlesError::Conflict | ArticlesError::Refused(_) => (StatusCode::CONFLICT, "kb-step-conflict"),
        // La version vue de l'original n'est plus la dernière.
        ArticlesError::Source => (StatusCode::CONFLICT, "kb-step-original"),
        ArticlesError::Pending => (StatusCode::CONFLICT, "kb-step-pending"),
        ArticlesError::Image => (StatusCode::CONFLICT, "kb-step-image"),
        ArticlesError::Busy => (StatusCode::CONFLICT, "kb-step-busy"),
        ArticlesError::TooMany => (StatusCode::CONFLICT, "kb-step-full"),
        ArticlesError::Denied => (StatusCode::FORBIDDEN, "kb-step-denied"),
        _ => return None,
    };
    Some((status, "", key))
}

/// Réponse dans `#kb-message` : un refus, ou la confirmation demandée. Les champs ne sont jamais remplacés.
#[derive(Template)]
#[template(path = "help_step.html")]
struct StepFragment<'a> {
    tr: i18n::Tr<'a>,
    id: String,
    outcome: Result<Ask, Refusal>,
    /// Le refus d'une confirmation reçoit le focus : son bouton n'est plus là.
    focus: bool,
}

/// Une confirmation : ce que verra le public (clé), ce que le rendu a écarté, et le bouton.
struct Ask {
    warning: &'static str,
    lost: Vec<Lost>,
    more: bool,
    /// Le bot montre cette page (P5-T15g) : sa carte partira avec elle.
    bot: bool,
    path: &'static str,
    go: &'static str,
}

/// L'article lu est celui de la personne : même révision, même texte, mêmes informations, geste possible.
fn still(article: &Article, step: Step, expected: Version, form: &[u8]) -> Result<(), Refusal> {
    let stop = |key| Err((StatusCode::CONFLICT, "", key));
    if !step.possible(article.state) {
        return stop("kb-step-conflict");
    }
    if article.revision != expected {
        // La page est à jour, mais son texte est un brouillon plus ancien rendu par l'onglet : la rouvrir le rendrait encore.
        let reopened = revision_in(form, "info_expected") == Some(article.revision);
        return stop(if reopened { "kb-step-unsaved" } else { "kb-step-conflict" });
    }
    // Archivé : la page montre le texte sans champ.
    if article.state == ArticleState::Archived {
        return Ok(());
    }
    if !text(&field(form, "title"), &field(form, "body")).is_ok_and(|text| text == article.text) {
        return stop("kb-step-unsaved");
    }
    if help_info::shown(form, article) { Ok(()) } else { stop("kb-step-unsaved-info") }
}

/// La confirmation à demander avant ce geste ; `None` : aucune.
async fn ask(
    state: &AppState,
    editor: &Editor,
    (article, bot): (&Article, bool),
    step: Step,
) -> Result<Option<Ask>, Refusal> {
    let (path, label, _) = step.words();
    let none = Vec::new;
    let (warning, go, lost, more) = match step {
        Step::Edit(_) | Step::Confirm | Step::UpToDate => return Ok(None),
        Step::Publish => {
            let checked = check(state, &editor.edit, article.text.body.clone(), article.locale).await?;
            if checked.blocked {
                return Err((StatusCode::CONFLICT, "", "kb-step-image"));
            }
            if checked.lost.is_empty() {
                return Ok(None);
            }
            ("kb-ask-publish", "kb-step-publish-anyway", checked.lost, checked.more)
        }
        Step::Public(PublishStep::Unpublish) => ("kb-ask-unpublish", label, none(), false),
        Step::Public(PublishStep::Archive) if article.state.live().is_some() => {
            ("kb-ask-archive-live", label, none(), false)
        }
        Step::Public(PublishStep::Archive) => ("kb-ask-archive", label, none(), false),
        Step::Public(PublishStep::Restore) => ("kb-ask-restore", label, none(), false),
    };
    Ok(Some(Ask { warning, lost, more, bot, path, go }))
}

/// `seen` : la version de l'original que la page montrait (`UpToDate`).
async fn act(
    state: &AppState,
    editor: &Editor,
    (article, expected): (&Article, Version),
    (step, seen): (Step, Option<ArticleVersion>),
) -> Result<(), ArticlesError> {
    let at = (article.id, expected);
    let now = state.clock.now();
    let mut conn = state.pool.acquire().await?;
    match (step, &editor.publish) {
        (Step::Edit(step), _) => articles::edit_step(&mut conn, &editor.edit, at, step, now).await.map(drop),
        (Step::Confirm, _) => article_shelf::confirm(&mut conn, &editor.edit, at, now).await,
        (Step::UpToDate, _) => articles::revise(&mut conn, &editor.edit, at, &article.text, seen, now).await.map(drop),
        (Step::Publish, Some(publish)) => articles::publish(&mut conn, publish, at, now).await.map(drop),
        (Step::Public(step), Some(publish)) => {
            articles::publish_step(&mut conn, publish, at, step, now).await.map(drop)
        }
        (Step::Publish | Step::Public(_), None) => Err(ArticlesError::Denied),
    }
}

pub(crate) async fn step(
    State(state): State<AppState>,
    editor: Editor,
    headers: HeaderMap,
    Path((id, step)): Path<(String, String)>,
    form: Bytes,
) -> Response {
    let (Ok(id), Some(step)) = (ArticleId::parse(&id), Step::parse(&step)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(expected) = expected_in(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let seen = version_in(&form, "original_version");
    if step == Step::UpToDate && seen.is_none() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let confirmed = field(&form, "confirmed") == "1";
    let say = |outcome: Result<Ask, Refusal>| {
        let refused = outcome.as_ref().err().copied();
        let (tr, id) = (state.i18n.negotiate(&headers), id.as_uuid().hyphenated().to_string());
        with_status(no_store(render(&StepFragment { tr, id, focus: confirmed && refused.is_some(), outcome })), refused)
    };
    let stop = |error: &ArticlesError| match refusal(error) {
        // Ces gestes n'exigent que D13 : c'est lui qui vient d'être retiré.
        Some((StatusCode::FORBIDDEN, field, _)) if !step.is_public() => {
            say(Err((StatusCode::FORBIDDEN, field, "kb-error-denied-write")))
        }
        Some(why) => say(Err(why)),
        None => failed(error),
    };
    if step.is_public() && editor.publish.is_none() {
        return stop(&ArticlesError::Denied);
    }
    let read = async {
        let mut conn = state.pool.acquire().await?;
        let article = articles::get(&mut conn, id).await?;
        let hides = matches!(step, Step::Public(PublishStep::Unpublish | PublishStep::Archive));
        let bot = hides && !confirmed && bot_live::shows_article(&mut conn, id).await?;
        Ok((article, bot))
    };
    let (article, bot) = match read.await {
        Ok(read) => read,
        Err(error) => return stop(&error),
    };
    if let Err(why) = still(&article, step, expected, &form) {
        return say(Err(why));
    }
    match ask(&state, &editor, (&article, bot), step).await {
        Err(why) => return say(Err(why)),
        Ok(Some(ask)) if !confirmed => return say(Ok(ask)),
        Ok(_) => {}
    }
    // La révision est relue sous verrou : le texte contrôlé ci-dessus est celui qui part.
    if let Err(error) = act(&state, &editor, (&article, expected), (step, seen)).await {
        return stop(&error);
    }
    let mut page = show(&state, &headers, &editor, id, Some(step.words().2)).await;
    for (name, value) in [("HX-Retarget", "#main"), ("HX-Reselect", "#main"), ("HX-Reswap", "outerHTML")] {
        page.headers_mut().insert(name, HeaderValue::from_static(value));
    }
    page
}

#[cfg(test)]
mod tests {
    use domain::article::{ArticleError, ArticleVersion};

    use super::*;

    /// Reprise d'un ancien outil : « Publier » serait refusé, la page dit quoi faire à qui peut publier.
    #[test]
    fn ac_p1_t22_pending_translation_is_not_offered_for_publication() {
        let (draft, review) = (ArticleState::Draft { live: None }, ArticleState::Review { live: None });
        for (state, may_publish, pending, next, compare) in [
            (review, true, true, "", true),
            (review, true, false, "publish", false),
            (review, false, true, "", false),
            (draft, true, true, "submit", false),
        ] {
            let steps = offered(state, may_publish, pending);
            assert_eq!((steps.next.map_or("", |o| o.path), steps.compare), (next, compare), "{state:?}");
        }
    }

    /// Chaque état × droit : les gestes offerts, et rien d'autre.
    #[test]
    fn ac_p4_t1f_offered_steps_by_state_and_right() -> Result<(), ArticleError> {
        let live = ArticleVersion::new(1)?;
        let (draft, review) = (ArticleState::Draft { live: None }, ArticleState::Review { live: None });
        let (fixed, reread) = (ArticleState::Draft { live: Some(live) }, ArticleState::Review { live: Some(live) });
        let published = ArticleState::Published { live };
        for (state, may_publish, next, beside, menu, waits) in [
            (draft, false, "submit", "", "", false),
            (draft, true, "submit", "", "archive", false),
            (fixed, false, "submit", "", "", false),
            (fixed, true, "submit", "", "unpublish archive", false),
            (review, false, "", "send-back", "", true),
            (review, true, "publish", "send-back", "archive", false),
            (reread, false, "", "send-back", "", true),
            (reread, true, "publish", "send-back", "unpublish archive", false),
            (published, false, "", "", "confirm", false),
            (published, true, "", "", "confirm unpublish archive", false),
            (ArticleState::Archived, false, "", "", "", false),
            (ArticleState::Archived, true, "restore", "", "", false),
        ] {
            let steps = offered(state, may_publish, false);
            let path = |offer: Option<Offered>| offer.map_or("", |o| o.path);
            let listed: Vec<&str> = steps.menu.iter().map(|o| o.path).collect();
            let got = (path(steps.next), path(steps.beside), listed.join(" "), steps.waits);
            assert_eq!(got, (next, beside, menu.to_owned(), waits), "{state:?} {may_publish}");
        }
        Ok(())
    }

    /// Chaque refus de la base a son statut et ses mots ; une panne n'en a pas.
    #[test]
    fn ac_p4_t1f_step_refusals_are_said() {
        for (error, said) in [
            (ArticlesError::Conflict, Some((409, "kb-step-conflict"))),
            (ArticlesError::Refused(ArticleError::State), Some((409, "kb-step-conflict"))),
            (ArticlesError::Source, Some((409, "kb-step-original"))),
            (ArticlesError::Pending, Some((409, "kb-step-pending"))),
            (ArticlesError::Image, Some((409, "kb-step-image"))),
            (ArticlesError::Busy, Some((409, "kb-step-busy"))),
            (ArticlesError::TooMany, Some((409, "kb-step-full"))),
            (ArticlesError::Denied, Some((403, "kb-step-denied"))),
            (ArticlesError::UnknownArticle, None),
            (ArticlesError::Corrupt, None),
        ] {
            let got = refusal(&error).map(|(status, _, key)| (status.as_u16(), key));
            assert_eq!(got, said, "{error}");
        }
    }
}
