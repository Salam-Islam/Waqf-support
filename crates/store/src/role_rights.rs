//! Tableau des droits réglé par le propriétaire (P2-T39, F-RBAC-6, migration 0186) : lu à chaque requête et dans la
//! transaction de chaque geste qui relit un droit, changé par un propriétaire avec sa clé d'accès. Chaque changement
//! laisse ses lignes au journal et prévient par email chaque administrateur et propriétaire, dans la même transaction.
//! Un droit ajouté n'attend que si une attente est réglée (`domain::role_rights::Schedule`) ; le retirer n'attend jamais.

use domain::Timestamp;
use domain::audit::{AuditActor, AuditCode, AuditValue};
use domain::authz::CanChangeSensitiveSettings;
use domain::bot_rules::KeyLockout;
use domain::rights::Right;
use domain::role_rights::{self, ADJUSTABLE, RoleRights, RoleRules, Schedule};
use sqlx::{Connection, PgConnection, Postgres, Transaction};

use crate::bot::BotStoreError;
use crate::bot_key;
use crate::bot_live::{alert, record};
use crate::bot_rules::{RulesError, owner_confirmed};
use crate::conversation::RepoError;
use crate::service_settings::{Saved, SettingsReauth};

/// Ce que la base garde ; `version` 0 : jamais réglé, le tableau porte alors les valeurs de départ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredRights {
    pub version: i64,
    pub schedule: Schedule,
}

#[derive(sqlx::FromRow)]
struct Row {
    version: i64,
    agent_rights: Vec<String>,
    admin_rights: Vec<String>,
    wait_hours: Option<i32>,
    next_agent_rights: Option<Vec<String>>,
    next_admin_rights: Option<Vec<String>>,
    next_wait_hours: Option<i32>,
    next_at_us: Option<i64>,
}

pub async fn stored(conn: &mut PgConnection) -> Result<StoredRights, RepoError> {
    let row: Row = sqlx::query_as(
        "SELECT version, agent_rights, admin_rights, wait_hours, next_agent_rights, next_admin_rights, next_wait_hours,
                (extract(epoch FROM next_at) * 1000000)::bigint AS next_at_us FROM role_rights",
    )
    .fetch_one(conn)
    .await?;
    let current = read(&row.agent_rights, &row.admin_rights, row.wait_hours)?;
    let next = match (row.next_agent_rights, row.next_admin_rights, row.next_at_us) {
        (None, None, None) => None,
        (Some(agent), Some(admin), Some(at)) => Some((
            read(&agent, &admin, row.next_wait_hours)?,
            Timestamp::from_unix_micros(at).map_err(|_| RepoError::Corrupt)?,
        )),
        _ => return Err(RepoError::Corrupt),
    };
    Ok(StoredRights { version: row.version, schedule: Schedule { current, next } })
}

/// Un tableau que le domaine refuse arrête le geste : jamais lu comme un droit deviné.
pub(crate) fn table(agent: &[String], admin: &[String]) -> Result<RoleRights, RepoError> {
    let column = |names: &[String]| {
        names.iter().map(|name| role_rights::parse(name).ok_or(RepoError::Corrupt)).collect::<Result<Vec<_>, _>>()
    };
    RoleRights::new(&column(agent)?, &column(admin)?).map_err(|_| RepoError::Corrupt)
}

fn read(agent: &[String], admin: &[String], wait: Option<i32>) -> Result<RoleRules, RepoError> {
    let rights = table(agent, admin)?;
    let hours = |hours: i32| u32::try_from(hours).ok().and_then(KeyLockout::from_hours).ok_or(RepoError::Corrupt);
    Ok(RoleRules { rights, wait: wait.map(hours).transpose()? })
}

/// Le tableau qui vaut à cet instant.
pub async fn in_force(conn: &mut PgConnection, now: Timestamp) -> Result<RoleRights, RepoError> {
    Ok(stored(conn).await?.schedule.settled(now).current.rights)
}

/// Le même tableau, tenu jusqu'à la fin de la transaction : un retrait en cours finit avant ce geste, ou l'attend. L'appelant tient
/// déjà les comptes, comme [`save`].
pub(crate) async fn held(tx: &mut PgConnection, now: Timestamp) -> Result<RoleRights, RepoError> {
    hold(tx).await?;
    in_force(tx, now).await
}

pub(crate) async fn hold(tx: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT 1 FROM role_rights FOR SHARE").execute(tx).await?;
    Ok(())
}

/// Demande ces règles (D20), si la page montrait encore la version en vigueur (`seen`). Un compte bloqué après un changement
/// (G6) ne donne rien de plus, comme pour les protections du bot ; il peut encore retirer.
pub async fn save(
    conn: &mut PgConnection,
    cap: &CanChangeSensitiveSettings,
    reauth: SettingsReauth<'_>,
    wanted: RoleRules,
    seen: i64,
    now: Timestamp,
) -> Result<Saved, RulesError> {
    let mut tx = conn.begin().await?;
    owner_confirmed(&mut tx, cap, reauth, now).await?;
    let old = locked(&mut tx, seen).await?.settled(now);
    if old.current.loosened_by(wanted) && bot_key::locked_until(&mut tx, cap.agent(), now).await?.is_some() {
        return Err(RulesError::Locked);
    }
    let new = old.ask(wanted, now).map_err(|_| BotStoreError::Corrupt)?;
    let saved = if new == old { Saved::Unchanged } else { Saved::Changed };
    if saved == Saved::Changed {
        write(&mut tx, new).await?;
        journal(&mut tx, AuditActor::Agent(cap.agent()), old, new).await?;
    }
    // Rien de changé : le geste a été confirmé, sa ré-authentification est consommée quand même.
    tx.commit().await?;
    Ok(saved)
}

/// Base restaurée : un ajout qui y attendait a pu être abandonné depuis la sauvegarde. Il est retiré, même si sa date est
/// passée ; le tableau d'avant vaut, et l'administration est prévenue.
pub(crate) async fn forget_waiting(tx: &mut Transaction<'_, Postgres>) -> Result<(), BotStoreError> {
    let changed = sqlx::query(
        "UPDATE role_rights SET version = version + 1, next_agent_rights = NULL, next_admin_rights = NULL,
           next_wait_hours = NULL, next_at = NULL WHERE next_at IS NOT NULL",
    )
    .execute(&mut **tx)
    .await?;
    if changed.rows_affected() > 0 {
        let event = dropped(tx, AuditActor::System).await?;
        alert(tx, "role_rights_changed", event).await?;
    }
    Ok(())
}

async fn locked(tx: &mut Transaction<'_, Postgres>, seen: i64) -> Result<Schedule, RulesError> {
    sqlx::query("SELECT 1 FROM role_rights FOR UPDATE").execute(&mut **tx).await?;
    let old = stored(tx).await.map_err(unreadable)?;
    if old.version == seen { Ok(old.schedule) } else { Err(RulesError::Stale) }
}

fn unreadable(error: RepoError) -> BotStoreError {
    match error {
        RepoError::Database { sqlstate } => BotStoreError::Database { code: sqlstate },
        _ => BotStoreError::Corrupt,
    }
}

async fn write(tx: &mut Transaction<'_, Postgres>, new: Schedule) -> Result<(), BotStoreError> {
    let names = |has: &dyn Fn(Right) -> bool| -> Vec<&'static str> {
        ADJUSTABLE.iter().filter(|(right, _)| has(*right)).map(|(_, name)| *name).collect()
    };
    let agent = |rules: RoleRules| names(&|right| rules.rights.agent_has(right));
    let admin = |rules: RoleRules| names(&|right| rules.rights.admin_has(right));
    let hours = |rules: RoleRules| {
        rules.wait.map(|wait| i32::try_from(wait.hours())).transpose().map_err(|_| BotStoreError::Corrupt)
    };
    let (next, at) = new.next.unzip();
    sqlx::query(
        "UPDATE role_rights SET version = version + 1, agent_rights = $1, admin_rights = $2, wait_hours = $3,
           next_agent_rights = $4, next_admin_rights = $5, next_wait_hours = $6,
           next_at = to_timestamp(0) + ($7 / 1000000) * interval '1 second' + ($7 % 1000000) * interval '1 microsecond'",
    )
    .bind(agent(new.current))
    .bind(admin(new.current))
    .bind(hours(new.current)?)
    .bind(next.map(agent))
    .bind(next.map(admin))
    .bind(next.map(hours).transpose()?.flatten())
    .bind(at.map(|at| at.as_unix_micros()))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Une ligne par rôle touché, un code par droit : `given`, `removed`, ou `waits` pour un ajout qui attend ; une ligne pour
/// l'attente ; une ligne si un ajout qui attendait est abandonné ou remplacé. Puis l'avis à l'administration.
async fn journal(
    tx: &mut Transaction<'_, Postgres>,
    actor: AuditActor,
    old: Schedule,
    new: Schedule,
) -> Result<(), BotStoreError> {
    let mut event = None;
    if old.next.is_some() && new.next != old.next {
        event = Some(dropped(tx, actor).await?);
    }
    let (before, wanted) = (old.current, new.asked());
    type Has = fn(RoleRights, Right) -> bool;
    for (role, has) in [("agent", RoleRights::agent_has as Has), ("admin", RoleRights::admin_has as Has)] {
        let mut details = vec![("setting", code("role_rights")?), ("role", code(role)?)];
        for (right, name) in ADJUSTABLE {
            let change = match (has(before.rights, right), has(wanted.rights, right)) {
                (true, false) => "removed",
                (false, true) if has(new.current.rights, right) => "given",
                (false, true) => "waits",
                _ => continue,
            };
            details.push((name, code(change)?));
        }
        if details.len() > 2 {
            event = Some(record(tx, actor, "settings.changed", details).await?);
        }
    }
    if before.wait != wanted.wait {
        // 0 : aucune attente.
        let hours = |rules: RoleRules| AuditValue::Int(rules.wait.map_or(0, |wait| i64::from(wait.hours())));
        let details = vec![
            ("setting", code("role_rights_wait_hours")?),
            ("from", hours(before)),
            ("to", hours(wanted)),
            ("waits", AuditValue::Bool(new.current.wait != wanted.wait)),
        ];
        event = Some(record(tx, actor, "settings.changed", details).await?);
    }
    match event {
        Some(event) => Ok(alert(tx, "role_rights_changed", event).await?),
        None => Ok(()),
    }
}

async fn dropped(tx: &mut Transaction<'_, Postgres>, actor: AuditActor) -> Result<i64, BotStoreError> {
    let details = vec![("setting", code("role_rights")?), ("cancelled", AuditValue::Bool(true))];
    record(tx, actor, "settings.changed", details).await
}

fn code(text: &'static str) -> Result<AuditValue, BotStoreError> {
    AuditCode::from_static(text).map(AuditValue::Code).map_err(|_| BotStoreError::Corrupt)
}
