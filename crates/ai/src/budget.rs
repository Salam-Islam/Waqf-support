//! Budget journalier de l'IA (AI §8, F-AI-SAFETY) : appels et jetons de sortie par jour UTC, vérifiés AVANT l'appel.
//! Un modèle local ne coûte pas d'argent, mais du temps de calcul sur le serveur partagé : il est borné de même.

use std::sync::Mutex;

use domain::inbox::utc_day;
use domain::timestamp::Timestamp;

use crate::llm::{ChatReply, ChatRequest, LlmClient, LlmError};

/// Plafond d'un jour UTC (configuration).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DailyBudget {
    pub calls: u32,
    pub output_tokens: u32,
}

/// Dépense du jour en cours, partagée par les appels simultanés : le verrou n'est jamais tenu pendant un appel. Au
/// démarrage, reprend ce qui a déjà été dépensé aujourd'hui (trace des passages, P6-T5). Ni copiable ni modifiable
/// autrement que par [`complete`].
#[derive(Debug)]
pub struct Ledger {
    budget: DailyBudget,
    spent: Mutex<Spent>,
}

#[derive(Debug, Clone, Copy)]
struct Spent {
    day: i64,
    calls: u32,
    output_tokens: u32,
}

/// Jetons réservés pour un appel, au jour de la réservation.
#[derive(Debug)]
struct Reservation {
    day: i64,
    tokens: u32,
}

impl Ledger {
    pub fn new(budget: DailyBudget, now: Timestamp, calls: u32, output_tokens: u32) -> Self {
        Self { budget, spent: Mutex::new(Spent { day: utc_day(now.as_unix_micros()), calls, output_tokens }) }
    }

    /// Réserve un appel et son plafond de sortie, ramené à ce qui reste aujourd'hui. Un appel abandonné ne rend rien.
    fn reserve(&self, now: Timestamp, wanted: u32) -> Result<Reservation, LlmError> {
        // Verrou empoisonné : la dépense n'est plus sûre, plus aucun appel.
        let mut spent = self.spent.lock().map_err(|_| LlmError::BudgetExhausted)?;
        let today = utc_day(now.as_unix_micros());
        // Seulement vers l'avant : une horloge qui recule ne rend jamais la dépense du jour.
        if today > spent.day {
            *spent = Spent { day: today, calls: 0, output_tokens: 0 };
        }
        let tokens = self.budget.output_tokens.saturating_sub(spent.output_tokens).min(wanted);
        if spent.calls >= self.budget.calls || tokens == 0 {
            return Err(LlmError::BudgetExhausted);
        }
        spent.calls += 1;
        spent.output_tokens += tokens;
        Ok(Reservation { day: spent.day, tokens })
    }

    /// Remplace la réserve par les jetons réellement écrits (raisonnement compris), si son jour court encore.
    fn settle(&self, reserved: Reservation, output_tokens: u32) {
        if let Ok(mut spent) = self.spent.lock()
            && spent.day == reserved.day
        {
            spent.output_tokens = spent.output_tokens.saturating_sub(reserved.tokens).saturating_add(output_tokens);
        }
    }
}

/// Appel au modèle sous budget : refusé sans appel si le jour est épuisé, plafond de sortie réduit à ce qui reste.
pub async fn complete<C: LlmClient>(
    client: &C,
    ledger: &Ledger,
    now: Timestamp,
    request: ChatRequest,
) -> Result<ChatReply, LlmError> {
    let reserved = ledger.reserve(now, request.max_output_tokens)?;
    let result = client.complete(&request.capped(reserved.tokens)).await;
    match &result {
        Ok(reply) => ledger.settle(reserved, reply.output_tokens),
        // Le modèle n'a rien écrit.
        Err(LlmError::Unavailable | LlmError::Rejected | LlmError::RequestTooLarge) => ledger.settle(reserved, 0),
        // Il a pu écrire jusqu'au plafond accordé : la réserve reste comptée.
        Err(_) => {}
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::Reasoning;
    use crate::redact::redact;
    use crate::scripted::ScriptedLlm;
    use std::task::{Context, Waker};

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
        let ledger = Ledger::new(DailyBudget { calls: 3, output_tokens: 100 }, at(20_000 * DAY)?, 0, 0);
        let now = at(20_000 * DAY + 1)?;
        // Premier appel : le plafond de la requête (500) est ramené à ce qui reste du jour (100).
        complete(&llm, &ledger, now, request(500)?).await?;
        // Deuxième : il reste 40 jetons, la requête est plafonnée à 40.
        complete(&llm, &ledger, now, request(500)?).await?;
        let caps: Vec<u32> = llm.requests().iter().map(|r| r.max_output_tokens).collect();
        assert_eq!(caps, [100, 40]);
        // Troisième : il reste 10 jetons et un appel ; quatrième : plus d'appel, refusé SANS appeler le modèle.
        complete(&llm, &ledger, now, request(500)?).await?;
        assert_eq!(complete(&llm, &ledger, now, request(500)?).await, Err(LlmError::BudgetExhausted));
        assert_eq!(llm.requests().len(), 3);
        // Le lendemain (UTC), le budget repart.
        complete(&llm, &ledger, at(20_001 * DAY)?, request(500)?).await?;
        assert_eq!(llm.requests().len(), 4);
        // Une horloge qui recule d'un jour ne remet pas la dépense à zéro.
        let ledger = Ledger::new(DailyBudget { calls: 1, output_tokens: 100 }, at(20_001 * DAY)?, 1, 0);
        assert_eq!(complete(&llm, &ledger, at(20_000 * DAY)?, request(500)?).await, Err(LlmError::BudgetExhausted));
        assert_eq!(llm.requests().len(), 4);
        Ok(())
    }

    #[tokio::test]
    async fn ac_p6_t1_budget_counts_cap_on_cut_reply() -> Result<(), Box<dyn std::error::Error>> {
        // Réponse coupée, délai dépassé : le plafond accordé est compté, le jour s'épuise.
        let llm = ScriptedLlm::new(vec![Err(LlmError::Truncated), Err(LlmError::Timeout), reply(1)]);
        let now = at(20_000 * DAY)?;
        let ledger = Ledger::new(DailyBudget { calls: 10, output_tokens: 300 }, now, 0, 0);
        assert_eq!(complete(&llm, &ledger, now, request(150)?).await, Err(LlmError::Truncated));
        assert_eq!(complete(&llm, &ledger, now, request(150)?).await, Err(LlmError::Timeout));
        assert_eq!(complete(&llm, &ledger, now, request(150)?).await, Err(LlmError::BudgetExhausted));
        assert_eq!(llm.requests().len(), 2);
        Ok(())
    }

    #[tokio::test]
    async fn ac_p6_t1_budget_cutoff_on_tokens_and_restart() -> Result<(), Box<dyn std::error::Error>> {
        let llm = ScriptedLlm::new(vec![reply(5), Err(LlmError::Timeout)]);
        let now = at(20_000 * DAY + 5)?;
        // Reprise au démarrage : 100 jetons déjà dépensés aujourd'hui sur 100 → aucun appel.
        let spent = Ledger::new(DailyBudget { calls: 10, output_tokens: 100 }, now, 1, 100);
        assert_eq!(complete(&llm, &spent, now, request(50)?).await, Err(LlmError::BudgetExhausted));
        assert!(llm.requests().is_empty());
        // Un appel déjà fait aujourd'hui sur 3 : deux permis, dont un en échec qui compte quand même (le serveur a
        // travaillé), puis refus sans appel.
        let ledger = Ledger::new(DailyBudget { calls: 3, output_tokens: 100 }, now, 1, 0);
        assert_eq!(complete(&llm, &ledger, now, request(50)?).await?.output_tokens, 5);
        assert_eq!(complete(&llm, &ledger, now, request(50)?).await, Err(LlmError::Timeout));
        assert_eq!(complete(&llm, &ledger, now, request(50)?).await, Err(LlmError::BudgetExhausted));
        assert_eq!(llm.requests().len(), 2);
        Ok(())
    }

    /// Modèle qui ne répond jamais : l'appel est abandonné (délai de l'appelant, arrêt du service).
    struct Silent;

    impl LlmClient for Silent {
        fn complete(&self, _: &ChatRequest) -> impl Future<Output = Result<ChatReply, LlmError>> + Send {
            std::future::pending()
        }
    }

    /// Audit du 22 déc. 2026 (A4) : un appel abandonné en cours de route garde son plafond compté.
    #[tokio::test]
    async fn ac_p6_t1_budget_counts_cancelled_call() -> Result<(), Box<dyn std::error::Error>> {
        let now = at(20_000 * DAY)?;
        let ledger = Ledger::new(DailyBudget { calls: 10, output_tokens: 100 }, now, 0, 0);
        {
            let mut call = std::pin::pin!(complete(&Silent, &ledger, now, request(70)?));
            assert!(call.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
        }
        // Il reste 30 jetons : le plafond suivant est réduit d'autant, puis la réponse rend ce qu'elle n'a pas écrit.
        let llm = ScriptedLlm::new(vec![reply(5), reply(1)]);
        complete(&llm, &ledger, now, request(500)?).await?;
        complete(&llm, &ledger, now, request(500)?).await?;
        let caps: Vec<u32> = llm.requests().iter().map(|r| r.max_output_tokens).collect();
        assert_eq!(caps, [30, 25]);
        Ok(())
    }

    /// Deux appels en même temps ne reçoivent jamais ensemble plus que le reste du jour, et le second n'attend pas.
    #[tokio::test]
    async fn ac_p6_t1_budget_shared_by_simultaneous_calls() -> Result<(), Box<dyn std::error::Error>> {
        let now = at(20_000 * DAY)?;
        let ledger = Ledger::new(DailyBudget { calls: 10, output_tokens: 100 }, now, 0, 0);
        let mut first = std::pin::pin!(complete(&Silent, &ledger, now, request(100)?));
        assert!(first.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
        let llm = ScriptedLlm::new(vec![reply(1)]);
        assert_eq!(complete(&llm, &ledger, now, request(1)?).await, Err(LlmError::BudgetExhausted));
        assert!(llm.requests().is_empty());
        // Le lendemain, la réserve de la veille ne pèse plus.
        complete(&llm, &ledger, at(20_001 * DAY)?, request(500)?).await?;
        assert_eq!(llm.requests().first().map(|r| r.max_output_tokens), Some(100));
        Ok(())
    }

    /// Une réponse finie après minuit ne rend rien au nouveau jour ; un modèle jamais joint rend toute sa réserve ; une
    /// connexion coupée en route garde la sienne.
    #[tokio::test]
    async fn ac_p6_t1_budget_settles_by_day_and_error() -> Result<(), Box<dyn std::error::Error>> {
        let now = at(20_000 * DAY)?;
        let ledger = Ledger::new(DailyBudget { calls: 10, output_tokens: 100 }, now, 0, 0);
        let late = ledger.reserve(now, 60)?;
        ledger.reserve(at(20_001 * DAY)?, 50)?;
        ledger.settle(late, 0);
        assert_eq!(ledger.reserve(at(20_001 * DAY)?, 100)?.tokens, 50);
        let ledger = Ledger::new(DailyBudget { calls: 10, output_tokens: 100 }, now, 0, 0);
        let llm = ScriptedLlm::new(vec![Err(LlmError::Unavailable), Err(LlmError::Interrupted), reply(1)]);
        assert_eq!(complete(&llm, &ledger, now, request(60)?).await, Err(LlmError::Unavailable));
        assert_eq!(complete(&llm, &ledger, now, request(60)?).await, Err(LlmError::Interrupted));
        complete(&llm, &ledger, now, request(60)?).await?;
        assert_eq!(llm.requests().last().map(|r| r.max_output_tokens), Some(40));
        Ok(())
    }
}
