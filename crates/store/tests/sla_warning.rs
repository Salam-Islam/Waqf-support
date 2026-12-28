//! P2-T12a : avis « délai de première réponse proche » (F-NOTIF-1, F-SLA-1), une seule fois par échéance et par agent.
//! Objectif par défaut : 24 h, avis quand il en reste 6. Données inventées.

use domain::Timestamp;
use domain::conversation::Priority;
use domain::notice::Notice;
use domain::sla::{SlaPolicy, SlaTargets};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::notices;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ASSIGNEE: &str = "0190a8f0-0000-7000-8000-00000000000a";
const OTHER: &str = "0190a8f0-0000-7000-8000-00000000000b";
/// Premier message du contact de la demande `fixture`.
const START: i64 = 1_796_000_000_000_000;
const HOUR: i64 = 3_600_000_000;
/// Début et fin (exclue) de la fenêtre d'avis.
const FROM: i64 = START + 18 * HOUR;
const DUE: i64 = START + 24 * HOUR;

fn at(micros: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(micros)?)
}

async fn run(pool: &PgPool, sql: &'static str) -> R {
    sqlx::raw_sql(sql).execute(pool).await?;
    Ok(())
}

/// Une demande ouverte, assignée à `ASSIGNEE`, sans réponse. Rend le pool `app_rw`.
async fn fixture(pool: &PgPool) -> R<PgPool> {
    run(
        pool,
        "INSERT INTO agents (id, email, display_name, role) VALUES
           ('0190a8f0-0000-7000-8000-00000000000a', 'a@example.org', 'Aïcha', 'agent'),
           ('0190a8f0-0000-7000-8000-00000000000b', 'b@example.org', 'Bilal', 'agent');
         INSERT INTO contacts (id) VALUES ('0190a8f0-0000-7000-8000-0000000000d1');
         INSERT INTO conversations (id, contact_id, channel, status, status_since, assignee_id)
           VALUES ('0190a8f0-0000-7000-8000-0000000000c1', '0190a8f0-0000-7000-8000-0000000000d1', 'email', 'open',
                   now(), '0190a8f0-0000-7000-8000-00000000000a')",
    )
    .await?;
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
         VALUES ('0190a8f0-0000-7000-8000-0000000000c1', 'inbound', '0190a8f0-0000-7000-8000-0000000000d1',
                 'Texte secret', 'epoch'::timestamptz + $1 * interval '1 microsecond')",
    )
    .bind(START)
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

async fn warn(app: &PgPool, now: i64) -> R<u64> {
    Ok(notices::warn_sla(app, &SlaPolicy::default(), at(now)?).await?)
}

/// Comptes avertis, dans l'ordre de mise en file.
async fn told(pool: &PgPool) -> R<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT payload->>'agent_id' FROM outbox
         WHERE kind = 'notify_agent' AND payload->>'template' = 'conversation_sla_warning' ORDER BY id",
    )
    .fetch_all(pool)
    .await?)
}

#[tokio::test]
async fn ac_p2_t12_sla_warning_notified_once() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    assert_eq!(warn(&app, FROM).await?, 1);
    assert_eq!(warn(&app, FROM).await?, 0);
    assert_eq!(warn(&app, DUE - 1).await?, 0);
    assert_eq!(told(&pool).await?, [ASSIGNEE]);
    let keys: String = sqlx::query_scalar(
        "SELECT string_agg(k, ',' ORDER BY k) FROM outbox, jsonb_object_keys(payload) k WHERE kind = 'notify_agent'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(keys, "about,agent_id,at_us,conversation,template");
    let claimed = notices::claim(&app, &testkit::send_worker_capability(), at(FROM)?).await?.ok_or("avis")?;
    assert_eq!((claimed.notice, claimed.to.as_str()), (Notice::SlaWarning, "a@example.org"));
    assert!(claimed.conversation.is_some());
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_two_processes_warn_once() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    let (a, b) = tokio::join!(warn(&app, FROM), warn(&app, FROM));
    assert_eq!(a? + b?, 1);
    assert_eq!(told(&pool).await?, [ASSIGNEE]);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_window_bounds() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    // Trop tôt d'une microseconde ; échéance atteinte ou dépassée : rien, même au tout premier passage.
    for now in [START, FROM - 1, DUE, DUE + 1000 * HOUR] {
        assert_eq!(warn(&app, now).await?, 0, "{now}");
    }
    assert_eq!(warn(&app, DUE - 1).await?, 1);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_priority_has_its_own_delay_and_deadline() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    let policy = SlaPolicy::default().with(Priority::Urgent, SlaTargets::from_hours(4, 8)?);
    assert_eq!(notices::warn_sla(&app, &policy, at(FROM)?).await?, 1);
    run(&pool, "UPDATE conversations SET priority = 'urgent'").await?;
    for (now, expected) in [(START + 3 * HOUR - 1, 0), (START + 3 * HOUR, 1), (START + 3 * HOUR, 0)] {
        assert_eq!(notices::warn_sla(&app, &policy, at(now)?).await?, expected, "{now}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_nothing_to_warn() -> R {
    for change in [
        "UPDATE conversations SET assignee_id = NULL",
        "UPDATE conversations SET status = 'pending'",
        "UPDATE conversations SET status = 'snoozed', snoozed_until = now()",
        "UPDATE conversations SET status = 'resolved', status_by_kind = 'system'",
        "UPDATE conversations SET status = 'closed'",
        "UPDATE conversations SET status = 'spam', status_by_kind = 'system'",
        "UPDATE agents SET disabled_at = now() WHERE email = 'a@example.org'",
        "UPDATE agents SET role = 'viewer' WHERE email = 'a@example.org'",
        "INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
           VALUES ('0190a8f0-0000-7000-8000-0000000000c1', 'public_reply', '0190a8f0-0000-7000-8000-00000000000a',
                   'x', 'sent')",
    ] {
        let (pool, _db) = testkit::db::fresh().await?;
        let app = fixture(&pool).await?;
        run(&pool, change).await?;
        assert_eq!(warn(&app, FROM).await?, 0, "{change}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_reassignment_warns_each_agent_once() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    assert_eq!(warn(&app, FROM).await?, 1);
    run(&pool, "UPDATE conversations SET assignee_id = '0190a8f0-0000-7000-8000-00000000000b'").await?;
    assert_eq!(warn(&app, FROM).await?, 1);
    assert_eq!(warn(&app, FROM).await?, 0);
    run(&pool, "UPDATE conversations SET assignee_id = '0190a8f0-0000-7000-8000-00000000000a'").await?;
    assert_eq!(warn(&app, FROM).await?, 0);
    assert_eq!(told(&pool).await?, [ASSIGNEE, OTHER]);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t12_reopened_request_has_a_new_deadline() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    assert_eq!(warn(&app, FROM).await?, 1);
    // Résolue sans réponse, puis rouverte par un nouveau message du contact 100 h après le premier.
    for (status, hours) in [("resolved", 20_i64), ("open", 100)] {
        sqlx::query(
            "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
             VALUES ('0190a8f0-0000-7000-8000-0000000000c1', 'StatusChanged', jsonb_build_object('status', $1::text),
                     'system', 'epoch'::timestamptz + $2 * interval '1 microsecond')",
        )
        .bind(status)
        .bind(START + hours * HOUR)
        .execute(&pool)
        .await?;
    }
    assert_eq!(warn(&app, FROM + 100 * HOUR - 1).await?, 0);
    assert_eq!(warn(&app, FROM + 100 * HOUR).await?, 1);
    assert_eq!(warn(&app, FROM + 100 * HOUR).await?, 0);
    Ok(())
}

/// Un passage est borné ; les demandes déjà averties ne prennent pas la place des suivantes.
#[tokio::test]
async fn ac_p2_t12_one_pass_is_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    sqlx::query(
        "INSERT INTO conversations (contact_id, channel, status, status_since, assignee_id, created_at)
         SELECT '0190a8f0-0000-7000-8000-0000000000d1', 'email', 'open', now(), '0190a8f0-0000-7000-8000-00000000000a',
                'epoch'::timestamptz + $1 * interval '1 microsecond' FROM generate_series(1, $2)",
    )
    .bind(START)
    .bind(i32::from(domain::limits::SLA_WARNING_BATCH_MAX))
    .execute(&pool)
    .await?;
    assert_eq!(warn(&app, FROM).await?, u64::from(domain::limits::SLA_WARNING_BATCH_MAX));
    assert_eq!(warn(&app, FROM).await?, 1);
    Ok(())
}

/// Entre la mise en file et l'envoi : répondue (donc plus « ouverte ») ou réassignée, l'avis ne part pas.
#[tokio::test]
async fn ac_p2_t12_outdated_warning_is_not_sent() -> R {
    for change in [
        "UPDATE conversations SET status = 'pending'",
        "UPDATE conversations SET assignee_id = '0190a8f0-0000-7000-8000-00000000000b'",
    ] {
        let (pool, _db) = testkit::db::fresh().await?;
        let app = fixture(&pool).await?;
        assert_eq!(warn(&app, FROM).await?, 1);
        run(&pool, change).await?;
        let cap = testkit::send_worker_capability();
        assert_eq!(notices::claim(&app, &cap, at(FROM)?).await?, None, "{change}");
        let swept = notices::sweep(&app, &cap, at(FROM + 1_000_000)?).await?;
        assert_eq!((swept.outdated, swept.alert()), (1, false), "{change}");
    }
    Ok(())
}
