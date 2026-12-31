//! Tâche `brouillons_ia` (P6-T5b2b, AI §4, ADR 0029) : prend un par un les brouillons demandés par l'équipe, appelle le modèle
//! local et note la proposition, ou pourquoi il n'y en a pas. Elle n'écrit à personne : un agent lit, corrige et envoie.
//!
//! Le message ne quitte jamais cette tâche sans être masqué (`ai::draft::screen`). Les réglages et la dépense du jour sont
//! relus en base avant chaque passage ; l'IA éteinte ou la personne effacée en cours de route abandonne aussi l'appel. À l'arrêt, l'appel en cours est abandonné : un modèle local peut mettre des minutes. Son
//! passage est dit interrompu au tour suivant de la boucle, comme après une panne : cette tâche est la seule à en commencer.
//!
//! Elle fait aussi les essais du bac à sable (P6-T7), par le même chemin, quand aucun agent n'attend.

use std::pin::pin;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use ai::budget::{DailyBudget, Ledger};
use ai::context::{ContextError, Nonce};
use ai::draft::{self, Material, NoDraft};
use ai::guard::Reserved;
use ai::llm::{ChatReply, ChatRequest, LlmClient, LlmError, Reasoning};
use ai::opinion::Held;
use ai::personal::Known;
use ai::profile::{Hosting, Profile};
use ai::summary::Summary;
use ai::verify::{Blocked, HandoffReason, Outcome};
use domain::ai_run::{Proposal, Reason, Usage};
use domain::ports::{Clock, SecretRngError};
use domain::response::AllowedLinks;
use domain::source::{Source, SourceId};
use domain::{AiRunId, Locale, Timestamp, limits};
use sqlx::PgPool;
use store::ai_runs::{self, Cited, Plan, Written};
use store::ai_sandbox::{self, Card, Tried};
use store::conversation::RepoError;
use store::service_settings;
use store::sources::{self, SourcesError};
use tokio::sync::Notify;

use crate::pass_log::{self, Task};
use crate::reception::Pause;

/// Ce dont la tâche a besoin.
pub struct Drafter<C> {
    pub pool: PgPool,
    /// Tailles et lieu du modèle de cette fonction (ADR 0030). Un modèle externe ne fait aucun brouillon : la fiche qui
    /// remplace le message (ADR 0026) n'est pas branchée.
    pub profile: Profile,
    pub client: C,
    /// Nom du modèle, gardé avec chaque passage.
    pub model: String,
    /// Liens permis par la configuration du serveur, tant que l'écran n'en a pas enregistré d'autres.
    pub allowed: AllowedLinks,
    pub nonce: fn() -> Result<Nonce, SecretRngError>,
    /// Pendant un passage, délai entre deux vérifications qu'il est toujours voulu.
    pub recheck: Duration,
}

/// Pourquoi un passage n'a rien donné : le détail va au journal, l'agent lit la [`Reason`]. Sans contenu.
#[derive(Debug, thiserror::Error)]
enum Failed {
    #[error(transparent)]
    NoDraft(#[from] NoDraft),
    #[error("l'IA passe la main : {0:?}")]
    Handoff(HandoffReason),
    #[error("fiches illisibles : {0}")]
    Sources(#[from] SourcesError),
    #[error("réglages de l'IA illisibles : {0}")]
    Settings(#[from] store::bot::BotStoreError),
    #[error("lecture des fiches interrompue")]
    Reading(#[from] tokio::task::JoinError),
    #[error(transparent)]
    Rng(#[from] SecretRngError),
}

impl From<sqlx::Error> for Failed {
    fn from(error: sqlx::Error) -> Self {
        Self::Sources(error.into())
    }
}

/// Un passage toutes les `AI_DRAFT_POLL_INTERVAL`, jusqu'à l'arrêt. Un passage qui n'avance plus est abandonné après
/// `AI_DRAFT_PASS_MAX` : la boucle bat pendant qu'il tourne, rien d'autre ne le dirait.
pub async fn run<C: LlmClient + Sync, K: Clock + Sync, P: Pause>(drafter: &Drafter<C>, clock: &K, pause: &mut P) {
    loop {
        let stuck = Notify::new();
        let mut waited = Duration::ZERO;
        let mut work = pin!(pass_log::watch(Task::AiDrafts, async {
            tokio::select! {
                biased;
                done = drafter.pass(clock) => Some(done),
                () = stuck.notified() => None,
            }
        }));
        let (timed, done) = loop {
            tokio::select! {
                biased;
                done = &mut work => break done,
                go = pause.pause(limits::AI_DRAFT_POLL_INTERVAL) => if !go { return },
            }
            waited = waited.saturating_add(limits::AI_DRAFT_POLL_INTERVAL);
            if waited >= limits::AI_DRAFT_PASS_MAX {
                stuck.notify_one();
            }
        };
        match done {
            Some(Ok(count)) => timed.done(count),
            None => {
                tracing::error!("brouillon de l'IA abandonné : le passage n'avançait plus");
                timed.failed(0);
            }
            Some(Err(error)) => {
                tracing::warn!(%error, "brouillons de l'IA : base illisible, nouvel essai au prochain passage");
                timed.failed(0);
            }
        }
        if !pause.pause(limits::AI_DRAFT_POLL_INTERVAL).await {
            return;
        }
    }
}

impl<C: LlmClient + Sync> Drafter<C> {
    /// Fait le plus ancien brouillon demandé ; rend 1, ou 0 s'il n'y en avait pas.
    async fn pass<K: Clock + Sync>(&self, clock: &K) -> Result<u64, RepoError> {
        // Le même instant pour tout le passage : sa dépense compte au jour où il commence, comme en base.
        let now = clock.now();
        let profile = &self.profile;
        let mut conn = self.pool.acquire().await?;
        let cut = ai_runs::interrupt(&mut conn, now).await? + ai_sandbox::interrupt(&mut conn, now).await?;
        if cut > 0 {
            tracing::warn!(count = cut, "brouillons de l'IA interrompus par un arrêt ou une panne");
        }
        let (settings, _) = service_settings::ai_drafts(&mut conn).await?;
        let used = ai_runs::spent(&mut conn, now).await?;
        let left = DailyBudget::for_profile(
            profile,
            settings.calls(),
            settings.calls().saturating_mul(profile.output_tokens()),
        )
        .after(used);
        let limited = if profile.hosting() == Hosting::External {
            Some(Reason::Unavailable)
        } else {
            (left.calls < draft::CALLS_MIN).then_some(Reason::Budget)
        };
        let barred = if settings.on() { limited } else { Some(Reason::Unavailable) };
        let plan = |barred: Option<Reason>| {
            let worst = if barred.is_some() { Usage::default() } else { draft::worst(profile) };
            Plan { model: &self.model, rules_version: draft::RULES_VERSION, worst }
        };
        let Some(job) = ai_runs::claim(&mut conn, plan(barred), now).await? else {
            // Un essai ne lit aucun message : il se fait aussi quand l'IA est éteinte, pour la juger avant de l'allumer.
            let Some(job) = ai_sandbox::claim(&mut conn, plan(limited), now).await? else { return Ok(0) };
            drop(conn);
            let ledger = Ledger::new(left, now, Usage::default());
            let tried = tokio::select! {
                biased;
                () = self.agent_waits() => Tried::without(Reason::Interrupted),
                tried = self.tried(&job, limited, &ledger, (now, settings.verified_since(now))) => tried,
            };
            let mut conn = self.pool.acquire().await?;
            let _noted = ai_sandbox::finish(&mut conn, job.id, &tried, ledger.used(), clock.now()).await?;
            return Ok(1);
        };
        // Rendue au groupe : le modèle peut mettre des minutes.
        drop(conn);
        let ledger = Ledger::new(left, now, Usage::default());
        let outcome = match barred {
            Some(reason) => Err(reason),
            None => tokio::select! {
                biased;
                () = self.withdrawn(job.id) => Err(Reason::Unavailable),
                done = async {
                    let names = job.names.iter().map(|name| Known::Name(name));
                    let known: Vec<Known<'_>> = names.chain(job.addresses.iter().map(|one| Known::Exact(one))).collect();
                    let trail = Trail::default();
                    self.draft((&job.message, job.lang), &known, &ledger, (now, settings.verified_since(now)), &trail).await
                } => done.map_err(|failed| told(&failed)),
            },
        };
        let mut conn = self.pool.acquire().await?;
        // Faux : la personne a été effacée entre-temps, il n'y a plus rien à noter.
        let _noted =
            ai_runs::finish(&mut conn, job.id, outcome.as_ref().map_err(|r| *r), ledger.used(), clock.now()).await?;
        Ok(1)
    }

    /// Finit dès que le passage n'est plus voulu : IA éteinte, ou personne effacée. Une base illisible l'arrête aussi.
    async fn withdrawn(&self, run: AiRunId) {
        loop {
            tokio::time::sleep(self.recheck).await;
            let wanted = async { ai_runs::wanted(&mut *self.pool.acquire().await?, run).await };
            match wanted.await {
                Ok(true) => {}
                Ok(false) => {
                    tracing::info!("brouillon de l'IA abandonné : IA éteinte, ou personne effacée");
                    return;
                }
                Err(error) => {
                    tracing::error!(%error, "brouillon de l'IA abandonné : base illisible");
                    return;
                }
            }
        }
    }

    /// Finit dès qu'un agent attend un brouillon : il passe avant l'essai en cours. Une base illisible n'arrête rien : l'essai
    /// ne lit aucun message, et un brouillon n'y serait pas demandé non plus.
    async fn agent_waits(&self) {
        loop {
            tokio::time::sleep(self.recheck).await;
            let waiting = async { ai_runs::waiting(&mut *self.pool.acquire().await?).await };
            match waiting.await {
                Ok(true) => {
                    tracing::info!("essai de l'IA abandonné : un agent attend un brouillon");
                    return;
                }
                Ok(false) => {}
                Err(error) => tracing::warn!(%error, "attente des agents illisible pendant un essai de l'IA"),
            }
        }
    }

    /// Un essai du bac à sable : le même chemin qu'un brouillon, et ce qu'il a traversé.
    async fn tried(
        &self,
        job: &ai_sandbox::Job,
        barred: Option<Reason>,
        ledger: &Ledger,
        times: (Timestamp, Option<Timestamp>),
    ) -> Tried {
        let trail = Trail::default();
        let done = match barred {
            Some(reason) => Err((reason, None)),
            None => {
                let done = self.draft((job.question.as_str(), job.lang), &[], ledger, times, &trail).await;
                done.map_err(|failed| (told(&failed), refused_by(&failed)))
            }
        };
        let seen = trail.0.into_inner().unwrap_or_else(PoisonError::into_inner);
        let cited: &[Cited] = done.as_ref().map_or(&[], |written| &written.sources);
        let cards = seen.cards.into_iter();
        let cards = cards.map(|card| Card { cited: cited.iter().any(|one| one.source == card.source), card }).collect();
        let refused = matches!(done, Err((Reason::Refused, _) | (_, Some(_))));
        let raw = seen.last_reply.filter(|_| refused);
        Tried {
            failed_check: done.as_ref().err().and_then(|(_, check)| *check),
            question_cut: seen.question_cut,
            outcome: done.map(|written| (written.proposal, written.body)).map_err(|(reason, _)| reason),
            masked: seen.masked,
            // PostgreSQL refuse un caractère nul, qu'un modèle peut rendre.
            raw: raw.map(|text| text.chars().filter(|c| *c != '\0').take(limits::AI_SANDBOX_RAW_MAX_CHARS).collect()),
            cards,
        }
    }

    /// Du message à la proposition vérifiée ; `trail` garde les étapes.
    async fn draft(
        &self,
        (message, lang): (&str, Locale),
        known: &[Known<'_>],
        ledger: &Ledger,
        (now, since): (Timestamp, Option<Timestamp>),
        trail: &Trail,
    ) -> Result<Written, Failed> {
        let profile = &self.profile;
        let question = draft::screen(profile, message, known)?;
        let summary = self.summary(profile, now, since).await?;
        let allowed = store::links::in_force(&mut *self.pool.acquire().await?, &self.allowed).await?;
        let (topics, _) = store::ai_topics::load(&mut *self.pool.acquire().await?).await?;
        let client = Watched(&self.client, trail);
        let (allowed, topics) = (&allowed, &topics);
        let material = Material { profile, summary: &summary, lang, allowed, topics, reasoning: Reasoning::Off };
        trail.note(|seen| {
            seen.masked = Some(question.masked().text().to_owned());
            seen.question_cut = question.cut_short();
        });
        let choice = draft::choose(&client, ledger, now, &material, question).await?;
        let cards = self.cards(choice.ids().to_vec(), lang, now, since).await?;
        let ready = draft::ready(&material, choice, &cards, (self.nonce)()?)?;
        trail.note(|seen| seen.cards = cited(&ready.given(), &cards));
        let written = draft::write(&client, ledger, now, &material, ready).await?;
        let (proposal, draft) = match written.outcome {
            Outcome::Answer(draft) => (Proposal::Answer, draft),
            Outcome::Clarify(draft) => (Proposal::Question, draft),
            Outcome::Handoff(why) => return Err(Failed::Handoff(why)),
        };
        Ok(Written {
            proposal,
            body: draft.text().to_owned(),
            question_cut: written.question_cut,
            sources: cited(draft.sources(), &cards),
        })
    }

    /// Le sommaire des fiches en service, lu et découpé sur un fil à part : des centaines d'articles gêneraient les autres tâches.
    async fn summary(&self, profile: &Profile, now: Timestamp, since: Option<Timestamp>) -> Result<Summary, Failed> {
        let (pool, profile) = (self.pool.clone(), profile.clone());
        aside(async move {
            let read = sources::cards(&mut *pool.acquire().await?, now, since).await?;
            Ok(Summary::build(&profile, draft::RULES, &read.cards))
        })
        .await
    }

    /// Le texte des fiches choisies, de même.
    async fn cards(
        &self,
        ids: Vec<SourceId>,
        lang: Locale,
        now: Timestamp,
        since: Option<Timestamp>,
    ) -> Result<Vec<Source>, Failed> {
        let pool = self.pool.clone();
        aside(async move { Ok(sources::chosen(&mut *pool.acquire().await?, &ids, lang, now, since).await?) }).await
    }
}

/// Fiches qui ne tiennent pas dans le sommaire que lit le modèle : la page des réglages le dit (P6-T5b2d).
#[must_use]
pub fn left_out(cards: &[Source]) -> usize {
    Summary::build(&Profile::local(), draft::RULES, cards).left_out()
}

async fn aside<T: Send + 'static>(work: impl Future<Output = Result<T, Failed>> + Send + 'static) -> Result<T, Failed> {
    let handle = tokio::runtime::Handle::current();
    // Le compte des requêtes SQL du passage suit le travail sur l'autre fil.
    let work = store::tally::carried(work);
    tokio::task::spawn_blocking(move || handle.block_on(work)).await?
}

/// Les fiches de cette liste, avec le titre que le modèle a lu.
fn cited(ids: &[SourceId], cards: &[Source]) -> Vec<Cited> {
    ids.iter().filter_map(|id| cards.iter().find(|card| card.id() == *id).map(titled)).collect()
}

fn titled(card: &Source) -> Cited {
    Cited { source: card.id(), title: card.title().to_owned() }
}

/// Par où passe un brouillon ; seul le bac à sable le montre.
#[derive(Default)]
struct Trail(Mutex<Seen>);

#[derive(Default)]
struct Seen {
    /// La question que le modèle a lue.
    masked: Option<String>,
    question_cut: bool,
    cards: Vec<Cited>,
    /// Celle du dernier appel, s'il a répondu.
    last_reply: Option<String>,
}

impl Trail {
    fn note(&self, write: impl FnOnce(&mut Seen)) {
        write(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner));
    }
}

/// La vérification qui a refusé la réponse du modèle.
fn refused_by(failed: &Failed) -> Option<u8> {
    match failed {
        Failed::NoDraft(NoDraft::Blocked(blocked)) => Some(blocked.number()),
        // V14, une panne du second avis exceptée : elle ne juge pas la réponse.
        Failed::NoDraft(NoDraft::Reply(Held::Subject(_) | Held::Unsure)) => Some(14),
        _ => None,
    }
}

/// Dit la panne au journal ; rend ce que l'agent lira.
fn told(failed: &Failed) -> Reason {
    let reason = reason(failed);
    if reason == Reason::Unavailable {
        tracing::error!(error = %failed, "brouillon de l'IA impossible");
    } else {
        tracing::info!(error = %failed, "aucune proposition de l'IA");
    }
    reason
}

/// Ce que l'agent lit à la place d'un brouillon.
fn reason(failed: &Failed) -> Reason {
    match failed {
        // Le second avis donne la raison de la garde qu'il double, ou son doute.
        Failed::NoDraft(NoDraft::Opinion(Held::Subject(subject))) => reason(&NoDraft::Reserved(*subject).into()),
        Failed::NoDraft(NoDraft::Reply(Held::Subject(Reserved::Religious))) => Reason::Religious,
        Failed::NoDraft(NoDraft::Opinion(Held::Unsure)) => Reason::Unclear,
        Failed::NoDraft(
            NoDraft::Opinion(Held::Model(LlmError::BudgetExhausted))
            | NoDraft::Reply(Held::Model(LlmError::BudgetExhausted)),
        ) => Reason::Budget,
        // Un avis coupé ou illisible ne dit rien du texte : c'est le modèle qui ne marche pas, et le journal le dit.
        Failed::NoDraft(
            NoDraft::Opinion(Held::Unreadable | Held::Model(_)) | NoDraft::Reply(Held::Unreadable | Held::Model(_)),
        ) => Reason::Unavailable,
        Failed::NoDraft(NoDraft::Reserved(Reserved::PrayerTime)) => Reason::PrayerTime,
        Failed::NoDraft(NoDraft::Reserved(Reserved::Religious) | NoDraft::Blocked(Blocked::Religious))
        | Failed::Handoff(HandoffReason::Religious) => Reason::Religious,
        Failed::NoDraft(NoDraft::Reserved(Reserved::MosqueAccount) | NoDraft::Blocked(Blocked::MosqueAccount))
        | Failed::Handoff(HandoffReason::Sensitive) => Reason::MosqueAccount,
        Failed::NoDraft(NoDraft::Reserved(Reserved::Topic) | NoDraft::Blocked(Blocked::Topic)) => Reason::Topic,
        Failed::NoDraft(NoDraft::Context(ContextError::NoSource)) | Failed::Handoff(HandoffReason::NotCovered) => {
            Reason::NotCovered
        }
        Failed::Handoff(HandoffReason::Frustration | HandoffReason::Unclear) => Reason::Unclear,
        Failed::NoDraft(NoDraft::Context(_) | NoDraft::Model(LlmError::RequestTooLarge)) => Reason::Unreadable,
        Failed::NoDraft(NoDraft::Model(LlmError::BudgetExhausted)) => Reason::Budget,
        Failed::NoDraft(
            NoDraft::Choice
            | NoDraft::Reply(_)
            | NoDraft::Blocked(_)
            | NoDraft::Model(LlmError::ReplyTooLarge | LlmError::Malformed | LlmError::Truncated),
        ) => Reason::Refused,
        Failed::NoDraft(NoDraft::Model(_))
        | Failed::Sources(_)
        | Failed::Settings(_)
        | Failed::Reading(_)
        | Failed::Rng(_) => Reason::Unavailable,
    }
}

/// Le modèle, dont le compte de jetons lus est comparé à notre estimation : au-delà, une requête pourrait dépasser son contexte.
struct Watched<'a, C>(&'a C, &'a Trail);

impl<C: LlmClient + Sync> LlmClient for Watched<'_, C> {
    async fn complete(&self, request: &ChatRequest) -> Result<ChatReply, LlmError> {
        // Un appel qui échoue ne doit pas laisser passer la réponse d'avant pour la sienne.
        // Un second avis, lui, juge cette réponse : le bac à sable montre le texte jugé.
        if !request.is_opinion() {
            self.1.note(|seen| seen.last_reply = None);
        }
        let reply = self.0.complete(request).await?;
        if reply.input_tokens > request.input_tokens() {
            tracing::warn!(
                counted = reply.input_tokens,
                estimated = request.input_tokens(),
                "le modèle compte plus de jetons que notre estimation"
            );
        }
        if !request.is_opinion() {
            self.1.note(|seen| seen.last_reply = Some(reply.text.clone()));
        }
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Chaque façon de ne pas donner de brouillon dit à l'agent la raison qui l'aide.
    #[test]
    fn ac_p6_t5_every_failure_has_a_reason() {
        let cases: [(Failed, Reason); 32] = [
            (NoDraft::Reserved(Reserved::PrayerTime).into(), Reason::PrayerTime),
            (NoDraft::Reserved(Reserved::Religious).into(), Reason::Religious),
            (NoDraft::Blocked(Blocked::Religious).into(), Reason::Religious),
            (Failed::Handoff(HandoffReason::Religious), Reason::Religious),
            (NoDraft::Reserved(Reserved::MosqueAccount).into(), Reason::MosqueAccount),
            (NoDraft::Blocked(Blocked::MosqueAccount).into(), Reason::MosqueAccount),
            (NoDraft::Reserved(Reserved::Topic).into(), Reason::Topic),
            (NoDraft::Blocked(Blocked::Topic).into(), Reason::Topic),
            (Failed::Handoff(HandoffReason::Sensitive), Reason::MosqueAccount),
            (NoDraft::Context(ContextError::NoSource).into(), Reason::NotCovered),
            (Failed::Handoff(HandoffReason::NotCovered), Reason::NotCovered),
            (Failed::Handoff(HandoffReason::Frustration), Reason::Unclear),
            (Failed::Handoff(HandoffReason::Unclear), Reason::Unclear),
            (NoDraft::Context(ContextError::EmptyQuestion).into(), Reason::Unreadable),
            (NoDraft::Model(LlmError::RequestTooLarge).into(), Reason::Unreadable),
            (NoDraft::Model(LlmError::BudgetExhausted).into(), Reason::Budget),
            (NoDraft::Choice.into(), Reason::Refused),
            (NoDraft::Blocked(Blocked::FakeQuote).into(), Reason::Refused),
            (NoDraft::Model(LlmError::Truncated).into(), Reason::Refused),
            (NoDraft::Model(LlmError::Timeout).into(), Reason::Unavailable),
            (NoDraft::Model(LlmError::Rejected).into(), Reason::Unavailable),
            (NoDraft::Opinion(Held::Subject(Reserved::Religious)).into(), Reason::Religious),
            (NoDraft::Opinion(Held::Subject(Reserved::PrayerTime)).into(), Reason::PrayerTime),
            (NoDraft::Opinion(Held::Unsure).into(), Reason::Unclear),
            (NoDraft::Opinion(Held::Unreadable).into(), Reason::Unavailable),
            (NoDraft::Opinion(Held::Model(LlmError::BudgetExhausted)).into(), Reason::Budget),
            (NoDraft::Reply(Held::Subject(Reserved::Religious)).into(), Reason::Religious),
            (NoDraft::Reply(Held::Subject(Reserved::MosqueAccount)).into(), Reason::Refused),
            (NoDraft::Reply(Held::Model(LlmError::Timeout)).into(), Reason::Unavailable),
            (NoDraft::Reply(Held::Model(LlmError::Truncated)).into(), Reason::Unavailable),
            (SecretRngError::Unavailable.into(), Reason::Unavailable),
            (sqlx::Error::PoolTimedOut.into(), Reason::Unavailable),
        ];
        for (failed, expected) in cases {
            assert_eq!(reason(&failed), expected, "{failed}");
        }
    }
}
