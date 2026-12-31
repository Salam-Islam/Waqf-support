//! Textes que l'IA écrit pour un agent (P6-T3), dans la tâche des brouillons et sous le même budget : une traduction se fait quand aucun
//! brouillon n'attend. Rien ne part : la page la montre « non relue », à côté de l'original.

use ai::budget::{DailyBudget, Ledger, Usage};
use ai::llm::{LlmClient, LlmError};
use ai::personal::Known;
use ai::profile::Hosting;
use ai::translate::{self, NoTranslation};
use domain::Timestamp;
use domain::ai_run::Reason;
use domain::ports::Clock;
use store::ai_runs::Plan;
use store::ai_texts::{self, Text};
use store::conversation::RepoError;

use crate::ai_drafts::{Drafter, Trail, Wanted, Watched};

impl<C: LlmClient + Sync> Drafter<C> {
    /// Écrit le plus ancien texte demandé ; faux s'il n'y en avait pas. `on` : l'IA est allumée.
    pub(crate) async fn text_pass<K: Clock + Sync>(
        &self,
        clock: &K,
        on: bool,
        left: DailyBudget,
        now: Timestamp,
    ) -> Result<bool, RepoError> {
        let profile = &self.profile;
        let barred = if !on || profile.hosting() == Hosting::External {
            Some(Reason::Unavailable)
        } else {
            (left.calls == 0).then_some(Reason::Budget)
        };
        let worst = if barred.is_some() { Usage::default() } else { translate::worst(profile) };
        let plan = Plan { model: &self.model, rules_version: translate::RULES_VERSION, worst };
        let Some(job) = ai_texts::claim(&mut *self.pool.acquire().await?, plan, now).await? else { return Ok(false) };
        let ledger = Ledger::new(left, now, Usage::default());
        let trail = Trail::default();
        let outcome = match barred {
            Some(reason) => Err(reason),
            None => tokio::select! {
                biased;
                () = self.withdrawn(Wanted::Text(job.id)) => Err(Reason::Unavailable),
                done = async {
                    let names = job.names.iter().map(|name| Known::Name(name));
                    let known: Vec<Known<'_>> = names.chain(job.addresses.iter().map(|one| Known::Exact(one))).collect();
                    let client = Watched(&self.client, &trail);
                    translate::translate(&client, &ledger, now, profile, (job.kind, &job.text, job.lang), &known).await
                } => done.map_err(|failed| told(&failed)),
            },
        };
        let outcome = outcome.map(|done| Text { body: done.body, cut: done.cut, numbers_differ: done.numbers_differ });
        let mut conn = self.pool.acquire().await?;
        // Faux : la personne a été effacée entre-temps, il n'y a plus rien à noter.
        let _noted =
            ai_texts::finish(&mut conn, job.id, outcome.as_ref().map_err(|r| *r), ledger.used(), clock.now()).await?;
        Ok(true)
    }
}

/// Dit la panne au journal ; rend ce que l'agent lira.
fn told(failed: &NoTranslation) -> Reason {
    let reason = reason(failed);
    if reason == Reason::Unavailable {
        tracing::error!(error = %failed, "traduction par l'IA impossible");
    } else {
        tracing::info!(error = %failed, "aucune traduction de l'IA");
    }
    reason
}

fn reason(failed: &NoTranslation) -> Reason {
    match failed {
        NoTranslation::Context(_) | NoTranslation::TooLong | NoTranslation::Model(LlmError::RequestTooLarge) => {
            Reason::Unreadable
        }
        NoTranslation::Model(LlmError::BudgetExhausted) => Reason::Budget,
        NoTranslation::Refused(_)
        | NoTranslation::Model(LlmError::ReplyTooLarge | LlmError::Malformed | LlmError::Truncated) => Reason::Refused,
        NoTranslation::Model(_) => Reason::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ai::context::ContextError;
    use ai::translate::Unfaithful;

    /// Chaque façon de ne pas traduire dit à l'agent la raison qui l'aide.
    #[test]
    fn ac_p6_t3_every_failure_has_a_reason() {
        for (failed, expected) in [
            (ContextError::EmptyQuestion.into(), Reason::Unreadable),
            (LlmError::RequestTooLarge.into(), Reason::Unreadable),
            (NoTranslation::TooLong, Reason::Unreadable),
            (LlmError::BudgetExhausted.into(), Reason::Budget),
            (Unfaithful::Tag.into(), Reason::Refused),
            (LlmError::Truncated.into(), Reason::Refused),
            (LlmError::Malformed.into(), Reason::Refused),
            (LlmError::ReplyTooLarge.into(), Reason::Refused),
            (LlmError::Timeout.into(), Reason::Unavailable),
            (LlmError::MessageNotAllowed.into(), Reason::Unavailable),
        ] {
            let failed: NoTranslation = failed;
            assert_eq!(reason(&failed), expected, "{failed}");
        }
    }
}
