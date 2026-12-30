//! Protections de la mise en ligne du bot (P5-T17, migration 0153, SECURITY §4bis) : lues dans la transaction de chaque
//! geste, changées par un propriétaire avec sa clé d'accès, jamais depuis un compte bloqué. Chaque changement laisse ses
//! lignes au journal et prévient par email chaque administrateur et propriétaire. Un assouplissement n'attend
//! que si le délai de sécurité est coché (`domain::bot_rules::Schedule`, migration 0181) ; un administrateur peut alors
//! l'annuler sans clé, car annuler ne fait que protéger.

use domain::audit::{AuditActor, AuditCode, AuditError, AuditValue};
use domain::authz::{CanChangeSensitiveSettings, CanChangeSettings};
use domain::bot_rules::{BotRules, KeyLockout, Schedule, SecondPersonPolicy};
use domain::{AgentId, Timestamp};
use sqlx::{Connection, PgConnection, Postgres, Transaction};

use crate::bot::BotStoreError;
use crate::bot_key;
use crate::bot_live::{alert, record};
use crate::service_settings::{Saved, SettingsReauth};
use crate::sessions::{self, SessionError};

#[derive(Debug, thiserror::Error)]
pub enum RulesError {
    /// Un collègue a changé ces règles depuis l'affichage de la page.
    #[error("règles modifiées depuis l'affichage")]
    Stale,
    #[error("ré-authentification manquante, expirée ou déjà utilisée")]
    Reauth,
    /// Le compte a changé depuis moins longtemps que le blocage en vigueur (G6).
    #[error("compte bloqué après un changement de sécurité")]
    Locked,
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error(transparent)]
    Bot(#[from] BotStoreError),
    #[error(transparent)]
    Entry(#[from] AuditError),
}

impl From<sqlx::Error> for RulesError {
    fn from(error: sqlx::Error) -> Self {
        Self::Bot(error.into())
    }
}

/// Ce que la base garde ; `version` 0 : rien n'a été enregistré, `schedule` porte alors les valeurs du serveur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredRules {
    pub version: i64,
    pub schedule: Schedule,
}

#[derive(sqlx::FromRow)]
struct Row {
    bot_version: i64,
    bot_lockout_on: bool,
    bot_lockout_hours: Option<i32>,
    bot_second_person: Option<String>,
    bot_next_lockout_on: bool,
    bot_next_lockout_hours: Option<i32>,
    bot_next_second_person: Option<String>,
    next_at: Option<i64>,
}

/// `server` : le réglage `bot_second_person` du serveur, tant que rien n'est enregistré.
pub async fn stored(conn: &mut PgConnection, server: SecondPersonPolicy) -> Result<StoredRules, BotStoreError> {
    let row: Row = sqlx::query_as(
        "SELECT bot_version, bot_lockout_on, bot_lockout_hours, bot_second_person, bot_next_lockout_on,
                bot_next_lockout_hours, bot_next_second_person,
                (extract(epoch FROM bot_next_at) * 1000000)::bigint AS next_at FROM service_settings",
    )
    .fetch_one(conn)
    .await?;
    let current = match (row.bot_lockout_hours, row.bot_second_person) {
        (None, None) if !row.bot_lockout_on => BotRules { second: server, ..BotRules::default() },
        (hours, second) => read((row.bot_lockout_on, hours), second.as_deref())?,
    };
    let next = match row.next_at {
        None => None,
        Some(at) => Some((
            read((row.bot_next_lockout_on, row.bot_next_lockout_hours), row.bot_next_second_person.as_deref())?,
            Timestamp::from_unix_micros(at).map_err(|_| BotStoreError::Corrupt)?,
        )),
    };
    Ok(StoredRules { version: row.bot_version, schedule: Schedule { current, next } })
}

/// Une valeur que le domaine refuse arrête le geste : jamais lue comme « pas de protection ».
fn read((on, hours): (bool, Option<i32>), second: Option<&str>) -> Result<BotRules, BotStoreError> {
    let lockout = hours.and_then(|hours| u32::try_from(hours).ok()).and_then(KeyLockout::from_hours);
    let second = second.and_then(SecondPersonPolicy::parse);
    lockout
        .zip(second)
        .map(|(lockout, second)| BotRules { lockout: on.then_some(lockout), second })
        .ok_or(BotStoreError::Corrupt)
}

/// Les règles qui valent à cet instant.
pub async fn in_force(
    conn: &mut PgConnection,
    server: SecondPersonPolicy,
    now: Timestamp,
) -> Result<BotRules, BotStoreError> {
    Ok(stored(conn, server).await?.schedule.in_force(now))
}

/// Faut-il l'accord d'une deuxième personne pour que `author` fasse ce geste ? Rôle relu en base.
pub(crate) async fn asks(
    tx: &mut Transaction<'_, Postgres>,
    author: AgentId,
    (server, risky): (SecondPersonPolicy, bool),
    now: Timestamp,
) -> Result<bool, BotStoreError> {
    let rules = in_force(tx, server, now).await?;
    Ok(rules.second.asks(bot_key::role(tx, author).await?, risky))
}

/// Demande ces règles (D20), si la page montrait encore la version en vigueur (`seen`).
pub async fn save(
    conn: &mut PgConnection,
    cap: &CanChangeSensitiveSettings,
    reauth: SettingsReauth<'_>,
    (server, wanted): (SecondPersonPolicy, BotRules),
    seen: i64,
    now: Timestamp,
) -> Result<Saved, RulesError> {
    let mut tx = conn.begin().await?;
    owner_confirmed(&mut tx, cap, reauth, now).await?;
    let saved = write_asked(&mut tx, cap, (server, wanted), seen, now).await?;
    // Rien de changé : le geste a été confirmé, sa ré-authentification est consommée quand même.
    tx.commit().await?;
    Ok(saved)
}

/// Consomme la ré-authentification d'un propriétaire.
pub(crate) async fn owner_confirmed(
    tx: &mut Transaction<'_, Postgres>,
    cap: &CanChangeSensitiveSettings,
    reauth: SettingsReauth<'_>,
    now: Timestamp,
) -> Result<(), RulesError> {
    if !sessions::consume_reauth(tx, reauth.session, cap.agent(), reauth.token, now).await? {
        return Err(RulesError::Reauth);
    }
    // Le compte est verrouillé : un propriétaire retiré entre-temps n'enregistre plus rien.
    if bot_key::role(tx, cap.agent()).await? != domain::Role::Owner {
        return Err(RulesError::Reauth);
    }
    Ok(())
}

/// Écrit ces règles, leurs lignes de journal et l'avis à l'administration ; l'appelant a vérifié la clé ([`owner_confirmed`]).
pub(crate) async fn write_asked(
    tx: &mut Transaction<'_, Postgres>,
    cap: &CanChangeSensitiveSettings,
    (server, wanted): (SecondPersonPolicy, BotRules),
    seen: i64,
    now: Timestamp,
) -> Result<Saved, RulesError> {
    let old = locked(tx, server, seen).await?;
    if bot_key::locked_until(tx, cap.agent(), now).await?.is_some() {
        return Err(RulesError::Locked);
    }
    let settled = old.schedule.settled(now);
    let new = settled.ask(wanted, now).map_err(|_| BotStoreError::Corrupt)?;
    // Jamais enregistrées, les mêmes valeurs s'enregistrent : elles ne suivront plus la configuration du serveur.
    if seen > 0 && new == settled {
        return Ok(Saved::Unchanged);
    }
    write(tx, new).await?;
    let before = settled.current;
    if settled.next.is_some() && new.next != settled.next {
        dropped(tx, AuditActor::Agent(cap.agent())).await?;
    }
    // 0 : aucun délai.
    let hours = |rules: BotRules| AuditValue::Int(rules.lockout.map_or(0, |delay| i64::from(delay.hours())));
    let person = |rules: BotRules| AuditCode::from_static(rules.second.as_str()).map(AuditValue::Code);
    let lines = [
        ("bot_lockout_hours", hours(before), hours(wanted), new.current.lockout != wanted.lockout),
        ("bot_second_person", person(before)?, person(wanted)?, new.current.second != wanted.second),
    ];
    let mut event = 0;
    for (name, from, to, waits) in lines {
        let details = vec![
            ("setting", AuditValue::Code(AuditCode::from_static(name)?)),
            ("from", from),
            ("to", to),
            ("waits", AuditValue::Bool(waits)),
        ];
        event = record(tx, AuditActor::Agent(cap.agent()), "settings.changed", details).await?;
    }
    alert(tx, "bot_rules_changed", event).await?;
    Ok(Saved::Changed)
}

/// Annule l'assouplissement qui attend (D17, sans clé) ; déjà en vigueur ou absent, rien ne change.
pub async fn cancel(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    server: SecondPersonPolicy,
    seen: i64,
    now: Timestamp,
) -> Result<Saved, RulesError> {
    let mut tx = conn.begin().await?;
    let old = locked(&mut tx, server, seen).await?;
    if old.schedule.settled(now).next.is_none() {
        return Ok(Saved::Unchanged);
    }
    write(&mut tx, old.schedule.cancel(now)).await?;
    let event = dropped(&mut tx, AuditActor::Agent(cap.agent())).await?;
    alert(&mut tx, "bot_rules_changed", event).await?;
    tx.commit().await?;
    Ok(Saved::Changed)
}

/// L'assouplissement qui attendait ne viendra pas : annulé, ou remplacé par une autre demande.
async fn dropped(tx: &mut Transaction<'_, Postgres>, actor: AuditActor) -> Result<i64, BotStoreError> {
    let setting = AuditCode::from_static("bot_rules").map_err(|_| BotStoreError::Corrupt)?;
    let details = vec![("setting", AuditValue::Code(setting)), ("cancelled", AuditValue::Bool(true))];
    record(tx, actor, "settings.changed", details).await
}

/// Base restaurée : l'assouplissement qui y attendait a pu être annulé depuis la sauvegarde. Il est retiré, même si sa
/// date est passée ; les règles d'avant valent, et l'administration est prévenue.
pub(crate) async fn forget_waiting(tx: &mut Transaction<'_, Postgres>) -> Result<(), BotStoreError> {
    let changed = sqlx::query(
        "UPDATE service_settings SET bot_version = bot_version + 1, bot_next_lockout_on = false,
           bot_next_lockout_hours = NULL, bot_next_second_person = NULL, bot_next_at = NULL WHERE bot_next_at IS NOT NULL",
    )
    .execute(&mut **tx)
    .await?;
    if changed.rows_affected() > 0 {
        let event = dropped(tx, AuditActor::System).await?;
        alert(tx, "bot_rules_changed", event).await?;
    }
    Ok(())
}

pub(crate) async fn locked(
    tx: &mut Transaction<'_, Postgres>,
    server: SecondPersonPolicy,
    seen: i64,
) -> Result<StoredRules, RulesError> {
    sqlx::query("SELECT 1 FROM service_settings FOR UPDATE").execute(&mut **tx).await?;
    let old = stored(tx, server).await?;
    if old.version == seen { Ok(old) } else { Err(RulesError::Stale) }
}

async fn write(tx: &mut Transaction<'_, Postgres>, new: Schedule) -> Result<(), BotStoreError> {
    // Sans délai, la durée proposée est gardée : la base n'en admet pas d'autre, et rien ne la lit.
    let hours =
        |rules: BotRules| i32::try_from(rules.lockout.unwrap_or_default().hours()).map_err(|_| BotStoreError::Corrupt);
    let (next, at) = new.next.unzip();
    sqlx::query(
        "UPDATE service_settings SET bot_version = bot_version + 1, bot_lockout_hours = $1, bot_second_person = $2,
           bot_next_lockout_hours = $3, bot_next_second_person = $4,
           bot_next_at = to_timestamp(0) + ($5 / 1000000) * interval '1 second' + ($5 % 1000000) * interval '1 microsecond',
           bot_lockout_on = $6, bot_next_lockout_on = $7",
    )
    .bind(hours(new.current)?)
    .bind(new.current.second.as_str())
    .bind(next.map(hours).transpose()?)
    .bind(next.map(|rules| rules.second.as_str()))
    .bind(at.map(|at| at.as_unix_micros()))
    .bind(new.current.lockout.is_some())
    .bind(next.is_some_and(|rules| rules.lockout.is_some()))
    .execute(&mut **tx)
    .await?;
    Ok(())
}
