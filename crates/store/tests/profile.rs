//! P2-T36b : un profil de réglages appliqué par un propriétaire. Données inventées, domaines `example.*`.

use std::collections::{BTreeMap, BTreeSet};

use domain::authz::can_change_sensitive_settings;
use domain::bot_rules::SecondPersonPolicy::{self, Always, Never, Risky};
use domain::profile::Profile::{self, Controlled, SmallTeam, Solo};
use domain::routing::Routing::{self, Off, On};
use domain::{AgentId, Role, Timestamp};
use sqlx::PgPool;
use store::bot_rules::{self, RulesError};
use store::profile::{ProfileError, apply};
use store::service_settings::{Saved, SettingsReauth};
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const OWNER: &str = "00000000-0000-0000-0000-0000000000a1";
const NOW: i64 = 1_800_000_000_000_001;
const DAY: i64 = 86_400_000_000;
const SESSION: [u8; 32] = [7; 32];
const TOKEN: [u8; 32] = [8; 32];

fn at(micros: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(micros)?)
}

async fn owner(pool: &PgPool) -> R {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role, security_changed_at)
         VALUES ($1::uuid, 'o@example.org', 'O', 'owner', to_timestamp(0))",
    )
    .bind(OWNER)
    .execute(pool)
    .await?;
    Ok(())
}

/// Le propriétaire signe pour `purpose`, puis applique `profile` sous le rôle SQL de l'application.
async fn signed(
    pool: &PgPool,
    purpose: ReauthPurpose,
    profile: Profile,
    seen: (i64, Routing),
    when: i64,
) -> R<Result<Saved, ProfileError>> {
    let (session, token) =
        (SessionHash::of_token(&SESSION), ReauthTokenHash::of(&TOKEN, ReauthPurpose::SensitiveSettings));
    sqlx::query("DELETE FROM sessions").execute(pool).await?;
    let given = ReauthTokenHash::of(&TOKEN, purpose);
    testkit::bot::signed(pool, OWNER, session.as_bytes(), given.as_bytes(), when).await?;
    let cap = can_change_sensitive_settings(&testkit::active_principal(AgentId::parse(OWNER)?, Role::Owner)?)?;
    let reauth = SettingsReauth { session: &session, token: &token };
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let done = apply(&mut conn, &cap, reauth, (Risky, profile), seen, at(when)?).await;
    sqlx::query("SELECT 1").execute(&mut *conn).await?;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(done)
}

async fn applied(pool: &PgPool, profile: Profile, seen: (i64, Routing), when: i64) -> R<Saved> {
    Ok(signed(pool, ReauthPurpose::SensitiveSettings, profile, seen, when).await??)
}

/// Répartition, accord en vigueur et accord qui attend, version des protections.
async fn state(pool: &PgPool, when: i64) -> R<(bool, SecondPersonPolicy, Option<SecondPersonPolicy>, i64)> {
    let on = sqlx::query_scalar("SELECT routing_on FROM service_settings").fetch_one(pool).await?;
    let stored = bot_rules::stored(&mut *pool.acquire().await?, Risky).await?;
    let schedule = stored.schedule.settled(at(when)?);
    Ok((on, schedule.current.second, schedule.next.map(|(rules, _)| rules.second), stored.version))
}

/// Lignes de journal des réglages, et avis à l'administration sur les protections du bot.
async fn traces(pool: &PgPool) -> R<(Vec<String>, i64)> {
    let lines = "SELECT details->>'setting' FROM audit.audit_log WHERE action = 'settings.changed' ORDER BY seq";
    let told = "SELECT count(*) FROM outbox WHERE payload->>'template' = 'bot_rules_changed'";
    Ok((sqlx::query_scalar(lines).fetch_all(pool).await?, sqlx::query_scalar(told).fetch_one(pool).await?))
}

/// Chaque profil règle la répartition tout de suite, et l'accord : plus strict tout de suite, plus souple après le délai coché. Ce
/// qu'il ne change pas n'est ni écrit, ni annoncé.
#[tokio::test]
async fn ac_p2_t36_profile_applies_its_settings() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    testkit::bot::delay(&pool, 24, "risky").await?;
    assert_eq!(applied(&pool, Controlled, (0, On), NOW).await?, Saved::Changed);
    assert_eq!(state(&pool, NOW).await?, (true, Always, None, 1));
    let bot = ["bot_lockout_hours", "bot_second_person"];
    assert_eq!(traces(&pool).await?, (bot.map(str::to_owned).to_vec(), 1), "la répartition n'a pas changé");
    assert_eq!(applied(&pool, Controlled, (1, On), NOW).await?, Saved::Unchanged);
    // Rien à changer, mais un choix est fait : le guide de mise en route le sait (P2-T42a).
    assert!(store::first_setup::read(&pool).await?.profile);
    assert_eq!(state(&pool, NOW).await?, (true, Always, None, 1));

    assert_eq!(applied(&pool, SmallTeam, (1, On), NOW).await?, Saved::Changed);
    assert_eq!(state(&pool, NOW).await?, (false, Always, Some(Never), 2));
    assert_eq!(state(&pool, NOW + DAY).await?, (false, Never, None, 2));
    assert_eq!(applied(&pool, Solo, (2, Off), NOW + DAY).await?, Saved::Changed);
    assert_eq!(state(&pool, NOW + 2 * DAY).await?, (true, Never, None, 2), "même accord : seule la répartition change");

    // Seule la répartition diffère : les protections du bot ne sont ni réécrites, ni annoncées.
    sqlx::query("UPDATE service_settings SET routing_on = false").execute(&pool).await?;
    let (before, told) = traces(&pool).await?;
    assert_eq!(applied(&pool, Solo, (2, Off), NOW + 2 * DAY).await?, Saved::Changed);
    assert_eq!(state(&pool, NOW + 2 * DAY).await?, (true, Never, None, 2));
    let (after, still) = traces(&pool).await?;
    assert_eq!((after.strip_prefix(before.as_slice()), still), (Some(["routing".to_owned()].as_slice()), told));
    Ok(())
}

/// P5-T17b : sans délai coché, un profil plus souple vaut tout de suite et laisse le délai éteint.
#[tokio::test]
async fn ac_p5_t17_profile_does_not_wait_by_default() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    assert_eq!(applied(&pool, Controlled, (0, On), NOW).await?, Saved::Changed);
    assert_eq!(applied(&pool, Solo, (1, On), NOW).await?, Saved::Changed);
    assert_eq!(state(&pool, NOW).await?, (true, Never, None, 2));
    let on: bool = sqlx::query_scalar("SELECT bot_lockout_on FROM service_settings").fetch_one(&pool).await?;
    assert!(!on);
    Ok(())
}

/// P5-T17c : jamais enregistré, un profil qui n'a rien à changer s'enregistre quand même, et le guide sait qu'il est choisi.
#[tokio::test]
async fn ac_p5_t17_first_choice_of_a_profile_is_kept() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    sqlx::query("UPDATE service_settings SET bot_lockout_hours = 24, bot_second_person = 'never'")
        .execute(&pool)
        .await?;
    assert!(!store::first_setup::profile_applied(&pool).await?);
    assert_eq!(applied(&pool, Solo, (0, On), NOW).await?, Saved::Changed);
    assert_eq!(state(&pool, NOW).await?, (true, Never, None, 1));
    assert!(store::first_setup::profile_applied(&pool).await?);
    Ok(())
}

/// Page périmée, clé absente, compte qui vient de changer : rien n'est appliqué, même en partie.
#[tokio::test]
async fn ac_p2_t36_profile_refused_changes_nothing() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    testkit::bot::delay(&pool, 24, "risky").await?;
    let sensitive = ReauthPurpose::SensitiveSettings;
    for seen in [(1, On), (-1, On), (0, Off)] {
        let done = signed(&pool, sensitive, SmallTeam, seen, NOW).await?;
        assert!(matches!(done, Err(ProfileError::Rules(RulesError::Stale))), "{seen:?} {done:?}");
    }
    let done = signed(&pool, ReauthPurpose::ManageTeam, SmallTeam, (0, On), NOW).await?;
    assert!(matches!(done, Err(ProfileError::Rules(RulesError::Reauth))), "{done:?}");
    sqlx::query("UPDATE agents SET security_changed_at = to_timestamp($1 / 1000000)").bind(NOW).execute(&pool).await?;
    let done = signed(&pool, sensitive, SmallTeam, (0, On), NOW).await?;
    assert!(matches!(done, Err(ProfileError::Rules(RulesError::Locked))), "{done:?}");
    sqlx::query("UPDATE agents SET role = 'admin', security_changed_at = to_timestamp(0)").execute(&pool).await?;
    let done = signed(&pool, sensitive, SmallTeam, (0, On), NOW).await?;
    assert!(matches!(done, Err(ProfileError::Rules(RulesError::Reauth))), "propriétaire retiré : {done:?}");
    assert_eq!(state(&pool, NOW).await?, (true, Risky, None, 0));
    assert_eq!(traces(&pool).await?, (vec![], 0));
    Ok(())
}

/// Le contenu de chaque table que l'application d'un profil n'a pas à toucher : ligne entière, par table. Les réglages se
/// comparent à part ; la session est celle que ce test remplace à chaque clé ; le journal a sa propre protection.
async fn rows(pool: &PgPool) -> R<BTreeMap<String, BTreeSet<String>>> {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT quote_ident(tablename) FROM pg_tables WHERE schemaname = 'public'
           AND tablename NOT IN ('service_settings', 'sessions')",
    )
    .fetch_all(pool)
    .await?;
    let mut rows = BTreeMap::new();
    for table in tables {
        let sql = sqlx::AssertSqlSafe(format!("SELECT to_jsonb(t)::text FROM public.{table} t"));
        let lines: Vec<String> = sqlx::query_scalar(sql).fetch_all(pool).await?;
        rows.insert(table, lines.into_iter().collect());
    }
    Ok(rows)
}

/// AC-ADMIN-4-1 : appliquer un profil ne supprime ni ne ferme rien, et ne touche à aucun autre réglage.
#[tokio::test]
async fn ac_p2_t36_profile_deletes_nothing() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    // Une demande libre, une donnée, une résolue : aucune ne doit changer.
    sqlx::query(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since, assignee_id, status_by_kind)
         SELECT c.id, 'widget', s.status::conv_status, now(), s.agent::uuid,
                CASE WHEN s.status = 'resolved' THEN 'system' END
         FROM c, (VALUES ('open', NULL), ('open', $1), ('resolved', $1)) AS s (status, agent)",
    )
    .bind(OWNER)
    .execute(&pool)
    .await?;
    let others = "SELECT to_jsonb(s) - ARRAY['routing_on', 'bot_version', 'bot_lockout_on', 'bot_next_lockout_on', 'bot_lockout_hours', 'bot_second_person',
                  'bot_next_lockout_hours', 'bot_next_second_person', 'bot_next_at', 'setup_profile'] FROM service_settings s";
    let kept = async || sqlx::query_scalar::<_, serde_json::Value>(others).fetch_one(&pool).await;
    let settings = kept().await?;
    let mut version = 0;
    let mut routing = On;
    for profile in [SmallTeam, Solo, Controlled, SmallTeam] {
        let before = rows(&pool).await?;
        applied(&pool, profile, (version, routing), NOW).await?;
        let after = rows(&pool).await?;
        assert_eq!(before.get("conversations").map(BTreeSet::len), Some(3));
        for (table, lines) in &before {
            assert!(after.get(table).is_some_and(|after| after.is_superset(lines)), "{profile:?} {table}");
        }
        assert_eq!(kept().await?, settings, "{profile:?}");
        (version, routing) = (state(&pool, NOW).await?.3, profile.routing());
    }
    Ok(())
}
