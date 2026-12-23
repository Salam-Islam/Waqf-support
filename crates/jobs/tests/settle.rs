//! P1-T9c4b : contrôle de « Envoyés » après un résultat d'envoi inconnu (EMAIL §4.4). Faux dossier en mémoire, base jetable.
//! Données inventées, domaines `example.*`.

#[path = "support/inbound.rs"]
mod inbound;

use std::sync::Mutex;

use domain::mailbox::{SentMessageId, SourceError};
use domain::ports::SentLookup;
use domain::timestamp::Timestamp;
use jobs::outbox::{Settled, settle_unknown};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::mailboxes::MailboxConfig;

type Error = Box<dyn std::error::Error>;
type TestResult = Result<(), Error>;

const MESSAGE: &str = "0190a8f0-0000-7000-8000-0000000000e1";
const T0: i64 = 1_796_205_600_000_000;
const SECOND: i64 = 1_000_000;

/// Faux dossier : répond selon `script` (puis « absent ») et garde chaque identifiant cherché.
struct Folder {
    script: Mutex<Vec<Result<bool, SourceError>>>,
    searched: Mutex<Vec<String>>,
}

impl Folder {
    fn new(script: Vec<Result<bool, SourceError>>) -> Self {
        Self { script: Mutex::new(script), searched: Mutex::new(Vec::new()) }
    }
    fn searched(&self) -> Vec<String> {
        self.searched.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

struct Shared<'a>(&'a Folder);

impl SentLookup for Shared<'_> {
    async fn has_message_id(&mut self, id: &SentMessageId) -> Result<bool, SourceError> {
        if let Ok(mut searched) = self.0.searched.lock() {
            searched.push(id.as_str().to_owned());
        }
        let mut script = self.0.script.lock().map_err(|_| SourceError::Protocol)?;
        if script.is_empty() { Ok(false) } else { script.remove(0) }
    }
}

async fn app_pool(pool: &PgPool) -> Result<PgPool, Error> {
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

/// Une réponse dont le résultat d'envoi est inconnu depuis `T0` : message en échec, ligne d'outbox terminée en
/// `unknown_result`, boîte dont le serveur dépose la copie dans « Sent ».
async fn fixture(pool: &PgPool) -> Result<(), Error> {
    sqlx::raw_sql(
        "INSERT INTO agents (id, email, display_name, role) VALUES ('0190a8f0-0000-7000-8000-00000000000a', 'a@example.org', 'Aïcha', 'agent');
         INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, sent_copy, sent_folder)
           VALUES ('0190a8f0-0000-7000-8000-0000000000b1', 'support@example.org', 'reply.example.org', 'imap.example.org', 993,
                   'smtp.example.org', 587, 'mailbox-support', 'server', 'Sent');
         INSERT INTO contacts (id, display_name) VALUES ('0190a8f0-0000-7000-8000-0000000000d1', 'Nadia');
         INSERT INTO conversations (id, contact_id, mailbox_id, channel, subject, status, status_since)
           VALUES ('0190a8f0-0000-7000-8000-0000000000c1', '0190a8f0-0000-7000-8000-0000000000d1',
                   '0190a8f0-0000-7000-8000-0000000000b1', 'email', 'Écran noir', 'open', now());
         INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery)
           VALUES ('0190a8f0-0000-7000-8000-0000000000e1', '0190a8f0-0000-7000-8000-0000000000c1', 'public_reply',
                   '0190a8f0-0000-7000-8000-00000000000a', 'Salam, c''est corrigé.', 'failed');
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, not_before, next_attempt_at, attempts, send_error, dead_at)
           VALUES ('send_email', 'send_email:0190a8f0-0000-7000-8000-0000000000e1',
                   '{\"message_id\": \"0190a8f0-0000-7000-8000-0000000000e1\"}', '0190a8f0-0000-7000-8000-0000000000e1', 'epoch', 'epoch', 1, 'unknown_result',
                   'epoch'::timestamptz + 1796205600000000 * interval '1 microsecond')",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// P2-T19 : les contrôles menés au bout sont ceux qui ont trouvé la copie et ceux qui ne l'ont pas trouvée.
#[test]
fn ac_p2_t19_settled_counts_checks_done() {
    assert_eq!(Settled { found: 2, absent: 1, deferred: 4 }.checked(), 3);
    assert!(!Settled::default().any(), "rien à contrôler");
    assert!(Settled { found: 0, absent: 0, deferred: 1 }.any(), "un contrôle impossible compte aussi");
    assert!(Settled { found: 1, absent: 0, deferred: 0 }.any());
}

async fn settle(app: &PgPool, folder: &Folder, at: i64) -> Result<Settled, Error> {
    let connect = |_: &MailboxConfig| Ok::<_, SourceError>(Shared(folder));
    Ok(settle_unknown(app, connect, Timestamp::from_unix_micros(at)?).await?)
}

/// (livraison du message, `send_error` de la ligne, contrôles faits, nombre de lignes d'outbox).
async fn state(pool: &PgPool) -> Result<(String, Option<String>, i16, i64), Error> {
    Ok(sqlx::query_as(
        "SELECT m.delivery::text, o.send_error, o.settle_checks, (SELECT count(*) FROM outbox)
         FROM outbox o JOIN messages m ON m.id = o.message_id",
    )
    .fetch_one(pool)
    .await?)
}

/// (statut de la conversation, nombre de faits `PublicReplySent`).
async fn pending_facts(pool: &PgPool) -> Result<(String, i64), Error> {
    Ok(sqlx::query_as(
        "SELECT c.status::text, (SELECT count(*) FROM conversation_events e WHERE e.conversation_id = c.id AND e.type = 'PublicReplySent')
         FROM conversations c",
    )
    .fetch_one(pool)
    .await?)
}

async fn audit_actions(pool: &PgPool) -> Result<Vec<(String, String)>, Error> {
    Ok(sqlx::query_as("SELECT action, actor_kind FROM audit.audit_log WHERE action LIKE 'reply.%' ORDER BY seq")
        .fetch_all(pool)
        .await?)
}

/// La copie est dans « Envoyés » : le message passe en « envoyé » sans intervention, la ligne d'outbox garde son
/// `unknown_result` (historique), l'audit note le règlement sans contenu, et l'identifiant cherché est celui écrit.
#[tokio::test]
async fn ac_p1_t9c_settle_found_marks_sent_and_audits() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    let folder = Folder::new(vec![Ok(true)]);
    assert_eq!(settle(&app, &folder, T0 + 61 * SECOND).await?, Settled { found: 1, absent: 0, deferred: 0 });
    assert_eq!(folder.searched(), vec![format!("<{MESSAGE}@reply.example.org>")]);
    assert_eq!(state(&pool).await?, ("sent".to_owned(), Some("unknown_result".to_owned()), 0, 1));
    assert_eq!(audit_actions(&pool).await?, vec![("reply.settled_sent".to_owned(), "system".to_owned())]);
    // Même chemin qu'un envoi réussi : la conversation passe « en attente », une seule fois.
    assert_eq!(pending_facts(&pool).await?, ("pending".to_owned(), 1));
    // Réglé une fois : aucun nouveau contrôle, aucun second audit.
    assert_eq!(settle(&app, &folder, T0 + 3_600 * SECOND).await?, Settled::default());
    assert_eq!(folder.searched().len(), 1);
    assert_eq!(audit_actions(&pool).await?.len(), 1);
    assert_eq!(pending_facts(&pool).await?, ("pending".to_owned(), 1));
    Ok(())
}

/// Audit du 22 déc. 2026 (D-1) : le client a écrit avant que « Envoyés » ne confirme l'envoi. Le message passe en
/// « envoyé », la demande reste « ouverte ».
#[tokio::test]
async fn ac_p1_t9_settle_after_client_message_keeps_request_open() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    inbound::client_writes(&pool, &app, "0190a8f0-0000-7000-8000-0000000000c1", T0 + 30 * SECOND).await?;
    let folder = Folder::new(vec![Ok(true)]);
    assert_eq!(settle(&app, &folder, T0 + 61 * SECOND).await?, Settled { found: 1, absent: 0, deferred: 0 });
    assert_eq!(state(&pool).await?.0, "sent");
    assert_eq!(pending_facts(&pool).await?, ("open".to_owned(), 1));
    Ok(())
}

/// `n` autres réponses au résultat inconnu dans une boîte à elles, `mailbox`, finies à `dead_at` (µs).
async fn more_unknown(pool: &PgPool, mailbox: &str, n: i32, dead_at: i64) -> TestResult {
    sqlx::query(
        "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, sent_copy, sent_folder)
                    VALUES ($1 || '@example.org', $1 || '.example.org', 'imap.example.org', 993, 'smtp.example.org', 587,
                            'mailbox-' || $1, 'server', 'Sent') RETURNING id),
              c AS (INSERT INTO conversations (contact_id, mailbox_id, channel, status, status_since)
                    SELECT '0190a8f0-0000-7000-8000-0000000000d1', b.id, 'email', 'open', now() FROM b RETURNING id),
              m AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
                    SELECT c.id, 'public_reply', '0190a8f0-0000-7000-8000-00000000000a', 'Salam', 'failed'
                    FROM c, generate_series(1, $2) RETURNING id)
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, not_before, next_attempt_at, attempts, send_error, dead_at)
         SELECT 'send_email', 'send_email:' || id, '{}', id, 'epoch', 'epoch', 1, 'unknown_result',
                'epoch'::timestamptz + $3 * interval '1 microsecond' FROM m",
    )
    .bind(mailbox)
    .bind(n)
    .bind(dead_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// Audit du 22 déc. 2026 (T8) : une boîte injoignable, avec plus de résultats inconnus qu'un passage n'en contrôle, tous
/// plus anciens, ne prend pas la place des autres boîtes.
#[tokio::test]
async fn ac_p1_t9c_settle_unreachable_mailbox_does_not_starve_others() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    more_unknown(&pool, "autre", 25, T0 - 600 * SECOND).await?;
    let app = app_pool(&pool).await?;
    let folder = Folder::new(vec![Ok(true)]);
    let connect = |mailbox: &MailboxConfig| {
        if mailbox.reply_domain.starts_with("autre") { Err(SourceError::Unavailable) } else { Ok(Shared(&folder)) }
    };
    let settled = settle_unknown(&app, connect, Timestamp::from_unix_micros(T0 + 61 * SECOND)?).await?;
    assert_eq!(settled, Settled { found: 1, absent: 0, deferred: 19 });
    let sent: String = sqlx::query_scalar("SELECT delivery::text FROM messages WHERE id = $1::uuid")
        .bind(MESSAGE)
        .fetch_one(&pool)
        .await?;
    assert_eq!(sent, "sent");
    Ok(())
}

/// Audit du 22 déc. 2026 (T8) : une ligne que la base refuse d'écrire est reportée et les suivantes sont contrôlées ; une
/// panne de la base arrête le passage.
#[tokio::test]
async fn ac_p1_t9c_settle_continues_after_a_refused_write() -> TestResult {
    for (sqlstate, outage) in [("55P03", false), ("23514", false), ("57P01", true)] {
        let (pool, _db) = testkit::db::fresh().await?;
        fixture(&pool).await?;
        more_unknown(&pool, "autre", 2, T0 + SECOND).await?;
        // Le message de la première boîte, le plus ancien, ne s'écrit ni « envoyé » ni « absent ».
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
             $$ BEGIN RAISE EXCEPTION 'refus de test' USING ERRCODE = '{sqlstate}'; END $$;
             CREATE TRIGGER refuse_sent BEFORE UPDATE ON messages FOR EACH ROW WHEN (OLD.id = '{MESSAGE}') EXECUTE FUNCTION refuse();
             CREATE TRIGGER refuse_absent BEFORE UPDATE ON outbox FOR EACH ROW WHEN (OLD.message_id = '{MESSAGE}') EXECUTE FUNCTION refuse();"
        )))
        .execute(&pool)
        .await?;
        let app = app_pool(&pool).await?;
        let connect = |folder| move |_: &MailboxConfig| Ok::<_, SourceError>(Shared(folder));
        let now = Timestamp::from_unix_micros(T0 + 62 * SECOND)?;
        // Un « trouvé » refusé par la base, puis (« absent » refusé) au second passage.
        let first = Folder::new(vec![Ok(true), Ok(true), Ok(false)]);
        let result = settle_unknown(&app, connect(&first), now).await;
        if outage {
            assert!(result.is_err(), "{sqlstate}");
            assert_eq!(first.searched().len(), 1, "le passage s'arrête");
            continue;
        }
        assert_eq!(result?, Settled { found: 1, absent: 1, deferred: 1 }, "{sqlstate}");
        let second = Folder::new(vec![Ok(false)]);
        let settled = settle_unknown(&app, connect(&second), now).await?;
        assert_eq!(settled, Settled { found: 0, absent: 0, deferred: 1 }, "{sqlstate}");
    }
    Ok(())
}

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";

/// Actions d'une macro jointes à la réponse : « m'assigner » et « résoudre ».
async fn with_actions(pool: &PgPool) -> TestResult {
    sqlx::query(
        "INSERT INTO reply_actions (message_id, agent_id, assign, status) VALUES ($1::uuid, $2::uuid, 'me', 'resolve')",
    )
    .bind(MESSAGE)
    .bind(AGENT)
    .execute(pool)
    .await?;
    Ok(())
}

/// (statut, agent assigné) de la demande.
async fn triage(pool: &PgPool) -> Result<(String, Option<String>), Error> {
    Ok(sqlx::query_as("SELECT status::text, assignee_id::text FROM conversations").fetch_one(pool).await?)
}

/// Audit du 22 déc. 2026 (B7, T4) : « Envoyés » confirme l'envoi, les actions de la macro s'appliquent comme après un
/// envoi noté tout de suite, une seule fois.
#[tokio::test]
async fn ac_p1_t12_macro_actions_run_when_sent_folder_confirms() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    with_actions(&pool).await?;
    let app = app_pool(&pool).await?;
    let folder = Folder::new(vec![Ok(true)]);
    assert_eq!(settle(&app, &folder, T0 + 61 * SECOND).await?, Settled { found: 1, absent: 0, deferred: 0 });
    let done = ("resolved".to_owned(), Some(AGENT.to_owned()));
    assert_eq!(triage(&pool).await?, done);
    // L'équipe reprend la demande : le passage suivant ne rejoue rien.
    sqlx::query(
        "UPDATE conversations SET status = 'open', status_by_kind = NULL, status_by_agent = NULL, assignee_id = NULL",
    )
    .execute(&pool)
    .await?;
    settle(&app, &folder, T0 + 121 * SECOND).await?;
    assert_eq!(triage(&pool).await?, ("open".to_owned(), None));
    Ok(())
}

/// Audit du 22 déc. 2026 (T4) : le travailleur s'est arrêté entre « envoyée » et les actions. Elles sont reprises au
/// passage suivant, sauf si la réponse n'est pas partie ou est partie depuis plus d'un jour.
#[tokio::test]
async fn ac_p1_t12_macro_actions_resumed_after_a_stop() -> TestResult {
    let day = 86_400 * SECOND;
    for (delivery, at, resumed) in
        [("sent", T0 + day - SECOND, true), ("sent", T0 + day + SECOND, false), ("failed", T0 + SECOND, false)]
    {
        let (pool, _db) = testkit::db::fresh().await?;
        fixture(&pool).await?;
        with_actions(&pool).await?;
        sqlx::query("UPDATE messages SET delivery = $1::message_delivery").bind(delivery).execute(&pool).await?;
        sqlx::query(
            "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
             SELECT conversation_id, 'PublicReplySent', jsonb_build_object('message_id', id), 'system',
                    'epoch'::timestamptz + $1 * interval '1 microsecond' FROM messages",
        )
        .bind(T0)
        .execute(&pool)
        .await?;
        let app = app_pool(&pool).await?;
        settle(&app, &Folder::new(vec![Err(SourceError::Unavailable)]), at).await?;
        let want = if resumed { ("resolved".to_owned(), Some(AGENT.to_owned())) } else { ("open".to_owned(), None) };
        assert_eq!(triage(&pool).await?, want, "{delivery} {at}");
    }
    Ok(())
}

/// Une ligne que la base refuse d'écrire n'empêche pas la suivante d'avoir ses actions ; une panne arrête le passage.
#[tokio::test]
async fn ac_p1_t12_macro_actions_resumed_despite_a_refused_row() -> TestResult {
    for (sqlstate, applied) in [("55P03", 1), ("57P01", 0)] {
        let (pool, _db) = testkit::db::fresh().await?;
        fixture(&pool).await?;
        more_unknown(&pool, "autre", 1, T0).await?;
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "UPDATE messages SET delivery = 'sent';
             INSERT INTO reply_actions (message_id, agent_id, assign) SELECT id, author_agent_id, 'me' FROM messages;
             INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
               SELECT conversation_id, 'PublicReplySent', jsonb_build_object('message_id', id), 'system',
                      'epoch'::timestamptz + {T0} * interval '1 microsecond' FROM messages ORDER BY id;
             CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
             $$ BEGIN RAISE EXCEPTION 'refus de test' USING ERRCODE = '{sqlstate}'; END $$;
             CREATE TRIGGER refuse BEFORE UPDATE ON reply_actions FOR EACH ROW WHEN (OLD.message_id = '{MESSAGE}') EXECUTE FUNCTION refuse();"
        )))
        .execute(&pool)
        .await?;
        let app = app_pool(&pool).await?;
        settle(&app, &Folder::new(vec![]), T0 + 61 * SECOND).await?;
        let assigned: i64 = sqlx::query_scalar("SELECT count(*) FROM conversations WHERE assignee_id IS NOT NULL")
            .fetch_one(&pool)
            .await?;
        assert_eq!(assigned, applied, "{sqlstate}");
    }
    Ok(())
}

/// Un collègue s'est assigné la demande pendant que l'envoi était inconnu : la macro ne la lui reprend pas.
#[tokio::test]
async fn ac_p1_t12_macro_assignment_yields_to_a_later_one() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    with_actions(&pool).await?;
    let other = "0190a8f0-0000-7000-8000-00000000000b";
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'b@example.org', 'Bilal', 'agent')",
    )
    .bind(other)
    .execute(&pool)
    .await?;
    sqlx::query("UPDATE conversations SET assignee_id = $1::uuid").bind(other).execute(&pool).await?;
    sqlx::query(
        "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, actor_id)
         SELECT id, 'Assigned', jsonb_build_object('agent_id', $1), 'agent', $1::uuid FROM conversations",
    )
    .bind(other)
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    settle(&app, &Folder::new(vec![Ok(true)]), T0 + 61 * SECOND).await?;
    assert_eq!(triage(&pool).await?, ("resolved".to_owned(), Some(other.to_owned())));
    Ok(())
}

/// Trois contrôles à 1, 5 et 15 minutes de la fin de la ligne, pas avant. Jamais trouvé : le message reste en échec,
/// la ligne reste `unknown_result`, et RIEN n'est renvoyé (ni nouvelle ligne d'outbox) : c'est un humain qui décide.
#[tokio::test]
async fn ac_p1_t9c_settle_absent_after_three_checks_stays_failed_without_resend() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    let folder = Folder::new(vec![]);
    let absent = Settled { found: 0, absent: 1, deferred: 0 };
    assert_eq!(settle(&app, &folder, T0 + 59 * SECOND).await?, Settled::default());
    assert_eq!(settle(&app, &folder, T0 + 60 * SECOND).await?, absent);
    assert_eq!(settle(&app, &folder, T0 + 299 * SECOND).await?, Settled::default());
    assert_eq!(settle(&app, &folder, T0 + 300 * SECOND).await?, absent);
    assert_eq!(settle(&app, &folder, T0 + 899 * SECOND).await?, Settled::default());
    assert_eq!(settle(&app, &folder, T0 + 900 * SECOND).await?, absent);
    assert_eq!(folder.searched().len(), 3);
    assert_eq!(state(&pool).await?, ("failed".to_owned(), Some("unknown_result".to_owned()), 3, 1));
    // Après le troisième contrôle, plus aucune recherche, même des heures plus tard.
    assert_eq!(settle(&app, &folder, T0 + 7_200 * SECOND).await?, Settled::default());
    assert_eq!(folder.searched().len(), 3);
    assert!(audit_actions(&pool).await?.is_empty());
    assert_eq!(pending_facts(&pool).await?, ("open".to_owned(), 0), "rien n'est parti à coup sûr : statut inchangé");
    Ok(())
}

/// Dossier inconnu du serveur ou serveur injoignable : jamais « absent ». Rien ne change, le contrôle n'est pas
/// consommé, et il est refait au passage suivant ; trouvé ensuite, le message passe en « envoyé ».
#[tokio::test]
async fn ac_p1_t9c_settle_folder_missing_or_network_error_changes_nothing() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    let folder = Folder::new(vec![Err(SourceError::FolderMissing), Err(SourceError::Unavailable), Ok(true)]);
    let deferred = Settled { found: 0, absent: 0, deferred: 1 };
    assert_eq!(settle(&app, &folder, T0 + 61 * SECOND).await?, deferred);
    assert_eq!(state(&pool).await?, ("failed".to_owned(), Some("unknown_result".to_owned()), 0, 1));
    assert_eq!(settle(&app, &folder, T0 + 121 * SECOND).await?, deferred);
    assert_eq!(state(&pool).await?, ("failed".to_owned(), Some("unknown_result".to_owned()), 0, 1));
    assert!(audit_actions(&pool).await?.is_empty());
    assert_eq!(settle(&app, &folder, T0 + 181 * SECOND).await?, Settled { found: 1, absent: 0, deferred: 0 });
    assert_eq!(state(&pool).await?.0, "sent");
    Ok(())
}

/// Seules les réponses en échec `unknown_result` d'une boîte dont le serveur dépose la copie (`sent_copy = server`,
/// dossier réglé) sont contrôlées : ni boîte `append`, ni dossier non réglé, ni message déjà remis en file par un
/// humain, ni autre cause d'échec, ni ligne terminée depuis plus d'un jour.
#[tokio::test]
async fn ac_p1_t9c_settle_only_unknown_results_of_server_copy_mailboxes() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    let folder = Folder::new(vec![]);
    // (aliénation, rétablissement)
    let cases = [
        ("UPDATE mailboxes SET sent_copy = 'append'", "UPDATE mailboxes SET sent_copy = 'server'"),
        ("UPDATE mailboxes SET sent_folder = NULL", "UPDATE mailboxes SET sent_folder = 'Sent'"),
        ("UPDATE mailboxes SET enabled = false", "UPDATE mailboxes SET enabled = true"),
        ("UPDATE messages SET delivery = 'queued'", "UPDATE messages SET delivery = 'failed'"),
        ("UPDATE messages SET delivery = 'sent'", "UPDATE messages SET delivery = 'failed'"),
        ("UPDATE outbox SET send_error = 'smtp_permanent:550'", "UPDATE outbox SET send_error = 'unknown_result'"),
    ];
    for (spoil, restore) in cases {
        sqlx::query(spoil).execute(&pool).await?;
        assert_eq!(settle(&app, &folder, T0 + 61 * SECOND).await?, Settled::default(), "{spoil}");
        sqlx::query(restore).execute(&pool).await?;
    }
    assert!(folder.searched().is_empty());
    // Plus d'un jour après la fin de la ligne : on renonce (le renvoi humain reste possible).
    assert_eq!(settle(&app, &folder, T0 + 86_401 * SECOND).await?, Settled::default());
    assert!(folder.searched().is_empty());
    assert_eq!(settle(&app, &folder, T0 + 61 * SECOND).await?, Settled { found: 0, absent: 1, deferred: 0 });
    Ok(())
}

/// Après un renvoi humain suivi d'un second résultat inconnu, seule la dernière ligne est contrôlée.
#[tokio::test]
async fn ac_p1_t9c_settle_checks_only_the_latest_unknown_row() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload, message_id, not_before, next_attempt_at, attempts, send_error, dead_at, created_at)
         SELECT kind, 'send_email:0190a8f0-0000-7000-8000-0000000000e1:1', payload, message_id, not_before, next_attempt_at, attempts,
                send_error, dead_at + interval '1 hour', created_at + interval '1 hour' FROM outbox",
    )
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    let folder = Folder::new(vec![Ok(true)]);
    // Seule la seconde ligne (terminée une heure plus tard) est due, une minute après sa fin.
    assert_eq!(settle(&app, &folder, T0 + 61 * SECOND).await?, Settled::default());
    assert_eq!(settle(&app, &folder, T0 + 3_661 * SECOND).await?, Settled { found: 1, absent: 0, deferred: 0 });
    assert_eq!(folder.searched().len(), 1);
    Ok(())
}

/// Renvoi humain refusé par le serveur après un résultat inconnu : la première tentative est peut-être arrivée. « Envoyés »
/// est encore consulté, et une copie trouvée le dit ; sinon l'agent récrit et le fidèle reçoit deux réponses.
#[tokio::test]
async fn ac_p1_t9c_settle_continues_after_a_refused_resend() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload, message_id, attempts, send_error, dead_at, created_at)
         SELECT kind, 'send_email:0:9', payload, message_id, 1, 'smtp_permanent:550', dead_at + interval '30 seconds',
                created_at + interval '1 minute' FROM outbox",
    )
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    let folder = Folder::new(vec![Ok(false), Ok(true)]);
    assert_eq!(settle(&app, &folder, T0 + 61 * SECOND).await?, Settled { found: 0, absent: 1, deferred: 0 });
    assert_eq!(settle(&app, &folder, T0 + 301 * SECOND).await?, Settled { found: 1, absent: 0, deferred: 0 });
    assert_eq!(pending_facts(&pool).await?, ("pending".to_owned(), 1));
    assert_eq!(audit_actions(&pool).await?, [("reply.settled_sent".to_owned(), "system".to_owned())]);
    Ok(())
}

/// Le compte de l'auteur ne se lit pas (gêne passagère) : les actions ne sont pas perdues, le passage suivant les fait.
#[tokio::test]
async fn ac_p1_t12_macro_actions_kept_when_the_account_is_unreadable() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    with_actions(&pool).await?;
    let app = app_pool(&pool).await?;
    sqlx::query("REVOKE SELECT ON agents FROM app_rw").execute(&pool).await?;
    let found = settle(&app, &Folder::new(vec![Ok(true)]), T0 + 61 * SECOND).await?;
    assert_eq!(found, Settled { found: 1, absent: 0, deferred: 0 });
    assert_eq!(triage(&pool).await?, ("pending".to_owned(), None));
    sqlx::query("GRANT SELECT ON agents TO app_rw").execute(&pool).await?;
    settle(&app, &Folder::new(vec![]), T0 + 121 * SECOND).await?;
    assert_eq!(triage(&pool).await?, ("resolved".to_owned(), Some(AGENT.to_owned())));
    Ok(())
}

/// Un collègue a retiré une étiquette pendant que l'envoi était inconnu : la macro ne la repose pas, mais pose l'autre,
/// ainsi que celle qui a été retirée avant la réponse.
#[tokio::test]
async fn ac_p1_t12_macro_tag_removed_since_stays_removed() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO tags (slug, label, color) SELECT s, '{{\"fr\":\"É\",\"ar\":\"ش\",\"en\":\"S\"}}', '#336699'
           FROM unnest(ARRAY['retiree', 'autre', 'avant']) s;
         INSERT INTO reply_actions (message_id, agent_id, tags) SELECT '{MESSAGE}', '{AGENT}', array_agg(id) FROM tags;
         INSERT INTO conversation_events (id, conversation_id, type, payload, actor_kind, actor_id)
           SELECT CASE slug WHEN 'avant' THEN '0190a8f0-0000-7000-8000-000000000001'::uuid ELSE uuidv7() END, c.id, 'Untagged',
                  jsonb_build_object('tag_id', t.id), 'agent', '{AGENT}' FROM conversations c, tags t WHERE slug <> 'autre'"
    )))
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    settle(&app, &Folder::new(vec![Ok(true)]), T0 + 61 * SECOND).await?;
    let tags: Vec<String> =
        sqlx::query_scalar("SELECT t.slug FROM conversation_tags ct JOIN tags t ON t.id = ct.tag_id ORDER BY t.slug")
            .fetch_all(&pool)
            .await?;
    assert_eq!(tags, ["autre", "avant"]);
    Ok(())
}
