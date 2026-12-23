//! Budget journalier de l'IA (AI §8, F-AI-SAFETY) : appels et jetons de sortie par jour UTC, vérifiés AVANT l'appel.
//! Un modèle local ne coûte pas d'argent, mais du temps de calcul sur le serveur partagé : il est borné de même.

use domain::inbox::utc_day;
use domain::timestamp::Timestamp;

use crate::llm::{ChatReply, ChatRequest, LlmClient, LlmError};

/// Plafond d'un jour UTC (configuration).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DailyBudget {
    pub calls: u32,
    pub output_tokens: u32,
}

/// Dépense du jour en cours. Au démarrage, reprend ce qui a déjà été dépensé aujourd'hui (trace des passages, P6-T5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ledger {
    budget: DailyBudget,
    day: i64,
    calls: u32,
    output_tokens: u32,
}

impl Ledger {
    pub fn new(budget: DailyBudget, now: Timestamp, calls: u32, output_tokens: u32) -> Self {
        Self { budget, day: utc_day(now.as_unix_micros()), calls, output_tokens }
    }

    fn roll(&mut self, now: Timestamp) {
        let today = utc_day(now.as_unix_micros());
        // Seulement vers l'avant : une horloge qui recule ne rend jamais la dépense du jour.
        if today > self.day {
            *self = Self::new(self.budget, now, 0, 0);
        }
    }

    /// Réserve un appel : rend les jetons de sortie qui restent aujourd'hui, ou `BudgetExhausted`.
    pub fn admit(&mut self, now: Timestamp) -> Result<u32, LlmError> {
        self.roll(now);
        let remaining = self.budget.output_tokens.saturating_sub(self.output_tokens);
        if self.calls >= self.budget.calls || remaining == 0 {
            return Err(LlmError::BudgetExhausted);
        }
        self.calls += 1;
        Ok(remaining)
    }

    /// Jetons réellement écrits par le modèle (raisonnement compris), comptés au jour de l'appel.
    pub fn record(&mut self, now: Timestamp, output_tokens: u32) {
        self.roll(now);
        self.output_tokens = self.output_tokens.saturating_add(output_tokens);
    }
}

/// Appel au modèle sous budget : refusé sans appel si le jour est épuisé, plafond de sortie réduit à ce qui reste.
pub async fn complete<C: LlmClient>(
    client: &C,
    ledger: &mut Ledger,
    now: Timestamp,
    request: ChatRequest,
) -> Result<ChatReply, LlmError> {
    let remaining = ledger.admit(now)?;
    let request = request.capped(remaining);
    match client.complete(&request).await {
        Ok(reply) => {
            ledger.record(now, reply.output_tokens);
            Ok(reply)
        }
        // Le modèle a pu écrire jusqu'au plafond accordé : il est compté.
        Err(error @ (LlmError::Truncated | LlmError::Timeout | LlmError::ReplyTooLarge | LlmError::Malformed)) => {
            ledger.record(now, request.max_output_tokens);
            Err(error)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Reasoning;
    use crate::redact::redact;
    use crate::scripted::ScriptedLlm;

    const DAY: i64 = 86_400_000_000;

    fn at(micros: i64) -> Result<Timestamp, domain::timestamp::TimestampError> {
        Timestamp::from_unix_micros(micros)
    }

    fn reply(output_tokens: u32) -> Result<ChatReply, LlmError> {
        Ok(ChatReply { text: "ok".into(), input_tokens: 10, output_tokens })
    }

    fn request(max: u32) -> Result<ChatRequest, LlmError> {
        ChatRequest::new("consignes", &redact("question", &[])?, max, Reasoning::On)
    }

    #[tokio::test]
    async fn ac_p6_t1_budget_cutoff() -> Result<(), Box<dyn std::error::Error>> {
        let llm = ScriptedLlm::new(vec![reply(60), reply(30), reply(5), reply(5)]);
        let mut ledger = Ledger::new(DailyBudget { calls: 3, output_tokens: 100 }, at(20_000 * DAY)?, 0, 0);
        let now = at(20_000 * DAY + 1)?;
        // Premier appel : le plafond de la requête (500) est ramené à ce qui reste du jour (100).
        complete(&llm, &mut ledger, now, request(500)?).await?;
        // Deuxième : il reste 40 jetons, la requête est plafonnée à 40.
        complete(&llm, &mut ledger, now, request(500)?).await?;
        let caps: Vec<u32> = llm.requests().iter().map(|r| r.max_output_tokens).collect();
        assert_eq!(caps, [100, 40]);
        // Troisième : il reste 10 jetons et un appel ; quatrième : plus d'appel, refusé SANS appeler le modèle.
        complete(&llm, &mut ledger, now, request(500)?).await?;
        assert_eq!(complete(&llm, &mut ledger, now, request(500)?).await, Err(LlmError::BudgetExhausted));
        assert_eq!(llm.requests().len(), 3);
        // Le lendemain (UTC), le budget repart.
        complete(&llm, &mut ledger, at(20_001 * DAY)?, request(500)?).await?;
        assert_eq!(llm.requests().len(), 4);
        // Une horloge qui recule d'un jour ne remet pas la dépense à zéro.
        let mut ledger = Ledger::new(DailyBudget { calls: 1, output_tokens: 100 }, at(20_001 * DAY)?, 1, 0);
        assert_eq!(complete(&llm, &mut ledger, at(20_000 * DAY)?, request(500)?).await, Err(LlmError::BudgetExhausted));
        assert_eq!(llm.requests().len(), 4);
        Ok(())
    }

    #[tokio::test]
    async fn ac_p6_t1_budget_counts_cap_on_cut_reply() -> Result<(), Box<dyn std::error::Error>> {
        // Réponse coupée, délai dépassé : le plafond accordé est compté, le jour s'épuise.
        let llm = ScriptedLlm::new(vec![Err(LlmError::Truncated), Err(LlmError::Timeout), reply(1)]);
        let now = at(20_000 * DAY)?;
        let mut ledger = Ledger::new(DailyBudget { calls: 10, output_tokens: 300 }, now, 0, 0);
        assert_eq!(complete(&llm, &mut ledger, now, request(150)?).await, Err(LlmError::Truncated));
        assert_eq!(complete(&llm, &mut ledger, now, request(150)?).await, Err(LlmError::Timeout));
        assert_eq!(complete(&llm, &mut ledger, now, request(150)?).await, Err(LlmError::BudgetExhausted));
        assert_eq!(llm.requests().len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn ac_p6_t1_budget_cutoff_on_tokens_and_restart() -> Result<(), Box<dyn std::error::Error>> {
        let llm = ScriptedLlm::new(vec![reply(5), Err(LlmError::Timeout)]);
        let now = at(20_000 * DAY + 5)?;
        // Reprise au démarrage : 100 jetons déjà dépensés aujourd'hui sur 100 → aucun appel.
        let mut spent = Ledger::new(DailyBudget { calls: 10, output_tokens: 100 }, now, 1, 100);
        assert_eq!(complete(&llm, &mut spent, now, request(50)?).await, Err(LlmError::BudgetExhausted));
        assert!(llm.requests().is_empty());
        // Un appel déjà fait aujourd'hui sur 3 : deux permis, dont un en échec qui compte quand même (le serveur a
        // travaillé), puis refus sans appel.
        let mut ledger = Ledger::new(DailyBudget { calls: 3, output_tokens: 100 }, now, 1, 0);
        assert_eq!(complete(&llm, &mut ledger, now, request(50)?).await?.output_tokens, 5);
        assert_eq!(complete(&llm, &mut ledger, now, request(50)?).await, Err(LlmError::Timeout));
        assert_eq!(complete(&llm, &mut ledger, now, request(50)?).await, Err(LlmError::BudgetExhausted));
        assert_eq!(llm.requests().len(), 2);
        Ok(())
    }
}
