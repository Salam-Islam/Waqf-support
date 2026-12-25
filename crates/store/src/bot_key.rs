//! Clé d'accès des gestes du bot (P5-T3c, SECURITY §4bis, AC-BOT-4 et 7) : le jeton de ré-authentification est comparé
//! ici, dans la transaction du geste, au geste et à l'empreinte du contenu relus en base (jamais à ceux de la requête),
//! puis consommé. Refusé pendant `BOT_KEY_LOCKOUT` après un changement de sécurité du compte (G6).

use domain::{AgentId, Timestamp, limits};
use sqlx::{Postgres, Transaction};

use crate::bot::BotStoreError;
use crate::sessions::{self, ReauthPurpose, ReauthTokenHash, SessionError, SessionHash};

/// Ce que la requête présente : sa session et le jeton brut reçu à la signature. Pas de `Debug` : le jeton est un secret.
#[derive(Clone, Copy)]
pub struct BotKey<'a> {
    pub session: &'a SessionHash,
    pub token: &'a [u8; 32],
}

/// Consomme la signature de `agent` pour `purpose`, sinon `KeyRequired` ; `KeyLocked` pendant le blocage de 24 heures.
/// L'appelant annule sa transaction sur une erreur : le jeton reste alors utilisable. Le compte est pris en partage
/// avant la session : un changement de rôle, de droit ou de clé en cours est attendu, puis vu.
pub(crate) async fn require(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    key: BotKey<'_>,
    purpose: ReauthPurpose,
    now: Timestamp,
) -> Result<(), BotStoreError> {
    let since = now.checked_sub(limits::BOT_KEY_LOCKOUT).map_err(|_| BotStoreError::Corrupt)?;
    let locked: Option<bool> = sqlx::query_scalar(
        "SELECT security_changed_at > to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond'
         FROM agents WHERE id = $1::uuid AND disabled_at IS NULL FOR SHARE",
    )
    .bind(agent.to_string())
    .bind(since.as_unix_micros())
    .fetch_optional(&mut **tx)
    .await?;
    let Some(locked) = locked else { return Err(BotStoreError::KeyRequired) };
    let token = ReauthTokenHash::of(key.token, purpose);
    let signed = sessions::consume_reauth_only(tx, key.session, agent, &token, now).await.map_err(|e| match e {
        // Session changée par une autre transaction depuis l'instantané : tout est rejoué.
        SessionError::Database { code } if code.as_deref() == Some("40001") => BotStoreError::Busy,
        SessionError::Database { code } => BotStoreError::Database { code },
        _ => BotStoreError::Corrupt,
    })?;
    match (signed, locked) {
        (false, _) => Err(BotStoreError::KeyRequired),
        (true, true) => Err(BotStoreError::KeyLocked),
        (true, false) => Ok(()),
    }
}
