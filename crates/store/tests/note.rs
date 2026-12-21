//! P1-T10 : note interne écrite en une transaction (état, événement, message), au nom de l'agent de la capacité, en
//! `app_rw`. Jamais d'outbox, jamais d'envoi. Données inventées, domaines `example.*`.

use domain::authz::can_note;
use domain::decide::Event;
use domain::note::NoteBody;
use domain::role::Role;
use domain::{AgentId, ConversationId, Timestamp};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::conversation::RepoError;
use store::{note, send};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const NOW: i64 = 1_796_205_600_000_000;

/// Une conversation ouverte d'un contact joignable, dans une boîte.
async fn fixture(pool: &PgPool) -> TestResult<ConversationId> {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'a@example.org', 'Agent', 'agent')",
    )
    .bind(AGENT)
    .execute(pool)
    .await?;
    let id: String = sqlx::query_scalar(
        "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
                    VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support') RETURNING id),
              c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'nadia@example.net', id FROM c)
         INSERT INTO conversations (contact_id, mailbox_id, channel, status, status_since)
         SELECT c.id, b.id, 'email', 'open', now() FROM c, b RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    Ok(ConversationId::parse(&id)?)
}

/// Les connexions de l'application agissent en `app_rw`.
async fn app_pool(pool: &PgPool) -> TestResult<PgPool> {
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

async fn add(app: &PgPool, id: ConversationId, text: &str, at: i64) -> Result<u64, RepoError> {
    let principal = testkit::active_principal(AgentId::parse(AGENT).map_err(|_| RepoError::Corrupt)?, Role::Agent)
        .map_err(|_| RepoError::Corrupt)?;
    let cap = can_note(&principal).map_err(|_| RepoError::Corrupt)?;
    let body = NoteBody::parse(text).map_err(|_| RepoError::Unsupported)?;
    let now = Timestamp::from_unix_micros(at).map_err(|_| RepoError::Corrupt)?;
    let done = note::add(app, cap, id, &body, now).await?;
    assert_eq!(
        done.events,
        vec![Event::InternalNoteAdded { author: AgentId::parse(AGENT).map_err(|_| RepoError::Corrupt)? }]
    );
    Ok(done.version.get())
}

async fn count(pool: &PgPool, sql: &'static str) -> TestResult<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
}

/// AC-MAIL-OUT-3 côté base : la note est un message `internal_note` sans envoi (`delivery = 'none'`), écrit avec son
/// événement ; aucune ligne d'outbox, et le travailleur d'envoi n'a rien à prendre. Une note sur une version qui a
/// changé entre-temps s'écrit quand même (une note ne se heurte à rien).
#[sqlx::test]
async fn ac_p1_t10_note_written_without_outbox(pool: PgPool) -> TestResult {
    let id = fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    assert_eq!(add(&app, id, "Vu au téléphone,\n**ne pas** relancer.", NOW).await?, 1);
    sqlx::query("UPDATE conversations SET version = 5").execute(&pool).await?;
    assert_eq!(add(&app, id, "Deuxième note", NOW + 1).await?, 6);
    let rows: Vec<(String, String, String, String, i64)> = sqlx::query_as(
        "SELECT kind::text, delivery::text, author_agent_id::text, body_text,
                (extract(epoch FROM created_at) * 1000000)::bigint FROM messages ORDER BY created_at",
    )
    .fetch_all(&pool)
    .await?;
    let note = |text: &str, at| ("internal_note".to_owned(), "none".to_owned(), AGENT.to_owned(), text.to_owned(), at);
    assert_eq!(rows, vec![note("Vu au téléphone,\n**ne pas** relancer.", NOW), note("Deuxième note", NOW + 1)]);
    assert_eq!(count(&pool, "SELECT count(*) FROM outbox").await?, 0);
    let events: Vec<String> =
        sqlx::query_scalar("SELECT type FROM conversation_events ORDER BY id").fetch_all(&pool).await?;
    assert_eq!(events, ["InternalNoteAdded", "InternalNoteAdded"]);
    let claimed =
        send::claim(&app, &testkit::send_worker_capability(), Timestamp::from_unix_micros(NOW + 60_000_000)?).await?;
    assert!(claimed.is_none(), "{claimed:?}");
    // La base refuse d'elle-même une note à envoyer.
    let forced = sqlx::query("UPDATE messages SET delivery = 'queued'").execute(&pool).await;
    assert!(forced.is_err(), "une note ne peut pas passer en file d'envoi");
    Ok(())
}

/// Une conversation inconnue : rien n'est écrit.
#[sqlx::test]
async fn ac_p1_t10_note_on_unknown_conversation(pool: PgPool) -> TestResult {
    fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    let unknown = ConversationId::parse("0190a8f0-0000-7000-8000-0000000000ff")?;
    assert!(matches!(add(&app, unknown, "Note", NOW).await, Err(RepoError::NotFound)));
    assert_eq!(count(&pool, "SELECT count(*) FROM messages").await?, 0);
    Ok(())
}
