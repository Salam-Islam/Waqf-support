//! P1-T12e3 : les actions d'une macro insérée s'exécutent à la fin du délai d'annulation, au nom de l'auteur de la
//! réponse (décision du propriétaire, 16 déc.) : étiquettes, assignation, puis statut ; une seule fois ; rien pour un
//! compte désactivé ; une étiquette archivée est sautée. Données inventées, domaines example.*.

#[path = "support/inbound.rs"]
mod inbound;

use domain::authz::can_reply;
use domain::decide::{Command, State, decide};
use domain::reply::ReplyBody;
use domain::response_actions::MacroActions;
use domain::role::Role;
use domain::{AgentId, ConversationId, MessageId, Timestamp};
use sqlx::PgPool;
use store::conversation::PgRepo;
use store::reply::{QueuedReply, new_message_id, queue_public_reply};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const OTHER: &str = "0190a8f0-0000-7000-8000-00000000000b";
const NOW: i64 = 1_796_205_600_000_000;

async fn fixture(pool: &PgPool) -> TestResult<ConversationId> {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES
           ($1::uuid, 'a@example.org', 'Aïcha', 'agent'), ($2::uuid, 'b@example.org', 'Bilal', 'agent')",
    )
    .bind(AGENT)
    .bind(OTHER)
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

async fn tag(pool: &PgPool, slug: &str, archived: bool) -> TestResult<String> {
    Ok(sqlx::query_scalar(
        "INSERT INTO tags (slug, label, color, archived_at)
         VALUES ($1, '{\"fr\":\"É\",\"ar\":\"ش\",\"en\":\"S\"}', '#336699', CASE WHEN $2 THEN now() END) RETURNING id::text",
    )
    .bind(slug)
    .bind(archived)
    .fetch_one(pool)
    .await?)
}

/// Une réponse d'Aïcha mise en file avec ces actions, puis notée partie.
async fn queued(pool: &PgPool, id: ConversationId, actions: &MacroActions) -> TestResult<MessageId> {
    let repo = PgRepo::new(pool.clone());
    let conversation = repo.load(id).await?.ok_or("absente")?;
    let cap = can_reply(&testkit::active_principal(AgentId::parse(AGENT)?, Role::Agent)?)?;
    let message = new_message_id(pool).await?;
    let command = Command::SendPublicReply { cap, expected: conversation.version(), message };
    let now = Timestamp::from_unix_micros(NOW)?;
    let decided = decide(&State::Opened(Box::new(conversation)), command, now)?;
    queue_public_reply(
        pool,
        QueuedReply {
            decided: &decided,
            body: &ReplyBody::parse("Salam")?,
            now,
            cancel: domain::reply::CancelWindow::default(),
            actions,
            files: &[],
        },
    )
    .await?;
    // Le travailleur d'envoi n'exécute les actions qu'une fois la réponse partie.
    sqlx::query("UPDATE messages SET delivery = 'sent' WHERE id = $1::uuid")
        .bind(message.to_string())
        .execute(pool)
        .await?;
    Ok(message)
}

/// Les connexions de l'application agissent en `app_rw` : les droits en base suffisent aux actions.
async fn app_pool(pool: &PgPool) -> TestResult<PgPool> {
    let options = (*pool.connect_options()).clone();
    Ok(sqlx::postgres::PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app_rw").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await?)
}

async fn state(pool: &PgPool, id: ConversationId) -> TestResult<(String, Option<String>, i64)> {
    Ok(sqlx::query_as(
        "SELECT status::text, assignee_id::text, (SELECT count(*) FROM conversation_tags WHERE conversation_id = c.id)
         FROM conversations c WHERE id = $1::uuid",
    )
    .bind(id.to_string())
    .fetch_one(pool)
    .await?)
}

#[tokio::test]
async fn ac_p1_t12_macro_actions_applied_once_for_the_author() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool).await?;
    let (active, archived) = (tag(&pool, "ecran", false).await?, tag(&pool, "ancien", true).await?);
    let actions = MacroActions::parse(&[&active, &archived], Some("me"), Some("resolve"))?;
    let message = queued(&pool, id, &actions).await?;
    let later = Timestamp::from_unix_micros(NOW + 11_000_000)?;
    let app = app_pool(&pool).await?;
    jobs::macro_actions::apply(&app, &message.to_string(), later).await?;
    assert_eq!(
        state(&pool, id).await?,
        ("resolved".to_owned(), Some(AGENT.to_owned()), 1),
        "étiquette archivée sautée"
    );
    let journal: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT type, actor_id::text FROM conversation_events WHERE conversation_id = $1::uuid ORDER BY at, id",
    )
    .bind(id.to_string())
    .fetch_all(&pool)
    .await?;
    let by_author = journal.iter().filter(|(_, actor)| actor.as_deref() == Some(AGENT)).count();
    assert_eq!(by_author, journal.len(), "tout le journal au nom de l'auteur : {journal:?}");
    let before = journal.len();
    jobs::macro_actions::apply(&app, &message.to_string(), later).await?;
    let after: i64 = sqlx::query_scalar("SELECT count(*) FROM conversation_events").fetch_one(&pool).await?;
    assert_eq!(usize::try_from(after)?, before, "une seule fois");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t12_macro_actions_skipped_for_a_disabled_author() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool).await?;
    let actions = MacroActions::parse(&[], Some(OTHER), Some("resolve"))?;
    let message = queued(&pool, id, &actions).await?;
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid").bind(AGENT).execute(&pool).await?;
    jobs::macro_actions::apply(&pool, &message.to_string(), Timestamp::from_unix_micros(NOW + 11_000_000)?).await?;
    assert_eq!(state(&pool, id).await?, ("open".to_owned(), None, 0));
    let applied: bool = sqlx::query_scalar("SELECT applied_at IS NOT NULL FROM reply_actions").fetch_one(&pool).await?;
    assert!(applied, "la ligne est close : elle ne sera pas rejouée");
    Ok(())
}

/// Auteur passé observateur avant l'exécution : aucun droit de tri, rien n'est fait.
#[tokio::test]
async fn ac_p1_t12_macro_actions_skipped_for_a_viewer_author() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool).await?;
    let actions = MacroActions::parse(&[], Some("me"), Some("resolve"))?;
    let message = queued(&pool, id, &actions).await?;
    sqlx::query("UPDATE agents SET role = 'viewer' WHERE id = $1::uuid").bind(AGENT).execute(&pool).await?;
    let app = app_pool(&pool).await?;
    jobs::macro_actions::apply(&app, &message.to_string(), Timestamp::from_unix_micros(NOW + 11_000_000)?).await?;
    assert_eq!(state(&pool, id).await?, ("open".to_owned(), None, 0));
    Ok(())
}

/// Report : la demande est reportée de la durée choisie, à partir de l'exécution.
#[tokio::test]
async fn ac_p1_t12_macro_actions_snooze_from_execution() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool).await?;
    let actions = MacroActions::parse(&[], None, Some("snooze:3600"))?;
    let message = queued(&pool, id, &actions).await?;
    let at = NOW + 11_000_000;
    let app = app_pool(&pool).await?;
    jobs::macro_actions::apply(&app, &message.to_string(), Timestamp::from_unix_micros(at)?).await?;
    let (status, until): (String, Option<i64>) = sqlx::query_as(
        "SELECT status::text, (extract(epoch FROM snoozed_until) * 1000000)::bigint FROM conversations WHERE id = $1::uuid",
    )
    .bind(id.to_string())
    .fetch_one(&pool)
    .await?;
    assert_eq!((status.as_str(), until), ("snoozed", Some(at + 3_600_000_000)));
    Ok(())
}

/// Audit du 22 déc. 2026 (D-1) : le client a écrit depuis la mise en file. « Résoudre » et « reporter » sont sautés,
/// l'assignation de la même macro s'applique quand même.
#[tokio::test]
async fn ac_p1_t12_macro_status_skipped_after_client_message() -> TestResult {
    for status in ["resolve", "snooze:3600"] {
        let (pool, _db) = testkit::db::fresh().await?;
        let id = fixture(&pool).await?;
        let actions = MacroActions::parse(&[], Some("me"), Some(status))?;
        let message = queued(&pool, id, &actions).await?;
        let app = app_pool(&pool).await?;
        inbound::client_writes(&pool, &app, &id.to_string(), NOW + 5_000_000).await?;
        jobs::macro_actions::apply(&app, &message.to_string(), Timestamp::from_unix_micros(NOW + 11_000_000)?).await?;
        assert_eq!(state(&pool, id).await?, ("open".to_owned(), Some(AGENT.to_owned()), 0), "{status}");
    }
    Ok(())
}

/// P2-T26a : l'étiquette fusionnée après la mise en file est posée sous son nouveau nom.
#[tokio::test]
async fn ac_p2_t26_queued_macro_tag_follows_merge() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = fixture(&pool).await?;
    let (old, new) = (tag(&pool, "ancienne", false).await?, tag(&pool, "nouvelle", false).await?);
    let message = queued(&pool, id, &MacroActions::parse(&[&old], None, None)?).await?;
    sqlx::query("UPDATE tags SET archived_at = now(), merged_into = $2::uuid WHERE id = $1::uuid")
        .bind(&old)
        .bind(&new)
        .execute(&pool)
        .await?;
    let app = app_pool(&pool).await?;
    jobs::macro_actions::apply(&app, &message.to_string(), Timestamp::from_unix_micros(NOW + 11_000_000)?).await?;
    let posed: Vec<String> = sqlx::query_scalar("SELECT tag_id::text FROM conversation_tags").fetch_all(&pool).await?;
    assert_eq!(posed, [new]);
    Ok(())
}
