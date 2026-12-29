//! P2-T42a : ce que la base dit de la première mise en route. Données inventées, domaines `example.*`.

use domain::authz::{CanChangeSensitiveSettings, can_change_sensitive_settings};
use domain::first_setup::Step::{Form, Languages, Name};
use domain::routing::Routing;
use domain::{AgentId, Role};
use store::first_setup::{Gesture, Stored, apply, read};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn owner() -> R<CanChangeSensitiveSettings> {
    let id = AgentId::parse("00000000-0000-0000-0000-0000000000a1")?;
    Ok(can_change_sensitive_settings(&testkit::active_principal(id, Role::Owner)?)?)
}

#[tokio::test]
async fn ac_p2_t42_gestures_kept_by_the_database() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let cap = owner()?;
    let start = Stored {
        passed: Vec::new(),
        ended: false,
        named: false,
        languages: false,
        protections: false,
        routing: Routing::On,
        mailbox: None,
        received: false,
    };
    assert_eq!(read(&pool).await?, start);
    for (gesture, passed, ended) in [
        (Gesture::Pass(Name), vec![Name], false),
        (Gesture::Pass(Form), vec![Name, Form], false),
        (Gesture::Pass(Form), vec![Name, Form], false),
        (Gesture::Resume(Name), vec![Form], false),
        (Gesture::Resume(Languages), vec![Form], false),
        (Gesture::End, vec![Form], true),
        (Gesture::Pass(Name), vec![Form, Name], true),
        (Gesture::Resume(Form), vec![Name], false),
    ] {
        apply(&pool, &cap, gesture).await?;
        assert_eq!(read(&pool).await?, Stored { passed, ended, ..start.clone() }, "{gesture:?}");
    }
    assert!(sqlx::query("UPDATE service_settings SET setup_passed = '{autre}'").execute(&pool).await.is_err());
    // Le journal ne note pas le guide.
    let lines: i64 = sqlx::query_scalar("SELECT count(*) FROM audit.audit_log").fetch_one(&pool).await?;
    assert_eq!(lines, 0);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t42_settings_read_for_each_step() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query("UPDATE service_settings SET tool_version = 1, routing_on = false").execute(&pool).await?;
    let now = read(&pool).await?;
    assert_eq!((now.named, now.languages, now.protections, now.routing), (true, false, false, Routing::Off));
    sqlx::query("UPDATE service_settings SET tool_version = 0, languages_version = 1").execute(&pool).await?;
    let now = read(&pool).await?;
    assert_eq!((now.named, now.languages, now.protections), (false, true, false));
    sqlx::query("UPDATE service_settings SET languages_version = 0, bot_version = 1").execute(&pool).await?;
    let now = read(&pool).await?;
    assert_eq!((now.named, now.languages, now.protections), (false, false, true));
    // Deux boîtes, dont une hors service qui a reçu : seule celle en service compte.
    sqlx::query(
        "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
                    SELECT a, 'example.org', 'imap.example.org', 993, 'smtp.example.org', 587, 'mailbox-aide', a LIKE 'b%'
                    FROM unnest(ARRAY['a@example.org', 'b@example.org']) AS a RETURNING id, enabled),
              c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, mailbox_id, channel, status, status_since)
         SELECT c.id, b.id, CASE WHEN b.enabled THEN 'widget' ELSE 'email' END::conv_channel, 'open', now() FROM b, c",
    )
    .execute(&pool)
    .await?;
    let now = read(&pool).await?;
    assert_eq!((now.mailbox.as_deref(), now.received), (Some("b@example.org"), false));
    sqlx::query("UPDATE conversations SET channel = 'email'").execute(&pool).await?;
    assert!(read(&pool).await?.received);
    Ok(())
}

/// Un outil neuf est guidé ; un outil qui a déjà des demandes ne l'est pas après sa mise à jour.
#[tokio::test]
async fn ac_p2_t42_running_tool_is_not_guided() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let migration = include_str!("../migrations/0178_first_setup.sql");
    let close = migration.find("UPDATE public.service_settings").and_then(|start| migration.get(start..));
    let close = close.ok_or("mise à jour absente")?;
    sqlx::raw_sql(close).execute(&pool).await?;
    assert!(!read(&pool).await?.ended);
    sqlx::query(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since) SELECT id, 'email', 'open', now() FROM c",
    )
    .execute(&pool)
    .await?;
    sqlx::raw_sql(close).execute(&pool).await?;
    assert!(read(&pool).await?.ended);
    Ok(())
}
