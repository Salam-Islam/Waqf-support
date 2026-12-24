//! Présence d'un agent (P1-T13a, F-COLLAB-6), en base : le choix, son retour, et un journal sans doublon. Données inventées.

use domain::AgentId;
use domain::authz::can_assign;
use domain::role::Role;
use domain::routing::Availability;
use store::agents::{name_and_availability, set_availability};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[tokio::test]
async fn ac_p1_t13a_availability_saved_and_journaled_once() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'Aïcha', 'agent') RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let agent = AgentId::parse(&id)?;
    let cap = can_assign(&testkit::active_principal(agent, Role::Agent)?)?;
    let mut conn = pool.acquire().await?;
    assert_eq!(name_and_availability(&mut conn, agent).await?, Some(("Aïcha".to_owned(), Availability::Here)));
    for (to, lines) in [(Availability::Away, 1), (Availability::Away, 1), (Availability::Here, 2)] {
        set_availability(&mut conn, &cap, to).await?;
        assert_eq!(name_and_availability(&mut conn, agent).await?, Some(("Aïcha".to_owned(), to)));
        let journal: Vec<String> = sqlx::query_scalar(
            "SELECT details->>'to' FROM audit.audit_log WHERE action = 'agent.availability' ORDER BY seq",
        )
        .fetch_all(&mut *conn)
        .await?;
        assert_eq!((journal.len(), journal.last().map(String::as_str)), (lines, Some(to.as_str())));
    }
    Ok(())
}
