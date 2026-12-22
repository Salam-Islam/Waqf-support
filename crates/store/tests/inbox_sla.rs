//! P2-T4c (F-SLA-1, F-INBOX-1) : échéances de première réponse et de résolution par priorité, vues « En retard » et
//! « Bientôt en retard ». Données inventées.

use domain::conversation::Priority;
use domain::inbox::InboxView;
use domain::sla::{SlaPolicy, SlaTargets};
use domain::{AgentId, Timestamp};
use sqlx::PgPool;
use store::inbox::{self, ListFilter, SlaClock};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ME: &str = "0190a8f0-0000-7000-8000-00000000000a";
const NOW_S: i64 = 1_796_205_600;
const HOUR_S: i64 = 3_600;

fn clock(policy: SlaPolicy) -> TestResult<SlaClock> {
    Ok(SlaClock { policy, now: Timestamp::from_unix_micros(NOW_S * 1_000_000)? })
}

async fn agent(pool: &PgPool) -> TestResult {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'moi@example.org', 'Agent', 'agent')",
    )
    .bind(ME)
    .execute(pool)
    .await?;
    Ok(())
}

/// Une demande au statut et à la priorité donnés, ouverte `age_s` secondes avant l'instant de lecture ; son numéro.
async fn conv(pool: &PgPool, status: &str, priority: &str, age_s: i64) -> TestResult<i64> {
    Ok(sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since, snoozed_until, priority, created_at)
         SELECT c.id, 'email', $1::conv_status, now(), CASE WHEN $1 = 'snoozed' THEN now() + interval '1 day' END,
                $2::conv_priority, to_timestamp($3::bigint) FROM c RETURNING number",
    )
    .bind(status)
    .bind(priority)
    .bind(NOW_S - age_s)
    .fetch_one(pool)
    .await?)
}

/// Une réponse publique de l'agent, à l'état d'envoi donné.
async fn reply(pool: &PgPool, number: i64, delivery: &str) -> TestResult {
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
         SELECT id, 'public_reply', $2::uuid, 'Texte', $3::message_delivery FROM conversations WHERE number = $1",
    )
    .bind(number)
    .bind(ME)
    .bind(delivery)
    .execute(pool)
    .await?;
    Ok(())
}

/// Le journal dit que la demande a été résolue une fois (puis rouverte par le contact).
async fn resolved_once(pool: &PgPool, number: i64) -> TestResult {
    sqlx::query(
        "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, actor_id)
         SELECT id, 'StatusChanged', '{\"status\": \"resolved\"}', 'agent', $2::uuid FROM conversations WHERE number = $1",
    )
    .bind(number)
    .bind(ME)
    .execute(pool)
    .await?;
    Ok(())
}

async fn listed(pool: &PgPool, view: InboxView, sla: SlaClock) -> TestResult<Vec<(i64, Option<String>)>> {
    let mut conn = pool.acquire().await?;
    let page = inbox::list(&mut conn, view, AgentId::parse(ME)?, None, ListFilter::default(), sla).await?;
    let mut rows: Vec<(i64, Option<String>)> = page.rows.into_iter().map(|row| (row.number, row.sla)).collect();
    rows.sort_unstable();
    Ok(rows)
}

fn numbers(rows: &[(i64, Option<String>)]) -> Vec<i64> {
    rows.iter().map(|(number, _)| *number).collect()
}

/// F-SLA-1 : sans réponse, 24 h après l'ouverture la demande est en retard (l'instant exact compris) ; dans les 4 h
/// qui précèdent, bientôt en retard ; avant, ni l'un ni l'autre.
#[tokio::test]
async fn ac_p2_t4_first_response_deadline_marks_late_and_soon() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    agent(&pool).await?;
    let late = conv(&pool, "open", "normal", 24 * HOUR_S).await?;
    let soon = conv(&pool, "open", "normal", 20 * HOUR_S).await?;
    let fresh = conv(&pool, "open", "normal", 20 * HOUR_S - 1).await?;
    let sla = clock(SlaPolicy::default())?;
    assert_eq!(numbers(&listed(&pool, InboxView::Late, sla).await?), [late]);
    assert_eq!(numbers(&listed(&pool, InboxView::Soon, sla).await?), [soon]);
    let marks = listed(&pool, InboxView::Open, sla).await?;
    let expected = [(late, Some("late".to_owned())), (soon, Some("soon".to_owned())), (fresh, None)];
    assert_eq!(marks, expected, "la marque suit la demande dans toutes les vues");
    Ok(())
}

/// Une réponse partie (en file, envoyée, ou retenue en marche parallèle) met fin à l'échéance de première réponse ;
/// une réponse en échec ou annulée, non : elle n'a pas atteint le contact.
#[tokio::test]
async fn ac_p2_t4_first_reply_ends_first_response_deadline() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    agent(&pool).await?;
    let mut answered = Vec::new();
    for delivery in ["queued", "sent", "held"] {
        let number = conv(&pool, "open", "normal", 25 * HOUR_S).await?;
        reply(&pool, number, delivery).await?;
        answered.push(number);
    }
    let failed = conv(&pool, "open", "normal", 25 * HOUR_S).await?;
    reply(&pool, failed, "failed").await?;
    let cancelled = conv(&pool, "open", "normal", 25 * HOUR_S).await?;
    reply(&pool, cancelled, "cancelled").await?;
    let sla = clock(SlaPolicy::default())?;
    assert_eq!(numbers(&listed(&pool, InboxView::Late, sla).await?), [failed, cancelled]);
    Ok(())
}

/// L'échéance de résolution (72 h) court tant que la demande n'a jamais été résolue ; une demande résolue puis
/// rouverte a déjà eu sa résolution et n'est plus en retard pour elle.
#[tokio::test]
async fn ac_p2_t4_resolution_deadline_until_first_resolution() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    agent(&pool).await?;
    let late = conv(&pool, "open", "normal", 72 * HOUR_S).await?;
    reply(&pool, late, "sent").await?;
    let soon = conv(&pool, "open", "normal", 68 * HOUR_S).await?;
    reply(&pool, soon, "sent").await?;
    let reopened = conv(&pool, "open", "normal", 100 * HOUR_S).await?;
    reply(&pool, reopened, "sent").await?;
    resolved_once(&pool, reopened).await?;
    let sla = clock(SlaPolicy::default())?;
    assert_eq!(numbers(&listed(&pool, InboxView::Late, sla).await?), [late]);
    assert_eq!(numbers(&listed(&pool, InboxView::Soon, sla).await?), [soon]);
    Ok(())
}

/// Seules les demandes ouvertes (au tour de l'équipe) sont en retard : en attente du contact, en pause, résolues ou
/// spam, jamais.
#[tokio::test]
async fn ac_p2_t4_late_only_for_open_requests() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    agent(&pool).await?;
    let open = conv(&pool, "open", "normal", 100 * HOUR_S).await?;
    for status in ["pending", "snoozed", "closed"] {
        conv(&pool, status, "normal", 100 * HOUR_S).await?;
    }
    let sla = clock(SlaPolicy::default())?;
    assert_eq!(numbers(&listed(&pool, InboxView::Late, sla).await?), [open]);
    Ok(())
}

/// Chaque priorité a ses objectifs : avec 4 h pour les urgentes, une urgente ouverte depuis 5 h est en retard, une
/// normale du même âge non.
#[tokio::test]
async fn ac_p2_t4_sla_follows_priority_targets() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    agent(&pool).await?;
    let urgent = conv(&pool, "open", "urgent", 5 * HOUR_S).await?;
    conv(&pool, "open", "normal", 5 * HOUR_S).await?;
    let policy = SlaPolicy::default().with(Priority::Urgent, SlaTargets::from_hours(4, 24)?);
    assert_eq!(numbers(&listed(&pool, InboxView::Late, clock(policy)?).await?), [urgent]);
    Ok(())
}

/// Les compteurs des deux vues comptent exactement ce que les listes montrent.
#[tokio::test]
async fn ac_p2_t4_sla_counts_match_lists() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    agent(&pool).await?;
    for age in [100, 30, 25, 22, 21, 5] {
        conv(&pool, "open", "normal", age * HOUR_S).await?;
    }
    conv(&pool, "pending", "normal", 100 * HOUR_S).await?;
    let sla = clock(SlaPolicy::default())?;
    let mut conn = pool.acquire().await?;
    let counts = inbox::counts(&mut conn, AgentId::parse(ME)?, sla).await?;
    drop(conn);
    assert_eq!(counts.late, 3);
    assert_eq!(counts.soon, 2);
    assert_eq!(counts.late, i64::try_from(listed(&pool, InboxView::Late, sla).await?.len())?);
    assert_eq!(counts.soon, i64::try_from(listed(&pool, InboxView::Soon, sla).await?.len())?);
    Ok(())
}
