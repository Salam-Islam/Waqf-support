//! P2-T8b4 (F-GDPR-1) : tâche `retention`, de la réception d'un vrai email à la suppression de son fichier par la tâche
//! `effacement`. Emails inventés, vrai stockage disque, base jetable ; l'application agit sous `app_rw`.

mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use domain::authz::can_erase_person;
use domain::ids::MailboxId;
use domain::mailbox::{MailFolder, SecretName, UidValidity};
use domain::ports::BlobStore;
use domain::retention::{RetentionMode, RetentionPolicy};
use domain::service_settings::ServiceSettings;
use domain::{AgentId, ContactId, ConversationPrefix, Role, Timestamp, limits};
use jobs::erasure::ErasureList;
use jobs::processing::{Settings, process_batch};
use jobs::reception::ingest_once;
use mail::MemorySource;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::ack::AutoAcks;
use store::blobs::{FsBlobStore, sha256};
use store::erasure::{ErasureReauth, ListKey};
use store::mailboxes::MailboxConfig;
use store::service_settings::Live;
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};
use testkit::erasure::{ADMIN, ADMIN_SESSION, ERASE_TOKEN};

type Error = Box<dyn std::error::Error>;
type TestResult<T = ()> = Result<T, Error>;

const RAW: &str = "From: Nadia <nadia@example.net>\r\nTo: support@example.org\r\nSubject: Horaires\r\n\
                   Message-ID: <r1@example.net>\r\nDate: Fri, 04 Dec 2026 10:00:00 +0000\r\n\r\nSalam, une question.\r\n";

fn now() -> TestResult<Timestamp> {
    let micros = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_micros();
    Ok(Timestamp::from_unix_micros(i64::try_from(micros)?)?)
}

/// Les durées de la configuration du serveur, rien n'étant enregistré dans l'application.
fn live(policy: RetentionPolicy) -> Live {
    Live::new(ServiceSettings { retention: Some(policy), ..ServiceSettings::default() })
}

/// Pause simulée : note les délais demandés et arrête la boucle au `stop_at`-ième.
struct Stop {
    delays: Vec<Duration>,
    stop_at: usize,
}

impl jobs::reception::Pause for Stop {
    fn pause(&mut self, delay: Duration) -> impl std::future::Future<Output = bool> + Send {
        self.delays.push(delay);
        assert!(self.delays.len() <= self.stop_at, "la boucle ne s'arrête pas quand la pause le demande");
        std::future::ready(self.delays.len() < self.stop_at)
    }
}

fn stop(stop_at: usize) -> Stop {
    Stop { delays: Vec::new(), stop_at }
}

struct Fixture {
    pool: PgPool,
    app: PgPool,
    config: MailboxConfig,
    dir: PathBuf,
    blobs: FsBlobStore,
}

impl Fixture {
    async fn new(pool: PgPool, test: &str) -> TestResult<Self> {
        let id: String = sqlx::query_scalar(
            "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
             VALUES ('support@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-support') RETURNING id::text",
        )
        .fetch_one(&pool)
        .await?;
        let config = MailboxConfig {
            id: MailboxId::parse(&id)?,
            secret_ref: SecretName::parse("mailbox-support")?,
            send_secret: None,
            junk_folder: None,
            sent_folder: None,
            imap_host: "imap".into(),
            imap_port: 993,
            login: "support@example.org".into(),
            authserv_id: None,
            reply_domain: "example.org".into(),
            plus_addressing: false,
        };
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("retention").join(test);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        let options = (*pool.connect_options()).clone();
        let app = PgPoolOptions::new()
            .after_connect(|conn, _| {
                Box::pin(async move { sqlx::query("SET ROLE app_rw").execute(conn).await.map(drop) })
            })
            .connect_with(options)
            .await?;
        let blobs = FsBlobStore::open(&dir)?;
        Ok(Self { pool, app, config, dir, blobs })
    }

    /// Relève toute la boîte (dossier numéroté `validity`) puis traite ce qui attend.
    async fn read_mailbox(&self, validity: u32) -> TestResult {
        let mut source = MemorySource::new(UidValidity::new(validity).ok_or("UIDVALIDITY nulle")?);
        source.deliver(MailFolder::Inbox, RAW.as_bytes().to_vec())?;
        ingest_once(&mut source, &self.blobs, &self.app, self.config.id, MailFolder::Inbox).await?;
        let (mailboxes, prefix) = (std::slice::from_ref(&self.config), ConversationPrefix::parse("WS")?);
        let flood = jobs::ack::FloodAlert::default();
        let settings = Settings { prefix: &prefix, keys: None, acks: AutoAcks::Off, flood: &flood };
        process_batch(&self.app, &self.blobs, mailboxes, settings, now()?, || false).await?;
        Ok(())
    }

    /// Vieillit de `days` jours tout ce qui est au registre (superutilisateur : l'application ne peut pas).
    async fn age(&self, days: i32) -> TestResult {
        sqlx::query("UPDATE inbound_emails SET received_at = received_at - $1 * interval '1 day'")
            .bind(days)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    fn present(&self) -> TestResult<bool> {
        Ok(self.blobs.get(sha256(RAW.as_bytes()))?.is_some())
    }

    /// Emails au registre, messages, contacts, bruts purgés.
    async fn counts(&self) -> TestResult<(i64, i64, i64, i64)> {
        Ok(sqlx::query_as(
            "SELECT (SELECT count(*) FROM inbound_emails), (SELECT count(*) FROM messages),
                    (SELECT count(*) FROM contacts), (SELECT count(*) FROM inbound_purges)",
        )
        .fetch_one(&self.pool)
        .await?)
    }

    async fn clean(&self) -> TestResult<usize> {
        let list = ErasureList::in_dir(&self.dir, Some(ListKey::derive_from_hex(&"5a".repeat(32))?));
        Ok(jobs::erasure::pass(&self.app, &self.blobs, &list, now()?).await?.cleaned)
    }
}

fn policy(mode: RetentionMode) -> TestResult<RetentionPolicy> {
    Ok(RetentionPolicy::from_days(mode, Some(90), Some(365))?)
}

/// P2-T16 et P2-T8b4 : après la purge, une relecture complète de la boîte (dossier renuméroté) ne recrée ni email, ni
/// message, ni contact, et le fichier que la relève vient de réécrire repart. État en base d'abord, fichier ensuite :
/// un arrêt entre les deux laisse le contenu en file, le passage suivant l'emporte.
#[tokio::test]
async fn ac_p2_t8b_purged_email_never_resurrected() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "resurrect").await?;
    f.read_mailbox(7).await?;
    f.age(91).await?;
    let clock = testkit::FakeClock::new(now()?);
    jobs::retention::run(&f.app, &live(policy(RetentionMode::Delete)?), &clock, &mut stop(1)).await;
    assert_eq!(f.counts().await?, (1, 1, 1, 1));
    assert!(f.present()?, "le fichier part après l'état en base");
    assert_eq!(f.clean().await?, 1);
    assert!(!f.present()?);

    for validity in [7, 8] {
        f.read_mailbox(validity).await?;
        assert_eq!(f.counts().await?, (1, 1, 1, 1), "relecture sous {validity}");
        f.clean().await?;
        assert!(!f.present()?, "le brut relu repart (relecture sous {validity})");
    }
    Ok(())
}

/// Rétention, puis effacement du contact, puis relecture complète de la boîte : rien ne revient, dans la même base comme
/// dans une base d'avant l'email (restauration, sans ligne au registre), où seule la liste hors base connaît l'empreinte.
#[tokio::test]
async fn ac_p2_t8b_erased_after_retention_never_resurrected() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "effacement").await?;
    f.read_mailbox(7).await?;
    f.age(91).await?;
    let clock = testkit::FakeClock::new(now()?);
    jobs::retention::run(&f.app, &live(policy(RetentionMode::Delete)?), &clock, &mut stop(1)).await;
    f.clean().await?;
    assert!(!f.present()?);

    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'admin@example.org', 'A', 'admin')",
    )
    .bind(ADMIN)
    .execute(&f.pool)
    .await?;
    let at = now()?;
    let nadia: String = sqlx::query_scalar("SELECT id::text FROM contacts").fetch_one(&f.pool).await?;
    testkit::erasure::reauthenticate_admin(&f.pool, &nadia, at.as_unix_micros()).await?;
    let cap = can_erase_person(&testkit::active_principal(AgentId::parse(ADMIN)?, Role::Admin)?)?;
    let (session, token) = (
        SessionHash::of_token(&ADMIN_SESSION),
        ReauthTokenHash::of(&ERASE_TOKEN, ReauthPurpose::ErasePerson(ContactId::parse(&nadia)?)),
    );
    let reauth = Some(ErasureReauth { session: &session, token: &token, apart: &[], merged: &[] });
    store::erasure::erase(&mut *f.app.acquire().await?, &cap, reauth, ContactId::parse(&nadia)?, at).await?;
    f.clean().await?;
    f.read_mailbox(8).await?;
    f.clean().await?;
    assert_eq!(f.counts().await?, (1, 1, 1, 1));
    assert!(!f.present()?);

    let list = std::fs::read(f.dir.join(jobs::erasure::LIST_FILE))?;
    let (older, _older_db) = testkit::db::fresh().await?;
    let g = Fixture::new(older, "effacement-restauration").await?;
    std::fs::write(g.dir.join(jobs::erasure::LIST_FILE), list)?;
    g.clean().await?;
    g.read_mailbox(8).await?;
    g.clean().await?;
    assert_eq!(g.counts().await?, (1, 0, 0, 1), "email relu : purgé, jamais traité");
    assert!(!g.present()?);
    Ok(())
}

/// Une relecture d'un email encore gardé ne met pas son brut en file.
#[tokio::test]
async fn ac_p2_t8b_kept_raw_survives_a_reread() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "reread").await?;
    f.read_mailbox(7).await?;
    f.read_mailbox(8).await?;
    assert_eq!(f.clean().await?, 0);
    assert!(f.present()?);
    Ok(())
}

/// Mode d'essai : les nombres au journal, rien d'écrit en base ni supprimé, et un seul compte par heure.
#[tokio::test]
async fn ac_p2_t8b_retention_trial_deletes_nothing() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "essai").await?;
    f.read_mailbox(7).await?;
    f.age(91).await?;
    let (capture, _guard) = support::Capture::install();
    let (clock, mut pause) = (testkit::FakeClock::new(now()?), stop(1));
    jobs::retention::run(&f.app, &live(policy(RetentionMode::Count)?), &clock, &mut pause).await;
    let lines = capture.messages("rétention à l'essai : seraient supprimés, rien ne l'est");
    let line = lines.first().ok_or("ligne d'essai")?;
    let field = |name: &str| line.iter().find(|(n, _)| n.as_str() == name).map(|(_, v)| v.clone());
    assert_eq!(field("raws").as_deref(), Some("1"));
    assert_eq!(field("raw_bytes"), Some(RAW.len().to_string()));
    assert_eq!(field("sent_files").as_deref(), Some("0"));
    assert_eq!(pause.delays, [limits::RETENTION_PERIOD]);
    assert_eq!(f.counts().await?, (1, 1, 1, 0));
    assert_eq!(f.clean().await?, 0);
    assert!(f.present()?);
    Ok(())
}

/// Ligne « passage » d'un lot, lot plein suivi d'une pause courte, puis pause d'une heure ; seule la durée réglée agit.
#[tokio::test]
async fn ac_p2_t8b_retention_pass_line_and_rhythm() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "rythme").await?;
    f.read_mailbox(7).await?;
    sqlx::query(
        "WITH e AS (
           INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
             SELECT id, 'inbox', 9, n, 'stored', sha256(n::text::bytea), 1 FROM mailboxes, generate_series(1, 41) AS n
           RETURNING id)
         INSERT INTO inbound_outcomes (inbound_id, outcome) SELECT id, 'duplicate' FROM e",
    )
    .execute(&f.pool)
    .await?;
    f.age(91).await?;
    let clock = testkit::FakeClock::new(now()?);
    let (capture, _guard) = support::Capture::install();
    let sent_only = RetentionPolicy::from_days(RetentionMode::Delete, None, Some(365))?;
    jobs::retention::run(&f.app, &live(sent_only), &clock, &mut stop(1)).await;
    assert_eq!(capture.passes(), Vec::<Vec<(String, String)>>::new(), "durée du brut absente : jamais supprimé");
    let mut pause = stop(3);
    jobs::retention::run(&f.app, &live(policy(RetentionMode::Delete)?), &clock, &mut pause).await;
    assert_eq!(pause.delays, [limits::RETENTION_BATCH_PAUSE, limits::RETENTION_PERIOD, limits::RETENTION_PERIOD]);
    let line = |items| support::pass_line("INFO", "ok", items, "retention");
    assert_eq!(capture.passes(), [line(40), line(2)]);
    Ok(())
}

/// Base injoignable : passage en échec au journal, nouvel essai après la pause courte, à l'essai comme en vrai.
#[tokio::test]
async fn ac_p2_t8b_retention_retries_after_a_failure() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "panne").await?;
    f.app.close().await;
    let clock = testkit::FakeClock::new(now()?);
    for mode in [RetentionMode::Count, RetentionMode::Delete] {
        let (capture, _guard) = support::Capture::install();
        let mut pause = stop(1);
        jobs::retention::run(&f.app, &live(policy(mode)?), &clock, &mut pause).await;
        assert_eq!(capture.passes(), [support::pass_line("WARN", "failed", 0, "retention")]);
        assert_eq!(pause.delays, [limits::RETENTION_BATCH_PAUSE]);
    }
    Ok(())
}

/// P2-T8a : les durées enregistrées dans l'application remplacent celles du serveur dès le lot suivant ; « jamais »
/// arrête tout, sans ligne de passage.
#[tokio::test]
async fn ac_p2_t8a_retention_follows_the_saved_settings() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "application").await?;
    f.read_mailbox(7).await?;
    f.age(91).await?;
    let clock = testkit::FakeClock::new(now()?);
    let live = live(policy(RetentionMode::Delete)?);
    let set = async |raw: i32| {
        sqlx::query("UPDATE service_settings SET auto_close_hours = 0, raw_days = $1, sent_file_days = 0")
            .bind(raw)
            .execute(&f.pool)
            .await
    };
    let (capture, _guard) = support::Capture::install();
    set(0).await?;
    let mut pause = stop(1);
    jobs::retention::run(&f.app, &live, &clock, &mut pause).await;
    assert_eq!(pause.delays, [limits::RETENTION_PERIOD]);
    assert_eq!(capture.passes(), Vec::<Vec<(String, String)>>::new());
    assert_eq!(f.counts().await?, (1, 1, 1, 0), "la configuration du serveur ne supprime plus");
    set(90).await?;
    jobs::retention::run(&f.app, &live, &clock, &mut stop(1)).await;
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 1, "retention")]);
    Ok(())
}
