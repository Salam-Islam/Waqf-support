//! P0-T8a1 : invitation d'un agent, à usage unique et valable 48 h (SPEC F-AUTH-2, AC-AUTH-2) ; P0-T8c : invitation du premier admin.
//! Les opérations tournent sous le rôle `app_rw`, celui de l'application : on vérifie aussi que ses droits suffisent.

use std::error::Error;

use domain::{AgentId, DisplayName, EmailAddress, Role, Timestamp, limits};
use sqlx::pool::PoolConnection;
use sqlx::{Connection, PgConnection, PgPool, Postgres};
use store::agents;
use store::invitations::{self, AcceptedInvitation, InvitationError, TokenHash};

type R<T> = Result<T, Box<dyn Error>>;

/// 2026-11-30T00:00:00Z, en microsecondes.
const NOW: i64 = 1_796_000_000_000_000;

fn at(micros: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(micros)?)
}

fn invitee() -> R<EmailAddress> {
    Ok(EmailAddress::parse("invitee@example.org")?)
}

/// Connexion sous le rôle de l'application.
async fn app_rw(pool: &PgPool) -> R<PoolConnection<Postgres>> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SELECT set_config('role', 'app_rw', false)").execute(&mut *conn).await?;
    Ok(conn)
}

/// `accept` exige une transaction : on en ouvre une, validée aussitôt.
async fn accept(
    conn: &mut PgConnection,
    hash: &TokenHash,
    now: Timestamp,
) -> Result<AcceptedInvitation, InvitationError> {
    let mut tx = conn.begin().await?;
    let result = invitations::accept(&mut tx, hash, now).await;
    tx.commit().await?;
    result
}

/// Admin qui crée les invitations (inséré hors du rôle de l'application, comme le fera P0-T8c).
async fn admin(pool: &PgPool) -> R<AgentId> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('admin@example.org', 'Admin', 'admin') RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    Ok(AgentId::parse(&id)?)
}

#[tokio::test]
async fn ac_p0_t8a_invitation_single_use() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let created_by = admin(&pool).await?;
    let mut conn = app_rw(&pool).await?;
    let hash = TokenHash::of_token(&[7; 32]);
    invitations::create(&mut conn, &hash, &invitee()?, Role::Agent, created_by, at(NOW)?).await?;

    let accepted = accept(&mut conn, &hash, at(NOW + 1)?).await?;
    assert_eq!((accepted.email().as_str(), accepted.role()), ("invitee@example.org", Role::Agent));
    let again = accept(&mut conn, &hash, at(NOW + 2)?).await;
    assert!(matches!(again, Err(InvitationError::AlreadyUsed)), "{again:?}");
    let unknown = accept(&mut conn, &TokenHash::of_token(&[8; 32]), at(NOW + 2)?).await;
    assert!(matches!(unknown, Err(InvitationError::Unknown)), "{unknown:?}");
    Ok(())
}

#[tokio::test]
async fn ac_p0_t8a_invitation_expires_after_48h() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    assert_eq!(limits::INVITATION_VALIDITY.as_secs(), 48 * 3600);
    let created_by = admin(&pool).await?;
    let mut conn = app_rw(&pool).await?;
    let (first, second) = (TokenHash::of_token(&[1; 32]), TokenHash::of_token(&[2; 32]));
    for hash in [&first, &second] {
        invitations::create(&mut conn, hash, &invitee()?, Role::Agent, created_by, at(NOW)?).await?;
    }
    let end = at(NOW)?.checked_add(limits::INVITATION_VALIDITY)?;
    let stored: i64 =
        sqlx::query_scalar("SELECT (extract(epoch FROM expires_at) * 1000000)::bigint FROM agent_invitations LIMIT 1")
            .fetch_one(&mut *conn)
            .await?;
    assert_eq!(stored, end.as_unix_micros(), "expiration enregistrée à la microseconde près");

    let last_moment = end.checked_sub(std::time::Duration::from_micros(1))?;
    assert!(accept(&mut conn, &first, last_moment).await.is_ok());
    let late = accept(&mut conn, &second, end).await;
    assert!(matches!(late, Err(InvitationError::Expired)), "{late:?}");
    Ok(())
}

/// Déterministe : A accepte dans une transaction encore ouverte (ligne verrouillée) ; B doit attendre, puis échouer.
/// Une version « lire puis écrire » non atomique laisserait B réussir aussi.
#[tokio::test]
async fn ac_p0_t8a_invitation_concurrent_accepts_single_winner() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let created_by = admin(&pool).await?;
    let hash = TokenHash::of_token(&[3; 32]);
    let (mut a, mut b) = (app_rw(&pool).await?, app_rw(&pool).await?);
    invitations::create(&mut a, &hash, &invitee()?, Role::Viewer, created_by, at(NOW)?).await?;
    let now = at(NOW + 1)?;
    let mut tx = sqlx::Connection::begin(&mut *a).await?;
    invitations::accept(&mut tx, &hash, now).await?;
    let other_hash = hash.clone();
    let other = tokio::spawn(async move { accept(&mut b, &other_hash, now).await });
    testkit::db::wait_for_locks(&pool, 1).await?;
    assert!(!other.is_finished(), "la seconde acceptation attend la fin de la première");
    tx.commit().await?;
    let second = other.await?;
    assert!(matches!(second, Err(InvitationError::AlreadyUsed)), "{second:?}");
    Ok(())
}

/// Désactiver un admin (ou lui retirer son rôle) révoque ses invitations en attente.
#[tokio::test]
async fn ac_p0_t8a_invitation_refused_when_creator_disabled() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let created_by = admin(&pool).await?;
    let mut conn = app_rw(&pool).await?;
    let (first, second) = (TokenHash::of_token(&[4; 32]), TokenHash::of_token(&[5; 32]));
    for hash in [&first, &second] {
        invitations::create(&mut conn, hash, &invitee()?, Role::Agent, created_by, at(NOW)?).await?;
    }
    sqlx::query("UPDATE agents SET role = 'agent'").execute(&pool).await?;
    let demoted = accept(&mut conn, &first, at(NOW + 1)?).await;
    assert!(matches!(demoted, Err(InvitationError::Revoked)), "{demoted:?}");
    sqlx::query("UPDATE agents SET role = 'admin', disabled_at = now()").execute(&pool).await?;
    let disabled = accept(&mut conn, &second, at(NOW + 1)?).await;
    assert!(matches!(disabled, Err(InvitationError::Revoked)), "{disabled:?}");
    Ok(())
}

/// INV-9 : la base contient SHA-256 du jeton, et les erreurs ne citent jamais une valeur (seulement le SQLSTATE).
#[tokio::test]
async fn ac_p0_t8a_invitation_hashed_and_errors_without_data() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let created_by = admin(&pool).await?;
    let mut conn = app_rw(&pool).await?;
    let hash = TokenHash::of_token(&[6; 32]);
    invitations::create(&mut conn, &hash, &invitee()?, Role::Agent, created_by, at(NOW)?).await?;
    let hashed: bool =
        sqlx::query_scalar("SELECT token_hash = sha256(decode(repeat('06', 32), 'hex')) FROM agent_invitations")
            .fetch_one(&mut *conn)
            .await?;
    assert!(hashed, "empreinte SHA-256 du jeton, jamais le jeton");

    let duplicate = invitations::create(&mut conn, &hash, &invitee()?, Role::Agent, created_by, at(NOW)?).await;
    let error = duplicate.err().ok_or("doublon accepté")?;
    assert_eq!(format!("{error:?}"), r#"Database { code: Some("23505") }"#);
    assert!(!error.to_string().contains("invitee") && !format!("{hash:?}").contains("06"));
    Ok(())
}

#[tokio::test]
async fn ac_p0_t8a_roles_match_schema() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let in_schema: Vec<String> =
        sqlx::query_scalar("SELECT unnest(enum_range(NULL::agent_role))::text").fetch_all(&pool).await?;
    let in_domain: Vec<&str> = Role::ALL.iter().map(|r| r.as_str()).collect();
    assert_eq!(in_schema, in_domain);
    for role in Role::ALL {
        assert_eq!(Role::parse(role.as_str()), Some(role));
    }
    assert_eq!(Role::parse("superadmin"), None);
    Ok(())
}

// ===== P0-T8c : invitation du premier admin, sans créateur =====

/// Une seule chose est permise tant qu'aucun agent n'existe : inviter un admin. Dès qu'un agent existe, refus.
#[tokio::test]
async fn ac_p0_t8c_bootstrap_only_when_empty() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut conn = app_rw(&pool).await?;
    invitations::create_bootstrap(&mut conn, &TokenHash::of_token(&[9; 32]), &invitee()?, at(NOW)?).await?;
    let stored: (String, Option<String>) =
        sqlx::query_as("SELECT role::text, created_by::text FROM agent_invitations").fetch_one(&mut *conn).await?;
    assert_eq!(stored, ("owner".to_owned(), None));

    admin(&pool).await?;
    let refused =
        invitations::create_bootstrap(&mut conn, &TokenHash::of_token(&[10; 32]), &invitee()?, at(NOW)?).await;
    assert!(matches!(refused, Err(InvitationError::AgentsExist)), "{refused:?}");
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_invitations").fetch_one(&mut *conn).await?;
    assert_eq!(count, 1);

    // Le schéma interdit aussi une invitation sans créateur pour un autre rôle qu'admin.
    let not_admin = sqlx::query(
        "INSERT INTO agent_invitations (token_hash, email, role, expires_at)
         VALUES (sha256('x'), 'invitee@example.org', 'agent', now() + interval '1 hour')",
    )
    .execute(&pool)
    .await;
    let code = not_admin.err().and_then(|e| e.as_database_error()?.code().map(|c| c.into_owned()));
    assert_eq!(code.as_deref(), Some("23514"), "invitation sans créateur et sans rôle admin acceptée par le schéma");
    Ok(())
}

/// L'invitation du premier admin est inscrite à l'audit, dans sa transaction, sans donnée personnelle ; un refus n'écrit rien.
#[tokio::test]
async fn ac_p0_t8c_bootstrap_audited() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut conn = app_rw(&pool).await?;
    invitations::create_bootstrap(&mut conn, &TokenHash::of_token(&[11; 32]), &invitee()?, at(NOW)?).await?;
    let line: (String, Option<String>, String, Option<String>, String) =
        sqlx::query_as("SELECT actor_kind, actor_id::text, action, target, details::text FROM audit.audit_log")
            .fetch_one(&pool)
            .await?;
    let expected = ("system", None, "agent.invitation.bootstrap", None, r#"{"role": "owner"}"#);
    assert_eq!((line.0.as_str(), line.1, line.2.as_str(), line.3, line.4.as_str()), expected);

    admin(&pool).await?;
    let refused =
        invitations::create_bootstrap(&mut conn, &TokenHash::of_token(&[12; 32]), &invitee()?, at(NOW)?).await;
    assert!(matches!(refused, Err(InvitationError::AgentsExist)), "{refused:?}");
    let lines: i64 = sqlx::query_scalar("SELECT count(*) FROM audit.audit_log").fetch_one(&pool).await?;
    assert_eq!(lines, 1, "un refus n'écrit pas dans l'audit");
    let broken: Option<i64> = sqlx::query_scalar("SELECT audit.verify_chain()").fetch_one(&pool).await?;
    assert_eq!(broken, None);
    Ok(())
}

/// Règle d'acceptation, branche « sans créateur » : acceptée tant qu'aucun agent n'existe, révoquée ensuite.
/// (Branche « créateur admin actif » : `ac_p0_t8a_invitation_single_use` et `ac_p0_t8a_invitation_refused_when_creator_disabled`.)
#[tokio::test]
async fn ac_p0_t8c_bootstrap_invitation_accepted_only_while_no_agent() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut conn = app_rw(&pool).await?;
    let (first, second) = (TokenHash::of_token(&[13; 32]), TokenHash::of_token(&[14; 32]));
    for hash in [&first, &second] {
        invitations::create_bootstrap(&mut conn, hash, &invitee()?, at(NOW)?).await?;
    }
    let accepted = accept(&mut conn, &first, at(NOW + 1)?).await?;
    assert_eq!((accepted.email().as_str(), accepted.role()), ("invitee@example.org", Role::Owner));
    admin(&pool).await?;
    let late = accept(&mut conn, &second, at(NOW + 1)?).await;
    assert!(matches!(late, Err(InvitationError::Revoked)), "{late:?}");
    Ok(())
}

/// Déterministe : A accepte une invitation sans créateur et crée l'agent dans une transaction encore ouverte ;
/// B, qui accepte une autre invitation sans créateur, doit attendre, puis être refusée (jamais deux premiers admins).
#[tokio::test]
async fn ac_p0_t8c_bootstrap_accepts_serialised() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (mut a, mut b) = (app_rw(&pool).await?, app_rw(&pool).await?);
    let (first, second) = (TokenHash::of_token(&[15; 32]), TokenHash::of_token(&[16; 32]));
    for hash in [&first, &second] {
        invitations::create_bootstrap(&mut a, hash, &invitee()?, at(NOW)?).await?;
    }
    let now = at(NOW + 1)?;
    let mut tx = sqlx::Connection::begin(&mut *a).await?;
    invitations::accept(&mut tx, &first, now).await?;
    let other = tokio::spawn(async move {
        let mut tx = sqlx::Connection::begin(&mut *b).await?;
        let result = invitations::accept(&mut tx, &second, now).await;
        tx.rollback().await?;
        Ok::<_, sqlx::Error>(result)
    });
    testkit::db::wait_for_locks(&pool, 1).await?;
    assert!(!other.is_finished(), "la seconde acceptation attend la fin de la première");
    sqlx::query("INSERT INTO agents (email, display_name, role) VALUES ('invitee@example.org', 'Admin', 'admin')")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let second = other.await??;
    assert!(matches!(second, Err(InvitationError::Revoked)), "{second:?}");
    Ok(())
}

/// Même scénario en REPEATABLE READ : l'instantané de B précède la création de l'agent par A, donc la règle seule
/// laisserait passer B. L'index unique partiel de la migration 0005 l'en empêche, quelle que soit l'isolation.
#[tokio::test]
async fn ac_p0_t8c_bootstrap_single_admin_under_repeatable_read() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (mut a, mut b) = (app_rw(&pool).await?, app_rw(&pool).await?);
    let (first, second) = (TokenHash::of_token(&[17; 32]), TokenHash::of_token(&[18; 32]));
    for hash in [&first, &second] {
        invitations::create_bootstrap(&mut a, hash, &invitee()?, at(NOW)?).await?;
    }
    let now = at(NOW + 1)?;
    let mut tx = sqlx::Connection::begin(&mut *a).await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").execute(&mut *tx).await?;
    invitations::accept(&mut tx, &first, now).await?;
    let other = tokio::spawn(async move {
        let mut tx = sqlx::Connection::begin(&mut *b).await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ").execute(&mut *tx).await?;
        let result = invitations::accept(&mut tx, &second, now).await;
        tx.rollback().await?;
        Ok::<_, sqlx::Error>(result)
    });
    testkit::db::wait_for_locks(&pool, 1).await?;
    sqlx::query("INSERT INTO agents (email, display_name, role) VALUES ('invitee@example.org', 'Admin', 'admin')")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let second = other.await??;
    assert!(matches!(second, Err(InvitationError::Revoked)), "{second:?}");
    Ok(())
}

/// La règle d'acceptation est écrite une seule fois, dans une fonction SQL appelée par `accept` et `peek` :
/// STABLE, `search_path` figé, exécutable par le seul `app_rw` (en plus de son propriétaire).
#[tokio::test]
async fn ac_p0_t8a_acceptance_rule_in_one_sql_function() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (volatility, config, grants): (String, Vec<String>, Vec<String>) = sqlx::query_as(
        "SELECT p.provolatile::text, coalesce(p.proconfig, '{}'),
                ARRAY(SELECT CASE WHEN g.grantee = 0 THEN 'PUBLIC' ELSE pg_get_userbyid(g.grantee) END || ' ' || g.privilege_type
                      FROM aclexplode(p.proacl) g WHERE g.grantee <> p.proowner ORDER BY 1)
         FROM pg_proc p WHERE p.proname = 'agent_invitation_acceptable'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(volatility, "s");
    assert_eq!(config, ["search_path=pg_catalog, pg_temp"]);
    assert_eq!(grants, ["app_rw EXECUTE"]);
    let source = include_str!("../src/invitations.rs");
    assert!(!source.contains("a.role = 'admin'"), "règle recopiée hors de la fonction SQL");
    assert!(source.matches("agent_invitation_acceptable(").count() >= 2, "accept et peek appellent la règle");
    Ok(())
}

/// Partie 2a-ii : l'agent et sa passkey sont créés dans la transaction qui accepte l'invitation, avec une ligne d'audit
/// (sans adresse) ; une erreur fait tout annuler, et l'invitation reste alors utilisable.
#[tokio::test]
async fn ac_p0_t8a_acceptance_creates_agent_and_audits() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let created_by = admin(&pool).await?;
    let mut conn = app_rw(&pool).await?;
    let hash = TokenHash::of_token(&[19; 32]);
    invitations::create(&mut conn, &hash, &invitee()?, Role::Agent, created_by, at(NOW)?).await?;
    let id = AgentId::parse("42424242-4242-4242-4242-424242424242")?;

    // Échec au milieu (passkey déjà enregistrée) : rien n'est écrit.
    sqlx::query("INSERT INTO agent_passkeys (credential_id, agent_id, passkey_json, label) VALUES ('\\x01', $1::uuid, '{}', 'x')")
        .bind(created_by.as_uuid().to_string())
        .execute(&pool)
        .await?;
    let name = DisplayName::parse("Aïcha")?;
    let mut tx = conn.begin().await?;
    let inv = invitations::accept(&mut tx, &hash, at(NOW + 1)?).await?;
    let failed = agents::create_with_passkey(&mut tx, inv, id, &name, &[1], "{}", at(NOW + 1)?).await;
    assert!(
        matches!(&failed, Err(InvitationError::Database { code: Some(code) }) if code == "23505"),
        "{:?}",
        failed.err()
    );
    tx.rollback().await?;

    let mut tx = conn.begin().await?;
    let inv = invitations::accept(&mut tx, &hash, at(NOW + 1)?).await?;
    agents::create_with_passkey(&mut tx, inv, id, &name, &[2], "{}", at(NOW + 1)?).await?;
    tx.commit().await?;
    let agent: (String, String) =
        sqlx::query_as("SELECT email::text, role::text FROM agents WHERE display_name = 'Aïcha'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(agent, ("invitee@example.org".to_owned(), "agent".to_owned()));
    // Qui a invité est gardé : ses propres changements du bot ne pourront pas être approuvés par ce compte (P5-T3c).
    let host: String = sqlx::query_scalar("SELECT sponsor_id::text FROM agent_sponsors WHERE agent_id = $1::uuid")
        .bind(id.to_string())
        .fetch_one(&pool)
        .await?;
    assert_eq!(host, created_by.to_string());
    let line: (String, Option<String>, String, Option<String>, String) = sqlx::query_as(
        "SELECT actor_kind, actor_id::text, action, target, details::text FROM audit.audit_log ORDER BY seq DESC LIMIT 1",
    )
    .fetch_one(&pool)
    .await?;
    let uuid = "42424242-4242-4242-4242-424242424242";
    let expected =
        ("agent", Some(uuid), "agent.invitation.accepted", Some(format!("agent:{uuid}")), r#"{"role": "agent"}"#);
    assert_eq!((line.0.as_str(), line.1.as_deref(), line.2.as_str(), line.3, line.4.as_str()), expected);
    Ok(())
}
