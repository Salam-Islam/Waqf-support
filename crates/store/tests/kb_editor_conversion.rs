//! P5-T14d1b (AC-RBAC-2-3, ADR 0020) : la migration 0050 convertit chaque compte `kb_editor` actif en agent avec les
//! quatre droits en plus de l'ancien rôle (modifier et mettre en ligne le bot, modifier et publier le centre d'aide),
//! sans auteur ni date de fin : la personne garde exactement ce qu'elle pouvait faire. Un compte désactivé devient agent
//! sans droit en plus. La migration se rejoue sans effet de plus.

use domain::rights::{Access, Extras, active_extras};
use domain::{AgentId, Role, Timestamp};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const EDITOR: &str = "0190a8f0-0000-7000-8000-00000000000a";
const RETIRED: &str = "0190a8f0-0000-7000-8000-00000000000b";
const CONVERSION: &str = include_str!("../migrations/0050_kb_editor_conversion.sql");

#[tokio::test]
async fn ac_p5_t14_kb_editor_converted() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    // État d'avant la migration : la contrainte qu'elle pose est levée le temps de créer les anciens comptes.
    sqlx::raw_sql(
        "ALTER TABLE agents DROP CONSTRAINT agents_no_kb_editor;
         ALTER TABLE agent_invitations DROP CONSTRAINT agent_invitations_no_kb_editor;
         INSERT INTO agents (id, email, display_name, role, disabled_at) VALUES
           ('0190a8f0-0000-7000-8000-00000000000a', 'editor@example.org', 'Rédactrice', 'kb_editor', NULL),
           ('0190a8f0-0000-7000-8000-00000000000b', 'retired@example.org', 'Ancien', 'kb_editor', now());
         INSERT INTO agent_invitations (token_hash, email, role, created_by, expires_at) VALUES
           (sha256('open'), 'new@example.org', 'kb_editor', '0190a8f0-0000-7000-8000-00000000000a',
            now() + interval '1 day');
         -- Historique : une invitation utilisée garde son rôle, et la migration passe avec elle.
         INSERT INTO agent_invitations (token_hash, email, role, created_by, expires_at, used_at) VALUES
           (sha256('used'), 'old@example.org', 'kb_editor', '0190a8f0-0000-7000-8000-00000000000a',
            now() + interval '1 day', now())",
    )
    .execute(&pool)
    .await?;
    let before = Access::new(Role::KbEditor, Extras::EMPTY, domain::role_rights::RoleRights::STARTING)?;
    sqlx::raw_sql(CONVERSION).execute(&pool).await?;
    sqlx::raw_sql(CONVERSION).execute(&pool).await?;
    let roles: Vec<String> = sqlx::query_scalar("SELECT role::text FROM agents ORDER BY id").fetch_all(&pool).await?;
    assert_eq!(roles, ["agent", "agent"]);
    let rows: Vec<(String, Option<String>, bool)> = sqlx::query_as(
        "SELECT grant_name::text, granted_by::text, ends_at IS NULL FROM agent_grants WHERE agent_id = $1::uuid ORDER BY 1",
    )
    .bind(EDITOR)
    .fetch_all(&pool)
    .await?;
    let expected = ["bot_edit", "bot_publish", "kb_edit", "kb_publish"].map(|name| (name.to_owned(), None, true));
    assert_eq!(rows, expected);
    let mut conn = pool.acquire().await?;
    let now = Timestamp::from_unix_micros(1_796_000_000_000_000)?;
    let grants = store::agents::grants(&mut conn, AgentId::parse(EDITOR)?).await?;
    let after = Access::new(Role::Agent, active_extras(&grants, now), domain::role_rights::RoleRights::STARTING)?;
    assert!(domain::rights::Right::ALL.iter().all(|r| after.allows(*r) == before.allows(*r)));
    assert!(store::agents::grants(&mut conn, AgentId::parse(RETIRED)?).await?.is_empty());
    // L'invitation ouverte devient une invitation d'agent ; le rôle ne se donne plus, ni en compte ni en invitation.
    let invited: Vec<String> =
        sqlx::query_scalar("SELECT role::text FROM agent_invitations ORDER BY used_at NULLS FIRST")
            .fetch_all(&pool)
            .await?;
    assert_eq!(invited, ["agent", "kb_editor"]);
    for sql in [
        "UPDATE agents SET role = 'kb_editor' WHERE id = '0190a8f0-0000-7000-8000-00000000000a'",
        "UPDATE agent_invitations SET role = 'kb_editor' WHERE used_at IS NULL",
        "INSERT INTO agent_invitations (token_hash, email, role, created_by, expires_at)
         VALUES (sha256('x'), 'x@example.org', 'kb_editor', '0190a8f0-0000-7000-8000-00000000000a', now() + interval '1 day')",
        "INSERT INTO agents (email, display_name, role) VALUES ('y@example.org', 'Y', 'kb_editor')",
    ] {
        let refused = sqlx::query(sql).execute(&pool).await.err().and_then(|e| e.into_database_error());
        assert_eq!(refused.and_then(|e| e.code().map(|c| c.into_owned())).as_deref(), Some("23514"), "{sql}");
    }
    Ok(())
}
