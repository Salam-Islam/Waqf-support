//! Écriture d'un email reçu (P1-T5b) : une transaction, idempotente, conversation changée seulement par `decide`.
//! Ici et non dans `store` : seul `testkit` (jamais en production) peut créer la capacité `CanIngest` pour un test.

#[path = "../../store/tests/common/mod.rs"]
mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role};
use domain::auth::AuthResults;
use domain::authz::{CanIngest, can_change_settings};
use domain::classify::{AutoReplySignal, Category};
use domain::parsed::{IdempotenceKey, KeyAuth, ParsedEmail, Sender};
use domain::role::Role;
use domain::routing::RoutingName;
use domain::threading::{ConversationState, SenderCheck, ThreadDecision, ThreadVia, TokenCheck};
use domain::{ConversationId, EmailAddress, Timestamp};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::ack::AutoAcks;
use store::conversation::RepoError;
use store::ingest::{
    Ingested, Pending, Received, ReceptionCaps, commit_inbound, pending, recent_from_sender, thread_index,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_205_600_000_000; // 2026-12-02 10:00 UTC
const FROM: &str = "fidele@example.net";

fn email(message_id: &str, from: &str) -> ParsedEmail {
    ParsedEmail {
        message_id: Some(message_id.into()),
        key: IdempotenceKey::MessageId { id: message_id.into(), from: from.into(), auth: KeyAuth::Unverified },
        in_reply_to: vec![],
        references: vec![],
        from: Sender {
            raw: Some(from.into()),
            display_name: Some("Fidèle".into()),
            address: EmailAddress::parse(from).ok(),
        },
        recipients: vec!["support@example.org".into()],
        subject: "Horaires de vendredi".into(),
        date: None,
        classification_headers: vec![],
        report: None,
        text: Some("Salam, une question.".into()),
        html: None,
        attachments: vec![],
        auth: AuthResults::Unknown,
        suspicion: vec![],
        dsn: None,
        language: None,
    }
}

fn caps() -> ReceptionCaps {
    ReceptionCaps {
        open: CanIngest::for_reception_job(),
        status: CanIngest::for_reception_job(),
        language: CanIngest::for_reception_job(),
        routing: CanIngest::for_reception_job(),
        priority: CanIngest::for_reception_job(),
    }
}

/// Le pool de l'application : chaque connexion agit en `app_rw`.
async fn app_pool(pool: &PgPool) -> TestResult<PgPool> {
    let options = (*pool.connect_options()).clone();
    let app = PgPoolOptions::new().after_connect(|conn, _| {
        Box::pin(async move {
            sqlx::query("SET ROLE app_rw").execute(conn).await?;
            Ok(())
        })
    });
    Ok(app.connect_with(options).await?)
}

/// Une boîte et `count` emails stockés (bruts distincts), relevés dans l'ordre.
async fn stored(pool: &PgPool, folder: &str, count: u8) -> TestResult<Vec<Pending>> {
    let mailbox: String = sqlx::query_scalar(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('support@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-support')
         ON CONFLICT (address) DO UPDATE SET enabled = true RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    for n in 1..=count {
        sqlx::query(
            "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes, received_at)
             VALUES ($1::uuid, $2, 1, $3, 'stored', $4, 100, now() + $3 * interval '1 second')",
        )
        .bind(&mailbox)
        .bind(folder)
        .bind(i64::from(n) + if folder == "junk" { 1000 } else { 0 })
        .bind(vec![n.wrapping_add(if folder == "junk" { 100 } else { 0 }); 32])
        .execute(pool)
        .await?;
    }
    let mut conn = pool.acquire().await?;
    let all = pending(&mut conn, &[domain::ids::MailboxId::parse(&mailbox)?], 100).await?;
    Ok(all.into_iter().filter(|p| (p.folder == domain::mailbox::MailFolder::Junk) == (folder == "junk")).collect())
}

fn at(offset_s: i64) -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW + offset_s * 1_000_000)?)
}

async fn ingest(
    app: &PgPool,
    p: &Pending,
    email: &ParsedEmail,
    category: Category,
    thread: ThreadDecision,
) -> Result<Ingested, RepoError> {
    let now = Timestamp::from_unix_micros(NOW).map_err(|_| RepoError::Corrupt)?;
    commit_inbound(
        app,
        Received { pending: p, email, category, thread, now, html_clean: None, files: &[], acks: AutoAcks::Off },
        caps(),
    )
    .await
}

fn opened(result: Ingested) -> TestResult<ConversationId> {
    match result {
        Ingested::Message { conversation, .. } => Ok(conversation),
        other => Err(format!("message attendu, obtenu {other:?}").into()),
    }
}

async fn count(pool: &PgPool, sql: &'static str) -> TestResult<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
}

async fn status(pool: &PgPool, id: ConversationId) -> TestResult<String> {
    let sql = "SELECT status::text FROM conversations WHERE id = $1::uuid";
    Ok(sqlx::query_scalar(sql).bind(id.to_string()).fetch_one(pool).await?)
}

/// La file des emails à traiter ne lit que ce qui attend, jamais l'historique : relue toutes les 5 s, elle ne doit pas
/// coûter plus cher à mesure que le registre grandit (audit du 22 déc. 2026). Compté en lignes lues, pas en durée.
#[tokio::test]
async fn ac_p1_t5_queue_never_reads_the_history() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let waiting = stored(&pool, "inbox", 3).await?;
    // La file reste sans statistiques, son pire cas. Sans cela, un autovacuum passé pendant le remplissage faisait choisir son
    // index, dont le premier parcours compte les 20 000 entrées mortes laissées par ce test.
    sqlx::query("ALTER TABLE inbound_queue SET (autovacuum_enabled = false)").execute(&pool).await?;
    let history = "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
        SELECT id, 'inbox', 2, n, 'stored', sha256(n::text::bytea), 100 FROM mailboxes, generate_series(1, 20000) n";
    sqlx::query(history).execute(&pool).await?;
    let done = "INSERT INTO inbound_outcomes (inbound_id, outcome) SELECT id, 'duplicate' FROM inbound_emails WHERE uid_validity = 2";
    sqlx::query(done).execute(&pool).await?;
    sqlx::query("ANALYZE inbound_emails, inbound_outcomes").execute(&pool).await?;
    // Lignes et entrées d'index lues dans cette transaction, sur toutes les tables de la réception.
    let read = "SELECT coalesce(sum(pg_stat_get_xact_tuples_returned(c.oid) + pg_stat_get_xact_tuples_fetched(c.oid)), 0)::bigint
        FROM pg_class c WHERE c.relname LIKE 'inbound\\_%'";
    let mut tx = pool.begin().await?;
    // Sans travailleurs parallèles : leurs lectures ne sont pas comptées dans cette transaction.
    sqlx::query("SET LOCAL max_parallel_workers_per_gather = 0").execute(&mut *tx).await?;
    let mailbox = waiting.first().ok_or("aucun email en attente")?.mailbox;
    let before: i64 = sqlx::query_scalar(read).fetch_one(&mut *tx).await?;
    assert_eq!(pending(&mut tx, &[mailbox], 50).await?, waiting);
    let after: i64 = sqlx::query_scalar(read).fetch_one(&mut *tx).await?;
    assert!(after - before < 100, "{} lignes lues pour 3 emails en attente", after - before);
    Ok(())
}

/// La migration reprend ce qui attendait déjà : ni un email traité, ni un brut purgé, ni un rejeté.
#[tokio::test]
async fn ac_p1_t5_queue_migration_takes_what_was_waiting() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let undo = "DROP TABLE inbound_queue;
        DROP FUNCTION inbound_queue_enter, inbound_queue_leave, inbound_queue_return CASCADE";
    let migration =
        testkit::db::MIGRATOR.iter().find(|m| m.description == "inbound queue").ok_or("migration absente")?;
    let all = stored(&pool, "inbox", 4).await?;
    let [first, done, purged, last] = all.as_slice() else { return Err("quatre emails attendus".into()) };
    sqlx::raw_sql(undo).execute(&pool).await?;
    for (sql, id) in [
        ("INSERT INTO inbound_outcomes (inbound_id, outcome) VALUES ($1::uuid, 'failed')", done.id()),
        ("INSERT INTO inbound_purges (inbound_id, reason) VALUES ($1::uuid, 'erasure')", purged.id()),
    ] {
        sqlx::query(sql).bind(id).execute(&pool).await?;
    }
    sqlx::raw_sql(migration.sql.clone()).execute(&pool).await?;
    assert_eq!(pending(&mut *pool.acquire().await?, &[first.mailbox], 50).await?, vec![first.clone(), last.clone()]);
    Ok(())
}

/// Un email entre dans la file avec sa ligne du registre et en sort avec son issue ou sa purge, même écrits par
/// `app_rw` ou par une version qui ne connaît pas la file. Rejoué (OPERATIONS §3), il y revient ; rejeté, il n'y entre pas.
#[tokio::test]
async fn ac_p1_t5_queue_follows_the_register() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let all = stored(&pool, "inbox", 3).await?;
    let [first, second, third] = all.as_slice() else { return Err("trois emails attendus".into()) };
    let queue = "SELECT count(*) FROM inbound_queue";
    let mut conn = pool.acquire().await?;
    let rejected =
        "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, reject_reason, size_bytes)
        SELECT id, 'inbox', 1, 9, 'rejected', 'too_large', 1 FROM mailboxes";
    sqlx::query(rejected).execute(&pool).await?;
    assert_eq!(count(&pool, queue).await?, 3);
    let app = app_pool(&pool).await?;
    let outcome = "INSERT INTO inbound_outcomes (inbound_id, outcome) VALUES ($1::uuid, 'failed')";
    sqlx::query(outcome).bind(first.id()).execute(&app).await?;
    sqlx::query("INSERT INTO inbound_purges (inbound_id, reason) VALUES ($1::uuid, 'erasure')")
        .bind(second.id())
        .execute(&pool)
        .await?;
    assert_eq!(pending(&mut conn, &[first.mailbox], 50).await?, vec![third.clone()]);
    // Rejeu à la main : l'issue supprimée remet l'email en file, à sa place d'origine ; pas un brut purgé.
    sqlx::query("DELETE FROM inbound_outcomes").execute(&pool).await?;
    assert_eq!(pending(&mut conn, &[first.mailbox], 50).await?, vec![first.clone(), third.clone()]);
    sqlx::query(outcome).bind(second.id()).execute(&app).await?;
    sqlx::query("DELETE FROM inbound_outcomes").execute(&pool).await?;
    assert_eq!(count(&pool, queue).await?, 2);
    Ok(())
}

/// Rejeu pendant une purge du même email : le geste d'OPERATIONS §3 verrouille d'abord la ligne du registre, que toute purge
/// tient aussi. Il attend donc la purge, et l'email purgé ne revient pas en file.
#[tokio::test]
async fn ac_p1_t5_queue_replay_waits_for_the_purge() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let all = stored(&pool, "inbox", 1).await?;
    let id = all.first().ok_or("un email attendu")?.id().to_owned();
    sqlx::query("INSERT INTO inbound_outcomes (inbound_id, outcome) VALUES ($1::uuid, 'failed')")
        .bind(&id)
        .execute(&pool)
        .await?;
    let guide = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/OPERATIONS.md"))?;
    let find =
        guide.split("`BEGIN; ").nth(1).and_then(|rest| rest.split(";`").next()).ok_or("geste du rejeu absent")?;
    let find = find.replace("<8 caractères>", id.get(28..).ok_or("identifiant court")?);
    let mut purge = pool.begin().await?;
    sqlx::query("INSERT INTO inbound_purges (inbound_id, reason) VALUES ($1::uuid, 'erasure')")
        .bind(&id)
        .execute(&mut *purge)
        .await?;
    let mut replay = pool.begin().await?;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()").fetch_one(&mut *replay).await?;
    let replaying = tokio::spawn(async move {
        let found = sqlx::query(sqlx::AssertSqlSafe(find)).fetch_all(&mut *replay).await?.len();
        let deleted = sqlx::query("DELETE FROM inbound_outcomes WHERE inbound_id = $1::uuid AND outcome = 'failed'")
            .bind(&id)
            .execute(&mut *replay)
            .await?
            .rows_affected();
        replay.commit().await?;
        Ok::<_, sqlx::Error>((found, deleted))
    });
    // La purge n'est validée qu'une fois le rejeu en attente d'elle (ou fini trop tôt, ce que le compte final verra).
    while !replaying.is_finished()
        && !sqlx::query_scalar::<_, bool>("SELECT cardinality(pg_blocking_pids($1)) > 0")
            .bind(pid)
            .fetch_one(&pool)
            .await?
    {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    purge.commit().await?;
    assert_eq!(replaying.await??, (1, 1));
    assert_eq!(count(&pool, "SELECT count(*) FROM inbound_queue").await?, 0);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t5_commit_is_atomic() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let inbound = stored(&pool, "inbox", 1).await?;
    let p = inbound.first().ok_or("email stocké")?;
    // Panne injectée à la dernière écriture : `email_meta` refuse plus de 100 références (CHECK).
    let mut broken = email("a@example.net", FROM);
    broken.references = (0..101).map(|n| format!("r{n}@example.net")).collect();
    let result = ingest(&app, p, &broken, Category::Human, ThreadDecision::New).await;
    assert!(matches!(result, Err(RepoError::Database { sqlstate: Some(ref s) }) if s == CHECK_VIOLATION), "{result:?}");
    for sql in [
        "SELECT count(*) FROM contacts",
        "SELECT count(*) FROM contact_emails",
        "SELECT count(*) FROM conversations",
        "SELECT count(*) FROM conversation_events",
        "SELECT count(*) FROM messages",
        "SELECT count(*) FROM inbound_outcomes",
    ] {
        assert_eq!(count(&pool, sql).await?, 0, "{sql}");
    }
    // Le même email, valide, s'écrit ensuite en entier : il était toujours en attente.
    let conversation =
        opened(ingest(&app, p, &email("a@example.net", FROM), Category::Human, ThreadDecision::New).await?)?;
    assert_eq!(status(&pool, conversation).await?, "open");
    assert_eq!(count(&pool, "SELECT count(*) FROM conversation_events WHERE type = 'ConversationOpened'").await?, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM inbound_outcomes WHERE outcome = 'ingested'").await?, 1);
    let ids: Vec<String> = sqlx::query_scalar("SELECT id::text FROM mailboxes").fetch_all(&pool).await?;
    let ids = ids.iter().map(|id| domain::ids::MailboxId::parse(id)).collect::<Result<Vec<_>, _>>()?;
    assert!(pending(&mut *pool.acquire().await?, &ids, 10).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn ac_p1_t5_same_key_twice_one_message() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let inbound = stored(&pool, "inbox", 2).await?;
    let (Some(first), Some(second)) = (inbound.first(), inbound.get(1)) else { return Err("deux emails".into()) };
    // Deux relèves du même email (bruts différents : en-têtes Received) traitées en même temps (AC-MAIL-IN-2).
    let mail = email("same@example.net", FROM);
    let (a, b) = tokio::join!(
        ingest(&app, first, &mail, Category::Human, ThreadDecision::New),
        ingest(&app, second, &mail, Category::Human, ThreadDecision::New)
    );
    let mut results = [a?, b?];
    results.sort_by_key(|r| matches!(r, Ingested::Duplicate));
    assert!(matches!(results, [Ingested::Message { .. }, Ingested::Duplicate]), "{results:?}");
    assert_eq!(count(&pool, "SELECT count(*) FROM messages").await?, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM conversations").await?, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM contacts").await?, 1);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t5_duplicate_kept_not_dropped() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let inbound = stored(&pool, "inbox", 2).await?;
    let (Some(first), Some(second)) = (inbound.first(), inbound.get(1)) else { return Err("deux emails".into()) };
    let mail = email("dup@example.net", FROM);
    opened(ingest(&app, first, &mail, Category::Human, ThreadDecision::New).await?)?;
    assert_eq!(ingest(&app, second, &mail, Category::Human, ThreadDecision::New).await?, Ingested::Duplicate);
    // Rejoué, chaque email garde sa première issue.
    assert_eq!(ingest(&app, first, &mail, Category::Human, ThreadDecision::New).await?, Ingested::AlreadyDone);
    assert_eq!(ingest(&app, second, &mail, Category::Human, ThreadDecision::New).await?, Ingested::AlreadyDone);
    // Rien n'est supprimé : les deux lignes du registre restent, la seconde marquée doublon, sans message.
    assert_eq!(count(&pool, "SELECT count(*) FROM inbound_emails WHERE status = 'stored'").await?, 2);
    let sql = "SELECT count(*) FROM inbound_outcomes WHERE outcome = 'duplicate' AND message_id IS NULL";
    assert_eq!(count(&pool, sql).await?, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM messages").await?, 1);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t5_email_meta_checks() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let inbound = stored(&pool, "inbox", 1).await?;
    let p = inbound.first().ok_or("email stocké")?;
    let mut mail = email("meta@example.net", "Fidele@Example.NET");
    mail.suspicion = vec![domain::parsed::SuspicionReason::DmarcNotPass];
    opened(ingest(&app, p, &mail, Category::AutoReply(AutoReplySignal::Subject), ThreadDecision::New).await?)?;
    let row: (String, Vec<String>, String, bool, bool, String) = sqlx::query_as(
        "SELECT from_address::text, suspicion, category, sender_mismatch, from_junk, auth_results::text FROM email_meta",
    )
    .fetch_one(&pool)
    .await?;
    let expected =
        ("fidele@example.net".into(), vec!["dmarc_not_pass".into()], "auto_reply_subject".into(), false, false);
    assert_eq!((row.0, row.1, row.2, row.3, row.4), expected);
    assert_eq!(row.5, "{}");
    let mut conn = pool.acquire().await?;
    for (sql, state) in [
        ("UPDATE email_meta SET category = 'human'", INSUFFICIENT_PRIVILEGE),
        ("DELETE FROM email_meta", INSUFFICIENT_PRIVILEGE),
        ("UPDATE inbound_outcomes SET outcome = 'failed'", INSUFFICIENT_PRIVILEGE),
        ("DELETE FROM inbound_outcomes", INSUFFICIENT_PRIVILEGE),
    ] {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?.as_deref(), Some(state), "{sql}");
    }
    for sql in [
        "UPDATE email_meta SET category = 'urgent'",
        "UPDATE email_meta SET suspicion = '{phishing}'",
        "UPDATE email_meta SET message_id_hash = '\\x00'",
        "UPDATE email_meta SET to_addresses = array_fill('a@b.c'::citext, ARRAY[101])",
        "UPDATE inbound_outcomes SET outcome = 'refused'",
        "UPDATE inbound_outcomes SET refuse_reason = 'unparsable'",
        "UPDATE inbound_outcomes SET message_id = NULL",
        "UPDATE inbound_outcomes SET outcome = 'duplicate'",
    ] {
        assert_eq!(as_role(&mut conn, "postgres", sql).await?.as_deref(), Some(CHECK_VIOLATION), "{sql}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p1_t5_effects_applied_by_decide() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let inbound = stored(&pool, "inbox", 4).await?;
    let junk = stored(&pool, "junk", 2).await?;
    let (Some(a), Some(b), Some(c), Some(d)) = (inbound.first(), inbound.get(1), inbound.get(2), inbound.get(3)) else {
        return Err("quatre emails".into());
    };
    let (Some(spam), Some(reply)) = (junk.first(), junk.get(1)) else { return Err("deux indésirables".into()) };
    let first = opened(ingest(&app, a, &email("1@example.net", FROM), Category::Human, ThreadDecision::New).await?)?;
    sqlx::query("UPDATE conversations SET status = 'pending', status_since = now() WHERE id = $1::uuid")
        .bind(first.to_string())
        .execute(&pool)
        .await?;
    let attach = ThreadDecision::Attach { conversation: first, via: ThreadVia::Headers, sender: SenderCheck::Contact };
    // Auto-réponse par en-tête : le message entre, la conversation reste en attente (AC-MAIL-IN-3).
    let header = Category::AutoReply(AutoReplySignal::Header);
    assert_eq!(opened(ingest(&app, b, &email("2@example.net", FROM), header, attach).await?)?, first);
    assert_eq!(status(&pool, first).await?, "pending");
    // Réponse venue des indésirables : elle entre, marquée, sans passer la conversation en spam (D3 de P1-T4).
    assert_eq!(opened(ingest(&app, reply, &email("3@example.net", FROM), Category::Spam, attach).await?)?, first);
    assert_eq!(status(&pool, first).await?, "pending");
    assert_eq!(count(&pool, "SELECT count(*) FROM email_meta WHERE from_junk AND category = 'spam'").await?, 1);
    // Un humain rouvre, par `decide` : événement système, version suivante.
    assert_eq!(opened(ingest(&app, c, &email("4@example.net", FROM), Category::Human, attach).await?)?, first);
    assert_eq!(status(&pool, first).await?, "open");
    let sql = "SELECT count(*) FROM conversation_events WHERE type = 'StatusChanged' AND actor_kind = 'system'";
    assert_eq!(count(&pool, sql).await?, 1);
    // Un spam qui ouvre une conversation la passe en spam système ; un autre expéditeur lié est non concordant.
    let new_spam = opened(
        ingest(&app, spam, &email("5@example.net", "x@example.com"), Category::Spam, ThreadDecision::New).await?,
    )?;
    assert_eq!(status(&pool, new_spam).await?, "spam");
    let linked = ThreadDecision::NewLinked { previous: first, sender: SenderCheck::Mismatch };
    let other = opened(ingest(&app, d, &email("6@example.net", "y@example.com"), Category::Human, linked).await?)?;
    let sql = "SELECT previous_conversation_id::text FROM conversations WHERE id = $1::uuid";
    let previous: Option<String> = sqlx::query_scalar(sql).bind(other.to_string()).fetch_one(&pool).await?;
    assert_eq!(previous, Some(first.to_string()));
    assert_eq!(count(&pool, "SELECT count(*) FROM email_meta WHERE sender_mismatch").await?, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM messages WHERE conversation_id = (SELECT id FROM conversations ORDER BY created_at, id LIMIT 1)").await?, 4);
    Ok(())
}

async fn version(pool: &PgPool, id: ConversationId) -> TestResult<i64> {
    let sql = "SELECT version FROM conversations WHERE id = $1::uuid";
    Ok(sqlx::query_scalar(sql).bind(id.to_string()).fetch_one(pool).await?)
}

/// Audit du 22 déc. 2026 (D-2, B1 ; F-COLLAB-4) : un nouveau message du client sur une demande déjà ouverte change la
/// version. La réponse préparée avant lui est donc refusée, au lieu de partir sans que l'agent l'ait lu.
#[tokio::test]
async fn ac_p1_t11_client_message_makes_open_page_stale() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let inbound = stored(&pool, "inbox", 2).await?;
    let (Some(a), Some(b)) = (inbound.first(), inbound.get(1)) else { return Err("deux emails".into()) };
    let id = opened(ingest(&app, a, &email("1@example.net", FROM), Category::Human, ThreadDecision::New).await?)?;
    let page = version(&pool, id).await?;
    let attach = ThreadDecision::Attach { conversation: id, via: ThreadVia::Headers, sender: SenderCheck::Contact };
    opened(ingest(&app, b, &email("2@example.net", FROM), Category::Human, attach).await?)?;
    assert_eq!((status(&pool, id).await?.as_str(), version(&pool, id).await?), ("open", page + 1));
    let sql = "SELECT count(*) FROM conversation_events WHERE type = 'MessageReceived' AND actor_kind = 'system'
                 AND payload = '{}'";
    assert_eq!(count(&pool, sql).await?, 1);
    Ok(())
}

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";

/// Une réponse d'Aïcha décidée sur l'état lu maintenant, comme sa page ouverte.
async fn decided_reply(
    pool: &PgPool,
    app: &PgPool,
    id: ConversationId,
) -> TestResult<(domain::decide::Decided, domain::MessageId)> {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'a@example.org', 'Aïcha', 'agent')",
    )
    .bind(AGENT)
    .execute(pool)
    .await?;
    let agent = domain::AgentId::parse(AGENT)?;
    let cap = domain::authz::can_reply(&testkit::active_principal(agent, domain::role::Role::Agent)?)?;
    let conversation = store::conversation::PgRepo::new(app.clone()).load(id).await?.ok_or("absente")?;
    let message = store::reply::new_message_id(app).await?;
    let command = domain::decide::Command::SendPublicReply { cap, expected: conversation.version(), message };
    let state = domain::decide::State::Opened(Box::new(conversation));
    Ok((domain::decide::decide(&state, command, at(0)?)?, message))
}

async fn queue(app: &PgPool, decided: &domain::decide::Decided) -> Result<(), RepoError> {
    let body = domain::reply::ReplyBody::parse("Salam").map_err(|_| RepoError::Corrupt)?;
    let reply = store::reply::QueuedReply {
        decided,
        body: &body,
        now: Timestamp::from_unix_micros(NOW).map_err(|_| RepoError::Corrupt)?,
        actions: &domain::response_actions::MacroActions::none(),
        cancel: domain::reply::CancelWindow::default(),
        files: &[],
    };
    store::reply::queue_public_reply(app, reply).await.map(|_| ())
}

/// F-COLLAB-4, au bout de la chaîne : la réponse est décidée, un vrai message entre, la mise en file la refuse sous le
/// verrou de la demande et n'écrit rien.
#[tokio::test]
async fn ac_p1_t11_received_message_refuses_reply_already_decided() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let inbound = stored(&pool, "inbox", 2).await?;
    let (Some(a), Some(b)) = (inbound.first(), inbound.get(1)) else { return Err("deux emails".into()) };
    let id = opened(ingest(&app, a, &email("1@example.net", FROM), Category::Human, ThreadDecision::New).await?)?;
    let (decided, _) = decided_reply(&pool, &app, id).await?;
    let attach = ThreadDecision::Attach { conversation: id, via: ThreadVia::Headers, sender: SenderCheck::Contact };
    opened(ingest(&app, b, &email("2@example.net", FROM), Category::Human, attach).await?)?;
    let refused = queue(&app, &decided).await;
    assert!(matches!(refused, Err(RepoError::StaleVersion)), "{refused:?}");
    assert_eq!(count(&pool, "SELECT count(*) FROM outbox").await?, 0);
    assert_eq!(count(&pool, "SELECT count(*) FROM messages WHERE kind = 'public_reply'").await?, 0);
    Ok(())
}

/// Attend que `n` connexions de cette base attendent un verrou.
async fn blocked(pool: &PgPool, n: i64) -> TestResult {
    let waiting =
        "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'";
    for _ in 0..150 {
        if count(pool, waiting).await? == n {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    Err(format!("{n} connexions devaient attendre un verrou").into())
}

/// Réception et « envoyé » en même temps, dans les deux ordres : la demande finit toujours « ouverte ». Les deux
/// attendent la même ligne, tenue ailleurs ; PostgreSQL les sert dans l'ordre d'arrivée, que le journal confirme.
#[tokio::test]
async fn ac_p1_t9_concurrent_send_and_message_end_open() -> TestResult {
    for message_first in [true, false] {
        let (pool, _db) = testkit::db::fresh().await?;
        let app = app_pool(&pool).await?;
        let inbound = stored(&pool, "inbox", 2).await?;
        let (Some(a), Some(b)) = (inbound.first().cloned(), inbound.get(1).cloned()) else {
            return Err("deux emails".into());
        };
        let id = opened(ingest(&app, &a, &email("1@example.net", FROM), Category::Human, ThreadDecision::New).await?)?;
        let (decided, _) = decided_reply(&pool, &app, id).await?;
        queue(&app, &decided).await?;
        let claimed = store::send::claim(&app, &testkit::send_worker_capability(), at(20)?).await?.ok_or("en file")?;
        let attach = ThreadDecision::Attach { conversation: id, via: ThreadVia::Headers, sender: SenderCheck::Contact };
        let receive = {
            let app = app.clone();
            async move { ingest(&app, &b, &email("2@example.net", FROM), Category::Human, attach).await.map(|_| ()) }
        };
        let send = {
            let (app, now) = (app.clone(), at(20)?);
            async move { store::send::finish_sent(&app, testkit::send_worker_capability(), &claimed, now).await.map(|_| ()) }
        };
        let mut holder = pool.begin().await?;
        sqlx::query("SELECT 1 FROM conversations FOR UPDATE").execute(&mut *holder).await?;
        let (first, second) = if message_first {
            let first = tokio::spawn(receive);
            blocked(&pool, 1).await?;
            (first, tokio::spawn(send))
        } else {
            let first = tokio::spawn(send);
            blocked(&pool, 1).await?;
            (first, tokio::spawn(receive))
        };
        blocked(&pool, 2).await?;
        holder.commit().await?;
        first.await??;
        second.await??;
        let events: Vec<String> = sqlx::query_scalar(
            "SELECT type FROM conversation_events WHERE type NOT IN ('ConversationOpened', 'PublicReplyQueued') ORDER BY id",
        )
        .fetch_all(&pool)
        .await?;
        let want: &[&str] = if message_first {
            &["MessageReceived", "PublicReplySent"]
        } else {
            &["PublicReplySent", "StatusChanged", "MessageReceived", "StatusChanged"]
        };
        assert_eq!(events, want);
        assert_eq!(status(&pool, id).await?, "open", "message d'abord : {message_first}");
    }
    Ok(())
}

/// Audit du 22 déc. 2026 (B4) : « Résoudre » est validé pendant que la réception attend la ligne. Le message rouvre la
/// demande au lieu d'entrer dans une demande résolue que personne ne regarde.
#[tokio::test]
async fn ac_p1_t11_client_message_reopens_request_resolved_meanwhile() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let inbound = stored(&pool, "inbox", 2).await?;
    let (Some(a), Some(b)) = (inbound.first().cloned(), inbound.get(1).cloned()) else {
        return Err("deux emails".into());
    };
    let id = opened(ingest(&app, &a, &email("1@example.net", FROM), Category::Human, ThreadDecision::New).await?)?;
    let attach = ThreadDecision::Attach { conversation: id, via: ThreadVia::Headers, sender: SenderCheck::Contact };
    let mut resolving = pool.begin().await?;
    sqlx::query("UPDATE conversations SET status = 'resolved', status_by_kind = 'system', version = version + 1")
        .execute(&mut *resolving)
        .await?;
    let reception = tokio::spawn({
        let app = app.clone();
        async move { ingest(&app, &b, &email("2@example.net", FROM), Category::Human, attach).await }
    });
    // La réception est bien arrivée au verrou de la ligne avant que « Résoudre » soit validé.
    blocked(&pool, 1).await?;
    resolving.commit().await?;
    opened(reception.await??)?;
    assert_eq!(status(&pool, id).await?, "open");
    Ok(())
}

/// EMAIL §3, étape 2 : le `Message-ID` d'une réponse que nous avons envoyée (`<id du message>@<reply_domain>`)
/// rattache la réponse du contact, même sans adresse signée ni numéro dans le sujet. Un autre domaine, un identifiant
/// inconnu ou mal formé ne rattachent rien et ne font pas échouer la lecture.
#[tokio::test]
async fn ac_p1_t5_thread_index_knows_our_sent_message_ids() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    const REPLY: &str = "0190a8f0-0000-7000-8000-0000000000e1";
    let app = app_pool(&pool).await?;
    let inbound = stored(&pool, "inbox", 1).await?;
    let p = inbound.first().ok_or("email stocké")?;
    let first = opened(ingest(&app, p, &email("orig@example.net", FROM), Category::Human, ThreadDecision::New).await?)?;
    sqlx::query(
        "WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'Aïcha', 'agent') RETURNING id)
         INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery)
         SELECT $1::uuid, $2::uuid, 'public_reply', a.id, 'Salam', 'sent' FROM a",
    )
    .bind(REPLY)
    .bind(first.to_string())
    .execute(&pool)
    .await?;
    let domain: String = sqlx::query_scalar("SELECT reply_domain FROM mailboxes").fetch_one(&pool).await?;
    let mut conn = app.acquire().await?;
    let contact = EmailAddress::parse(FROM)?;
    let mut matches = Vec::new();
    for header in [
        format!("{REPLY}@{domain}"),
        format!("{}@{domain}", REPLY.to_ascii_uppercase()),
        format!("{REPLY}@autre.example.com"),
        format!("0190a8f0-0000-7000-8000-00000000ffff@{domain}"),
        format!("pas-un-uuid@{domain}"),
        REPLY.to_owned(),
    ] {
        let lookup = thread_index(&mut conn, TokenCheck::Absent, &[header], None, Some(&contact)).await?;
        matches.push(lookup.input.header_matches);
    }
    assert_eq!(matches, vec![vec![first], vec![first], vec![], vec![], vec![], vec![]]);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t5_thread_index_reads_known() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let inbound = stored(&pool, "inbox", 1).await?;
    let p = inbound.first().ok_or("email stocké")?;
    let first = opened(ingest(&app, p, &email("orig@example.net", FROM), Category::Human, ThreadDecision::New).await?)?;
    let number: i64 = sqlx::query_scalar("SELECT number FROM conversations").fetch_one(&pool).await?;
    let number = domain::ConversationNumber::new(u64::try_from(number)?)?;
    let mut conn = app.acquire().await?;
    let headers = vec!["unknown@example.net".to_owned(), "orig@example.net".to_owned()];
    let contact = EmailAddress::parse(FROM)?;
    let lookup = thread_index(&mut conn, TokenCheck::Absent, &headers, Some(number), Some(&contact)).await?;
    assert_eq!(lookup.input.header_matches, vec![first]);
    assert_eq!(lookup.input.subject_match, Some(first));
    let known: Vec<_> = lookup.known.iter().map(|k| (k.id, k.state, k.sender)).collect();
    assert!(known.iter().all(|k| *k == (first, ConversationState::Active, SenderCheck::Contact)), "{known:?}");
    let stranger = EmailAddress::parse("autre@example.com")?;
    let lookup = thread_index(&mut conn, TokenCheck::Valid(first), &[], None, Some(&stranger)).await?;
    let known: Vec<_> = lookup.known.iter().map(|k| k.sender).collect();
    assert_eq!(known, vec![SenderCheck::Mismatch]);
    // Décompte des boucles : seuls les emails de l'heure précédente comptent, borné juste au-delà du seuil.
    assert_eq!(recent_from_sender(&mut conn, "FIDELE@example.net", false, at(1)?).await?, 1);
    assert_eq!(recent_from_sender(&mut conn, FROM, false, at(3601)?).await?, 0);
    assert_eq!(recent_from_sender(&mut conn, FROM, false, at(-1)?).await?, 0);
    Ok(())
}

/// Email d'un contact dans la langue `language` (déjà lue à l'analyse, P1-T13c).
fn email_in(message_id: &str, language: Option<&str>) -> ParsedEmail {
    ParsedEmail { language: language.and_then(|l| domain::Locale::parse(l).ok()), ..email(message_id, FROM) }
}

async fn languages(pool: &PgPool, id: ConversationId) -> TestResult<(Option<String>, Vec<Option<String>>)> {
    let conversation = sqlx::query_scalar("SELECT language FROM conversations WHERE id = $1::uuid");
    let messages = sqlx::query_scalar("SELECT language FROM messages WHERE conversation_id = $1::uuid ORDER BY id");
    Ok((conversation.bind(id.to_string()).fetch_one(pool).await?, messages.bind(id.to_string()).fetch_all(pool).await?))
}

#[tokio::test]
async fn ac_p1_t13c_reception_sets_the_language_of_a_new_request() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let inbound = stored(&pool, "inbox", 2).await?;
    let (Some(a), Some(b)) = (inbound.first(), inbound.get(1)) else { return Err("deux emails".into()) };
    let arabic = email_in("1@example.net", Some("ar"));
    let id = opened(ingest(&app, a, &arabic, Category::Human, ThreadDecision::New).await?)?;
    assert_eq!(languages(&pool, id).await?, (Some("ar".into()), vec![Some("ar".into())]));
    // Idempotence : le même email relu, même analysé autrement, ne change ni la langue ni les messages.
    let again = ParsedEmail { language: domain::Locale::parse("fr").ok(), ..arabic.clone() };
    assert_eq!(ingest(&app, b, &again, Category::Human, ThreadDecision::New).await?, Ingested::Duplicate);
    assert_eq!(ingest(&app, a, &again, Category::Human, ThreadDecision::New).await?, Ingested::AlreadyDone);
    assert_eq!(languages(&pool, id).await?, (Some("ar".into()), vec![Some("ar".into())]));
    // Langue inconnue : la colonne reste vide.
    let inbound = stored(&pool, "junk", 1).await?;
    let Some(c) = inbound.first() else { return Err("un email".into()) };
    let unknown =
        opened(ingest(&app, c, &email_in("2@example.net", None), Category::Human, ThreadDecision::New).await?)?;
    assert_eq!(languages(&pool, unknown).await?, (None, vec![None]));
    Ok(())
}

/// P1-T22o : la suite d'une demande fermée garde la langue du contact quand le message est trop court pour la dire ; la
/// langue lue passe avant, celle d'un tiers ou d'un robot ne se devine pas.
#[tokio::test]
async fn ac_p1_t22_follow_up_keeps_the_language_of_the_contact() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let inbound = stored(&pool, "inbox", 5).await?;
    let [a, b, c, d, e] = inbound.as_slice() else { return Err("cinq emails".into()) };
    let first =
        opened(ingest(&app, a, &email_in("1@example.net", Some("ar")), Category::Human, ThreadDecision::New).await?)?;
    let linked = ThreadDecision::NewLinked { previous: first, sender: SenderCheck::Contact };
    let other = ThreadDecision::NewLinked { previous: first, sender: SenderCheck::Mismatch };
    let short = opened(ingest(&app, b, &email_in("2@example.net", None), Category::Human, linked).await?)?;
    assert_eq!(languages(&pool, short).await?, (Some("ar".into()), vec![None]));
    let french = opened(ingest(&app, c, &email_in("3@example.net", Some("fr")), Category::Human, linked).await?)?;
    assert_eq!(languages(&pool, french).await?.0, Some("fr".into()));
    let third = ParsedEmail { language: None, ..email("4@example.net", "tiers@example.net") };
    let third = opened(ingest(&app, d, &third, Category::Human, other).await?)?;
    assert_eq!(languages(&pool, third).await?.0, None);
    let robot = opened(
        ingest(&app, e, &email_in("5@example.net", None), Category::AutoReply(AutoReplySignal::Header), linked).await?,
    )?;
    assert_eq!(languages(&pool, robot).await?.0, None);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t13c_language_is_filled_once_and_never_flips() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let inbound = stored(&pool, "inbox", 5).await?;
    let [a, b, c, d, e] = inbound.as_slice() else { return Err("cinq emails".into()) };
    let id = opened(ingest(&app, a, &email_in("1@example.net", None), Category::Human, ThreadDecision::New).await?)?;
    let by = |via, sender| ThreadDecision::Attach { conversation: id, via, sender };
    // Un tiers qui répond dans le fil ne dit pas la langue du contact.
    let third = by(ThreadVia::Token, SenderCheck::Mismatch);
    ingest(&app, b, &email_in("2@example.net", Some("en")), Category::Human, third).await?;
    assert_eq!(languages(&pool, id).await?.0, None);
    // Rattaché par ses seuls en-têtes, sans preuve de l'expéditeur (ni DMARC `pass`, ni adresse de réponse signée) :
    // n'importe qui peut recopier un Message-ID ou un numéro de demande, la langue n'est pas fixée.
    let unproven = by(ThreadVia::Headers, SenderCheck::Contact);
    ingest(&app, c, &email_in("3@example.net", Some("ar")), Category::Human, unproven).await?;
    assert_eq!(languages(&pool, id).await?.0, None);
    // Le premier message concluant du contact, arrivé par son adresse de réponse signée, la fixe ; les suivants ne
    // la changent plus.
    let proven = by(ThreadVia::Token, SenderCheck::Contact);
    ingest(&app, d, &email_in("4@example.net", Some("fr")), Category::Human, proven).await?;
    assert_eq!(languages(&pool, id).await?.0, Some("fr".into()));
    ingest(&app, e, &email_in("5@example.net", Some("en")), Category::Human, proven).await?;
    let (conversation, messages) = languages(&pool, id).await?;
    assert_eq!(conversation, Some("fr".into()));
    // Chaque message garde sa propre langue.
    let kept = [None, Some("en"), Some("ar"), Some("fr"), Some("en")].map(|l| l.map(String::from));
    assert_eq!(messages, kept);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t13c_automatic_email_does_not_set_the_language() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let inbound = stored(&pool, "inbox", 3).await?;
    let (Some(a), Some(b), Some(c)) = (inbound.first(), inbound.get(1), inbound.get(2)) else {
        return Err("trois emails".into());
    };
    // Une réponse automatique ou un avis de non-remise parle la langue d'un logiciel, pas celle de la personne.
    let auto = Category::AutoReply(AutoReplySignal::Header);
    let id = opened(ingest(&app, a, &email_in("1@example.net", Some("en")), auto, ThreadDecision::New).await?)?;
    assert_eq!(languages(&pool, id).await?, (None, vec![Some("en".into())]));
    let attach = ThreadDecision::Attach { conversation: id, via: ThreadVia::Token, sender: SenderCheck::Contact };
    ingest(&app, b, &email_in("2@example.net", Some("en")), Category::Bounce, attach).await?;
    assert_eq!(languages(&pool, id).await?.0, None);
    ingest(&app, c, &email_in("3@example.net", Some("ar")), Category::Human, attach).await?;
    assert_eq!(languages(&pool, id).await?.0, Some("ar".into()));
    Ok(())
}

/// P1-T13c3 : quand la réception fixe la langue d'une demande, elle le dit dans le journal de la demande
/// (`LanguageChanged`, au nom du système), une seule fois : à l'ouverture, ou par le premier message concluant. Une
/// langue inconnue ou déjà fixée n'écrit rien. La version suit, comme pour toute décision (ici deux messages reçus et une
/// langue).
#[tokio::test]
async fn ac_p1_t13c_reception_records_the_language_event() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let inbound = stored(&pool, "inbox", 4).await?;
    let [a, b, c, d] = inbound.as_slice() else { return Err("quatre emails".into()) };
    let journal = |id: ConversationId| {
        let pool = pool.clone();
        async move {
            let rows: Vec<(serde_json::Value, String, i64)> = sqlx::query_as(
                "SELECT e.payload, e.actor_kind, c.version FROM conversation_events e
                 JOIN conversations c ON c.id = e.conversation_id
                 WHERE e.conversation_id = $1::uuid AND e.type = 'LanguageChanged' ORDER BY e.id",
            )
            .bind(id.to_string())
            .fetch_all(&pool)
            .await?;
            TestResult::Ok(rows)
        }
    };
    let ar =
        opened(ingest(&app, a, &email_in("1@example.net", Some("ar")), Category::Human, ThreadDecision::New).await?)?;
    assert_eq!(journal(ar).await?, vec![(serde_json::json!({ "language": "ar" }), "system".to_owned(), 1)]);
    let id = opened(ingest(&app, b, &email_in("2@example.net", None), Category::Human, ThreadDecision::New).await?)?;
    assert_eq!(journal(id).await?, vec![]);
    let proven = ThreadDecision::Attach { conversation: id, via: ThreadVia::Token, sender: SenderCheck::Contact };
    ingest(&app, c, &email_in("3@example.net", Some("fr")), Category::Human, proven).await?;
    ingest(&app, d, &email_in("4@example.net", Some("en")), Category::Human, proven).await?;
    assert_eq!(journal(id).await?, vec![(serde_json::json!({ "language": "fr" }), "system".to_owned(), 3)]);
    assert_eq!(languages(&pool, id).await?.0, Some("fr".into()));
    Ok(())
}

/// Un agent, présent ou en absence.
async fn colleague(pool: &PgPool, name: &str, role: &str, available: bool) -> TestResult<String> {
    let insert = "INSERT INTO agents (email, display_name, role, available)
                  VALUES ($1 || '@example.org', $1, $2::agent_role, $3) RETURNING id::text";
    Ok(sqlx::query_scalar(insert).bind(name).bind(role).bind(available).fetch_one(pool).await?)
}

/// L'assigné d'une demande, et les événements d'assignation du fil : (auteur, agent).
async fn assigned(pool: &PgPool, id: ConversationId) -> TestResult<(Option<String>, Vec<(String, String)>)> {
    let assignee = "SELECT assignee_id::text FROM conversations WHERE id = $1::uuid";
    let events = "SELECT actor_kind, payload->>'agent_id' FROM conversation_events
                  WHERE conversation_id = $1::uuid AND type = 'Assigned'";
    Ok((
        sqlx::query_scalar(assignee).bind(id.to_string()).fetch_one(pool).await?,
        sqlx::query_as(events).bind(id.to_string()).fetch_all(pool).await?,
    ))
}

/// P1-T13d : chaque nouvelle demande va à un agent présent, au nom du système, avec son avis par email ; jamais à une
/// personne en absence, désactivée ou en lecture seule.
#[tokio::test]
async fn ac_p1_t13d_away_agent_never_picked() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let here = [colleague(&pool, "a", "agent", true).await?, colleague(&pool, "b", "admin", true).await?];
    colleague(&pool, "absent", "agent", false).await?;
    colleague(&pool, "lecteur", "viewer", true).await?;
    let gone = colleague(&pool, "parti", "agent", true).await?;
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid").bind(&gone).execute(&pool).await?;
    let mut seen = std::collections::BTreeSet::new();
    for (n, p) in stored(&pool, "inbox", 40).await?.iter().enumerate() {
        let mail = email(&format!("m{n}@example.net"), FROM);
        let id = opened(ingest(&app, p, &mail, Category::Human, ThreadDecision::New).await?)?;
        let (assignee, events) = assigned(&pool, id).await?;
        let assignee = assignee.ok_or("sans assigné")?;
        assert!(here.contains(&assignee), "{assignee}");
        assert_eq!(events, [("system".to_owned(), assignee.clone())]);
        seen.insert(assignee);
    }
    // 2 chances sur 2^40 que l'un des deux n'ait rien.
    assert_eq!(seen.len(), 2, "le hasard sert les deux présents");
    let notices = "SELECT count(*) FROM outbox WHERE payload->>'template' = 'conversation_assigned'";
    assert_eq!(count(&pool, notices).await?, 40);
    Ok(())
}

/// P1-T24 : la suite d'une demande fermée revient à qui la suivait ; une personne en absence, un tiers, ou le réglage éteint : elle
/// se donne comme une demande nouvelle. Répartition coupée : à personne.
#[tokio::test]
async fn ac_p1_t24_follow_up_given_back_to_the_same_person() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let before = colleague(&pool, "avant", "agent", true).await?;
    let inbound = stored(&pool, "inbox", 9).await?;
    let [a, b, c, d, e, f, more @ ..] = inbound.as_slice() else { return Err("neuf emails".into()) };
    let mut more = more.iter();
    let first = opened(ingest(&app, a, &email("1@example.net", FROM), Category::Human, ThreadDecision::New).await?)?;
    assert_eq!(assigned(&pool, first).await?.0.as_deref(), Some(before.as_str()));
    // Une règle qui donne tout à une autre personne : ce n'est donc jamais le hasard qui rend la suite.
    let other = colleague(&pool, "autre", "agent", true).await?;
    sqlx::query(
        "WITH r AS (INSERT INTO routing_rules (name, position) VALUES ('Tout', 1) RETURNING id)
         INSERT INTO routing_shares (rule_id, agent_id, percent) SELECT id, $1::uuid, 100 FROM r",
    )
    .bind(&other)
    .execute(&pool)
    .await?;
    let suite = async |pending, id: &str, from: &str, sender| -> TestResult<(Option<String>, serde_json::Value)> {
        let linked = ThreadDecision::NewLinked { previous: first, sender };
        let id = opened(ingest(&app, pending, &email(id, from), Category::Human, linked).await?)?;
        let payload = "SELECT coalesce((SELECT payload - 'agent_id' - 'rule_id' FROM conversation_events
                       WHERE conversation_id = $1::uuid AND type = 'Assigned'), 'null')";
        let payload = sqlx::query_scalar(payload).bind(id.to_string()).fetch_one(&pool).await?;
        Ok((assigned(&pool, id).await?.0, payload))
    };
    let new = serde_json::json!({});
    let back = suite(b, "2@example.net", FROM, SenderCheck::Contact).await?;
    assert_eq!(back, (Some(before.clone()), serde_json::json!({"follow_up": true})));
    let third = suite(c, "3@example.net", "tiers@example.net", SenderCheck::Mismatch).await?;
    assert_eq!(third, (Some(other.clone()), new.clone()), "un tiers ne choisit pas qui reçoit");
    // Une demande du formulaire, d'adresse non confirmée : la réponse par email crée une autre fiche, mais c'est la même personne.
    let form = "WITH k AS (INSERT INTO contacts (unverified_email) VALUES ('visiteur@example.net') RETURNING id)
                UPDATE conversations SET contact_id = k.id, channel = $2::text::conv_channel FROM k WHERE conversations.id = $1::uuid";
    let origin = "SELECT contact_id::text FROM conversations WHERE id = $1::uuid";
    let origin: String = sqlx::query_scalar(origin).bind(first.to_string()).fetch_one(&pool).await?;
    for (channel, sender, to) in [
        ("widget", "visiteur@example.net", &before),
        ("widget", "voisin@example.net", &other),
        ("email", "visiteur@example.net", &other),
    ] {
        sqlx::query(form).bind(first.to_string()).bind(channel).execute(&pool).await?;
        let pending = more.next().ok_or("email")?;
        let got = suite(pending, &format!("{channel}-{sender}"), sender, SenderCheck::Contact).await?;
        assert_eq!(got.0.as_ref(), Some(to), "{channel} {sender}");
    }
    let back = "UPDATE conversations SET contact_id = $2::uuid WHERE id = $1::uuid";
    sqlx::query(back).bind(first.to_string()).bind(&origin).execute(&pool).await?;
    sqlx::query("UPDATE agents SET available = false WHERE id = $1::uuid").bind(&before).execute(&pool).await?;
    let away = suite(d, "4@example.net", FROM, SenderCheck::Contact).await?;
    assert_eq!(away, (Some(other.clone()), new.clone()), "en absence");
    sqlx::query("UPDATE agents SET available = true").execute(&pool).await?;
    sqlx::query("UPDATE service_settings SET follow_up_same_person = false").execute(&pool).await?;
    assert_eq!(suite(e, "5@example.net", FROM, SenderCheck::Contact).await?, (Some(other), new), "réglage éteint");
    sqlx::query("UPDATE service_settings SET follow_up_same_person = true, routing_on = false").execute(&pool).await?;
    let off = suite(f, "6@example.net", FROM, SenderCheck::Contact).await?;
    assert_eq!(off, (None, serde_json::Value::Null), "répartition coupée");
    Ok(())
}

/// Personne de présent, ou répartition coupée : la demande reste dans « Libres ». La suite d'une demande ne la donne pas
/// non plus : la répartition ne joue qu'à l'arrivée.
#[tokio::test]
async fn ac_p1_t13d_nobody_present_stays_free() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let away = colleague(&pool, "a", "agent", false).await?;
    let inbound = stored(&pool, "inbox", 4).await?;
    let [first, second, third, last] = inbound.as_slice() else { return Err("quatre emails".into()) };
    let free = opened(ingest(&app, first, &email("a@example.net", FROM), Category::Human, ThreadDecision::New).await?)?;
    assert_eq!(assigned(&pool, free).await?, (None, vec![]), "personne de présent");
    sqlx::query("UPDATE agents SET available = true").execute(&pool).await?;
    let follow = ThreadDecision::Attach { conversation: free, via: ThreadVia::Headers, sender: SenderCheck::Contact };
    opened(ingest(&app, second, &email("b@example.net", FROM), Category::Human, follow).await?)?;
    assert_eq!(assigned(&pool, free).await?, (None, vec![]), "un second message ne la donne pas");
    sqlx::query("UPDATE service_settings SET routing_on = false").execute(&pool).await?;
    let off = opened(ingest(&app, third, &email("c@example.net", FROM), Category::Human, ThreadDecision::New).await?)?;
    assert_eq!(assigned(&pool, off).await?, (None, vec![]), "répartition coupée");
    sqlx::query("UPDATE service_settings SET routing_on = true").execute(&pool).await?;
    let on = opened(ingest(&app, last, &email("d@example.net", FROM), Category::Human, ThreadDecision::New).await?)?;
    assert_eq!(assigned(&pool, on).await?.0, Some(away));
    Ok(())
}

#[tokio::test]
async fn ac_p1_t13d_automatic_mail_not_routed() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    colleague(&pool, "a", "agent", true).await?;
    let inbound = stored(&pool, "inbox", 6).await?;
    let automatic = [
        Category::AutoReply(AutoReplySignal::Header),
        Category::AutoReply(AutoReplySignal::Subject),
        Category::Bulk,
        Category::ReadReceipt,
        Category::Loop,
        Category::Spam,
    ];
    for (n, (p, category)) in inbound.iter().zip(automatic).enumerate() {
        let mail = email(&format!("m{n}@example.net"), FROM);
        let id = opened(ingest(&app, p, &mail, category, ThreadDecision::New).await?)?;
        assert_eq!(assigned(&pool, id).await?, (None, vec![]), "{category:?}");
    }
    Ok(())
}

/// Un collègue se met en absence pendant l'arrivée de demandes : celles qui l'ont tiré attendent la fin de son geste, puis
/// vont à l'autre présent.
#[tokio::test]
async fn ac_p1_t13d_agent_leaving_meanwhile_is_skipped() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let leaving = colleague(&pool, "a", "agent", true).await?;
    let staying = colleague(&pool, "b", "agent", true).await?;
    let mut gesture = pool.begin().await?;
    sqlx::query("UPDATE agents SET available = false WHERE id = $1::uuid")
        .bind(&leaving)
        .execute(&mut *gesture)
        .await?;
    // Une chance sur 2^16 qu'aucune ne tire le partant.
    let mut arriving = tokio::task::JoinSet::new();
    for (n, p) in stored(&pool, "inbox", 16).await?.into_iter().enumerate() {
        let app = app.clone();
        arriving.spawn(async move {
            let mail = email(&format!("m{n}@example.net"), &format!("fidele{n}@example.net"));
            ingest(&app, &p, &mail, Category::Human, ThreadDecision::New).await
        });
    }
    let waiting = "SELECT count(*) FROM pg_stat_activity
                   WHERE datname = current_database() AND cardinality(pg_blocking_pids(pid)) > 0";
    while count(&pool, waiting).await? == 0 {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    gesture.commit().await?;
    while let Some(done) = arriving.join_next().await {
        let id = opened(done??)?;
        assert_eq!(assigned(&pool, id).await?.0.as_ref(), Some(&staying));
    }
    Ok(())
}

/// Une ancienne boîte relevée pour la première fois : ses vieux emails ouvrent des demandes que personne ne reçoit d'office.
#[tokio::test]
async fn ac_p1_t13d_old_mail_not_routed() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let here = colleague(&pool, "a", "agent", true).await?;
    let inbound = stored(&pool, "inbox", 2).await?;
    for (p, days, expected) in inbound.iter().zip([(8, None), (6, Some(here))]).map(|(p, (d, e))| (p, d, e)) {
        let mut mail = email(&format!("m{days}@example.net"), FROM);
        mail.date = Some(NOW / 1_000_000 - days * 24 * 3600);
        let id = opened(ingest(&app, p, &mail, Category::Human, ThreadDecision::New).await?)?;
        assert_eq!(assigned(&pool, id).await?.0, expected, "{days} jours");
    }
    Ok(())
}

/// Une règle et ses parts : (agent, pour cent).
async fn rule(pool: &PgPool, position: i32, language: Option<&str>, shares: &[(&str, i16)]) -> TestResult<String> {
    let insert = "INSERT INTO routing_rules (name, position, language) VALUES ('Règle', $1, $2) RETURNING id::text";
    let id: String = sqlx::query_scalar(insert).bind(position).bind(language).fetch_one(pool).await?;
    for (agent, percent) in shares {
        sqlx::query("INSERT INTO routing_shares (rule_id, agent_id, percent) VALUES ($1::uuid, $2::uuid, $3)")
            .bind(&id)
            .bind(agent)
            .bind(percent)
            .execute(pool)
            .await?;
    }
    Ok(id)
}

/// P1-T13e : les règles se lisent dans leur ordre, l'événement garde celle qui a décidé ; sans règle qui convient, le
/// hasard. Une règle coupée ou que le domaine refuse (sans destination) est sautée et n'arrête pas la réception.
#[tokio::test]
async fn ac_p1_t13e_rules_read_in_order_on_arrival() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let (a, b) = (colleague(&pool, "a", "agent", true).await?, colleague(&pool, "b", "agent", true).await?);
    let second = rule(&pool, 3, Some("ar"), &[(&a, 100)]).await?;
    let first = rule(&pool, 2, Some("ar"), &[(&b, 100)]).await?;
    rule(&pool, 1, None, &[]).await?;
    let cut = rule(&pool, 0, None, &[(&a, 100)]).await?;
    let enable = "UPDATE routing_rules SET enabled = $2 WHERE id = $1::uuid";
    sqlx::query(enable).bind(&cut).bind(false).execute(&pool).await?;
    let given = "SELECT payload->>'agent_id', payload->>'rule_id' FROM conversation_events
                 WHERE conversation_id = $1::uuid AND type = 'Assigned'";
    let arrive = async |p: &_, message: &str, language| -> TestResult<(String, Option<String>)> {
        let id = opened(ingest(&app, p, &email_in(message, language), Category::Human, ThreadDecision::New).await?)?;
        Ok(sqlx::query_as(given).bind(id.to_string()).fetch_one(&pool).await?)
    };
    let inbound = stored(&pool, "inbox", 4).await?;
    let [one, two, three, four] = inbound.as_slice() else { return Err("quatre emails".into()) };
    assert_eq!(arrive(one, "1@example.net", Some("ar")).await?, (b.clone(), Some(first.clone())));
    assert_eq!(arrive(two, "2@example.net", Some("fr")).await?.1, None, "aucune règle : le hasard");
    sqlx::query(enable).bind(&first).bind(false).execute(&pool).await?;
    assert_eq!(arrive(three, "3@example.net", Some("ar")).await?, (a.clone(), Some(second.clone())));
    sqlx::query("UPDATE agents SET available = false WHERE id = $1::uuid").bind(&a).execute(&pool).await?;
    assert_eq!(arrive(four, "4@example.net", Some("ar")).await?, (b, None), "personne de la règle : le hasard");
    Ok(())
}

/// P2-T23 (F-CONV-3) : la première règle qui dit une priorité la fixe à l'arrivée d'un email, au nom du système, et
/// l'événement la nomme ; répartition coupée ou vieil email compris. Un indésirable ou une réponse automatique garde la normale.
#[tokio::test]
async fn ac_p2_t23_priority_rule_plays_on_arrival() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let a = colleague(&pool, "a", "agent", true).await?;
    let giving = rule(&pool, 1, None, &[(&a, 100)]).await?;
    let arabic = rule(&pool, 2, Some("ar"), &[]).await?;
    let rest = rule(&pool, 3, None, &[]).await?;
    for (id, priority) in [(&arabic, "high"), (&rest, "normal")] {
        sqlx::query("UPDATE routing_rules SET priority = $2::conv_priority WHERE id = $1::uuid")
            .bind(id)
            .bind(priority)
            .execute(&pool)
            .await?;
    }
    let read = "SELECT c.priority::text, c.assignee_id::text,
                       (SELECT concat_ws(' ', e.actor_kind, e.payload->>'priority', e.payload->>'rule_id')
                        FROM conversation_events e WHERE e.conversation_id = c.id AND e.type = 'PriorityChanged')
                FROM conversations c WHERE c.id = $1::uuid";
    let arrive =
        async |p: &_, n: i64, language, days: i64, category| -> TestResult<(String, Option<String>, Option<String>)> {
            let mut mail = email_in(&format!("{n}@example.net"), language);
            mail.date = Some(NOW / 1_000_000 - days * 24 * 3600);
            let id = opened(ingest(&app, p, &mail, category, ThreadDecision::New).await?)?;
            Ok(sqlx::query_as(read).bind(id.to_string()).fetch_one(&pool).await?)
        };
    let inbound = stored(&pool, "inbox", 6).await?;
    let [one, two, three, four, five, six] = inbound.as_slice() else { return Err("six emails".into()) };
    let (high, normal) = ("high".to_owned(), "normal".to_owned());
    let named = Some(format!("system high {arabic}"));
    let human = Category::Human;
    assert_eq!(arrive(one, 1, Some("ar"), 0, human).await?, (high.clone(), Some(a.clone()), named.clone()));
    assert_eq!(
        arrive(two, 2, Some("fr"), 0, human).await?,
        (normal.clone(), Some(a), None),
        "déjà normale : rien d'écrit"
    );
    assert_eq!(arrive(three, 3, Some("ar"), 30, human).await?, (high.clone(), None, named.clone()), "vieil email");
    sqlx::query("UPDATE service_settings SET routing_on = false").execute(&pool).await?;
    assert_eq!(arrive(four, 4, Some("ar"), 0, human).await?, (high, None, named), "répartition coupée");
    sqlx::query("UPDATE routing_rules SET priority = 'high', language = NULL").execute(&pool).await?;
    assert_eq!(arrive(five, 5, Some("ar"), 0, Category::Spam).await?, (normal.clone(), None, None), "indésirable");
    let auto = Category::AutoReply(AutoReplySignal::Header);
    assert_eq!(arrive(six, 6, Some("ar"), 0, auto).await?, (normal, None, None), "réponse automatique");
    assert_ne!(giving, arabic);
    Ok(())
}

/// P2-T25a : une règle vers une équipe donne la demande à l'un de ses membres présents, au hasard ; jamais au membre en
/// absence, ni à une personne hors de l'équipe. Équipe retirée : la règle est sautée.
#[tokio::test]
async fn ac_p2_t25_rule_draws_a_present_member() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let members = [colleague(&pool, "a", "agent", true).await?, colleague(&pool, "b", "agent", true).await?];
    let away = colleague(&pool, "absent", "agent", false).await?;
    let boss = colleague(&pool, "dehors", "admin", true).await?;
    let boss_id = domain::AgentId::parse(&boss)?;
    let settings = can_change_settings(&testkit::active_principal(boss_id, Role::Admin)?)?;
    let name = RoutingName::parse("Écrans").ok_or("nom")?;
    let team = [&members[0], &members[1], &away].map(|id| domain::AgentId::parse(id));
    let team: Vec<_> = team.into_iter().collect::<Result<_, _>>()?;
    let mut conn = app.acquire().await?;
    store::teams::create(&mut conn, &settings, &name, &team).await?;
    let created = store::teams::list(&mut conn).await?.pop().ok_or("équipe absente")?;
    let id = rule(&pool, 1, None, &[]).await?;
    sqlx::query("INSERT INTO routing_shares (rule_id, team_id, percent) VALUES ($1::uuid, $2::uuid, 100)")
        .bind(&id)
        .bind(created.id.as_uuid().to_string())
        .execute(&pool)
        .await?;
    let inbound = stored(&pool, "inbox", 41).await?;
    let (last, first) = inbound.split_last().ok_or("emails")?;
    let mut seen = std::collections::BTreeSet::new();
    for (n, p) in first.iter().enumerate() {
        let mail = email(&format!("m{n}@example.net"), FROM);
        let given = opened(ingest(&app, p, &mail, Category::Human, ThreadDecision::New).await?)?;
        seen.insert(assigned(&pool, given).await?.0.ok_or("sans assigné")?);
    }
    // 2 chances sur 2^40 que l'un des deux n'ait rien.
    assert_eq!(seen, std::collections::BTreeSet::from(members));
    store::teams::retire(&mut conn, &settings, created.id, created.version).await?;
    let given = opened(ingest(&app, last, &email("z@example.net", FROM), Category::Human, ThreadDecision::New).await?)?;
    let by_rule =
        "SELECT payload ? 'rule_id' FROM conversation_events WHERE conversation_id = $1::uuid AND type = 'Assigned'";
    let by_rule: bool = sqlx::query_scalar(by_rule).bind(given.to_string()).fetch_one(&pool).await?;
    assert!(!by_rule, "équipe retirée : le hasard");
    Ok(())
}
