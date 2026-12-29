//! P2-T12f1 : chaque agent choisit ses avis de demande (F-NOTIF-2). Le choix est relu au moment d'envoyer ; les
//! alertes de sécurité ne se règlent pas. Données inventées, domaines `example.*`.

use domain::notice::{MutedNotices, Notice};
use domain::{AgentId, Timestamp};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::notices::{self, Swept};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const OTHER: &str = "0190a8f0-0000-7000-8000-00000000000b";
const NOW: i64 = 1_796_000_000_000_000;

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

/// Deux agents, une demande ouverte assignée au premier. Rend le pool `app_rw`.
async fn fixture(pool: &PgPool) -> R<PgPool> {
    sqlx::raw_sql(
        "INSERT INTO agents (id, email, display_name, role) VALUES
           ('0190a8f0-0000-7000-8000-00000000000a', 'a@example.org', 'Aïcha', 'agent'),
           ('0190a8f0-0000-7000-8000-00000000000b', 'b@example.org', 'Bilal', 'agent');
         INSERT INTO contacts (id) VALUES ('0190a8f0-0000-7000-8000-0000000000d1');
         INSERT INTO conversations (id, contact_id, channel, status, status_since, assignee_id)
           VALUES ('0190a8f0-0000-7000-8000-0000000000c1', '0190a8f0-0000-7000-8000-0000000000d1', 'email', 'open',
                   now(), '0190a8f0-0000-7000-8000-00000000000a')",
    )
    .execute(pool)
    .await?;
    Ok(PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app_rw").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await?)
}

/// Une annonce en file pour `agent`, à propos de sa demande.
async fn queue(pool: &PgPool, template: &str, agent: &str) -> R {
    // Une mention a sa note, pas encore lue par l'agent : lue, elle ne part plus.
    if template == "conversation_mentioned" {
        sqlx::query(
            "WITH note AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
                 SELECT id, 'internal_note', $1::uuid, 'x', 'none' FROM conversations RETURNING id, conversation_id)
             INSERT INTO note_mentions (message_id, agent_id, conversation_id) SELECT id, $1::uuid, conversation_id FROM note",
        )
        .bind(agent)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload)
         SELECT 'notify_agent', $1 || ':' || $2,
                jsonb_build_object('template', $1::text, 'agent_id', $2::text, 'about', $2::text, 'at_us', $3::bigint,
                                   'conversation', number) FROM conversations",
    )
    .bind(template)
    .bind(agent)
    .bind(NOW)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_muted_notice_dropped_at_send_time_without_alert() -> R {
    for notice in Notice::ABOUT_CONVERSATION {
        let (pool, _db) = testkit::db::fresh().await?;
        let app = fixture(&pool).await?;
        let cap = testkit::send_worker_capability();
        let muted = MutedNotices::parse([notice.as_str()]).ok_or("nom")?;
        queue(&pool, notice.as_str(), AGENT).await?;
        // Le choix fait après la mise en file compte : il est relu à l'envoi.
        notices::set_muted(&app, AgentId::parse(AGENT)?, &muted).await?;
        assert_eq!(notices::claim(&app, &cap, now()?).await?, None, "{notice:?}");
        let swept = notices::sweep(&app, &cap, now()?).await?;
        assert_eq!(swept, Swept { muted: 1, ..Swept::default() }, "{notice:?}");
        assert!(!swept.alert(), "un refus n'est pas une panne");
        let cancelled: bool =
            sqlx::query_scalar("SELECT cancelled_at IS NOT NULL FROM outbox").fetch_one(&pool).await?;
        assert!(cancelled, "{notice:?}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_choice_is_personal_and_spares_other_notices() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    let cap = testkit::send_worker_capability();
    let agent = AgentId::parse(AGENT)?;
    assert_eq!(notices::muted(&app, agent).await?, MutedNotices::default(), "tout est reçu par défaut");
    let all = MutedNotices::all_but([]).ok_or("tout")?;
    notices::set_muted(&app, agent, &all).await?;
    assert_eq!(notices::muted(&app, agent).await?, all);
    assert_eq!(notices::muted(&app, AgentId::parse(OTHER)?).await?, MutedNotices::default());
    // L'alerte de sécurité du même agent et la mention de l'autre partent.
    queue(&pool, "agent_login", AGENT).await?;
    queue(&pool, "conversation_mentioned", OTHER).await?;
    let mut sent = Vec::new();
    while let Some(claimed) = notices::claim(&app, &cap, now()?).await? {
        sent.push((claimed.notice, claimed.to));
    }
    sent.sort_by(|a, b| a.1.cmp(&b.1));
    assert_eq!(sent, [(Notice::Login, "a@example.org".to_owned()), (Notice::Mentioned, "b@example.org".to_owned())]);
    assert_eq!(notices::sweep(&app, &cap, now()?).await?, Swept::default());
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_database_bounds_the_choice() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    let set = |names: Vec<&'static str>| sqlx::query("UPDATE agents SET muted_notices = $1").bind(names).execute(&app);
    // Tout avis réglable est admis : un nouveau type oblige à une migration.
    set(Notice::ABOUT_CONVERSATION.map(Notice::as_str).to_vec()).await?;
    for refused in [vec!["agent_login"], vec!["inconnu"], vec!["conversation_assigned"; 5]] {
        assert!(set(refused.clone()).await.is_err(), "{refused:?}");
    }
    assert!(sqlx::query("UPDATE agents SET muted_notices = ARRAY[NULL::text]").execute(&app).await.is_err());
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_muted_sla_warning_not_queued() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
         VALUES ('0190a8f0-0000-7000-8000-0000000000c1', 'inbound', '0190a8f0-0000-7000-8000-0000000000d1', 'x',
                 'epoch'::timestamptz + $1 * interval '1 microsecond')",
    )
    .bind(NOW - 23 * 3_600_000_000)
    .execute(&pool)
    .await?;
    let agent = AgentId::parse(AGENT)?;
    let policy = domain::sla::SlaPolicy::default();
    notices::set_muted(&app, agent, &MutedNotices::parse(["conversation_sla_warning"]).ok_or("nom")?).await?;
    assert_eq!(notices::warn_sla(&app, &policy, now()?).await?, 0);
    // Recoché tant que l'échéance n'est pas passée : l'avis part.
    notices::set_muted(&app, agent, &MutedNotices::default()).await?;
    assert_eq!(notices::warn_sla(&app, &policy, now()?).await?, 1);
    Ok(())
}
