//! P5-T17 : protections de la mise en ligne du bot changées par le propriétaire (migration 0153).

mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role, sqlstate};
use domain::authz::{
    CanChangeSensitiveSettings, CanChangeSettings, can_change_sensitive_settings, can_change_settings,
};
use domain::bot_rules::SecondPersonPolicy::{Always, Never, Risky, RiskyAgents};
use domain::bot_rules::{BotRules, KeyLockout, Schedule, SecondPersonPolicy};
use domain::{AgentId, Role, Timestamp};
use sqlx::PgPool;
use store::bot::BotStoreError;
use store::bot_rules::{self, RulesError, StoredRules};
use store::service_settings::{Saved, SettingsReauth};
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const OWNER: &str = "00000000-0000-0000-0000-0000000000a1";
const ADMIN: &str = "00000000-0000-0000-0000-0000000000a2";
const NOW: i64 = 1_800_000_000_000_001;
const HOUR: i64 = 3_600_000_000;
const SESSION: [u8; 32] = [7; 32];
const TOKEN: [u8; 32] = [8; 32];

fn at(micros: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(micros)?)
}

fn rules(hours: u32, second: SecondPersonPolicy) -> R<BotRules> {
    Ok(BotRules { lockout: Some(KeyLockout::from_hours(hours).ok_or("durée")?), second })
}

/// Case du délai décochée.
fn no_wait(second: SecondPersonPolicy) -> BotRules {
    BotRules { lockout: None, second }
}

fn owner() -> R<CanChangeSensitiveSettings> {
    Ok(can_change_sensitive_settings(&testkit::active_principal(AgentId::parse(OWNER)?, Role::Owner)?)?)
}

fn admin() -> R<CanChangeSettings> {
    Ok(can_change_settings(&testkit::active_principal(AgentId::parse(ADMIN)?, Role::Admin)?)?)
}

async fn accounts(pool: &PgPool) -> R {
    for (id, role) in [(OWNER, "owner"), (ADMIN, "admin"), ("00000000-0000-0000-0000-0000000000a3", "agent")] {
        sqlx::query(
            "INSERT INTO agents (id, email, display_name, role, security_changed_at)
             VALUES ($1::uuid, $1 || '@example.org', 'A', $2::agent_role, to_timestamp(0))",
        )
        .bind(id)
        .bind(role)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// Le propriétaire vient de signer à `when` pour `purpose`, puis demande `wanted` sous le rôle SQL de l'application.
async fn save_signed(
    pool: &PgPool,
    purpose: ReauthPurpose,
    (wanted, seen): (BotRules, i64),
    when: i64,
) -> R<Result<Saved, RulesError>> {
    let (session, token) =
        (SessionHash::of_token(&SESSION), ReauthTokenHash::of(&TOKEN, ReauthPurpose::SensitiveSettings));
    sqlx::query("DELETE FROM sessions").execute(pool).await?;
    let signed = ReauthTokenHash::of(&TOKEN, purpose);
    testkit::bot::signed(pool, OWNER, session.as_bytes(), signed.as_bytes(), when).await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let reauth = SettingsReauth { session: &session, token: &token };
    let done = bot_rules::save(&mut conn, &owner()?, reauth, (Risky, wanted), seen, at(when)?).await;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(done)
}

async fn save(pool: &PgPool, wanted: BotRules, seen: i64, when: i64) -> R<Saved> {
    Ok(save_signed(pool, ReauthPurpose::SensitiveSettings, (wanted, seen), when).await??)
}

async fn cancel(pool: &PgPool, seen: i64, when: i64) -> R<Result<Saved, RulesError>> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let done = bot_rules::cancel(&mut conn, &admin()?, Risky, seen, at(when)?).await;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(done)
}

async fn stored(pool: &PgPool) -> R<StoredRules> {
    Ok(bot_rules::stored(&mut *pool.acquire().await?, Risky).await?)
}

/// Lignes du journal, et nombre d'annonces mises en file.
async fn traces(pool: &PgPool) -> R<(Vec<serde_json::Value>, i64)> {
    let lines =
        sqlx::query_scalar("SELECT details FROM audit.audit_log WHERE action = 'settings.changed' ORDER BY seq");
    let told = "SELECT count(*) FROM outbox WHERE kind = 'notify_agent' AND payload->>'template' = 'bot_rules_changed'";
    Ok((lines.fetch_all(pool).await?, sqlx::query_scalar(told).fetch_one(pool).await?))
}

/// Rien d'enregistré : aucun délai, et le réglage du serveur. Enregistré : celui de la base.
#[tokio::test]
async fn ac_p5_t17_server_value_until_first_save() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    let mut conn = pool.acquire().await?;
    for server in SecondPersonPolicy::ALL {
        assert_eq!(bot_rules::in_force(&mut conn, server, at(NOW)?).await?, no_wait(server));
    }
    assert_eq!(save(&pool, no_wait(Risky), 0, NOW).await?, Saved::Changed, "les mêmes valeurs s'enregistrent une fois");
    assert_eq!(bot_rules::in_force(&mut conn, Never, at(NOW)?).await?, no_wait(Risky));
    assert_eq!(save(&pool, no_wait(Risky), 1, NOW).await?, Saved::Unchanged);
    assert_eq!((stored(&pool).await?.version, traces(&pool).await?.1), (1, 2));
    Ok(())
}

/// Sans délai : assouplir vaut tout de suite, même depuis un compte qui vient de changer ; la clé, le journal et l'email
/// restent. Coché, le délai se décoche aussi à l'écran, mais après sa propre durée.
#[tokio::test]
async fn ac_p5_t17_no_delay_means_no_wait() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    let changed = "UPDATE agents SET security_changed_at = to_timestamp(0) + $1 * interval '1 microsecond'";
    sqlx::query(changed).bind(NOW).execute(&pool).await?;
    let refused = save_signed(&pool, ReauthPurpose::ManageTeam, (no_wait(Never), 0), NOW).await?;
    assert!(matches!(refused, Err(RulesError::Reauth)), "{refused:?}");
    assert_eq!(save(&pool, no_wait(Never), 0, NOW).await?, Saved::Changed);
    assert_eq!(stored(&pool).await?.schedule, Schedule { current: no_wait(Never), next: None });
    let line = |name: &str, from: serde_json::Value, to: serde_json::Value| serde_json::json!({"setting": name, "from": from, "to": to, "waits": false});
    let lines =
        [line("bot_lockout_hours", 0.into(), 0.into()), line("bot_second_person", "risky".into(), "never".into())];
    assert_eq!(traces(&pool).await?, (lines.to_vec(), 2));

    assert_eq!(save(&pool, rules(3, Never)?, 1, NOW).await?, Saved::Changed);
    assert_eq!(stored(&pool).await?.schedule, Schedule { current: rules(3, Never)?, next: None });
    let locked = save_signed(&pool, ReauthPurpose::SensitiveSettings, (no_wait(Never), 2), NOW + 3 * HOUR - 1).await?;
    assert!(matches!(locked, Err(RulesError::Locked)), "{locked:?}");
    let asked = NOW + 3 * HOUR;
    assert_eq!(save(&pool, no_wait(Never), 2, asked).await?, Saved::Changed);
    let waiting = Schedule { current: rules(3, Never)?, next: Some((no_wait(Never), at(asked + 3 * HOUR)?)) };
    assert_eq!(stored(&pool).await?.schedule, waiting);
    let mut conn = pool.acquire().await?;
    assert_eq!(bot_rules::in_force(&mut conn, Risky, at(asked + 3 * HOUR)?).await?, no_wait(Never));
    Ok(())
}

/// Retour à l'image précédente : elle annule un assouplissement sans connaître la case, qui ne vaut alors plus rien.
#[tokio::test]
async fn ac_p5_t17_previous_image_can_still_cancel() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    testkit::bot::delay(&pool, 48, "risky").await?;
    save(&pool, rules(48, Never)?, 0, NOW).await?;
    sqlx::query(
        "UPDATE service_settings SET bot_version = bot_version + 1, bot_next_lockout_hours = NULL,
           bot_next_second_person = NULL, bot_next_at = NULL",
    )
    .execute(&pool)
    .await?;
    assert_eq!(stored(&pool).await?.schedule, Schedule { current: rules(48, Risky)?, next: None });
    Ok(())
}

/// Installation d'avant la migration 0181 : son délai de 24 heures s'éteint, un assouplissement demandé n'attend plus, et
/// l'accord choisi ne bouge pas.
#[tokio::test]
async fn ac_p5_t17_existing_installation_stops_waiting() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::raw_sql(
        "ALTER TABLE service_settings DROP COLUMN bot_lockout_on, DROP COLUMN bot_next_lockout_on;
         UPDATE service_settings SET bot_version = 4, bot_lockout_hours = 48, bot_second_person = 'always',
           bot_next_lockout_hours = 24, bot_next_second_person = 'risky', bot_next_at = now() + interval '20 hours'",
    )
    .execute(&pool)
    .await?;
    let migration = store::setup::MIGRATOR.iter().find(|m| m.version == 181).ok_or("migration 0181")?;
    sqlx::raw_sql(migration.sql.clone()).execute(&pool).await?;
    let StoredRules { version, schedule } = stored(&pool).await?;
    assert_eq!((version, schedule.current, schedule.asked()), (4, no_wait(Always), no_wait(Risky)));
    let now: i64 = sqlx::query_scalar("SELECT (extract(epoch FROM now()) * 1000000)::bigint").fetch_one(&pool).await?;
    assert_eq!(schedule.in_force(at(now)?), no_wait(Risky), "la date passe à maintenant");
    Ok(())
}

/// Délai de 48 heures coché : assouplir l'attend ; resserrer vaut tout de suite. Le journal dit l'ancienne valeur, la nouvelle et l'attente ;
/// l'administrateur et le propriétaire sont prévenus, pas l'agent.
#[tokio::test]
async fn ac_p5_t17_loosening_waits_and_is_told() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    assert_eq!(save(&pool, rules(48, Risky)?, 0, NOW).await?, Saved::Changed);
    assert_eq!(save(&pool, rules(48, RiskyAgents)?, 1, NOW).await?, Saved::Changed);
    let waiting = Schedule { current: rules(48, Risky)?, next: Some((rules(48, RiskyAgents)?, at(NOW + 48 * HOUR)?)) };
    assert_eq!(stored(&pool).await?, StoredRules { version: 2, schedule: waiting });
    let mut conn = pool.acquire().await?;
    assert_eq!(bot_rules::in_force(&mut conn, Risky, at(NOW + 48 * HOUR - 1)?).await?, rules(48, Risky)?);
    assert_eq!(bot_rules::in_force(&mut conn, Risky, at(NOW + 48 * HOUR)?).await?, rules(48, RiskyAgents)?);
    let (lines, told) = traces(&pool).await?;
    let line = |name: &str, from: serde_json::Value, to: serde_json::Value, waits| serde_json::json!({"setting": name, "from": from, "to": to, "waits": waits});
    assert_eq!(
        lines,
        [
            line("bot_lockout_hours", 0.into(), 48.into(), false),
            line("bot_second_person", "risky".into(), "risky".into(), false),
            line("bot_lockout_hours", 48.into(), 48.into(), false),
            line("bot_second_person", "risky".into(), "risky_agents".into(), true)
        ]
    );
    assert_eq!(told, 4);
    // Redemander la même chose ne recule ni n'avance la date.
    assert_eq!(save(&pool, rules(48, RiskyAgents)?, 2, NOW + HOUR).await?, Saved::Unchanged);
    assert_eq!(stored(&pool).await?.schedule, waiting);
    assert_eq!(save(&pool, rules(48, Always)?, 2, NOW + HOUR).await?, Saved::Changed);
    assert_eq!(stored(&pool).await?.schedule, Schedule { current: rules(48, Always)?, next: None });
    let (lines, _) = traces(&pool).await?;
    let dropped = serde_json::json!({"setting": "bot_rules", "cancelled": true});
    assert_eq!((lines.len(), lines.get(4)), (7, Some(&dropped)), "l'attente remplacée se lit au journal");
    Ok(())
}

/// Un compte qui vient d'ajouter une clé ne change pas ces règles pendant le blocage en vigueur ; sans la bonne
/// signature, sur une page périmée ou sans être propriétaire en base, rien non plus. Rien n'est écrit.
#[tokio::test]
async fn ac_p5_t17_stolen_account_cannot_loosen() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    testkit::bot::delay(&pool, 24, "risky").await?;
    let ask = (rules(1, Never)?, 0);
    let sensitive = ReauthPurpose::SensitiveSettings;
    let changed = "UPDATE agents SET security_changed_at = to_timestamp(0) + $1 * interval '1 microsecond'";
    sqlx::query(changed).bind(NOW - 24 * HOUR + 1).execute(&pool).await?;
    let done = save_signed(&pool, sensitive, ask, NOW).await?;
    assert!(matches!(done, Err(RulesError::Locked)), "{done:?}");
    sqlx::query(changed).bind(NOW - 24 * HOUR).execute(&pool).await?;
    let done = save_signed(&pool, ReauthPurpose::ManageTeam, ask, NOW).await?;
    assert!(matches!(done, Err(RulesError::Reauth)), "{done:?}");
    let done = save_signed(&pool, sensitive, (ask.0, 3), NOW).await?;
    assert!(matches!(done, Err(RulesError::Stale)), "{done:?}");
    sqlx::query("UPDATE agents SET role = 'admin' WHERE id = $1::uuid").bind(OWNER).execute(&pool).await?;
    let done = save_signed(&pool, sensitive, ask, NOW).await?;
    assert!(matches!(done, Err(RulesError::Reauth)), "{done:?}");
    assert_eq!((stored(&pool).await?.version, traces(&pool).await?), (0, (vec![], 0)));
    sqlx::query("UPDATE agents SET role = 'owner' WHERE id = $1::uuid").bind(OWNER).execute(&pool).await?;
    assert_eq!(save(&pool, ask.0, 0, NOW).await?, Saved::Changed);
    Ok(())
}

/// Un administrateur annule ce qui attend, sans clé ; ce qui est déjà en vigueur ne s'annule pas.
#[tokio::test]
async fn ac_p5_t17_admin_cancels_what_waits() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    accounts(&pool).await?;
    testkit::bot::delay(&pool, 24, "risky").await?;
    assert_eq!(cancel(&pool, 0, NOW).await?.ok(), Some(Saved::Unchanged));
    save(&pool, rules(1, Never)?, 0, NOW).await?;
    let stale = cancel(&pool, 0, NOW).await?;
    assert!(matches!(stale, Err(RulesError::Stale)), "{stale:?}");
    assert_eq!(cancel(&pool, 1, NOW + 24 * HOUR).await?.ok(), Some(Saved::Unchanged), "déjà en vigueur");
    assert_eq!(cancel(&pool, 1, NOW + 24 * HOUR - 1).await?.ok(), Some(Saved::Changed));
    let kept = StoredRules { version: 2, schedule: Schedule { current: rules(24, Risky)?, next: None } };
    assert_eq!(stored(&pool).await?, kept);
    let (lines, told) = traces(&pool).await?;
    assert_eq!(lines.last(), Some(&serde_json::json!({"setting": "bot_rules", "cancelled": true})));
    assert_eq!((lines.len(), told), (3, 4));
    Ok(())
}

/// La base tient les mêmes bornes, et une valeur illisible arrête le geste au lieu de valoir « pas de protection ».
#[tokio::test]
async fn ac_p5_t17_database_keeps_the_bounds() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    for wrong in [
        "UPDATE service_settings SET bot_lockout_on = true",
        "UPDATE service_settings SET bot_lockout_hours = 0, bot_second_person = 'risky'",
        "UPDATE service_settings SET bot_lockout_hours = 169, bot_second_person = 'risky'",
        "UPDATE service_settings SET bot_lockout_hours = 24, bot_second_person = 'rarely'",
        "UPDATE service_settings SET bot_lockout_hours = 24",
        "UPDATE service_settings SET bot_lockout_hours = 24, bot_second_person = 'risky', bot_next_at = now()",
        "UPDATE service_settings SET bot_next_lockout_hours = 1, bot_next_second_person = 'never', bot_next_at = now()",
    ] {
        assert_eq!(sqlstate(sqlx::query(wrong).execute(&pool).await)?, Some(CHECK_VIOLATION.to_owned()), "{wrong}");
    }
    // Le rôle de lecture ne règle rien.
    let mut conn = pool.acquire().await?;
    let refused = as_role(&mut conn, "app_ro", "UPDATE service_settings SET bot_version = 9").await?;
    assert_eq!(refused.as_deref(), Some(INSUFFICIENT_PRIVILEGE));
    sqlx::query("ALTER TABLE service_settings DROP CONSTRAINT service_settings_bot_lockout_hours_check")
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE service_settings SET bot_lockout_hours = 0, bot_second_person = 'never'")
        .execute(&pool)
        .await?;
    let read = async || {
        bot_rules::in_force(&mut *pool.acquire().await?, Risky, at(NOW).map_err(|_| BotStoreError::Corrupt)?).await
    };
    assert_eq!(read().await, Err(BotStoreError::Corrupt));
    // Case cochée sans durée : refusée aussi, jamais lue comme « aucun délai ».
    sqlx::query("ALTER TABLE service_settings DROP CONSTRAINT service_settings_bot_lockout_hours_known")
        .execute(&pool)
        .await?;
    let torn = "UPDATE service_settings SET bot_lockout_on = true, bot_lockout_hours = NULL, bot_second_person = NULL";
    sqlx::query(torn).execute(&pool).await?;
    assert_eq!(read().await, Err(BotStoreError::Corrupt));
    Ok(())
}
