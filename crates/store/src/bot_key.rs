//! Clé d'accès des gestes du bot (P5-T3c, SECURITY §4bis, AC-BOT-4 et 7) : le jeton de ré-authentification est comparé
//! ici, dans la transaction du geste, au geste et à l'empreinte du contenu relus en base (jamais à ceux de la requête),
//! puis consommé. Si un propriétaire a coché le délai de sécurité ([`bot_rules`]), refusé après un changement de sécurité
//! du compte (G6), pendant la durée choisie.

use std::time::Duration;

use domain::bot_rules::KeyLockout;
use domain::rights::{Access, Right, active_extras};
use domain::{AgentId, Role, Timestamp};
use sqlx::{PgConnection, Postgres, Transaction};

use crate::agents;
use crate::bot::BotStoreError;
use crate::bot_approval::SecondPersonPolicy;
use crate::bot_rules;
use crate::role_rights;
use crate::sessions::{self, ReauthPurpose, ReauthTokenHash, SessionError, SessionHash};

/// Ce que la requête présente : sa session et le jeton brut reçu à la signature. Pas de `Debug` : le jeton est un secret.
#[derive(Clone, Copy)]
pub struct BotKey<'a> {
    pub session: &'a SessionHash,
    pub token: &'a [u8; 32],
}

/// Consomme la signature de `agent` pour `purpose`, sinon `KeyRequired` ; `KeyLocked` pendant le blocage ;
/// `Denied` si le compte n'a plus le droit `right`, relu ici. L'appelant annule sa transaction sur une erreur : le jeton
/// reste alors utilisable. Le compte, puis le tableau des droits, sont pris en partage avant la session : un changement de rôle, de droit ou de clé en
/// cours est attendu, puis vu. En lecture répétable (mise en ligne, retour), ce changement a aussi allongé le journal
/// d'audit : l'écriture de la version s'y heurte, et tout est rejoué avec le droit du jour.
pub(crate) async fn require(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    key: BotKey<'_>,
    (right, purpose): (Right, ReauthPurpose),
    now: Timestamp,
) -> Result<(), BotStoreError> {
    let since = lockout(tx, now).await?.map(|delay| now.checked_sub(delay)).transpose();
    let since = since.map_err(|_| BotStoreError::Corrupt)?;
    let account: Option<bool> = sqlx::query_scalar(
        "SELECT $2::bigint IS NOT NULL
                AND security_changed_at > to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond'
         FROM agents WHERE id = $1::uuid AND disabled_at IS NULL FOR SHARE",
    )
    .bind(agent.to_string())
    .bind(since.map(|since| since.as_unix_micros()))
    .fetch_optional(&mut **tx)
    .await?;
    let locked = account.ok_or(BotStoreError::Denied)?;
    role_rights::hold(tx).await?;
    if !still_allowed(tx, agent, right, now).await? {
        return Err(BotStoreError::Denied);
    }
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

/// La durée du blocage en vigueur, s'il y en a un. Le réglage du serveur ne porte que sur l'accord : n'importe lequel convient ici.
async fn lockout(conn: &mut PgConnection, now: Timestamp) -> Result<Option<Duration>, BotStoreError> {
    let rules = bot_rules::in_force(conn, SecondPersonPolicy::default(), now).await?;
    Ok(rules.lockout.map(KeyLockout::duration))
}

/// Fin du blocage de ce compte, pour l'écran : la première minute entière (UTC) où `require` ne refuse plus `KeyLocked`,
/// avec la durée en vigueur (une durée plus courte qui attend peut l'avancer). `None` : pas de blocage à cet instant.
pub async fn locked_until(
    conn: &mut PgConnection,
    agent: AgentId,
    now: Timestamp,
) -> Result<Option<String>, BotStoreError> {
    let Some(lockout) = lockout(conn, now).await? else { return Ok(None) };
    let since = now.checked_sub(lockout).map_err(|_| BotStoreError::Corrupt)?;
    let lockout = i64::try_from(lockout.as_secs()).map_err(|_| BotStoreError::Corrupt)?;
    Ok(sqlx::query_scalar(
        "SELECT to_char(date_trunc('minute', security_changed_at + $3 * interval '1 second' + interval '59.999999 seconds') AT TIME ZONE 'UTC',
                        'YYYY-MM-DD HH24:MI')
         FROM agents
         WHERE id = $1::uuid
           AND security_changed_at > to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond'",
    )
    .bind(agent.to_string())
    .bind(since.as_unix_micros())
    .bind(lockout)
    .fetch_optional(conn)
    .await?)
}

/// Ce compte a-t-il ce droit aujourd'hui, par son rôle ou un droit en plus encore actif ? L'appelant tient sa ligne.
pub(crate) async fn still_allowed(
    tx: &mut Transaction<'_, Postgres>,
    agent: AgentId,
    right: Right,
    now: Timestamp,
) -> Result<bool, BotStoreError> {
    let role = role(tx, agent).await?;
    let grants = agents::grants(tx, agent).await.map_err(|_| BotStoreError::Corrupt)?;
    let table = role_rights::in_force(tx, now).await.map_err(|_| BotStoreError::Corrupt)?;
    Ok(Access::new(role, active_extras(&grants, now), table).is_ok_and(|access| access.allows(right)))
}

/// Le rôle de ce compte aujourd'hui.
pub(crate) async fn role(tx: &mut Transaction<'_, Postgres>, agent: AgentId) -> Result<Role, BotStoreError> {
    let role: String = sqlx::query_scalar("SELECT role::text FROM agents WHERE id = $1::uuid")
        .bind(agent.to_string())
        .fetch_one(&mut **tx)
        .await?;
    Role::parse(&role).ok_or(BotStoreError::Corrupt)
}
