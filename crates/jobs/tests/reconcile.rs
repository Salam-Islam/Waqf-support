//! P2-T10b : tâche du rapprochement permanent (`jobs::reconcile`). Fausse boîte en mémoire, base jetable, rôle
//! `app_rw`. Données inventées, domaines `example.*`.

mod support;

use std::sync::Mutex;

use domain::ids::MailboxId;
use domain::limits::{RECONCILE_KEEP, RECONCILE_PERIOD, RECONCILE_POLL_INTERVAL};
use domain::mailbox::{ImapUid, MailFolder, SourceError, UidValidity};
use domain::ports::MailboxListing;
use domain::reconcile::Listing;
use domain::timestamp::Timestamp;
use jobs::reconcile::{Verdict, pass, run};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::mailboxes::MailboxConfig;
use store::reconcile::Latest;

type Error = Box<dyn std::error::Error>;
type TestResult = Result<(), Error>;

const T0: i64 = 1_796_205_600_000_000;

fn clock(after: std::time::Duration) -> Result<testkit::FakeClock, Error> {
    Ok(testkit::FakeClock::new(Timestamp::from_unix_micros(T0)?.checked_add(after)?))
}

/// Fausse boîte : le même contenu pour chaque dossier, ou la même erreur ; garde les dossiers demandés.
struct Fake {
    listed: Result<Vec<u32>, SourceError>,
    asked: Mutex<Vec<MailFolder>>,
}

struct Shared<'a>(&'a Fake);

impl MailboxListing for Shared<'_> {
    async fn list_since(&mut self, folder: MailFolder, _since: Timestamp) -> Result<Listing, SourceError> {
        if let Ok(mut asked) = self.0.asked.lock() {
            asked.push(folder);
        }
        let uids = self.0.listed.clone()?;
        Ok(Listing {
            uid_validity: UidValidity::new(7).ok_or(SourceError::Protocol)?,
            emails: uids.into_iter().filter_map(ImapUid::new).map(|uid| (uid, None)).collect(),
        })
    }
}

async fn app_pool(pool: &PgPool) -> Result<PgPool, Error> {
    let options = pool.connect_options().as_ref().clone().options([("role", "app_rw")]);
    Ok(PgPoolOptions::new().max_connections(2).connect_with(options).await?)
}

/// Une boîte activée en `mode`, relevée jusqu'à l'UID 2 de sa réception (UIDVALIDITY 7), avec l'UID 1 inscrit.
async fn mailbox(pool: &PgPool, mode: &str) -> Result<MailboxId, Error> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, uid_validity, last_uid, send_mode)
         VALUES ('support@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-support', 7, 2, $1) RETURNING id::text",
    )
    .bind(mode)
    .fetch_one(pool)
    .await?;
    sqlx::query(
        "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, reject_reason, size_bytes)
         VALUES ($1::uuid, 'inbox', 7, 1, 'rejected', 'too_large', 99999999)",
    )
    .bind(&id)
    .execute(pool)
    .await?;
    Ok(MailboxId::parse(&id)?)
}

async fn reports(pool: &PgPool) -> Result<Vec<(String, Option<String>, i32, i32)>, Error> {
    Ok(sqlx::query_as("SELECT outcome, failure, listed, missing FROM reconcile_reports ORDER BY ran_at, id")
        .fetch_all(pool)
        .await?)
}

/// Un passage écrit le rapport de la boîte : l'UID 2, dépassé par la relève sans être inscrit, est un écart ; le
/// verdict le dit. Les indésirables ne sont listés que si leur dossier est réglé.
#[tokio::test]
async fn ac_p2_t10_daily_report_finds_the_missing_email() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool, "live").await?;
    let app = app_pool(&pool).await?;
    let fake = Fake { listed: Ok(vec![1, 2, 3]), asked: Mutex::new(Vec::new()) };
    let done = pass(&app, |_: &MailboxConfig| Ok(Shared(&fake)), &clock(std::time::Duration::ZERO)?).await?;
    assert_eq!((done.reports, done.latest), (1, Latest { with_gaps: 1, failed: 0 }));
    assert_eq!(reports(&pool).await?, [("done".into(), None, 3, 1)]);
    assert_eq!(fake.asked.lock().map(|a| a.clone()).unwrap_or_default(), [MailFolder::Inbox]);
    let gap: (String, i64) =
        sqlx::query_as("SELECT kind, uid FROM reconcile_gaps WHERE kind = 'missing'").fetch_one(&pool).await?;
    assert_eq!(gap, ("missing".into(), 2));
    Ok(())
}

/// Une boîte injoignable donne un rapport impossible, avec son code : c'est une alerte, et il est retenté au passage
/// suivant (une heure plus tard), pas le lendemain.
#[tokio::test]
async fn ac_p2_t10_unreachable_mailbox_is_an_alert() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool, "live").await?;
    let app = app_pool(&pool).await?;
    let down = Fake { listed: Err(SourceError::Unavailable), asked: Mutex::new(Vec::new()) };
    let done = pass(&app, |_: &MailboxConfig| Ok(Shared(&down)), &clock(std::time::Duration::ZERO)?).await?;
    assert_eq!(done.latest, Latest { with_gaps: 0, failed: 1 });
    let secret = |_: &MailboxConfig| Err::<Shared<'_>, _>(SourceError::SecretUnavailable);
    let done = pass(&app, secret, &clock(std::time::Duration::from_hours(1))?).await?;
    assert_eq!((done.reports, done.latest), (1, Latest { with_gaps: 0, failed: 1 }));
    assert_eq!(
        reports(&pool).await?,
        [
            ("failed".into(), Some("unavailable".into()), 0, 0),
            ("failed".into(), Some("secret_unavailable".into()), 0, 0)
        ]
    );
    Ok(())
}

/// Le rapprochement n'est pas réservé à la marche parallèle : la boîte rallumée (`live`) a toujours son rapport, une
/// fois par période, jamais deux.
#[tokio::test]
async fn ac_p2_t10_report_stays_on_after_switch_to_live() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool, "parallel").await?;
    let app = app_pool(&pool).await?;
    let fake = Fake { listed: Ok(vec![1]), asked: Mutex::new(Vec::new()) };
    let open = |_: &MailboxConfig| Ok(Shared(&fake));
    assert_eq!(pass(&app, open, &clock(std::time::Duration::ZERO)?).await?.reports, 1);
    sqlx::query("UPDATE mailboxes SET send_mode = 'live'").execute(&pool).await?;
    assert_eq!(pass(&app, open, &clock(std::time::Duration::from_hours(23))?).await?.reports, 0);
    assert_eq!(pass(&app, open, &clock(RECONCILE_PERIOD)?).await?.reports, 1);
    assert_eq!(reports(&pool).await?, [("done".into(), None, 1, 0), ("done".into(), None, 1, 0)]);
    Ok(())
}

/// Un rapport sans écart n'écrit rien au journal ; un rapport avec écart écrit une ligne d'erreur qui ne porte que
/// l'identifiant de la boîte et les nombres.
#[tokio::test]
async fn ac_p2_t10_gap_is_logged_only_when_found() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool, "live").await?;
    sqlx::query("DELETE FROM inbound_emails").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    let (capture, _guard) = support::Capture::install();
    let gap = "rapprochement : écart entre la boîte et le registre des emails reçus";
    let empty = Fake { listed: Ok(Vec::new()), asked: Mutex::new(Vec::new()) };
    let done = pass(&app, |_: &MailboxConfig| Ok(Shared(&empty)), &clock(std::time::Duration::ZERO)?).await?;
    assert_eq!((done.reports, done.latest), (1, Latest::default()));
    assert_eq!(capture.messages(gap), Vec::<support::Line>::new());
    let fake = Fake { listed: Ok(vec![1, 2]), asked: Mutex::new(Vec::new()) };
    pass(&app, |_: &MailboxConfig| Ok(Shared(&fake)), &clock(RECONCILE_PERIOD)?).await?;
    let fields = |line: &support::Line| line.keys().cloned().collect::<Vec<_>>();
    let lines = capture.messages(gap);
    assert_eq!(
        lines.iter().map(fields).collect::<Vec<_>>(),
        [["level", "mailbox", "message", "missing", "refused", "unprocessed"]]
    );
    assert_eq!(lines.first().and_then(|line| line.get("mailbox")), Some(&id.to_string()));
    assert_eq!(lines.first().and_then(|line| line.get("missing")), Some(&"2".to_owned()));
    Ok(())
}

/// Chaque passage purge les rapports plus vieux que `RECONCILE_KEEP` et le dit dans son bilan.
#[tokio::test]
async fn ac_p2_t10_pass_purges_old_reports() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool, "live").await?;
    let app = app_pool(&pool).await?;
    let fake = Fake { listed: Ok(vec![1]), asked: Mutex::new(Vec::new()) };
    let open = |_: &MailboxConfig| Ok(Shared(&fake));
    assert_eq!(pass(&app, open, &clock(std::time::Duration::ZERO)?).await?.purged, 0);
    let later = RECONCILE_KEEP.saturating_add(std::time::Duration::from_hours(1));
    let done = pass(&app, open, &clock(later)?).await?;
    assert_eq!((done.purged, done.reports), (1, 1));
    assert_eq!(reports(&pool).await?.len(), 1);
    Ok(())
}

/// Pause qui répond selon un script, et garde les délais demandés.
struct Scripted {
    delays: Vec<std::time::Duration>,
    answers: Vec<bool>,
}

impl jobs::reception::Pause for Scripted {
    fn pause(&mut self, delay: std::time::Duration) -> impl Future<Output = bool> + Send {
        self.delays.push(delay);
        assert!(self.delays.len() < 10, "la tâche ne s'arrête pas quand la pause le demande");
        let go = if self.answers.is_empty() { false } else { self.answers.remove(0) };
        std::future::ready(go)
    }
}

/// La tâche fait un passage par pause jusqu'à l'arrêt et publie le verdict ; un passage impossible (base fermée) est
/// publié comme une panne, sans perdre le dernier nombre de boîtes avec écart.
#[tokio::test]
async fn ac_p2_t10_task_runs_until_stop_and_publishes_the_verdict() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool, "live").await?;
    let app = app_pool(&pool).await?;
    let fake = Fake { listed: Ok(vec![1, 2]), asked: Mutex::new(Vec::new()) };
    let open = |_: &MailboxConfig| Ok(Shared(&fake));
    let verdict = Verdict::default();
    let (capture, _guard) = support::Capture::install();
    let mut pause = Scripted { delays: Vec::new(), answers: vec![true] };
    run(&app, open, &clock(std::time::Duration::ZERO)?, &verdict, &mut pause).await;
    assert_eq!(pause.delays, [RECONCILE_POLL_INTERVAL, RECONCILE_POLL_INTERVAL]);
    // Le second passage n'a aucun rapport à faire : pas de ligne (`pass_log`).
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 1, "rapprochement")]);
    assert_eq!((verdict.gaps(), verdict.broken()), (1, false));
    app.close().await;
    let mut pause = Scripted { delays: Vec::new(), answers: Vec::new() };
    run(&app, open, &clock(std::time::Duration::ZERO)?, &verdict, &mut pause).await;
    assert_eq!((verdict.gaps(), verdict.broken()), (1, true));
    Ok(())
}
