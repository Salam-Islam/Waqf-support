//! P2-T4c2 : quelle réponse désigne un avis de non-remise (`bounce::cited`), en `app_rw`. Ce que la réception en inscrit :
//! `testkit/tests/bounce.rs`. Données inventées, domaines `example.*`.

#[path = "common/bounced_reply.rs"]
mod bounced_reply;

use bounced_reply::{CONVERSATION, MAILBOX, MESSAGE, TestResult, fixture, linked, run};
use domain::bounce::BounceOutcome;
use domain::ids::MailboxId;
use domain::parsed::DsnReport;
use domain::threading::{ConversationState, SenderCheck, ThreadDecision, TokenCheck};
use domain::{AckId, ConversationId};
use sqlx::PgPool;
use store::bounce::cited;
use store::ingest::thread_index;

const OTHER_MAILBOX: &str = "0190a8f0-0000-7000-8000-0000000000b2";
const REPLY_ID: &str = "0190a8f0-0000-7000-8000-0000000000e1@reply.example.org";
const CLIENT: &str = "nadia@example.net";

fn failed(original: &str, recipient: &str) -> DsnReport {
    DsnReport { failed: vec![recipient.into()], original_message_id: Some(original.into()), ..DsnReport::default() }
}

/// Ce que désigne l'avis `dsn` reçu par `mailbox`.
async fn found(app: &PgPool, mailbox: &str, dsn: &DsnReport) -> TestResult<Option<ThreadDecision>> {
    Ok(cited(&mut *app.acquire().await?, MailboxId::parse(mailbox)?, dsn).await?)
}

/// Le Message-ID, la boîte et le destinataire correspondent : la demande de la réponse, avec ce que dit l'avis.
#[tokio::test]
async fn ac_p2_t4_bounce_exact_match_designates_the_reply() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    let dsn = failed(REPLY_ID, "Nadia@example.net");
    assert_eq!(found(&app, MAILBOX, &dsn).await?, Some(linked(BounceOutcome::Failed)?));
    let delayed = DsnReport { failed: vec![], delayed: vec![CLIENT.into()], ..failed(REPLY_ID, CLIENT) };
    assert_eq!(found(&app, MAILBOX, &delayed).await?, Some(linked(BounceOutcome::Delayed)?));
    Ok(())
}

/// Un seul élément faux et l'avis ne désigne rien.
#[tokio::test]
async fn ac_p2_t4_bounce_any_mismatch_designates_nothing() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    let unknown = format!("{}2@reply.example.org", &MESSAGE[..35]);
    let elsewhere = format!("{MESSAGE}@example.net");
    let none = DsnReport { original_message_id: None, ..failed(REPLY_ID, CLIENT) };
    for (case, mailbox, dsn) in [
        ("autre boîte, même domaine", OTHER_MAILBOX, failed(REPLY_ID, CLIENT)),
        ("réponse inconnue", MAILBOX, failed(&unknown, CLIENT)),
        ("autre domaine", MAILBOX, failed(&elsewhere, CLIENT)),
        ("autre destinataire", MAILBOX, failed(REPLY_ID, "autre@example.net")),
        ("sans Message-ID", MAILBOX, none),
    ] {
        assert_eq!(found(&app, mailbox, &dsn).await?, None, "{case}");
    }
    Ok(())
}

/// Une réponse jamais remise au serveur de courrier n'a pas pu rebondir ; une adresse effacée ne correspond plus.
#[tokio::test]
async fn ac_p2_t4_bounce_needs_a_recorded_handover() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    run(&pool, "UPDATE outbound_emails SET recipient = 'erased@invalid'").await?;
    assert_eq!(found(&app, MAILBOX, &failed(REPLY_ID, CLIENT)).await?, None);
    assert_eq!(found(&app, MAILBOX, &failed(REPLY_ID, "erased@invalid")).await?, None, "valeur d'effacement nommée");
    run(&pool, "DELETE FROM outbound_emails").await?;
    assert_eq!(found(&app, MAILBOX, &failed(REPLY_ID, CLIENT)).await?, None);
    Ok(())
}

/// Réponse remise à deux adresses, l'une après l'autre : seule la dernière compte.
#[tokio::test]
async fn ac_p2_t4_bounce_compares_the_last_address_handed() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    run(
        &pool,
        "INSERT INTO outbound_emails (outbox_id, message_id, recipient, raw_sha256, size_bytes, attempt, handed_at)
         SELECT outbox_id, message_id, 'nouvelle@example.net', raw_sha256, size_bytes, 2, now() FROM outbound_emails",
    )
    .await?;
    assert_eq!(found(&app, MAILBOX, &failed(REPLY_ID, CLIENT)).await?, None);
    let last = failed(REPLY_ID, "nouvelle@example.net");
    assert_eq!(found(&app, MAILBOX, &last).await?, Some(linked(BounceOutcome::Failed)?));
    Ok(())
}

/// Demande fermée : l'avis ouvre une demande liée, que l'équipe voit. En spam, il y entre sans bruit.
#[tokio::test]
async fn ac_p2_t4_bounce_follows_the_status_of_the_request() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    let dsn = failed(REPLY_ID, CLIENT);
    run(&pool, "UPDATE conversations SET status = 'closed'").await?;
    let previous = ConversationId::parse(CONVERSATION)?;
    let new = ThreadDecision::NewLinked { previous, sender: SenderCheck::Mismatch };
    assert_eq!(found(&app, MAILBOX, &dsn).await?, Some(new));
    run(&pool, "UPDATE conversations SET status = 'spam', status_by_kind = 'system'").await?;
    assert_eq!(found(&app, MAILBOX, &dsn).await?, Some(linked(BounceOutcome::Failed)?));
    Ok(())
}

/// Le rattachement ordinaire lit l'état de la demande par la même fonction : spam et fermée y restent distinctes.
#[tokio::test]
async fn ac_p2_t4_bounce_shares_the_request_state_with_threading() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    let token = TokenCheck::Valid(ConversationId::parse(CONVERSATION)?);
    for (sql, want) in [
        ("UPDATE conversations SET status = 'resolved', status_by_kind = 'system'", ConversationState::Active),
        ("UPDATE conversations SET status = 'spam'", ConversationState::Spam),
        ("UPDATE conversations SET status = 'closed', status_by_kind = NULL", ConversationState::Closed),
    ] {
        run(&pool, sql).await?;
        let lookup = thread_index(&mut *app.acquire().await?, token, &[], None, None).await?;
        assert_eq!(lookup.known.iter().map(|k| k.state).collect::<Vec<_>>(), [want]);
    }
    Ok(())
}

const ACK: &str = "0190a8f0-0000-7000-8000-0000000000a7";

/// Un accusé de l'email reçu `e2`, remis à `omar@example.net`, dans la demande de la réponse.
async fn with_ack(pool: &PgPool) -> TestResult<PgPool> {
    let app = fixture(pool).await?;
    run(
        pool,
        "INSERT INTO messages (id, conversation_id, kind, author_contact_id, body_text)
           VALUES ('0190a8f0-0000-7000-8000-0000000000e2', '0190a8f0-0000-7000-8000-0000000000c1', 'inbound',
                   '0190a8f0-0000-7000-8000-0000000000d1', 'Salam');
         INSERT INTO outbox (id, kind, idempotency_key, payload, message_id, recipient, attempts, sent_at)
           VALUES ('0190a8f0-0000-7000-8000-0000000000a7', 'ack_email', 'ack:e2', '{}',
                   '0190a8f0-0000-7000-8000-0000000000e2', 'omar@example.net', 1, 'epoch');
         INSERT INTO outbound_emails (outbox_id, message_id, recipient, raw_sha256, size_bytes, attempt, handed_at)
           VALUES ('0190a8f0-0000-7000-8000-0000000000a7', '0190a8f0-0000-7000-8000-0000000000e2', 'omar@example.net',
                   decode(repeat('02', 32), 'hex'), 10, 1, 'epoch')",
    )
    .await?;
    Ok(app)
}

fn ack_failed(recipient: &str) -> DsnReport {
    failed(&format!("ack-{ACK}@reply.example.org"), recipient)
}

/// L'avis d'un accusé désigne la demande accusée, même fermée, si l'accusé, la boîte, le domaine et l'adresse correspondent.
#[tokio::test]
async fn ac_p1_t16_ack_bounce_designates_its_request() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = with_ack(&pool).await?;
    let want = |outcome| -> TestResult<_> {
        let (conversation, ack) = (ConversationId::parse(CONVERSATION)?, AckId::parse(ACK)?);
        Ok(Some(ThreadDecision::AckBounce { conversation, ack, outcome }))
    };
    let dsn = ack_failed("Omar@example.net");
    assert_eq!(found(&app, MAILBOX, &dsn).await?, want(BounceOutcome::Failed)?);
    let delayed = DsnReport { failed: vec![], delayed: vec!["omar@example.net".into()], ..ack_failed(CLIENT) };
    assert_eq!(found(&app, MAILBOX, &delayed).await?, want(BounceOutcome::Delayed)?);
    let unknown = failed(&format!("ack-{MESSAGE}@reply.example.org"), "omar@example.net");
    let reply_row = failed("ack-0190a8f0-0000-7000-8000-000000000071@reply.example.org", CLIENT);
    let elsewhere = failed(&format!("ack-{ACK}@example.net"), "omar@example.net");
    for (case, mailbox, other) in [
        ("autre boîte, même domaine", OTHER_MAILBOX, &dsn),
        ("accusé inconnu", MAILBOX, &unknown),
        ("ligne d'une réponse, pas d'un accusé", MAILBOX, &reply_row),
        ("autre domaine", MAILBOX, &elsewhere),
        ("adresse d'une réponse, pas de l'accusé", MAILBOX, &ack_failed(CLIENT)),
    ] {
        assert_eq!(found(&app, mailbox, other).await?, None, "{case}");
    }
    run(&pool, "UPDATE conversations SET status = 'closed'").await?;
    assert_eq!(found(&app, MAILBOX, &dsn).await?, want(BounceOutcome::Failed)?);
    run(&pool, "UPDATE outbound_emails SET recipient = 'erased@invalid'").await?;
    assert_eq!(found(&app, MAILBOX, &ack_failed("erased@invalid")).await?, None, "personne effacée");
    Ok(())
}
