//! P2-T10b : tâche du rapprochement permanent (`jobs::reconcile`). Fausse boîte en mémoire, base jetable, rôle
//! `app_rw`. Données inventées, domaines `example.*`.

mod support;

use std::sync::Mutex;

use domain::ids::MailboxId;
use domain::limits::{
    RECONCILE_KEEP, RECONCILE_MAX_SPAN, RECONCILE_OVERLAP, RECONCILE_PASS_BUDGET, RECONCILE_PERIOD,
    RECONCILE_POLL_INTERVAL,
};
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

/// Fausse boîte : le même contenu pour chaque dossier, ou la même erreur ; garde les dossiers demandés et le début de
/// chaque période demandée. `junk` : erreur propre au dossier des indésirables.
struct Fake {
    listed: Result<Vec<u32>, SourceError>,
    /// Arrivée de chaque email listé (T0 par défaut ; hors bornes : inconnue).
    arrived: i64,
    /// UIDVALIDITY des dossiers (7 par défaut).
    validity: u32,
    /// Plus grand UID du dossier (UIDNEXT − 1), s'il est donné.
    top: Option<u32>,
    junk: Option<SourceError>,
    asked: Mutex<Vec<MailFolder>>,
    since: Mutex<Vec<Timestamp>>,
}

impl Fake {
    fn new(listed: Result<Vec<u32>, SourceError>) -> Self {
        Self {
            listed,
            arrived: T0,
            validity: 7,
            top: None,
            junk: None,
            asked: Mutex::new(Vec::new()),
            since: Mutex::new(Vec::new()),
        }
    }
}

struct Shared<'a>(&'a Fake);

impl MailboxListing for Shared<'_> {
    async fn list_since(&mut self, folder: MailFolder, since: Timestamp) -> Result<Listing, SourceError> {
        if let Ok(mut asked) = self.0.asked.lock() {
            asked.push(folder);
        }
        if let Ok(mut asked) = self.0.since.lock() {
            asked.push(since);
        }
        if let (MailFolder::Junk, Some(error)) = (folder, self.0.junk) {
            return Err(error);
        }
        let uids = self.0.listed.clone()?;
        let arrived = Timestamp::from_unix_micros(self.0.arrived).ok();
        Ok(Listing {
            uid_validity: UidValidity::new(self.0.validity).ok_or(SourceError::Protocol)?,
            last_uid: self.0.top.and_then(ImapUid::new),
            emails: uids.into_iter().filter_map(ImapUid::new).map(|uid| (uid, None, arrived)).collect(),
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
        "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, reject_reason, size_bytes, received_at)
         VALUES ($1::uuid, 'inbox', 7, 1, 'rejected', 'too_large', 99999999, to_timestamp($2::bigint / 1000000.0))",
    )
    .bind(&id)
    .bind(T0)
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
    let fake = Fake::new(Ok(vec![1, 2, 3]));
    let done = pass(&app, |_: &MailboxConfig| Ok(Shared(&fake)), &clock(std::time::Duration::ZERO)?).await?;
    assert_eq!(
        (done.reports, done.latest),
        (1, Latest { with_gaps: 1, failed: 0, partial: 0, waiting: 0, overdue: 0 })
    );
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
    let down = Fake::new(Err(SourceError::Unavailable));
    let done = pass(&app, |_: &MailboxConfig| Ok(Shared(&down)), &clock(std::time::Duration::ZERO)?).await?;
    assert_eq!(done.latest, Latest { with_gaps: 0, failed: 1, partial: 0, waiting: 0, overdue: 0 });
    let secret = |_: &MailboxConfig| Err::<Shared<'_>, _>(SourceError::SecretUnavailable);
    let done = pass(&app, secret, &clock(std::time::Duration::from_hours(1))?).await?;
    assert_eq!(
        (done.reports, done.latest),
        (1, Latest { with_gaps: 0, failed: 1, partial: 0, waiting: 0, overdue: 0 })
    );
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
    let fake = Fake::new(Ok(vec![1]));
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
    let empty = Fake::new(Ok(Vec::new()));
    let done = pass(&app, |_: &MailboxConfig| Ok(Shared(&empty)), &clock(std::time::Duration::ZERO)?).await?;
    assert_eq!((done.reports, done.latest), (1, Latest::default()));
    assert_eq!(capture.messages(gap), Vec::<support::capture::Line>::new());
    let fake = Fake::new(Ok(vec![1, 2]));
    pass(&app, |_: &MailboxConfig| Ok(Shared(&fake)), &clock(RECONCILE_PERIOD)?).await?;
    let fields = |line: &support::capture::Line| line.keys().cloned().collect::<Vec<_>>();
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
    let fake = Fake::new(Ok(vec![1]));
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
    let fake = Fake::new(Ok(vec![1, 2]));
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
    let mut pause = Scripted { delays: Vec::new(), answers: vec![true; 7] };
    run(&app, open, &clock(std::time::Duration::ZERO)?, &verdict, &mut pause).await;
    assert_eq!((verdict.gaps(), verdict.broken()), (1, true));
    // Serveur redémarré : la base arrive après. Une base qui reste en panne est redemandée de moins en moins souvent.
    assert_eq!(pause.delays, [1, 2, 4, 8, 16, 32, 60, 60].map(std::time::Duration::from_mins));
    Ok(())
}

async fn report_counts(pool: &PgPool) -> Result<Vec<(i32, i32, bool)>, Error> {
    Ok(sqlx::query_as("SELECT missing, unprocessed, partial FROM reconcile_reports ORDER BY ran_at, id")
        .fetch_all(pool)
        .await?)
}

/// Frontière entre deux rapports : un email stocké une demi-heure avant un rapport est encore dans sa grâce ; resté
/// sans issue, le rapport suivant le voit (sa période commence avant le précédent).
#[tokio::test]
async fn ac_p2_t10_email_just_before_a_report_is_seen_by_the_next() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool, "live").await?;
    sqlx::query(
        "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes, received_at)
         VALUES ($1::uuid, 'inbox', 7, 2, 'stored', sha256('late'), 2048, to_timestamp($2::bigint / 1000000.0 - 1800))",
    )
    .bind(id.to_string())
    .bind(T0)
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(Ok(vec![1, 2]));
    let open = |_: &MailboxConfig| Ok(Shared(&fake));
    pass(&app, open, &clock(std::time::Duration::ZERO)?).await?;
    pass(&app, open, &clock(RECONCILE_PERIOD)?).await?;
    assert_eq!(report_counts(&pool).await?, [(0, 0, false), (0, 1, false)]);
    Ok(())
}

/// Après une longue panne, le rapport ne remonte pas au-delà du plafond et dit qu'il est partiel.
#[tokio::test]
async fn ac_p2_t10_report_after_a_long_outage_is_partial() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool, "live").await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(Ok(vec![1]));
    let open = |_: &MailboxConfig| Ok(Shared(&fake));
    pass(&app, open, &clock(std::time::Duration::ZERO)?).await?;
    let later = std::time::Duration::from_hours(24 * 10);
    let done = pass(&app, open, &clock(later)?).await?;
    assert_eq!(done.latest.partial, 1);
    let floor = Timestamp::from_unix_micros(T0)?.checked_add(later)?.checked_sub(RECONCILE_MAX_SPAN)?;
    assert_eq!(fake.since.lock().map(|s| s.last().copied()).unwrap_or_default(), Some(floor));
    assert_eq!(report_counts(&pool).await?, [(0, 0, false), (0, 0, true)]);
    let covered: i64 = sqlx::query_scalar(
        "SELECT (extract(epoch FROM covered_from) * 1000000)::bigint FROM reconcile_reports ORDER BY ran_at DESC LIMIT 1",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(covered, floor.as_unix_micros());
    Ok(())
}

/// Trop d'emails dans les indésirables (inondation) : ce dossier est sauté, le rapport de la réception est fait, et
/// partiel ; il ne devient pas un rapport impossible.
#[tokio::test]
async fn ac_p2_t10_flooded_junk_does_not_cut_the_inbox_report() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool, "live").await?;
    sqlx::query("UPDATE mailboxes SET junk_folder = 'Junk'").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake { junk: Some(SourceError::TooMany), ..Fake::new(Ok(vec![1, 2])) };
    let done = pass(&app, |_: &MailboxConfig| Ok(Shared(&fake)), &clock(std::time::Duration::ZERO)?).await?;
    assert_eq!(done.latest, Latest { with_gaps: 1, failed: 0, partial: 1, waiting: 0, overdue: 0 });
    assert_eq!(reports(&pool).await?, [("done".into(), None, 2, 1)]);
    Ok(())
}

/// Un passage ne commence plus de boîte après `RECONCILE_PASS_BUDGET` : avec des boîtes lentes (ici 21 minutes
/// chacune), il s'arrête et laisse les autres au passage suivant, pour rester dans son battement.
#[tokio::test]
async fn ac_p2_t10_pass_stops_starting_mailboxes_after_its_budget() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool, "live").await?;
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('other@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-other')",
    )
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    let clock = clock(std::time::Duration::ZERO)?;
    let slow = |_: &MailboxConfig| {
        let _ = clock.advance(RECONCILE_PASS_BUDGET.saturating_add(std::time::Duration::from_mins(1)));
        Err::<Shared<'_>, _>(SourceError::Unavailable)
    };
    assert_eq!(pass(&app, slow, &clock).await?.reports, 1);
    assert_eq!(pass(&app, slow, &clock).await?.reports, 1);
    Ok(())
}

/// Au budget juste, le passage commence encore la boîte suivante (seul un dépassement l'arrête).
#[tokio::test]
async fn ac_p2_t10_pass_still_starts_a_mailbox_at_its_budget() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool, "live").await?;
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('other@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-other')",
    )
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    let clock = clock(std::time::Duration::ZERO)?;
    let slow = |_: &MailboxConfig| {
        let _ = clock.advance(RECONCILE_PASS_BUDGET);
        Err::<Shared<'_>, _>(SourceError::Unavailable)
    };
    assert_eq!(pass(&app, slow, &clock).await?.reports, 2);
    Ok(())
}

/// Fausse boîte « concurrente » : pendant sa lecture, une autre instance (horloge en avance d'une minute) inscrit le
/// rapport de la période.
struct Racing(PgPool);

impl MailboxListing for Racing {
    async fn list_since(&mut self, _folder: MailFolder, _since: Timestamp) -> Result<Listing, SourceError> {
        sqlx::query(
            "INSERT INTO reconcile_reports (mailbox_id, ran_at, outcome, covered_from)
             SELECT id, to_timestamp($1::bigint / 1000000.0 + 60), 'done', to_timestamp(0) FROM mailboxes",
        )
        .bind(T0)
        .execute(&self.0)
        .await
        .map_err(|_| SourceError::Protocol)?;
        Ok(Listing {
            uid_validity: UidValidity::new(7).ok_or(SourceError::Protocol)?,
            last_uid: None,
            emails: Vec::new(),
        })
    }
}

/// Un rapport déjà inscrit par un passage concurrent n'est ni inscrit deux fois ni compté.
#[tokio::test]
async fn ac_p2_t10_concurrent_report_is_not_counted() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool, "live").await?;
    let app = app_pool(&pool).await?;
    let done = pass(&app, |_: &MailboxConfig| Ok(Racing(pool.clone())), &clock(std::time::Duration::ZERO)?).await?;
    assert_eq!(done.reports, 0);
    assert_eq!(reports(&pool).await?.len(), 1);
    Ok(())
}

fn last_since(fake: &Fake) -> Option<Timestamp> {
    fake.since.lock().ok().and_then(|s| s.last().copied())
}

/// Frontière d'un dossier sauté : le rapport suivant repart du début de la période du rapport partiel (moins la marge),
/// pas de son heure ; l'alerte reste tant que le dossier n'est pas couvert.
#[tokio::test]
async fn ac_p2_t10_skipped_folder_holds_the_next_start() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool, "live").await?;
    sqlx::query("UPDATE mailboxes SET junk_folder = 'Junk'").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake { junk: Some(SourceError::TooMany), ..Fake::new(Ok(vec![1])) };
    let open = |_: &MailboxConfig| Ok(Shared(&fake));
    pass(&app, open, &clock(std::time::Duration::ZERO)?).await?;
    let done = pass(&app, open, &clock(RECONCILE_PERIOD)?).await?;
    let t0 = Timestamp::from_unix_micros(T0)?;
    let expected = t0.checked_sub(RECONCILE_PERIOD)?.checked_sub(RECONCILE_OVERLAP)?;
    assert_eq!(last_since(&fake), Some(expected));
    assert_eq!((done.latest.partial, done.latest.waiting), (1, 0));
    Ok(())
}

/// Frontière d'un email qui reste « pas encore relevé » (relève bloquée) : le rapport suivant repart de son arrivée, et
/// le dit (`waiting`) ; il ne sort pas de la période sans avoir été vérifié.
#[tokio::test]
async fn ac_p2_t10_pending_email_holds_the_next_start_and_alerts() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool, "live").await?;
    let app = app_pool(&pool).await?;
    let arrived = T0 - 3_600_000_000;
    let fake = Fake { arrived, ..Fake::new(Ok(vec![1, 2, 3])) };
    let open = |_: &MailboxConfig| Ok(Shared(&fake));
    pass(&app, open, &clock(std::time::Duration::ZERO)?).await?;
    let done = pass(&app, open, &clock(RECONCILE_PERIOD)?).await?;
    let expected = Timestamp::from_unix_micros(arrived)?.checked_sub(RECONCILE_OVERLAP)?;
    assert_eq!(last_since(&fake), Some(expected));
    assert_eq!(done.latest.waiting, 1);
    Ok(())
}

/// Famine : une boîte toujours en panne et lente ne passe pas chaque fois devant ; la suivante est tentée au passage
/// d'après.
#[tokio::test]
async fn ac_p2_t10_failing_mailbox_does_not_starve_the_others() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool, "live").await?;
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('other@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-other')",
    )
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    let clock = clock(std::time::Duration::ZERO)?;
    let slow = |_: &MailboxConfig| {
        let _ = clock.advance(RECONCILE_PASS_BUDGET.saturating_add(std::time::Duration::from_mins(1)));
        Err::<Shared<'_>, _>(SourceError::Unavailable)
    };
    pass(&app, slow, &clock).await?;
    pass(&app, slow, &clock).await?;
    let order: Vec<String> = sqlx::query_scalar(
        "SELECT b.address::text FROM reconcile_reports r JOIN mailboxes b ON b.id = r.mailbox_id ORDER BY r.ran_at",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(order, ["support@example.org", "other@example.org"]);
    Ok(())
}

/// Un email pas encore relevé sans date d'arrivée : le rapport suivant repart du plafond, partiel, et le passage ne
/// s'arrête pas (une erreur arrêterait le rapprochement de toutes les boîtes).
#[tokio::test]
async fn ac_p2_t10_pending_without_arrival_does_not_stop_the_pass() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool, "live").await?;
    let app = app_pool(&pool).await?;
    let fake = Fake { arrived: i64::MIN, ..Fake::new(Ok(vec![1, 3])) };
    let open = |_: &MailboxConfig| Ok(Shared(&fake));
    pass(&app, open, &clock(std::time::Duration::ZERO)?).await?;
    let done = pass(&app, open, &clock(RECONCILE_PERIOD)?).await?;
    assert_eq!((done.reports, done.latest.partial, done.latest.waiting), (1, 1, 1));
    let floor = Timestamp::from_unix_micros(T0)?.checked_add(RECONCILE_PERIOD)?.checked_sub(RECONCILE_MAX_SPAN)?;
    assert_eq!(last_since(&fake), Some(floor));
    Ok(())
}

/// Un email pas encore relevé finit par sortir de la recherche (`SINCE`) ; tant que la relève ne l'a pas dépassé,
/// l'alerte reste (`waiting`), et le rapport reste partiel.
#[tokio::test]
async fn ac_p2_t10_pending_out_of_the_search_still_alerts() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool, "live").await?;
    let app = app_pool(&pool).await?;
    let before = Fake { arrived: T0 - 3_600_000_000, ..Fake::new(Ok(vec![1, 3, 4])) };
    pass(&app, |_: &MailboxConfig| Ok(Shared(&before)), &clock(std::time::Duration::ZERO)?).await?;
    let after = Fake::new(Ok(vec![1]));
    let done =
        pass(&app, |_: &MailboxConfig| Ok(Shared(&after)), &clock(std::time::Duration::from_hours(120))?).await?;
    assert_eq!((done.latest.partial, done.latest.waiting), (1, 1));
    // Troisième rapport : le repère est reporté une seconde fois, avec son arrivée d'origine.
    let done =
        pass(&app, |_: &MailboxConfig| Ok(Shared(&after)), &clock(std::time::Duration::from_hours(144))?).await?;
    assert_eq!((done.latest.partial, done.latest.waiting), (1, 1));
    let pending: Vec<i32> =
        sqlx::query_scalar("SELECT pending FROM reconcile_reports ORDER BY ran_at").fetch_all(&pool).await?;
    assert_eq!(pending, [2, 1, 1]);
    let arrived: Vec<i64> = sqlx::query_scalar(
        "SELECT (extract(epoch FROM p.arrived) * 1000000)::bigint FROM reconcile_pending p
         JOIN reconcile_reports r ON r.id = p.report_id ORDER BY r.ran_at",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(arrived, [T0 - 3_600_000_000; 3]);
    Ok(())
}

/// Un dossier sauté après un dossier dont un email en attente est arrivé avant la période : le début suivant reste
/// cette arrivée (le plus ancien des deux), pas le début de la période.
#[tokio::test]
async fn ac_p2_t10_skipped_folder_keeps_an_older_pending() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool, "live").await?;
    sqlx::query("UPDATE mailboxes SET junk_folder = 'Junk'").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    let arrived = T0 - 30 * 3_600_000_000;
    let fake = Fake { arrived, junk: Some(SourceError::TooMany), ..Fake::new(Ok(vec![1, 3])) };
    let open = |_: &MailboxConfig| Ok(Shared(&fake));
    pass(&app, open, &clock(std::time::Duration::ZERO)?).await?;
    pass(&app, open, &clock(RECONCILE_PERIOD)?).await?;
    let expected = Timestamp::from_unix_micros(arrived)?.checked_sub(RECONCILE_OVERLAP)?;
    assert_eq!(last_since(&fake), Some(expected));
    Ok(())
}

/// Un dossier renuméroté (nouvelle UIDVALIDITY) dont l'email en attente est sorti de la recherche : l'alerte reste
/// tant que la relève n'a pas dépassé le plus grand UID du dossier sous la nouvelle numérotation, puis tombe.
#[tokio::test]
async fn ac_p2_t10_renumbered_folder_keeps_the_pending_alert() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool, "live").await?;
    let app = app_pool(&pool).await?;
    let before = Fake { arrived: T0 - 3_600_000_000, ..Fake::new(Ok(vec![1, 3])) };
    pass(&app, |_: &MailboxConfig| Ok(Shared(&before)), &clock(std::time::Duration::ZERO)?).await?;
    // Le dossier a 400 emails sous sa nouvelle numérotation ; l'email en attente en est un, hors de la recherche.
    let renumbered = Fake { validity: 8, top: Some(400), ..Fake::new(Ok(vec![])) };
    let open = |_: &MailboxConfig| Ok(Shared(&renumbered));
    let done = pass(&app, open, &clock(std::time::Duration::from_hours(120))?).await?;
    assert_eq!((done.latest.partial, done.latest.waiting), (1, 1));
    // Adoption partielle : la relève a lu les 20 premiers sous la nouvelle numérotation ; l'alerte reste.
    sqlx::query("UPDATE mailboxes SET uid_validity = 8, last_uid = 20").execute(&pool).await?;
    let done = pass(&app, open, &clock(std::time::Duration::from_hours(144))?).await?;
    assert_eq!(done.latest.waiting, 1);
    sqlx::query("UPDATE mailboxes SET last_uid = 400").execute(&pool).await?;
    let done = pass(&app, open, &clock(std::time::Duration::from_hours(168))?).await?;
    assert_eq!(done.latest.waiting, 0);
    Ok(())
}

/// Fausse boîte « pendant la relève » : pendant sa lecture, la relève dépasse l'UID 3 ; l'email 3 n'est plus listé.
struct Advancing(PgPool);

impl MailboxListing for Advancing {
    async fn list_since(&mut self, _folder: MailFolder, _since: Timestamp) -> Result<Listing, SourceError> {
        sqlx::query("UPDATE mailboxes SET last_uid = 3").execute(&self.0).await.map_err(|_| SourceError::Protocol)?;
        Ok(Listing {
            uid_validity: UidValidity::new(7).ok_or(SourceError::Protocol)?,
            last_uid: None,
            emails: Vec::new(),
        })
    }
}

/// Le repère du rapport précédent est relu avec le curseur, après la lecture de la boîte : une relève qui l'a dépassé
/// pendant cette lecture ne donne pas de fausse alerte `en_attente`.
#[tokio::test]
async fn ac_p2_t10_releve_during_the_listing_clears_the_mark() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool, "live").await?;
    let app = app_pool(&pool).await?;
    let before = Fake { arrived: T0 - 3_600_000_000, ..Fake::new(Ok(vec![1, 3])) };
    pass(&app, |_: &MailboxConfig| Ok(Shared(&before)), &clock(std::time::Duration::ZERO)?).await?;
    let done = pass(&app, |_: &MailboxConfig| Ok(Advancing(pool.clone())), &clock(RECONCILE_PERIOD)?).await?;
    assert_eq!(done.latest.waiting, 0);
    Ok(())
}

/// Un dossier sauté garde son propre repère, pas celui de l'autre dossier : ici, les indésirables (jamais relevés)
/// gardent le leur quand ils sont inondés, alors que la relève a dépassé celui de la réception.
#[tokio::test]
async fn ac_p2_t10_skipped_folder_keeps_its_own_mark() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool, "live").await?;
    sqlx::query("UPDATE mailboxes SET junk_folder = 'Junk'").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    let before = Fake { arrived: T0 - 3_600_000_000, ..Fake::new(Ok(vec![1, 3])) };
    pass(&app, |_: &MailboxConfig| Ok(Shared(&before)), &clock(std::time::Duration::ZERO)?).await?;
    sqlx::query("UPDATE mailboxes SET last_uid = 3").execute(&pool).await?;
    let flooded = Fake { junk: Some(SourceError::TooMany), ..Fake::new(Ok(vec![1, 3])) };
    let done = pass(&app, |_: &MailboxConfig| Ok(Shared(&flooded)), &clock(RECONCILE_PERIOD)?).await?;
    assert_eq!(done.latest.waiting, 1);
    let folders: Vec<String> = sqlx::query_scalar(
        "SELECT p.folder FROM reconcile_pending p JOIN reconcile_reports r ON r.id = p.report_id
         ORDER BY r.ran_at DESC LIMIT 1",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(folders, ["junk"]);
    Ok(())
}
