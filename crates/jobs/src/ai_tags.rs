//! Étiquette proposée à l'arrivée (P6-T4a), dans la tâche des brouillons et sous le même budget, quand aucun agent n'attend. Chaque
//! nouvelle demande est lue une fois. La réception et la répartition n'attendent jamais le modèle : elles sont déjà finies.

use ai::budget::{DailyBudget, Ledger, Usage};
use ai::llm::{LlmClient, LlmError};
use ai::personal::Known;
use ai::profile::Hosting;
use ai::tagging::{self, NoTag};
use domain::ai_use::AiUse;
use domain::ports::Clock;
use domain::service_settings::AiDrafts;
use domain::{TagId, Timestamp};
use store::ai_runs::Plan;
use store::ai_tags::{self, Job};
use store::conversation::RepoError;
use store::tags::{self, TagState};

use crate::ai_drafts::{Drafter, Trail, Wanted, Watched};

impl<C: LlmClient + Sync> Drafter<C> {
    /// Lit la plus ancienne demande neuve ; faux s'il n'y en avait pas, ou si rien ne doit être lu.
    pub(crate) async fn tag_pass<K: Clock + Sync>(
        &self,
        clock: &K,
        settings: AiDrafts,
        left: DailyBudget,
        now: Timestamp,
    ) -> Result<bool, RepoError> {
        // La seconde moitié des appels du jour reste aux agents : un afflux de demandes ne les prive pas de brouillons.
        let spared = left.calls.saturating_mul(2) > settings.calls();
        if !settings.runs(AiUse::Tags) || self.profile.hosting() == Hosting::External || !spared {
            return Ok(false);
        }
        let worst = tagging::worst(&self.profile);
        let plan = Plan { model: &self.model, rules_version: tagging::RULES_VERSION, worst };
        let mut conn = self.pool.acquire().await?;
        let Some(job) = ai_tags::claim(&mut conn, plan, now).await? else { return Ok(false) };
        let catalogue = tags::list(&mut conn).await.map_err(|error| {
            tracing::error!(%error, "étiquettes illisibles : rien n'est proposé");
            RepoError::Corrupt
        })?;
        // Rendue au groupe : le modèle peut mettre du temps.
        drop(conn);
        let active = catalogue.iter().filter(|tag| tag.state == TagState::Active);
        let (ids, lines): (Vec<TagId>, Vec<String>) = active
            .map(|tag| match tag.description.as_str() {
                "" => (tag.id, tag.labels.fr().to_owned()),
                covers => (tag.id, format!("{} : {covers}", tag.labels.fr())),
            })
            .unzip();
        let ledger = Ledger::new(left, now, Usage::default());
        let tag = tokio::select! {
            biased;
            () = self.withdrawn(Wanted::Tag(job.conversation), None) => None,
            read = self.tag(&job, &lines, &ledger, now) => read.unwrap_or_else(|failed| { told(&failed); None }),
        };
        let tag = tag.and_then(|at| ids.get(at).copied());
        let mut conn = self.pool.acquire().await?;
        // Faux : la personne a été effacée entre-temps, il n'y a plus rien à noter.
        let _noted = ai_tags::finish(&mut conn, job.conversation, tag, ledger.used(), clock.now()).await?;
        Ok(true)
    }

    async fn tag(&self, job: &Job, lines: &[String], ledger: &Ledger, now: Timestamp) -> Result<Option<usize>, NoTag> {
        let names = job.names.iter().map(|name| Known::Name(name));
        let known: Vec<Known<'_>> = names.chain(job.addresses.iter().map(|one| Known::Exact(one))).collect();
        let trail = Trail::default();
        let client = Watched(&self.client, &trail);
        tagging::propose(&client, ledger, now, &self.profile, lines, (&job.text, &known)).await
    }
}

/// Dit l'échec au journal, sans contenu : l'agent, lui, ne voit simplement aucune proposition.
fn told(failed: &NoTag) {
    match failed {
        NoTag::Context(_) | NoTag::Model(LlmError::Malformed | LlmError::Truncated | LlmError::BudgetExhausted) => {
            tracing::info!(error = %failed, "aucune étiquette proposée par l'IA");
        }
        NoTag::Model(_) => tracing::warn!(error = %failed, "étiquette de l'IA impossible"),
    }
}
