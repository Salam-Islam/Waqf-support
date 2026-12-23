//! P0-T8b2a : passkeys lues pour la connexion et mises à jour après usage, sous le rôle de l'application.
//! Migration 0008 : `app_rw` ne modifie que `passkey_json` (compteur de signatures) et `last_used_at`.

use std::error::Error;

use domain::{AgentId, EmailAddress, Timestamp, limits};
use sqlx::pool::PoolConnection;
use sqlx::{Connection, PgPool, Postgres};
use store::passkeys;

type R<T> = Result<T, Box<dyn Error>>;

/// 2026-11-30T00:00:00Z, en microsecondes.
const NOW: i64 = 1_796_000_000_000_000;

async fn app_rw(pool: &PgPool) -> R<PoolConnection<Postgres>> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SELECT set_config('role', 'app_rw', false)").execute(&mut *conn).await?;
    Ok(conn)
}

async fn agent(pool: &PgPool, email: &str, passkeys: &[u8]) -> R<AgentId> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, 'Aïcha', 'agent') RETURNING id::text",
    )
    .bind(email)
    .fetch_one(pool)
    .await?;
    for n in passkeys {
        sqlx::query(
            "INSERT INTO agent_passkeys (credential_id, agent_id, passkey_json, label)
             VALUES ($1, $2::uuid, jsonb_build_object('n', $3::int), 'Passkey')",
        )
        .bind([*n; 16].as_slice())
        .bind(&id)
        .bind(i32::from(*n))
        .execute(pool)
        .await?;
    }
    Ok(AgentId::parse(&id)?)
}

fn email(text: &str) -> R<EmailAddress> {
    Ok(EmailAddress::parse(text)?)
}

#[tokio::test]
async fn ac_p0_t8b_login_passkeys_of_active_agent_only() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "aicha@example.org", &[1, 2]).await?;
    let disabled = agent(&pool, "parti@example.org", &[3]).await?;
    agent(&pool, "sans-passkey@example.org", &[]).await?;
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid")
        .bind(disabled.as_uuid().to_string())
        .execute(&pool)
        .await?;
    let mut conn = app_rw(&pool).await?;

    let account =
        passkeys::for_login(&mut conn, &email("Aicha@Example.org")?).await?.ok_or("agent actif introuvable")?;
    assert_eq!(account.agent, id, "adresse comparée sans tenir compte de la casse");
    assert_eq!(account.passkeys, vec![r#"{"n": 1}"#.to_owned(), r#"{"n": 2}"#.to_owned()]);
    for absent in ["parti@example.org", "sans-passkey@example.org", "inconnu@example.org"] {
        assert!(passkeys::for_login(&mut conn, &email(absent)?).await?.is_none(), "{absent}");
    }

    // Adresse enregistrée à la main avec une majuscule : le compte se connecte quand même (06-X1).
    let capital = agent(&pool, "Majuscule@example.org", &[4]).await?;
    let account = passkeys::for_login(&mut conn, &email("majuscule@example.org")?).await?.ok_or("majuscule")?;
    assert_eq!(account.agent, capital);

    // Jamais plus de `PASSKEYS_PER_AGENT_MAX` passkeys lues.
    let many: Vec<u8> = (10..).take(limits::PASSKEYS_PER_AGENT_MAX + 1).collect();
    agent(&pool, "beaucoup@example.org", &many).await?;
    let account = passkeys::for_login(&mut conn, &email("beaucoup@example.org")?).await?.ok_or("agent introuvable")?;
    assert_eq!(account.passkeys.len(), limits::PASSKEYS_PER_AGENT_MAX);
    Ok(())
}

#[tokio::test]
async fn ac_p0_t8b_passkey_use_recorded() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "aicha@example.org", &[1]).await?;
    let other = agent(&pool, "autre@example.org", &[2]).await?;
    let mut conn = app_rw(&pool).await?;
    let now = Timestamp::from_unix_micros(NOW)?;

    let mut tx = conn.begin().await?;
    assert!(passkeys::record_use(&mut tx, id, &[1; 16], Some(r#"{"n": 1, "counter": 7}"#), now).await?);
    assert!(!passkeys::record_use(&mut tx, other, &[1; 16], None, now).await?, "passkey d'un autre agent : rien");
    tx.commit().await?;
    let (json, used): (String, i64) = sqlx::query_as(
        "SELECT passkey_json::text, (extract(epoch FROM last_used_at) * 1000000)::bigint
         FROM agent_passkeys WHERE credential_id = $1",
    )
    .bind([1u8; 16].as_slice())
    .fetch_one(&mut *conn)
    .await?;
    assert_eq!((json.as_str(), used), (r#"{"n": 1, "counter": 7}"#, NOW));

    // Migration 0008 : ni l'agent, ni l'identifiant, ni le nom d'une passkey ne changent sous `app_rw`.
    for update in [
        "UPDATE agent_passkeys SET agent_id = agent_id",
        "UPDATE agent_passkeys SET credential_id = credential_id",
        "UPDATE agent_passkeys SET label = 'x'",
        "UPDATE agent_passkeys SET created_at = now()",
    ] {
        assert!(sqlx::query(update).execute(&mut *conn).await.is_err(), "{update} : refusé à app_rw");
    }
    Ok(())
}
