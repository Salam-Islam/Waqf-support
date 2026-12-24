//! P2-T25a (F-COLLAB-6) : équipes en base, changées par qui en a le droit, au journal. Données inventées.

use domain::authz::{CanChangeSettings, can_change_settings};
use domain::role::Role;
use domain::routing::RoutingName;
use domain::{AgentId, limits};
use sqlx::PgPool;
use store::teams::{self, Team, TeamError};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn agent(pool: &PgPool, name: &str, role: &str) -> R<AgentId> {
    let insert = "INSERT INTO agents (email, display_name, role)
                  VALUES ($1 || '@example.org', $1, $2::agent_role) RETURNING id::text";
    let id: String = sqlx::query_scalar(insert).bind(name).bind(role).fetch_one(pool).await?;
    Ok(AgentId::parse(&id)?)
}

fn cap(admin: AgentId) -> R<CanChangeSettings> {
    Ok(can_change_settings(&testkit::active_principal(admin, Role::Admin)?)?)
}

fn name(text: &str) -> R<RoutingName> {
    Ok(RoutingName::parse(text).ok_or("nom refusé")?)
}

async fn journal(pool: &PgPool) -> R<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT concat_ws(' ', action, details->>'renamed', details->>'added', details->>'removed')
         FROM audit.audit_log WHERE action LIKE 'team.group.%' ORDER BY seq",
    )
    .fetch_all(pool)
    .await?)
}

#[tokio::test]
async fn ac_p2_t25_team_saved_changed_and_retired_once() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (a, b, admin) =
        (agent(&pool, "a", "agent").await?, agent(&pool, "b", "agent").await?, agent(&pool, "c", "admin").await?);
    let viewer = agent(&pool, "v", "viewer").await?;
    let (cap, mut conn) = (cap(admin)?, pool.acquire().await?);
    teams::create(&mut conn, &cap, &name("Écrans")?, &[a, b]).await?;
    let [team] = teams::list(&mut conn).await?.try_into().map_err(|_| "une équipe")?;
    let mut members = vec![a, b];
    members.sort_by_key(AgentId::as_uuid);
    assert_eq!(team, Team { id: team.id, name: "Écrans".into(), version: 1, members });

    let same = [a, b];
    teams::update(&mut conn, &cap, (team.id, 1), &name("Écrans")?, &same).await?;
    assert_eq!(teams::list(&mut conn).await?, std::slice::from_ref(&team), "rien de changé, rien d'écrit");
    let taken = teams::create(&mut conn, &cap, &name("écrans")?, &[]).await;
    assert!(matches!(taken, Err(TeamError::NameTaken)), "{taken:?}");
    let refused = teams::update(&mut conn, &cap, (team.id, 1), &name("Écrans")?, &[a, viewer]).await;
    assert!(matches!(refused, Err(TeamError::MemberUnavailable)), "{refused:?}");
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid").bind(b.to_string()).execute(&pool).await?;
    let refused = teams::create(&mut conn, &cap, &name("Autre")?, &[b]).await;
    assert!(matches!(refused, Err(TeamError::MemberUnavailable)), "désactivé : {refused:?}");
    sqlx::query("UPDATE agents SET disabled_at = NULL WHERE id = $1::uuid").bind(b.to_string()).execute(&pool).await?;
    // Un seul des trois changements à la fois : nom, retrait, ajout.
    teams::update(&mut conn, &cap, (team.id, 1), &name("Télés")?, &same).await?;
    teams::update(&mut conn, &cap, (team.id, 2), &name("Télés")?, &[a]).await?;
    teams::update(&mut conn, &cap, (team.id, 3), &name("Télés")?, &same).await?;
    let stale = teams::update(&mut conn, &cap, (team.id, 3), &name("Télés")?, &[]).await;
    assert!(matches!(stale, Err(TeamError::Stale)), "{stale:?}");
    let stale = teams::retire(&mut conn, &cap, team.id, 3).await;
    assert!(matches!(stale, Err(TeamError::Stale)), "{stale:?}");
    teams::retire(&mut conn, &cap, team.id, 4).await?;
    assert_eq!(teams::list(&mut conn).await?, []);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM team_members").fetch_one(&pool).await?;
    assert_eq!(left, 0);
    let expected = [
        "team.group.created 2",
        "team.group.updated 1 0 0",
        "team.group.updated 0 0 1",
        "team.group.updated 0 1 0",
        "team.group.retired",
    ];
    assert_eq!(journal(&pool).await?, expected);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t25_teams_in_service_are_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (cap, mut conn) = (cap(agent(&pool, "c", "admin").await?)?, pool.acquire().await?);
    let max = limits::TEAMS_MAX;
    // Une équipe retirée ne compte pas.
    sqlx::query("INSERT INTO teams (name, retired_at) SELECT 'e' || n, CASE n WHEN 1 THEN now() END FROM generate_series(1, $1) n")
        .bind(i32::try_from(max)?)
        .execute(&pool)
        .await?;
    teams::create(&mut conn, &cap, &name("dernière")?, &[]).await?;
    assert_eq!(teams::list(&mut conn).await?.len(), max);
    let full = teams::create(&mut conn, &cap, &name("de trop")?, &[]).await;
    assert!(matches!(full, Err(TeamError::Full)), "{full:?}");
    Ok(())
}

/// Renommer vers un nom pris est refusé ; deux créations au même moment ne dépassent pas le plafond.
#[tokio::test]
async fn ac_p2_t25_name_and_ceiling_hold_against_another_team() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (cap, mut conn) = (cap(agent(&pool, "c", "admin").await?)?, pool.acquire().await?);
    teams::create(&mut conn, &cap, &name("a")?, &[]).await?;
    teams::create(&mut conn, &cap, &name("b")?, &[]).await?;
    let first = teams::list(&mut conn).await?.into_iter().next().ok_or("équipe")?;
    let taken = teams::update(&mut conn, &cap, (first.id, 1), &name("B")?, &[]).await;
    assert!(matches!(taken, Err(TeamError::NameTaken)), "{taken:?}");
    sqlx::query("INSERT INTO teams (name) SELECT 'e' || n FROM generate_series(4, $1) n")
        .bind(i32::try_from(limits::TEAMS_MAX)?)
        .execute(&pool)
        .await?;
    let (mut other, x, y) = (pool.acquire().await?, name("x")?, name("y")?);
    let both = tokio::join!(teams::create(&mut conn, &cap, &x, &[]), teams::create(&mut other, &cap, &y, &[]));
    assert!(matches!(both, (Ok(()), Err(TeamError::Full)) | (Err(TeamError::Full), Ok(()))), "{both:?}");
    Ok(())
}
