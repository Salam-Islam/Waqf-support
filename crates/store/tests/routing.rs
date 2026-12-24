//! P1-T13e (F-COLLAB-6, AC-COLLAB-5) : ce que les règles de répartition savent d'une demande. Données inventées.

use domain::authz::can_assign;
use domain::decide::{Command, State, decide};
use domain::report::Channel;
use domain::role::Role;
use domain::{AgentId, ConversationId, Locale, TagId, Timestamp};
use store::conversation::{Change, PgRepo};
use store::routing;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Une étiquette posée à la main ne compte pour aucune règle, et ne donne la demande à personne ; celle du système compte.
#[tokio::test]
async fn ac_p1_t13e_manual_tag_never_routes() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let agent: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'Aïcha', 'agent') RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let tags: Vec<String> = sqlx::query_scalar(
        "INSERT INTO tags (slug, label, color) SELECT s, '{\"fr\":\"x\",\"ar\":\"x\",\"en\":\"x\"}'::jsonb, '#2e7d32'
         FROM unnest(ARRAY['main', 'bot']) s RETURNING id::text",
    )
    .fetch_all(&pool)
    .await?;
    let [by_hand, by_bot] = tags.as_slice() else { return Err("deux étiquettes".into()) };
    let id: String = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since, language)
         SELECT id, 'widget', 'open', now(), 'ar' FROM c RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        "WITH r AS (INSERT INTO routing_rules (name, position, tag_id) VALUES ('r', 1, $1::uuid) RETURNING id)
         INSERT INTO routing_shares (rule_id, agent_id, percent) SELECT id, $2::uuid, 100 FROM r",
    )
    .bind(by_hand)
    .bind(&agent)
    .execute(&pool)
    .await?;
    let conversation = ConversationId::parse(&id)?;
    let repo = PgRepo::new(pool.clone());
    let state = State::Opened(Box::new(repo.load(conversation).await?.ok_or("demande absente")?));
    let cap = can_assign(&testkit::active_principal(AgentId::parse(&agent)?, Role::Agent)?)?;
    let now = Timestamp::from_unix_micros(1_796_205_600_000_000)?;
    let tagged = decide(&state, Command::Tag { cap, tag: TagId::parse(by_hand)? }, now)?;
    repo.commit(Change { decided: &tagged, now, outbox: &[], audit: None }).await?;
    let assignee: Option<String> =
        sqlx::query_scalar("SELECT assignee_id::text FROM conversations").fetch_one(&pool).await?;
    assert_eq!(assignee, None, "étiqueter n'envoie la demande à personne");
    let mut conn = pool.acquire().await?;
    assert_eq!(routing::arrival(&mut conn, &id).await?.tags, []);

    sqlx::query(
        "WITH t AS (INSERT INTO conversation_tags (conversation_id, tag_id) VALUES ($1::uuid, $2::uuid) RETURNING *)
         INSERT INTO conversation_events (conversation_id, type, payload, actor_kind)
         SELECT conversation_id, 'Tagged', jsonb_build_object('tag_id', tag_id), 'bot' FROM t",
    )
    .bind(&id)
    .bind(by_bot)
    .execute(&pool)
    .await?;
    let arrival = routing::arrival(&mut conn, &id).await?;
    assert_eq!(arrival.tags, [TagId::parse(by_bot)?]);
    assert_eq!((arrival.language, arrival.channel), (Some(Locale::parse("ar")?), Channel::Widget));
    Ok(())
}
