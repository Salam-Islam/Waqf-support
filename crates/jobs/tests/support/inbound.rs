//! Un email du client qui entre par la vraie réception (`commit_inbound`), rattaché à une demande qui existe déjà.

use domain::auth::AuthResults;
use domain::authz::CanIngest;
use domain::classify::Category;
use domain::ids::MailboxId;
use domain::parsed::{IdempotenceKey, KeyAuth, ParsedEmail, Sender};
use domain::threading::{SenderCheck, ThreadDecision, ThreadVia};
use domain::{ConversationId, EmailAddress, Timestamp};
use sqlx::PgPool;
use store::ingest::{Ingested, Received, ReceptionCaps, commit_inbound, pending};

type Error = Box<dyn std::error::Error>;
const FROM: &str = "nadia@example.net";

/// Le contact écrit dans la demande `conversation`. `at` : l'heure que la réception donne au message (µs), celle du
/// début de son lot. `pool` pose l'email relevé, `app` (rôle `app_rw`) le fait entrer. Un seul appel par test (même `UID`).
pub async fn client_writes(pool: &PgPool, app: &PgPool, conversation: &str, at: i64) -> Result<(), Error> {
    email_enters(pool, app, conversation, at, Category::Human).await
}

/// Comme `client_writes`, pour un email que la réception a classé `category`.
pub async fn email_enters(
    pool: &PgPool,
    app: &PgPool,
    conversation: &str,
    at: i64,
    category: Category,
) -> Result<(), Error> {
    let mailbox: String = sqlx::query_scalar("SELECT id::text FROM mailboxes").fetch_one(pool).await?;
    sqlx::query(
        "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes, received_at)
         VALUES ($1::uuid, 'inbox', 1, 1, 'stored', decode(repeat('07', 32), 'hex'), 100, now())",
    )
    .bind(&mailbox)
    .execute(pool)
    .await?;
    let waiting = pending(&mut *app.acquire().await?, &[MailboxId::parse(&mailbox)?], 1).await?;
    let conversation = ConversationId::parse(conversation)?;
    let id = "ca-ne-marche-pas@example.net";
    let email = ParsedEmail {
        message_id: Some(id.into()),
        key: IdempotenceKey::MessageId { id: id.into(), from: FROM.into(), auth: KeyAuth::Unverified },
        in_reply_to: vec![],
        references: vec![],
        from: Sender { raw: Some(FROM.into()), display_name: None, address: EmailAddress::parse(FROM).ok() },
        recipients: vec!["support@example.org".into()],
        subject: "Écran noir".into(),
        date: None,
        classification_headers: vec![],
        report: None,
        text: Some("Finalement, c'est l'autre mosquée.".into()),
        html: None,
        attachments: vec![],
        auth: AuthResults::Unknown,
        suspicion: vec![],
        dsn: None,
        language: None,
    };
    let received = Received {
        pending: waiting.first().ok_or("email stocké")?,
        email: &email,
        category,
        thread: ThreadDecision::Attach { conversation, via: ThreadVia::Headers, sender: SenderCheck::Contact },
        now: Timestamp::from_unix_micros(at)?,
        html_clean: None,
        files: &[],
        acks: store::ack::AutoAcks::Off,
    };
    let cap = CanIngest::for_reception_job;
    let caps = ReceptionCaps { open: cap(), status: cap(), language: cap(), routing: cap(), priority: cap() };
    match commit_inbound(app, received, caps).await? {
        Ingested::Message { .. } => Ok(()),
        other => Err(format!("message attendu, obtenu {other:?}").into()),
    }
}
