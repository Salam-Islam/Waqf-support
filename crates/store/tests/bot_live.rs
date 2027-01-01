//! P5-T3b3a : arrêter et relancer le bot (BOT §6.6, §7, V4). Tout agent arrête, avec un motif en liste fermée ;
//! relance qui a le droit D12 (G11 après un arrêt « compte à risque »), s'il y a au moins deux administrateurs actifs ;
//! la version désignée ne change pas ; pointeur, alerte et audit écrits ensemble ou pas du tout.

use domain::authz::{can_follow_bot, can_resume_bot, can_stop_bot};
use domain::bot::StopReason;
use domain::response::AllowedLinks;
use domain::rights::{Extra, Extras};
use domain::role::Role;
use domain::{AgentId, Timestamp};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use store::bot::{self, BotStoreError, Live};
use store::bot_approval::SecondPersonPolicy;
use store::bot_key::BotKey;
use store::bot_live::{self, Instance, Status};
use store::bot_review::{ContentDigest, Rules};
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Jeton brut des signatures de ces tests.
const TOKEN: [u8; 32] = [7; 32];

/// Session de `agent`, dont la clé d'accès vient de signer pour `purpose`.
async fn sign(pool: &PgPool, agent: &str, purpose: ReauthPurpose) -> Result<SessionHash, BotStoreError> {
    let session = SessionHash::of_token(&Sha256::digest(agent).into());
    let token = ReauthTokenHash::of(&TOKEN, purpose);
    testkit::bot::signed(pool, agent, session.as_bytes(), token.as_bytes(), NOW).await?;
    Ok(session)
}

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const ADMIN: &str = "0190a8f0-0000-7000-8000-00000000000c";
const ADMIN2: &str = "0190a8f0-0000-7000-8000-00000000000d";
const NOW: i64 = 1_796_205_600_000_000;

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

/// Empreinte de la version désignée ; quelconque sans version.
async fn live_content(pool: &PgPool) -> Result<ContentDigest, BotStoreError> {
    let content: Option<String> = sqlx::query_scalar(
        "SELECT encode(v.content_digest, 'hex') FROM bot_live l JOIN bot_versions v ON v.number = l.version",
    )
    .fetch_optional(pool)
    .await?;
    ContentDigest::parse_hex(&content.unwrap_or("00".repeat(32)))
}

/// Arrêt par `AGENT`, clé d'accès signée (un premier arrêt n'en a pas besoin, voir `ac_p5_t3_second_stop_needs_key`).
async fn stop(pool: &PgPool, reason: StopReason) -> Result<Live, BotStoreError> {
    let principal = testkit::active_principal(AgentId::parse(AGENT).map_err(|_| BotStoreError::Corrupt)?, Role::Agent)
        .map_err(|_| BotStoreError::Corrupt)?;
    let cap = can_stop_bot(&principal).map_err(|_| BotStoreError::Corrupt)?;
    let mut conn = pool.acquire().await.map_err(BotStoreError::from)?;
    let session = sign(pool, AGENT, ReauthPurpose::BotStop(live_content(pool).await?)).await?;
    let key = BotKey { session: &session, token: &TOKEN };
    bot_live::stop(&mut conn, &cap, Some(key), reason, now().map_err(|_| BotStoreError::Corrupt)?).await
}

/// L'arrêt en cours, tel que la page le montrerait.
async fn seen(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT coalesce((extract(epoch FROM changed_at) * 1000000)::bigint, 0) FROM bot_live")
        .fetch_one(pool)
        .await
}

async fn resume(pool: &PgPool) -> Result<Live, BotStoreError> {
    let mut conn = pool.acquire().await.map_err(BotStoreError::from)?;
    resume_as(pool, &mut conn, ADMIN, Role::Admin, Extras::EMPTY).await
}

/// Relance par `id`, avec le rôle et les droits en plus donnés.
async fn resume_as(
    pool: &PgPool,
    conn: &mut sqlx::PgConnection,
    id: &str,
    role: Role,
    extras: Extras,
) -> Result<Live, BotStoreError> {
    let agent = AgentId::parse(id).map_err(|_| BotStoreError::Corrupt)?;
    let principal = testkit::active_principal_with(agent, role, extras).map_err(|_| BotStoreError::Corrupt)?;
    let cap = can_resume_bot(&principal).map_err(|_| BotStoreError::Corrupt)?;
    let allowed = AllowedLinks::parse(&["aide.example.org/articles"]).map_err(|_| BotStoreError::Corrupt)?;
    let content = live_content(pool).await?;
    let session = sign(pool, id, ReauthPurpose::BotResume(content)).await?;
    let key = BotKey { session: &session, token: &TOKEN };
    let rules = Rules { allowed: &allowed, second: SecondPersonPolicy::Risky };
    bot_live::resume(conn, None, &cap, (key, seen(pool).await?), rules, now().map_err(|_| BotStoreError::Corrupt)?)
        .await
}

async fn count(pool: &PgPool, sql: &'static str) -> R<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
}

/// Trois comptes ; avec `version`, une version 2 désignée, en marche.
async fn setup(pool: &PgPool, version: bool) -> R {
    for (id, role) in [(AGENT, "agent"), (ADMIN, "admin"), (ADMIN2, "admin")] {
        sqlx::query(
            "INSERT INTO agents (id, email, display_name, role, security_changed_at)
             VALUES ($1::uuid, $1 || '@example.org', 'A', $2::agent_role, to_timestamp(0))",
        )
        .bind(id)
        .bind(role)
        .execute(pool)
        .await?;
    }
    // Droits en plus relus en base à chaque geste à clé.
    sqlx::query(
        "INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at)
         SELECT $1::uuid, g::agent_grant, $2::uuid, to_timestamp(0) FROM unnest(ARRAY['bot_edit', 'bot_resume']) AS g",
    )
    .bind(AGENT)
    .bind(ADMIN)
    .execute(pool)
    .await?;
    if version {
        sqlx::query(
            "INSERT INTO bot_versions (number, origin, languages, plan, texts, content_digest, record_digest, created_at)
             VALUES (1, 'first', '{fr}', '{}', '{}', sha256('a'), sha256('b'), now())",
        )
        .execute(pool)
        .await?;
        // Version 2 lisible, aux empreintes exactes : la relance la recontrôle.
        sqlx::query(
            "INSERT INTO bot_versions (number, origin, languages, plan, texts, content_digest, record_digest, author_id, created_at)
             SELECT 2, 'publish', '{fr}', '{}', t, c,
                    sha256(convert_to('waqf-bot-version/1' || chr(10) || '2' || chr(10) || 'publish' || chr(10), 'UTF8') || c),
                    $1::uuid, now()
             FROM (SELECT t, sha256(convert_to('waqf-bot-content/format-2' || chr(10) || 'fr,' || chr(10) || t, 'UTF8')) AS c
                   FROM (SELECT $2::text AS t) AS texts) AS content",
        )
        .bind(AGENT)
        .bind(r#"{"format":2,"flows":[{"id":1,"name":"Accueil","kind":"default","blocks":[{"id":1,"type":"start","next":2},{"id":2,"type":"team"}]}],"responses":[]}"#)
        .execute(pool)
        .await?;
        sqlx::query("UPDATE bot_live SET version = 2, state = 'running'").execute(pool).await?;
    }
    Ok(())
}

#[tokio::test]
async fn ac_p5_t3_any_agent_stops_with_reason() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, true).await?;
    assert_eq!(stop(&pool, StopReason::WrongAnswer).await, Ok(Live::Stopped { version: Some(2) }));
    assert_eq!(bot::live(&mut *pool.acquire().await?).await?, Live::Stopped { version: Some(2) });
    let (reason, by): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT stop_reason, changed_by::text FROM bot_live").fetch_one(&pool).await?;
    assert_eq!((reason.as_deref(), by.as_deref()), (Some("wrong_answer"), Some(AGENT)));
    let details: serde_json::Value =
        sqlx::query_scalar("SELECT details FROM audit.audit_log WHERE action = 'bot.stopped'").fetch_one(&pool).await?;
    assert_eq!(details, serde_json::json!({"version": 2, "reason": "wrong_answer"}));
    let alerts: Vec<String> = sqlx::query_scalar(
        "SELECT payload->>'agent_id' FROM outbox WHERE payload->>'template' = 'bot_stopped' ORDER BY 1",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(alerts, [ADMIN, ADMIN2]);
    // Déjà arrêté : rien de plus, ni audit ni alerte.
    assert_eq!(stop(&pool, StopReason::Other).await, Ok(Live::Stopped { version: Some(2) }));
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action LIKE 'bot.%'").await?, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM outbox").await?, 2);
    Ok(())
}

/// P1-T29 : seul un arrêt parce que le bot ne marche pas se dit « En panne » ; en marche, ou arrêté pour autre chose, non.
#[tokio::test]
async fn ac_p1_t29_only_a_fault_counts_as_broken() -> R {
    for (reason, broken) in [(None, false), (Some(StopReason::WrongAnswer), false), (Some(StopReason::Broken), true)] {
        let (pool, _db) = testkit::db::fresh().await?;
        setup(&pool, true).await?;
        if let Some(reason) = reason {
            stop(&pool, reason).await?;
        }
        assert_eq!(bot_live::stopped_broken(&mut *pool.acquire().await?).await?, broken, "{reason:?}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p5_t3_stop_atomic_with_audit() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, true).await?;
    sqlx::query("CREATE FUNCTION fail() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'échec'; END $$")
        .execute(&pool)
        .await?;
    sqlx::query("CREATE TRIGGER fail BEFORE INSERT ON audit.audit_log FOR EACH ROW EXECUTE FUNCTION fail()")
        .execute(&pool)
        .await?;
    assert_eq!(stop(&pool, StopReason::Broken).await, Err(BotStoreError::Database { code: Some("P0001".to_owned()) }));
    let mut conn = pool.acquire().await?;
    assert_eq!(bot::live(&mut conn).await?, Live::Running { version: 2 });
    assert_eq!(count(&pool, "SELECT count(*) FROM outbox").await?, 0);
    Ok(())
}

#[tokio::test]
async fn ac_p5_t3_resume_admin_needs_two_admins() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, true).await?;
    stop(&pool, StopReason::AccountAtRisk).await?;
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid").bind(ADMIN2).execute(&pool).await?;
    assert_eq!(resume(&pool).await, Err(BotStoreError::TooFewAdmins));
    sqlx::query("UPDATE agents SET disabled_at = NULL WHERE id = $1::uuid").bind(ADMIN2).execute(&pool).await?;
    assert_eq!(resume(&pool).await, Ok(Live::Running { version: 2 }));
    assert_eq!(bot::live(&mut *pool.acquire().await?).await?, Live::Running { version: 2 });
    let (reason, by): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT stop_reason, changed_by::text FROM bot_live").fetch_one(&pool).await?;
    assert_eq!((reason, by.as_deref()), (None, Some(ADMIN)));
    let details: serde_json::Value =
        sqlx::query_scalar("SELECT details FROM audit.audit_log WHERE action = 'bot.resumed'").fetch_one(&pool).await?;
    assert_eq!(details, serde_json::json!({"version": 2}));
    // Déjà en marche : rien de plus.
    assert_eq!(resume(&pool).await, Ok(Live::Running { version: 2 }));
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.resumed'").await?, 1);
    Ok(())
}

/// L'écran sait avant la clé d'accès ce que la relance refuserait : seul, elle manque d'un administrateur ; à deux, ou si
/// l'organisation n'en demande pas, non.
#[tokio::test]
async fn ac_p1_t22_screen_knows_when_an_admin_is_missing() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, true).await?;
    stop(&pool, StopReason::Other).await?;
    let cap = can_resume_bot(&testkit::active_principal_with(AgentId::parse(ADMIN)?, Role::Admin, Extras::EMPTY)?)?;
    let at = now()?;
    let lacks = async |second| bot_live::resume_lacks_admins(&mut *pool.acquire().await?, &cap, second, at).await;
    assert!(!lacks(SecondPersonPolicy::Always).await?, "à deux");
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid").bind(ADMIN2).execute(&pool).await?;
    assert!(lacks(SecondPersonPolicy::Always).await?, "seul");
    assert!(!lacks(SecondPersonPolicy::Never).await?, "seul, sans deuxième personne demandée");
    Ok(())
}

#[tokio::test]
async fn ac_p5_t3_resume_without_version_refused() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, false).await?;
    assert_eq!(resume(&pool).await, Err(BotStoreError::NoVersion));
    assert_eq!(stop(&pool, StopReason::Other).await, Ok(Live::Stopped { version: None }));
    Ok(())
}

/// Le motif est une valeur de la liste ; jamais de motif pour un bot en marche.
#[tokio::test]
async fn ac_p5_t3_stop_reason_checked_by_database() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, true).await?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL ROLE app_rw").execute(&mut *tx).await?;
    let free =
        sqlx::query("UPDATE bot_live SET state = 'stopped', stop_reason = 'texte libre'").execute(&mut *tx).await;
    assert_eq!(
        free.err().and_then(|e| e.as_database_error().and_then(|d| d.code()).map(|c| c.into_owned())),
        Some("23514".to_owned())
    );
    tx.rollback().await?;
    let running = sqlx::query("UPDATE bot_live SET stop_reason = 'broken'").execute(&pool).await;
    assert_eq!(
        running.err().and_then(|e| e.as_database_error().and_then(|d| d.code()).map(|c| c.into_owned())),
        Some("23514".to_owned())
    );
    Ok(())
}

/// Deux arrêts en même temps : un seul arrêt écrit, une seule alerte par administrateur.
#[tokio::test]
async fn ac_p5_t3_concurrent_stops_one_effect() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, true).await?;
    let mut hold = pool.begin().await?;
    sqlx::query("SELECT id FROM bot_live WHERE id = 1 FOR UPDATE").execute(&mut *hold).await?;
    let (p1, p2) = (pool.clone(), pool.clone());
    let a = tokio::spawn(async move { stop(&p1, StopReason::Broken).await });
    let b = tokio::spawn(async move { stop(&p2, StopReason::Other).await });
    testkit::db::wait_for_locks(&pool, 2).await?;
    hold.commit().await?;
    assert_eq!([a.await?, b.await?], [Ok(Live::Stopped { version: Some(2) }), Ok(Live::Stopped { version: Some(2) })]);
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.stopped'").await?, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM outbox").await?, 2);
    Ok(())
}

async fn instance(pool: &PgPool) -> Result<Instance, BotStoreError> {
    // Avec les droits de l'application : un retrait futur de ces droits ne doit pas couper le contrôle en silence.
    let mut conn = pool.acquire().await.map_err(BotStoreError::from)?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await.map_err(BotStoreError::from)?;
    let found = bot_live::check_instance(&mut conn, now().map_err(|_| BotStoreError::Corrupt)?).await;
    sqlx::query("RESET ROLE").execute(&mut *conn).await.map_err(BotStoreError::from)?;
    found
}

/// X39 : la base porte l'empreinte de l'instance PostgreSQL qui l'a servie (identifiant du système, ligne de temps,
/// base). Restaurée ailleurs, ou à un instant passé, elle ne correspond plus : le bot en marche s'arrête (motif
/// « broken ») avec audit et alerte ; déjà arrêté, il garde son motif, sans alerte. L'empreinte est ensuite mise à jour.
#[tokio::test]
async fn ac_p5_t3_starts_stopped_after_restore() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, true).await?;
    assert_eq!(instance(&pool).await?, Instance::Recorded);
    assert_eq!(instance(&pool).await?, Instance::Same);
    let mut conn = pool.acquire().await?;
    assert_eq!(bot::live(&mut conn).await?, Live::Running { version: 2 });
    let mine: String = sqlx::query_scalar(
        "SELECT format('%s/%s/%s', (pg_control_system()).system_identifier, (pg_control_checkpoint()).timeline_id,
                       (SELECT oid FROM pg_database WHERE datname = current_database()))",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(sqlx::query_scalar::<_, String>("SELECT instance FROM bot_live").fetch_one(&pool).await?, mine);
    // Copie servie par une autre instance : arrêt, audit, alerte, empreinte mise à jour.
    sqlx::query("UPDATE bot_live SET instance = '1/1/1'").execute(&pool).await?;
    assert_eq!(instance(&pool).await?, Instance::Restored);
    assert_eq!(bot::live(&mut conn).await?, Live::Stopped { version: Some(2) });
    let reason: Option<String> = sqlx::query_scalar("SELECT stop_reason FROM bot_live").fetch_one(&pool).await?;
    assert_eq!(reason.as_deref(), Some("broken"));
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.restore.detected'").await?, 1);
    let alerts = "SELECT count(*) FROM outbox WHERE payload->>'template' = 'bot_restored'";
    assert_eq!(count(&pool, alerts).await?, 2);
    assert_eq!(instance(&pool).await?, Instance::Same);
    // Déjà arrêté pour un autre motif : gardé, audit sans alerte.
    sqlx::query("UPDATE bot_live SET instance = '1/1/1', stop_reason = 'wrong_answer', state = 'stopped'")
        .execute(&pool)
        .await?;
    assert_eq!(instance(&pool).await?, Instance::Restored);
    let reason: Option<String> = sqlx::query_scalar("SELECT stop_reason FROM bot_live").fetch_one(&pool).await?;
    assert_eq!(reason.as_deref(), Some("wrong_answer"));
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.restore.detected'").await?, 2);
    assert_eq!(count(&pool, alerts).await?, 2);
    Ok(())
}

/// P5-T17 : un assouplissement qui attendait dans la sauvegarde a pu être annulé depuis : une base restaurée le retire,
/// même arrivé à sa date, avec une ligne au journal et une alerte ; les règles d'avant valent.
#[tokio::test]
async fn ac_p5_t17_restore_forgets_a_waiting_loosening() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, false).await?;
    let told = "SELECT count(*) FROM outbox WHERE payload->>'template' = 'bot_rules_changed'";
    let noted =
        "SELECT count(*) FROM audit.audit_log WHERE action = 'settings.changed' AND details->>'cancelled' = 'true'";
    sqlx::query("UPDATE bot_live SET instance = '1/1/1'").execute(&pool).await?;
    assert_eq!(instance(&pool).await?, Instance::Restored);
    assert_eq!((count(&pool, told).await?, count(&pool, noted).await?), (0, 0), "rien n'attendait");
    sqlx::query(
        "UPDATE service_settings SET bot_lockout_hours = 24, bot_second_person = 'risky', bot_next_lockout_hours = 1,
           bot_next_second_person = 'never', bot_next_at = to_timestamp(0)",
    )
    .execute(&pool)
    .await?;
    let rules = async || {
        let mut conn = pool.acquire().await.map_err(BotStoreError::from)?;
        let now = now().map_err(|_| BotStoreError::Corrupt)?;
        store::bot_rules::in_force(&mut conn, SecondPersonPolicy::Always, now).await.map(|rules| rules.second)
    };
    assert_eq!(instance(&pool).await?, Instance::Same);
    assert_eq!(rules().await?, SecondPersonPolicy::Never);
    sqlx::query("UPDATE bot_live SET instance = '1/1/1'").execute(&pool).await?;
    assert_eq!(instance(&pool).await?, Instance::Restored);
    assert_eq!(rules().await?, SecondPersonPolicy::Risky);
    assert_eq!((count(&pool, told).await?, count(&pool, noted).await?), (2, 1));
    Ok(())
}

/// P2-T39 : de même pour un droit ajouté qui attendait dans la sauvegarde.
#[tokio::test]
async fn ac_p2_t39_restore_forgets_a_waiting_right() -> R {
    let (pool, _db) = testkit::db::shipped().await?;
    setup(&pool, false).await?;
    let told = "SELECT count(*) FROM outbox WHERE payload->>'template' = 'role_rights_changed'";
    let noted = "SELECT count(*) FROM audit.audit_log WHERE action = 'settings.changed'
                   AND details->>'setting' = 'role_rights' AND details->>'cancelled' = 'true'";
    sqlx::query("UPDATE bot_live SET instance = '1/1/1'").execute(&pool).await?;
    assert_eq!(instance(&pool).await?, Instance::Restored);
    assert_eq!((count(&pool, told).await?, count(&pool, noted).await?), (0, 0), "rien n'attendait");
    sqlx::query(
        "UPDATE role_rights SET next_agent_rights = admin_rights, next_admin_rights = admin_rights,
           next_wait_hours = 5, next_at = to_timestamp(0)",
    )
    .execute(&pool)
    .await?;
    sqlx::query("UPDATE bot_live SET instance = '1/1/1'").execute(&pool).await?;
    assert_eq!(instance(&pool).await?, Instance::Restored);
    let stored = store::role_rights::stored(&mut *pool.acquire().await?).await?;
    let current = domain::role_rights::RoleRules::STARTING;
    assert_eq!(stored.schedule, domain::role_rights::Schedule { current, next: None });
    assert_eq!((count(&pool, told).await?, count(&pool, noted).await?), (2, 1));
    Ok(())
}

/// Sans version, une base restaurée garde le bot arrêté : l'empreinte est relevée, l'audit le note.
#[tokio::test]
async fn ac_p5_t3_restore_without_version() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, false).await?;
    sqlx::query("UPDATE bot_live SET instance = '1/1/1'").execute(&pool).await?;
    assert_eq!(instance(&pool).await?, Instance::Restored);
    let mut conn = pool.acquire().await?;
    assert_eq!(bot::live(&mut conn).await?, Live::Stopped { version: None });
    assert_eq!(count(&pool, "SELECT count(*) FROM outbox").await?, 0);
    Ok(())
}

/// P5-T14b1 : un propriétaire compte comme administrateur (ADR 0020) : il reçoit l'alerte d'arrêt et compte parmi les
/// deux administrateurs exigés pour relancer.
#[tokio::test]
async fn ac_p5_t14_owner_counts_as_admin_for_bot() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, true).await?;
    sqlx::query("UPDATE agents SET role = 'owner' WHERE id = $1::uuid").bind(ADMIN2).execute(&pool).await?;
    stop(&pool, StopReason::AccountAtRisk).await?;
    let alerts: Vec<String> = sqlx::query_scalar(
        "SELECT payload->>'agent_id' FROM outbox WHERE payload->>'template' = 'bot_stopped' ORDER BY 1",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(alerts, [ADMIN, ADMIN2]);
    assert_eq!(resume(&pool).await, Ok(Live::Running { version: 2 }));
    Ok(())
}

/// P5-T14c2b (G11, SPEC §0) : le droit D12 donné à un agent relance le bot, sauf après un arrêt pour « compte peut-être
/// volé » : alors seul un administrateur ou un propriétaire relance, et le refus ne change rien.
#[tokio::test]
async fn ac_p5_t14_account_at_risk_resume_admin_only() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, true).await?;
    let delegated = Extras::from_list(&[Extra::ResumeBot]);
    stop(&pool, StopReason::AccountAtRisk).await?;
    // Sous le rôle de l'application : le verrou partagé sur `agents` et l'audit du refus lui sont permis.
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    assert_eq!(resume_as(&pool, &mut conn, AGENT, Role::Agent, delegated).await, Err(BotStoreError::AdminOnly));
    let reason: Option<String> = sqlx::query_scalar("SELECT stop_reason FROM bot_live").fetch_one(&pool).await?;
    assert_eq!(reason.as_deref(), Some("account_at_risk"));
    // Le refus, signe possible d'un compte volé, est gardé à l'audit.
    let (actor, details): (Option<String>, serde_json::Value) =
        sqlx::query_as("SELECT actor_id::text, details FROM audit.audit_log WHERE action LIKE 'bot.resume%'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(actor.as_deref(), Some(AGENT));
    assert_eq!(details, serde_json::json!({"version": 2, "cause": "admin_only"}));
    assert_eq!(resume_as(&pool, &mut conn, ADMIN2, Role::Owner, Extras::EMPTY).await, Ok(Live::Running { version: 2 }));
    // Autre motif : l'agent qui a reçu D12 relance, et c'est lui qui est noté.
    stop(&pool, StopReason::WrongAnswer).await?;
    assert_eq!(resume_as(&pool, &mut conn, AGENT, Role::Agent, delegated).await, Ok(Live::Running { version: 2 }));
    let by: Option<String> = sqlx::query_scalar("SELECT changed_by::text FROM bot_live").fetch_one(&pool).await?;
    assert_eq!(by.as_deref(), Some(AGENT));
    Ok(())
}

/// P5-T14c2b (G11) : un arrêt pour « compte à risque » sur un bot déjà arrêté pour un autre motif aggrave le motif,
/// avec audit et alerte ; jamais l'inverse. Sinon un compte volé qui a D12 arrêterait d'abord avec un motif bénin, puis
/// relancerait malgré l'alerte d'un collègue.
#[tokio::test]
async fn ac_p5_t14_account_at_risk_stop_escalates() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, true).await?;
    stop(&pool, StopReason::Other).await?;
    assert_eq!(stop(&pool, StopReason::AccountAtRisk).await, Ok(Live::Stopped { version: Some(2) }));
    let reason: Option<String> = sqlx::query_scalar("SELECT stop_reason FROM bot_live").fetch_one(&pool).await?;
    assert_eq!(reason.as_deref(), Some("account_at_risk"));
    let reasons: Vec<String> =
        sqlx::query_scalar("SELECT details->>'reason' FROM audit.audit_log WHERE action = 'bot.stopped' ORDER BY seq")
            .fetch_all(&pool)
            .await?;
    assert_eq!(reasons, ["other", "account_at_risk"]);
    assert_eq!(count(&pool, "SELECT count(*) FROM outbox").await?, 4);
    // Ni second effet, ni retour à un motif plus doux.
    stop(&pool, StopReason::AccountAtRisk).await?;
    stop(&pool, StopReason::WrongAnswer).await?;
    let reason: Option<String> = sqlx::query_scalar("SELECT stop_reason FROM bot_live").fetch_one(&pool).await?;
    assert_eq!(reason.as_deref(), Some("account_at_risk"));
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.stopped'").await?, 2);
    let mut conn = pool.acquire().await?;
    let delegated = Extras::from_list(&[Extra::ResumeBot]);
    assert_eq!(resume_as(&pool, &mut conn, AGENT, Role::Agent, delegated).await, Err(BotStoreError::AdminOnly));
    Ok(())
}

/// P5-T5c2 : l'arrêt garde la version que le public voyait, même si on en met une autre en place ou qu'on aggrave le
/// motif ; la relance l'efface. L'arrêt par l'outil n'a pas de nom.
#[tokio::test]
async fn ac_p5_t5_stop_remembers_served_version() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, true).await?;
    let principal = testkit::active_principal(AgentId::parse(AGENT)?, Role::Agent)?;
    let cap = can_follow_bot(&principal)?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let content = Some(live_content(&pool).await?);
    let before = bot_live::status(&mut conn, &cap).await?;
    let running = Status {
        live: Live::Running { version: 2 },
        content,
        reason: None,
        stopped_by: None,
        stopped_at: None,
        last_served: None,
        changed: 0,
    };
    assert_eq!(before, running);
    stop(&pool, StopReason::Other).await?;
    let stopped = bot_live::status(&mut conn, &cap).await?;
    let expected = Status {
        live: Live::Stopped { version: Some(2) },
        reason: Some(StopReason::Other),
        stopped_by: Some("A".into()),
        stopped_at: Some("2026-12-02 10:00".into()),
        last_served: Some(2),
        changed: NOW,
        ..running.clone()
    };
    assert_eq!(stopped, expected);
    sqlx::query("UPDATE bot_live SET version = 1").execute(&pool).await?;
    stop(&pool, StopReason::AccountAtRisk).await?;
    let worse = bot_live::status(&mut conn, &cap).await?;
    assert_eq!((worse.live, worse.last_served), (Live::Stopped { version: Some(1) }, Some(2)));
    sqlx::query("UPDATE bot_live SET version = 2").execute(&pool).await?;
    resume(&pool).await?;
    assert_eq!(bot_live::status(&mut conn, &cap).await?, Status { changed: NOW, ..running });
    sqlx::query("UPDATE bot_live SET instance = '1/1/1'").execute(&pool).await?;
    assert_eq!(instance(&pool).await?, Instance::Restored);
    let restored = bot_live::status(&mut conn, &cap).await?;
    assert_eq!((restored.stopped_by, restored.last_served), (None, Some(2)));
    assert!(restored.stopped_at.is_some());
    Ok(())
}

/// P5-T14c2b (relecture Fable du bot, 17 déc. 2026) : les administrateurs sont comptés sous verrou. Une désactivation
/// en cours, pas encore validée, fait attendre la relance au lieu de la laisser compter un administrateur qui part.
#[tokio::test]
async fn ac_p5_t14_resume_counts_admins_under_lock() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, true).await?;
    stop(&pool, StopReason::Broken).await?;
    let mut leaving = pool.begin().await?;
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid")
        .bind(ADMIN2)
        .execute(&mut *leaving)
        .await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET lock_timeout = '200ms'").execute(&mut *conn).await?;
    let waited = resume_as(&pool, &mut conn, ADMIN, Role::Admin, Extras::EMPTY).await;
    assert_eq!(waited, Err(BotStoreError::Database { code: Some("55P03".to_owned()) }));
    leaving.commit().await?;
    assert_eq!(resume_as(&pool, &mut conn, ADMIN, Role::Admin, Extras::EMPTY).await, Err(BotStoreError::TooFewAdmins));
    Ok(())
}

/// Arrêt par `id`, à `at`, avec ou sans clé, sous le rôle de l'application.
async fn stop_as(pool: &PgPool, id: &str, key: Option<BotKey<'_>>, at: i64) -> R<Result<Live, BotStoreError>> {
    let cap = can_stop_bot(&testkit::active_principal(AgentId::parse(id)?, Role::Agent)?)?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let done = bot_live::stop(&mut conn, &cap, key, StopReason::Other, Timestamp::from_unix_micros(at)?).await;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(done)
}

/// V4 : un compte arrête une fois sans clé ; un deuxième arrêt en moins de 24 heures exige sa clé, signée pour ce geste et
/// cette version. Ni un autre compte, ni un geste sans effet, ni un motif aggravé ne comptent.
#[tokio::test]
async fn ac_p5_t3_second_stop_needs_key() -> R {
    const DAY: i64 = 86_400_000_000;
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, true).await?;
    let run = "UPDATE bot_live SET state = 'running', stop_reason = NULL";
    let stopped = Ok(Live::Stopped { version: Some(2) });
    let cap = can_stop_bot(&testkit::active_principal(AgentId::parse(AGENT)?, Role::Agent)?)?;
    // Ce que l'écran annonce avant et après le premier arrêt.
    assert!(!bot_live::stop_needs_key(&mut *pool.acquire().await?, &cap, Timestamp::from_unix_micros(NOW)?).await?);
    assert_eq!(stop_as(&pool, AGENT, None, NOW).await?, stopped);
    assert!(bot_live::stop_needs_key(&mut *pool.acquire().await?, &cap, Timestamp::from_unix_micros(NOW)?).await?);
    assert!(
        !bot_live::stop_needs_key(&mut *pool.acquire().await?, &cap, Timestamp::from_unix_micros(NOW + DAY)?).await?
    );
    // Déjà arrêté : sans effet, donc sans clé ; aggraver le motif non plus.
    assert_eq!(stop_as(&pool, AGENT, None, NOW).await?, stopped);
    let worse = bot_live::stop(&mut *pool.acquire().await?, &cap, None, StopReason::AccountAtRisk, now()?).await;
    assert_eq!(worse, stopped);
    sqlx::query(run).execute(&pool).await?;
    assert_eq!(stop_as(&pool, AGENT, None, NOW).await?, Err(BotStoreError::KeyRequired));
    assert_eq!(stop_as(&pool, AGENT, None, NOW + DAY - 1).await?, Err(BotStoreError::KeyRequired));
    assert_eq!(bot::live(&mut *pool.acquire().await?).await?, Live::Running { version: 2 });
    let content = live_content(&pool).await?;
    let other = ContentDigest::parse_hex(&"00".repeat(32))?;
    testkit::bot::delay(&pool, 24, "risky").await?;
    for (purpose, changed, expected) in [
        (ReauthPurpose::BotResume(content), 0, Err(BotStoreError::KeyRequired)),
        (ReauthPurpose::BotStop(other), 0, Err(BotStoreError::KeyRequired)),
        (ReauthPurpose::BotStop(content), NOW, Err(BotStoreError::KeyLocked)),
        (ReauthPurpose::BotStop(content), 0, stopped),
    ] {
        sqlx::query("UPDATE agents SET security_changed_at = to_timestamp(0) + $1 * interval '1 microsecond'")
            .bind(changed)
            .execute(&pool)
            .await?;
        let session = sign(&pool, AGENT, purpose).await?;
        let key = BotKey { session: &session, token: &TOKEN };
        assert_eq!(stop_as(&pool, AGENT, Some(key), NOW).await?, expected, "{purpose:?}");
    }
    sqlx::query(run).execute(&pool).await?;
    assert_eq!(stop_as(&pool, ADMIN, None, NOW).await?, Ok(Live::Stopped { version: Some(2) }), "autre compte");
    sqlx::query(run).execute(&pool).await?;
    assert_eq!(stop_as(&pool, AGENT, None, NOW + DAY).await?, Ok(Live::Stopped { version: Some(2) }));
    // Compte désactivé entre-temps : plus aucun arrêt.
    sqlx::query(run).execute(&pool).await?;
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid").bind(ADMIN2).execute(&pool).await?;
    assert_eq!(stop_as(&pool, ADMIN2, None, NOW).await?, Err(BotStoreError::Denied));
    Ok(())
}

/// P5-T17 : une équipe d'une seule personne relance seule quand le réglage la laisse publier seule ; sinon il en faut deux.
#[tokio::test]
async fn ac_p5_t17_lone_admin_resumes_when_publishing_alone() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool, true).await?;
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid").bind(ADMIN2).execute(&pool).await?;
    for (policy, alone) in [("always", false), ("risky", false), ("risky_agents", true), ("never", true)] {
        sqlx::query("UPDATE service_settings SET bot_lockout_hours = 24, bot_second_person = $1")
            .bind(policy)
            .execute(&pool)
            .await?;
        stop(&pool, StopReason::AccountAtRisk).await?;
        let expected = if alone { Ok(Live::Running { version: 2 }) } else { Err(BotStoreError::TooFewAdmins) };
        assert_eq!(resume(&pool).await, expected, "{policy}");
    }
    Ok(())
}
