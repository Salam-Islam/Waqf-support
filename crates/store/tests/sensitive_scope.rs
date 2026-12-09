//! P1-T8a : une conversation sensible n'est visible que de l'admin et de la personne assignée, à chaque requête de lecture.
//! Données inventées.

use domain::authz::ReadScope;
use domain::inbox::InboxView;
use domain::{AgentId, ConversationNumber};
use sqlx::PgPool;
use store::inbox::{conversation, counts, list, recent_requests};
use store::reply::find;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn agent(pool: &PgPool, email: &str) -> TestResult<AgentId> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, 'Agent', 'agent') RETURNING id::text",
    )
    .bind(email)
    .fetch_one(pool)
    .await?;
    Ok(AgentId::parse(&id)?)
}

/// Une conversation sensible ouverte, assignée à `assignee` ; renvoie (numéro, id). Un second contact-conversation
/// ordinaire du même contact est créée pour « autres demandes ».
async fn setup(pool: &PgPool, assignee: Option<AgentId>) -> TestResult<(ConversationNumber, String, String)> {
    let contact: String = sqlx::query_scalar("INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id::text")
        .fetch_one(pool)
        .await?;
    let sql = "INSERT INTO conversations (contact_id, channel, subject, status, status_since, sensitive, assignee_id)
               VALUES ($1::uuid, 'email', $2, 'open', now(), $3, $4::uuid) RETURNING number, id::text";
    let (number, id): (i64, String) = sqlx::query_as(sql)
        .bind(&contact)
        .bind("secret")
        .bind(true)
        .bind(assignee.map(|a| a.to_string()))
        .fetch_one(pool)
        .await?;
    let (_, other): (i64, String) =
        sqlx::query_as(sql).bind(&contact).bind("ordinaire").bind(false).bind(None::<String>).fetch_one(pool).await?;
    Ok((ConversationNumber::new(u64::try_from(number)?)?, id, other))
}

async fn seen(pool: &PgPool, scope: ReadScope, me: AgentId, n: ConversationNumber, id: &str) -> TestResult<[bool; 6]> {
    let mut conn = pool.acquire().await?;
    let page = conversation(&mut conn, n, scope, me).await?.is_some();
    let listed = list(&mut conn, InboxView::Sensitive, scope, me, None, None).await?.rows.len() == 1;
    let in_open = list(&mut conn, InboxView::Open, scope, me, None, None).await?.rows.len() == 2;
    let counted = counts(&mut conn, scope, me).await?.sensitive == 1;
    let found = find(pool, n, scope, me).await?.is_some();
    let other_id: String =
        sqlx::query_scalar("SELECT id::text FROM conversations WHERE id <> $1::uuid").bind(id).fetch_one(pool).await?;
    // Depuis la conversation ordinaire, la sensible est-elle listée parmi les « autres demandes » ?
    let recent = recent_requests(&mut conn, &other_id, scope, me).await?.len() == 1;
    Ok([page, listed, in_open, counted, found, recent])
}

#[sqlx::test]
async fn ac_p1_t8a_unassigned_agent_sees_nothing_of_sensitive(pool: PgPool) -> TestResult {
    let owner = agent(&pool, "a@example.org").await?;
    let other = agent(&pool, "b@example.org").await?;
    let (n, id, _) = setup(&pool, Some(owner)).await?;
    assert_eq!(seen(&pool, ReadScope::AssignedSensitive, other, n, &id).await?, [false; 6]);
    Ok(())
}

#[sqlx::test]
async fn ac_p1_t8a_unassigned_sensitive_hidden_from_every_agent(pool: PgPool) -> TestResult {
    let other = agent(&pool, "b@example.org").await?;
    let (n, id, _) = setup(&pool, None).await?;
    assert_eq!(seen(&pool, ReadScope::AssignedSensitive, other, n, &id).await?, [false; 6]);
    Ok(())
}

#[sqlx::test]
async fn ac_p1_t8a_assigned_agent_sees_own_sensitive(pool: PgPool) -> TestResult {
    let owner = agent(&pool, "a@example.org").await?;
    let (n, id, _) = setup(&pool, Some(owner)).await?;
    assert_eq!(seen(&pool, ReadScope::AssignedSensitive, owner, n, &id).await?, [true; 6]);
    Ok(())
}

#[sqlx::test]
async fn ac_p1_t8a_admin_sees_all_sensitive(pool: PgPool) -> TestResult {
    let admin = agent(&pool, "c@example.org").await?;
    let (n, id, _) = setup(&pool, None).await?;
    assert_eq!(seen(&pool, ReadScope::All, admin, n, &id).await?, [true; 6]);
    Ok(())
}

#[sqlx::test]
async fn ac_p1_t8a_viewer_never_sees_sensitive_even_assigned(pool: PgPool) -> TestResult {
    let viewer = agent(&pool, "d@example.org").await?;
    let (n, id, _) = setup(&pool, Some(viewer)).await?;
    assert_eq!(seen(&pool, ReadScope::NonSensitive, viewer, n, &id).await?, [false; 6]);
    Ok(())
}
