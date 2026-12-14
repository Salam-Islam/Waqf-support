//! P1-T14 : filtres de la liste de l'inbox par agent et par ancienneté, au niveau de la requête. Données inventées.

use domain::inbox::{AssigneeFilter, InboxView};
use domain::{AgentId, Timestamp};
use sqlx::PgPool;
use store::inbox::{self, ListFilter};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ME: &str = "0190a8f0-0000-7000-8000-00000000000a";
const OTHER: &str = "0190a8f0-0000-7000-8000-00000000000b";
const NOW: i64 = 1_796_205_600_000_000;

/// Une demande ouverte, assignée ou non, créée `age` secondes avant `NOW` ; renvoie son numéro.
async fn conv(pool: &PgPool, assignee: Option<&str>, age: i64) -> TestResult<i64> {
    Ok(sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since, assignee_id, created_at)
         SELECT c.id, 'email', 'open', now(), $1::uuid, to_timestamp($2::bigint) FROM c RETURNING number",
    )
    .bind(assignee)
    .bind(NOW / 1_000_000 - age)
    .fetch_one(pool)
    .await?)
}

async fn numbers(pool: &PgPool, filter: ListFilter) -> TestResult<Vec<i64>> {
    let mut conn = pool.acquire().await?;
    let page = inbox::list(&mut conn, InboxView::Open, AgentId::parse(ME)?, None, filter).await?;
    let mut numbers: Vec<i64> = page.rows.iter().map(|row| row.number).collect();
    numbers.sort_unstable();
    Ok(numbers)
}

#[sqlx::test]
async fn ac_p1_t14_list_filters_by_agent_and_age(pool: PgPool) -> TestResult {
    for (id, email) in [(ME, "moi@example.org"), (OTHER, "autre@example.org")] {
        sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, $2, 'Agent', 'agent')")
            .bind(id)
            .bind(email)
            .execute(&pool)
            .await?;
    }
    let mine = conv(&pool, Some(ME), 10).await?;
    let hers = conv(&pool, Some(OTHER), 3600).await?;
    let nobody = conv(&pool, None, 7200).await?;
    // Nommable dans le filtre : un rôle qui traite les demandes, même désactivé ; jamais un lecteur ni un inconnu.
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role, disabled_at) VALUES
         ('0190a8f0-0000-7000-8000-00000000000c', 'lecteur@example.org', 'Lecteur', 'viewer', NULL),
         ('0190a8f0-0000-7000-8000-00000000000d', 'partie@example.org', 'Partie', 'kb_editor', now())",
    )
    .execute(&pool)
    .await?;
    let mut conn = pool.acquire().await?;
    let mut names = Vec::new();
    for id in [
        ME,
        "0190a8f0-0000-7000-8000-00000000000c",
        "0190a8f0-0000-7000-8000-00000000000d",
        "0190a8f0-0000-7000-8000-00000000000e",
    ] {
        names.push(store::agents::assignee_name(&mut conn, AgentId::parse(id)?).await?);
    }
    assert_eq!(names, [Some("Agent".to_owned()), None, Some("Partie".to_owned()), None]);
    drop(conn);
    let by = |assignee| ListFilter { assignee: Some(assignee), ..ListFilter::default() };
    assert_eq!(numbers(&pool, ListFilter::default()).await?, [mine, hers, nobody]);
    assert_eq!(numbers(&pool, by(AssigneeFilter::Me)).await?, [mine]);
    assert_eq!(numbers(&pool, by(AssigneeFilter::Unassigned)).await?, [nobody]);
    assert_eq!(numbers(&pool, by(AssigneeFilter::Agent(AgentId::parse(OTHER)?))).await?, [hers]);
    assert_eq!(numbers(&pool, by(AssigneeFilter::Agent(AgentId::parse(ME)?))).await?, [mine]);
    // Créée strictement avant l'instant donné : l'instant exact n'est pas « plus ancien ».
    let before = |age: i64| -> TestResult<ListFilter> {
        let at = Timestamp::from_unix_micros(NOW - age * 1_000_000)?;
        Ok(ListFilter { created_before: Some(at), ..ListFilter::default() })
    };
    assert_eq!(numbers(&pool, before(3600)?).await?, [nobody]);
    assert_eq!(numbers(&pool, before(3599)?).await?, [hers, nobody]);
    assert_eq!(numbers(&pool, before(0)?).await?, [mine, hers, nobody]);
    let both = ListFilter { assignee: Some(AssigneeFilter::Unassigned), ..before(7200)? };
    assert!(numbers(&pool, both).await?.is_empty());
    Ok(())
}
