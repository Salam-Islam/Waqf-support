//! P5-T14b2 : un propriétaire n'est nommé ou retiré que par une commande du serveur (G9, ADR 0020, SPEC F-RBAC-4).

use domain::{AgentId, EmailAddress, Timestamp};
use sqlx::PgPool;
use store::owners::{self, OwnerError};

type R<T> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const ADMIN: &str = "0190a8f0-0000-7000-8000-00000000000b";
const OWNER: &str = "0190a8f0-0000-7000-8000-00000000000c";

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(1_796_000_000_000_000)?)
}

fn email(local: &str) -> R<EmailAddress> {
    Ok(EmailAddress::parse(&format!("{local}@example.org"))?)
}

/// Un agent avec deux droits en plus, un admin, un propriétaire, un admin désactivé.
async fn seed(pool: &PgPool) -> R<()> {
    sqlx::raw_sql(
        "INSERT INTO agents (id, email, display_name, role, disabled_at) VALUES
           ('0190a8f0-0000-7000-8000-00000000000a', 'agent@example.org', 'Agent', 'agent', NULL),
           ('0190a8f0-0000-7000-8000-00000000000b', 'admin@example.org', 'Admin', 'admin', NULL),
           ('0190a8f0-0000-7000-8000-00000000000c', 'owner@example.org', 'Owner', 'owner', NULL),
           ('0190a8f0-0000-7000-8000-00000000000d', 'off@example.org', 'Off', 'admin', now());
         INSERT INTO agent_grants VALUES
           ('0190a8f0-0000-7000-8000-00000000000a', 'bot_edit', '0190a8f0-0000-7000-8000-00000000000b', now(), NULL),
           ('0190a8f0-0000-7000-8000-00000000000a', 'tag_catalog', '0190a8f0-0000-7000-8000-00000000000b', now(), NULL);",
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn role(pool: &PgPool, id: &str) -> R<String> {
    Ok(sqlx::query_scalar("SELECT role::text FROM agents WHERE id = $1::uuid").bind(id).fetch_one(pool).await?)
}

/// Destinataires des annonces (outbox `notify_agent`) pour un modèle.
async fn notified(pool: &PgPool, template: &str) -> R<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT payload->>'agent_id' FROM outbox WHERE kind = 'notify_agent' AND payload->>'template' = $1 ORDER BY 1",
    )
    .bind(template)
    .fetch_all(pool)
    .await?)
}

#[tokio::test]
async fn ac_p5_t14_owner_only_by_server_command() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let mut conn = pool.acquire().await?;
    assert_eq!(owners::name(&mut conn, &email("agent")?, now()?).await?, AgentId::parse(AGENT)?);
    assert_eq!(role(&pool, AGENT).await?, "owner");
    // Un propriétaire n'a pas de droit en plus : ils sont retirés dans la même transaction.
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_grants").fetch_one(&pool).await?;
    assert_eq!(left, 0);
    let audit: (String, Option<String>, String, String) = sqlx::query_as(
        "SELECT actor_kind, actor_id::text, action, details::text FROM audit.audit_log WHERE action LIKE 'agent.owner.%'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(audit, ("system".into(), None, "agent.owner.named".into(), r#"{"from": "agent"}"#.into()));
    // G5 : la personne, chaque administrateur et chaque propriétaire actifs (pas le compte désactivé).
    assert_eq!(notified(&pool, "owner_named").await?, [AGENT, ADMIN, OWNER]);
    // Refus, sans rien écrire.
    assert!(matches!(owners::name(&mut conn, &email("agent")?, now()?).await, Err(OwnerError::AlreadyOwner)));
    assert!(matches!(owners::name(&mut conn, &email("nobody")?, now()?).await, Err(OwnerError::NoAccount)));
    assert!(matches!(owners::name(&mut conn, &email("off")?, now()?).await, Err(OwnerError::Disabled)));
    let lines: i64 = sqlx::query_scalar("SELECT count(*) FROM audit.audit_log WHERE action LIKE 'agent.owner.%'")
        .fetch_one(&pool)
        .await?;
    assert_eq!(lines, 1);
    // Une adresse enregistrée avec une majuscule est trouvée aussi (06-X1).
    sqlx::query("UPDATE agents SET email = 'Admin@Example.org' WHERE id = $1::uuid").bind(ADMIN).execute(&pool).await?;
    assert_eq!(owners::name(&mut conn, &email("admin")?, now()?).await?, AgentId::parse(ADMIN)?);
    assert_eq!(owners::remove(&mut conn, &email("admin")?, now()?).await?, AgentId::parse(ADMIN)?);
    Ok(())
}

#[tokio::test]
async fn ac_p5_t14_last_owner_kept() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let mut conn = pool.acquire().await?;
    assert!(matches!(owners::remove(&mut conn, &email("owner")?, now()?).await, Err(OwnerError::LastOwner)));
    assert_eq!(role(&pool, OWNER).await?, "owner");
    assert!(matches!(owners::remove(&mut conn, &email("admin")?, now()?).await, Err(OwnerError::NotOwner)));
    owners::name(&mut conn, &email("admin")?, now()?).await?;
    assert_eq!(owners::remove(&mut conn, &email("owner")?, now()?).await?, AgentId::parse(OWNER)?);
    // Retiré, le propriétaire redevient administrateur ; l'annonce va aussi à lui.
    assert_eq!(role(&pool, OWNER).await?, "admin");
    assert_eq!(notified(&pool, "owner_removed").await?, [ADMIN, OWNER]);
    let action: String = sqlx::query_scalar("SELECT action FROM audit.audit_log WHERE action = 'agent.owner.removed'")
        .fetch_one(&pool)
        .await?;
    assert_eq!(action, "agent.owner.removed");
    Ok(())
}

/// Deux retraits simultanés des deux derniers propriétaires : un seul passe, il en reste toujours un.
#[tokio::test]
async fn ac_p5_t14_concurrent_removals_keep_one_owner() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    owners::name(&mut *pool.acquire().await?, &email("admin")?, now()?).await?;
    let (mut a, mut b) = (pool.acquire().await?, pool.acquire().await?);
    let (owner, admin, at) = (email("owner")?, email("admin")?, now()?);
    let (first, second) = tokio::join!(owners::remove(&mut a, &owner, at), owners::remove(&mut b, &admin, at));
    assert_eq!(usize::from(first.is_ok()) + usize::from(second.is_ok()), 1, "{first:?} {second:?}");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM agents WHERE role = 'owner'").fetch_one(&pool).await?;
    assert_eq!(left, 1);
    Ok(())
}

/// Un propriétaire désactivé ne compte pas ; il peut être retiré (sinon il redeviendrait propriétaire à sa réactivation).
#[tokio::test]
async fn ac_p5_t14_disabled_owner_not_counted() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::query("UPDATE agents SET role = 'owner' WHERE email = 'off@example.org'").execute(&pool).await?;
    let mut conn = pool.acquire().await?;
    assert!(matches!(owners::remove(&mut conn, &email("owner")?, now()?).await, Err(OwnerError::LastOwner)));
    assert_eq!(role(&pool, OWNER).await?, "owner");
    owners::remove(&mut conn, &email("off")?, now()?).await?;
    let off: String =
        sqlx::query_scalar("SELECT role::text FROM agents WHERE email = 'off@example.org'").fetch_one(&pool).await?;
    assert_eq!(off, "admin");
    assert_eq!(role(&pool, OWNER).await?, "owner");
    Ok(())
}

/// Une erreur de la base garde son code SQLSTATE (sans message ni valeur) : ici une transaction en lecture seule.
#[tokio::test]
async fn ac_p5_t14_owner_database_error_keeps_code() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET default_transaction_read_only = on").execute(&mut *conn).await?;
    let refused = owners::name(&mut conn, &email("agent")?, now()?).await;
    assert!(matches!(&refused, Err(OwnerError::Database { code: Some(code) }) if code == "25006"), "{refused:?}");
    assert_eq!(role(&pool, AGENT).await?, "agent");
    Ok(())
}

/// Relecture de l'audit du 22 déc. 2026 : le retrait prend tous ses comptes dans l'ordre des identifiants, celui de
/// l'adresse compris (désactivé, il n'est pas parmi les propriétaires actifs), comme les gestes de l'écran Équipe.
#[tokio::test]
async fn ac_p5_t14_owner_removal_locks_accounts_in_order() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::query("UPDATE agents SET role = 'owner', disabled_at = now() WHERE id = $1::uuid")
        .bind(AGENT)
        .execute(&pool)
        .await?;
    let mut gesture = pool.begin().await?;
    let lock = "SELECT 1 FROM agents WHERE id = $1::uuid FOR UPDATE";
    sqlx::query(lock).bind(AGENT).execute(&mut *gesture).await?;
    let (agent, at) = (email("agent")?, now()?);
    let mut conn = pool.acquire().await?;
    let then = async {
        let waiting = "SELECT 1 FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'";
        while sqlx::query(waiting).fetch_optional(&pool).await?.is_none() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        sqlx::query("SET LOCAL lock_timeout = '3s'").execute(&mut *gesture).await?;
        sqlx::query(lock).bind(OWNER).execute(&mut *gesture).await?;
        gesture.commit().await
    };
    let limit = std::time::Duration::from_secs(20);
    let (removed, then) = tokio::join!(owners::remove(&mut conn, &agent, at), tokio::time::timeout(limit, then));
    then??;
    assert_eq!(removed?, AgentId::parse(AGENT)?);
    assert_eq!(role(&pool, AGENT).await?, "admin");
    Ok(())
}

/// Nommer un propriétaire ne retire que ses droits en plus : ceux d'un collègue restent.
#[tokio::test]
async fn ac_p5_t14_owner_named_keeps_colleagues_grants() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let colleague: String = sqlx::query_scalar(
        "WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('b@example.org', 'Bilal', 'agent') RETURNING id)
         INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at)
         SELECT id, 'bot_edit', $1::uuid, now() FROM a RETURNING agent_id::text",
    )
    .bind(ADMIN)
    .fetch_one(&pool)
    .await?;
    owners::name(&mut *pool.acquire().await?, &email("agent")?, now()?).await?;
    let left: Vec<String> = sqlx::query_scalar("SELECT agent_id::text FROM agent_grants").fetch_all(&pool).await?;
    assert_eq!(left, [colleague]);
    Ok(())
}
