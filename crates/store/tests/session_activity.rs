//! Activité d'une session (P1-T11c) : une action de l'agent repousse la fin pour inactivité, au plus une écriture par
//! `SESSION_TOUCH_INTERVAL` ; une requête envoyée seule par la page (battement de présence) ne la repousse jamais ; un
//! compte désactivé n'enregistre rien. Instants choisis par le test, sous le rôle de l'application.

use std::time::Duration;

use domain::{AgentId, Timestamp, limits};
use sqlx::{Connection, PgConnection, PgPool};
use store::sessions::{self, Activity, SessionHash};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_000_000_000_000;

fn later(elapsed: Duration) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?.checked_add(elapsed)?)
}

async fn last_seen(conn: &mut PgConnection) -> R<i64> {
    Ok(sqlx::query_scalar("SELECT (extract(epoch FROM last_seen_at) * 1000000)::bigint FROM sessions")
        .fetch_one(&mut *conn)
        .await?)
}

async fn session(pool: &PgPool, disabled: bool) -> R<(sqlx::pool::PoolConnection<sqlx::Postgres>, SessionHash)> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'Aïcha', 'agent') RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    if disabled {
        // Désactivé avant la session : le déclencheur de désactivation révoque les sessions déjà ouvertes.
        sqlx::query("UPDATE agents SET disabled_at = now()").execute(pool).await?;
    }
    let mut conn = pool.acquire().await?;
    sqlx::query("SELECT set_config('role', 'app_rw', false)").execute(&mut *conn).await?;
    let hash = SessionHash::of_token(&[1; 32]);
    let mut tx = conn.begin().await?;
    sessions::create(&mut tx, &hash, AgentId::parse(&id)?, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok((conn, hash))
}

#[tokio::test]
async fn ac_p1_t11_background_request_never_records_activity() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (mut conn, hash) = session(&pool, false).await?;
    let interval = limits::SESSION_TOUCH_INTERVAL;
    let at = later(interval * 2)?;
    assert!(sessions::find_for(&mut conn, &hash, at, Activity::Background).await?.is_some());
    assert_eq!(last_seen(&mut conn).await?, NOW, "battement : aucune activité");

    let just_before = later(interval - Duration::from_micros(1))?;
    assert!(sessions::find_for(&mut conn, &hash, just_before, Activity::Agent).await?.is_some());
    assert_eq!(last_seen(&mut conn).await?, NOW, "moins d'un intervalle : pas d'écriture");
    let at = later(interval)?;
    assert!(sessions::find_for(&mut conn, &hash, at, Activity::Agent).await?.is_some());
    assert_eq!(last_seen(&mut conn).await?, at.as_unix_micros(), "action de l'agent : activité enregistrée");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_disabled_agent_activity_never_recorded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (mut conn, hash) = session(&pool, true).await?;
    let at = later(limits::SESSION_TOUCH_INTERVAL * 2)?;
    let found = sessions::find_for(&mut conn, &hash, at, Activity::Agent).await?;
    assert!(found.is_some_and(|f| f.state == domain::authz::AccountState::Disabled));
    assert_eq!(last_seen(&mut conn).await?, NOW);
    Ok(())
}
