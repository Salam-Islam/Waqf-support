//! Réponse partie, puis avis de non-remise (P2-T4c2) : données communes à `store/tests/bounce.rs` et
//! `testkit/tests/bounce.rs`. Données inventées, domaines `example.*`.

use domain::bounce::BounceOutcome;
use domain::threading::ThreadDecision;
use domain::{ConversationId, MessageId};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub const MAILBOX: &str = "0190a8f0-0000-7000-8000-0000000000b1";
pub const CONVERSATION: &str = "0190a8f0-0000-7000-8000-0000000000c1";
pub const MESSAGE: &str = "0190a8f0-0000-7000-8000-0000000000e1";

/// Une demande en attente dont la réponse a été remise au serveur pour `CLIENT` et notée envoyée. Rend le pool `app_rw`.
pub async fn fixture(pool: &PgPool) -> TestResult<PgPool> {
    sqlx::raw_sql(
        "INSERT INTO agents (id, email, display_name, role)
           VALUES ('0190a8f0-0000-7000-8000-00000000000a', 'a@example.org', 'Aïcha', 'agent');
         INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, sent_copy, sent_folder)
           VALUES ('0190a8f0-0000-7000-8000-0000000000b1', 'support@example.org', 'Reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support', 'server', 'Sent'),
                  ('0190a8f0-0000-7000-8000-0000000000b2', 'autre@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-autre', 'server', 'Sent');
         INSERT INTO contacts (id) VALUES ('0190a8f0-0000-7000-8000-0000000000d1');
         INSERT INTO conversations (id, contact_id, mailbox_id, channel, status, status_since)
           VALUES ('0190a8f0-0000-7000-8000-0000000000c1', '0190a8f0-0000-7000-8000-0000000000d1',
                   '0190a8f0-0000-7000-8000-0000000000b1', 'email', 'pending', now());
         INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery)
           VALUES ('0190a8f0-0000-7000-8000-0000000000e1', '0190a8f0-0000-7000-8000-0000000000c1', 'public_reply',
                   '0190a8f0-0000-7000-8000-00000000000a', 'Salam', 'sent');
         INSERT INTO outbox (id, kind, idempotency_key, payload, message_id, recipient, attempts, sent_at)
           VALUES ('0190a8f0-0000-7000-8000-000000000071', 'send_email', 'send_email:e1', '{}',
                   '0190a8f0-0000-7000-8000-0000000000e1', 'nadia@example.net', 1, 'epoch');
         INSERT INTO outbound_emails (outbox_id, message_id, recipient, raw_sha256, size_bytes, attempt, handed_at)
           VALUES ('0190a8f0-0000-7000-8000-000000000071', '0190a8f0-0000-7000-8000-0000000000e1', 'nadia@example.net',
                   decode(repeat('01', 32), 'hex'), 10, 1, 'epoch')",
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

/// L'avis qui dit `outcome` de cette réponse.
pub fn linked(outcome: BounceOutcome) -> TestResult<ThreadDecision> {
    let (conversation, message) = (ConversationId::parse(CONVERSATION)?, MessageId::parse(MESSAGE)?);
    Ok(ThreadDecision::Bounce { conversation, message, outcome })
}

pub async fn run(pool: &PgPool, sql: &'static str) -> TestResult {
    sqlx::raw_sql(sql).execute(pool).await?;
    Ok(())
}
