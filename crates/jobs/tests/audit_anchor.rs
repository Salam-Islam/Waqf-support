//! P2-T18 : tâche de l'empreinte d'audit (`jobs::audit_anchor`). Faux expéditeur en mémoire, base jetable ; le journal
//! se lit au rôle `app_ro`, le relevé s'écrit au rôle `app_rw`. Données inventées, domaines `example.*`.

mod support;

use std::sync::Mutex;
use std::time::Duration;

use domain::EmailAddress;
use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry};
use domain::limits::AUDIT_ANCHOR_PERIOD;
use domain::ports::{OutboundMail, OutgoingMail, SendFailure};
use domain::timestamp::Timestamp;
use jobs::audit_anchor::{Pass, Verdict, due, pass, run};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::send::MailboxSmtp;

type Error = Box<dyn std::error::Error>;
type TestResult = Result<(), Error>;

/// Dans le passé : la base refuse une empreinte datée de plus d'un jour après son horloge.
const T0: i64 = 1_764_583_200_000_000;

fn at(after: Duration) -> Result<Timestamp, Error> {
    Ok(Timestamp::from_unix_micros(T0)?.checked_add(after)?)
}

fn fixed(after: Duration) -> Result<testkit::FakeClock, Error> {
    Ok(testkit::FakeClock::new(at(after)?))
}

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

async fn role(pool: &PgPool, role: &str) -> Result<PgPool, Error> {
    let options = pool.connect_options().as_ref().clone().options([("role", role)]);
    Ok(PgPoolOptions::new().max_connections(2).connect_with(options).await?)
}

async fn mailbox(pool: &PgPool) -> TestResult {
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('support@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-support')",
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn append(rw: &PgPool) -> Result<i64, Error> {
    let entry = AuditEntry {
        actor: AuditActor::System,
        action: AuditCode::from_static("agent.login")?,
        target: None,
        ip_hash: None,
        details: AuditDetails::new(),
    };
    let mut tx = rw.begin().await?;
    let seq = store::audit::append(&mut tx, &entry).await?;
    tx.commit().await?;
    Ok(seq)
}

async fn anchors(pool: &PgPool) -> Result<Vec<i64>, Error> {
    Ok(sqlx::query_scalar("SELECT seq FROM audit_anchors ORDER BY sent_at, id").fetch_all(pool).await?)
}

/// Un envoi est dû sans envoi précédent, ou une période entière après le dernier ; pas avant, ni si l'horloge a reculé.
#[test]
fn ac_p2_t18_anchor_is_due_once_per_period() -> TestResult {
    let second = Duration::from_secs(1);
    let last = at(Duration::ZERO)?;
    assert!(due(None, last));
    assert!(!due(Some(last), last));
    assert!(!due(Some(last), at(AUDIT_ANCHOR_PERIOD)?.checked_sub(second)?));
    assert!(due(Some(last), at(AUDIT_ANCHOR_PERIOD)?));
    assert!(!due(Some(at(second)?), last), "horloge reculée");
    Ok(())
}

/// Une fois par jour, la tête du journal part par la boîte du support vers l'adresse réglée, puis elle est inscrite au
/// relevé. Le lendemain, la nouvelle tête part. Entre les deux, rien.
#[tokio::test]
async fn ac_p2_t18_head_is_sent_once_a_day_then_recorded() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let (rw, ro) = (role(&pool, "app_rw").await?, role(&pool, "app_ro").await?);
    let to = EmailAddress::parse("garde@example.net")?;
    let fake = Fake::new(Vec::new());
    let open = |_: &MailboxSmtp| Ok(Shared(&fake));
    assert_eq!(
        pass(&rw, &ro, open, &to, &fixed(Duration::ZERO)?).await?,
        Pass::default(),
        "journal vide : rien à envoyer"
    );
    append(&rw).await?;
    let first = append(&rw).await?;
    assert_eq!(pass(&rw, &ro, open, &to, &fixed(Duration::ZERO)?).await?, Pass { sent: true, ..Pass::default() });
    let [mail] = fake.calls().try_into().map_err(|_| "un email attendu")?;
    assert_eq!((mail.from.as_str(), mail.to.as_str()), ("support@example.org", "garde@example.net"));
    let text = String::from_utf8(mail.raw)?;
    let hash: String = sqlx::query_scalar("SELECT encode(hash, 'hex') FROM audit.audit_log WHERE seq = $1")
        .bind(first)
        .fetch_one(&pool)
        .await?;
    assert!(text.contains(&format!("Ligne : {first}\r\n")) && text.contains(&hash), "{text}");
    assert_eq!(anchors(&pool).await?, [first]);
    let second = append(&rw).await?;
    let hour = Duration::from_hours(1);
    assert_eq!(pass(&rw, &ro, open, &to, &fixed(hour)?).await?, Pass::default(), "pas avant le lendemain");
    assert_eq!(pass(&rw, &ro, open, &to, &fixed(AUDIT_ANCHOR_PERIOD)?).await?, Pass { sent: true, ..Pass::default() });
    assert_eq!(anchors(&pool).await?, [first, second]);
    assert_eq!(fake.calls().len(), 2);
    Ok(())
}

/// Un envoi refusé n'inscrit rien : il est signalé et retenté au passage suivant. Sans boîte activée, pareil.
#[tokio::test]
async fn ac_p2_t18_failed_send_is_reported_and_retried() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (rw, ro) = (role(&pool, "app_rw").await?, role(&pool, "app_ro").await?);
    let to = EmailAddress::parse("garde@example.net")?;
    let seq = append(&rw).await?;
    let fake = Fake::new(vec![Err(SendFailure::Network)]);
    let open = |_: &MailboxSmtp| Ok(Shared(&fake));
    let failed = Pass { send_failed: true, ..Pass::default() };
    assert_eq!(pass(&rw, &ro, open, &to, &fixed(Duration::ZERO)?).await?, failed, "aucune boîte activée");
    assert!(fake.calls().is_empty());
    mailbox(&pool).await?;
    assert_eq!(pass(&rw, &ro, open, &to, &fixed(Duration::ZERO)?).await?, failed, "serveur injoignable");
    assert!(anchors(&pool).await?.is_empty());
    let refused = |_: &MailboxSmtp| Err::<Shared, _>(SendFailure::Tls);
    assert_eq!(pass(&rw, &ro, refused, &to, &fixed(Duration::ZERO)?).await?, failed, "secret refusé");
    let hour = Duration::from_hours(1);
    assert_eq!(pass(&rw, &ro, open, &to, &fixed(hour)?).await?, Pass { sent: true, ..Pass::default() });
    assert_eq!(anchors(&pool).await?, [seq]);
    Ok(())
}

/// Une ligne du relevé sans ligne de journal identique est comptée à chaque passage, envoi dû ou non.
#[tokio::test]
async fn ac_p2_t18_anchor_without_matching_log_line_is_counted() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let (rw, ro) = (role(&pool, "app_rw").await?, role(&pool, "app_ro").await?);
    let to = EmailAddress::parse("garde@example.net")?;
    let seq = append(&rw).await?;
    let fake = Fake::new(Vec::new());
    let open = |_: &MailboxSmtp| Ok(Shared(&fake));
    pass(&rw, &ro, open, &to, &fixed(Duration::ZERO)?).await?;
    let forged = store::audit_anchor::Head { seq, hash: [9; 32] };
    store::audit_anchor::record(&rw, &forged, at(Duration::from_secs(5))?).await?;
    let hour = Duration::from_hours(1);
    assert_eq!(pass(&rw, &ro, open, &to, &fixed(hour)?).await?, Pass { missing: 1, ..Pass::default() });
    Ok(())
}

/// Pause simulée : note les délais, rend les réponses de `answers`, puis demande l'arrêt.
struct Scripted {
    delays: Vec<Duration>,
    answers: Vec<bool>,
}

impl jobs::reception::Pause for Scripted {
    fn pause(&mut self, delay: Duration) -> impl Future<Output = bool> + Send {
        self.delays.push(delay);
        assert!(self.delays.len() < 10, "la tâche ne s'arrête pas quand la pause le demande");
        let go = if self.answers.is_empty() { false } else { self.answers.remove(0) };
        std::future::ready(go)
    }
}

/// P2-T19 : le passage qui envoie l'empreinte écrit sa ligne ; le suivant, qui n'a rien à envoyer, n'écrit rien ; un
/// passage impossible écrit la sienne en avertissement.
#[tokio::test]
async fn ac_p2_t19_anchor_pass_writes_its_line() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (rw, ro) = (role(&pool, "app_rw").await?, role(&pool, "app_ro").await?);
    let to = EmailAddress::parse("garde@example.net")?;
    append(&rw).await?;
    mailbox(&pool).await?;
    let fake = Fake::new(Vec::new());
    let open = |_: &MailboxSmtp| Ok(Shared(&fake));
    let (clock, verdict) = (fixed(Duration::ZERO)?, Verdict::default());
    let (capture, _guard) = support::Capture::install();
    let mut pause = Scripted { delays: Vec::new(), answers: vec![true] };
    run(&rw, &ro, open, &to, &clock, &verdict, &mut pause).await;
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 1, "empreinte_audit")], "un envoi en deux passages");
    ro.close().await;
    let mut pause = Scripted { delays: Vec::new(), answers: Vec::new() };
    run(&rw, &ro, open, &to, &clock, &verdict, &mut pause).await;
    assert_eq!(capture.passes(), [support::pass_line("WARN", "failed", 0, "empreinte_audit")]);
    Ok(())
}

/// La tâche fait un passage par heure jusqu'à l'arrêt et publie son verdict : écart entre le relevé et le journal,
/// envoi dû qui n'est pas parti, passage impossible. Un passage réussi efface la panne.
#[tokio::test]
async fn ac_p2_t18_task_publishes_its_verdict_until_stop() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (rw, ro) = (role(&pool, "app_rw").await?, role(&pool, "app_ro").await?);
    let to = EmailAddress::parse("garde@example.net")?;
    let seq = append(&rw).await?;
    let fake = Fake::new(Vec::new());
    let open = |_: &MailboxSmtp| Ok(Shared(&fake));
    let clock = fixed(Duration::ZERO)?;
    let verdict = Verdict::default();
    assert_eq!((verdict.missing(), verdict.broken()), (0, false));
    // Aucune boîte activée : l'envoi dû ne part pas.
    let mut pause = Scripted { delays: Vec::new(), answers: vec![true] };
    run(&rw, &ro, open, &to, &clock, &verdict, &mut pause).await;
    let hour = domain::limits::AUDIT_ANCHOR_POLL_INTERVAL;
    assert_eq!(pause.delays, [hour, hour], "deux passages, puis l'arrêt");
    assert_eq!((verdict.missing(), verdict.broken()), (0, true));
    // La boîte existe : l'envoi part, la panne s'efface.
    mailbox(&pool).await?;
    let mut pause = Scripted { delays: Vec::new(), answers: Vec::new() };
    run(&rw, &ro, open, &to, &clock, &verdict, &mut pause).await;
    assert_eq!((verdict.missing(), verdict.broken()), (0, false));
    assert_eq!(fake.calls().len(), 1);
    // Une ligne du relevé sans ligne de journal identique : écart.
    let forged = store::audit_anchor::Head { seq, hash: [9; 32] };
    store::audit_anchor::record(&rw, &forged, at(Duration::ZERO)?).await?;
    let mut pause = Scripted { delays: Vec::new(), answers: Vec::new() };
    run(&rw, &ro, open, &to, &clock, &verdict, &mut pause).await;
    assert_eq!((verdict.missing(), verdict.broken()), (1, false));
    // Base fermée : passage impossible, publié comme une panne ; le dernier écart connu reste.
    ro.close().await;
    let mut pause = Scripted { delays: Vec::new(), answers: vec![true; 7] };
    run(&rw, &ro, open, &to, &clock, &verdict, &mut pause).await;
    assert_eq!((verdict.missing(), verdict.broken()), (1, true));
    // Serveur redémarré : la base arrive après. Une base qui reste en panne est redemandée de moins en moins souvent.
    assert_eq!(pause.delays, [1, 2, 4, 8, 16, 32, 60, 60].map(Duration::from_mins));
    assert!(Pass { missing: 1, ..Pass::default() }.gap() && !Pass { sent: true, send_failed: true, missing: 0 }.gap());
    Ok(())
}

/// P2-T10a : en marche parallèle, l'empreinte quotidienne de l'audit part quand même : elle va à l'adresse que règle
/// le propriétaire, jamais à une mosquée ni à un fidèle, et la couper laisserait le journal sans témoin pendant l'essai.
#[tokio::test]
async fn ac_p2_t10_audit_anchor_still_sent_from_a_parallel_mailbox() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    sqlx::query("UPDATE mailboxes SET send_mode = 'parallel'").execute(&pool).await?;
    let (rw, ro) = (role(&pool, "app_rw").await?, role(&pool, "app_ro").await?);
    let to = EmailAddress::parse("garde@example.net")?;
    let fake = Fake::new(Vec::new());
    let open = |_: &MailboxSmtp| Ok(Shared(&fake));
    let first = append(&rw).await?;
    assert_eq!(pass(&rw, &ro, open, &to, &fixed(Duration::ZERO)?).await?, Pass { sent: true, ..Pass::default() });
    assert_eq!((fake.calls().len(), anchors(&pool).await?), (1, vec![first]));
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

/// Mot de passe refusé à une réponse ou à une annonce de la même boîte : l'empreinte n'ajoute pas son essai, elle est
/// signalée en échec et part au passage qui suit la fin de l'attente.
#[tokio::test]
async fn ac_p2_t18_anchor_waits_for_a_refused_password() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (rw, ro) = (role(&pool, "app_rw").await?, role(&pool, "app_ro").await?);
    let to = EmailAddress::parse("garde@example.net")?;
    append(&rw).await?;
    mailbox(&pool).await?;
    refused_until(&pool, 60).await?;
    let fake = Fake::new(Vec::new());
    let open = |_: &MailboxSmtp| Ok(Shared(&fake));
    let failed = Pass { send_failed: true, ..Pass::default() };
    assert_eq!(pass(&rw, &ro, open, &to, &fixed(Duration::from_mins(59))?).await?, failed);
    assert!(fake.calls().is_empty());
    assert!(pass(&rw, &ro, open, &to, &fixed(Duration::from_mins(60))?).await?.sent);
    Ok(())
}
