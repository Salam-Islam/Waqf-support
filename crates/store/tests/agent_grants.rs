//! P5-T14b : rôle Propriétaire et droits en plus en base (ADR 0020, SPEC §0, DATA_MODEL `agent_grants`).

mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role};
use domain::authz::AccountState;
use domain::rights::{Access, Extra, Right, active_extras};
use domain::{AgentId, Role, Timestamp};
use sqlx::PgPool;
use store::agents;

type R<T> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const ADMIN: &str = "0190a8f0-0000-7000-8000-00000000000b";

async fn seed(pool: &PgPool) -> sqlx::Result<()> {
    sqlx::raw_sql(
        "INSERT INTO agents (id, email, display_name, role) VALUES
           ('0190a8f0-0000-7000-8000-00000000000a', 'agent@example.org', 'Agent', 'agent'),
           ('0190a8f0-0000-7000-8000-00000000000b', 'admin@example.org', 'Admin', 'admin')",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Les droits relus en base donnent, par `domain::rights`, les droits attendus ; un droit échu ne compte plus.
#[tokio::test]
async fn ac_p5_t14_grants_read_back() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let mut conn = pool.acquire().await?;
    let inserted = as_role(
        &mut conn,
        "app_rw",
        "INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at, ends_at) VALUES
           ('0190a8f0-0000-7000-8000-00000000000a', 'bot_edit', '0190a8f0-0000-7000-8000-00000000000b',
            '2026-12-01T00:00:00Z', NULL),
           ('0190a8f0-0000-7000-8000-00000000000a', 'bot_publish', '0190a8f0-0000-7000-8000-00000000000b',
            '2026-12-01T00:00:00Z', '2026-12-02T00:00:00Z')",
    )
    .await?;
    assert_eq!(inserted, None);
    let grants = agents::grants(&mut conn, AgentId::parse(AGENT)?).await?;
    let names: Vec<Extra> = grants.iter().map(|g| g.extra()).collect();
    assert_eq!(names, [Extra::EditBot, Extra::PublishBot]);
    let end = Timestamp::from_unix_micros(1_796_169_600_000_000)?; // 2026-12-02T00:00:00Z
    assert_eq!(grants.get(1).and_then(|g| g.ends_at()), Some(end));
    let before = Access::new(
        Role::Agent,
        active_extras(&grants, Timestamp::from_unix_micros(1_796_169_599_000_000)?),
        domain::role_rights::RoleRights::STARTING,
    )?;
    assert!(before.allows(Right::PublishBot));
    let after = Access::new(Role::Agent, active_extras(&grants, end), domain::role_rights::RoleRights::STARTING)?;
    assert!(after.allows(Right::EditBot) && !after.allows(Right::PublishBot));
    assert!(agents::grants(&mut conn, AgentId::parse(ADMIN)?).await?.is_empty());
    Ok(())
}

/// La base refuse un droit qu'on se donne, une date de fin sur un autre droit, et une durée hors de 1 à 90 jours.
#[tokio::test]
async fn ac_p5_t14_grants_schema_constraints() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let mut conn = pool.acquire().await?;
    let refused: [&'static str; 5] = [
        "INSERT INTO agent_grants VALUES ('0190a8f0-0000-7000-8000-00000000000a', 'bot_resume',
           NULL, '2026-12-01T00:00:00Z', NULL)",
        "INSERT INTO agent_grants VALUES ('0190a8f0-0000-7000-8000-00000000000a', 'bot_edit',
           '0190a8f0-0000-7000-8000-00000000000a', '2026-12-01T00:00:00Z', NULL)",
        "INSERT INTO agent_grants VALUES ('0190a8f0-0000-7000-8000-00000000000a', 'bot_edit',
           '0190a8f0-0000-7000-8000-00000000000b', '2026-12-01T00:00:00Z', '2026-12-05T00:00:00Z')",
        "INSERT INTO agent_grants VALUES ('0190a8f0-0000-7000-8000-00000000000a', 'bot_publish',
           '0190a8f0-0000-7000-8000-00000000000b', '2026-12-01T00:00:00Z', '2026-12-01T23:59:59Z')",
        "INSERT INTO agent_grants VALUES ('0190a8f0-0000-7000-8000-00000000000a', 'bot_resume',
           '0190a8f0-0000-7000-8000-00000000000b', '2026-12-01T00:00:00Z', '2027-03-01T00:00:01Z')",
    ];
    for sql in refused {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?.as_deref(), Some(CHECK_VIOLATION), "{sql}");
    }
    // Bornes exactes : 24 heures et 2 160 heures (90 jours) écoulées.
    let accepted = "INSERT INTO agent_grants VALUES
        ('0190a8f0-0000-7000-8000-00000000000a', 'bot_publish', '0190a8f0-0000-7000-8000-00000000000b',
         '2026-12-01T00:00:00Z', '2026-12-02T00:00:00Z'),
        ('0190a8f0-0000-7000-8000-00000000000a', 'bot_resume', '0190a8f0-0000-7000-8000-00000000000b',
         '2026-12-01T00:00:00Z', '2027-03-01T00:00:00Z')";
    assert_eq!(as_role(&mut conn, "app_rw", accepted).await?, None);
    let converted = "INSERT INTO agent_grants VALUES
        ('0190a8f0-0000-7000-8000-00000000000a', 'kb_edit', NULL, '2026-12-01T00:00:00Z', NULL)";
    assert_eq!(as_role(&mut conn, "app_rw", converted).await?, None);
    // Un droit se donne ou se retire, il ne se modifie pas (ni prolongé en place, ni changé de nature).
    let update = "UPDATE agent_grants SET ends_at = NULL";
    assert_eq!(as_role(&mut conn, "app_rw", update).await?.as_deref(), Some(INSUFFICIENT_PRIVILEGE));
    Ok(())
}

/// G9 : une invitation au rôle propriétaire n'existe que sans créateur (commande du serveur), jamais créée par un compte.
#[tokio::test]
async fn ac_p5_t14_owner_invitation_only_without_creator() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let mut conn = pool.acquire().await?;
    let by_account = "INSERT INTO agent_invitations (token_hash, email, role, created_by, expires_at)
        VALUES (decode(repeat('ab', 32), 'hex'), 'x@example.org', 'owner', '0190a8f0-0000-7000-8000-00000000000b', now())";
    assert_eq!(as_role(&mut conn, "app_rw", by_account).await?.as_deref(), Some(CHECK_VIOLATION));
    let by_server = "INSERT INTO agent_invitations (token_hash, email, role, created_by, expires_at)
        VALUES (decode(repeat('cd', 32), 'hex'), 'x@example.org', 'owner', NULL, now())";
    assert_eq!(as_role(&mut conn, "app_rw", by_server).await?, None);
    let agent_by_server = "INSERT INTO agent_invitations (token_hash, email, role, created_by, expires_at)
        VALUES (decode(repeat('ef', 32), 'hex'), 'x@example.org', 'agent', NULL, now())";
    assert_eq!(as_role(&mut conn, "app_rw", agent_by_server).await?.as_deref(), Some(CHECK_VIOLATION));
    Ok(())
}

/// Un propriétaire est lu en base comme tel et traite les conversations : il est assignable et nommable dans le filtre.
#[tokio::test]
async fn ac_p5_t14_owner_read_and_assignable() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::query("UPDATE agents SET role = 'owner' WHERE id = $1::uuid").bind(ADMIN).execute(&pool).await?;
    let mut conn = pool.acquire().await?;
    let owner = AgentId::parse(ADMIN)?;
    assert_eq!(agents::account(&mut conn, owner).await?, Some((Role::Owner, AccountState::Active)));
    let names: Vec<String> = agents::assignable(&mut conn).await?.into_iter().map(|a| a.display_name).collect();
    assert_eq!(names, ["Admin", "Agent"]);
    assert_eq!(agents::assignee_name(&mut conn, owner).await?.as_deref(), Some("Admin"));
    Ok(())
}
