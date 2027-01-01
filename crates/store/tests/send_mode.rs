//! P2-T10a : marche parallèle d'une boîte (envoi coupé). Une réponse d'une boîte en marche parallèle n'est jamais
//! réservée pour l'envoi : elle est retenue (ni envoyée ni en échec), et rien ne la fait partir plus tard. Le mode se
//! change par une commande du serveur, auditée. Données inventées, domaines `example.*`.

mod common;

use domain::mailbox::SendMode;
use domain::{EmailAddress, Timestamp};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::send;
use store::send_mode::{self, SendModeError, Waiting};

type R<T> = Result<T, Box<dyn std::error::Error>>;

const T0: i64 = 1_796_205_600_000_000;
const BOX_A: &str = "0190a8f0-0000-7000-8000-0000000000b1";
const BOX_B: &str = "0190a8f0-0000-7000-8000-0000000000b2";
const REPLY_A: &str = "0190a8f0-0000-7000-8000-0000000000e1";
const REPLY_B: &str = "0190a8f0-0000-7000-8000-0000000000e2";

fn at(micros: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(micros)?)
}

fn address(local: &str) -> R<EmailAddress> {
    Ok(EmailAddress::parse(&format!("{local}@example.org"))?)
}

/// Les connexions de l'application agissent en `app_rw`.
async fn app_pool(pool: &PgPool) -> R<PgPool> {
    let options = (*pool.connect_options()).clone();
    Ok(PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app_rw").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await?)
}

/// Deux boîtes (`a@`, `b@`), un agent, un contact.
async fn seed(pool: &PgPool) -> R<()> {
    sqlx::raw_sql(
        "INSERT INTO agents (id, email, display_name, role) VALUES ('0190a8f0-0000-7000-8000-00000000000a', 'agent@example.org', 'Aïcha', 'agent');
         INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref) VALUES
           ('0190a8f0-0000-7000-8000-0000000000b1', 'a@example.org', 'reply.example.org', 'imap.example.org', 993, 'smtp.example.org', 587, 'mailbox-a'),
           ('0190a8f0-0000-7000-8000-0000000000b2', 'b@example.org', 'reply.example.org', 'imap.example.org', 993, 'smtp.example.org', 587, 'mailbox-b');
         INSERT INTO contacts (id, display_name) VALUES ('0190a8f0-0000-7000-8000-0000000000d1', 'Nadia');",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Une demande de la boîte `mailbox` avec une réponse en file (message `reply`), disponible à partir de `not_before`.
async fn queued_reply(pool: &PgPool, mailbox: &str, reply: &str, not_before: i64) -> R<()> {
    let conversation: String = sqlx::query_scalar(
        "INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
         VALUES ('0190a8f0-0000-7000-8000-0000000000d1', $1::uuid, 'email', 'Écran noir', 'open', now()) RETURNING id::text",
    )
    .bind(mailbox)
    .fetch_one(pool)
    .await?;
    sqlx::query(
        "INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery)
         VALUES ($1::uuid, $2::uuid, 'public_reply', '0190a8f0-0000-7000-8000-00000000000a', 'Salam, c''est corrigé.', 'queued')",
    )
    .bind(reply)
    .bind(&conversation)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload, message_id, not_before, next_attempt_at)
         VALUES ('send_email', 'send_email:' || $1, jsonb_build_object('message_id', $1::text, 'conversation_id', $2::text),
                 $1::uuid, 'epoch'::timestamptz + $3::bigint * interval '1 microsecond', 'epoch')",
    )
    .bind(reply)
    .bind(&conversation)
    .bind(not_before)
    .execute(pool)
    .await?;
    Ok(())
}

async fn parallel(pool: &PgPool, mailbox: &str) -> R<()> {
    sqlx::query("UPDATE mailboxes SET send_mode = 'parallel' WHERE id = $1::uuid").bind(mailbox).execute(pool).await?;
    Ok(())
}

/// État de la réponse : (livraison du message, ligne retenue, ligne annulée, envoyée, morte).
async fn reply_state(pool: &PgPool, reply: &str) -> R<(String, bool, bool, bool, bool)> {
    Ok(sqlx::query_as(
        "SELECT m.delivery::text, o.held_at IS NOT NULL, o.cancelled_at IS NOT NULL, o.sent_at IS NOT NULL, o.dead_at IS NOT NULL
         FROM messages m JOIN outbox o ON o.message_id = m.id WHERE m.id = $1::uuid",
    )
    .bind(reply)
    .fetch_one(pool)
    .await?)
}

/// Un passage du travailleur d'envoi : la retenue, puis la réservation.
async fn claim(app: &PgPool, micros: i64) -> R<Option<String>> {
    send::hold(app, &testkit::send_worker_capability(), at(micros)?).await?;
    Ok(send::claim(app, &testkit::send_worker_capability(), at(micros)?).await?.map(|c| c.message_id))
}

fn held() -> (String, bool, bool, bool, bool) {
    ("held".to_owned(), true, true, false, false)
}

fn queued() -> (String, bool, bool, bool, bool) {
    ("queued".to_owned(), false, false, false, false)
}

#[tokio::test]
async fn ac_p2_t10_mailboxes_start_live() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let modes: Vec<String> = sqlx::query_scalar("SELECT send_mode FROM mailboxes ORDER BY id").fetch_all(&pool).await?;
    assert_eq!(modes, ["live", "live"]);
    Ok(())
}

/// La réponse d'une boîte en marche parallèle n'est jamais réservée : elle est retenue, et aucune trace de remise
/// n'est écrite (rien n'a été présenté au serveur de courrier).
#[tokio::test]
async fn ac_p2_t10_parallel_mailbox_reply_is_held_not_claimed() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    queued_reply(&pool, BOX_A, REPLY_A, 0).await?;
    parallel(&pool, BOX_A).await?;
    let app = app_pool(&pool).await?;
    assert_eq!(claim(&app, T0).await?, None);
    assert_eq!(reply_state(&pool, REPLY_A).await?, held());
    let handed: i64 = sqlx::query_scalar("SELECT count(*) FROM outbound_emails").fetch_one(&pool).await?;
    assert_eq!(handed, 0);
    assert_eq!(claim(&app, T0 + 3_600_000_000).await?, None, "une réponse retenue n'est jamais reprise");
    Ok(())
}

/// Seule la boîte en marche parallèle est retenue : la réponse de l'autre boîte part comme avant.
#[tokio::test]
async fn ac_p2_t10_only_the_parallel_mailbox_is_held() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    queued_reply(&pool, BOX_A, REPLY_A, 0).await?;
    queued_reply(&pool, BOX_B, REPLY_B, 0).await?;
    parallel(&pool, BOX_A).await?;
    let app = app_pool(&pool).await?;
    assert_eq!(claim(&app, T0).await?.as_deref(), Some(REPLY_B));
    assert_eq!(reply_state(&pool, REPLY_A).await?, held());
    Ok(())
}

/// Pendant le délai d'annulation, la réponse n'est pas encore retenue : son auteur peut toujours l'annuler.
#[tokio::test]
async fn ac_p2_t10_reply_in_cancel_window_is_not_held_yet() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    queued_reply(&pool, BOX_A, REPLY_A, T0 + 10_000_000).await?;
    parallel(&pool, BOX_A).await?;
    let app = app_pool(&pool).await?;
    assert_eq!(claim(&app, T0).await?, None);
    assert_eq!(reply_state(&pool, REPLY_A).await?, queued());
    assert_eq!(claim(&app, T0 + 10_000_000).await?, None);
    assert_eq!(reply_state(&pool, REPLY_A).await?, held());
    Ok(())
}

/// La commande passe la boîte en marche parallèle (rôle de l'application), retient sur-le-champ ce qui attendait, et
/// l'écrit au journal d'audit (acteur système, boîte visée, modes avant et après, nombre de réponses retenues).
#[tokio::test]
async fn ac_p2_t10_switch_to_parallel_holds_waiting_replies_and_is_audited() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    queued_reply(&pool, BOX_A, REPLY_A, T0 + 10_000_000).await?;
    queued_reply(&pool, BOX_B, REPLY_B, 0).await?;
    let app = app_pool(&pool).await?;
    let mut conn = app.acquire().await?;
    let change = send_mode::set(&mut conn, &address("a")?, SendMode::Parallel, Waiting::Hold, at(T0)?).await?;
    assert_eq!((change.mailbox.to_string().as_str(), change.held), (BOX_A, 1));
    let mode: String =
        sqlx::query_scalar("SELECT send_mode FROM mailboxes WHERE id = $1::uuid").bind(BOX_A).fetch_one(&pool).await?;
    assert_eq!(mode, "parallel");
    assert_eq!(reply_state(&pool, REPLY_A).await?, held());
    assert_eq!(reply_state(&pool, REPLY_B).await?, queued(), "l'autre boîte n'est pas touchée");
    let audit: (String, Option<String>, String, Option<String>, String) = sqlx::query_as(
        "SELECT actor_kind, actor_id::text, action, target, details::text FROM audit.audit_log ORDER BY seq DESC LIMIT 1",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        audit,
        (
            "system".into(),
            None,
            "mailbox.send_mode.changed".into(),
            Some(format!("mailbox:{BOX_A}")),
            r#"{"to": "parallel", "from": "live", "held": 1}"#.into()
        )
    );
    Ok(())
}

/// Rallumer l'envoi ne fait rien partir de ce qui a été écrit pendant la marche parallèle : ce qui attendait encore
/// est retenu dans la même transaction, et seules les réponses écrites ensuite partent.
#[tokio::test]
async fn ac_p2_t10_switch_back_to_live_sends_nothing_written_before() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    parallel(&pool, BOX_A).await?;
    queued_reply(&pool, BOX_A, REPLY_A, T0 + 10_000_000).await?;
    let app = app_pool(&pool).await?;
    let mut conn = app.acquire().await?;
    let change = send_mode::set(&mut conn, &address("a")?, SendMode::Live, Waiting::Refuse, at(T0)?).await?;
    assert_eq!(change.held, 1);
    assert_eq!(claim(&app, T0 + 20_000_000).await?, None);
    assert_eq!(reply_state(&pool, REPLY_A).await?, held());
    queued_reply(&pool, BOX_A, REPLY_B, 0).await?;
    assert_eq!(claim(&app, T0 + 20_000_000).await?.as_deref(), Some(REPLY_B), "l'envoi est rallumé");
    Ok(())
}

/// Une réponse déjà remise au travailleur d'envoi (bail en cours) n'est pas touchée par le basculement : elle finit son
/// envoi, et son issue s'écrit comme d'habitude.
#[tokio::test]
async fn ac_p2_t10_reply_already_claimed_is_left_to_finish() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    queued_reply(&pool, BOX_A, REPLY_A, 0).await?;
    let app = app_pool(&pool).await?;
    let claimed = send::claim(&app, &testkit::send_worker_capability(), at(T0)?).await?.ok_or("rien de réservé")?;
    let mut conn = app.acquire().await?;
    assert_eq!(send_mode::set(&mut conn, &address("a")?, SendMode::Parallel, Waiting::Hold, at(T0)?).await?.held, 0);
    assert!(send::finish_sent(&app, testkit::send_worker_capability(), &claimed, at(T0)?).await?);
    let delivery: String = sqlx::query_scalar("SELECT delivery::text FROM messages WHERE id = $1::uuid")
        .bind(REPLY_A)
        .fetch_one(&pool)
        .await?;
    assert_eq!(delivery, "sent");
    Ok(())
}

#[tokio::test]
async fn ac_p2_t10_switch_refuses_an_unknown_mailbox() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app_pool(&pool).await?;
    let mut conn = app.acquire().await?;
    let refused = send_mode::set(&mut conn, &address("inconnue")?, SendMode::Parallel, Waiting::Hold, at(T0)?).await;
    assert!(matches!(refused, Err(SendModeError::NoMailbox)), "{refused:?}");
    Ok(())
}

/// Demander le mode déjà en place est refusé sans rien écrire : pas de ligne d'audit pour un geste sans effet.
#[tokio::test]
async fn ac_p2_t10_switch_refuses_the_mode_already_set() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app_pool(&pool).await?;
    let mut conn = app.acquire().await?;
    let before: i64 = sqlx::query_scalar("SELECT count(*) FROM audit.audit_log").fetch_one(&pool).await?;
    let refused = send_mode::set(&mut conn, &address("a")?, SendMode::Live, Waiting::Refuse, at(T0)?).await;
    assert!(matches!(refused, Err(SendModeError::AlreadySet)), "{refused:?}");
    let after: i64 = sqlx::query_scalar("SELECT count(*) FROM audit.audit_log").fetch_one(&pool).await?;
    assert_eq!(before, after);
    Ok(())
}

/// La base refuse une ligne « retenue » qui ne serait pas aussi arrêtée sans envoi (même instant d'annulation) : aucun
/// chemin ne peut la reprendre ni la dire partie.
#[tokio::test]
async fn ac_p2_t10_held_row_is_stopped_without_sending() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    queued_reply(&pool, BOX_A, REPLY_A, 0).await?;
    let mut conn = pool.acquire().await?;
    for sql in [
        "UPDATE outbox SET held_at = now()",
        "UPDATE outbox SET held_at = now(), cancelled_at = now() - interval '1 second'",
        "UPDATE outbox SET held_at = now(), cancelled_at = now(), sent_at = now()",
    ] {
        let state = common::as_role(&mut conn, "app_rw", sql).await?;
        assert_eq!(state.as_deref(), Some(common::CHECK_VIOLATION), "{sql}");
    }
    assert_eq!(
        common::as_role(&mut conn, "app_rw", "UPDATE outbox SET held_at = now(), cancelled_at = now()").await?,
        None
    );
    Ok(())
}

/// Le rôle de l'application change le mode d'envoi, ni l'adresse d'une boîte ni sa façon de se connecter. Depuis P2-T38c il
/// écrit aussi les serveurs, mais la base garde chaque secret à ses premiers : il ne peut l'envoyer ailleurs.
#[tokio::test]
async fn ac_p2_t10_app_role_changes_only_the_send_mode() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let mut conn = pool.acquire().await?;
    assert_eq!(common::as_role(&mut conn, "app_rw", "UPDATE mailboxes SET send_mode = 'parallel'").await?, None);
    for sql in ["UPDATE mailboxes SET address = 'autre@example.net'", "UPDATE mailboxes SET imap_auth = 'xoauth2'"] {
        let state = common::as_role(&mut conn, "app_rw", sql).await?;
        assert_eq!(state.as_deref(), Some(common::INSUFFICIENT_PRIVILEGE), "{sql}");
    }
    let state = common::as_role(&mut conn, "app_rw", "UPDATE mailboxes SET smtp_host = 'evil.example.net'").await?;
    assert_eq!(state.as_deref(), Some(common::CHECK_VIOLATION));
    let state = common::as_role(&mut conn, "app_rw", "UPDATE mailboxes SET send_mode = 'off'").await?;
    assert_eq!(state.as_deref(), Some(common::CHECK_VIOLATION));
    Ok(())
}

/// Couper l'envoi retiendrait pour toujours des réponses écrites en mode normal (délai d'annulation, relance après une
/// panne) : sans accord explicite, la commande refuse, dit combien attendent, et n'écrit rien.
#[tokio::test]
async fn ac_p2_t10_switch_to_parallel_refuses_waiting_replies_unless_asked() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    queued_reply(&pool, BOX_A, REPLY_A, T0 + 10_000_000).await?;
    let app = app_pool(&pool).await?;
    let mut conn = app.acquire().await?;
    let refused = send_mode::set(&mut conn, &address("a")?, SendMode::Parallel, Waiting::Refuse, at(T0)?).await;
    assert!(matches!(refused, Err(SendModeError::Waiting(1))), "{refused:?}");
    let mode: String =
        sqlx::query_scalar("SELECT send_mode FROM mailboxes WHERE id = $1::uuid").bind(BOX_A).fetch_one(&pool).await?;
    assert_eq!(mode, "live");
    assert_eq!(reply_state(&pool, REPLY_A).await?, queued());
    let audited: i64 = sqlx::query_scalar("SELECT count(*) FROM audit.audit_log").fetch_one(&pool).await?;
    assert_eq!(audited, 0);
    assert_eq!(send_mode::set(&mut conn, &address("a")?, SendMode::Parallel, Waiting::Hold, at(T0)?).await?.held, 1);
    Ok(())
}

/// Sans réponse en attente, couper l'envoi ne demande rien de plus.
#[tokio::test]
async fn ac_p2_t10_switch_to_parallel_without_waiting_replies_needs_no_consent() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app_pool(&pool).await?;
    let mut conn = app.acquire().await?;
    assert_eq!(send_mode::set(&mut conn, &address("a")?, SendMode::Parallel, Waiting::Refuse, at(T0)?).await?.held, 0);
    Ok(())
}

/// Plus de réponses en attente que la borne : refus sans rien écrire (une seule transaction, bornée).
#[tokio::test]
async fn ac_p2_t10_switch_refuses_too_many_waiting_replies() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    queued_reply(&pool, BOX_A, REPLY_A, 0).await?;
    more_replies(&pool, i64::from(domain::limits::SEND_MODE_HOLD_MAX)).await?;
    let app = app_pool(&pool).await?;
    let mut conn = app.acquire().await?;
    let refused = send_mode::set(&mut conn, &address("a")?, SendMode::Parallel, Waiting::Hold, at(T0)?).await;
    assert!(matches!(refused, Err(SendModeError::TooMany)), "{refused:?}");
    let held: i64 =
        sqlx::query_scalar("SELECT count(*) FROM outbox WHERE held_at IS NOT NULL").fetch_one(&pool).await?;
    assert_eq!(held, 0);
    Ok(())
}

/// Ajoute `n` réponses en attente dans la conversation de `REPLY_A`.
async fn more_replies(pool: &PgPool, n: i64) -> R<()> {
    sqlx::query(
        "WITH c AS (SELECT conversation_id FROM messages WHERE id = $1::uuid),
              m AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
                    SELECT conversation_id, 'public_reply', '0190a8f0-0000-7000-8000-00000000000a', 'Salam', 'queued'
                    FROM c, generate_series(1, $2::bigint) RETURNING id)
         INSERT INTO outbox (kind, idempotency_key, payload, message_id)
         SELECT 'send_email', 'send_email:' || id, '{}', id FROM m",
    )
    .bind(REPLY_A)
    .bind(n)
    .execute(pool)
    .await?;
    Ok(())
}

/// Exactement la borne de réponses en attente : le changement passe et les retient toutes.
#[tokio::test]
async fn ac_p2_t10_switch_holds_up_to_the_limit() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    queued_reply(&pool, BOX_A, REPLY_A, 0).await?;
    let max = i64::from(domain::limits::SEND_MODE_HOLD_MAX);
    more_replies(&pool, max - 1).await?;
    let app = app_pool(&pool).await?;
    let mut conn = app.acquire().await?;
    send_mode::set(&mut conn, &address("a")?, SendMode::Parallel, Waiting::Hold, at(T0)?).await?;
    let held: i64 =
        sqlx::query_scalar("SELECT count(*) FROM outbox WHERE held_at IS NOT NULL").fetch_one(&pool).await?;
    assert_eq!(held, max);
    Ok(())
}

/// Une réponse retenue ne peut pas être remise en file, même par le rôle de l'application (web compromis) : sa ligne
/// reste arrêtée (`held_at` et `cancelled_at` figés) et son message reste `held`. La purge de la charge utile reste
/// permise.
#[tokio::test]
async fn ac_p2_t10_held_reply_cannot_be_put_back_in_the_queue() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    queued_reply(&pool, BOX_A, REPLY_A, 0).await?;
    parallel(&pool, BOX_A).await?;
    let app = app_pool(&pool).await?;
    assert_eq!(claim(&app, T0).await?, None);
    let mut conn = pool.acquire().await?;
    for sql in [
        "UPDATE outbox SET held_at = NULL, cancelled_at = NULL",
        "UPDATE outbox SET held_at = NULL",
        "UPDATE outbox SET held_at = now(), cancelled_at = now()",
        "UPDATE messages SET delivery = 'queued' WHERE delivery = 'held'",
        "UPDATE messages SET delivery = 'failed' WHERE delivery = 'held'",
    ] {
        let state = common::as_role(&mut conn, "app_rw", sql).await?;
        assert_eq!(state.as_deref(), Some("23000"), "{sql}");
    }
    assert_eq!(common::as_role(&mut conn, "app_rw", "UPDATE outbox SET payload = '{}'").await?, None);
    assert_eq!(reply_state(&pool, REPLY_A).await?, held());
    Ok(())
}

/// Une relance en attente après une panne (tentative déjà faite, sans bail) est retenue comme les autres.
#[tokio::test]
async fn ac_p2_t10_retry_waiting_after_a_failure_is_held() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    queued_reply(&pool, BOX_A, REPLY_A, 0).await?;
    sqlx::query(
        "UPDATE outbox SET attempts = 2, send_error = 'network',
                next_attempt_at = 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' + interval '5 minutes'",
    )
    .bind(T0)
    .execute(&pool)
    .await?;
    parallel(&pool, BOX_A).await?;
    let app = app_pool(&pool).await?;
    assert_eq!(claim(&app, T0).await?, None);
    assert_eq!(reply_state(&pool, REPLY_A).await?, held());
    Ok(())
}

/// Chaque réponse retenue par le travailleur d'envoi est écrite au journal d'audit (acteur système, le message visé,
/// sans contenu), comme une annulation.
#[tokio::test]
async fn ac_p2_t10_claim_audits_each_held_reply() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    queued_reply(&pool, BOX_A, REPLY_A, 0).await?;
    parallel(&pool, BOX_A).await?;
    let app = app_pool(&pool).await?;
    assert_eq!(claim(&app, T0).await?, None);
    let audit: Vec<(String, String, Option<String>, String)> =
        sqlx::query_as("SELECT actor_kind, action, target, details::text FROM audit.audit_log ORDER BY seq")
            .fetch_all(&pool)
            .await?;
    assert_eq!(audit, [("system".into(), "reply.held".into(), Some(format!("message:{REPLY_A}")), "{}".into())]);
    Ok(())
}

/// Une réservation retient au plus `HOLD_BATCH_MAX` réponses ; les suivantes le sont à la réservation suivante.
#[tokio::test]
async fn ac_p2_t10_claim_holds_a_bounded_batch() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    queued_reply(&pool, BOX_A, REPLY_A, 0).await?;
    sqlx::query(
        "WITH c AS (SELECT conversation_id FROM messages WHERE id = $1::uuid),
              m AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
                    SELECT conversation_id, 'public_reply', '0190a8f0-0000-7000-8000-00000000000a', 'Salam', 'queued'
                    FROM c, generate_series(1, $2::bigint) RETURNING id)
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, not_before, next_attempt_at)
         SELECT 'send_email', 'send_email:' || id, '{}', id, 'epoch', 'epoch' FROM m",
    )
    .bind(REPLY_A)
    .bind(i64::from(domain::limits::HOLD_BATCH_MAX))
    .execute(&pool)
    .await?;
    parallel(&pool, BOX_A).await?;
    let app = app_pool(&pool).await?;
    let held = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM messages WHERE delivery = 'held'").fetch_one(&pool).await
    };
    assert_eq!(claim(&app, T0).await?, None);
    assert_eq!(held().await?, i64::from(domain::limits::HOLD_BATCH_MAX));
    assert_eq!(claim(&app, T0).await?, None);
    assert_eq!(held().await?, i64::from(domain::limits::HOLD_BATCH_MAX) + 1);
    Ok(())
}

/// Course entre la réservation et un changement de mode pas encore validé : la réservation attend la fin du changement,
/// puis voit la marche parallèle et retient la réponse au lieu de l'envoyer.
#[tokio::test]
async fn ac_p2_t10_claim_waits_for_a_mode_change_in_progress() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    queued_reply(&pool, BOX_A, REPLY_A, 0).await?;
    let app = app_pool(&pool).await?;
    let mut change = pool.begin().await?;
    sqlx::query("SELECT 1 FROM mailboxes WHERE id = $1::uuid FOR UPDATE").bind(BOX_A).execute(&mut *change).await?;
    sqlx::query("UPDATE mailboxes SET send_mode = 'parallel' WHERE id = $1::uuid")
        .bind(BOX_A)
        .execute(&mut *change)
        .await?;
    let now = at(T0)?;
    let worker = tokio::spawn({
        let app = app.clone();
        async move {
            send::hold(&app, &testkit::send_worker_capability(), now).await?;
            send::claim(&app, &testkit::send_worker_capability(), now).await
        }
    });
    testkit::db::wait_for_locks(&pool, 1).await?;
    assert!(!worker.is_finished(), "la réservation doit attendre le changement de mode");
    change.commit().await?;
    let claimed = worker.await??;
    assert_eq!(claimed.map(|c| c.message_id), None);
    assert_eq!(reply_state(&pool, REPLY_A).await?, held());
    Ok(())
}

/// Relecture de la PR 277 : la retenue et son audit se font dans leur propre transaction, avant la réservation. Si la
/// chaîne d'audit est occupée au-delà du délai de son verrou (2 s), la retenue échoue seule : la réponse d'une boîte en
/// service part quand même, et celle de la boîte en marche parallèle n'est pas réservée (retenue au passage suivant).
#[tokio::test]
async fn ac_p2_t10_claim_serves_live_mailboxes_when_the_audit_chain_is_busy() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    queued_reply(&pool, BOX_A, REPLY_A, 0).await?;
    queued_reply(&pool, BOX_B, REPLY_B, 0).await?;
    parallel(&pool, BOX_A).await?;
    let app = app_pool(&pool).await?;
    let mut busy = pool.begin().await?;
    sqlx::query("SELECT 1 FROM audit.chain_lock FOR UPDATE").execute(&mut *busy).await?;
    let cap = testkit::send_worker_capability();
    let busy_hold = send::hold(&app, &cap, at(T0)?).await;
    assert!(busy_hold.is_err(), "la retenue attend la chaîne d'audit puis renonce : {busy_hold:?}");
    let claimed = send::claim(&app, &cap, at(T0)?).await?.map(|c| c.message_id);
    busy.rollback().await?;
    assert_eq!(claimed.as_deref(), Some(REPLY_B), "la boîte en service ne dépend pas de l'audit des retenues");
    assert_eq!(reply_state(&pool, REPLY_A).await?, queued(), "retenue remise au passage suivant, jamais réservée");
    assert_eq!(claim(&app, T0).await?, None);
    assert_eq!(reply_state(&pool, REPLY_A).await?, held());
    Ok(())
}

/// Relecture de la PR 277 : les réponses retenues par le changement de mode ont chacune leur ligne `reply.held`, comme
/// celles que retient le travailleur d'envoi, écrites avant la ligne du changement.
#[tokio::test]
async fn ac_p2_t10_switch_audits_each_held_reply() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    queued_reply(&pool, BOX_A, REPLY_A, T0 + 10_000_000).await?;
    let app = app_pool(&pool).await?;
    let mut conn = app.acquire().await?;
    send_mode::set(&mut conn, &address("a")?, SendMode::Parallel, Waiting::Hold, at(T0)?).await?;
    let audit: Vec<(String, String, Option<String>)> =
        sqlx::query_as("SELECT actor_kind, action, target FROM audit.audit_log ORDER BY seq").fetch_all(&pool).await?;
    assert_eq!(
        audit,
        [
            ("system".into(), "reply.held".into(), Some(format!("message:{REPLY_A}"))),
            ("system".into(), "mailbox.send_mode.changed".into(), Some(format!("mailbox:{BOX_A}"))),
        ]
    );
    Ok(())
}

/// Relecture de la PR 277 : le refus pour trop de réponses en attente dit quoi faire, et où lire la procédure.
#[test]
fn ac_p2_t10_too_many_waiting_says_what_to_do() {
    let text = SendModeError::TooMany.to_string();
    assert!(text.contains(&domain::limits::SEND_MODE_HOLD_MAX.to_string()), "{text}");
    assert!(text.contains("send_replies"), "{text}");
    assert!(text.contains("OPERATIONS §2"), "{text}");
}

/// Une réponse entre dans la boîte pendant que son envoi est coupé : le changement attend qu'elle soit écrite, puis la
/// retient et la compte.
#[tokio::test]
async fn ac_p2_t10_mode_change_waits_for_a_reply_in_progress() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    queued_reply(&pool, BOX_B, REPLY_A, 0).await?;
    let mut writer = pool.begin().await?;
    // La clé étrangère prend la boîte en partage (`FOR KEY SHARE`), comme la mise en file d'une réponse.
    sqlx::query("UPDATE conversations SET mailbox_id = $1::uuid").bind(BOX_A).execute(&mut *writer).await?;
    let (mut conn, a, now) = (pool.acquire().await?, address("a")?, at(T0)?);
    let change =
        tokio::spawn(async move { send_mode::set(&mut conn, &a, SendMode::Parallel, Waiting::Hold, now).await });
    testkit::db::wait_for_locks(&pool, 1).await?;
    writer.commit().await?;
    assert_eq!(change.await??.held, 1);
    assert_eq!(reply_state(&pool, REPLY_A).await?, held());
    Ok(())
}

/// Une réponse qui attend dans une autre boîte n'empêche pas de couper l'envoi de celle-ci.
#[tokio::test]
async fn ac_p2_t10_switch_ignores_replies_of_another_mailbox() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    queued_reply(&pool, BOX_B, REPLY_B, 0).await?;
    let mut conn = app_pool(&pool).await?.acquire().await?;
    let change = send_mode::set(&mut conn, &address("a")?, SendMode::Parallel, Waiting::Refuse, at(T0)?).await?;
    assert_eq!(change.held, 0);
    assert_eq!(reply_state(&pool, REPLY_B).await?, queued());
    Ok(())
}

/// Le passage du travailleur ne retient pas une réponse déjà réservée : elle est peut-être déjà partie, son issue reste à inscrire.
#[tokio::test]
async fn ac_p2_t10_worker_hold_leaves_a_claimed_reply() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    queued_reply(&pool, BOX_A, REPLY_A, 0).await?;
    let app = app_pool(&pool).await?;
    assert_eq!(claim(&app, T0).await?.as_deref(), Some(REPLY_A));
    parallel(&pool, BOX_A).await?;
    send::hold(&app, &testkit::send_worker_capability(), at(T0)?).await?;
    assert_eq!(reply_state(&pool, REPLY_A).await?, queued());
    Ok(())
}
