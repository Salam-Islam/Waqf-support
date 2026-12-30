//! P2-T52b : le choix du propriétaire et ce que le serveur a trouvé, gardés en base. Données inventées, domaines `example.*`.

use domain::authz::can_change_sensitive_settings;
use domain::updates::{Content, Install, Release, Step, UpdateMode, UpdateRule, Waiting};
use domain::{AgentId, Role, Timestamp};
use sqlx::PgPool;
use store::service_settings::updates::{Seen, due, record, rule, save, seen};
use store::service_settings::{SaveError, Saved, SettingsReauth};
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const OWNER: &str = "00000000-0000-0000-0000-0000000000a1";
/// 15 janvier 2027, 8 h UTC.
const NOW: i64 = 1_800_000_000_000_000;
const HOUR: i64 = 3_600_000_000;
const SESSION: [u8; 32] = [7; 32];
const TOKEN: [u8; 32] = [8; 32];

async fn team(pool: &PgPool) -> R {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role, security_changed_at, disabled_at) VALUES
           ($1::uuid, 'o@example.org', 'O', 'owner', to_timestamp(0), NULL),
           ('00000000-0000-0000-0000-0000000000a2', 'p@example.org', 'P', 'owner', to_timestamp(0), NULL),
           ('00000000-0000-0000-0000-0000000000a3', 'parti@example.org', 'Q', 'owner', to_timestamp(0), now()),
           ('00000000-0000-0000-0000-0000000000a4', 'a@example.org', 'A', 'admin', to_timestamp(0), NULL)",
    )
    .bind(OWNER)
    .execute(pool)
    .await?;
    Ok(())
}

fn at(micros: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(micros)?)
}

fn waiting(release: &str, content: Content, install: Install) -> R<Waiting> {
    Ok(Waiting { release: Release::parse(release)?, content, install })
}

/// Chaque annonce en file : son nom et qui la lit.
async fn notices(pool: &PgPool) -> R<Vec<String>> {
    let sql = "SELECT (o.payload->>'template') || ' ' || a.display_name || ' ' || (o.payload->>'at_us') FROM outbox o
               JOIN agents a ON a.id::text = o.payload->>'agent_id' WHERE o.kind = 'notify_agent' ORDER BY 1";
    Ok(sqlx::query_scalar(sql).fetch_all(pool).await?)
}

#[tokio::test]
async fn ac_p2_t52_choice_saved_with_the_key() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    team(&pool).await?;
    let (session, token) =
        (SessionHash::of_token(&SESSION), ReauthTokenHash::of(&TOKEN, ReauthPurpose::SensitiveSettings));
    let cap = can_change_sensitive_settings(&testkit::active_principal(AgentId::parse(OWNER)?, Role::Owner)?)?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    assert_eq!(rule(&mut conn).await?, (UpdateRule::default(), 0));
    let mut change = async |new, version, signed| -> R<Result<Saved, SaveError>> {
        if signed {
            sqlx::query("DELETE FROM sessions").execute(&pool).await?;
            testkit::bot::signed(&pool, OWNER, session.as_bytes(), token.as_bytes(), NOW).await?;
        }
        let reauth = SettingsReauth { session: &session, token: &token };
        let saved = save(&mut conn, &cap, reauth, new, version, at(NOW)?).await;
        // Un refus rend ses verrous au prochain usage de la connexion.
        sqlx::query("SELECT 1").execute(&mut *conn).await?;
        Ok(saved)
    };
    let (every, later) = (UpdateRule::new(UpdateMode::Every, 3)?, UpdateRule::new(UpdateMode::Every, 23)?);
    assert!(matches!(change(every, 0, false).await?, Err(SaveError::Reauth)));
    assert_eq!(change(UpdateRule::default(), 0, true).await??, Saved::Unchanged);
    assert!(matches!(change(every, 0, false).await?, Err(SaveError::Reauth)), "clé déjà utilisée");
    assert!(matches!(change(every, 1, true).await?, Err(SaveError::Stale)));
    assert_eq!(change(every, 0, true).await??, Saved::Changed);
    assert_eq!(change(later, 1, true).await??, Saved::Changed);
    assert_eq!(rule(&mut *pool.acquire().await?).await?, (later, 2));
    let journal: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws('|', details->>'setting', details->>'from', details->>'to') FROM audit.audit_log
         WHERE action = 'settings.changed' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(journal, ["updates_mode|tell|every", "updates_hour|3|23"]);
    Ok(())
}

/// L'heure choisie est celle de l'organisation, pas celle du serveur.
#[tokio::test]
async fn ac_p2_t52_due_at_the_chosen_hour() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut conn = pool.acquire().await?;
    for (zone, hour, expected) in [
        ("UTC", 8, true),
        ("UTC", 9, false),
        ("Europe/Paris", 9, true),
        ("Europe/Paris", 8, false),
        ("Pays/Disparu", 8, true),
    ] {
        sqlx::query("UPDATE service_settings SET time_zone = $1, updates_hour = $2")
            .bind(zone)
            .bind(hour)
            .execute(&pool)
            .await?;
        assert_eq!(due(&mut conn, at(NOW)?).await?, expected, "{zone} {hour}");
        assert_eq!(due(&mut conn, at(NOW + HOUR - 1)?).await?, expected, "fin de l'heure, {zone} {hour}");
        assert!(!due(&mut conn, at(NOW + 2 * HOUR)?).await?, "{zone} {hour}");
    }
    Ok(())
}

/// Les propriétaires actifs sont prévenus une fois par version ; ce qui s'installe seul, ou une version figée, n'écrit à personne.
#[tokio::test]
async fn ac_p2_t52_owners_told_once_per_version() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    team(&pool).await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    assert_eq!(seen(&mut conn).await?, Seen { checked_at: None, waiting: None });
    assert_eq!(record(&mut conn, None, at(NOW)?).await?, Step::Quiet);
    assert_eq!(seen(&mut conn).await?, Seen { checked_at: Some(at(NOW)?), waiting: None });

    let plain = waiting("0.9.1", Content::Ordinary, Install::Alone)?;
    assert_eq!(record(&mut conn, Some(plain), at(NOW + 1)?).await?, Step::Tell);
    assert_eq!(record(&mut conn, Some(plain), at(NOW + 2)?).await?, Step::Tell);
    assert_eq!(seen(&mut conn).await?, Seen { checked_at: Some(at(NOW + 2)?), waiting: Some(plain) });
    let first = [format!("update_waiting O {}", NOW + 1), format!("update_waiting P {}", NOW + 1)];
    assert_eq!(notices(&pool).await?, first);

    let mode = async |name: &str| {
        sqlx::query("UPDATE service_settings SET updates_mode = $1").bind(name.to_owned()).execute(&pool).await
    };
    mode("frozen").await?;
    let next = waiting("0.9.2", Content::Ordinary, Install::Alone)?;
    assert_eq!(record(&mut conn, Some(next), at(NOW + 3)?).await?, Step::Quiet);
    mode("every").await?;
    assert_eq!(record(&mut conn, Some(next), at(NOW + 4)?).await?, Step::Install);
    assert_eq!(notices(&pool).await?, first, "personne n'est dérangé");
    let flaw = waiting("0.9.2", Content::Security, Install::ByHand)?;
    assert_eq!(record(&mut conn, Some(flaw), at(NOW + 5)?).await?, Step::Tell);
    assert_eq!(seen(&mut conn).await?.waiting, Some(flaw));
    assert_eq!(notices(&pool).await?.len(), 4);
    assert_eq!(notices(&pool).await?.first(), Some(&format!("update_security_waiting O {}", NOW + 5)));
    assert_eq!(record(&mut conn, None, at(NOW + 6)?).await?, Step::Quiet);
    assert_eq!(seen(&mut conn).await?, Seen { checked_at: Some(at(NOW + 6)?), waiting: None });
    Ok(())
}

/// Un email pas encore parti disparaît s'il n'est plus vrai ; clos sans être parti, il est remis en file ; parti, ou peut-être parti, jamais.
#[tokio::test]
async fn ac_p2_t52_notice_follows_the_facts() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    team(&pool).await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let old = waiting("0.9.1", Content::Ordinary, Install::Alone)?;
    let new = waiting("0.9.10", Content::Security, Install::Alone)?;
    let live = async || -> R<Vec<String>> {
        let sql = "SELECT (o.payload->>'template') || ' ' || a.display_name FROM outbox o JOIN agents a ON a.id::text = o.payload->>'agent_id'
                   WHERE o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL ORDER BY 1";
        Ok(sqlx::query_scalar(sql).fetch_all(&pool).await?)
    };
    let set = async |what: &str| {
        let sql =
            format!("UPDATE outbox SET {what} WHERE sent_at IS NULL AND cancelled_at IS NULL AND dead_at IS NULL");
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&pool).await
    };
    let (plain, flaw) =
        (["update_waiting O", "update_waiting P"], ["update_security_waiting O", "update_security_waiting P"]);
    record(&mut conn, Some(old), at(NOW)?).await?;
    assert_eq!(live().await?, plain);
    // En cours d'envoi : laissée à celui qui l'envoie.
    set("lease_until = now()").await?;
    record(&mut conn, None, at(NOW + 1)?).await?;
    assert_eq!(live().await?, plain);
    set("lease_until = NULL").await?;
    // Installée entre-temps, puis dépassée par une autre.
    record(&mut conn, None, at(NOW + 2)?).await?;
    assert!(live().await?.is_empty());
    record(&mut conn, Some(old), at(NOW + 3)?).await?;
    record(&mut conn, Some(new), at(NOW + 4)?).await?;
    assert_eq!(live().await?, flaw);
    for closed in ["cancelled_at = now()", "dead_at = now(), send_error = 'network'"] {
        set(closed).await?;
        record(&mut conn, Some(new), at(NOW + 5)?).await?;
        assert_eq!(live().await?, flaw, "{closed}");
    }
    set("dead_at = now(), send_error = 'unknown_result'").await?;
    record(&mut conn, Some(new), at(NOW + 6)?).await?;
    assert!(live().await?.is_empty(), "peut-être partie");
    sqlx::query(
        "UPDATE outbox SET dead_at = NULL, send_error = NULL, sent_at = now() WHERE send_error = 'unknown_result'",
    )
    .execute(&pool)
    .await?;
    record(&mut conn, Some(new), at(NOW + 7)?).await?;
    assert!(live().await?.is_empty(), "déjà partie");
    Ok(())
}

/// La base refuse ce que le domaine ne sait pas lire.
#[tokio::test]
async fn ac_p2_t52_database_keeps_the_bounds() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    for (set, admitted) in [
        ("updates_mode = 'security'", true),
        ("updates_mode = 'all'", false),
        ("updates_hour = 0", true),
        ("updates_hour = 24", false),
        ("updates_hour = -1", false),
        (
            "updates_checked_at = now(), updates_found = '1.20.3', updates_security = true, updates_by_hand = false",
            true,
        ),
        ("updates_found = '1.2'", false),
        ("updates_found = '01.2.3'", false),
        ("updates_security = NULL", false),
        ("updates_checked_at = NULL", false),
    ] {
        let sql = format!("UPDATE service_settings SET {set}");
        assert_eq!(sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&mut *conn).await.is_ok(), admitted, "{set}");
    }
    Ok(())
}
