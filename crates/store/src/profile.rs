//! Applique un profil de réglages (P2-T36b, `domain::profile`) : la répartition et l'accord d'une deuxième personne, dans une
//! seule transaction, par les mêmes chemins que leurs propres pages (journal, avis, attente d'un assouplissement si le délai est coché).

use domain::Timestamp;
use domain::authz::CanChangeSensitiveSettings;
use domain::bot_rules::SecondPersonPolicy;
use domain::profile::Profile;
use domain::routing::Routing;
use sqlx::{Connection, PgConnection};

use crate::bot::BotStoreError;
use crate::bot_rules::{self, RulesError};
use crate::first_setup;
use crate::routing;
use crate::service_settings::{SaveError, Saved, SettingsReauth, write_routing};

#[derive(Debug, thiserror::Error)]
pub enum ProfileError {
    #[error(transparent)]
    Rules(#[from] RulesError),
    #[error(transparent)]
    Routing(#[from] SaveError),
}

impl From<sqlx::Error> for ProfileError {
    fn from(error: sqlx::Error) -> Self {
        Self::Rules(error.into())
    }
}

/// Applique `profile` (D20), si la page montrait encore les réglages en vigueur (`seen` : version des protections du bot, et
/// répartition). Ce que le profil ne change pas n'est pas écrit.
pub async fn apply(
    conn: &mut PgConnection,
    cap: &CanChangeSensitiveSettings,
    reauth: SettingsReauth<'_>,
    (server, profile): (SecondPersonPolicy, Profile),
    seen: (i64, Routing),
    now: Timestamp,
) -> Result<Saved, ProfileError> {
    let mut tx = conn.begin().await?;
    bot_rules::owner_confirmed(&mut tx, cap, reauth, now).await?;
    let old = bot_rules::locked(&mut tx, server, seen.0).await?.schedule.settled(now);
    if routing::state(&mut tx).await? != seen.1 {
        return Err(RulesError::Stale.into());
    }
    let wanted = profile.rules(old);
    let asked = old.ask(wanted, now).map_err(|_| RulesError::Bot(BotStoreError::Corrupt))?;
    let mut done = Saved::Unchanged;
    // Jamais enregistrées, les mêmes valeurs s'enregistrent : ce choix ne suivra plus la configuration du serveur.
    if seen.0 == 0 || asked != old {
        done = bot_rules::write_asked(&mut tx, cap, (server, wanted), seen.0, now).await?;
    }
    if write_routing(&mut tx, cap.agent(), profile.routing()).await? == Saved::Changed {
        done = Saved::Changed;
    }
    first_setup::profile_chosen(&mut tx).await?;
    tx.commit().await?;
    Ok(done)
}
