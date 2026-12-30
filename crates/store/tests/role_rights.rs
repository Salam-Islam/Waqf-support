//! P2-T39 : tableau des droits réglé par le propriétaire (migration 0186), relu à chaque geste.

mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role};
use domain::authz::{
    CanChangeSensitiveSettings, CanManageTeam, Principal, can_change_sensitive_settings, can_manage_team,
};
use domain::bot_rules::KeyLockout;
use domain::rights::{Extra, GrantLength, ManageError, Right};
use domain::role_rights::{ADJUSTABLE, RoleRights, RoleRules, Schedule};
use domain::{AgentId, EmailAddress, Role, Timestamp};
use serde_json::{Value, json};
use sqlx::PgPool;
use store::bot_rules::RulesError;
use store::invitations::{self, TokenHash};
use store::role_rights::{self, StoredRights};
use store::service_settings::{Saved, SettingsReauth};
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};
use store::team::{self, TeamError};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const OWNER: &str = "00000000-0000-0000-0000-0000000000a1";
const ADMIN: &str = "00000000-0000-0000-0000-0000000000a2";
const AGENT: &str = "00000000-0000-0000-0000-0000000000a3";
const OTHER: &str = "00000000-0000-0000-0000-0000000000a4";
const NOW: i64 = 1_800_000_000_000_001;
const HOUR: i64 = 3_600_000_000;
const SESSION: [u8; 32] = [7; 32];
const TOKEN: [u8; 32] = [8; 32];

fn at(micros: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(micros)?)
}

fn all() -> Vec<Right> {
    ADJUSTABLE.iter().map(|(right, _)| *right).collect()
}

fn rules(agent: &[Right], admin: &[Right], wait: u32) -> R<RoleRules> {
    Ok(RoleRules { rights: RoleRights::new(agent, admin)?, wait: KeyLockout::from_hours(wait) })
}

async fn accounts(pool: &PgPool) -> R {
    for (id, role) in [(OWNER, "owner"), (ADMIN, "admin"), (AGENT, "agent"), (OTHER, "agent")] {
        sqlx::query(
            "INSERT INTO agents (id, email, display_name, role, security_changed_at)
             VALUES ($1::uuid, $1 || '@example.org', 'A', $2::agent_role, to_timestamp(0))",
        )
        .bind(id)
        .bind(role)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// Le propriétaire vient de signer à `when` pour `purpose`, puis demande `wanted` sous le rôle SQL de l'application.
async fn save_signed(
    pool: &PgPool,
    purpose: ReauthPurpose,
    (wanted, seen): (RoleRules, i64),
    when: i64,
) -> R<Result<Saved, RulesError>> {
    let (session, token) =
        (SessionHash::of_token(&SESSION), ReauthTokenHash::of(&TOKEN, ReauthPurpose::SensitiveSettings));
    sqlx::query("DELETE FROM sessions").execute(pool).await?;
    let signed = ReauthTokenHash::of(&TOKEN, purpose);
    testkit::bot::signed(pool, OWNER, session.as_bytes(), signed.as_bytes(), when).await?;
    let cap: CanChangeSensitiveSettings =
        can_change_sensitive_settings(&testkit::active_principal(AgentId::parse(OWNER)?, Role::Owner)?)?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let reauth = SettingsReauth { session: &session, token: &token };
    let done = role_rights::save(&mut conn, &cap, reauth, wanted, seen, at(when)?).await;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(done)
}

async fn save(pool: &PgPool, wanted: RoleRules, seen: i64, when: i64) -> R<Saved> {
    Ok(save_signed(pool, ReauthPurpose::SensitiveSettings, (wanted, seen), when).await??)
}

async fn stored(pool: &PgPool) -> R<StoredRights> {
    Ok(role_rights::stored(&mut *pool.acquire().await?).await?)
}

/// Lignes du journal, et à qui l'annonce est mise en file.
async fn traces(pool: &PgPool) -> R<(Vec<Value>, Vec<String>)> {
    let lines =
        sqlx::query_scalar("SELECT details FROM audit.audit_log WHERE action = 'settings.changed' ORDER BY seq");
    let told = "SELECT payload->>'agent_id' FROM outbox WHERE kind = 'notify_agent' AND payload->>'template' = 'role_rights_changed' ORDER BY id";
    let (lines, mut told) = (lines.fetch_all(pool).await?, sqlx::query_scalar(told).fetch_all(pool).await?);
    told.sort();
    Ok((lines, told))
}

/// La migration porte les valeurs de départ du domaine, sans attente.
#[tokio::test]
async fn ac_p2_t39_migration_carries_the_starting_values() -> R {
    let (pool, _db) = testkit::db::shipped().await?;
    let schedule = Schedule { current: RoleRules::STARTING, next: None };
    assert_eq!(stored(&pool).await?, StoredRights { version: 0, schedule });
    assert_eq!(role_rights::in_force(&mut *pool.acquire().await?, at(NOW)?).await?, RoleRights::STARTING);
    Ok(())
}

/// Sans attente réglée, tout vaut tout de suite ; chaque droit est au journal ; administrateur et propriétaire prévenus, pas
/// l'agent. Les 14 droits d'un coup tiennent dans une ligne du journal.
#[tokio::test]
async fn ac_p2_t39_change_applies_is_journaled_and_told() -> R {
    let (pool, _db) = testkit::db::shipped().await?;
    accounts(&pool).await?;
    let wanted = rules(&[Right::SharedMacros, Right::AuditLog], &all(), 0)?;
    assert_eq!(save(&pool, wanted, 0, NOW).await?, Saved::Changed);
    assert_eq!(stored(&pool).await?, StoredRights { version: 1, schedule: Schedule { current: wanted, next: None } });
    let line = json!({"setting": "role_rights", "role": "agent", "tag_catalog": "removed", "bot_edit": "removed",
        "kb_edit": "removed", "reception": "removed", "audit_log": "given"});
    assert_eq!(traces(&pool).await?, (vec![line], vec![OWNER.to_string(), ADMIN.to_string()]));
    // La même demande ne laisse aucune trace ; une page périmée est refusée.
    assert_eq!(save(&pool, wanted, 1, NOW).await?, Saved::Unchanged);
    for seen in [0, 2] {
        let refused = save_signed(&pool, ReauthPurpose::SensitiveSettings, (RoleRules::STARTING, seen), NOW).await?;
        assert!(matches!(refused, Err(RulesError::Stale)), "{seen}");
    }
    assert_eq!(traces(&pool).await?.0.len(), 1);
    assert_eq!(save(&pool, rules(&[], &[], 0)?, 1, NOW).await?, Saved::Changed);
    let lines = traces(&pool).await?.0;
    assert_eq!(lines.last().and_then(Value::as_object).map(serde_json::Map::len), Some(16));
    Ok(())
}

/// Attente cochée : l'ajout attend, le retrait non ; le journal le dit. Remplacer ce qui attend se voit au journal.
#[tokio::test]
async fn ac_p2_t39_chosen_wait_is_kept_in_base() -> R {
    let (pool, _db) = testkit::db::shipped().await?;
    accounts(&pool).await?;
    let base = rules(&[Right::TagCatalog], &all(), 5)?;
    assert_eq!(save(&pool, base, 0, NOW).await?, Saved::Changed);
    let wait = json!({"setting": "role_rights_wait_hours", "from": 0, "to": 5, "waits": false});
    let first = traces(&pool).await?.0;
    assert_eq!(first.last(), Some(&wait));

    let wanted = rules(&[Right::AuditLog], &all(), 3)?;
    assert_eq!(save(&pool, wanted, 1, NOW).await?, Saved::Changed);
    let current = rules(&[], &all(), 5)?;
    let schedule = Schedule { current, next: Some((wanted, at(NOW + 5 * HOUR)?)) };
    assert_eq!(stored(&pool).await?, StoredRights { version: 2, schedule });
    let lines = traces(&pool).await?.0;
    let agent = json!({"setting": "role_rights", "role": "agent", "tag_catalog": "removed", "audit_log": "waits"});
    let wait = json!({"setting": "role_rights_wait_hours", "from": 5, "to": 3, "waits": true});
    assert_eq!(lines.get(first.len()..), Some(&[agent, wait][..]), "rien n'attendait : rien d'abandonné");
    let mut conn = pool.acquire().await?;
    assert_eq!(role_rights::in_force(&mut conn, at(NOW + 5 * HOUR - 1)?).await?, current.rights);
    assert_eq!(role_rights::in_force(&mut conn, at(NOW + 5 * HOUR)?).await?, wanted.rights);

    // Abandonner l'ajout : redemander ce qui vaut déjà.
    let before = traces(&pool).await?;
    assert_eq!(save(&pool, current, 2, NOW + 1).await?, Saved::Changed);
    let after = traces(&pool).await?;
    assert_eq!(after.0.get(before.0.len()..), Some(&[json!({"setting": "role_rights", "cancelled": true})][..]));
    assert_eq!(after.1.len(), before.1.len() + 2);
    assert_eq!(stored(&pool).await?.schedule, Schedule { current, next: None });
    Ok(())
}

/// Sans signature pour ce geste, ou pour un propriétaire retiré entre-temps : refusé, rien n'est écrit.
#[tokio::test]
async fn ac_p2_t39_needs_the_owners_key() -> R {
    let (pool, _db) = testkit::db::shipped().await?;
    accounts(&pool).await?;
    let wanted = rules(&all(), &all(), 0)?;
    let refused = save_signed(&pool, ReauthPurpose::ManageTeam, (wanted, 0), NOW).await?;
    assert!(matches!(refused, Err(RulesError::Reauth)));
    sqlx::query("UPDATE agents SET role = 'admin' WHERE id = $1::uuid").bind(OWNER).execute(&pool).await?;
    let refused = save_signed(&pool, ReauthPurpose::SensitiveSettings, (wanted, 0), NOW).await?;
    assert!(matches!(refused, Err(RulesError::Reauth)));
    assert_eq!((stored(&pool).await?.version, traces(&pool).await?.0.len()), (0, 0));
    Ok(())
}

/// Compte bloqué après un changement (G6) : il ne donne aucun droit par le tableau, mais il peut encore en retirer.
#[tokio::test]
async fn ac_p2_t39_locked_owner_only_removes() -> R {
    let (pool, _db) = testkit::db::shipped().await?;
    accounts(&pool).await?;
    sqlx::query(
        "UPDATE service_settings SET bot_lockout_on = true, bot_lockout_hours = 5, bot_second_person = 'risky'",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "UPDATE agents SET security_changed_at = to_timestamp(0) + $1 * interval '1 microsecond' WHERE id = $2::uuid",
    )
    .bind(NOW)
    .bind(OWNER)
    .execute(&pool)
    .await?;
    let purpose = ReauthPurpose::SensitiveSettings;
    let start = RoleRights::STARTING;
    let has = |right: &Right| start.agent_has(*right);
    let mut agent: Vec<Right> = all().into_iter().filter(has).collect();
    agent.push(Right::BulkReply);
    let refused = save_signed(&pool, purpose, (rules(&agent, &all(), 0)?, 0), NOW + 1).await?;
    assert!(matches!(refused, Err(RulesError::Locked)), "{refused:?}");
    let fewer = rules(&[Right::TagCatalog], &all(), 0)?;
    assert_eq!(save(&pool, fewer, 0, NOW + 1).await?, Saved::Changed);
    assert_eq!(save(&pool, rules(&agent, &all(), 0)?, 1, NOW + 5 * HOUR).await?, Saved::Changed, "blocage fini");
    Ok(())
}

/// Un geste qui relit son droit pendant qu'un propriétaire le retire attend la fin du retrait, puis est refusé.
#[tokio::test]
async fn ac_p2_t39_a_gesture_waits_for_a_removal_in_progress() -> R {
    let (pool, _db) = testkit::db::shipped().await?;
    accounts(&pool).await?;
    set(&pool, "{manage_team,tag_catalog}", "{manage_team,tag_catalog}").await?;
    let mut removal = pool.begin().await?;
    sqlx::query("UPDATE role_rights SET agent_rights = '{}'").execute(&mut *removal).await?;
    let (cap, other) = (manager(AGENT, Role::Agent)?, AgentId::parse(OTHER)?);
    let gesture = async {
        let mut conn = pool.acquire().await?;
        let give = [(Extra::TagCatalog, GrantLength::FOREVER)];
        R::Ok(team::grant(&mut conn, &cap, other, &give, at(NOW)?).await)
    };
    let commit = async {
        let waiting =
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'";
        for _ in 0..200 {
            if sqlx::query_scalar::<_, i64>(waiting).fetch_one(&pool).await? > 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        removal.commit().await?;
        R::Ok(())
    };
    let (done, ()) = tokio::try_join!(gesture, commit)?;
    assert!(matches!(done, Err(TeamError::Stale)), "{done:?}");
    Ok(())
}

/// La base refuse ce que le domaine refuse, et l'application ne crée ni ne supprime la ligne.
#[tokio::test]
async fn ac_p2_t39_base_refuses_an_impossible_table() -> R {
    let (pool, _db) = testkit::db::shipped().await?;
    let mut conn = pool.acquire().await?;
    for bad in [
        "UPDATE role_rights SET admin_rights = admin_rights || '{data_export}'",
        "UPDATE role_rights SET agent_rights = agent_rights || '{manage_admins}'",
        "UPDATE role_rights SET admin_rights = '{}'",
        "UPDATE role_rights SET agent_rights = '{bot_publish}'",
        "UPDATE role_rights SET agent_rights = '{kb_publish}'",
        "UPDATE role_rights SET agent_rights = '{}', admin_rights = '{bot_publish}'",
        "UPDATE role_rights SET agent_rights = '{}', admin_rights = '{kb_publish}'",
        "UPDATE role_rights SET agent_rights = ARRAY[NULL]::text[]",
        "UPDATE role_rights SET wait_hours = 0",
        "UPDATE role_rights SET wait_hours = 169",
        "UPDATE role_rights SET next_at = now()",
        "UPDATE role_rights SET next_wait_hours = 5",
        "UPDATE role_rights SET next_at = now(), next_agent_rights = '{settings}', next_admin_rights = '{}'",
        "UPDATE role_rights SET next_at = now(), next_agent_rights = '{}', next_admin_rights = '{data_export}'",
        "UPDATE role_rights SET next_at = now(), next_agent_rights = '{}', next_admin_rights = '{bot_publish}'",
        "UPDATE role_rights SET next_at = now(), next_agent_rights = '{}', next_admin_rights = '{kb_publish}'",
    ] {
        assert_eq!(as_role(&mut conn, "app_rw", bad).await?.as_deref(), Some(CHECK_VIOLATION), "{bad}");
    }
    for bad in
        ["DELETE FROM role_rights", "INSERT INTO role_rights DEFAULT VALUES", "UPDATE role_rights SET singleton = true"]
    {
        assert_eq!(as_role(&mut conn, "app_rw", bad).await?.as_deref(), Some(INSUFFICIENT_PRIVILEGE), "{bad}");
    }
    Ok(())
}

async fn set(pool: &PgPool, agent: &str, admin: &str) -> R {
    sqlx::query("UPDATE role_rights SET agent_rights = $1::text[], admin_rights = $2::text[], next_at = NULL, next_agent_rights = NULL, next_admin_rights = NULL")
        .bind(agent)
        .bind(admin)
        .execute(pool)
        .await?;
    Ok(())
}

/// Qui gère l'équipe d'après sa session, comme si le tableau l'avait permis à son ouverture.
fn manager(who: &str, role: Role) -> R<CanManageTeam> {
    let principal: Principal =
        testkit::principal_with_table(AgentId::parse(who)?, role, RoleRights::new(&all(), &all())?)?;
    Ok(can_manage_team(&principal)?)
}

/// Un agent à qui « gérer l'équipe » est coché : seulement les agents et observateurs, seulement les droits de son rôle ;
/// relu en base à chaque geste, donc refusé dès que la case est décochée.
#[tokio::test]
async fn ac_p2_t39_agent_manages_the_team_within_its_own_rights() -> R {
    let (pool, _db) = testkit::db::shipped().await?;
    accounts(&pool).await?;
    let (now, other, cap) = (at(NOW)?, AgentId::parse(OTHER)?, manager(AGENT, Role::Agent)?);
    let mut conn = pool.acquire().await?;
    let give = |extra| [(extra, GrantLength::FOREVER)];
    // La session le croyait permis ; la base dit non.
    let refused = team::grant(&mut conn, &cap, other, &give(Extra::TagCatalog), now).await;
    assert!(matches!(refused, Err(TeamError::Stale)), "{refused:?}");
    assert!(matches!(team::set_disabled(&mut conn, &cap, other, true, now).await, Err(TeamError::Stale)));

    set(&pool, "{manage_team,tag_catalog}", "{manage_team,tag_catalog,bulk_reply}").await?;
    team::grant(&mut conn, &cap, other, &give(Extra::TagCatalog), now).await?;
    // Un droit qu'il n'a pas par son rôle, même donné à lui en plus, ne se donne pas.
    sqlx::query("INSERT INTO agent_grants VALUES ($1::uuid, 'bulk_reply', $2::uuid, now(), NULL)")
        .bind(AGENT)
        .bind(ADMIN)
        .execute(&pool)
        .await?;
    let refused = team::grant(&mut conn, &cap, other, &give(Extra::BulkReply), now).await;
    assert!(matches!(refused, Err(TeamError::Refused(ManageError::NotAllowed))), "{refused:?}");
    // L'administrateur, lui, l'a par son rôle ; retirer reste permis à l'agent.
    team::grant(&mut conn, &manager(ADMIN, Role::Admin)?, other, &give(Extra::BulkReply), now).await?;
    team::revoke(&mut conn, &cap, other, Extra::BulkReply, now).await?;
    let refused = team::set_role(&mut conn, &cap, AgentId::parse(ADMIN)?, Role::Agent, now).await;
    assert!(matches!(refused, Err(TeamError::Refused(ManageError::NotAllowed))));
    let refused = team::set_role(&mut conn, &cap, other, Role::Admin, now).await;
    assert!(matches!(refused, Err(TeamError::Refused(ManageError::NotAllowed))));

    // Un administrateur à qui l'équipe est retirée est refusé aussitôt.
    set(&pool, "{}", "{tag_catalog}").await?;
    let refused = team::revoke(&mut conn, &manager(ADMIN, Role::Admin)?, other, Extra::TagCatalog, now).await;
    assert!(matches!(refused, Err(TeamError::Stale)), "{refused:?}");
    Ok(())
}

/// Un lien d'invitation ne vaut que si son auteur gère encore l'équipe, selon le tableau à l'instant de l'acceptation.
#[tokio::test]
async fn ac_p2_t39_invitation_follows_the_table() -> R {
    let (pool, _db) = testkit::db::shipped().await?;
    accounts(&pool).await?;
    let mut conn = pool.acquire().await?;
    let acceptable = "SELECT agent_invitation_acceptable(i, to_timestamp(0) + ($1 / 1000000) * interval '1 second') FROM agent_invitations i WHERE created_by = $2::uuid";
    for (who, role, token) in [(ADMIN, Role::Viewer, 1u8), (AGENT, Role::Agent, 2), (OWNER, Role::Admin, 3)] {
        let email = EmailAddress::parse(&format!("i{token}@example.org"))?;
        let hash = TokenHash::of_token(&[token; 32]);
        invitations::create(&mut conn, &hash, &email, role, AgentId::parse(who)?, at(NOW)?).await?;
    }
    let mut check = async |when: i64| -> R<[bool; 3]> {
        let mut found = [false; 3];
        for (slot, who) in found.iter_mut().zip([OWNER, ADMIN, AGENT]) {
            *slot = sqlx::query_scalar(acceptable).bind(when).bind(who).fetch_one(&mut *conn).await?;
        }
        Ok(found)
    };
    assert_eq!(check(NOW).await?, [true, true, false], "valeurs de départ");
    set(&pool, "{manage_team}", "{manage_team}").await?;
    assert_eq!(check(NOW).await?, [true, true, true]);
    set(&pool, "{}", "{}").await?;
    assert_eq!(check(NOW).await?, [true, false, false]);
    sqlx::query(
        "UPDATE role_rights SET next_agent_rights = '{manage_team}', next_admin_rights = '{manage_team}',
           next_at = to_timestamp($1)",
    )
    .bind(1_800_000_000 + 3600)
    .execute(&pool)
    .await?;
    assert_eq!(check(NOW + HOUR - 1_000_000).await?, [true, false, false]);
    assert_eq!(check(NOW + HOUR).await?, [true, true, true]);
    // Un agent qui gère l'équipe ne nomme jamais un administrateur, même par un lien écrit autrement.
    sqlx::query("UPDATE agent_invitations SET role = 'admin'").execute(&pool).await?;
    assert_eq!(check(NOW + HOUR).await?, [true, false, false]);
    Ok(())
}

/// Un tableau illisible arrête le geste au lieu de donner un droit deviné.
#[tokio::test]
async fn ac_p2_t39_unreadable_table_gives_nothing() -> R {
    let (pool, _db) = testkit::db::shipped().await?;
    sqlx::raw_sql("DELETE FROM role_rights").execute(&pool).await?;
    let read = role_rights::in_force(&mut *pool.acquire().await?, at(NOW)?).await;
    assert!(read.is_err());
    Ok(())
}

/// Un tableau que la base ne rend pas : l'erreur garde son code SQL, pour l'alerte, et rien ne change.
#[tokio::test]
async fn ac_p2_t39_unreadable_table_keeps_the_sql_code() -> R {
    let (pool, _db) = testkit::db::shipped().await?;
    accounts(&pool).await?;
    sqlx::query("ALTER TABLE role_rights RENAME COLUMN next_wait_hours TO autre").execute(&pool).await?;
    let refused = save(&pool, rules(&[], &all(), 0)?, 0, NOW).await;
    let refused = refused.err().ok_or("enregistré")?.to_string();
    assert!(refused.contains("42703"), "{refused}");
    Ok(())
}
