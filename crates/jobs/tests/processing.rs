//! P1-T5c : traitement des emails stockés (brut → analyse → classement → fil → `commit_inbound`), de bout en bout sur
//! `MemorySource`, le vrai stockage des bruts et une base jetable. Emails synthétiques, domaines `example.*`.

mod support;

use std::path::{Path, PathBuf};

use domain::ConversationPrefix;
use domain::ids::MailboxId;
use domain::mailbox::{MailFolder, UidValidity};
use domain::timestamp::Timestamp;
use jobs::processing::{Processed, Settings, process_batch};
use jobs::reception::ingest_once;
use mail::MemorySource;
use mail::reply::{ReplyKey, ReplyKeys};
use sqlx::PgPool;
use store::ack::AutoAcks;
use store::blobs::FsBlobStore;
use store::mailboxes::MailboxConfig;

type Error = Box<dyn std::error::Error>;
type TestResult = Result<(), Error>;

fn settings(prefix: &ConversationPrefix) -> Settings<'_> {
    Settings { prefix, keys: None, acks: AutoAcks::Off, flood: Box::leak(Box::default()) }
}

/// Heure du système, comme `now()` en base : les messages comptés « dans l'heure » le sont vraiment.
fn now() -> Result<Timestamp, Error> {
    let micros = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_micros();
    Ok(Timestamp::from_unix_micros(i64::try_from(micros)?)?)
}

fn blob_dir(test: &str) -> Result<(PathBuf, FsBlobStore), Error> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("processing").join(test);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    let blobs = FsBlobStore::open(&dir)?;
    Ok((dir, blobs))
}

/// Une boîte activée, son dossier des indésirables `Junk`, et sa configuration.
async fn mailbox(pool: &PgPool) -> Result<(MailboxId, MailboxConfig), Error> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, junk_folder)
         VALUES ('support@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-support', 'Junk') RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    let id = MailboxId::parse(&id)?;
    let config = MailboxConfig {
        id,
        secret_ref: domain::mailbox::SecretName::parse("mailbox-support")?,
        send_secret: None,
        junk_folder: Some("Junk".into()),
        sent_folder: None,
        imap_host: "imap".into(),
        imap_port: 993,
        login: "support@example.org".into(),
        authserv_id: None,
        reply_domain: "example.org".into(),
        plus_addressing: false,
    };
    Ok((id, config))
}

struct Fixture {
    pool: PgPool,
    id: MailboxId,
    config: MailboxConfig,
    source: MemorySource,
    blobs: FsBlobStore,
    dir: PathBuf,
    keys: Option<ReplyKeys>,
}

impl Fixture {
    async fn new(pool: PgPool, test: &str) -> Result<Self, Error> {
        let (id, config) = mailbox(&pool).await?;
        let (dir, blobs) = blob_dir(test)?;
        let source = MemorySource::new(UidValidity::new(7).ok_or("UIDVALIDITY nulle")?);
        Ok(Self { pool, id, config, source, blobs, dir, keys: None })
    }

    /// Dépose l'email, le relève (registre `stored`), puis traite le lot.
    async fn receive(&mut self, folder: MailFolder, raw: impl Into<Vec<u8>>) -> Result<Processed, Error> {
        self.source.deliver(folder, raw.into())?;
        ingest_once(&mut self.source, &self.blobs, &self.pool, self.id, folder).await?;
        self.process().await
    }

    async fn process(&self) -> Result<Processed, Error> {
        let prefix = ConversationPrefix::parse("WS")?;
        Ok(process_batch(
            &self.pool,
            &self.blobs,
            std::slice::from_ref(&self.config),
            Settings {
                prefix: &prefix,
                keys: self.keys.as_ref(),
                acks: AutoAcks::Off,
                flood: &jobs::ack::FloodAlert::default(),
            },
            now()?,
            || false,
        )
        .await?)
    }

    /// Statut de la conversation de chaque message, dans l'ordre d'arrivée.
    async fn threads(&self) -> Result<Vec<(i64, String)>, Error> {
        Ok(sqlx::query_as(
            "SELECT c.number, c.status::text FROM messages m JOIN conversations c ON c.id = m.conversation_id
             ORDER BY m.created_at, m.id",
        )
        .fetch_all(&self.pool)
        .await?)
    }
}

fn email(from: &str, id: &str, extra: &str, body: &str) -> String {
    format!(
        "From: Nadia <{from}>\r\nTo: support@example.org\r\nSubject: Écran de la mosquée\r\nMessage-ID: <{id}>\r\n\
         Date: Fri, 04 Dec 2026 10:00:00 +0000\r\n{extra}Content-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n"
    )
}

/// Un modèle qui ne répond jamais ; il dit quand il est appelé.
struct Silent(std::sync::Arc<tokio::sync::Notify>);

impl ai::llm::LlmClient for Silent {
    async fn complete(&self, _: &ai::llm::ChatRequest) -> Result<ai::llm::ChatReply, ai::llm::LlmError> {
        self.0.notify_one();
        std::future::pending().await
    }
}

/// Le passage en cours n'est jamais interrompu.
struct Never;

impl jobs::reception::Pause for Never {
    async fn pause(&mut self, _: std::time::Duration) -> bool {
        std::future::pending().await
    }
}

/// AC-COLLAB-6 : pendant que le modèle tarde à lire une demande pour proposer une étiquette (P6-T4a), la suivante arrive et la règle la donne.
#[tokio::test]
async fn ac_p6_t4_slow_model_never_blocks_routing() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::raw_sql(
        "INSERT INTO agents (email, display_name, role) VALUES ('aisha@example.org', 'Aïsha', 'agent');
         INSERT INTO tags (slug, label, color) VALUES ('ecran', '{\"fr\":\"É\",\"ar\":\"ش\",\"en\":\"S\"}', '#336699');
         WITH r AS (INSERT INTO routing_rules (name, position) VALUES ('Tout', 1) RETURNING id)
         INSERT INTO routing_shares (rule_id, agent_id, percent) SELECT r.id, a.id, 100 FROM r, agents a;
         UPDATE service_settings SET routing_on = true, ai_on = true, ai_uses = '{tags:server}';",
    )
    .execute(&pool)
    .await?;
    let mut f = Fixture::new(pool.clone(), "slow-model").await?;
    // Sans date : un email de plus de sept jours n'est pas réparti.
    let undated = |from: &str, id: &str, text: &str| {
        email(from, id, "", text)
            .lines()
            .filter(|line| !line.starts_with("Date:"))
            .map(|line| format!("{line}\r\n"))
            .collect::<String>()
    };
    f.receive(MailFolder::Inbox, undated("nadia@example.net", "un@example.net", "Mon écran est noir.")).await?;
    let called = std::sync::Arc::new(tokio::sync::Notify::new());
    let drafter = jobs::ai_drafts::Drafter {
        pool: pool.clone(),
        profile: ai::profile::Profile::local(),
        client: Silent(std::sync::Arc::clone(&called)),
        model: "modele-essai".to_owned(),
        allowed: domain::response::AllowedLinks::default(),
        nonce: || ai::context::Nonce::draw(&mut web::secret_rng()),
        recheck: std::time::Duration::from_millis(5),
        service: None,
    };
    let clock = testkit::FakeClock::new(now()?);
    let mut pause = Never;
    let arrival = async {
        called.notified().await;
        f.receive(MailFolder::Inbox, undated("karim@example.net", "deux@example.net", "Je voudrais aider.")).await
    };
    tokio::select! {
        () = jobs::ai_drafts::run(&drafter, &clock, &mut pause) => return Err("le modèle a répondu".into()),
        done = tokio::time::timeout(std::time::Duration::from_secs(60), arrival) => done??,
    };
    let given: (i64, i64) =
        sqlx::query_as("SELECT count(*), count(assignee_id) FROM conversations").fetch_one(&pool).await?;
    assert_eq!(given, (2, 2));
    let reading: i64 =
        sqlx::query_scalar("SELECT count(*) FROM ai_tags WHERE finished_at IS NULL").fetch_one(&pool).await?;
    assert_eq!(reading, 1, "le modèle lisait encore");
    Ok(())
}

/// EMAIL §2 étape 3 : un email que l'analyse refuse (MIME trop profond) est inscrit `refused`, sans message.
#[tokio::test]
async fn ac_p1_t5_refused_email_recorded() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "refused").await?;
    let mut raw = "From: x@example.net\r\nMessage-ID: <deep@example.net>\r\n".to_owned();
    for depth in 0..30 {
        raw.push_str(&format!("Content-Type: multipart/mixed; boundary=\"b{depth}\"\r\n\r\n--b{depth}\r\n"));
    }
    raw.push_str("Content-Type: text/plain\r\n\r\nfond\r\n");
    let done = f.receive(MailFolder::Inbox, raw).await?;
    assert_eq!(done, Processed { refused: 1, ..Processed::default() });
    let outcome: (String, Option<String>) =
        sqlx::query_as("SELECT outcome, refuse_reason FROM inbound_outcomes").fetch_one(&f.pool).await?;
    assert_eq!(outcome, ("refused".to_owned(), Some("mime_too_deep".to_owned())));
    assert!(f.threads().await?.is_empty());
    // Rien n'est retraité ensuite.
    assert_eq!(f.process().await?, Processed::default());
    Ok(())
}

/// Audit du 9 déc. 2026 (G1) : le décompte de boucle ne mêle pas les emails authentifiés (DMARC `pass` pour le domaine
/// du `From`) et les autres. Des emails usurpés au nom d'un expéditeur ne font pas classer « boucle » ses vrais emails.
#[tokio::test]
async fn ac_p1_t5_loop_rate_counts_same_alignment_only() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "loop-spoof").await?;
    let max = domain::limits::LOOP_MAX_PER_SENDER_PER_HOUR;
    for n in 0..max {
        f.receive(MailFolder::Inbox, email("Imam@Example.net", &format!("faux-{n}@example.net"), "", "faux")).await?;
    }
    let mut conn = f.pool.acquire().await?;
    let later = Timestamp::from_unix_micros(now()?.as_unix_micros() + 60_000_000)?;
    assert_eq!(store::ingest::recent_from_sender(&mut conn, "imam@example.net", false, later).await?, max);
    assert_eq!(store::ingest::recent_from_sender(&mut conn, "imam@example.net", true, later).await?, 0);
    // Trois emails authentifiés, un `pass` pour un autre domaine (ne prouve rien) : seuls les trois comptent.
    sqlx::query(
        "UPDATE email_meta SET auth_results = '{\"dmarc\": \"pass\", \"dmarc_from\": \"example.net\"}'
         WHERE rfc_message_id IN ('faux-0@example.net', 'faux-1@example.net', 'faux-2@example.net')",
    )
    .execute(&f.pool)
    .await?;
    sqlx::query(
        "UPDATE email_meta SET auth_results = '{\"dmarc\": \"pass\", \"dmarc_from\": \"example.com\"}'
         WHERE rfc_message_id = 'faux-3@example.net'",
    )
    .execute(&f.pool)
    .await?;
    assert_eq!(store::ingest::recent_from_sender(&mut conn, "IMAM@example.net", true, later).await?, 3);
    assert_eq!(store::ingest::recent_from_sender(&mut conn, "imam@example.net", false, later).await?, max - 3);
    Ok(())
}

/// F-MAIL-IN-5 : au-delà de `LOOP_MAX_PER_SENDER_PER_HOUR` emails du même expéditeur en une heure, les suivants sont
/// une boucle, comptée sur les messages déjà reçus.
#[tokio::test]
async fn ac_p1_t5_loop_rate_counted() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "loop").await?;
    let max = domain::limits::LOOP_MAX_PER_SENDER_PER_HOUR;
    for n in 0..=max {
        f.receive(MailFolder::Inbox, email("robot@example.net", &format!("{n}@example.net"), "", "encore")).await?;
    }
    let categories: Vec<String> = sqlx::query_scalar(
        "SELECT e.category FROM email_meta e JOIN messages m ON m.id = e.message_id_pk ORDER BY m.created_at, m.id",
    )
    .fetch_all(&f.pool)
    .await?;
    let expected: Vec<&str> = (0..=max).map(|n| if n < max { "human" } else { "loop" }).collect();
    assert_eq!(categories, expected);
    Ok(())
}

/// P1-T4 : une réponse du contact retrouvée dans les indésirables entre dans sa conversation, marquée `from_junk`,
/// sans la passer en spam (le spam système ne vaut que pour une nouvelle conversation).
#[tokio::test]
async fn ac_p1_t5_junk_reply_enters_conversation_without_spam() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "junk-reply").await?;
    f.receive(MailFolder::Inbox, email("nadia@example.net", "a@example.net", "", "L'écran est éteint.")).await?;
    let reply = email("nadia@example.net", "b@example.net", "In-Reply-To: <a@example.net>\r\n", "Toujours éteint.");
    assert_eq!(f.receive(MailFolder::Junk, reply).await?.ingested, 1);
    let threads = f.threads().await?;
    assert_eq!(threads.len(), 2);
    assert!(threads.iter().all(|t| *t == (1000, "open".to_owned())), "{threads:?}");
    let junk: Vec<bool> = sqlx::query_scalar(
        "SELECT e.from_junk FROM email_meta e JOIN messages m ON m.id = e.message_id_pk ORDER BY m.created_at, m.id",
    )
    .fetch_all(&f.pool)
    .await?;
    assert_eq!(junk, [false, true]);
    // Un nouvel email venu des indésirables, lui, ouvre une conversation en spam.
    f.receive(MailFolder::Junk, email("promo@example.com", "c@example.com", "", "Gagnez !")).await?;
    assert_eq!(f.threads().await?.last(), Some(&(1001, "spam".to_owned())));
    Ok(())
}

/// Audit du 22 déc. 2026 (T12) : un email de la boîte de réception qu'un serveur a marqué `X-Spam-*` ouvre une demande
/// ordinaire, et rouvre la sienne s'il y répond : on ne sait pas quel serveur l'a marqué.
#[tokio::test]
async fn ac_p1_t5_spam_header_in_inbox_stays_an_ordinary_request() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "spam-header").await?;
    f.receive(MailFolder::Inbox, email("nadia@example.net", "a@example.net", "X-Spam-Flag: YES\r\n", "Question"))
        .await?;
    assert_eq!(f.threads().await?, [(1000, "open".to_owned())]);
    sqlx::query("UPDATE conversations SET status = 'pending'").execute(&f.pool).await?;
    let marked = "In-Reply-To: <a@example.net>\r\nX-Spam-Status: Yes, score=9.1\r\n";
    f.receive(MailFolder::Inbox, email("nadia@example.net", "b@example.net", marked, "Toujours éteint.")).await?;
    assert_eq!(f.threads().await?, vec![(1000, "open".to_owned()); 2]);
    Ok(())
}

/// AC-MAIL-IN-3 de bout en bout : une auto-réponse (RFC 3834) du contact rejoint sa conversation en attente sans la
/// rouvrir.
#[tokio::test]
async fn ac_p1_t5_autoreply_on_pending_end_to_end() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "autoreply").await?;
    f.receive(MailFolder::Inbox, email("nadia@example.net", "a@example.net", "", "Question")).await?;
    sqlx::query("UPDATE conversations SET status = 'pending'").execute(&f.pool).await?;
    let auto = email(
        "nadia@example.net",
        "auto@example.net",
        "In-Reply-To: <a@example.net>\r\nAuto-Submitted: auto-replied\r\n",
        "Je suis absente jusqu'au 10.",
    );
    assert_eq!(f.receive(MailFolder::Inbox, auto).await?.ingested, 1);
    assert_eq!(f.threads().await?, [(1000, "pending".to_owned()), (1000, "pending".to_owned())]);
    Ok(())
}

/// Un brut illisible (ici disparu du stockage) : `PROCESS_MAX_ATTEMPTS` essais, puis `failed` ; le lot continue.
#[tokio::test]
async fn ac_p1_t5_failed_after_attempts() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "failed").await?;
    f.source.deliver(MailFolder::Inbox, email("a@example.net", "1@example.net", "", "perdu").into_bytes())?;
    ingest_once(&mut f.source, &f.blobs, &f.pool, f.id, MailFolder::Inbox).await?;
    std::fs::remove_dir_all(&f.dir)?;
    std::fs::create_dir_all(&f.dir)?;
    std::fs::set_permissions(&f.dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    assert_eq!(f.process().await?, Processed { failed: 1, ..Processed::default() });
    let outcome: String = sqlx::query_scalar("SELECT outcome FROM inbound_outcomes").fetch_one(&f.pool).await?;
    assert_eq!(outcome, "failed");
    assert_eq!(f.process().await?, Processed::default(), "un échec n'est pas retraité");
    Ok(())
}

/// Stockage dont les premières copies paniquent : le défaut imprévu d'une bibliothèque au milieu du traitement d'un email
/// (`process_one` copie le stockage avant chaque lecture).
struct PoisonedBlobs {
    inner: FsBlobStore,
    panics_left: std::sync::Arc<std::sync::atomic::AtomicU32>,
}

impl Clone for PoisonedBlobs {
    fn clone(&self) -> Self {
        use std::sync::atomic::Ordering::SeqCst;
        if self.panics_left.try_update(SeqCst, SeqCst, |left| left.checked_sub(1)).is_ok() {
            std::panic::resume_unwind(Box::new("panique d'essai"));
        }
        Self { inner: self.inner.clone(), panics_left: self.panics_left.clone() }
    }
}

impl domain::ports::BlobStore for PoisonedBlobs {
    fn put(&self, raw: &[u8]) -> Result<domain::ports::RawSha256, domain::ports::BlobError> {
        self.inner.put(raw)
    }
    fn get(&self, key: domain::ports::RawSha256) -> Result<Option<Vec<u8>>, domain::ports::BlobError> {
        self.inner.get(key)
    }
    fn delete(&self, key: domain::ports::RawSha256) -> Result<(), domain::ports::BlobError> {
        self.inner.delete(key)
    }
}

/// P1-T18 : un email dont le traitement panique à chaque essai finit en `failed` après `PROCESS_MAX_ATTEMPTS` essais,
/// et l'email suivant du lot est traité. Avant, la panique tuait la tâche et le même email bloquait la file à jamais.
#[tokio::test]
async fn ac_p1_t18_poison_email_fails_without_blocking_the_next() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "poison").await?;
    f.source.deliver(MailFolder::Inbox, email("a@example.net", "1@example.net", "", "poison").into_bytes())?;
    f.source.deliver(MailFolder::Inbox, email("b@example.net", "2@example.net", "", "sain").into_bytes())?;
    ingest_once(&mut f.source, &f.blobs, &f.pool, f.id, MailFolder::Inbox).await?;
    let attempts = domain::limits::PROCESS_MAX_ATTEMPTS;
    let poisoned = PoisonedBlobs {
        inner: f.blobs.clone(),
        panics_left: std::sync::Arc::new(std::sync::atomic::AtomicU32::new(attempts)),
    };
    let prefix = ConversationPrefix::parse("WS")?;
    let done =
        process_batch(&f.pool, &poisoned, std::slice::from_ref(&f.config), settings(&prefix), now()?, || false).await?;
    assert_eq!(done, Processed { failed: 1, ingested: 1, ..Processed::default() });
    let outcomes: Vec<String> =
        sqlx::query_scalar("SELECT outcome FROM inbound_outcomes ORDER BY outcome").fetch_all(&f.pool).await?;
    assert_eq!(outcomes, ["failed", "ingested"]);
    Ok(())
}

/// Stockage qui note, à chaque lecture d'un brut, les débuts de traitement déjà inscrits en base, et qui peut être en panne.
#[derive(Clone)]
struct WatchedBlobs {
    inner: FsBlobStore,
    pool: PgPool,
    runtime: tokio::runtime::Handle,
    seen: std::sync::Arc<std::sync::Mutex<Vec<Vec<i16>>>>,
    down: bool,
}

impl WatchedBlobs {
    fn new(f: &Fixture, down: bool) -> Self {
        let runtime = tokio::runtime::Handle::current();
        Self { inner: f.blobs.clone(), pool: f.pool.clone(), runtime, seen: Default::default(), down }
    }

    fn seen(&self) -> Result<Vec<Vec<i16>>, Error> {
        Ok(self.seen.lock().map_err(|_| "verrou du témoin")?.clone())
    }
}

impl domain::ports::BlobStore for WatchedBlobs {
    fn put(&self, raw: &[u8]) -> Result<domain::ports::RawSha256, domain::ports::BlobError> {
        self.inner.put(raw)
    }
    fn get(&self, key: domain::ports::RawSha256) -> Result<Option<Vec<u8>>, domain::ports::BlobError> {
        // Lecture bloquante, hors de la boucle asynchrone (`spawn_blocking`) : on peut y attendre une requête.
        let starts = self.runtime.block_on(starts(&self.pool)).map_err(|_| domain::ports::BlobError::Unavailable)?;
        self.seen.lock().map_err(|_| domain::ports::BlobError::Unavailable)?.push(starts);
        if self.down { Err(domain::ports::BlobError::Unavailable) } else { self.inner.get(key) }
    }
    fn delete(&self, key: domain::ports::RawSha256) -> Result<(), domain::ports::BlobError> {
        self.inner.delete(key)
    }
}

/// Débuts de traitement inscrits, dans l'ordre d'arrivée des emails.
async fn starts(pool: &PgPool) -> Result<Vec<i16>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT s.starts FROM inbound_starts s JOIN inbound_emails e ON e.id = s.inbound_id ORDER BY e.uid",
    )
    .fetch_all(pool)
    .await
}

/// Inscrit `count` débuts sans retour pour l'email d'UID `uid` : ce que laisse un processus tué `count` fois en le traitant.
async fn killed_while_processing(pool: &PgPool, uid: i64, count: u32) -> TestResult {
    sqlx::query("INSERT INTO inbound_starts (inbound_id, starts) SELECT id, $2 FROM inbound_emails WHERE uid = $1")
        .bind(uid)
        .bind(i16::try_from(count)?)
        .execute(pool)
        .await?;
    Ok(())
}

/// Deux emails relevés, pas encore traités.
async fn two_stored(pool: PgPool, test: &str) -> Result<Fixture, Error> {
    let mut f = Fixture::new(pool, test).await?;
    f.source.deliver(MailFolder::Inbox, email("a@example.net", "1@example.net", "", "premier").into_bytes())?;
    f.source.deliver(MailFolder::Inbox, email("b@example.net", "2@example.net", "", "second").into_bytes())?;
    ingest_once(&mut f.source, &f.blobs, &f.pool, f.id, MailFolder::Inbox).await?;
    Ok(f)
}

async fn process_with(f: &Fixture, blobs: &WatchedBlobs) -> Result<Processed, jobs::processing::ProcessError> {
    let prefix = ConversationPrefix::parse("WS").map_err(|_| jobs::processing::ProcessError::BlobMissing)?;
    let now = now().map_err(|_| jobs::processing::ProcessError::BlobMissing)?;
    process_batch(&f.pool, blobs, std::slice::from_ref(&f.config), settings(&prefix), now, || false).await
}

/// P1-T18c : le début du traitement d'un email est inscrit en base AVANT que son brut soit lu. Si le processus est tué
/// pendant le traitement (mémoire épuisée), la trace reste : `unless_panic` ne voit pas cette mort-là.
#[tokio::test]
async fn ac_p1_t18_start_is_recorded_before_the_email_is_read() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = two_stored(pool, "start-first").await?;
    let blobs = WatchedBlobs::new(&f, false);
    assert_eq!(process_with(&f, &blobs).await?, Processed { ingested: 2, ..Processed::default() });
    assert_eq!(blobs.seen()?, [vec![1], vec![0, 1]], "début inscrit avant la lecture du brut, effacé au retour");
    assert_eq!(starts(&f.pool).await?, [0, 0], "tout est revenu : plus aucun début compté");
    Ok(())
}

/// P1-T18c : un email dont le traitement a commencé `PROCESS_MAX_STARTS` fois sans jamais revenir finit en `failed`
/// sans que son brut soit relu (c'est sa lecture qui tue), et l'email suivant est traité. Avant, il était repris à
/// chaque redémarrage, sans fin, et bloquait toute la file.
#[tokio::test]
async fn ac_p1_t18_email_that_kills_the_process_fails_unread() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = two_stored(pool, "killer").await?;
    killed_while_processing(&f.pool, 1, domain::limits::PROCESS_MAX_STARTS).await?;
    let blobs = WatchedBlobs::new(&f, false);
    assert_eq!(process_with(&f, &blobs).await?, Processed { failed: 1, ingested: 1, ..Processed::default() });
    assert_eq!(blobs.seen()?.len(), 1, "seul le brut du second email est lu");
    let outcomes: Vec<(i64, String)> = sqlx::query_as(
        "SELECT e.uid, o.outcome FROM inbound_outcomes o JOIN inbound_emails e ON e.id = o.inbound_id ORDER BY e.uid",
    )
    .fetch_all(&f.pool)
    .await?;
    assert_eq!(outcomes, [(1, "failed".to_owned()), (2, "ingested".to_owned())]);
    assert_eq!(process_with(&f, &blobs).await?, Processed::default(), "un échec n'est pas retraité");
    let unread: bool =
        sqlx::query_scalar("SELECT sender_sha256 IS NULL FROM inbound_outcomes WHERE outcome = 'failed'")
            .fetch_one(&f.pool)
            .await?;
    assert!(unread, "l'adresse de l'expéditeur n'a pas été lue non plus");
    // Rejouer (OPERATIONS §3) : sans remise à zéro des débuts, l'email retombe en échec aussitôt, toujours sans être relu.
    sqlx::query("DELETE FROM inbound_outcomes WHERE outcome = 'failed'").execute(&f.pool).await?;
    assert_eq!(process_with(&f, &blobs).await?, Processed { failed: 1, ..Processed::default() });
    assert_eq!(blobs.seen()?.len(), 1);
    // Avec les deux suppressions de la procédure, il est traité.
    sqlx::query("DELETE FROM inbound_outcomes WHERE outcome = 'failed'").execute(&f.pool).await?;
    sqlx::query("DELETE FROM inbound_starts WHERE starts > 0").execute(&f.pool).await?;
    assert_eq!(process_with(&f, &blobs).await?, Processed { ingested: 1, ..Processed::default() });
    Ok(())
}

/// P1-T18c : un email en échec ordinaire (brut disparu) est revenu de chaque essai : aucun début ne reste compté, et il
/// peut être rejoué autant de fois qu'il faut sans jamais être pris pour un email qui tue le processus.
#[tokio::test]
async fn ac_p1_t18_ordinary_failure_leaves_no_start() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "ordinary").await?;
    f.source.deliver(MailFolder::Inbox, email("a@example.net", "1@example.net", "", "perdu").into_bytes())?;
    ingest_once(&mut f.source, &f.blobs, &f.pool, f.id, MailFolder::Inbox).await?;
    std::fs::remove_dir_all(&f.dir)?;
    std::fs::create_dir_all(&f.dir)?;
    std::fs::set_permissions(&f.dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    for _ in 0..domain::limits::PROCESS_MAX_STARTS + 2 {
        assert_eq!(f.process().await?, Processed { failed: 1, ..Processed::default() });
        assert_eq!(starts(&f.pool).await?, [0]);
        sqlx::query("DELETE FROM inbound_outcomes").execute(&f.pool).await?;
    }
    Ok(())
}

/// P1-T18c : juste sous le plafond, l'email a encore droit à un essai (un redémarrage pendant un traitement, cela arrive).
#[tokio::test]
async fn ac_p1_t18_email_below_the_start_limit_is_still_processed() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = two_stored(pool, "below").await?;
    killed_while_processing(&f.pool, 1, domain::limits::PROCESS_MAX_STARTS - 1).await?;
    let blobs = WatchedBlobs::new(&f, false);
    assert_eq!(process_with(&f, &blobs).await?, Processed { ingested: 2, ..Processed::default() });
    Ok(())
}

/// P1-T18c : une panne du stockage arrête le lot, mais le traitement est revenu : ce début ne compte pas. Sinon trois
/// pannes de disque suffiraient à mettre en échec un email sain.
#[tokio::test]
async fn ac_p1_t18_outage_does_not_count_a_start() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = two_stored(pool, "outage").await?;
    let blobs = WatchedBlobs::new(&f, true);
    for _ in 0..domain::limits::PROCESS_MAX_STARTS + 1 {
        assert!(process_with(&f, &blobs).await.is_err(), "la panne arrête le lot");
        assert_eq!(starts(&f.pool).await?, [0]);
    }
    let blobs = WatchedBlobs::new(&f, false);
    assert_eq!(process_with(&f, &blobs).await?, Processed { ingested: 2, ..Processed::default() });
    Ok(())
}

/// Audit du 9 déc. 2026 (M1, M9) : un email dont le traitement attend un verrou tenu ailleurs n'est ni mis en échec ni
/// bloquant. L'attente est bornée par le délai de la base, l'email reste en attente sans essai compté, le suivant est
/// traité, et il passe dès que le verrou tombe. Pool des tâches de fond, rôle de l'application.
#[tokio::test]
async fn ac_p1_t5_locked_email_deferred_not_failed() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let options = pool.connect_options().as_ref().clone().options([("role", "app_rw")]);
    let jobs = store::setup::jobs_pool_options().connect_lazy_with(options);
    let mut f = Fixture::new(pool.clone(), "deferred").await?;
    f.source.deliver(MailFolder::Inbox, email("a@example.net", "1@example.net", "", "premier").into_bytes())?;
    f.source.deliver(MailFolder::Inbox, email("b@example.net", "2@example.net", "", "second").into_bytes())?;
    ingest_once(&mut f.source, &f.blobs, &f.pool, f.id, MailFolder::Inbox).await?;
    // Une autre session tient le verrou du contact du premier email (celui que prend `store::ingest`).
    let mut holder = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('a@example.net', 0))").execute(&mut *holder).await?;
    f.pool = jobs;
    assert_eq!(f.process().await?, Processed { ingested: 1, deferred: 1, ..Processed::default() });
    let outcomes: i64 =
        sqlx::query_scalar("SELECT count(*) FROM inbound_outcomes WHERE outcome = 'failed'").fetch_one(&pool).await?;
    assert_eq!(outcomes, 0, "aucun échec définitif pour un verrou");
    assert_eq!(starts(&pool).await?, [0, 0], "P1-T18c : revenu sans issue, le début du premier email ne compte pas");
    holder.rollback().await?;
    assert_eq!(f.process().await?, Processed { ingested: 1, ..Processed::default() }, "traité dès le verrou tombé");
    Ok(())
}

/// Audit du 22 déc. 2026 (T3) : l'arrêt demandé pendant un email finit cet email, sans commencer le suivant (dont le
/// début serait compté si le processus était coupé) ; le reste du lot est traité au redémarrage.
#[tokio::test]
async fn ac_p1_t18_stop_ends_the_processing_batch_between_two_emails() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = two_stored(pool, "arret").await?;
    let blobs = WatchedBlobs::new(&f, false);
    let (clock, prefix) = (testkit::FakeClock::new(now()?), ConversationPrefix::parse("WS")?);
    let mut pause = StopOnceRead(blobs.clone());
    jobs::processing::run(&f.pool, &blobs, || settings(&prefix), &clock, &mut pause).await;
    assert_eq!(blobs.seen()?.len(), 1, "le second email n'a pas été commencé");
    assert_eq!(f.threads().await?.len(), 1);
    assert_eq!(process_with(&f, &blobs).await?, Processed { ingested: 1, ..Processed::default() });
    Ok(())
}

/// Pause simulée : l'arrêt est demandé dès que le premier brut est lu.
struct StopOnceRead(WatchedBlobs);

impl jobs::reception::Pause for StopOnceRead {
    fn pause(&mut self, _: std::time::Duration) -> impl Future<Output = bool> + Send {
        std::future::ready(false)
    }
    fn stopping(&self) -> bool {
        self.0.seen().is_ok_and(|seen| !seen.is_empty())
    }
}

/// Pause simulée : note les délais demandés et demande l'arrêt à la première pause.
struct StopAtFirst(Vec<std::time::Duration>);

impl jobs::reception::Pause for StopAtFirst {
    fn pause(&mut self, delay: std::time::Duration) -> impl Future<Output = bool> + Send {
        self.0.push(delay);
        std::future::ready(false)
    }
}

/// La boucle traite ce qui attend, puis s'arrête dès que l'arrêt est demandé, après la pause d'un lot non plein.
#[tokio::test]
async fn ac_p1_t5_worker_runs_until_stop() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "run").await?;
    f.source.deliver(MailFolder::Inbox, email("nadia@example.net", "a@example.net", "", "Bonjour").into_bytes())?;
    ingest_once(&mut f.source, &f.blobs, &f.pool, f.id, MailFolder::Inbox).await?;
    let mut pause = StopAtFirst(Vec::new());
    let clock = testkit::FakeClock::new(now()?);
    let prefix = ConversationPrefix::parse("WS")?;
    jobs::processing::run(&f.pool, &f.blobs, || settings(&prefix), &clock, &mut pause).await;
    assert_eq!(pause.0, [domain::limits::PROCESS_POLL_INTERVAL]);
    assert_eq!(f.threads().await?, [(1000, "open".to_owned())]);
    Ok(())
}

/// P2-T19 : le passage qui traite un email écrit sa ligne, avec le nombre d'emails sortis de la file.
#[tokio::test]
async fn ac_p2_t19_processing_pass_writes_its_line() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "ligne").await?;
    f.source.deliver(MailFolder::Inbox, email("nadia@example.net", "a@example.net", "", "Bonjour").into_bytes())?;
    ingest_once(&mut f.source, &f.blobs, &f.pool, f.id, MailFolder::Inbox).await?;
    let clock = testkit::FakeClock::new(now()?);
    let (capture, _guard) = support::Capture::install();
    let mut pause = StopAtFirst(Vec::new());
    let prefix = ConversationPrefix::parse("WS")?;
    jobs::processing::run(&f.pool, &f.blobs, || settings(&prefix), &clock, &mut pause).await;
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 1, "traitement")]);
    Ok(())
}

/// P1-T6b : à la réception, le texte nouveau (citation retirée) et le HTML nettoyé sont gardés ; jamais le HTML brut.
#[tokio::test]
async fn ac_p1_t6_ingest_stores_new_text_and_clean_html() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "html").await?;
    let raw = "From: Nadia <nadia@example.net>\r\nTo: support@example.org\r\nSubject: Ecran\r\nMessage-ID: <h@example.net>\r\n\
               MIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=\"b\"\r\n\r\n\
               --b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nMerci, c'est réglé.\r\n\r\n\
               Le lun. 4 déc. 2026 à 10:12, Support <support@example.org> a écrit :\r\n> Bonjour\r\n\
               --b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
               <p onclick=\"x()\">Merci</p><script>alert(1)</script><img src=\"https://track.example/p.gif\">\r\n--b--\r\n";
    assert_eq!(f.receive(MailFolder::Inbox, raw.to_owned()).await?.ingested, 1);
    let (new_text, html): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT body_new_text, body_html_clean FROM messages").fetch_one(&f.pool).await?;
    assert_eq!(new_text.as_deref(), Some("Merci, c'est réglé."));
    assert_eq!(html.as_deref(), Some("<p>Merci</p><img>"));
    Ok(())
}

fn html_only(id: &str, html: &str) -> String {
    format!(
        "From: Nadia <nadia@example.net>\r\nTo: support@example.org\r\nSubject: Ecran\r\nMessage-ID: <{id}@example.net>\r\n\
         MIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{html}\r\n"
    )
}

/// Audit du 22 déc. 2026 (E10, T5) : le texte d'un email en HTML seul est gardé, tiré du HTML nettoyé. Il se retrouve
/// donc par ses mots, s'affiche en extrait et se cite ; le message cité n'est pas pris pour du texte nouveau.
#[tokio::test]
async fn ac_p1_t6_html_only_email_keeps_its_text() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "html-seul").await?;
    let raw = html_only(
        "seul",
        "<style>p{color:red}</style><p>L'écran de la <b>salle</b> reste noir.</p><script>alert(1)</script>\
         <p>Merci &amp; salam</p><div>Le lun. 4 déc. 2026 à 10:12, Support a écrit :</div>\
         <blockquote><p>Bonjour,</p><p>quel écran ?</p></blockquote>",
    );
    assert_eq!(f.receive(MailFolder::Inbox, raw).await?.ingested, 1);
    let (body, new_text): (String, Option<String>) =
        sqlx::query_as("SELECT body_text, body_new_text FROM messages").fetch_one(&f.pool).await?;
    assert_eq!(new_text.as_deref(), Some("L'écran de la salle reste noir.\nMerci & salam"), "{body:?}");
    assert!(body.contains("> quel écran ?") && !body.contains("alert") && !body.contains("color"), "{body:?}");
    let words = domain::search::SearchText::parse("écran de la salle")?.ok_or("recherche vide")?;
    let query = domain::search::Query::parse(&words).map_err(|_| "recherche refusée")?;
    let found = store::search::find(&mut *f.pool.acquire().await?, &query, None).await?;
    let previews: Vec<_> = found.rows.iter().map(|r| r.preview.as_deref()).collect();
    assert_eq!(previews, [Some("L'écran de la salle reste noir.\nMerci & salam")]);
    let number = domain::ConversationNumber::new(u64::try_from(found.rows[0].number)?)?;
    let mut conn = f.pool.acquire().await?;
    let page = store::inbox::conversation(&mut conn, number, None).await?.ok_or("demande absente")?;
    let id = domain::ConversationId::parse(&page.head.id)?;
    let preview = store::send::preview_context(&mut conn, &id).await?.ok_or("demande absente")?;
    assert_eq!(preview.quoted.as_deref(), Some("L'écran de la salle reste noir.\nMerci & salam"));
    Ok(())
}

/// Un HTML refusé par les bornes du nettoyage garde son texte, sans balise ni script ; une partie texte blanche est
/// remplacée, une partie texte écrite ne l'est pas.
#[tokio::test]
async fn ac_p1_t6_html_text_of_refused_html_and_blank_text() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "html-bornes").await?;
    let hostile = format!(
        "<script>alert(1)</script><p>Salam, l'écran est noir</p>{}",
        "<br>".repeat(domain::limits::EMAIL_HTML_MAX_TAGS + 1)
    );
    let parts = |id: &str, text: &str| {
        format!(
            "From: Nadia <nadia@example.net>\r\nTo: support@example.org\r\nSubject: S\r\nMessage-ID: <{id}@example.net>\r\n\
             MIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=\"b\"\r\n\r\n\
             --b\r\nContent-Type: text/plain\r\n\r\n{text}\r\n--b\r\nContent-Type: text/html\r\n\r\n<p>du HTML</p>\r\n--b--\r\n"
        )
    };
    // Trop long, et non trop de balises : même chemin.
    let long = format!("<p>Trop long</p><p>{}</p>", " ".repeat(domain::limits::EMAIL_HTML_MAX_KIB * 1024));
    for raw in
        [html_only("hostile", &hostile), html_only("long", &long), parts("blanc", "  "), parts("texte", "du texte")]
    {
        assert_eq!(f.receive(MailFolder::Inbox, raw).await?.ingested, 1);
    }
    let bodies: Vec<(String,)> =
        sqlx::query_as("SELECT trim(body_text, E' \\r\\n') FROM messages ORDER BY id").fetch_all(&f.pool).await?;
    assert_eq!(
        bodies.iter().map(|b| b.0.as_str()).collect::<Vec<_>>(),
        ["Salam, l'écran est noir", "Trop long", "du HTML", "du texte"]
    );
    Ok(())
}

/// Une boîte désactivée qui garde plus d'un lot d'emails en attente, plus anciens, ne bloque pas les boîtes actives.
#[tokio::test]
async fn ac_p1_t5_disabled_mailbox_never_blocks_others() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "disabled").await?;
    sqlx::query(
        "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
                    VALUES ('ancienne@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-ancienne', false)
                    RETURNING id)
         INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes, received_at)
         SELECT b.id, 'inbox', 1, n, 'stored', sha256(int4send(n)), 100, now() - interval '1 day' + n * interval '1 second'
         FROM b, generate_series(1, $1) AS n",
    )
    .bind(i32::from(domain::limits::PROCESS_BATCH_MAX) + 10)
    .execute(&f.pool)
    .await?;
    let done = f.receive(MailFolder::Inbox, email("nadia@example.net", "a@example.net", "", "Bonjour")).await?;
    assert_eq!(done, Processed { ingested: 1, ..Processed::default() });
    Ok(())
}

const KEY: &str = "0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f";
const OTHER_KEY: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";

/// Un email d'une autre adresse, sans `In-Reply-To` ni `[WS-n]`, envoyé à `to`.
fn to_address(from: &str, id: &str, to: &str) -> String {
    format!(
        "From: <{from}>\r\nTo: {to}\r\nSubject: Re: ma question\r\nMessage-ID: <{id}>\r\n\
         Date: Fri, 04 Dec 2026 11:00:00 +0000\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nSuite\r\n"
    )
}

/// L'adresse de réponse signée de la première conversation, avec la clé `key`.
async fn signed_address(f: &Fixture, key: &str) -> Result<String, Error> {
    let id: String =
        sqlx::query_scalar("SELECT id::text FROM conversations ORDER BY number LIMIT 1").fetch_one(&f.pool).await?;
    let tag = domain::reply_token::format_reply_tag(
        &domain::ConversationId::parse(&id)?,
        &ReplyKey::from_hex(key.as_bytes(), "k")?,
    );
    Ok(format!("support+{tag}@example.org"))
}

/// P1-T5c2 : une réponse à l'adresse signée, même d'une autre adresse, entre dans la conversation (marquée
/// `sender_mismatch`) ; un MAC faux est seulement compté et l'email ouvre une nouvelle conversation.
#[tokio::test]
async fn ac_p1_t5_signed_reply_attaches_end_to_end() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "signed").await?;
    f.config.plus_addressing = true;
    f.keys = Some(ReplyKeys::new(ReplyKey::from_hex(KEY.as_bytes(), "reply_key")?, None));
    f.receive(MailFolder::Inbox, email("nadia@example.net", "a@example.net", "", "Bonjour")).await?;
    let signed = signed_address(&f, KEY).await?;
    let done = f.receive(MailFolder::Inbox, to_address("autre@example.net", "b@example.net", &signed)).await?;
    assert_eq!(done, Processed { ingested: 1, ..Processed::default() });
    let forged = signed_address(&f, OTHER_KEY).await?;
    let done = f.receive(MailFolder::Inbox, to_address("autre@example.net", "c@example.net", &forged)).await?;
    assert_eq!(done, Processed { ingested: 1, invalid_tokens: 1, ..Processed::default() });
    let numbers: Vec<i64> = f.threads().await?.into_iter().map(|(n, _)| n).collect();
    assert_eq!(numbers, [1000, 1000, 1001]);
    let mismatch: Vec<bool> = sqlx::query_scalar(
        "SELECT e.sender_mismatch FROM email_meta e JOIN messages m ON m.id = e.message_id_pk ORDER BY m.created_at, m.id",
    )
    .fetch_all(&f.pool)
    .await?;
    assert_eq!(mismatch, [false, true, false]);
    Ok(())
}

/// Audit du 7 déc. (S1) : une réponse rattachée par `In-Reply-To` sans DMARC prouvé est marquée `attached_unverified` ;
/// une réponse à l'adresse signée, un premier message et une nouvelle conversation ne le sont pas.
#[tokio::test]
async fn ac_p1_t5_unverified_attach_recorded() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "unverified").await?;
    f.config.plus_addressing = true;
    f.keys = Some(ReplyKeys::new(ReplyKey::from_hex(KEY.as_bytes(), "reply_key")?, None));
    f.receive(MailFolder::Inbox, email("nadia@example.net", "a@example.net", "", "Bonjour")).await?;
    let by_header = email("nadia@example.net", "b@example.net", "In-Reply-To: <a@example.net>\r\n", "Suite");
    f.receive(MailFolder::Inbox, by_header).await?;
    let signed = signed_address(&f, KEY).await?;
    f.receive(MailFolder::Inbox, to_address("nadia@example.net", "c@example.net", &signed)).await?;
    let flags: Vec<bool> = sqlx::query_scalar(
        "SELECT e.attached_unverified FROM email_meta e JOIN messages m ON m.id = e.message_id_pk ORDER BY m.created_at, m.id",
    )
    .fetch_all(&f.pool)
    .await?;
    assert_eq!(flags, [false, true, false]);
    Ok(())
}

/// Sans `plus_addressing` sur la boîte, ou sans clé, l'adresse signée n'est pas lue : nouvelle conversation.
#[tokio::test]
async fn ac_p1_t5_token_ignored_without_plus_addressing() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "no-plus").await?;
    f.keys = Some(ReplyKeys::new(ReplyKey::from_hex(KEY.as_bytes(), "reply_key")?, None));
    f.receive(MailFolder::Inbox, email("nadia@example.net", "a@example.net", "", "Bonjour")).await?;
    let signed = signed_address(&f, KEY).await?;
    f.receive(MailFolder::Inbox, to_address("autre@example.net", "b@example.net", &signed)).await?;
    f.config.plus_addressing = true;
    f.keys = None;
    let done = f.receive(MailFolder::Inbox, to_address("autre@example.net", "c@example.net", &signed)).await?;
    assert_eq!(done, Processed { ingested: 1, ..Processed::default() });
    let numbers: Vec<i64> = f.threads().await?.into_iter().map(|(n, _)| n).collect();
    assert_eq!(numbers, [1000, 1001, 1002]);
    Ok(())
}

const OLD_KEY: &str = "5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e";

/// Une conversation du scénario : son étiquette, son id, et le `Message-ID` de notre dernière réponse.
struct Labelled {
    label: String,
    id: String,
    sent: Option<String>,
}

fn label_id(labels: &[Labelled], label: &str) -> Option<String> {
    labels.iter().find(|l| l.label == label).map(|l| l.id.clone())
}

/// `{{reply:A}}`, `{{reply-old:A}}`, `{{reply-forged:A}}` (adresse signée par la clé courante, précédente ou une
/// autre), `{{number:A}}` (`WS-n`), `{{digits:A}}` (`n`), `{{sent:A}}` et `{{sent-upper:A}}` (`Message-ID` de notre dernière réponse) de la
/// conversation `A` du scénario.
async fn fill(f: &Fixture, raw: Vec<u8>, labels: &[Labelled]) -> Result<Vec<u8>, Error> {
    if !raw.windows(2).any(|w| w == b"{{") {
        return Ok(raw);
    }
    let mut out = String::from_utf8(raw)?;
    for Labelled { label, id, sent } in labels {
        let conv = domain::ConversationId::parse(id)?;
        for (kind, key) in [("reply", KEY), ("reply-old", OLD_KEY), ("reply-forged", OTHER_KEY)] {
            let tag = domain::reply_token::format_reply_tag(&conv, &ReplyKey::from_hex(key.as_bytes(), "k")?);
            out = out.replace(&format!("{{{{{kind}:{label}}}}}"), &format!("support+{tag}@example.org"));
        }
        let number: i64 = sqlx::query_scalar("SELECT number FROM conversations WHERE id = $1::uuid")
            .bind(id)
            .fetch_one(&f.pool)
            .await?;
        out = out.replace(&format!("{{{{number:{label}}}}}"), &format!("WS-{number}"));
        out = out.replace(&format!("{{{{digits:{label}}}}}"), &number.to_string());
        if let Some(sent) = sent {
            out = out.replace(&format!("{{{{sent:{label}}}}}"), sent);
            out = out.replace(&format!("{{{{sent-upper:{label}}}}}"), &sent.to_uppercase());
        }
    }
    if out.contains("{{") {
        return Err(format!("étiquette inconnue : {out}").into());
    }
    Ok(out.into_bytes())
}

/// Une réponse de l'agent, déjà remise au serveur de courrier ; rend son `Message-ID` (`<id>@<reply_domain>`).
async fn agent_reply(f: &Fixture, conversation: &str) -> Result<String, Error> {
    let message: String = sqlx::query_scalar(
        "WITH agent AS (INSERT INTO agents (email, display_name, role) VALUES ('agent@example.org', 'Aïcha', 'agent')
                        ON CONFLICT (email) DO UPDATE SET display_name = excluded.display_name RETURNING id)
         INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
         SELECT $1::uuid, 'public_reply', id, 'Salam, voici la réponse.', 'sent' FROM agent RETURNING id::text",
    )
    .bind(conversation)
    .fetch_one(&f.pool)
    .await?;
    let handed = sqlx::query(
        "WITH line AS (INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, not_before,
                                           next_attempt_at, sent_at)
                       SELECT 'send_email', 'send_email:' || m.id, '{}', m.id, e.email::text, now(), now(), now()
                       FROM messages m JOIN conversations c ON c.id = m.conversation_id
                       JOIN contact_emails e ON e.contact_id = c.contact_id WHERE m.id = $1::uuid
                       RETURNING id, message_id, recipient)
         INSERT INTO outbound_emails (outbox_id, message_id, recipient, raw_sha256, size_bytes, attempt, handed_at)
         SELECT id, message_id, recipient, sha256('x'), 1, 1, now() FROM line",
    )
    .bind(&message)
    .execute(&f.pool)
    .await?;
    assert_eq!(handed.rows_affected(), 1);
    Ok(format!("{message}@example.org"))
}

/// Un scénario d'`expected.json` : ses étapes dans l'ordre, rejouées dans la boîte de `f`. Rend les écarts et ajoute à
/// `seen` les fichiers rejoués.
async fn replay(
    f: &mut Fixture,
    root: &Path,
    scenario: &serde_json::Value,
    seen: &mut Vec<PathBuf>,
) -> Result<Vec<String>, Error> {
    let name = scenario["dir"].as_str().ok_or("« dir » absent")?;
    let mut wrong = Vec::new();
    let mut labels: Vec<Labelled> = Vec::new();
    for step in scenario["steps"].as_array().ok_or("« steps » absent")? {
        let step = step.as_str().ok_or("étape illisible")?;
        let words: Vec<&str> = step.split_whitespace().collect();
        if let [action, label] = words.as_slice()
            && action.starts_with('!')
        {
            let known = labels.iter_mut().find(|l| l.label == *label).ok_or("étiquette inconnue")?;
            let status = match *action {
                "!close" => "closed",
                "!spam" => "spam",
                "!reply" => {
                    known.sent = Some(agent_reply(f, &known.id).await?);
                    continue;
                }
                _ => return Err(format!("{name} : « {step} »").into()),
            };
            sqlx::query(
                "UPDATE conversations SET status = $2::conv_status,
                        status_by_kind = CASE WHEN $2 = 'spam' THEN 'system' END WHERE id = $1::uuid",
            )
            .bind(&known.id)
            .bind(status)
            .execute(&f.pool)
            .await?;
            continue;
        }
        let [file, label, flags @ ..] = words.as_slice() else {
            return Err(format!("{name} : « {step} »").into());
        };
        let unknown = |flag: &&str| !matches!(*flag, "mismatch" | "junk" | "spam") && !flag.starts_with("prev=");
        if flags.iter().any(unknown) {
            return Err(format!("{name} : « {step} »").into());
        }
        let path = root.join(name).join(file);
        let raw = fill(f, std::fs::read(&path)?, &labels).await?;
        seen.push(path.strip_prefix(root)?.components().filter(|c| c.as_os_str() != ".").collect());
        let folder = if flags.contains(&"junk") { MailFolder::Junk } else { MailFolder::Inbox };
        let done = f.receive(folder, raw).await?;
        let expected = match *label {
            "duplicate" => Processed { duplicates: 1, ..Processed::default() },
            _ => Processed { ingested: 1, ..Processed::default() },
        };
        if (Processed { invalid_tokens: 0, ..done }) != expected {
            wrong.push(format!("{name} : attendu « {step} », obtenu {done:?}"));
            continue;
        }
        if *label == "duplicate" {
            continue;
        }
        let (conv, mismatch, spam, first, previous): (String, bool, bool, bool, Option<String>) = sqlx::query_as(
            "SELECT m.conversation_id::text, e.sender_mismatch, c.status = 'spam',
                    (SELECT count(*) FROM messages o WHERE o.conversation_id = c.id) = 1, c.previous_conversation_id::text
             FROM messages m JOIN email_meta e ON e.message_id_pk = m.id JOIN conversations c ON c.id = m.conversation_id
             ORDER BY m.created_at DESC, m.id DESC LIMIT 1",
        )
        .fetch_one(&f.pool)
        .await?;
        let in_label = labels.iter().find(|l| l.id == conv).map(|l| l.label.clone());
        let fresh = in_label.is_none();
        let got = in_label
            .unwrap_or_else(|| if first && label_id(&labels, label).is_none() { (*label).into() } else { "?".into() });
        if fresh {
            labels.push(Labelled { label: got.clone(), id: conv, sent: None });
        }
        // Le lien vers l'ancienne demande n'est attendu que sur l'email qui ouvre la nouvelle.
        let previous = previous.filter(|_| fresh).map(|id| {
            let known = labels.iter().find(|l| l.id == id).map_or("?", |l| l.label.as_str());
            format!("prev={known}")
        });
        let expected_previous = flags.iter().find(|f| f.starts_with("prev=")).map(|f| (*f).to_owned());
        if (got.as_str(), mismatch, spam, &previous)
            != (*label, flags.contains(&"mismatch"), flags.contains(&"spam"), &expected_previous)
        {
            wrong.push(format!(
                "{name} : attendu « {step} », obtenu {got} (non concordant : {mismatch}, spam : {spam}, précédente : {previous:?})"
            ));
        }
    }
    Ok(wrong)
}

fn emails_under(dir: &Path, root: &Path, found: &mut Vec<PathBuf>) -> TestResult {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            emails_under(&path, root, found)?;
        } else if path.extension().is_some_and(|e| e == "eml") {
            found.push(path.strip_prefix(root)?.to_owned());
        }
    }
    Ok(())
}

/// AC-MAIL-IN-1 (P1-T17, EMAIL §3 et §7) : tout le corpus reçu, rejoué par le vrai traitement sur une base jetable, avec
/// `plus_addressing`, une rotation de clés en cours et un serveur de confiance, donne exactement les fils
/// d'`expected.json`. Une étape est `<fichier> <étiquette> [mismatch] [junk] [spam] [prev=<étiquette>]` (étiquette nouvelle :
/// conversation nouvelle), `<fichier> duplicate`, ou `!close`, `!spam`, `!reply` (réponse de l'agent) et une étiquette.
/// Chaque `.eml` reçu (tous, sauf nos envois de `out/`) y figure une fois et une seule. Juste à 100 %.
#[tokio::test]
async fn ac_p1_t17_corpus_threads_match() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "corpus-threads").await?;
    f.config.plus_addressing = true;
    f.config.authserv_id = Some(domain::auth::AuthservId::parse("mx.example.org")?);
    let current = ReplyKey::from_hex(KEY.as_bytes(), "reply_key")?;
    f.keys = Some(ReplyKeys::new(current, Some(ReplyKey::from_hex(OLD_KEY.as_bytes(), "reply_key_previous")?)));
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/mail");
    let scenarios: Vec<serde_json::Value> =
        serde_json::from_str(&std::fs::read_to_string(root.join("expected.json"))?)?;
    let (mut wrong, mut seen, mut present) = (Vec::new(), Vec::new(), Vec::new());
    for scenario in &scenarios {
        wrong.extend(replay(&mut f, &root, scenario, &mut seen).await?);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    emails_under(&root, &root, &mut present)?;
    present.retain(|path| !path.starts_with("out"));
    present.sort();
    seen.sort();
    assert_eq!(seen, present, "chaque email reçu du corpus a son fil attendu, une seule fois");
    Ok(())
}

/// Audit du 9 déc. 2026 (G7) : un brut qui n'entre dans aucune conversation (refusé, doublon, échec) garde l'empreinte
/// de l'adresse de son expéditeur (minuscules), pour qu'un effacement le retrouve. Jamais l'adresse elle-même.
#[tokio::test]
async fn ac_p1_t2_unlinked_raw_keeps_sender_hash() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool.clone(), "sender-hash").await?;
    let mut deep = "From: Nadia <Nadia@Example.NET>\r\nMessage-ID: <deep@example.net>\r\n".to_owned();
    for depth in 0..30 {
        deep.push_str(&format!("Content-Type: multipart/mixed; boundary=\"b{depth}\"\r\n\r\n--b{depth}\r\n"));
    }
    deep.push_str("Content-Type: text/plain\r\n\r\nfond\r\n");
    assert_eq!(f.receive(MailFolder::Inbox, deep).await?.refused, 1);
    let first = email("Nadia@Example.NET", "1@example.net", "", "premier");
    let again = email("Nadia@Example.NET", "1@example.net", "X-Relayed: oui\r\n", "premier");
    assert_eq!(f.receive(MailFolder::Inbox, first).await?.ingested, 1);
    assert_eq!(f.receive(MailFolder::Inbox, again).await?.duplicates, 1);
    // Échec répété avec un brut lisible : la base refuse tout nouveau message de cette adresse.
    sqlx::raw_sql(
        "CREATE FUNCTION refuse_message() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'refusé pour le test'; END $$;
         CREATE TRIGGER refuse_message BEFORE INSERT ON messages FOR EACH ROW EXECUTE FUNCTION refuse_message()",
    )
    .execute(&pool)
    .await?;
    let lost = email("Nadia@Example.NET", "2@example.net", "", "second");
    assert_eq!(f.receive(MailFolder::Inbox, lost).await?.failed, 1);
    let hashes: Vec<(String, bool)> = sqlx::query_as(
        "SELECT outcome, sender_sha256 IS NOT DISTINCT FROM sha256(convert_to('nadia@example.net', 'UTF8'))
         FROM inbound_outcomes WHERE outcome <> 'ingested' ORDER BY outcome",
    )
    .fetch_all(&pool)
    .await?;
    let wanted = [("duplicate", true), ("failed", true), ("refused", true)];
    assert_eq!(hashes, wanted.map(|(o, h)| (o.to_owned(), h)));
    Ok(())
}

fn probe_email(token: &domain::canary::ProbeToken, id: &str) -> String {
    format!(
        "From: support@example.org\r\nTo: support@example.org\r\nSubject: {}\r\nMessage-ID: <{id}>\r\n\
         Date: Fri, 04 Dec 2026 10:00:00 +0000\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nsonde\r\n",
        token.subject()
    )
}

/// P2-T17 : l'email d'une sonde envoyée par l'outil est reconnu à son sujet ; il marque la sonde vue et n'ouvre ni
/// message ni conversation (rien dans la liste des agents). Il n'est pas retraité ensuite.
#[tokio::test]
async fn ac_p2_t17_probe_email_opens_no_conversation() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "probe").await?;
    let token = domain::canary::ProbeToken::from_bytes([7; domain::limits::CANARY_TOKEN_BYTES]);
    store::canary::record_sent(&f.pool, f.id, &token, now()?).await?;
    let done = f.receive(MailFolder::Inbox, probe_email(&token, "sonde-1@example.org")).await?;
    assert_eq!(done, Processed { probes: 1, ..Processed::default() });
    assert!(f.threads().await?.is_empty(), "aucune conversation");
    let outcome: String = sqlx::query_scalar("SELECT outcome FROM inbound_outcomes").fetch_one(&f.pool).await?;
    assert_eq!(outcome, "canary");
    let seen: i64 =
        sqlx::query_scalar("SELECT count(*) FROM canary_probes WHERE seen_at IS NOT NULL").fetch_one(&f.pool).await?;
    assert_eq!(seen, 1);
    assert_eq!(f.process().await?, Processed::default());
    Ok(())
}

/// P2-T17 : un sujet de sonde ne cache jamais un email aux agents. Avec un jeton que l'outil n'a pas envoyé (email
/// forgé), ou déjà vu (email rejoué), l'email devient une demande ordinaire.
#[tokio::test]
async fn ac_p2_t17_forged_or_replayed_probe_becomes_a_request() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "probe-forged").await?;
    let forged = domain::canary::ProbeToken::from_bytes([8; domain::limits::CANARY_TOKEN_BYTES]);
    let done = f.receive(MailFolder::Inbox, probe_email(&forged, "faux-1@example.net")).await?;
    assert_eq!(done, Processed { ingested: 1, ..Processed::default() });
    let real = domain::canary::ProbeToken::from_bytes([9; domain::limits::CANARY_TOKEN_BYTES]);
    store::canary::record_sent(&f.pool, f.id, &real, now()?).await?;
    let done = f.receive(MailFolder::Inbox, probe_email(&real, "sonde-2@example.org")).await?;
    assert_eq!(done, Processed { probes: 1, ..Processed::default() });
    let done = f.receive(MailFolder::Inbox, probe_email(&real, "rejoue-2@example.net")).await?;
    assert_eq!(done, Processed { ingested: 1, ..Processed::default() });
    assert_eq!(f.threads().await?.len(), 2, "les deux emails qui ne sont pas des sondes sont visibles");
    Ok(())
}

/// P2-T17 : une sonde reconnue compte parmi les emails sortis de la file, comme toute autre issue ; ni un email laissé en
/// attente ni un jeton de réponse faux n'en font partie.
#[test]
fn ac_p2_t17_probes_count_as_settled_emails() {
    let done =
        Processed { ingested: 1, duplicates: 2, refused: 4, failed: 8, probes: 16, deferred: 32, invalid_tokens: 64 };
    assert_eq!(done.settled(), 31);
    assert_eq!(Processed::default().settled(), 0);
}

/// P2-T17 : un lot est « bloqué » seulement si des emails ont été gênés et qu'aucun n'est sorti de la file ; une sonde
/// reconnue suffit à dire que le lot a avancé. Il est « plein » à partir de `PROCESS_BATCH_MAX` emails sortis.
#[test]
fn ac_p2_t17_stuck_and_full_batches() {
    let max = usize::from(domain::limits::PROCESS_BATCH_MAX);
    assert!(Processed { deferred: 1, ..Processed::default() }.stuck());
    assert!(!Processed::default().stuck(), "rien de gêné");
    assert!(!Processed { deferred: 1, probes: 1, ..Processed::default() }.stuck(), "une sonde est sortie");
    assert!(!Processed { probes: 1, ..Processed::default() }.stuck());
    assert!(!Processed { probes: max - 1, ..Processed::default() }.full());
    assert!(Processed { probes: max, ..Processed::default() }.full());
    assert!(Processed { ingested: 1, probes: max, ..Processed::default() }.full());
    assert!(!Processed { deferred: max, invalid_tokens: max, ..Processed::default() }.full());
}

/// P2-T17 : un serveur peut replier la ligne du sujet à son unique espace ; la sonde est reconnue quand même.
#[tokio::test]
async fn ac_p2_t17_folded_subject_is_still_a_probe() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "probe-folded").await?;
    let token = domain::canary::ProbeToken::from_bytes([10; domain::limits::CANARY_TOKEN_BYTES]);
    store::canary::record_sent(&f.pool, f.id, &token, now()?).await?;
    let folded = probe_email(&token, "sonde-3@example.org").replace("waqf-canari ", "waqf-canari\r\n ");
    assert!(folded.contains("waqf-canari\r\n "), "le sujet est bien replié");
    let done = f.receive(MailFolder::Inbox, folded).await?;
    assert_eq!(done, Processed { probes: 1, ..Processed::default() });
    Ok(())
}

/// Audit du 22 déc. 2026 (04-B13) : un `From` illisible et très long en caractères de 3 octets entre dans l'index de la
/// base (borné en octets) ; l'email n'est pas perdu.
#[tokio::test]
async fn ac_p1_t3_long_wide_sender_is_ingested() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "from-long").await?;
    // Suite sans répétition : la base ne peut pas la compresser sous la limite de l'index.
    let mut seed = 7u32;
    let wide: String = (0..950)
        .filter_map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            char::from_u32(0x4E00 + (seed >> 8) % 20_000)
        })
        .collect();
    let raw = format!(
        "From: <{wide}>\r\nTo: support@example.org\r\nSubject: Ecran\r\nMessage-ID: <long@example.net>\r\n\r\nBonjour\r\n"
    );
    assert_eq!(f.receive(MailFolder::Inbox, raw).await?.ingested, 1);
    let stored: String = sqlx::query_scalar("SELECT from_address::text FROM email_meta").fetch_one(&f.pool).await?;
    assert!(wide.starts_with(&stored) && stored.len() > 900 && stored.len() <= 998, "{}", stored.len());
    Ok(())
}
