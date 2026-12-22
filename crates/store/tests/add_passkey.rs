//! P0-T8b3b2 : ajout d'une passkey à son propre compte (SPEC F-AUTH-3), sous le rôle de l'application. Au plus
//! `limits::PASSKEYS_PER_AGENT_MAX` passkeys ; alerte par email (outbox) et audit ; une session « recovery » est
//! ensuite remplacée par une session complète neuve (rotation).

use std::error::Error;

use domain::{AgentId, Timestamp, limits};
use sqlx::pool::PoolConnection;
use sqlx::{Connection, PgPool, Postgres};
use store::passkeys::{self, PasskeyCap};
use store::sessions::{self, SessionHash, SessionKind};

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

async fn agent(pool: &PgPool) -> R<AgentId> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'Aïcha', 'agent') RETURNING id::text",
    )
    .fetch_one(&mut *owner(pool).await?)
    .await?;
    Ok(AgentId::parse(&id)?)
}

async fn add(pool: &PgPool, agent: AgentId, n: u8) -> R<bool> {
    let mut conn = app_rw(pool).await?;
    let mut tx = conn.begin().await?;
    let added =
        passkeys::add(&mut tx, agent, &[n; 16], "{}", Timestamp::from_unix_micros(NOW)?, PasskeyCap::Enforced).await?;
    tx.commit().await?;
    Ok(added)
}

#[tokio::test]
async fn ac_p0_t8b_add_passkey_bounded_audited_and_notified() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool).await?;
    let max = u8::try_from(limits::PASSKEYS_PER_AGENT_MAX)?;
    for n in 0..max {
        assert!(add(&pool, id, n).await?, "passkey {n}");
    }
    assert!(!add(&pool, id, max).await?, "au-delà du maximum : refus");
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM agent_passkeys").fetch_one(&mut *owner(&pool).await?).await?;
    assert_eq!(count, i64::from(max));

    let (actor, action, details): (String, String, String) =
        sqlx::query_as("SELECT actor_id::text, action, details::text FROM audit.audit_log ORDER BY seq DESC LIMIT 1")
            .fetch_one(&mut *owner(&pool).await?)
            .await?;
    assert_eq!((actor, action.as_str(), details.as_str()), (id.as_uuid().to_string(), "agent.passkey.added", "{}"));
    let alerts: Vec<String> = sqlx::query_scalar("SELECT payload::text FROM outbox WHERE kind = 'notify_agent'")
        .fetch_all(&mut *owner(&pool).await?)
        .await?;
    assert_eq!(alerts.len(), limits::PASSKEYS_PER_AGENT_MAX, "une alerte par ajout, aucune pour le refus");
    assert!(
        alerts.iter().all(|p| *p
            == format!(r#"{{"about": "{0}", "agent_id": "{0}", "template": "agent_passkey_added"}}"#, id.as_uuid()))
    );

    // Compte désactivé : rien n'est ajouté.
    sqlx::query("UPDATE agents SET disabled_at = now()").execute(&mut *owner(&pool).await?).await?;
    sqlx::query("DELETE FROM agent_passkeys").execute(&mut *owner(&pool).await?).await?;
    assert!(!add(&pool, id, 1).await?, "compte désactivé");
    Ok(())
}

/// Demande de l'architecte : après l'ajout, la session « recovery » est révoquée et une session complète neuve créée.
#[tokio::test]
async fn ac_p0_t8b_add_passkey_rotates_recovery_session() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool).await?;
    let now = Timestamp::from_unix_micros(NOW)?;
    let (recovery, full) = (SessionHash::of_token(&[1; 32]), SessionHash::of_token(&[2; 32]));
    sqlx::query(
        "INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind)
         VALUES (sha256($1), $2::uuid, to_timestamp(0) + ($3 / 1000000) * interval '1 second',
                 to_timestamp(0) + ($3 / 1000000) * interval '1 second',
                 to_timestamp(0) + ($3 / 1000000) * interval '1 second' + interval '15 minutes', 'recovery')",
    )
    .bind([1u8; 32].as_slice())
    .bind(id.as_uuid().to_string())
    .bind(NOW)
    .execute(&mut *owner(&pool).await?)
    .await?;
    let mut conn = app_rw(&pool).await?;
    let mut tx = conn.begin().await?;
    assert!(sessions::upgrade_recovery(&mut tx, &recovery, &full, id, now).await?);
    tx.commit().await?;
    let later = Timestamp::from_unix_micros(NOW + 1)?;
    assert!(sessions::find(&mut conn, &recovery, later).await?.is_none(), "session recovery révoquée");
    let found = sessions::find(&mut conn, &full, later).await?.ok_or("session complète absente")?;
    assert_eq!((found.agent, found.kind), (id, SessionKind::Full));

    // Une session complète, ou celle d'un autre agent, ne s'« améliore » pas.
    let mut tx = conn.begin().await?;
    assert!(!sessions::upgrade_recovery(&mut tx, &full, &SessionHash::of_token(&[3; 32]), id, later).await?);
    tx.commit().await?;
    let open: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions WHERE revoked_at IS NULL")
        .fetch_one(&mut *owner(&pool).await?)
        .await?;
    assert_eq!(open, 1);
    Ok(())
}

/// Audit du 9 déc. 2026 (G5) : pendant la récupération, le voleur d'une passkey a pu rouvrir une session complète.
/// L'ajout d'une passkey depuis la session « recovery » ferme toutes les autres sessions du compte, pas celles des autres.
#[tokio::test]
async fn ac_p0_t8b_recovery_upgrade_revokes_other_sessions() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool).await?;
    let other: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('b@example.org', 'Bilal', 'agent') RETURNING id::text",
    )
    .fetch_one(&mut *owner(&pool).await?)
    .await?;
    for (token, agent, kind) in
        [(1u8, id.as_uuid().to_string(), "recovery"), (7, id.as_uuid().to_string(), "full"), (8, other, "full")]
    {
        sqlx::query(
            "INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind)
             VALUES (sha256($1), $2::uuid, to_timestamp($3 / 1000000), to_timestamp($3 / 1000000),
                     to_timestamp($3 / 1000000) + interval '15 minutes', $4)",
        )
        .bind([token; 32].as_slice())
        .bind(agent)
        .bind(NOW)
        .bind(kind)
        .execute(&mut *owner(&pool).await?)
        .await?;
    }
    let now = Timestamp::from_unix_micros(NOW)?;
    let mut conn = app_rw(&pool).await?;
    let mut tx = conn.begin().await?;
    assert!(
        sessions::upgrade_recovery(
            &mut tx,
            &SessionHash::of_token(&[1; 32]),
            &SessionHash::of_token(&[2; 32]),
            id,
            now
        )
        .await?
    );
    tx.commit().await?;
    let later = Timestamp::from_unix_micros(NOW + 1)?;
    assert!(
        sessions::find(&mut conn, &SessionHash::of_token(&[7; 32]), later).await?.is_none(),
        "session du voleur fermée"
    );
    assert!(
        sessions::find(&mut conn, &SessionHash::of_token(&[2; 32]), later).await?.is_some(),
        "nouvelle session ouverte"
    );
    assert!(sessions::find(&mut conn, &SessionHash::of_token(&[8; 32]), later).await?.is_some(), "autre agent intact");
    Ok(())
}

/// Audit du 9 déc. 2026 (relecture du lot 3) : en récupération, la nouvelle passkey remplace les autres ; le plafond
/// ne la refuse pas avant leur retrait (un voleur qui remplit le compte ne bloque pas la récupération).
#[tokio::test]
async fn ac_p0_t8b_add_passkey_replacing_others_ignores_cap() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool).await?;
    let max = u8::try_from(limits::PASSKEYS_PER_AGENT_MAX)?;
    for n in 0..max {
        assert!(add(&pool, id, n).await?, "passkey {n}");
    }
    let mut conn = app_rw(&pool).await?;
    let mut tx = conn.begin().await?;
    let now = Timestamp::from_unix_micros(NOW)?;
    assert!(passkeys::add(&mut tx, id, &[max; 16], "{}", now, PasskeyCap::ReplacingOthers).await?);
    assert_eq!(passkeys::remove_others(&mut tx, id, &[max; 16], now).await?, u64::from(max));
    tx.commit().await?;
    let left: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT credential_id FROM agent_passkeys").fetch_all(&mut *owner(&pool).await?).await?;
    assert_eq!(left, vec![vec![max; 16]]);
    Ok(())
}
