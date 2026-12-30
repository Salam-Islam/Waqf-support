//! P2-T4c2 : ce que la réception inscrit d'un avis de non-remise (`commit_inbound`), en `app_rw`. Ici et non dans `store` :
//! seul `testkit` (jamais en production) peut créer la capacité `CanIngest` pour un test. Données inventées.

#[path = "../../store/tests/common/bounced_reply.rs"]
mod bounced_reply;

use bounced_reply::{CONVERSATION, MAILBOX, MESSAGE, TestResult, fixture, linked, run};
use domain::auth::{AuthResults, AuthVerdict, Verified};
use domain::authz::CanIngest;
use domain::bounce::BounceOutcome;
use domain::classify::Category;
use domain::ids::MailboxId;
use domain::parsed::{IdempotenceKey, ParsedEmail, Sender};
use domain::threading::ThreadDecision;
use domain::{ConversationId, Timestamp};
use sqlx::PgPool;
use store::ack::{Acked, AutoAcks};
use store::conversation::RepoError;
use store::ingest::{Ingested, Received, ReceptionCaps, commit_inbound, pending};
use store::send;

const NOW: i64 = 1_796_205_600_000_000;

/// L'email `raw` (un octet : deux avis différents) entre avec la décision `thread`.
async fn enters(
    pool: &PgPool,
    app: &PgPool,
    raw: u8,
    thread: ThreadDecision,
) -> TestResult<Result<Ingested, RepoError>> {
    let from = "mailer-daemon@mx.example.net";
    receives(pool, app, raw, thread, (from, AuthResults::Unknown)).await
}

/// Le même, de l'expéditeur et avec le verdict `sender`.
async fn receives(
    pool: &PgPool,
    app: &PgPool,
    raw: u8,
    thread: ThreadDecision,
    sender: (&str, AuthResults),
) -> TestResult<Result<Ingested, RepoError>> {
    sqlx::query(
        "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes, received_at)
         VALUES ($1::uuid, 'inbox', 1, $2, 'stored', $3, 100, now())",
    )
    .bind(MAILBOX)
    .bind(i64::from(raw))
    .bind(vec![raw; 32])
    .execute(pool)
    .await?;
    let waiting = pending(&mut *app.acquire().await?, &[MailboxId::parse(MAILBOX)?], 1).await?;
    let (from, auth) = sender;
    let email = ParsedEmail {
        message_id: None,
        key: IdempotenceKey::Raw,
        in_reply_to: vec![],
        references: vec![],
        from: Sender { raw: Some(from.into()), display_name: None, address: domain::EmailAddress::parse(from).ok() },
        recipients: vec!["support@example.org".into()],
        subject: "Undelivered Mail".into(),
        date: None,
        classification_headers: vec![],
        report: None,
        text: Some("Non remis.".into()),
        html: None,
        attachments: vec![],
        auth,
        suspicion: vec![],
        dsn: None,
        language: None,
    };
    let received = Received {
        pending: waiting.first().ok_or("email stocké")?,
        email: &email,
        category: Category::Bounce,
        thread,
        now: Timestamp::from_unix_micros(NOW)?,
        html_clean: None,
        files: &[],
        acks: AutoAcks::Off,
    };
    let cap = CanIngest::for_reception_job;
    Ok(commit_inbound(
        app,
        received,
        ReceptionCaps { open: cap(), status: cap(), language: cap(), routing: cap(), priority: cap() },
    )
    .await)
}

/// (statut de la demande, remise de la réponse, code de la ligne d'outbox).
async fn state(pool: &PgPool) -> TestResult<(String, String, Option<String>)> {
    Ok(sqlx::query_as(
        "SELECT c.status::text, m.delivery::text, o.send_error FROM conversations c
         JOIN messages m ON m.conversation_id = c.id JOIN outbox o ON o.message_id = m.id AND o.kind = 'send_email' WHERE c.id = $1::uuid",
    )
    .bind(CONVERSATION)
    .fetch_one(pool)
    .await?)
}

fn want(status: &str, delivery: &str, code: Option<&str>) -> (String, String, Option<String>) {
    (status.into(), delivery.into(), code.map(Into::into))
}

async fn events(pool: &PgPool) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar("SELECT type FROM conversation_events ORDER BY id").fetch_all(pool).await?)
}

/// Demande en spam : l'avis y entre, l'échec est au journal, le statut reste.
#[tokio::test]
async fn ac_p2_t4_bounce_in_spam_request_keeps_its_status() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    run(&pool, "UPDATE conversations SET status = 'spam', status_by_kind = 'system'").await?;
    enters(&pool, &app, 1, linked(BounceOutcome::Failed)?).await??;
    assert_eq!(state(&pool).await?, want("spam", "failed", Some("smtp_permanent")));
    assert_eq!(events(&pool).await?, ["PublicReplyFailed"]);
    Ok(())
}

/// Échec définitif : la réponse et la demande changent ensemble. Un second avis ne s'écrit pas deux fois au journal, même
/// si la demande est repartie en attente entre-temps.
#[tokio::test]
async fn ac_p2_t4_bounce_failure_recorded_once() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    let entered = enters(&pool, &app, 1, linked(BounceOutcome::Failed)?).await??;
    assert_eq!(entered, Ingested::Message { conversation: ConversationId::parse(CONVERSATION)?, ack: Acked::Not });
    assert_eq!(state(&pool).await?, want("open", "failed", Some("smtp_permanent")));
    assert_eq!(events(&pool).await?, ["PublicReplyFailed", "StatusChanged"]);
    let warned = "SELECT count(*) FROM outbox WHERE payload->>'template' = 'conversation_reply_failed'";
    assert_eq!(sqlx::query_scalar::<_, i64>(warned).fetch_one(&pool).await?, 1, "ac_p2_t31 : non-remise");
    let kept: bool =
        sqlx::query_scalar("SELECT sent_at = 'epoch' AND dead_at IS NULL FROM outbox WHERE kind = 'send_email'")
            .fetch_one(&pool)
            .await?;
    assert!(kept, "l'heure d'envoi reste, la ligne n'est pas « jamais partie »");
    run(&pool, "UPDATE conversations SET status = 'pending'").await?;
    enters(&pool, &app, 2, linked(BounceOutcome::Failed)?).await??;
    assert_eq!(state(&pool).await?.0, "pending");
    assert_eq!(events(&pool).await?.len(), 2);
    assert_eq!(sqlx::query_scalar::<_, i64>(warned).fetch_one(&pool).await?, 1);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t4_bounce_delay_writes_only_the_message() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    enters(&pool, &app, 1, linked(BounceOutcome::Delayed)?).await??;
    assert_eq!(state(&pool).await?, want("pending", "sent", None));
    assert!(events(&pool).await?.is_empty());
    let row: (String, bool) = sqlx::query_as(
        "SELECT m.conversation_id::text, e.sender_mismatch FROM messages m JOIN email_meta e ON e.message_id_pk = m.id",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(row, (CONVERSATION.to_owned(), true));
    Ok(())
}

/// La demande s'est fermée entre la lecture et l'écriture : rien n'est écrit, l'email sera repris.
#[tokio::test]
async fn ac_p2_t4_bounce_refused_when_closed_meanwhile() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    run(&pool, "UPDATE conversations SET status = 'closed'").await?;
    for (raw, outcome) in [(1, BounceOutcome::Failed), (2, BounceOutcome::Delayed)] {
        let entered = enters(&pool, &app, raw, linked(outcome)?).await?;
        assert!(matches!(entered, Err(RepoError::StaleVersion)), "{entered:?}");
    }
    assert_eq!(state(&pool).await?, want("closed", "sent", None));
    Ok(())
}

/// L'avis arrive avant que le travailleur ait inscrit « envoyé » : l'échec l'emporte, la ligne est terminée et la
/// réponse n'est ni renvoyée ni notée envoyée ensuite.
#[tokio::test]
async fn ac_p2_t4_bounce_before_the_send_is_recorded_wins() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    run(&pool, "UPDATE messages SET delivery = 'queued'; UPDATE outbox SET sent_at = NULL, lease_until = now()")
        .await?;
    enters(&pool, &app, 1, linked(BounceOutcome::Failed)?).await??;
    assert_eq!(state(&pool).await?, want("open", "failed", Some("smtp_permanent")));
    let now = Timestamp::from_unix_micros(NOW)?;
    let ended: (Option<i64>, bool) =
        sqlx::query_as("SELECT (extract(epoch FROM dead_at) * 1000000)::bigint, lease_until IS NULL FROM outbox")
            .fetch_one(&pool)
            .await?;
    assert_eq!(ended, (Some(NOW), true));
    let claimed = send::Claimed {
        outbox_id: "0190a8f0-0000-7000-8000-000000000071".into(),
        message_id: MESSAGE.into(),
        attempts: 1,
        due_us: 0,
    };
    assert!(!send::finish_sent(&app, testkit::send_worker_capability(), &claimed, now).await?);
    assert_eq!(state(&pool).await?.1, "failed");
    Ok(())
}

/// Résultat d'envoi inconnu, puis avis d'échec : le contrôle d'« Envoyés » trouverait la copie et noterait la réponse
/// « envoyée ». L'avis dit le contraire, donc ce contrôle n'a plus lieu.
#[tokio::test]
async fn ac_p2_t4_bounce_ends_the_sent_folder_check() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    run(
        &pool,
        "UPDATE messages SET delivery = 'failed';
         UPDATE outbox SET sent_at = NULL, send_error = 'unknown_result', dead_at = 'epoch'::timestamptz + 1796205000 * interval '1 second'",
    )
    .await?;
    let now = Timestamp::from_unix_micros(NOW)?;
    assert_eq!(send::unsettled(&app, now, 10).await?.len(), 1);
    enters(&pool, &app, 1, linked(BounceOutcome::Failed)?).await??;
    assert!(send::unsettled(&app, now, 10).await?.is_empty());
    assert!(events(&pool).await?.is_empty(), "l'échec était déjà au journal");
    Ok(())
}

/// L'avis entre pendant que le contrôle cherche la copie dans « Envoyés » : la copie trouvée ne remet pas la réponse en
/// « envoyé », sinon la demande serait résolue seule alors que le client n'a rien reçu.
#[tokio::test]
async fn ac_p2_t4_bounce_during_the_sent_folder_check_wins() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    run(
        &pool,
        "UPDATE conversations SET status = 'open';
         UPDATE messages SET delivery = 'failed';
         UPDATE outbox SET sent_at = NULL, send_error = 'unknown_result', dead_at = 'epoch'::timestamptz + 1796205000 * interval '1 second'",
    )
    .await?;
    let now = Timestamp::from_unix_micros(NOW)?;
    let due = send::unsettled(&app, now, 10).await?;
    enters(&pool, &app, 1, linked(BounceOutcome::Failed)?).await??;
    let settled = send::settle_sent(&app, testkit::send_worker_capability(), due.first().ok_or("contrôle dû")?, now);
    assert!(!settled.await?);
    assert_eq!(state(&pool).await?, want("open", "failed", Some("smtp_permanent")));
    assert!(events(&pool).await?.is_empty());
    Ok(())
}

/// Une réponse au résultat inconnu, renvoyée par un agent, puis rejetée : toutes ses lignes d'outbox deviennent un échec
/// connu, sinon la page dirait encore « résultat inconnu » (elle le dit dès qu'une ligne le porte).
#[tokio::test]
async fn ac_p2_t4_bounce_after_a_resend_is_a_known_failure() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = fixture(&pool).await?;
    run(
        &pool,
        "UPDATE outbox SET sent_at = NULL, send_error = 'unknown_result', dead_at = 'epoch';
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, attempts, sent_at)
           SELECT kind, 'send_email:e1:2', payload, message_id, recipient, 1, now() FROM outbox",
    )
    .await?;
    enters(&pool, &app, 1, linked(BounceOutcome::Failed)?).await??;
    let number: i64 = sqlx::query_scalar("SELECT number FROM conversations").fetch_one(&pool).await?;
    let number = domain::ConversationNumber::new(number.try_into()?)?;
    let page = store::inbox::conversation(&mut *app.acquire().await?, number, None).await?.ok_or("demande absente")?;
    let shown: Vec<&str> =
        page.messages.iter().filter(|m| m.kind == "public_reply").map(|m| m.delivery.as_str()).collect();
    assert_eq!(shown, ["failed"]);
    Ok(())
}

/// La fixture, avec l'adresse du contact de la demande.
async fn with_address(pool: &PgPool) -> TestResult<PgPool> {
    let app = fixture(pool).await?;
    run(pool, "INSERT INTO contact_emails (email, contact_id) VALUES ('nadia@example.net', '0190a8f0-0000-7000-8000-0000000000d1')")
        .await?;
    Ok(app)
}

async fn address(pool: &PgPool) -> TestResult<String> {
    Ok(sqlx::query_scalar("SELECT status::text FROM contact_emails WHERE email = 'nadia@example.net'")
        .fetch_one(pool)
        .await?)
}

/// Un retard ou un échec ordinaire ne touche pas l'adresse ; un code « adresse inexistante » la met en échec. Le même
/// échec relu après une levée ne la remet pas en échec.
#[tokio::test]
async fn ac_p2_t27_reception_marks_only_a_dead_address() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = with_address(&pool).await?;
    enters(&pool, &app, 1, linked(BounceOutcome::Delayed)?).await??;
    assert_eq!(address(&pool).await?, "unverified");
    enters(&pool, &app, 2, linked(BounceOutcome::AddressGone)?).await??;
    assert_eq!(address(&pool).await?, "bouncing");
    assert_eq!(state(&pool).await?.1, "failed", "le même effet qu'un échec ordinaire");
    run(&pool, "UPDATE contact_emails SET status = 'unverified', bounced_at = NULL").await?;
    enters(&pool, &app, 3, linked(BounceOutcome::AddressGone)?).await??;
    assert_eq!(address(&pool).await?, "unverified");
    Ok(())
}

#[tokio::test]
async fn ac_p2_t27_an_ordinary_failure_leaves_the_address() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = with_address(&pool).await?;
    enters(&pool, &app, 1, linked(BounceOutcome::Failed)?).await??;
    assert_eq!(state(&pool).await?.1, "failed");
    assert_eq!(address(&pool).await?, "unverified");
    Ok(())
}

/// La réception elle-même lève l'échec, pour un email prouvé de cette adresse seulement : un faux ne lève rien.
#[tokio::test]
async fn ac_p2_t27_reception_lifts_for_a_proven_sender_only() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = with_address(&pool).await?;
    enters(&pool, &app, 1, linked(BounceOutcome::AddressGone)?).await??;
    let verdict = |dmarc| {
        let dmarc_from = Some("example.net".to_owned());
        AuthResults::Trusted(Verified { dmarc: Some(dmarc), dmarc_from, ..Verified::default() })
    };
    let from = "nadia@example.net";
    for (raw, auth) in [(2, AuthResults::Unknown), (3, verdict(AuthVerdict::Fail))] {
        receives(&pool, &app, raw, ThreadDecision::New, (from, auth)).await??;
        assert_eq!(address(&pool).await?, "bouncing", "{raw}");
    }
    receives(&pool, &app, 4, ThreadDecision::New, (from, verdict(AuthVerdict::Pass))).await??;
    assert_eq!(address(&pool).await?, "unverified");
    Ok(())
}
