//! Lecture par le modèle d'une phrase de « Demander » que les tables de mots n'ont pas reconnue (P1-T25b, F-INBOX-11). Appelée par la
//! page qui attend, une phrase à la fois, dans le budget du jour des brouillons. Rend une ligne du menu, rien de plus : rien n'est fait,
//! envoyé ni gardé, et la phrase n'entre dans aucun journal.

use std::time::Duration;

use ai::budget::{DailyBudget, Ledger};
use ai::llm::{LlmClient, LlmError};
use ai::order;
use ai::profile::{Hosting, Profile};
use domain::Timestamp;
use domain::ai_run::Usage;
use domain::ai_use::AiUse;
use domain::parole_menu::Unread;
use sqlx::PgPool;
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
        self.counted(menu, phrase, now).await.map_err(|error| {
            tracing::warn!(%error, "phrase de « Demander » : base illisible");
            Unread::Failed
        })?
    }

    async fn counted(
        &self,
        menu: &[&str],
        phrase: &str,
        now: Timestamp,
    ) -> Result<Result<Option<usize>, Unread>, RepoError> {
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
        if left.calls == 0 {
            return Ok(Err(Unread::Budget));
        }
        let reading = ai_orders::start(&mut conn, &self.model, order::worst(profile), now).await?;
        // Rendue au groupe : le modèle peut prendre son temps.
        drop(conn);
        let ledger = Ledger::new(left, now, Usage::default());
        let call = order::read(&self.client, &ledger, now, profile, menu, phrase);
        let Ok(read) = tokio::time::timeout(self.wait, call).await else {
            // La dépense au pire reste comptée : le modèle a pu lire la phrase.
            tracing::warn!("phrase de « Demander » : le modèle n'a pas répondu à temps");
            return Ok(Err(Unread::Failed));
        };
        ai_orders::settle(&mut *self.pool.acquire().await?, &reading, ledger.used()).await?;
        Ok(read.map_err(|error| {
            // Le type de l'échec seulement, jamais la phrase ni la réponse.
            tracing::warn!(%error, "phrase de « Demander » non lue par le modèle");
            if error == LlmError::BudgetExhausted { Unread::Budget } else { Unread::Failed }
        }))
    }
}
