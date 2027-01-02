//! Textes que l'IA écrit pour un agent (P6-T3), traductions et résumés, dans la tâche des brouillons et sous le même budget : un texte s'écrit quand aucun
//! brouillon n'attend. Rien ne part : la page le montre « non relu », à côté de l'original.

use ai::budget::{DailyBudget, Ledger, Usage};
use ai::llm::{LlmClient, LlmError};
use ai::personal::Known;
use ai::profile::{Hosting, Profile};
use ai::recap::{self, recap};
use ai::translate::{self, Extent, NoText};
use domain::Timestamp;
use domain::ai_run::Reason;
use domain::ai_use::AiUse;
use domain::ports::Clock;
use domain::service_settings::AiDrafts;
use store::ai_runs::Plan;
use store::ai_texts::{self, Text, Work};
use store::conversation::RepoError;

use crate::ai_drafts::{Drafter, Trail, Wanted, Watched};

impl<C: LlmClient + Sync> Drafter<C> {
    /// Écrit le plus ancien texte demandé ; faux s'il n'y en avait pas.
    pub(crate) async fn text_pass<K: Clock + Sync>(
        &self,
        clock: &K,
        settings: AiDrafts,
        left: DailyBudget,
        now: Timestamp,
    ) -> Result<bool, RepoError> {
        let profile = &self.profile;
        let barred = if profile.hosting() == Hosting::External {
            Some(Reason::Unavailable)
        } else {
            (left.calls == 0).then_some(Reason::Budget)
        };
        let worst = if barred.is_some() { Usage::default() } else { worst(profile) };
        let plan = Plan { model: &self.model, rules_version: translate::RULES_VERSION, worst };
        let Some(job) = ai_texts::claim(&mut *self.pool.acquire().await?, plan, now).await? else { return Ok(false) };
        let of = match job.work {
            Work::Summary { .. } => AiUse::Summary,
            Work::Message(_) | Work::Reply(_) => AiUse::Translate,
        };
        // Éteinte, toute l'IA ou cette fonction : rien n'est lu.
        let barred = if settings.runs(of) { barred } else { Some(Reason::Unavailable) };
        let ledger = Ledger::new(left, now, Usage::default());
        let trail = Trail::default();
        let outcome = match barred {
            Some(reason) => Err(reason),
            None => tokio::select! {
                biased;
                () = self.withdrawn(Wanted::Text(job.id), None) => Err(Reason::Unavailable),
                done = async {
                    let names = job.names.iter().map(|name| Known::Name(name));
                    let known: Vec<Known<'_>> = names.chain(job.addresses.iter().map(|one| Known::Exact(one))).collect();
                    let client = Watched(&self.client, &trail);
                    let (extent, text) = match &job.work {
                        Work::Summary { turns, older } => {
                            let exchange = (turns.as_slice(), *older, job.lang);
                            let done = recap(&client, &ledger, now, profile, exchange, &known).await?;
                            return Ok(Text { body: done.body, cut: done.cut, numbers_differ: done.numbers_differ });
                        }
                        Work::Message(text) => (Extent::Start, text),
                        Work::Reply(text) => (Extent::Whole, text),
                    };
                    let done = translate::translate(&client, &ledger, now, profile, (extent, text, job.lang), &known).await?;
                    Ok(Text { body: done.body, cut: done.cut, numbers_differ: done.numbers_differ })
                } => done.map_err(|failed| told(&failed)),
            },
        };
        let mut conn = self.pool.acquire().await?;
        // Faux : la personne a été effacée entre-temps, il n'y a plus rien à noter.
        let _noted =
            ai_texts::finish(&mut conn, job.id, outcome.as_ref().map_err(|r| *r), ledger.used(), clock.now()).await?;
        Ok(true)
    }
}

/// Dépense au pire, notée avant de savoir quel texte vient : deux appels d'un résumé, ou une longue traduction.
fn worst(profile: &Profile) -> Usage {
    let (one, two) = (translate::worst(profile), recap::worst(profile));
    Usage {
        calls: one.calls.max(two.calls),
        input_tokens: one.input_tokens.max(two.input_tokens),
        output_tokens: one.output_tokens.max(two.output_tokens),
    }
}

/// Dit la panne au journal ; rend ce que l'agent lira.
fn told(failed: &NoText) -> Reason {
    let reason = reason(failed);
    if reason == Reason::Unavailable {
        tracing::error!(error = %failed, "texte de l'IA impossible");
    } else {
        tracing::info!(error = %failed, "aucun texte de l'IA");
    }
    reason
}

fn reason(failed: &NoText) -> Reason {
    match failed {
        NoText::Context(_) | NoText::TooLong | NoText::Model(LlmError::RequestTooLarge) => Reason::Unreadable,
        NoText::Model(LlmError::BudgetExhausted) => Reason::Budget,
        NoText::Refused(_) | NoText::Model(LlmError::ReplyTooLarge | LlmError::Malformed | LlmError::Truncated) => {
            Reason::Refused
        }
        NoText::Model(_) => Reason::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ai::context::ContextError;
    use ai::translate::Unfaithful;

    /// P6-T13 : la dépense notée d'avance couvre un résumé (deux appels) comme une longue traduction.
    #[test]
    fn ac_p6_t13_worst_spending_covers_both_texts() {
        let profile = Profile::local();
        let long = translate::worst(&profile);
        let expected = Usage { calls: 2, input_tokens: 48_000, output_tokens: long.output_tokens.max(1_200) };
        assert_eq!(worst(&profile), expected);
    }

    /// Chaque façon de ne pas traduire dit à l'agent la raison qui l'aide.
    #[test]
    fn ac_p6_t3_every_failure_has_a_reason() {
        for (failed, expected) in [
            (ContextError::EmptyQuestion.into(), Reason::Unreadable),
            (LlmError::RequestTooLarge.into(), Reason::Unreadable),
            (NoText::TooLong, Reason::Unreadable),
            (LlmError::BudgetExhausted.into(), Reason::Budget),
            (Unfaithful::Tag.into(), Reason::Refused),
            (LlmError::Truncated.into(), Reason::Refused),
            (LlmError::Malformed.into(), Reason::Refused),
            (LlmError::ReplyTooLarge.into(), Reason::Refused),
            (LlmError::Timeout.into(), Reason::Unavailable),
            (LlmError::MessageNotAllowed.into(), Reason::Unavailable),
        ] {
            let failed: NoText = failed;
            assert_eq!(reason(&failed), expected, "{failed}");
        }
    }
}
