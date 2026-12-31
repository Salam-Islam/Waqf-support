//! P5-T14d1 : changements de l'équipe (SPEC §0, F-RBAC-4 et 5, G5, G8, G10). Le rôle de la cible et celui de l'auteur
//! sont relus sous verrou ; un changement de rôle retire les droits en plus ; retirer un droit retire ceux qui en
//! dépendent ; chaque changement est écrit au journal et annoncé à la personne et à toute l'administration active.

use domain::authz::{CanManageTeam, can_manage_team};
use domain::rights::{Extra, GrantError, GrantLength, ManageError};
use domain::{AgentId, EmailAddress, Role, Timestamp};
use sqlx::PgPool;
use store::invitations::{self, TokenHash};
use store::team::{self, TeamError};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const ADMIN: &str = "0190a8f0-0000-7000-8000-00000000000b";
const OWNER: &str = "0190a8f0-0000-7000-8000-00000000000c";
const ADMIN2: &str = "0190a8f0-0000-7000-8000-00000000000d";
const VIEWER: &str = "0190a8f0-0000-7000-8000-00000000000e";
const OWNER2: &str = "0190a8f0-0000-7000-8000-00000000000f";
const NOW: i64 = 1_796_000_000_000_000;

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

fn id(text: &str) -> R<AgentId> {
    Ok(AgentId::parse(text)?)
}

/// La capacité de gérer l'équipe, avec le rôle annoncé par la session (relu en base par `team`).
fn manager(agent: &str, role: Role) -> R<CanManageTeam> {
    Ok(can_manage_team(&testkit::active_principal(id(agent)?, role)?)?)
}

/// L'erreur attendue (`TeamError` garde l'erreur d'audit, qui ne se compare pas).
fn is(result: Result<(), TeamError>, want: &TeamError) -> bool {
    result.is_err_and(|e| format!("{e:?}") == format!("{want:?}"))
}

async fn seed(pool: &PgPool) -> R {
    sqlx::raw_sql(
        "INSERT INTO agents (id, email, display_name, role) VALUES
           ('0190a8f0-0000-7000-8000-00000000000a', 'agent@example.org', 'Agent', 'agent'),
           ('0190a8f0-0000-7000-8000-00000000000b', 'admin@example.org', 'Admin', 'admin'),
           ('0190a8f0-0000-7000-8000-00000000000c', 'owner@example.org', 'Owner', 'owner'),
           ('0190a8f0-0000-7000-8000-00000000000d', 'admin2@example.org', 'Admin 2', 'admin'),
           ('0190a8f0-0000-7000-8000-00000000000e', 'viewer@example.org', 'Viewer', 'viewer');
         INSERT INTO agent_grants VALUES
           ('0190a8f0-0000-7000-8000-00000000000a', 'bot_edit', '0190a8f0-0000-7000-8000-00000000000b', now(), NULL),
           ('0190a8f0-0000-7000-8000-00000000000a', 'tag_catalog', '0190a8f0-0000-7000-8000-00000000000b', now(), NULL);",
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn role_of(pool: &PgPool, agent: &str) -> R<String> {
    Ok(sqlx::query_scalar("SELECT role::text FROM agents WHERE id = $1::uuid").bind(agent).fetch_one(pool).await?)
}

async fn grants_of(pool: &PgPool, agent: &str) -> R<Vec<String>> {
    Ok(sqlx::query_scalar("SELECT grant_name::text FROM agent_grants WHERE agent_id = $1::uuid ORDER BY 1")
        .bind(agent)
        .fetch_all(pool)
        .await?)
}

async fn announced(pool: &PgPool, template: &str) -> R<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT payload->>'agent_id' FROM outbox WHERE kind = 'notify_agent' AND payload->>'template' = $1 ORDER BY 1",
    )
    .bind(template)
    .fetch_all(pool)
    .await?)
}

/// G5 : un changement de rôle est écrit au journal (auteur, cible, rôles, sans adresse) et annoncé à la personne, à
/// chaque administrateur et à chaque propriétaire actifs, dans la même transaction ; ses droits en plus tombent.
#[tokio::test]
async fn ac_p5_t14_change_audited_and_announced() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    team::set_role(&mut conn, &manager(ADMIN, Role::Admin)?, id(AGENT)?, Role::Viewer, now()?).await?;
    assert_eq!(role_of(&pool, AGENT).await?, "viewer");
    assert!(grants_of(&pool, AGENT).await?.is_empty());
    let (actor, target, details): (Option<String>, Option<String>, serde_json::Value) = sqlx::query_as(
        "SELECT actor_id::text, target, details FROM audit.audit_log WHERE action = 'team.role.changed'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((actor.as_deref(), target), (Some(ADMIN), Some(format!("agent:{AGENT}"))));
    // Les droits tombés avec le rôle sont au journal, sans adresse.
    let fell = serde_json::json!({"from": "agent", "to": "viewer", "bot_edit": "revoked", "tag_catalog": "revoked"});
    assert_eq!(details, fell);
    assert_eq!(announced(&pool, "team_role_changed").await?, [AGENT, ADMIN, OWNER, ADMIN2]);
    // Les droits en plus donnés puis retirés le sont aussi.
    team::set_role(&mut conn, &manager(ADMIN, Role::Admin)?, id(VIEWER)?, Role::Agent, now()?).await?;
    // « Mettre en ligne » seul est refusé : il exige « modifier le bot », déjà donné ou donné en même temps.
    let publish_only = [(Extra::PublishBot, GrantLength::days(30)?)];
    let requires = TeamError::Grants(GrantError::Requires(Extra::EditBot));
    let refused = team::grant(&mut conn, &manager(ADMIN, Role::Admin)?, id(VIEWER)?, &publish_only, now()?).await;
    assert!(is(refused, &requires));
    // Une liste vide ne fait rien : ni journal ni annonce.
    team::grant(&mut conn, &manager(ADMIN, Role::Admin)?, id(VIEWER)?, &[], now()?).await?;
    assert!(announced(&pool, "team_rights_changed").await?.is_empty());
    let bot = [(Extra::EditBot, GrantLength::FOREVER), (Extra::PublishBot, GrantLength::days(30)?)];
    team::grant(&mut conn, &manager(ADMIN, Role::Admin)?, id(VIEWER)?, &bot, now()?).await?;
    assert_eq!(grants_of(&pool, VIEWER).await?, ["bot_edit", "bot_publish"]);
    let (by, days): (Option<String>, Option<f64>) = sqlx::query_as(
        "SELECT granted_by::text, (extract(epoch FROM ends_at - granted_at) / 86400)::float8 FROM agent_grants
         WHERE agent_id = $1::uuid AND grant_name = 'bot_publish'",
    )
    .bind(VIEWER)
    .fetch_one(&pool)
    .await?;
    assert_eq!((by.as_deref(), days), (Some(ADMIN), Some(30.0)));
    assert_eq!(announced(&pool, "team_rights_changed").await?.len(), 4);
    // Retirer « modifier le bot » retire aussi « mettre en ligne », qui en dépend.
    team::revoke(&mut conn, &manager(ADMIN, Role::Admin)?, id(VIEWER)?, Extra::EditBot, now()?).await?;
    assert!(grants_of(&pool, VIEWER).await?.is_empty());
    // Deuxième clic : rien à retirer, ni journal ni annonce de plus.
    team::revoke(&mut conn, &manager(ADMIN, Role::Admin)?, id(VIEWER)?, Extra::EditBot, now()?).await?;
    let details: serde_json::Value =
        sqlx::query_scalar("SELECT details FROM audit.audit_log WHERE action = 'team.rights.revoked'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(details, serde_json::json!({"bot_edit": "revoked", "bot_publish": "revoked"}));
    let changes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit.audit_log WHERE action IN ('team.rights.granted', 'team.rights.revoked')",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(changes, 2);
    Ok(())
}

/// G8, G10 : la base relit le rôle de la cible et celui de l'auteur ; personne ne change son propre compte ; un
/// administrateur ne touche ni à un administrateur ni à un propriétaire ; un propriétaire n'est jamais nommé ici ; un
/// droit en plus ne va qu'à un agent, et ses dépendances sont exigées. Un refus n'écrit rien.
#[tokio::test]
async fn ac_p5_t14_store_refuses_forbidden_change() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let mut conn = pool.acquire().await?;
    let admin = manager(ADMIN, Role::Admin)?;
    assert!(is(
        team::set_role(&mut conn, &admin, id(ADMIN)?, Role::Agent, now()?).await,
        &TeamError::Refused(ManageError::OwnAccount)
    ));
    assert!(is(
        team::set_role(&mut conn, &admin, id(ADMIN2)?, Role::Agent, now()?).await,
        &TeamError::Refused(ManageError::NotAllowed)
    ));
    assert!(is(
        team::set_role(&mut conn, &admin, id(OWNER)?, Role::Agent, now()?).await,
        &TeamError::Refused(ManageError::NotAllowed)
    ));
    assert!(is(
        team::set_role(&mut conn, &admin, id(AGENT)?, Role::Admin, now()?).await,
        &TeamError::Refused(ManageError::NotAllowed)
    ));
    let owner = manager(OWNER, Role::Owner)?;
    assert!(is(
        team::set_role(&mut conn, &owner, id(ADMIN)?, Role::Owner, now()?).await,
        &TeamError::Refused(ManageError::NotAllowed)
    ));
    assert!(is(
        team::set_role(&mut conn, &owner, id(AGENT)?, Role::KbEditor, now()?).await,
        &TeamError::Refused(ManageError::NotAllowed)
    ));
    let edit = [(Extra::EditBot, GrantLength::FOREVER)];
    assert!(is(
        team::grant(&mut conn, &admin, id(VIEWER)?, &edit, now()?).await,
        &TeamError::Refused(ManageError::NotAllowed)
    ));
    assert!(is(
        team::grant(&mut conn, &admin, id(ADMIN)?, &edit, now()?).await,
        &TeamError::Refused(ManageError::OwnAccount)
    ));
    let alone = [(Extra::EditHelpCenter, GrantLength::FOREVER), (Extra::PublishBot, GrantLength::FOREVER)];
    team::grant(&mut conn, &admin, id(AGENT)?, &alone, now()?).await?;
    let without = [(Extra::PublishHelpCenter, GrantLength::days(3)?)];
    let expire = TeamError::Grants(GrantError::CannotExpire(Extra::PublishHelpCenter));
    assert!(is(team::grant(&mut conn, &admin, id(AGENT)?, &without, now()?).await, &expire));
    // Session périmée : l'auteur a été rétrogradé entre-temps, son ancien rôle ne vaut plus.
    // Auteur désactivé depuis sa session : refusé de même.
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid").bind(ADMIN).execute(&pool).await?;
    assert!(is(team::set_role(&mut conn, &admin, id(VIEWER)?, Role::Agent, now()?).await, &TeamError::Stale));
    sqlx::query("UPDATE agents SET disabled_at = NULL, role = 'agent' WHERE id = $1::uuid")
        .bind(ADMIN)
        .execute(&pool)
        .await?;
    assert!(is(team::set_role(&mut conn, &admin, id(VIEWER)?, Role::Agent, now()?).await, &TeamError::Stale));
    team::set_role(&mut conn, &owner, id(VIEWER)?, Role::Admin, now()?).await?;
    assert!(is(
        team::set_role(&mut conn, &owner, id(VIEWER)?, Role::Admin, now()?).await,
        &TeamError::Refused(ManageError::NotAllowed)
    ));
    assert_eq!(role_of(&pool, ADMIN2).await?, "admin");
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit.audit_log WHERE action LIKE 'team.%'").fetch_one(&pool).await?;
    assert_eq!(count, 2);
    Ok(())
}

/// Désactiver ferme les sessions de la personne et retire ses droits en plus ; réactiver ne les rend pas. Le dernier
/// propriétaire n'est jamais touché ici (G9).
#[tokio::test]
async fn ac_p5_t14_disable_closes_sessions() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::query(
        "INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (sha256('s'), $1::uuid, now() + interval '1 day')",
    )
    .bind(AGENT)
    .execute(&pool)
    .await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let admin = manager(ADMIN, Role::Admin)?;
    team::set_disabled(&mut conn, &admin, id(AGENT)?, true, now()?).await?;
    let (off, open): (bool, i64) = sqlx::query_as(
        "SELECT disabled_at IS NOT NULL, (SELECT count(*) FROM sessions WHERE agent_id = $1::uuid AND revoked_at IS NULL)
         FROM agents WHERE id = $1::uuid",
    )
    .bind(AGENT)
    .fetch_one(&pool)
    .await?;
    assert_eq!((off, open), (true, 0));
    assert!(grants_of(&pool, AGENT).await?.is_empty());
    assert_eq!(announced(&pool, "team_account_disabled").await?.len(), 4);
    team::set_disabled(&mut conn, &admin, id(AGENT)?, false, now()?).await?;
    let off: bool = sqlx::query_scalar("SELECT disabled_at IS NOT NULL FROM agents WHERE id = $1::uuid")
        .bind(AGENT)
        .fetch_one(&pool)
        .await?;
    assert!(!off);
    // Un droit en plus ne va pas à un compte désactivé (il reviendrait à la réactivation).
    team::set_disabled(&mut conn, &admin, id(AGENT)?, true, now()?).await?;
    let edit = [(Extra::EditBot, GrantLength::FOREVER)];
    assert!(is(team::grant(&mut conn, &admin, id(AGENT)?, &edit, now()?).await, &TeamError::Disabled));
    // Son rôle non plus ne change pas tant qu'il est désactivé.
    let role = team::set_role(&mut conn, &admin, id(AGENT)?, Role::Viewer, now()?).await;
    assert!(is(role, &TeamError::Disabled));
    assert_eq!(role_of(&pool, AGENT).await?, "agent");
    // G8, G9, G10 : son propre compte, un propriétaire, un administrateur par un administrateur.
    let owner = manager(OWNER, Role::Owner)?;
    let own = team::set_disabled(&mut conn, &owner, id(OWNER)?, true, now()?).await;
    assert!(is(own, &TeamError::Refused(ManageError::OwnAccount)));
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'o2@example.org', 'O2', 'owner')",
    )
    .bind(OWNER2)
    .execute(&pool)
    .await?;
    let not_allowed = TeamError::Refused(ManageError::NotAllowed);
    assert!(is(team::set_disabled(&mut conn, &owner, id(OWNER2)?, true, now()?).await, &not_allowed));
    assert!(is(team::set_disabled(&mut conn, &admin, id(OWNER)?, true, now()?).await, &not_allowed));
    assert!(is(team::set_disabled(&mut conn, &admin, id(ADMIN2)?, true, now()?).await, &not_allowed));
    team::set_disabled(&mut conn, &owner, id(ADMIN2)?, true, now()?).await?;
    Ok(())
}

/// Une erreur de la base garde son code (SQLSTATE), sans message qui pourrait répéter une ligne ; rien n'est écrit.
#[tokio::test]
async fn ac_p5_t14_team_database_error_keeps_code() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::query("CREATE FUNCTION fail() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'échec'; END $$")
        .execute(&pool)
        .await?;
    sqlx::query("CREATE TRIGGER fail BEFORE UPDATE ON agents FOR EACH ROW EXECUTE FUNCTION fail()")
        .execute(&pool)
        .await?;
    let mut conn = pool.acquire().await?;
    let failed = team::set_role(&mut conn, &manager(ADMIN, Role::Admin)?, id(AGENT)?, Role::Viewer, now()?).await;
    assert!(is(failed, &TeamError::Database { code: Some("P0001".to_owned()) }));
    assert_eq!(grants_of(&pool, AGENT).await?, ["bot_edit", "tag_catalog"]);
    Ok(())
}

/// AC-RBAC-5-4 (G12) : la page « Équipe » liste les comptes actifs par nom, dans l'ordre d'une personne
/// (« émile » entre « Agent » et « Owner », pas après « Viewer »), au plus `max`, et dit quand la liste est coupée.
#[tokio::test]
async fn ac_p5_t14_who_can_what_page_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::query("INSERT INTO agents (email, display_name, role) VALUES ('e@example.org', 'émile', 'agent')")
        .execute(&pool)
        .await?;
    let cap = manager(ADMIN, Role::Admin)?;
    let mut conn = pool.acquire().await?;
    let names = |team: &team::Team| team.members.iter().map(|m| m.name.clone()).collect::<Vec<_>>();
    let cut = team::members(&mut conn, &cap, 3, now()?).await?;
    assert_eq!(names(&cut), ["Admin", "Admin 2", "Agent"]);
    assert!(cut.truncated);
    let all = team::members(&mut conn, &cap, 6, now()?).await?;
    assert_eq!(names(&all), ["Admin", "Admin 2", "Agent", "émile", "Owner", "Viewer"]);
    assert!(!all.truncated);
    assert_eq!((all.owners, team::owners(&mut conn, &cap).await?), (1, 1));
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE role = 'owner'").execute(&pool).await?;
    assert_eq!(team::owners(&mut conn, &cap).await?, 0, "un compte désactivé ne compte pas");
    sqlx::query("UPDATE agents SET disabled_at = NULL WHERE role = 'owner'").execute(&pool).await?;
    // Droits en plus encore actifs seulement : celui qui finit dans un jour reste, celui qui finit à `now` est tombé.
    sqlx::query(
        "INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at, ends_at)
         SELECT $1::uuid, g.n::agent_grant, $2::uuid, to_timestamp($3::float8 / 1000000) - interval '10 days',
                to_timestamp($3::float8 / 1000000) + g.d
         FROM (VALUES ('bot_publish', interval '1 day'), ('bot_resume', interval '0')) AS g (n, d)",
    )
    .bind(AGENT)
    .bind(ADMIN)
    .bind(NOW)
    .execute(&pool)
    .await?;
    let team = team::members(&mut conn, &cap, 6, now()?).await?;
    let agent = team.members.iter().find(|m| m.name == "Agent").ok_or("Agent absent")?;
    let extras: Vec<Extra> = agent.grants.iter().map(|g| g.extra()).collect();
    assert_eq!(extras, [Extra::EditBot, Extra::PublishBot, Extra::TagCatalog]);
    Ok(())
}

/// Un geste de l'écran Équipe sur les droits en plus : retraits puis ajouts, tout ou rien, au plus une annonce de
/// retrait et une d'ajout (G5 sans bruit) ; retirer D10 emporte D11 ; une demande refusée ne retire rien.
#[tokio::test]
async fn ac_p5_t14_team_extras_changed_at_once() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let admin = manager(ADMIN, Role::Admin)?;
    let mut conn = pool.acquire().await?;
    let publish = [(Extra::PublishHelpCenter, GrantLength::FOREVER)];
    let refused = team::change_extras(&mut conn, &admin, id(AGENT)?, &publish, &[Extra::TagCatalog], now()?).await;
    assert!(is(refused, &TeamError::Grants(GrantError::Requires(Extra::EditHelpCenter))));
    assert_eq!(grants_of(&pool, AGENT).await?, ["bot_edit", "tag_catalog"]);
    let give = [(Extra::PublishBot, GrantLength::days(30)?)];
    team::change_extras(&mut conn, &admin, id(AGENT)?, &give, &[], now()?).await?;
    let gone = [Extra::EditBot, Extra::TagCatalog];
    let give = [(Extra::SharedMacros, GrantLength::FOREVER)];
    team::change_extras(&mut conn, &admin, id(AGENT)?, &give, &gone, now()?).await?;
    assert_eq!(grants_of(&pool, AGENT).await?, ["shared_macros"], "D11 part avec D10");
    let audits: Vec<String> =
        sqlx::query_scalar("SELECT action FROM audit.audit_log WHERE action LIKE 'team.%' ORDER BY seq")
            .fetch_all(&pool)
            .await?;
    assert_eq!(audits, ["team.rights.granted", "team.rights.revoked", "team.rights.granted"]);
    Ok(())
}

async fn invitations_of(pool: &PgPool) -> R<Vec<(String, String)>> {
    Ok(sqlx::query_as("SELECT email::text, role::text FROM agent_invitations ORDER BY email").fetch_all(pool).await?)
}

/// G10 pour l'invitation : on n'invite qu'avec un rôle qu'on peut donner (jamais propriétaire ni l'ancien rôle
/// `kb_editor`), avec son rôle de session encore vrai ; une adresse déjà dans l'équipe est refusée ; l'invitation
/// est écrite au journal avec son rôle, sans l'adresse.
#[tokio::test]
async fn ac_p5_t14_invite_follows_rules() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let admin = manager(ADMIN, Role::Admin)?;
    let owner = manager(OWNER, Role::Owner)?;
    let mut conn = pool.acquire().await?;
    let hash = |n: u8| TokenHash::of_token(&[n; 32]);
    let new = EmailAddress::parse("nouvelle@example.org")?;
    for role in [Role::Admin, Role::Owner, Role::KbEditor] {
        let refused = team::invite(&mut conn, &admin, &hash(1), &new, role, now()?).await;
        assert!(is(refused, &TeamError::Refused(ManageError::NotAllowed)), "{role:?}");
    }
    let refused = team::invite(&mut conn, &owner, &hash(1), &new, Role::Owner, now()?).await;
    assert!(is(refused, &TeamError::Refused(ManageError::NotAllowed)), "G9");
    let taken = EmailAddress::parse("AGENT@example.org")?;
    assert!(is(team::invite(&mut conn, &admin, &hash(1), &taken, Role::Agent, now()?).await, &TeamError::Taken));
    let stale = manager(ADMIN, Role::Owner)?;
    assert!(is(team::invite(&mut conn, &stale, &hash(1), &new, Role::Agent, now()?).await, &TeamError::Stale));
    assert!(invitations_of(&pool).await?.is_empty());
    team::invite(&mut conn, &admin, &hash(1), &new, Role::Agent, now()?).await?;
    let other = EmailAddress::parse("admin3@example.org")?;
    team::invite(&mut conn, &owner, &hash(2), &other, Role::Admin, now()?).await?;
    let want = [
        ("admin3@example.org".to_owned(), "admin".to_owned()),
        ("nouvelle@example.org".to_owned(), "agent".to_owned()),
    ];
    assert_eq!(invitations_of(&pool).await?, want);
    let audits: Vec<String> = sqlx::query_scalar(
        "SELECT details::text FROM audit.audit_log WHERE action = 'team.invitation.created' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(audits.len(), 2);
    // Une adresse qui a déjà une invitation ouverte n'en reçoit pas une deuxième (409) : un seul lien vivant.
    assert!(is(team::invite(&mut conn, &owner, &hash(3), &new, Role::Viewer, now()?).await, &TeamError::Taken));
    // G10 jusqu'à l'acceptation : un propriétaire retiré (devenu administrateur) ne nomme plus d'administrateur.
    assert!(invitations::peek(&mut conn, &hash(2), now()?).await?.is_some());
    sqlx::query("UPDATE agents SET role = 'admin' WHERE id = $1::uuid").bind(OWNER).execute(&pool).await?;
    assert!(invitations::peek(&mut conn, &hash(2), now()?).await?.is_none(), "invitation d'admin tombée");
    assert!(invitations::peek(&mut conn, &hash(1), now()?).await?.is_some(), "invitation d'agent par un admin");
    assert!(audits.iter().all(|d| !d.contains('@')) && audits.iter().any(|d| d.contains("admin")), "{audits:?}");
    Ok(())
}

/// Invitations ouvertes (P5-T14d2b4) : chacun ne voit et ne retire que celles qu'il aurait pu créer (G10) ; un
/// retrait efface le lien vivant, s'écrit au journal avec le rôle seul, et rend l'adresse invitable de nouveau.
#[tokio::test]
async fn ac_p5_t14_open_invitations_revoked() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let admin = manager(ADMIN, Role::Admin)?;
    let owner = manager(OWNER, Role::Owner)?;
    let mut conn = pool.acquire().await?;
    let hash = |n: u8| TokenHash::of_token(&[n; 32]);
    let (agent, boss) = (EmailAddress::parse("nouvelle@example.org")?, EmailAddress::parse("chef@example.org")?);
    team::invite(&mut conn, &admin, &hash(1), &agent, Role::Agent, now()?).await?;
    team::invite(&mut conn, &owner, &hash(2), &boss, Role::Admin, now()?).await?;
    let (seen, _) = team::open_invitations(&mut conn, &admin, 10, now()?).await?;
    let seen: Vec<(String, Role)> = seen.iter().map(|i| (i.email().to_owned(), i.role())).collect();
    assert_eq!(seen, [("nouvelle@example.org".to_owned(), Role::Agent)], "G10 : pas l'invitation d'admin");
    assert_eq!(team::open_invitations(&mut conn, &owner, 10, now()?).await?.0.len(), 2);
    let (shown, cut) = team::open_invitations(&mut conn, &owner, 1, now()?).await?;
    assert!(shown.len() == 1 && cut, "borné, et la coupure se dit");
    assert!(!team::open_invitations(&mut conn, &owner, 2, now()?).await?.1);
    assert!(is(team::revoke_invitation(&mut conn, &admin, &boss, now()?).await, &TeamError::NotFound), "G10");
    team::revoke_invitation(&mut conn, &admin, &agent, now()?).await?;
    assert!(invitations::peek(&mut conn, &hash(1), now()?).await?.is_none(), "lien mort");
    assert!(is(team::revoke_invitation(&mut conn, &admin, &agent, now()?).await, &TeamError::NotFound));
    let revoked: Vec<String> =
        sqlx::query_scalar("SELECT details::text FROM audit.audit_log WHERE action = 'team.invitation.revoked'")
            .fetch_all(&pool)
            .await?;
    assert!(revoked.len() == 1 && !revoked.iter().any(|d| d.contains('@')), "{revoked:?}");
    assert!(revoked.iter().all(|d| d.contains(ADMIN)), "le journal nomme le créateur du lien : {revoked:?}");
    team::invite(&mut conn, &admin, &hash(3), &agent, Role::Viewer, now()?).await?;
    // Un lien « dormant » (créateur qui n'est plus propriétaire) reste visible, retirable, et bloque une 2e invitation.
    sqlx::query("UPDATE agents SET role = 'admin' WHERE id = $1::uuid").bind(OWNER).execute(&pool).await?;
    assert!(invitations::peek(&mut conn, &hash(2), now()?).await?.is_none(), "dormant");
    assert!(is(team::invite(&mut conn, &admin, &hash(4), &boss, Role::Agent, now()?).await, &TeamError::Taken));
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'owner2@example.org', 'O2', 'owner')",
    )
    .bind(OWNER2)
    .execute(&pool)
    .await?;
    let owner2 = manager(OWNER2, Role::Owner)?;
    assert_eq!(team::open_invitations(&mut conn, &owner2, 10, now()?).await?.0.len(), 2);
    team::revoke_invitation(&mut conn, &owner2, &boss, now()?).await?;
    sqlx::query("UPDATE agents SET role = 'owner' WHERE id = $1::uuid").bind(OWNER).execute(&pool).await?;
    assert!(invitations::peek(&mut conn, &hash(2), now()?).await?.is_none(), "ne revit pas");
    // Lien du tout premier compte, sans créateur : mort dès qu'un compte existe, il ne bloque personne (06-I1).
    let first = EmailAddress::parse("premier@example.org")?;
    sqlx::query(
        "INSERT INTO agent_invitations (token_hash, email, role, expires_at)
         VALUES (sha256('b'), $1, 'owner', to_timestamp($2::bigint / 1000000) + interval '1 day')",
    )
    .bind(first.as_str())
    .bind(NOW)
    .execute(&pool)
    .await?;
    team::invite(&mut conn, &admin, &hash(5), &first, Role::Viewer, now()?).await?;
    Ok(())
}

async fn open_sessions(pool: &PgPool, agent: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM sessions WHERE agent_id = $1::uuid AND revoked_at IS NULL")
        .bind(agent)
        .fetch_one(pool)
        .await
}

async fn open_session(pool: &PgPool, agent: &str, key: &str) -> R {
    sqlx::query(
        "INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (sha256($2::bytea), $1::uuid, now() + interval '1 day')",
    )
    .bind(agent)
    .bind(key.as_bytes())
    .execute(pool)
    .await?;
    Ok(())
}

/// Audit du 22 déc. 2026 (S12) : une session ouverte pendant la désactivation n'est pas utilisable, mais elle le
/// redeviendrait à la réactivation : réactiver ferme aussi les sessions restées ouvertes.
#[tokio::test]
async fn ac_p2_t21b_reactivation_revives_no_session() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let admin = manager(ADMIN, Role::Admin)?;
    team::set_disabled(&mut conn, &admin, id(AGENT)?, true, now()?).await?;
    open_session(&pool, AGENT, "tardive").await?;
    team::set_disabled(&mut conn, &admin, id(AGENT)?, false, now()?).await?;
    assert_eq!(open_sessions(&pool, AGENT).await?, 0);
    Ok(())
}

/// Audit du 22 déc. 2026 (S3, F-AUTH-4, D16) : fermer toutes les sessions d'un compte, sans toucher à ses droits en
/// plus ni aux autres comptes. Le geste est toujours écrit au journal ; l'email ne part que si une session encore
/// utilisable a été fermée (ni expirée, ni inactive depuis 12 h). Mêmes règles que les autres
/// gestes (G8, G10).
#[tokio::test]
async fn ac_p2_t21b_admin_closes_sessions() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let admin = manager(ADMIN, Role::Admin)?;
    let grants = grants_of(&pool, AGENT).await?;
    let audited = || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM audit.audit_log WHERE action = 'team.sessions.closed'")
            .fetch_one(&pool)
    };
    team::close_sessions(&mut conn, &admin, id(AGENT)?, now()?).await?;
    open_session(&pool, AGENT, "finie").await?;
    sqlx::query(
        "UPDATE sessions SET last_seen_at = to_timestamp($1 / 1000000) - interval '13 hours' WHERE agent_id = $2::uuid",
    )
    .bind(NOW)
    .bind(AGENT)
    .execute(&pool)
    .await?;
    team::close_sessions(&mut conn, &admin, id(AGENT)?, now()?).await?;
    assert_eq!((audited().await?, open_sessions(&pool, AGENT).await?), (2, 0), "journal, même sans session utilisable");
    assert!(announced(&pool, "team_sessions_closed").await?.is_empty());
    open_session(&pool, AGENT, "a").await?;
    open_session(&pool, AGENT, "b").await?;
    open_session(&pool, ADMIN2, "c").await?;
    team::close_sessions(&mut conn, &admin, id(AGENT)?, now()?).await?;
    assert_eq!((open_sessions(&pool, AGENT).await?, open_sessions(&pool, ADMIN2).await?), (0, 1));
    assert_eq!(audited().await?, 3);
    assert_eq!(announced(&pool, "team_sessions_closed").await?.len(), 4);
    assert_eq!(grants_of(&pool, AGENT).await?, grants, "droits en plus gardés");
    let not_allowed = TeamError::Refused(ManageError::NotAllowed);
    assert!(is(team::close_sessions(&mut conn, &admin, id(ADMIN2)?, now()?).await, &not_allowed));
    let own = team::close_sessions(&mut conn, &admin, id(ADMIN)?, now()?).await;
    assert!(is(own, &TeamError::Refused(ManageError::OwnAccount)));
    assert_eq!(open_sessions(&pool, ADMIN2).await?, 1);
    Ok(())
}

/// Un geste d'équipe prend d'abord son auteur et le compte visé : tant qu'il n'est pas fini, un autre geste attend. Un
/// compte absent se dit au geste lui-même ; un auteur dont le rôle a changé est refusé.
#[tokio::test]
async fn ac_p2_t21b_team_gesture_holds_both_accounts() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let free = "SELECT id::text FROM agents WHERE id = ANY($1::uuid[]) ORDER BY id FOR UPDATE SKIP LOCKED";
    let mut tx = pool.begin().await?;
    team::hold(&mut tx, &manager(ADMIN, Role::Admin)?, id(AGENT)?, now()?).await?;
    let left: Vec<String> = sqlx::query_scalar(free).bind(vec![AGENT, ADMIN, ADMIN2]).fetch_all(&pool).await?;
    assert_eq!(left, [ADMIN2]);
    team::hold(&mut tx, &manager(ADMIN, Role::Admin)?, id(OWNER2)?, now()?).await?;
    tx.rollback().await?;
    let mut tx = pool.begin().await?;
    assert!(is(team::hold(&mut tx, &manager(ADMIN, Role::Owner)?, id(AGENT)?, now()?).await, &TeamError::Stale));
    Ok(())
}

/// Les droits en plus d'un collègue ne comptent pas pour un autre et ne tombent pas avec les siens ; ses sessions
/// non plus : fermer un compte sans session n'annonce rien, même si un collègue est connecté.
#[tokio::test]
async fn ac_p5_t14_team_gesture_spares_colleagues() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let admin = manager(ADMIN, Role::Admin)?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    team::set_role(&mut conn, &admin, id(VIEWER)?, Role::Agent, now()?).await?;
    let publish = [(Extra::PublishBot, GrantLength::days(30)?)];
    let requires = TeamError::Grants(GrantError::Requires(Extra::EditBot));
    let refused = team::grant(&mut conn, &admin, id(VIEWER)?, &publish, now()?).await;
    assert!(is(refused, &requires), "« modifier le bot » est à un collègue");
    let edit = [(Extra::EditBot, GrantLength::FOREVER)];
    team::grant(&mut conn, &admin, id(VIEWER)?, &edit, now()?).await?;
    team::revoke(&mut conn, &admin, id(VIEWER)?, Extra::EditBot, now()?).await?;
    assert_eq!(grants_of(&pool, AGENT).await?, ["bot_edit", "tag_catalog"]);
    open_session(&pool, AGENT, "collègue").await?;
    // `open_session` date du jour réel : la session vaut à `NOW`.
    sqlx::query("UPDATE sessions SET created_at = to_timestamp($1 / 1000000), last_seen_at = to_timestamp($1 / 1000000), expires_at = to_timestamp($1 / 1000000) + interval '1 day'")
        .bind(NOW)
        .execute(&pool)
        .await?;
    team::close_sessions(&mut conn, &admin, id(VIEWER)?, now()?).await?;
    assert!(announced(&pool, "team_sessions_closed").await?.is_empty(), "aucune session fermée");
    assert_eq!(open_sessions(&pool, AGENT).await?, 1);
    Ok(())
}

/// Une invitation expirée ou déjà utilisée n'est plus « ouverte » : ni montrée ni retirable, et elle ne bloque pas une
/// nouvelle invitation à la même adresse. À l'instant exact de l'expiration, elle est déjà finie.
#[tokio::test]
async fn ac_p5_t14_finished_invitation_blocks_nobody() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let admin = manager(ADMIN, Role::Admin)?;
    let mut conn = pool.acquire().await?;
    let (late, used) = (EmailAddress::parse("tard@example.org")?, EmailAddress::parse("venue@example.org")?);
    team::invite(&mut conn, &admin, &TokenHash::of_token(&[1; 32]), &late, Role::Agent, now()?).await?;
    team::invite(&mut conn, &admin, &TokenHash::of_token(&[2; 32]), &used, Role::Agent, now()?).await?;
    sqlx::query(
        "UPDATE agent_invitations SET expires_at = CASE WHEN email = 'tard@example.org'
           THEN to_timestamp($1 / 1000000) ELSE expires_at END,
           used_at = CASE WHEN email = 'venue@example.org' THEN to_timestamp($1 / 1000000) END",
    )
    .bind(NOW)
    .execute(&pool)
    .await?;
    assert!(team::open_invitations(&mut conn, &admin, 10, now()?).await?.0.is_empty());
    for (n, email) in [(3, &late), (4, &used)] {
        assert!(is(team::revoke_invitation(&mut conn, &admin, email, now()?).await, &TeamError::NotFound), "{n}");
        team::invite(&mut conn, &admin, &TokenHash::of_token(&[n; 32]), email, Role::Agent, now()?).await?;
    }
    assert_eq!(invitations_of(&pool).await?.len(), 4, "les anciennes restent, pour la purge");
    Ok(())
}
