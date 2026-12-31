//! P2-T30 (F-CONV-2) : événements montrés dans le fil d'une demande, sur une vraie base.

use std::error::Error;

use domain::conversation::{Actor as By, ConversationStatus, Priority};
use domain::decide::Event;
use domain::{AgentId, MessageId, TagId, Timestamp};
use sqlx::PgPool;
use store::conversation::event_record;
use store::inbox::{self, ConversationPage};
use store::timeline::{Actor, Change};

type R<T = ()> = Result<T, Box<dyn Error>>;

/// 2026-12-01 00:00 UTC, en secondes.
const T0: i64 = 1_796_083_200;

struct Seed {
    id: String,
    number: i64,
    agent: String,
}

async fn seed(pool: &PgPool) -> R<Seed> {
    let agent: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'Aïcha', 'agent') RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    let (id, number): (String, i64) = sqlx::query_as(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Client') RETURNING id)
         INSERT INTO conversations (contact_id, channel, subject, status, status_since)
         SELECT id, 'email', 'Sujet', 'open', now() FROM c RETURNING id::text, number",
    )
    .fetch_one(pool)
    .await?;
    Ok(Seed { id, number, agent })
}

async fn message(pool: &PgPool, seed: &Seed, at: i64) -> R {
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
         SELECT id, 'inbound', contact_id, 'texte', to_timestamp($2::float8) FROM conversations WHERE id = $1::uuid",
    )
    .bind(&seed.id)
    .bind((T0 + at) as f64)
    .execute(pool)
    .await?;
    Ok(())
}

async fn raw(pool: &PgPool, seed: &Seed, at: i64, kind: &str, payload: &str, actor: &str) -> R {
    sqlx::query(
        "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, actor_id, at)
         VALUES ($1::uuid, $2, $3::jsonb, $4, CASE WHEN $4 = 'agent' THEN $5::uuid END, to_timestamp($6::float8))",
    )
    .bind(&seed.id)
    .bind(kind)
    .bind(payload)
    .bind(actor)
    .bind(&seed.agent)
    .bind((T0 + at) as f64)
    .execute(pool)
    .await?;
    Ok(())
}

/// Écrit l'événement sous la forme exacte du dépôt (`event_record`).
async fn event(pool: &PgPool, seed: &Seed, at: i64, event: Event, actor: &str) -> R {
    let (kind, payload) = event_record(&event);
    raw(pool, seed, at, kind, &payload.to_string(), actor).await
}

async fn status(pool: &PgPool, seed: &Seed, at: i64, to: ConversationStatus) -> R {
    event(pool, seed, at, Event::StatusChanged { to }, "agent").await
}

async fn page(pool: &PgPool, seed: &Seed, before: Option<&MessageId>) -> R<ConversationPage> {
    let mut conn = pool.acquire().await?;
    let number = domain::ConversationNumber::new(u64::try_from(seed.number)?)?;
    Ok(inbox::conversation(&mut conn, number, before).await?.ok_or("demande absente")?)
}

#[tokio::test]
async fn ac_p2_t30_events_are_typed_ordered_and_named() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let seed = seed(&pool).await?;
    let agent = AgentId::parse(&seed.agent)?;
    let tag = TagId::parse("00000000-0000-7000-8000-000000000001")?;
    let t = Timestamp::from_unix_micros(T0 * 1_000_000)?;
    let until = Timestamp::from_unix_micros((T0 + 86_400) * 1_000_000)?;
    let by = By::Agent(agent);
    event(&pool, &seed, 1, Event::Assigned { agent, rule: None }, "agent").await?;
    event(&pool, &seed, 2, Event::Unassigned { agent }, "system").await?;
    event(&pool, &seed, 3, Event::Tagged { tag }, "agent").await?;
    event(&pool, &seed, 4, Event::Untagged { tag }, "agent").await?;
    event(&pool, &seed, 5, Event::PriorityChanged { to: Priority::High, rule: None }, "agent").await?;
    event(&pool, &seed, 6, Event::LanguageChanged { to: domain::Locale::parse("ar")? }, "bot").await?;
    status(&pool, &seed, 7, ConversationStatus::Snoozed { until }).await?;
    status(&pool, &seed, 8, ConversationStatus::Open).await?;
    status(&pool, &seed, 9, ConversationStatus::Resolved { at: t, by }).await?;
    event(&pool, &seed, 10, Event::StatusChanged { to: ConversationStatus::Open }, "contact").await?;
    status(&pool, &seed, 11, ConversationStatus::Spam { at: t, by }).await?;
    status(&pool, &seed, 12, ConversationStatus::Open).await?;
    status(&pool, &seed, 13, ConversationStatus::Closed { at: t }).await?;
    status(&pool, &seed, 14, ConversationStatus::Open).await?;
    event(&pool, &seed, 15, Event::GivenBack { agent }, "system").await?;

    let events = page(&pool, &seed, None).await?.events;
    let name = || "Aïcha".to_owned();
    let changes: Vec<Change> = events.iter().map(|e| e.change.clone()).collect();
    assert_eq!(
        changes,
        vec![
            Change::Assigned(name(), None),
            Change::Unassigned(name()),
            Change::Tagged(tag),
            Change::Untagged(tag),
            Change::Priority(Priority::High, None),
            Change::Language("ar".to_owned()),
            Change::Snoozed("2026-12-02 00:00".to_owned()),
            Change::Woken,
            Change::Resolved,
            Change::Reopened,
            Change::Spam,
            Change::Reopened,
            Change::Closed,
            Change::Reopened,
            Change::GivenBack(name()),
        ]
    );
    let actors: Vec<Actor> = events.iter().map(|e| e.actor.clone()).collect();
    assert_eq!(actors.first(), Some(&Actor::Agent(name())));
    assert_eq!(actors.get(1), Some(&Actor::Automatic));
    assert_eq!(actors.get(5), Some(&Actor::Automatic));
    assert_eq!(actors.get(9), Some(&Actor::Contact));
    assert_eq!(events.first().map(|e| e.at.as_str()), Some("2026-12-01 00:00"));
    assert_eq!(events.first().map(|e| e.at_us), Some((T0 + 1) * 1_000_000));
    Ok(())
}

#[tokio::test]
async fn ac_p2_t30_events_noise_and_unknown_content_are_ignored() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let seed = seed(&pool).await?;
    let t = Timestamp::from_unix_micros(T0 * 1_000_000)?;
    // Création, réponse en attente, retour du client, puis contenus inconnus ou abîmés.
    status(&pool, &seed, 1, ConversationStatus::Open).await?;
    status(&pool, &seed, 2, ConversationStatus::Pending { since: t }).await?;
    status(&pool, &seed, 3, ConversationStatus::Open).await?;
    let message = MessageId::parse("00000000-0000-7000-8000-000000000002")?;
    event(&pool, &seed, 4, Event::MessageReceived, "contact").await?;
    event(&pool, &seed, 5, Event::PublicReplySent { message }, "system").await?;
    for (kind, payload) in [
        ("Assigned", r#"{"agent_id":"pas-un-agent"}"#),
        ("Tagged", r#"{}"#),
        ("Tagged", r#"{"tag_id":"x"}"#),
        ("PriorityChanged", r#"{"priority":"enorme"}"#),
        ("LanguageChanged", r#"{"language":"??"}"#),
        ("StatusChanged", r#"{"status":"inconnu"}"#),
        ("StatusChanged", r#"{"status":"snoozed","until_us":"demain"}"#),
        ("StatusChanged", r#"{}"#),
        ("SomethingElse", r#"{}"#),
    ] {
        raw(&pool, &seed, 6, kind, payload, "system").await?;
    }
    assert_eq!(page(&pool, &seed, None).await?.events, Vec::new());
    Ok(())
}

#[tokio::test]
async fn ac_p2_t30_events_bounded_keeping_the_most_recent() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let seed = seed(&pool).await?;
    let max = i64::from(domain::limits::CONVERSATION_PAGE_MAX_EVENTS);
    for at in 1..=max + 3 {
        event(&pool, &seed, at, Event::PriorityChanged { to: Priority::Low, rule: None }, "agent").await?;
    }
    let events = page(&pool, &seed, None).await?.events;
    assert_eq!(i64::try_from(events.len())?, max);
    assert_eq!(events.first().map(|e| e.at_us), Some((T0 + 4) * 1_000_000));
    assert_eq!(events.last().map(|e| e.at_us), Some((T0 + max + 3) * 1_000_000));
    Ok(())
}

#[tokio::test]
async fn ac_p2_t30_events_follow_the_message_pages_without_duplicate() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let seed = seed(&pool).await?;
    let shown = i64::from(domain::limits::CONVERSATION_PAGE_MAX_MESSAGES);
    // Un message de plus qu'une page : le premier est seul sur la page ancienne.
    for n in 0..=shown {
        message(&pool, &seed, 100 + n * 10).await?;
    }
    // Avant le premier message, entre les deux pages, à l'instant du premier message récent, après le dernier.
    for at in [50, 105, 110, 100 + shown * 10 + 5] {
        event(&pool, &seed, at, Event::PriorityChanged { to: Priority::Low, rule: None }, "agent").await?;
    }
    let at = |page: &ConversationPage| -> Vec<i64> { page.events.iter().map(|e| e.at_us / 1_000_000 - T0).collect() };
    let latest = page(&pool, &seed, None).await?;
    assert_eq!(at(&latest), vec![110, 100 + shown * 10 + 5]);
    let first = latest.messages.first().ok_or("page vide")?;
    let older = page(&pool, &seed, Some(&MessageId::parse(&first.id)?)).await?;
    assert_eq!(at(&older), vec![50, 105]);
    Ok(())
}
