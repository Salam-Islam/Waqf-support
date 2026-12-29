//! P2-T37b : l'envoi des emails enregistré à l'écran, côté base.

use domain::authz::{can_change_sensitive_settings, can_change_settings};
use domain::outgoing::{Ground, Lock, Outgoing, Sending};
use domain::service_settings::ServiceSettings;
use domain::{AgentId, Role, Timestamp};
use sqlx::PgPool;
use store::mailboxes::{self, Gaps};
use store::service_settings::{self, Live, SaveError, Saved, Waiting};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const OWNER: &str = "00000000-0000-0000-0000-0000000000a1";
const HERE: &str = "https://a.example.org";
const OFF: Outgoing = Outgoing { sending: Sending::Off, canary: false };
const REPLIES: Outgoing = Outgoing { sending: Sending::Replies, canary: false };
const CANARY: Outgoing = Outgoing { sending: Sending::Off, canary: true };

fn live(start: Outgoing, lock: Option<Lock>, origin: &str) -> Live {
    Live::new(ServiceSettings::default()).with_ground(Ground { start, lock, origin: origin.to_owned() })
}

async fn owner(pool: &PgPool) -> R {
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'o@example.org', 'O', 'owner')")
        .bind(OWNER)
        .execute(pool)
        .await?;
    Ok(())
}

/// Envoyer plus est au propriétaire, moins à un administrateur aussi ; un premier choix compte même à valeur égale ; chaque
/// interrupteur changé a sa ligne au journal.
#[tokio::test]
async fn ac_p2_t37_sending_saved_stale_and_raised_by_the_owner() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    let mut conn = pool.acquire().await?;
    let who = testkit::active_principal(AgentId::parse(OWNER)?, Role::Owner)?;
    let (cap, sensitive) = (can_change_settings(&who)?, can_change_sensitive_settings(&who)?);
    let (admin, both) = ((&cap, None), (&cap, Some(&sensitive)));
    let (here, other) = (live(REPLIES, None, HERE), live(OFF, None, HERE));

    let more = Outgoing { sending: Sending::RepliesAndAcks, canary: false };
    let refused = service_settings::save_outgoing(&mut conn, admin, &here, more, 0).await;
    assert!(matches!(refused, Err(SaveError::OwnerOnly)), "{refused:?}");
    assert_eq!(service_settings::save_outgoing(&mut conn, admin, &here, REPLIES, 0).await?, Saved::Changed);
    assert_eq!((here.outgoing(), here.decided().1), (REPLIES, 1));
    assert_eq!(service_settings::save_outgoing(&mut conn, admin, &here, REPLIES, 1).await?, Saved::Unchanged);
    let stale = service_settings::save_outgoing(&mut conn, admin, &here, OFF, 0).await;
    assert!(matches!(stale, Err(SaveError::Stale)), "{stale:?}");
    assert_eq!(service_settings::save_outgoing(&mut conn, admin, &here, OFF, 1).await?, Saved::Changed);
    assert!(here.serves_team(), "« rien » aux personnes, l'équipe reste prévenue");
    let refused = service_settings::save_outgoing(&mut conn, admin, &here, CANARY, 2).await;
    assert!(matches!(refused, Err(SaveError::OwnerOnly)), "{refused:?}");
    service_settings::save_outgoing(&mut conn, both, &here, CANARY, 2).await?;
    service_settings::save_outgoing(&mut conn, both, &here, REPLIES, 3).await?;
    let journal: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws(' ', details->>'setting', details->>'from', details->>'to') FROM audit.audit_log
         WHERE action = 'settings.changed' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    let expected = [
        "mail_sending replies replies",
        "mail_sending replies off",
        "mail_canary off on",
        "mail_sending off replies",
        "mail_canary on off",
    ];
    assert_eq!(journal, expected);

    other.reload(&pool).await?;
    assert_eq!((other.outgoing(), other.decided().1), (REPLIES, 4));
    sqlx::query("UPDATE service_settings SET mail_sending = 'off', mail_version = 3").execute(&pool).await?;
    other.reload(&pool).await?;
    assert_eq!(other.outgoing(), REPLIES, "plus ancienne que la mémoire : ignorée");
    Ok(())
}

/// Un verrou du serveur refuse d'allumer, et garde ce qui était choisi pour les personnes ; à une autre adresse, seul un
/// propriétaire confirme, même « rien ».
#[tokio::test]
async fn ac_p2_t37_lock_and_new_address_keep_the_last_word() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    let mut conn = pool.acquire().await?;
    let who = testkit::active_principal(AgentId::parse(OWNER)?, Role::Owner)?;
    let (cap, sensitive) = (can_change_settings(&who)?, can_change_sensitive_settings(&who)?);
    let (admin, both) = ((&cap, None), (&cap, Some(&sensitive)));
    let unknown = Live::new(ServiceSettings::default());
    let refused = service_settings::save_outgoing(&mut conn, both, &unknown, OFF, 0).await;
    assert!(matches!(refused, Err(SaveError::Locked)), "{refused:?}");

    service_settings::save_outgoing(&mut conn, both, &live(OFF, None, HERE), REPLIES, 0).await?;
    let locked = live(OFF, Some(Lock::Server), HERE);
    locked.reload(&pool).await?;
    let refused = service_settings::save_outgoing(&mut conn, both, &locked, REPLIES, 1).await;
    assert!(matches!(refused, Err(SaveError::Locked)), "{refused:?}");
    service_settings::save_outgoing(&mut conn, both, &locked, CANARY, 1).await?;
    assert_eq!(locked.outgoing(), CANARY);
    let kept = locked.decided().0.ok_or("rien d'enregistré")?;
    assert_eq!(kept.outgoing, Outgoing { sending: Sending::Replies, canary: true });

    let moved = live(REPLIES, None, "https://b.example.org");
    moved.reload(&pool).await?;
    assert_eq!((moved.outgoing(), moved.serves_team()), (OFF, false));
    let refused = service_settings::save_outgoing(&mut conn, admin, &moved, OFF, 2).await;
    assert!(matches!(refused, Err(SaveError::OwnerOnly)), "{refused:?}");
    service_settings::save_outgoing(&mut conn, both, &moved, OFF, 2).await?;
    assert_eq!((moved.outgoing(), moved.serves_team()), (OFF, true));
    // Verrou posé après un déménagement : ce qui était choisi ailleurs n'est pas repris.
    let locked = live(OFF, Some(Lock::ReplyKey), HERE);
    sqlx::query("UPDATE service_settings SET mail_sending = 'replies'").execute(&pool).await?;
    locked.reload(&pool).await?;
    service_settings::save_outgoing(&mut conn, both, &locked, CANARY, 3).await?;
    assert_eq!(locked.decided().0.ok_or("rien")?.outgoing, CANARY);
    Ok(())
}

/// Ce qui partirait en allumant l'envoi, et ce qui manque à chaque boîte en service.
#[tokio::test]
async fn ac_p2_t37_page_counts_what_waits_and_what_lacks() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    owner(&pool).await?;
    let now = Timestamp::from_unix_micros(1_800_000_000_000_000)?;
    assert_eq!(service_settings::waiting(&pool, now).await?, Waiting { replies: 0, notices: 0 });
    sqlx::raw_sql(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled, authserv_id,
                                sent_folder, sent_copy, send_mode)
         VALUES ('b@example.org', 'r.example.org', 'i', 993, 's', 587, 'mailbox-a', true, NULL, 'Sent', 'server', 'live'),
                ('a@example.org', 'r.example.org', 'i', 993, 's', 587, 'mailbox-a', true, 'mx.example.org', NULL, 'server', 'live'),
                ('c@example.org', 'r.example.org', 'i', 993, 's', 587, 'mailbox-a', true, 'mx.example.org', NULL, 'append', 'live'),
                ('d@example.org', 'r.example.org', 'i', 993, 's', 587, 'mailbox-a', false, NULL, NULL, 'server', 'live');
         WITH k AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
              c AS (INSERT INTO conversations (subject, contact_id, mailbox_id, channel, status, status_since)
                    SELECT 'Écran', k.id, b.id, 'email', 'open', now() FROM k, mailboxes b WHERE b.address = 'a@example.org' RETURNING id),
              m AS (INSERT INTO messages (conversation_id, kind, body_text, author_agent_id, delivery)
                    SELECT c.id, 'public_reply', 'Bonjour', a.id, 'queued' FROM c, agents a RETURNING id)
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient)
         SELECT 'send_email', 'send_email:' || id, '{}', id, 'nadia@example.net' FROM m;
         INSERT INTO outbox (kind, idempotency_key, payload, created_at)
         SELECT 'notify_agent', 'agent_login:' || n, jsonb_build_object('template', template), to_timestamp(1800000000) - age
         FROM (VALUES (1, interval '1 minute', 'agent_login'), (2, interval '2 minutes', NULL), (3, interval '25 hours', 'agent_login'),
                      (4, interval '47 hours', 'conversation_mentioned'), (5, interval '49 hours', 'conversation_assigned'))
              AS notice (n, age, template)",
    )
    .execute(&pool)
    .await?;
    // Sans réglage, un avis de demande attend toujours ; réglé, une mention ou une assignation tient 48 heures au moins.
    for (hours, notices) in [(0, 4), (24, 3), (49, 3), (50, 4)] {
        sqlx::query("UPDATE service_settings SET notice_keep_hours = $1").bind(hours).execute(&pool).await?;
        assert_eq!(service_settings::waiting(&pool, now).await?, Waiting { replies: 1, notices }, "{hours}");
    }
    let gap = |address: &str, no_acks, no_check| Gaps { address: address.to_owned(), no_acks, no_check };
    assert_eq!(mailboxes::gaps(&pool).await?, [gap("a@example.org", false, true), gap("b@example.org", true, false)]);
    Ok(())
}
