//! Lecture par le modèle d'une phrase de « Demander » que les tables de mots n'ont pas reconnue (P1-T25b, F-INBOX-11). Appelée par la
//! page qui attend, une phrase à la fois, dans le budget du jour des brouillons. Rend une ligne du menu, ou le
//! texte d'une réponse dictée (P1-T25c) : rien n'est fait, envoyé ni gardé, et la phrase n'entre dans aucun journal.

use std::time::Duration;

use ai::budget::{DailyBudget, Ledger};
use ai::llm::{LlmClient, LlmError};
use ai::profile::{Hosting, Profile};
use ai::{order, tell};
use domain::ai_run::Usage;
use domain::ai_topics::Topics;
use domain::ai_use::AiUse;
use domain::parole_menu::Unread;
use domain::{Locale, Timestamp};
use sqlx::PgPool;
use store::ai_orders::Reading;
use store::conversation::RepoError;
use store::{ai_orders, ai_runs, service_settings};
use tokio::sync::Mutex;

/// Le modèle et de quoi compter ce qu'il dépense.
pub struct OrderReader<C> {
    pool: PgPool,
    profile: Profile,
    pub client: C,
    model: String,
    /// Attente au plus d'une réponse (`AI_ORDER_TIMEOUT`).
    wait: Duration,
    /// Une phrase à la fois : un petit serveur n'en lit pas deux.
    turn: Mutex<()>,
}

impl<C: LlmClient + Sync> OrderReader<C> {
    pub fn new(pool: PgPool, profile: Profile, client: C, model: String, wait: Duration) -> Self {
        Self { pool, profile, client, model, wait, turn: Mutex::new(()) }
    }

    /// La ligne de `menu` (à partir de 0) que `phrase` demande ; `None` : aucune.
    pub async fn read(&self, menu: &[&str], phrase: &str, now: Timestamp) -> Result<Option<usize>, Unread> {
        let Ok(_turn) = self.turn.try_lock() else { return Err(Unread::Busy) };
        let (reading, ledger) = known(self.begin(order::worst(&self.profile), now).await)?;
        let call = order::read(&self.client, &ledger, now, &self.profile, menu, phrase);
        known(self.finish(&reading, &ledger, call).await)
    }

    /// `said`, mis en une réponse dans la langue `lang`, à relire (P1-T25c).
    pub async fn write(&self, lang: &Locale, said: &str, now: Timestamp) -> Result<String, Unread> {
        let Ok(_turn) = self.turn.try_lock() else { return Err(Unread::Busy) };
        let topics = known(self.topics().await.map(Ok))?;
        let (reading, ledger) = known(self.begin(tell::worst(&self.profile), now).await)?;
        let call = tell::write(&self.client, &ledger, now, &self.profile, &topics, lang, said);
        known(self.finish(&reading, &ledger, call).await)?.map_err(|_| Unread::Refused)
    }

    async fn topics(&self) -> Result<Topics, RepoError> {
        let read = store::ai_topics::load(&mut *self.pool.acquire().await?).await;
        read.map(|(topics, _)| topics).map_err(|error| {
            tracing::warn!(%error, "sujets réservés illisibles");
            RepoError::Corrupt
        })
    }

    /// Les réglages, le budget du jour, puis la dépense au pire, notée avant l'appel.
    async fn begin(&self, worst: Usage, now: Timestamp) -> Result<Result<(Reading, Ledger), Unread>, RepoError> {
        let profile = &self.profile;
        let mut conn = self.pool.acquire().await?;
        let (settings, _) = service_settings::ai_drafts(&mut conn).await?;
        // Une phrase peut porter un nom : elle ne part que vers un modèle local (ADR 0026).
        if !settings.runs(AiUse::Orders) || profile.hosting() == Hosting::External {
            return Ok(Err(Unread::Off));
        }
        let output = settings.calls().saturating_mul(profile.output_tokens());
        let left =
            DailyBudget::for_profile(profile, settings.calls(), output).after(ai_runs::spent(&mut conn, now).await?);
        // Pas de quoi aller au bout : rien n'est commencé.
        if left.calls < worst.calls {
            return Ok(Err(Unread::Budget));
        }
        // La connexion est rendue au groupe à la fin : le modèle peut prendre son temps.
        let reading = ai_orders::start(&mut conn, &self.model, worst, now).await?;
        Ok(Ok((reading, Ledger::new(left, now, Usage::default()))))
    }

    /// Attend `call` au plus `wait`, puis note la dépense réelle.
    async fn finish<T>(
        &self,
        reading: &Reading,
        ledger: &Ledger,
        call: impl Future<Output = Result<T, LlmError>>,
    ) -> Result<Result<T, Unread>, RepoError> {
        let Ok(read) = tokio::time::timeout(self.wait, call).await else {
            // La dépense au pire reste comptée : le modèle a pu lire la phrase.
            tracing::warn!("phrase de « Demander » : le modèle n'a pas répondu à temps");
            return Ok(Err(Unread::Failed));
        };
        ai_orders::settle(&mut *self.pool.acquire().await?, reading, ledger.used()).await?;
        Ok(read.map_err(|error| {
            // Le type de l'échec seulement, jamais la phrase ni la réponse.
            tracing::warn!(%error, "phrase de « Demander » non lue par le modèle");
            if error == LlmError::BudgetExhausted { Unread::Budget } else { Unread::Failed }
        }))
    }
}

/// Une base illisible est un échec comme un autre pour la page ; sa cause va au journal.
fn known<T>(read: Result<Result<T, Unread>, RepoError>) -> Result<T, Unread> {
    read.unwrap_or_else(|error| {
        tracing::warn!(%error, "phrase de « Demander » : base illisible");
        Err(Unread::Failed)
    })
}
