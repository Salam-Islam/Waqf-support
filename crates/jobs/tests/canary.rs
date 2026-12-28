//! P2-T17b : tâche de l'email canari (`jobs::canary`). Faux expéditeur en mémoire, base jetable, rôle `app_rw`.
//! Données inventées, domaines `example.*`.

mod support;

use std::path::Path;
use std::sync::Mutex;

use domain::ConversationPrefix;
use domain::canary::ProbeToken;
use domain::ids::MailboxId;
use domain::limits::{CANARY_KEEP, CANARY_MAX_DELAY, CANARY_PERIOD, CANARY_TOKEN_BYTES};
use domain::mailbox::{MailFolder, UidValidity};
use domain::ports::{OutboundMail, OutgoingMail, SecretRngError, SendFailure};
use domain::timestamp::Timestamp;
use jobs::canary::{Pass, Verdict, pass, recovered, should_alert};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::send::MailboxSmtp;

type Error = Box<dyn std::error::Error>;
type TestResult = Result<(), Error>;

const T0: i64 = 1_796_205_600_000_000;

fn at(after: std::time::Duration) -> Result<Timestamp, Error> {
    Ok(Timestamp::from_unix_micros(T0)?.checked_add(after)?)
}

fn fixed(after: std::time::Duration) -> Result<testkit::FakeClock, Error> {
    Ok(testkit::FakeClock::new(at(after)?))
}

/// Faux serveur : répond selon `script` (puis succès) et garde chaque message présenté.
struct Fake {
    script: Mutex<Vec<Result<(), SendFailure>>>,
    sent: Mutex<Vec<OutgoingMail>>,
}

impl Fake {
    fn new(script: Vec<Result<(), SendFailure>>) -> Self {
        Self { script: Mutex::new(script), sent: Mutex::new(Vec::new()) }
    }
    fn calls(&self) -> Vec<OutgoingMail> {
        self.sent.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

struct Shared<'a>(&'a Fake);

impl OutboundMail for Shared<'_> {
    async fn send(&self, mail: &OutgoingMail) -> Result<(), SendFailure> {
        if let Ok(mut sent) = self.0.sent.lock() {
            sent.push(mail.clone());
        }
        let mut script = self.0.script.lock().map_err(|_| SendFailure::Network)?;
        if script.is_empty() { Ok(()) } else { script.remove(0) }
    }
}

/// Jetons de test : l'octet `n`, répété, pour la n-ième sonde.
fn counting() -> impl FnMut() -> Result<ProbeToken, SecretRngError> {
    let mut n = 0_u8;
    move || {
        n += 1;
        Ok(ProbeToken::from_bytes([n; CANARY_TOKEN_BYTES]))
    }
}

async fn app_pool(pool: &PgPool) -> Result<PgPool, Error> {
    let options = pool.connect_options().as_ref().clone().options([("role", "app_rw")]);
    Ok(PgPoolOptions::new().max_connections(2).connect_with(options).await?)
}

async fn mailbox(pool: &PgPool) -> Result<MailboxId, Error> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('support@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-support') RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    Ok(MailboxId::parse(&id)?)
}

async fn hashes(pool: &PgPool) -> Result<Vec<Vec<u8>>, Error> {
    Ok(sqlx::query_scalar("SELECT token_hash FROM canary_probes ORDER BY sent_at, id").fetch_all(pool).await?)
}

/// Une sonde part de la boîte vers elle-même, inscrite en base par son empreinte ; la suivante ne part qu'une période
/// entière plus tard. Une boîte désactivée n'envoie rien.
#[tokio::test]
async fn ac_p2_t17_one_probe_per_mailbox_per_period() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
         VALUES ('ancienne@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-ancienne', false)",
    )
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(Vec::new());
    let open = |_: &MailboxSmtp| Ok(Shared(&fake));
    let mut tokens = counting();
    let second = std::time::Duration::from_secs(1);
    assert_eq!(
        pass(&app, open, &mut tokens, &fixed(std::time::Duration::ZERO)?).await?,
        Pass { sent: 1, ..Pass::default() }
    );
    let calls = fake.calls();
    let [mail] = calls.as_slice() else { return Err("un envoi attendu".into()) };
    assert_eq!((mail.from.as_str(), mail.to.as_str()), ("support@example.org", "support@example.org"));
    let first = ProbeToken::from_bytes([1; CANARY_TOKEN_BYTES]);
    assert!(String::from_utf8(mail.raw.clone())?.contains(&"01".repeat(CANARY_TOKEN_BYTES)), "jeton dans le sujet");
    assert_eq!(hashes(&pool).await?, [Sha256::digest(first.as_bytes()).to_vec()]);
    assert_eq!(pass(&app, open, &mut tokens, &fixed(CANARY_PERIOD - second)?).await?.sent, 0, "trop tôt");
    assert_eq!(pass(&app, open, &mut tokens, &fixed(CANARY_PERIOD)?).await?.sent, 1);
    assert_eq!(fake.calls().len(), 2);
    assert_eq!(hashes(&pool).await?.len(), 2);
    Ok(())
}

/// Bout en bout : la sonde composée et « envoyée » est déposée dans la boîte, relevée, traitée ; elle est reconnue,
/// n'ouvre aucune conversation, et le canari reste sain une fois son délai passé.
#[tokio::test]
async fn ac_p2_t17_probe_sent_then_received_keeps_the_canary_healthy() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(Vec::new());
    let open = |_: &MailboxSmtp| Ok(Shared(&fake));
    let mut tokens = counting();
    pass(&app, open, &mut tokens, &fixed(std::time::Duration::ZERO)?).await?;
    let raw = fake.calls().into_iter().next().ok_or("un envoi attendu")?.raw;

    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("canary").join("round-trip");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    let blobs = store::blobs::FsBlobStore::open(&dir)?;
    let mut source = mail::MemorySource::new(UidValidity::new(7).ok_or("UIDVALIDITY nulle")?);
    source.deliver(MailFolder::Inbox, raw)?;
    jobs::reception::ingest_once(&mut source, &blobs, &pool, id, MailFolder::Inbox).await?;
    let boxes = store::mailboxes::enabled(&pool).await?;
    let prefix = ConversationPrefix::parse("WS")?;
    let minute = std::time::Duration::from_secs(60);
    let settings = jobs::processing::Settings {
        prefix: &prefix,
        keys: None,
        acks: store::ack::AutoAcks::Off,
        flood: &jobs::ack::FloodAlert::default(),
    };
    let done = jobs::processing::process_batch(&pool, &blobs, &boxes, settings, at(minute)?, || false).await?;
    assert_eq!(done.probes, 1, "{done:?}");
    let conversations: i64 = sqlx::query_scalar("SELECT count(*) FROM conversations").fetch_one(&pool).await?;
    assert_eq!(conversations, 0);
    assert_eq!(
        pass(&app, open, &mut tokens, &fixed(CANARY_MAX_DELAY)?).await?,
        Pass::default(),
        "revenue : rien à signaler"
    );
    Ok(())
}

/// Un envoi qui échoue (serveur, ou secret refusé à l'ouverture) laisse la sonde inscrite et jamais vue : une fois le
/// délai passé, la boîte est en perte. Aucun renvoi de cette sonde ; la suivante part à l'heure prévue.
#[tokio::test]
async fn ac_p2_t17_failed_send_becomes_a_lost_probe() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![Err(SendFailure::Transient { code: Some(451) })]);
    let open = |_: &MailboxSmtp| Ok(Shared(&fake));
    let mut tokens = counting();
    let second = std::time::Duration::from_secs(1);
    let first = pass(&app, open, &mut tokens, &fixed(std::time::Duration::ZERO)?).await?;
    assert_eq!(first, Pass { send_failed: 1, ..Pass::default() });
    assert_eq!(hashes(&pool).await?.len(), 1, "inscrite avant l'envoi");
    assert_eq!(
        pass(&app, open, &mut tokens, &fixed(CANARY_MAX_DELAY - second)?).await?,
        Pass::default(),
        "encore dans le délai"
    );
    assert_eq!(pass(&app, open, &mut tokens, &fixed(CANARY_MAX_DELAY)?).await?, Pass { lost: 1, ..Pass::default() });
    assert_eq!(fake.calls().len(), 1, "jamais renvoyée");
    let refused = |_: &MailboxSmtp| Err::<Shared<'_>, _>(SendFailure::Tls);
    let next = pass(&app, refused, &mut tokens, &fixed(CANARY_PERIOD)?).await?;
    assert_eq!(next, Pass { send_failed: 1, lost: 1, ..Pass::default() });
    assert_eq!(hashes(&pool).await?.len(), 2);
    Ok(())
}

/// Sans jeton (source d'aléa indisponible), rien n'est inscrit ni envoyé, et le passage rend l'erreur.
#[tokio::test]
async fn ac_p2_t17_no_token_no_probe() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(Vec::new());
    let open = |_: &MailboxSmtp| Ok(Shared(&fake));
    let none = || Err(SecretRngError::Unavailable);
    let done = pass(&app, open, none, &fixed(std::time::Duration::ZERO)?).await?;
    assert_eq!(done, Pass { unrecorded: 1, ..Pass::default() });
    assert!(done.broken(), "une sonde due non inscrite : le canari est en panne");
    assert!(!Pass { sent: 1, send_failed: 1, lost: 1, purged: 1, unrecorded: 0 }.broken());
    assert!(hashes(&pool).await?.is_empty());
    assert!(fake.calls().is_empty());
    Ok(())
}

/// La panne d'une boîte (ici : pas de jeton pour la première) n'empêche ni la sonde ni le verdict de la suivante.
#[tokio::test]
async fn ac_p2_t17_one_failing_mailbox_does_not_stop_the_others() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('aide@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-aide')",
    )
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(Vec::new());
    let open = |_: &MailboxSmtp| Ok(Shared(&fake));
    let mut calls = 0_u8;
    let tokens = || {
        calls += 1;
        if calls == 1 {
            Err(SecretRngError::Unavailable)
        } else {
            Ok(ProbeToken::from_bytes([calls; CANARY_TOKEN_BYTES]))
        }
    };
    let done = pass(&app, open, tokens, &fixed(std::time::Duration::ZERO)?).await?;
    assert_eq!(done, Pass { sent: 1, unrecorded: 1, ..Pass::default() });
    assert_eq!(hashes(&pool).await?.len(), 1);
    assert_eq!(fake.calls().len(), 1);
    Ok(())
}

/// P2-T37b : éteint à l'écran, aucune sonde ne part et rien ne reste en alerte ; rallumé, la tâche reprend sans redémarrer.
#[tokio::test]
async fn ac_p2_t37_canary_follows_the_screen() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(Vec::new());
    let open = |_: &MailboxSmtp| Ok(Shared(&fake));
    let (clock, verdict) = (fixed(std::time::Duration::ZERO)?, Verdict::default());
    verdict.set(2, true);
    let mut pause = Scripted { delays: Vec::new(), answers: Vec::new() };
    jobs::canary::run(&app, || false, open, counting(), &clock, &verdict, &mut pause).await;
    assert_eq!((fake.calls().len(), verdict.lost(), verdict.broken()), (0, 0, false));
    // Lu à chaque passage : éteint au premier, allumé ensuite.
    let reads = std::cell::Cell::new(0);
    let on = || reads.replace(reads.get() + 1) > 0;
    let mut pause = Scripted { delays: Vec::new(), answers: vec![true] };
    jobs::canary::run(&app, on, open, counting(), &clock, &verdict, &mut pause).await;
    assert_eq!(fake.calls().len(), 1);
    Ok(())
}

/// Passage impossible (base fermée) : la tâche le publie comme une panne du canari, sans perdre le dernier nombre de
/// boîtes en perte, et continue jusqu'à l'arrêt. Un passage réussi efface la panne.
#[tokio::test]
async fn ac_p2_t17_failed_pass_is_published_as_broken() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(Vec::new());
    let open = |_: &MailboxSmtp| Ok(Shared(&fake));
    let clock = fixed(std::time::Duration::ZERO)?;
    let verdict = Verdict::default();
    verdict.set(0, true);
    let mut pause = Scripted { delays: Vec::new(), answers: Vec::new() };
    jobs::canary::run(&app, || true, open, counting(), &clock, &verdict, &mut pause).await;
    assert_eq!((verdict.lost(), verdict.broken()), (0, false), "passage réussi : la panne est effacée");
    verdict.set(3, false);
    app.close().await;
    let mut pause = Scripted { delays: Vec::new(), answers: vec![true] };
    jobs::canary::run(&app, || true, open, counting(), &clock, &verdict, &mut pause).await;
    assert_eq!((verdict.lost(), verdict.broken()), (3, true));
    assert_eq!(pause.delays.len(), 2, "la tâche continue malgré la panne");
    Ok(())
}

/// Chaque passage purge les sondes plus vieilles que `CANARY_KEEP`.
#[tokio::test]
async fn ac_p2_t17_pass_purges_old_probes() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(Vec::new());
    let open = |_: &MailboxSmtp| Ok(Shared(&fake));
    let mut tokens = counting();
    pass(&app, open, &mut tokens, &fixed(std::time::Duration::ZERO)?).await?;
    let later = pass(&app, open, &mut tokens, &fixed(CANARY_KEEP + CANARY_PERIOD)?).await?;
    assert_eq!((later.sent, later.purged), (1, 1));
    assert_eq!(hashes(&pool).await?.len(), 1);
    Ok(())
}

/// L'alerte s'écrit à la première perte, quand le nombre de boîtes en perte change, et à chaque nouvelle sonde tant
/// que la perte dure ; jamais sans perte, et pas à chaque passage.
#[test]
fn ac_p2_t17_alert_on_change_then_once_per_probe() {
    let lost = |lost, sent| Pass { lost, sent, ..Pass::default() };
    assert!(should_alert(&lost(1, 0), 0), "première perte");
    assert!(!should_alert(&lost(1, 0), 1), "même perte, pas de nouvelle sonde");
    assert!(should_alert(&lost(1, 1), 1), "rappel à la sonde suivante");
    assert!(should_alert(&lost(2, 0), 1), "une boîte de plus");
    assert!(should_alert(&lost(1, 0), 2), "une boîte de moins, il en reste");
    assert!(!should_alert(&lost(0, 1), 0), "aucune perte");
    assert!(!should_alert(&lost(0, 0), 1), "revenu à la normale");
    assert!(should_alert(&Pass { lost: 1, send_failed: 1, ..Pass::default() }, 1), "rappel même si l'envoi échoue");
    assert!(recovered(&lost(0, 0), 1), "retour à la normale annoncé");
    assert!(!recovered(&lost(0, 0), 0), "déjà sain");
    assert!(!recovered(&lost(1, 0), 2), "il reste une perte");
}

/// Pause simulée : note les délais et rend les réponses de `answers`, puis demande l'arrêt.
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

/// La tâche fait un passage par pause jusqu'à l'arrêt et publie le verdict : ici une sonde ancienne jamais revenue.
#[tokio::test]
async fn ac_p2_t17_task_runs_until_stop_and_publishes_the_verdict() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool).await?;
    let app = app_pool(&pool).await?;
    let old = ProbeToken::from_bytes([200; CANARY_TOKEN_BYTES]);
    store::canary::record_sent(&app, id, &old, at(std::time::Duration::ZERO)?).await?;
    let fake = Fake::new(Vec::new());
    let open = |_: &MailboxSmtp| Ok(Shared(&fake));
    let clock = testkit::FakeClock::new(at(CANARY_PERIOD)?);
    let verdict = Verdict::default();
    assert_eq!(verdict.lost(), 0);
    let mut pause = Scripted { delays: Vec::new(), answers: vec![true] };
    jobs::canary::run(&app, || true, open, counting(), &clock, &verdict, &mut pause).await;
    let poll = domain::limits::CANARY_POLL_INTERVAL;
    assert_eq!(pause.delays, [poll, poll], "deux passages, puis l'arrêt");
    assert_eq!(fake.calls().len(), 1, "une sonde due au premier passage, aucune au second");
    assert_eq!((verdict.lost(), verdict.broken()), (1, false));
    Ok(())
}

/// P2-T19 : un passage qui envoie une sonde écrit sa ligne ; un passage sans rien à faire n'écrit rien ; un passage
/// impossible écrit la sienne en avertissement.
#[tokio::test]
async fn ac_p2_t19_canary_pass_writes_its_line() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(Vec::new());
    let open = |_: &MailboxSmtp| Ok(Shared(&fake));
    let clock = fixed(std::time::Duration::ZERO)?;
    let verdict = Verdict::default();
    let (capture, _guard) = support::Capture::install();
    let mut pause = Scripted { delays: Vec::new(), answers: vec![true] };
    jobs::canary::run(&app, || true, open, counting(), &clock, &verdict, &mut pause).await;
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 1, "canari")], "deux passages, une seule sonde");
    app.close().await;
    let mut pause = Scripted { delays: Vec::new(), answers: Vec::new() };
    jobs::canary::run(&app, || true, open, counting(), &clock, &verdict, &mut pause).await;
    assert_eq!(capture.passes(), [support::pass_line("WARN", "failed", 0, "canari")]);
    Ok(())
}

/// P2-T10a : en marche parallèle (envoi des réponses coupé), le canari continue : il s'envoie de la boîte à la boîte,
/// sans toucher personne, et c'est lui qui prouve que le chemin de réception tient pendant l'essai.
#[tokio::test]
async fn ac_p2_t10_canary_still_probes_a_parallel_mailbox() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    sqlx::query("UPDATE mailboxes SET send_mode = 'parallel'").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(Vec::new());
    let open = |_: &MailboxSmtp| Ok(Shared(&fake));
    let sent = pass(&app, open, &mut counting(), &fixed(std::time::Duration::ZERO)?).await?.sent;
    assert_eq!((sent, fake.calls().len()), (1, 1));
    Ok(())
}

/// Boîte au mot de passe refusé par une annonce : son prochain essai est dans une heure (`minutes` après `T0`).
async fn refused_until(pool: &PgPool, minutes: i64) -> TestResult {
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload, attempts, send_error, next_attempt_at)
         VALUES ('notify_agent', 'n:1', '{}', 1, 'smtp_transient:535',
                 'epoch'::timestamptz + $1 * interval '1 microsecond')",
    )
    .bind(T0 + minutes * 60_000_000)
    .execute(pool)
    .await?;
    Ok(())
}

/// Mot de passe refusé à une réponse ou à une annonce de la même boîte : la sonde n'ajoute pas son essai. Inscrite et pas
/// partie, elle compte comme perdue : le canari alerte quand même.
#[tokio::test]
async fn ac_p2_t17_probe_waits_for_a_refused_password() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let app = app_pool(&pool).await?;
    refused_until(&pool, 60).await?;
    let fake = Fake::new(Vec::new());
    let open = |_: &MailboxSmtp| Ok(Shared(&fake));
    let mut tokens = counting();
    let first = pass(&app, open, &mut tokens, &fixed(std::time::Duration::ZERO)?).await?;
    assert_eq!(first, Pass { send_failed: 1, ..Pass::default() });
    assert!(fake.calls().is_empty());
    assert_eq!(pass(&app, open, &mut tokens, &fixed(CANARY_MAX_DELAY)?).await?.lost, 1);
    assert_eq!(pass(&app, open, &mut tokens, &fixed(CANARY_PERIOD)?).await?.sent, 1);
    Ok(())
}
