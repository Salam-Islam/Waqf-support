//! P2-T16 : tâche `archivage` (`jobs::mail_archive`). Fausse boîte en mémoire, base jetable, rôle `app_rw`. Données inventées.

mod support;

use std::sync::Mutex;
use std::time::Duration;

use domain::ids::MailboxId;
use domain::limits::{MAILBOX_ARCHIVE_BATCH, MAILBOX_ARCHIVE_BUDGET, MAILBOX_ARCHIVE_PASS_MAX, MAILBOX_ARCHIVE_PERIOD};
use domain::mailbox::{ImapUid, SourceError, UidValidity};
use domain::ports::MailboxArchive;
use domain::service_settings::ServiceSettings;
use domain::timestamp::Timestamp;
use jobs::mail_archive::{Pass, pass, run};
use jobs::reception::Pause;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::mailboxes::MailboxConfig;
use store::service_settings::Live;

type Error = Box<dyn std::error::Error>;
type TestResult = Result<(), Error>;

const T0: i64 = 1_796_205_600_000_000;
const DAY: u64 = 24;

/// Fausse boîte : les UID de sa réception, les lots rangés, et les dates demandées. Chaque lot avance l'horloge de `slow`.
struct Fake {
    inbox: Mutex<Vec<u32>>,
    sets: Mutex<Vec<Vec<u32>>>,
    asked: Mutex<Vec<Timestamp>>,
    refuses: Option<SourceError>,
    /// UID que le serveur refuse de déplacer : tout leur lot reste.
    stuck: Vec<u32>,
    clock: testkit::FakeClock,
    slow: Duration,
}

impl Fake {
    fn new(inbox: impl IntoIterator<Item = u32>) -> Result<Self, Error> {
        Ok(Self {
            inbox: Mutex::new(inbox.into_iter().collect()),
            sets: Mutex::default(),
            asked: Mutex::default(),
            refuses: None,
            stuck: Vec::new(),
            clock: testkit::FakeClock::new(Timestamp::from_unix_micros(T0)?),
            slow: Duration::ZERO,
        })
    }

    fn sizes(&self) -> Vec<usize> {
        self.sets.lock().map(|sets| sets.iter().map(Vec::len).collect()).unwrap_or_default()
    }

    fn left(&self) -> Vec<u32> {
        self.inbox.lock().map(|uids| uids.clone()).unwrap_or_default()
    }
}

struct Shared<'a>(&'a Fake);

impl MailboxArchive for Shared<'_> {
    async fn arrived_before(&mut self, before: Timestamp) -> Result<(UidValidity, Vec<ImapUid>), SourceError> {
        self.0.asked.lock().map_err(|_| SourceError::Protocol)?.push(before);
        let uids = self.0.left().into_iter().filter_map(ImapUid::new).collect();
        Ok((UidValidity::new(7).ok_or(SourceError::Protocol)?, uids))
    }

    async fn archive(&mut self, validity: UidValidity, uids: &[ImapUid]) -> Result<(), SourceError> {
        if let Some(error) = self.0.refuses {
            return Err(error);
        }
        assert_eq!(validity.get(), 7);
        let uids: Vec<u32> = uids.iter().map(|uid| uid.get()).collect();
        if uids.iter().any(|uid| self.0.stuck.contains(uid)) {
            return Err(SourceError::MoveRefused);
        }
        self.0.inbox.lock().map_err(|_| SourceError::Protocol)?.retain(|uid| !uids.contains(uid));
        self.0.sets.lock().map_err(|_| SourceError::Protocol)?.push(uids);
        self.0.clock.advance(self.0.slow).map_err(|_| SourceError::Protocol)?;
        Ok(())
    }
}

/// Pause simulée : note les attentes demandées, et demande l'arrêt après `stop_after`.
struct FakePause {
    asked: Vec<Duration>,
    stop_after: usize,
}

impl FakePause {
    fn new(stop_after: usize) -> Self {
        Self { asked: Vec::new(), stop_after }
    }
}

impl Pause for FakePause {
    async fn pause(&mut self, delay: Duration) -> bool {
        self.asked.push(delay);
        self.asked.len() < self.stop_after
    }
}

async fn app_pool(pool: &PgPool) -> Result<PgPool, Error> {
    let options = pool.connect_options().as_ref().clone().options([("role", "app_rw")]);
    Ok(PgPoolOptions::new().max_connections(2).connect_with(options).await?)
}

/// Une boîte en service, avec les emails `1..=treated` traités (sondes du canari).
async fn mailbox(pool: &PgPool, name: &str, treated: i32) -> Result<MailboxId, Error> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ($1 || '@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-' || $1) RETURNING id::text",
    )
    .bind(name)
    .fetch_one(pool)
    .await?;
    sqlx::query(
        "WITH stored AS (INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
           SELECT $1::uuid, 'inbox', 7, n, 'stored', sha256(convert_to($1 || n, 'UTF8')), 100 FROM generate_series(1, $2) AS n
           RETURNING id)
         INSERT INTO inbound_outcomes (inbound_id, outcome) SELECT id, 'canary' FROM stored",
    )
    .bind(&id)
    .bind(treated)
    .execute(pool)
    .await?;
    Ok(MailboxId::parse(&id)?)
}

/// Les vieux emails traités partent aux archives ; un email que l'application n'a pas traité reste dans la réception.
#[tokio::test]
async fn ac_p2_t16_old_emails_leave_mailbox() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool, "support", 3).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new([1, 2, 3, 9])?;
    let keep = Duration::from_hours(731 * DAY);
    let done = pass(&app, |_: &MailboxConfig| Ok(Shared(&fake)), keep, &fake.clock).await?;
    assert_eq!(done, Pass { moved: 3, failed: vec![] });
    assert_eq!((fake.left(), fake.sizes()), (vec![9], vec![3]));
    let asked = fake.asked.lock().map(|asked| asked.clone()).unwrap_or_default();
    assert_eq!(asked, [Timestamp::from_unix_micros(T0)?.checked_sub(keep)?]);
    // Rien de neuf : aucune commande de rangement.
    assert_eq!(pass(&app, |_: &MailboxConfig| Ok(Shared(&fake)), keep, &fake.clock).await?, Pass::default());
    assert_eq!(fake.sizes(), [3]);
    Ok(())
}

/// Par lots bornés, et au plus `MAILBOX_ARCHIVE_PASS_MAX` par boîte et par passage : la suite au passage suivant.
#[tokio::test]
async fn ac_p2_t16_archive_goes_in_bounded_batches() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let max = u32::try_from(MAILBOX_ARCHIVE_PASS_MAX)?;
    mailbox(&pool, "support", i32::try_from(max + 1)?).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(1..=max + 1)?;
    let connect = |_: &MailboxConfig| Ok(Shared(&fake));
    let done = pass(&app, connect, Duration::from_hours(DAY), &fake.clock).await?;
    assert_eq!((done.moved, fake.left()), (u64::from(max), vec![max + 1]));
    assert!(fake.sizes().iter().all(|size| *size == MAILBOX_ARCHIVE_BATCH), "{:?}", fake.sizes());
    assert_eq!(pass(&app, connect, Duration::from_hours(DAY), &fake.clock).await?.moved, 1);
    assert_eq!(fake.left(), [0; 0]);
    Ok(())
}

/// Un serveur lent n'occupe pas la tâche au-delà de son budget ; ce qui est déjà rangé reste compté.
#[tokio::test]
async fn ac_p2_t16_slow_server_stops_at_the_budget() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool, "a", 250).await?;
    mailbox(&pool, "b", 250).await?;
    let app = app_pool(&pool).await?;
    let mut fake = Fake::new(1..=250)?;
    // Le budget juste atteint laisse encore un lot ; dépassé, plus rien, pas même l'autre boîte.
    fake.slow = MAILBOX_ARCHIVE_BUDGET;
    let done = pass(&app, |_: &MailboxConfig| Ok(Shared(&fake)), Duration::from_hours(DAY), &fake.clock).await?;
    assert_eq!((done, fake.sizes()), (Pass { moved: 200, failed: vec![] }, vec![100, 100]));
    assert_eq!(fake.asked.lock().map(|asked| asked.len()).unwrap_or_default(), 1);
    Ok(())
}

/// Un lot que le serveur refuse ne retient pas les suivants ; au second refus, la boîte attend. Le refus est toujours dit.
#[tokio::test]
async fn ac_p2_t16_refused_batch_does_not_hold_the_rest() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool, "support", 450).await?;
    let app = app_pool(&pool).await?;
    let failed = vec![(id, SourceError::MoveRefused)];
    let mut fake = Fake::new(1..=250)?;
    fake.stuck = vec![7];
    let done = pass(&app, |_: &MailboxConfig| Ok(Shared(&fake)), Duration::from_hours(DAY), &fake.clock).await?;
    assert_eq!((done, fake.sizes()), (Pass { moved: 150, failed: failed.clone() }, vec![100, 50]));
    let mut fake = Fake::new(1..=450)?;
    fake.stuck = vec![7, 207];
    let done = pass(&app, |_: &MailboxConfig| Ok(Shared(&fake)), Duration::from_hours(DAY), &fake.clock).await?;
    assert_eq!((done, fake.sizes()), (Pass { moved: 100, failed }, vec![100]));
    Ok(())
}

/// Une boîte en panne n'arrête pas les autres : son code est rendu.
#[tokio::test]
async fn ac_p2_t16_broken_mailbox_does_not_stop_the_others() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let broken = mailbox(&pool, "a", 1).await?;
    let stubborn = mailbox(&pool, "b", 1).await?;
    mailbox(&pool, "c", 1).await?;
    let app = app_pool(&pool).await?;
    let (good, mut bad) = (Fake::new([1])?, Fake::new([1])?);
    bad.refuses = Some(SourceError::MoveUnsupported);
    let connect = |mailbox: &MailboxConfig| match mailbox.id {
        id if id == broken => Err(SourceError::SecretUnavailable),
        id if id == stubborn => Ok(Shared(&bad)),
        _ => Ok(Shared(&good)),
    };
    let done = pass(&app, connect, Duration::from_hours(DAY), &good.clock).await?;
    let failed = vec![(broken, SourceError::SecretUnavailable), (stubborn, SourceError::MoveUnsupported)];
    assert_eq!(done, Pass { moved: 1, failed });
    assert_eq!((good.left(), bad.left()), (vec![], vec![1]));
    Ok(())
}

/// La tâche suit le réglage relu à chaque passage : « jamais », elle n'ouvre même pas la boîte. Une panne qui dure
/// s'écrit une fois, et de nouveau après une réparation.
#[tokio::test]
async fn ac_p2_t16_task_follows_the_setting() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool, "support", 1).await?;
    let app = app_pool(&pool).await?;
    let live = Live::new(ServiceSettings::default());
    let (capture, _guard) = support::Capture::install();
    let mut bad = Fake::new([1])?;
    bad.refuses = Some(SourceError::MoveUnsupported);
    let good = Fake::new([1])?;
    let turn = Mutex::new(0);
    // Deux passages refusés, un réussi, un refusé.
    let connect = |_: &MailboxConfig| {
        let mut turn = turn.lock().map_err(|_| SourceError::Protocol)?;
        *turn += 1;
        Ok(Shared(if *turn == 3 { &good } else { &bad }))
    };
    let mut pause = FakePause::new(4);
    run(&app, &live, connect, &good.clock, &mut pause).await;
    assert_eq!(pause.asked, [MAILBOX_ARCHIVE_PERIOD; 4]);
    assert_eq!(good.left(), [0; 0], "24 mois sans rien enregistrer");
    let failed = capture.messages("archivage impossible pour une boîte : ses vieux emails restent dans la réception");
    let named = |line: &std::collections::BTreeMap<String, String>| {
        (line.get("mailbox").cloned(), line.get("code").cloned(), line.get("level").cloned())
    };
    let expected = (Some(id.to_string()), Some(r#""move_unsupported""#.to_owned()), Some("WARN".to_owned()));
    assert_eq!(failed.iter().map(named).collect::<Vec<_>>(), [expected.clone(), expected]);

    sqlx::query("UPDATE service_settings SET mailbox_archive_months = 0, auto_close_hours = 0, raw_days = 0, sent_file_days = 0")
        .execute(&pool)
        .await?;
    let asked = |fake: &Fake| fake.asked.lock().map(|asked| asked.len()).unwrap_or_default();
    let before = asked(&bad);
    run(&app, &live, |_: &MailboxConfig| Ok(Shared(&bad)), &bad.clock, &mut FakePause::new(1)).await;
    assert_eq!(asked(&bad), before, "jamais : la boîte n'est pas ouverte");
    Ok(())
}

/// Le passage laisse sa ligne au journal ; base illisible : un avertissement, et la boîte n'est pas touchée.
#[tokio::test]
async fn ac_p2_t16_pass_is_logged() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool, "support", 2).await?;
    let app = app_pool(&pool).await?;
    let live = Live::new(ServiceSettings::default());
    let (capture, _guard) = support::Capture::install();
    let good = Fake::new([1, 2])?;
    run(&app, &live, |_: &MailboxConfig| Ok(Shared(&good)), &good.clock, &mut FakePause::new(1)).await;
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 2, "archivage")]);
    sqlx::query("REVOKE SELECT ON inbound_copies FROM app_rw").execute(&pool).await?;
    let kept = Fake::new([1, 2])?;
    run(&app, &live, |_: &MailboxConfig| Ok(Shared(&kept)), &kept.clock, &mut FakePause::new(1)).await;
    assert_eq!(capture.passes(), [support::pass_line("WARN", "failed", 0, "archivage")]);
    assert_eq!(kept.left(), [1, 2]);
    Ok(())
}
