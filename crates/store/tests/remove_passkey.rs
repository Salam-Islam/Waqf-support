//! Relecture de sécurité de P0, M3 : retirer une passkey perdue ou volée (SPEC F-AUTH-6), sous le rôle de
//! l'application. Jamais la dernière ; alerte par email (outbox) et audit `agent.passkey.removed`.

use std::error::Error;

use domain::{AgentId, Timestamp};
use sqlx::pool::PoolConnection;
use sqlx::{Connection, PgPool, Postgres};
use store::passkeys::{self, Removal};

type R<T> = Result<T, Box<dyn Error>>;

/// 2026-11-30T00:00:00Z, en microsecondes.
const NOW: i64 = 1_796_000_000_000_000;

async fn app_rw(pool: &PgPool) -> R<PoolConnection<Postgres>> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SELECT set_config('role', 'app_rw', false)").execute(&mut *conn).await?;
    Ok(conn)
}

async fn owner(pool: &PgPool) -> R<PoolConnection<Postgres>> {
    let mut conn = pool.acquire().await?;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(conn)
}

/// Agent `email` avec les passkeys `[n; 16]` pour chaque `n` de `passkeys`.
async fn agent(pool: &PgPool, email: &str, passkeys: &[u8]) -> R<AgentId> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, 'Aïcha', 'agent') RETURNING id::text",
    )
    .bind(email)
    .fetch_one(&mut *owner(pool).await?)
    .await?;
    for n in passkeys {
        sqlx::query(
            "INSERT INTO agent_passkeys (credential_id, agent_id, passkey_json, label) VALUES ($1, $2::uuid, '{}', 'P')",
        )
        .bind([*n; 16].as_slice())
        .bind(&id)
        .execute(&mut *owner(pool).await?)
        .await?;
    }
    Ok(AgentId::parse(&id)?)
}

async fn remove(pool: &PgPool, agent: AgentId, n: u8) -> R<Removal> {
    let mut conn = app_rw(pool).await?;
    let mut tx = conn.begin().await?;
    let done = passkeys::remove(&mut tx, agent, &[n; 16], Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok(done)
}

async fn count(pool: &PgPool, sql: &'static str) -> R<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(&mut *owner(pool).await?).await?)
}

#[tokio::test]
async fn ac_p0_t8b_remove_passkey_never_last() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "a@example.org", &[1, 2]).await?;
    let other = agent(&pool, "b@example.org", &[3, 4]).await?;
    assert_eq!(remove(&pool, id, 3).await?, Removal::NotFound, "passkey d'un autre agent");
    assert_eq!(remove(&pool, id, 9).await?, Removal::NotFound);
    assert_eq!(remove(&pool, id, 1).await?, Removal::Removed);
    assert_eq!(remove(&pool, id, 2).await?, Removal::Last, "jamais la dernière : l'agent perdrait l'accès");
    assert_eq!(count(&pool, "SELECT count(*) FROM agent_passkeys").await?, 3);

    let line: (String, String) =
        sqlx::query_as("SELECT actor_id::text, action FROM audit.audit_log ORDER BY seq DESC LIMIT 1")
            .fetch_one(&mut *owner(&pool).await?)
            .await?;
    assert_eq!(line, (id.as_uuid().to_string(), "agent.passkey.removed".to_owned()));
    let alerts = "SELECT count(*) FROM outbox WHERE payload->>'template' = 'agent_passkey_removed' AND payload->>'about' = payload->>'agent_id'";
    assert_eq!(count(&pool, alerts).await?, 1, "une alerte par retrait, aucune pour les refus");

    // Compte désactivé : rien n'est retiré.
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid")
        .bind(other.as_uuid().to_string())
        .execute(&mut *owner(&pool).await?)
        .await?;
    assert_eq!(remove(&pool, other, 3).await?, Removal::NotFound, "compte désactivé");
    Ok(())
}

/// Session « recovery » : après l'ajout de la nouvelle passkey, toutes les autres peuvent être retirées d'un coup.
#[tokio::test]
async fn ac_p0_t8b_remove_other_passkeys_keeps_new() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "a@example.org", &[1, 2, 3]).await?;
    let other = agent(&pool, "b@example.org", &[4]).await?;
    let mut conn = app_rw(&pool).await?;
    let mut tx = conn.begin().await?;
    let removed = passkeys::remove_others(&mut tx, id, &[3; 16], Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    assert_eq!(removed, 2);
    let left: Vec<Vec<u8>> = sqlx::query_scalar("SELECT credential_id FROM agent_passkeys ORDER BY credential_id")
        .fetch_all(&mut *owner(&pool).await?)
        .await?;
    assert_eq!(left, vec![vec![3; 16], vec![4; 16]], "la nouvelle passkey et celles des autres agents restent");
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'agent.passkey.removed'").await?, 1);
    assert_eq!(
        count(&pool, "SELECT count(*) FROM outbox WHERE payload->>'template' = 'agent_passkey_removed'").await?,
        1
    );

    // Une passkey à garder qui n'est pas la sienne : rien n'est retiré.
    let mut tx = conn.begin().await?;
    assert_eq!(passkeys::remove_others(&mut tx, other, &[3; 16], Timestamp::from_unix_micros(NOW)?).await?, 0);
    tx.commit().await?;
    assert_eq!(count(&pool, "SELECT count(*) FROM agent_passkeys").await?, 2);
    Ok(())
}

/// Deux retraits en même temps des deux dernières passkeys : le second attend le premier, puis garde la dernière.
#[tokio::test]
async fn ac_p0_t8b_concurrent_passkey_removals_keep_one() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "a@example.org", &[1, 2]).await?;
    let mut first = app_rw(&pool).await?;
    let mut tx = first.begin().await?;
    assert_eq!(passkeys::remove(&mut tx, id, &[1; 16], Timestamp::from_unix_micros(NOW)?).await?, Removal::Removed);
    let commit = async {
        testkit::db::wait_for_locks(&pool, 1).await?;
        tx.commit().await?;
        R::Ok(())
    };
    let (second, committed) = tokio::join!(remove(&pool, id, 2), commit);
    committed?;
    assert_eq!(second?, Removal::Last);
    assert_eq!(count(&pool, "SELECT count(*) FROM agent_passkeys").await?, 1);
    Ok(())
}
