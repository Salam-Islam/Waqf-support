//! Budget journalier de l'IA (AI §8, F-AI-SAFETY) : appels, jetons d'entrée et de sortie par jour UTC, vérifiés AVANT l'appel.
//! Un modèle local ne coûte pas d'argent, mais du temps de calcul sur le serveur partagé : il est borné de même.

use std::sync::{Mutex, PoisonError};

pub use domain::ai_run::Usage;
use domain::inbox::utc_day;
use domain::limits;
use domain::timestamp::Timestamp;

use crate::llm::{ChatReply, ChatRequest, LlmClient, LlmError};
use crate::profile::Profile;

/// Plafond d'un jour UTC (configuration).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DailyBudget {
    pub calls: u32,
    pub input_tokens: u32,
    pub output_tokens: u32,
}

impl DailyBudget {
    /// Plafond d'entrée qui ne refuse rien que `calls` et `output_tokens` admettraient : un contexte entier par appel.
    pub fn for_profile(profile: &Profile, calls: u32, output_tokens: u32) -> Self {
        Self { calls, input_tokens: calls.saturating_mul(profile.context_tokens()), output_tokens }
    }

    /// Ce qui reste après `used`.
    #[must_use]
    pub fn after(self, used: Usage) -> Self {
        Self {
            calls: self.calls.saturating_sub(used.calls),
            input_tokens: self.input_tokens.saturating_sub(used.input_tokens),
            output_tokens: self.output_tokens.saturating_sub(used.output_tokens),
        }
    }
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
    used: Usage,
}

/// Jetons réservés pour un appel, au jour de la réservation.
#[derive(Debug)]
struct Reservation {
    day: i64,
    input: u32,
    output: u32,
}

impl Ledger {
    pub fn new(budget: DailyBudget, now: Timestamp, used: Usage) -> Self {
        Self { budget, spent: Mutex::new(Spent { day: utc_day(now.as_unix_micros()), used }) }
    }

    /// Dépense du jour en cours, réserves d'appels abandonnés comprises.
    #[must_use]
    pub fn used(&self) -> Usage {
        self.spent.lock().unwrap_or_else(PoisonError::into_inner).used
    }

    /// Réserve un appel, son entrée estimée (entière : une requête ne se raccourcit pas) et son plafond de sortie, ramené
    /// à ce qui reste aujourd'hui. Un appel abandonné ne rend rien.
    fn reserve(&self, now: Timestamp, input: u32, wanted: u32) -> Result<Reservation, LlmError> {
        // Verrou empoisonné : la dépense n'est plus sûre, plus aucun appel.
        let mut spent = self.spent.lock().map_err(|_| LlmError::BudgetExhausted)?;
        let today = utc_day(now.as_unix_micros());
        // Seulement vers l'avant : une horloge qui recule ne rend jamais la dépense du jour.
        if today > spent.day {
            *spent = Spent { day: today, used: Usage::default() };
        }
        let used = &mut spent.used;
        let output = self.budget.output_tokens.saturating_sub(used.output_tokens).min(wanted);
        let input_left = self.budget.input_tokens.saturating_sub(used.input_tokens);
        if used.calls >= self.budget.calls || output == 0 || input > input_left {
            return Err(LlmError::BudgetExhausted);
        }
        used.calls += 1;
        used.input_tokens += input;
        used.output_tokens += output;
        Ok(Reservation { day: spent.day, input, output })
    }

    /// Remplace la réserve par les jetons réellement lus et écrits (raisonnement compris), si son jour court encore.
    fn settle(&self, reserved: Reservation, input_tokens: u32, output_tokens: u32) {
        if let Ok(mut spent) = self.spent.lock()
            && spent.day == reserved.day
        {
            let used = &mut spent.used;
            used.input_tokens = used.input_tokens.saturating_sub(reserved.input).saturating_add(input_tokens);
            used.output_tokens = used.output_tokens.saturating_sub(reserved.output).saturating_add(output_tokens);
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
    let reserved = ledger.reserve(now, request.input_tokens(), request.max_output_tokens)?;
    let result = client.complete(&request.capped(reserved.output)).await;
    match &result {
        // Un serveur qui ne compte pas l'entrée (0) laisse l'estimation.
        Ok(reply) => {
            let input = if reply.input_tokens == 0 { reserved.input } else { reply.input_tokens };
            // Un compte faux ne doit pas fermer l'IA jusqu'au soir : au plus quelques fois la réserve, plus d'un jeton par octet envoyé.
            let most = |reserve: u32| reserve.saturating_mul(limits::AI_USAGE_MAX_TIMES);
            let (input, output) = (input.min(most(reserved.input)), reply.output_tokens.min(most(reserved.output)));
            ledger.settle(reserved, input, output);
        }
        // Le modèle n'a rien lu ni écrit.
        Err(
            LlmError::Unavailable
            | LlmError::NotOnRelayList
            | LlmError::Rejected
            | LlmError::KeyRefused
            | LlmError::RequestTooLarge
            | LlmError::MessageNotAllowed,
        ) => {
            ledger.settle(reserved, 0, 0);
        }
        // Il a pu lire la requête et écrire jusqu'au plafond accordé : la réserve reste comptée.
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

    fn used(calls: u32, output_tokens: u32) -> Usage {
        Usage { calls, input_tokens: 0, output_tokens }
    }

    fn request(max: u32) -> Result<ChatRequest, LlmError> {
        ChatRequest::new(
            &Profile::local(),
            "consignes",
            &redact(&Profile::local(), "question", &[])?,
            max,
            Reasoning::On,
        )
    }

    #[tokio::test]
    async fn ac_p6_t1_budget_cutoff() -> Result<(), Box<dyn std::error::Error>> {
        let llm = ScriptedLlm::new(vec![reply(60), reply(30), reply(5), reply(5)]);
        let ledger =
            Ledger::new(DailyBudget::for_profile(&Profile::local(), 3, 100), at(20_000 * DAY)?, Usage::default());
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
        assert_eq!(ledger.used(), Usage { calls: 3, input_tokens: 30, output_tokens: 95 });
        // Le lendemain (UTC), le budget repart.
        complete(&llm, &ledger, at(20_001 * DAY)?, request(500)?).await?;
        assert_eq!(llm.requests().len(), 4);
        // Une horloge qui recule d'un jour ne remet pas la dépense à zéro.
        let ledger = Ledger::new(DailyBudget::for_profile(&Profile::local(), 1, 100), at(20_001 * DAY)?, used(1, 0));
        assert_eq!(complete(&llm, &ledger, at(20_000 * DAY)?, request(500)?).await, Err(LlmError::BudgetExhausted));
        assert_eq!(llm.requests().len(), 4);
        Ok(())
    }

    #[tokio::test]
    async fn ac_p6_t1_budget_counts_cap_on_cut_reply() -> Result<(), Box<dyn std::error::Error>> {
        // Réponse coupée, délai dépassé : le plafond accordé est compté, le jour s'épuise.
        let llm = ScriptedLlm::new(vec![Err(LlmError::Truncated), Err(LlmError::Timeout), reply(1)]);
        let now = at(20_000 * DAY)?;
        let ledger = Ledger::new(DailyBudget::for_profile(&Profile::local(), 10, 300), now, Usage::default());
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
        let spent = Ledger::new(DailyBudget::for_profile(&Profile::local(), 10, 100), now, used(1, 100));
        assert_eq!(complete(&llm, &spent, now, request(50)?).await, Err(LlmError::BudgetExhausted));
        assert!(llm.requests().is_empty());
        // Un appel déjà fait aujourd'hui sur 3 : deux permis, dont un en échec qui compte quand même (le serveur a
        // travaillé), puis refus sans appel.
        let ledger = Ledger::new(DailyBudget::for_profile(&Profile::local(), 3, 100), now, used(1, 0));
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
        let ledger = Ledger::new(DailyBudget::for_profile(&Profile::local(), 10, 100), now, Usage::default());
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
        let ledger = Ledger::new(DailyBudget::for_profile(&Profile::local(), 10, 100), now, Usage::default());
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
        let ledger = Ledger::new(DailyBudget::for_profile(&Profile::local(), 10, 100), now, Usage::default());
        let late = ledger.reserve(now, 1, 60)?;
        ledger.reserve(at(20_001 * DAY)?, 1, 50)?;
        ledger.settle(late, 0, 0);
        assert_eq!(ledger.reserve(at(20_001 * DAY)?, 1, 100)?.output, 50);
        let ledger = Ledger::new(DailyBudget::for_profile(&Profile::local(), 10, 100), now, Usage::default());
        let llm = ScriptedLlm::new(vec![Err(LlmError::Unavailable), Err(LlmError::Interrupted), reply(1)]);
        assert_eq!(complete(&llm, &ledger, now, request(60)?).await, Err(LlmError::Unavailable));
        assert_eq!(complete(&llm, &ledger, now, request(60)?).await, Err(LlmError::Interrupted));
        complete(&llm, &ledger, now, request(60)?).await?;
        assert_eq!(llm.requests().last().map(|r| r.max_output_tokens), Some(40));
        Ok(())
    }

    /// L'entrée estimée est réservée avant l'appel, remplacée par le compte du serveur, gardée après un échec où le modèle
    /// a pu travailler, rendue quand il n'a rien lu ; épuisée, aucun appel. Jamais raccourcie.
    #[tokio::test]
    async fn ac_p6_t9_input_budget_exhausted() -> Result<(), Box<dyn std::error::Error>> {
        let now = at(20_000 * DAY)?;
        let estimate = request(1)?.input_tokens();
        assert_eq!(estimate, 6, "« consignes » et « question » : 17 octets, trois par jeton");
        let budget = |input_tokens| DailyBudget { calls: 10, input_tokens, output_tokens: 100 };
        let llm = ScriptedLlm::new(vec![reply(1), reply(1), reply(1)]);
        // Un jeton de moins que l'estimation : refus sans appel ; juste l'estimation : accepté.
        let short = Ledger::new(budget(estimate - 1), now, Usage::default());
        assert_eq!(complete(&llm, &short, now, request(1)?).await, Err(LlmError::BudgetExhausted));
        assert!(llm.requests().is_empty());
        complete(&llm, &Ledger::new(budget(estimate), now, Usage::default()), now, request(1)?).await?;
        // Le serveur en compte 10 (et non 6) : la dépense retient 10, et 15 ne laissent plus la place d'une seconde.
        let ledger = Ledger::new(budget(15), now, Usage::default());
        complete(&llm, &ledger, now, request(1)?).await?;
        assert_eq!(complete(&llm, &ledger, now, request(1)?).await, Err(LlmError::BudgetExhausted));
        // La reprise au démarrage compte aussi l'entrée.
        let resumed = Ledger::new(budget(15), now, Usage { calls: 1, input_tokens: 10, output_tokens: 0 });
        assert_eq!(complete(&llm, &resumed, now, request(1)?).await, Err(LlmError::BudgetExhausted));
        assert_eq!(llm.requests().len(), 2);
        // Coupée ou en retard : gardée. Jamais jointe ou refusée : rendue.
        let room_for = |error| async move {
            let llm = ScriptedLlm::new(vec![Err(error), reply(1)]);
            let ledger = Ledger::new(budget(estimate * 2 - 1), now, Usage::default());
            let _ = complete(&llm, &ledger, now, request(1)?).await;
            Ok::<_, LlmError>(complete(&llm, &ledger, now, request(1)?).await.is_ok())
        };
        assert!(!room_for(LlmError::Timeout).await?);
        assert!(room_for(LlmError::Unavailable).await?);
        assert!(room_for(LlmError::NotOnRelayList).await?);
        assert!(room_for(LlmError::Rejected).await?);
        assert!(room_for(LlmError::KeyRefused).await?);
        assert!(room_for(LlmError::MessageNotAllowed).await?);
        Ok(())
    }

    /// Un serveur qui ne compte pas l'entrée : l'estimation reste.
    #[tokio::test]
    async fn ac_p6_t9_input_estimate_kept_without_a_count() -> Result<(), Box<dyn std::error::Error>> {
        let now = at(20_000 * DAY)?;
        let uncounted = Ok(ChatReply { text: "ok".into(), input_tokens: 0, output_tokens: 1 });
        let llm = ScriptedLlm::new(vec![uncounted, reply(1)]);
        let budget = DailyBudget { calls: 10, input_tokens: 11, output_tokens: 100 };
        let ledger = Ledger::new(budget, now, Usage::default());
        complete(&llm, &ledger, now, request(1)?).await?;
        assert_eq!(complete(&llm, &ledger, now, request(1)?).await, Err(LlmError::BudgetExhausted));
        Ok(())
    }

    #[test]
    fn ac_p6_t9_input_cap_never_binds_before_the_others() {
        let budget = DailyBudget::for_profile(&Profile::local(), 3, 100);
        assert_eq!(budget, DailyBudget { calls: 3, input_tokens: 72_000, output_tokens: 100 });
    }
}
