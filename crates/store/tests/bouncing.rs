//! P2-T27 : adresse « en échec » (`store::bouncing`), en `app_rw`. Données inventées, domaines `example.*`.

#[path = "common/bounced_reply.rs"]
mod bounced_reply;

use bounced_reply::{CONVERSATION, MAILBOX, MESSAGE, TestResult, fixture, linked, run};
use domain::MessageId;
use domain::auth::{AuthResults, AuthVerdict, Verified};
use domain::authz::can_reply;
use domain::bounce::BounceOutcome;
use domain::ids::MailboxId;
use domain::parsed::{DsnReport, IdempotenceKey, ParsedEmail, Sender, SuspicionReason};
use domain::{AgentId, ConversationNumber, ConversationPrefix, EmailAddress, Role, Timestamp};
use sqlx::PgPool;
use store::bounce::cited;
use store::bouncing::{lift_proven, mark, retry};
use store::inbox::conversation;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const CLIENT: &str = "nadia@example.net";
const NOW: i64 = 1_796_205_600_000_000;

/// La demande de la fixture, avec l'adresse de son contact.
async fn start(pool: &PgPool) -> TestResult<PgPool> {
    let app = fixture(pool).await?;
    run(pool, "INSERT INTO contact_emails (email, contact_id) VALUES ('nadia@example.net', '0190a8f0-0000-7000-8000-0000000000d1')")
        .await?;
    Ok(app)
}

async fn marked(app: &PgPool) -> TestResult {
    let message = MessageId::parse(MESSAGE)?;
    mark(&mut *app.acquire().await?, CONVERSATION, message, Timestamp::from_unix_micros(NOW)?).await?;
    Ok(())
}

/// (statut, date posée, était vérifiée) de l'adresse du client.
async fn row(pool: &PgPool) -> TestResult<(String, Option<i64>, bool)> {
    Ok(sqlx::query_as(
        "SELECT status::text, (extract(epoch FROM bounced_at) * 1000000)::bigint, bounced_was_verified
         FROM contact_emails WHERE email = 'nadia@example.net'",
    )
    .fetch_one(pool)
    .await?)
}

fn state(status: &str, since: Option<i64>, verified: bool) -> (String, Option<i64>, bool) {
    (status.into(), since, verified)
}

fn email(from: &str, dmarc: AuthVerdict, dmarc_from: &str, suspicion: Vec<SuspicionReason>) -> ParsedEmail {
    ParsedEmail {
        message_id: None,
        key: IdempotenceKey::Raw,
        in_reply_to: vec![],
        references: vec![],
        from: Sender { raw: Some(from.into()), display_name: None, address: EmailAddress::parse(from).ok() },
        recipients: vec![],
        subject: "Re".into(),
        date: None,
        classification_headers: vec![],
        report: None,
        text: None,
        html: None,
        attachments: vec![],
        auth: AuthResults::Trusted(Verified {
            dmarc: Some(dmarc),
            dmarc_from: Some(dmarc_from.into()),
            ..Verified::default()
        }),
        suspicion,
        dsn: None,
        language: None,
    }
}

/// L'avis d'une adresse morte désigne la réponse comme tel.
#[tokio::test]
async fn ac_p2_t27_a_dead_address_notice_designates_the_reply() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = start(&pool).await?;
    let dsn = DsnReport {
        failed: vec![CLIENT.into()],
        gone: vec![CLIENT.into()],
        original_message_id: Some(format!("{MESSAGE}@reply.example.org")),
        ..DsnReport::default()
    };
    let found = cited(&mut *app.acquire().await?, MailboxId::parse(MAILBOX)?, &dsn).await?;
    assert_eq!(found, Some(linked(BounceOutcome::AddressGone)?));
    Ok(())
}

#[tokio::test]
async fn ac_p2_t27_marking_keeps_the_proof_and_touches_only_the_recipient() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = start(&pool).await?;
    run(
        &pool,
        "UPDATE contact_emails SET status = 'verified';
         INSERT INTO contact_emails (email, contact_id) VALUES ('autre@example.net', '0190a8f0-0000-7000-8000-0000000000d1')",
    )
    .await?;
    marked(&app).await?;
    assert_eq!(row(&pool).await?, state("bouncing", Some(NOW), true));
    let other: String = sqlx::query_scalar("SELECT status::text FROM contact_emails WHERE email = 'autre@example.net'")
        .fetch_one(&pool)
        .await?;
    assert_eq!(other, "unverified");
    // Un second avis ne change ni la date ni le souvenir de la preuve.
    let message = MessageId::parse(MESSAGE)?;
    mark(&mut *app.acquire().await?, CONVERSATION, message, Timestamp::from_unix_micros(NOW + 1)?).await?;
    assert_eq!(row(&pool).await?, state("bouncing", Some(NOW), true));
    let number: i64 = sqlx::query_scalar("SELECT number FROM conversations").fetch_one(&pool).await?;
    let number = ConversationNumber::parse(&format!("WS-{number}"), &ConversationPrefix::parse("WS")?)?;
    let page = conversation(&mut *app.acquire().await?, number, None).await?.ok_or("demande")?;
    assert_eq!(page.head.bouncing, [(CLIENT.to_owned(), NOW, Some("2026-12-02".to_owned()))]);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t27_an_erased_contact_is_never_touched() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = start(&pool).await?;
    run(
        &pool,
        "WITH registered AS (INSERT INTO contact_erasures (contact_id, erased_at)
                             VALUES ('0190a8f0-0000-7000-8000-0000000000d1', now()))
         UPDATE contacts SET erased_at = now() WHERE id = '0190a8f0-0000-7000-8000-0000000000d1'",
    )
    .await?;
    marked(&app).await?;
    assert_eq!(row(&pool).await?, state("unverified", None, false));
    Ok(())
}

/// Seul un email de cette adresse, au DMARC aligné et sans `From` ambigu, la remet en service.
#[tokio::test]
async fn ac_p2_t27_only_a_proven_email_lifts_automatically() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = start(&pool).await?;
    marked(&app).await?;
    let mut unknown = email(CLIENT, AuthVerdict::Pass, "example.net", vec![]);
    unknown.auth = AuthResults::Unknown;
    for (case, mail) in [
        ("sans verdict", unknown),
        ("DMARC en échec", email(CLIENT, AuthVerdict::Fail, "example.net", vec![])),
        ("autre domaine prouvé", email(CLIENT, AuthVerdict::Pass, "example.org", vec![])),
        ("From ambigu", email(CLIENT, AuthVerdict::Pass, "example.net", vec![SuspicionReason::AmbiguousFrom])),
        ("autre adresse", email("autre@example.net", AuthVerdict::Pass, "example.net", vec![])),
    ] {
        lift_proven(&mut *app.acquire().await?, &mail).await?;
        assert_eq!(row(&pool).await?.0, "bouncing", "{case}");
    }
    let proven =
        email("Nadia@Example.net", AuthVerdict::Pass, "example.net", vec![SuspicionReason::DisplayNameImpersonation]);
    lift_proven(&mut *app.acquire().await?, &proven).await?;
    assert_eq!(row(&pool).await?, state("unverified", None, false), "non vérifiée, elle ne le devient pas");
    Ok(())
}

#[tokio::test]
async fn ac_p2_t27_retry_restores_what_was_there_and_is_audited_once() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = start(&pool).await?;
    let principal = testkit::active_principal(AgentId::parse(AGENT)?, Role::Agent)?;
    run(&pool, "UPDATE contact_emails SET status = 'verified'").await?;
    marked(&app).await?;
    // Date périmée ou autre demande : rien.
    assert!(!retry(&app, can_reply(&principal)?, CONVERSATION, CLIENT, NOW - 1).await?);
    assert!(!retry(&app, can_reply(&principal)?, MESSAGE, CLIENT, NOW).await?);
    assert_eq!(row(&pool).await?.0, "bouncing");
    assert!(retry(&app, can_reply(&principal)?, CONVERSATION, "Nadia@example.net", NOW).await?);
    assert_eq!(row(&pool).await?, state("verified", None, false));
    assert!(!retry(&app, can_reply(&principal)?, CONVERSATION, CLIENT, NOW).await?, "déjà levée");
    let audit: Vec<(String, String)> =
        sqlx::query_as("SELECT action, concat_ws('|', actor_id, target, details::text) FROM audit.audit_log")
            .fetch_all(&pool)
            .await?;
    let want = format!("{AGENT}|contact:0190a8f0-0000-7000-8000-0000000000d1|{{}}");
    assert_eq!(audit, [("contact.address_retried".to_owned(), want)]);
    Ok(())
}

/// La réponse a été remise à une adresse, puis renvoyée à une autre : seule la dernière est mise « en échec ». La plus récente
/// est ici la première inscrite : c'est la date de remise qui compte, pas l'ordre des lignes.
#[tokio::test]
async fn ac_p2_t27_only_the_last_address_handed_is_marked() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = start(&pool).await?;
    run(
        &pool,
        "INSERT INTO contact_emails (email, contact_id) VALUES ('autre@example.net', '0190a8f0-0000-7000-8000-0000000000d1');
         INSERT INTO outbound_emails (outbox_id, message_id, recipient, raw_sha256, size_bytes, attempt, handed_at)
           SELECT outbox_id, message_id, 'autre@example.net', raw_sha256, size_bytes, 2, handed_at - interval '1 minute'
           FROM outbound_emails",
    )
    .await?;
    marked(&app).await?;
    let bouncing: Vec<String> =
        sqlx::query_scalar("SELECT email::text FROM contact_emails WHERE status = 'bouncing'").fetch_all(&pool).await?;
    assert_eq!(bouncing, [CLIENT]);
    Ok(())
}

/// Un email prouvé d'une adresse en service ne lui retire pas sa preuve.
#[tokio::test]
async fn ac_p2_t27_proven_email_leaves_a_working_address_alone() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = start(&pool).await?;
    run(&pool, "UPDATE contact_emails SET status = 'verified'").await?;
    lift_proven(&mut *app.acquire().await?, &email(CLIENT, AuthVerdict::Pass, "example.net", vec![])).await?;
    assert_eq!(row(&pool).await?, state("verified", None, false));
    Ok(())
}
