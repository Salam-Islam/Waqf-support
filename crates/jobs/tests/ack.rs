//! P1-T16a : accusé de réception automatique de bout en bout (EMAIL §4.2) : un email reçu, traité, puis l'accusé remis à un
//! faux serveur. Emails synthétiques, domaines `example.*`.

#[path = "support/sending.rs"]
mod sending;
mod support;

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering};

use domain::auth::AuthservId;
use domain::bot::graph::joined::Joined;
use domain::contact_form::{DisposableDomains, IdempotencyKey, Submission};
use domain::ids::MailboxId;
use domain::mailbox::{MailFolder, SecretName, UidValidity};
use domain::parsed::{ParseOutcome, ParsedEmail};
use domain::ports::{OutboundMail, OutgoingMail, SecretRngError, SendFailure};
use domain::proof_of_work::{ChallengeCrypto, Difficulty, issue};
use domain::tracking::TrackingToken;
use domain::{ConversationPrefix, EmailAddress, Timestamp, limits};
use jobs::ack::{FloodAlert, TrackingLinks};
use jobs::outbox::Outcome;
use jobs::processing::{Processed, Settings, process_batch};
use jobs::reception::ingest_once;
use mail::MemorySource;
use mail::reply::{ReplyKey, ReplyKeys};
use sqlx::PgPool;
use store::ack::AutoAcks;
use store::blobs::FsBlobStore;
use store::mailboxes::MailboxConfig;

type R<T> = Result<T, Box<dyn std::error::Error>>;

/// L'instant de l'en-tête `Date` des emails de test : ven. 4 déc. 2026, 10 h UTC.
const T0: i64 = 1_796_378_400_000_000;
const MINUTE: i64 = 60_000_000;
const ORIGIN: &str = "https://support.example.org";

/// Aucun jeton : un accusé d'email n'en demande pas.
fn no_token() -> Result<TrackingToken, SecretRngError> {
    Err(SecretRngError::Unavailable)
}

const NO_LINK: TrackingLinks<'_> = TrackingLinks { origin: ORIGIN, tokens: &no_token };

/// Faux serveur : répond selon la liste `script` (puis succès) et garde chaque message présenté.
#[derive(Default)]
struct Fake {
    script: Mutex<Vec<SendFailure>>,
    sent: Mutex<Vec<OutgoingMail>>,
}

impl Fake {
    fn failing(failure: SendFailure) -> Self {
        Self { script: Mutex::new(vec![failure]), ..Self::default() }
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
        self.0.script.lock().ok().and_then(|mut script| script.pop()).map_or(Ok(()), Err)
    }
}

struct Fixture {
    pool: PgPool,
    config: MailboxConfig,
    source: MemorySource,
    blobs: FsBlobStore,
    keys: ReplyKeys,
    prefix: ConversationPrefix,
    flood: FloodAlert,
    /// Octet répété du prochain jeton de suivi : jamais deux fois le même.
    drawn: AtomicU8,
}

impl Fixture {
    async fn new(pool: PgPool, test: &str) -> R<Self> {
        let id: String = sqlx::query_scalar(
            "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref,
                                    junk_folder, authserv_id, plus_addressing)
             VALUES ('support@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-support', 'Junk',
                     'mx.example.org', true) RETURNING id::text",
        )
        .fetch_one(&pool)
        .await?;
        let config = MailboxConfig {
            id: MailboxId::parse(&id)?,
            secret_ref: SecretName::parse("mailbox-support")?,
            send_secret: None,
            junk_folder: Some("Junk".into()),
            sent_folder: None,
            imap_host: "imap".into(),
            imap_port: 993,
            login: "support@example.org".into(),
            authserv_id: Some(AuthservId::parse("mx.example.org")?),
            reply_domain: "example.org".into(),
            plus_addressing: true,
        };
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ack").join(test);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        Ok(Self {
            pool,
            config,
            source: MemorySource::new(UidValidity::new(7).ok_or("UIDVALIDITY nulle")?),
            blobs: FsBlobStore::open(&dir)?,
            keys: ReplyKeys::new(ReplyKey::from_hex("33".repeat(32).as_bytes(), "reply-key")?, None),
            prefix: ConversationPrefix::parse("WS")?,
            flood: FloodAlert::default(),
            drawn: AtomicU8::new(0x5a),
        })
    }

    fn settings(&self, acks: AutoAcks) -> Settings<'_> {
        Settings { prefix: &self.prefix, keys: Some(&self.keys), acks, flood: &self.flood }
    }

    /// Relève et traite cet email à T0 ; il devient un message.
    async fn receive(&mut self, folder: MailFolder, raw: String, acks: AutoAcks) -> R<()> {
        self.source.deliver(folder, raw.into_bytes())?;
        ingest_once(&mut self.source, &self.blobs, &self.pool, self.config.id, folder).await?;
        let boxes = std::slice::from_ref(&self.config);
        let now = Timestamp::from_unix_micros(T0)?;
        let done = process_batch(&self.pool, &self.blobs, boxes, self.settings(acks), now, || false).await?;
        assert_eq!(done, Processed { ingested: 1, ..Processed::default() });
        Ok(())
    }

    /// Un passage du travailleur des accusés, à `at`.
    async fn send(&self, fake: &Fake, at: i64) -> R<()> {
        let open = |_: &store::send::MailboxSmtp| Ok::<_, SendFailure>(Shared(fake));
        let clock = testkit::FakeClock::new(Timestamp::from_unix_micros(at)?);
        let tokens = || Ok(TrackingToken::from_bytes([self.drawn.fetch_add(1, Ordering::Relaxed); 16]));
        let links = TrackingLinks { origin: ORIGIN, tokens: &tokens };
        jobs::ack::run_batch(&self.pool, self.keys.signer(), &self.prefix, &links, open, &clock, || false).await?;
        Ok(())
    }

    async fn count(&self, sql: &'static str) -> R<i64> {
        Ok(sqlx::query_scalar(sql).fetch_one(&self.pool).await?)
    }

    /// Tout ce qu'un accusé ne doit pas changer : la demande entière, ses événements et ses messages.
    async fn request(&self) -> R<String> {
        Ok(sqlx::query_scalar(
            "SELECT concat((SELECT jsonb_agg(to_jsonb(c) ORDER BY c.id) FROM conversations c),
                           (SELECT jsonb_agg(to_jsonb(e) ORDER BY e.id) FROM conversation_events e),
                           (SELECT jsonb_agg(to_jsonb(m) ORDER BY m.id) FROM messages m))",
        )
        .fetch_one(&self.pool)
        .await?)
    }
}

const ACKS: &str = "SELECT count(*) FROM outbox WHERE kind = 'ack_email'";

/// Un email authentifié par le serveur de la boîte, d'une personne qui écrit pour la première fois.
fn email(from: &str, id: &str, subject: &str, extra: &str) -> String {
    let domain = from.rsplit_once('@').map(|(_, d)| d).unwrap_or_default();
    format!(
        "Authentication-Results: mx.example.org; dmarc=pass header.from={domain}\r\n{extra}From: Nadia Piege <{from}>\r\n\
         To: support@example.org\r\nSubject: {subject}\r\nMessage-ID: <{id}>\r\nDate: Fri, 04 Dec 2026 10:00:00 +0000\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\r\n\
         Bonjour, l'horaire affiché dans la mosquée est faux depuis hier, pouvez-vous le corriger ? piege-corps\r\n"
    )
}

fn simple(from: &str) -> String {
    email(from, "a@example.net", "Horaires", "")
}

fn parsed(mail: &OutgoingMail) -> R<ParsedEmail> {
    match mail::parse::parse(&mail.raw, None, &[]) {
        ParseOutcome::Parsed(email) => Ok(*email),
        ParseOutcome::Refused(refusal) => Err(format!("{refusal:?}").into()),
    }
}

/// Une nouvelle demande reçoit un accusé, dans sa langue, avec son numéro, et rien de ce que l'expéditeur a écrit. La ligne
/// naît dans la transaction de la demande. L'accusé parti ne change rien à la demande : ni statut, ni version, ni
/// événement, ni message (donc ni délai de première réponse, ni auto-résolution, ni chiffres).
#[tokio::test]
async fn ac_p1_t16_new_request_acknowledged_without_touching_it() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "nouvelle").await?;
    let raw = email("nadia@example.net", "a@example.net", "piege-sujet =?utf-8?Q?=0ABcc:_x=40example.com?=", "");
    f.receive(MailFolder::Inbox, raw, AutoAcks::On).await?;
    let together = "SELECT count(*) FROM outbox o JOIN messages m ON m.id = o.message_id AND m.xmin = o.xmin
                    JOIN conversations c ON c.id = m.conversation_id AND c.xmin = o.xmin WHERE o.kind = 'ack_email'";
    assert_eq!(f.count(together).await?, 1, "même transaction que la demande");
    let before = f.request().await?;
    let fake = Fake::default();
    f.send(&fake, T0).await?;
    f.send(&fake, T0 + MINUTE).await?;
    let [mail] = <[_; 1]>::try_from(fake.calls()).map_err(|_| "un seul accusé attendu")?;
    assert_eq!((mail.from.as_str(), mail.to.as_str()), ("support@example.org", "nadia@example.net"));
    let ack = parsed(&mail)?;
    assert_eq!(ack.subject, "Nous avons bien reçu votre message [WS-1000]");
    assert!(ack.text.clone().unwrap_or_default().contains("le numéro WS-1000."));
    assert_eq!(ack.in_reply_to, ["a@example.net"]);
    let sent = format!("{}{:?}{:?}", String::from_utf8_lossy(&mail.raw), ack.subject, ack.text).to_lowercase();
    // « bcc: » avec ses deux-points : le jeton aléatoire du `Reply-To` peut contenir ces trois lettres.
    assert!(!sent.contains("piege") && !sent.contains("bcc:"), "{sent}");
    assert_eq!(f.request().await?, before);
    let done = "SELECT count(*) FROM outbox o JOIN outbound_emails e ON e.outbox_id = o.id
                WHERE o.kind = 'ack_email' AND o.sent_at IS NOT NULL AND o.lease_until IS NULL";
    assert_eq!(f.count(done).await?, 1);

    // La réponse du contact à l'accusé revient à sa demande, et n'en reçoit pas un second.
    let extra = format!("In-Reply-To: <{}>\r\n", ack.message_id.ok_or("Message-ID")?);
    let raw = String::from_utf8(mail.raw)?;
    let to = raw.lines().find_map(|l| l.strip_prefix("Reply-To: ")).ok_or("Reply-To absent")?;
    let reply = email("nadia@example.net", "b@example.net", "Merci", &extra)
        .replace("To: support@example.org", &format!("To: {to}"));
    f.receive(MailFolder::Inbox, reply, AutoAcks::On).await?;
    assert_eq!(f.count("SELECT count(DISTINCT conversation_id) FROM messages").await?, 1);
    assert_eq!(f.count(ACKS).await?, 1);
    Ok(())
}

/// EMAIL §4.2 : aucun accusé à une machine, une liste, un indésirable, un expéditeur suspect ou non authentifié. Chaque
/// email devient pourtant une demande que l'équipe voit.
#[tokio::test]
async fn ac_p1_t16_no_ack_to_autoreply_or_noreply() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "machines").await?;
    let nadia = "nadia@example.net";
    let cases = [
        (MailFolder::Inbox, email(nadia, "1@example.net", "Question", "Auto-Submitted: auto-replied\r\n")),
        (MailFolder::Inbox, email(nadia, "2@example.net", "Automatic reply: Question", "")),
        (MailFolder::Inbox, email("no-reply@example.net", "3@example.net", "Facture", "")),
        (MailFolder::Inbox, email("mailer-daemon@example.net", "4@example.net", "Undelivered Mail", "")),
        (MailFolder::Inbox, email(nadia, "5@example.net", "Lettre", "List-Id: <annonces.example.net>\r\n")),
        (MailFolder::Junk, email(nadia, "6@example.net", "Question", "")),
        (MailFolder::Inbox, email(nadia, "7@example.net", "Question", "X-Spam-Flag: YES\r\n")),
        (MailFolder::Inbox, email(nadia, "7b@example.net", "Question", "X-Spam-Status: Yes, score=9.1\r\n")),
        (MailFolder::Inbox, email(nadia, "8@example.net", "Question", "Return-Path: <>\r\n")),
        (MailFolder::Inbox, email(nadia, "9@example.net", "Question", "").replace("dmarc=pass", "dmarc=none")),
        (MailFolder::Inbox, email(nadia, "10@example.net", "Question", "").replace("Nadia Piege", "Example Support")),
        (MailFolder::Inbox, email(nadia, "11@example.net", "Question", "").replace("04 Dec 2026", "03 Dec 2025")),
        (MailFolder::Inbox, email("support+r.x@example.org", "12@example.org", "Question", "")),
    ];
    let total = i64::try_from(cases.len())?;
    for (folder, raw) in cases {
        let shown = raw.clone();
        f.receive(folder, raw, AutoAcks::On).await?;
        assert_eq!(f.count(ACKS).await?, 0, "{shown}");
    }
    assert_eq!(f.count("SELECT count(*) FROM conversations").await?, total);
    f.receive(
        MailFolder::Inbox,
        email(nadia, "13@example.net", "Question", "X-Spam-Flag: NO\r\nX-Spam-Status: No\r\n"),
        AutoAcks::On,
    )
    .await?;
    assert_eq!(f.count(ACKS).await?, 1, "témoin : une personne en reçoit un");
    Ok(())
}

/// EMAIL §4.6 : boîte en marche parallèle, l'accusé est retenu ; rien ne part, même après le rallumage.
#[tokio::test]
async fn ac_p1_t16_no_ack_from_a_parallel_mailbox() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "parallele").await?;
    sqlx::query("UPDATE mailboxes SET send_mode = 'parallel'").execute(&f.pool).await?;
    f.receive(MailFolder::Inbox, simple("nadia@example.net"), AutoAcks::On).await?;
    assert_eq!(f.count("SELECT count(*) FROM outbox WHERE kind = 'ack_email' AND held_at IS NOT NULL").await?, 1);
    let fake = Fake::default();
    f.send(&fake, T0).await?;
    sqlx::query("UPDATE mailboxes SET send_mode = 'live'").execute(&f.pool).await?;
    f.send(&fake, T0 + MINUTE).await?;
    assert_eq!(fake.calls().len(), 0);
    Ok(())
}

/// Pause simulée : l'arrêt est demandé à la première pause.
struct StopAtOnce;

impl jobs::reception::Pause for StopAtOnce {
    fn pause(&mut self, _: std::time::Duration) -> impl Future<Output = bool> + Send {
        std::future::ready(false)
    }
}

/// Éteint : rien ne s'écrit, donc rien ne partira pour ces demandes après l'allumage. Éteindre arrête ce qui attendait.
#[tokio::test]
async fn ac_p1_t16_turned_off_writes_nothing_and_stops_the_queue() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "eteint").await?;
    f.receive(MailFolder::Inbox, simple("nadia@example.net"), AutoAcks::Off).await?;
    assert_eq!(f.count(ACKS).await?, 0);
    let fake = Fake::default();
    f.send(&fake, T0).await?;

    let raw = email("omar@example.net", "b@example.net", "Écran", "");
    f.source.deliver(MailFolder::Inbox, raw.into_bytes())?;
    ingest_once(&mut f.source, &f.blobs, &f.pool, f.config.id, MailFolder::Inbox).await?;
    let waiting = "SELECT count(*) FROM outbox WHERE kind = 'ack_email' AND cancelled_at IS NULL";
    let clock = testkit::FakeClock::new(Timestamp::from_unix_micros(T0)?);
    let (capture, _guard) = support::Capture::install();
    jobs::processing::run(&f.pool, &f.blobs, || f.settings(AutoAcks::On), &clock, &mut StopAtOnce).await;
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 1, "traitement")]);
    assert_eq!(f.count(waiting).await?, 1, "allumé : l'accusé attend son départ");
    jobs::processing::run(&f.pool, &f.blobs, || f.settings(AutoAcks::Off), &clock, &mut StopAtOnce).await;
    assert_eq!(f.count(waiting).await?, 0);
    f.send(&fake, T0 + MINUTE).await?;
    assert_eq!(fake.calls().len(), 0);
    Ok(())
}

/// Un accusé refusé, ou au résultat inconnu, ne part pas deux fois et ne change rien à la demande. Le journal ne cite ni
/// adresse ni sujet.
#[tokio::test]
async fn ac_p1_t16_failed_ack_leaves_the_request_alone() -> R<()> {
    for (test, failure, code) in [
        ("refus", SendFailure::Permanent { code: Some(550) }, "smtp_permanent:550"),
        ("inconnu", SendFailure::Unknown, "unknown_result"),
    ] {
        let (pool, _db) = testkit::db::fresh().await?;
        let mut f = Fixture::new(pool, test).await?;
        f.receive(MailFolder::Inbox, simple("nadia@example.net"), AutoAcks::On).await?;
        let before = f.request().await?;
        let fake = Fake::failing(failure);
        f.send(&fake, T0).await?;
        f.send(&fake, T0 + 10 * MINUTE).await?;
        assert_eq!(fake.calls().len(), 1);
        let end: (Option<String>, bool) =
            sqlx::query_as("SELECT send_error, dead_at IS NOT NULL FROM outbox").fetch_one(&f.pool).await?;
        assert_eq!(end, (Some(code.to_owned()), true));
        assert_eq!(f.request().await?, before);
    }
    Ok(())
}

/// L'avis de non-remise de l'accusé `id`, pour `to`, de code `status`.
fn ack_notice(id: &str, to: &str, status: &str, unique: &str) -> String {
    format!(
        "From: Mail Delivery System <mailer-daemon@mx.example.net>\r\nTo: support@example.org\r\n\
         Subject: Undelivered Mail Returned to Sender\r\nMessage-ID: <{unique}@mx.example.net>\r\n\
         Auto-Submitted: auto-replied\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/report; report-type=delivery-status; boundary=\"b\"\r\n\r\n\
         --b\r\nContent-Type: text/plain\r\n\r\nNon remis.\r\n\
         --b\r\nContent-Type: message/delivery-status\r\n\r\nReporting-MTA: dns; mx.example.net\r\n\r\n\
         Final-Recipient: rfc822; {to}\r\nAction: {action}\r\nStatus: {status}\r\n\
         --b\r\nContent-Type: text/rfc822-headers\r\n\r\nMessage-ID: <{id}>\r\n--b--\r\n",
        action = if status.starts_with('4') { "delayed" } else { "failed" }
    )
}

const ADDRESS: &str = "SELECT count(*) FROM contact_emails WHERE status = 'bouncing' AND NOT bounced_was_verified";
const FAILED: &str = "SELECT count(*) FROM outbox WHERE kind = 'ack_email' AND send_error = 'smtp_permanent'
                        AND sent_at IS NOT NULL AND dead_at IS NULL";

/// L'avis de non-remise d'un accusé entre dans sa demande, en attente, résolue ou fermée, sans la rouvrir, sans événement et
/// sans accusé de plus. L'adresse qui n'existe pas passe « en échec », une seule fois : un agent qui la remet en service
/// ne la voit pas retomber au second avis. Un retard ne dit rien de l'adresse.
#[tokio::test]
async fn ac_p1_t16_bounce_of_an_ack_joins_its_request() -> R<()> {
    for status in ["pending", "resolved", "closed"] {
        let (pool, _db) = testkit::db::fresh().await?;
        let mut f = Fixture::new(pool, status).await?;
        f.receive(MailFolder::Inbox, simple("nadia@example.net"), AutoAcks::On).await?;
        let fake = Fake::default();
        f.send(&fake, T0).await?;
        let [mail] = <[_; 1]>::try_from(fake.calls()).map_err(|_| "un accusé attendu")?;
        let id = parsed(&mail)?.message_id.ok_or("Message-ID")?;
        assert!(id.starts_with("ack-"), "{id}");
        sqlx::query("UPDATE conversations SET status = $1::conv_status, status_by_kind = CASE WHEN $1 = 'resolved' THEN 'system' END")
            .bind(status)
            .execute(&f.pool)
            .await?;
        let request = "SELECT concat((SELECT to_jsonb(c) FROM conversations c),
                                     (SELECT jsonb_agg(to_jsonb(e) ORDER BY e.id) FROM conversation_events e))";
        let before: String = sqlx::query_scalar(request).fetch_one(&f.pool).await?;
        for (code, unique, bouncing, failed) in
            [("4.4.1", "retard", 0, 0), ("5.1.1", "echec", 1, 1), ("5.1.1", "encore", 0, 1)]
        {
            f.receive(MailFolder::Inbox, ack_notice(&id, "nadia@example.net", code, unique), AutoAcks::On).await?;
            assert_eq!(f.count("SELECT count(*) FROM conversations").await?, 1, "{status} {unique}");
            assert_eq!(f.count(ADDRESS).await?, bouncing, "{status} {unique}");
            assert_eq!(f.count(FAILED).await?, failed, "{status} {unique}");
            sqlx::query("UPDATE contact_emails SET status = 'unverified', bounced_at = NULL").execute(&f.pool).await?;
        }
        let after: String = sqlx::query_scalar(request).fetch_one(&f.pool).await?;
        assert_eq!(after, before, "{status}");
        let marked =
            "SELECT count(*) FROM email_meta WHERE sender_mismatch AND attached_unverified AND category = 'ack_bounce'";
        assert_eq!(f.count(marked).await?, 3, "jamais au nom du contact");
        assert_eq!(f.count(ACKS).await?, 1);
    }
    Ok(())
}

/// L'avis peut arriver avant que notre envoi soit noté : la ligne finit en échec, et la fin d'envoi n'y revient pas.
#[tokio::test]
async fn ac_p1_t16_ack_bounce_before_the_send_is_recorded() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "avant").await?;
    f.receive(MailFolder::Inbox, simple("nadia@example.net"), AutoAcks::On).await?;
    let fake = Fake::default();
    f.send(&fake, T0).await?;
    let id = parsed(fake.calls().first().ok_or("accusé")?)?.message_id.ok_or("Message-ID")?;
    sqlx::query("UPDATE outbox SET sent_at = NULL, lease_until = now() + interval '1 minute'").execute(&f.pool).await?;
    f.receive(MailFolder::Inbox, ack_notice(&id, "nadia@example.net", "5.1.1", "avant"), AutoAcks::On).await?;
    let failed = "SELECT count(*) FROM outbox WHERE send_error = 'smtp_permanent' AND sent_at IS NULL
                    AND dead_at IS NOT NULL AND lease_until IS NULL";
    assert_eq!(f.count(failed).await?, 1);
    Ok(())
}

/// Boîte pleine : l'accusé a échoué, l'adresse existe.
#[tokio::test]
async fn ac_p1_t16_full_mailbox_keeps_the_address() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "pleine").await?;
    f.receive(MailFolder::Inbox, simple("nadia@example.net"), AutoAcks::On).await?;
    let fake = Fake::default();
    f.send(&fake, T0).await?;
    let id = parsed(fake.calls().first().ok_or("accusé")?)?.message_id.ok_or("Message-ID")?;
    f.receive(MailFolder::Inbox, ack_notice(&id, "nadia@example.net", "5.2.2", "pleine"), AutoAcks::On).await?;
    assert_eq!((f.count(FAILED).await?, f.count(ADDRESS).await?), (1, 0));
    Ok(())
}

/// Après une fusion (P1-T16b) : un email de l'une ou l'autre adresse arrive dans la fiche gardée, on répond à celle d'où il
/// vient, et le dernier message de la fiche rangée est encore celui que la réponse cite.
#[tokio::test]
async fn ac_p1_t16_emails_after_a_merge_join_the_kept_card() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "fusion").await?;
    f.receive(MailFolder::Inbox, email("nadia@example.net", "a@example.net", "Travail", ""), AutoAcks::Off).await?;
    f.receive(MailFolder::Inbox, email("nadia@example.com", "b@example.com", "Maison", ""), AutoAcks::Off).await?;
    let cards: Vec<String> = sqlx::query_scalar(
        "SELECT contact_id::text FROM contact_emails WHERE email IN ('nadia@example.net', 'nadia@example.com') ORDER BY created_at",
    )
    .fetch_all(&f.pool)
    .await?;
    let [kept, other] = cards.as_slice() else { return Err("deux fiches".into()) };
    let agent = domain::AgentId::parse("0190a8f0-0000-7000-8000-0000000000a1")?;
    let cap = domain::authz::can_merge_contacts(&testkit::active_principal(agent, domain::Role::Agent)?)?;
    let (kept, other) = (domain::ContactId::parse(kept)?, domain::ContactId::parse(other)?);
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'a@example.org', 'A', 'agent')")
        .bind(agent.to_string())
        .execute(&f.pool)
        .await?;
    let now = Timestamp::from_unix_micros(T0)?;
    store::contact_merge::merge(&mut *f.pool.acquire().await?, &cap, (kept, 1), (other, 1), now).await?;

    f.receive(MailFolder::Inbox, email("nadia@example.com", "c@example.com", "Encore", ""), AutoAcks::Off).await?;
    let requests: Vec<(String, String, String)> =
        sqlx::query_as("SELECT id::text, subject, contact_id::text FROM conversations ORDER BY number")
            .fetch_all(&f.pool)
            .await?;
    let mut conn = f.pool.acquire().await?;
    let mut seen = Vec::new();
    for (id, subject, card) in &requests {
        assert_eq!(*card, kept.to_string(), "{subject}");
        let to = store::recipient::primary(&mut conn, id).await?.ok_or("adresse")?.email;
        let quoted = store::send::preview_context(&mut conn, &domain::ConversationId::parse(id)?).await?;
        seen.push((subject.as_str(), to, quoted.is_some_and(|context| context.quoted.is_some())));
    }
    let expected = [("Travail", "nadia@example.net"), ("Maison", "nadia@example.com"), ("Encore", "nadia@example.com")];
    assert_eq!(seen, expected.map(|(subject, to)| (subject, to.to_owned(), true)));
    Ok(())
}

/// Un refus temporaire arrête le passage (la boîte est sans doute gênée) ; l'accusé est repris après le délai, sous le même
/// `Message-ID`, les autres au passage suivant.
#[tokio::test]
async fn ac_p1_t16_ack_retried_later_with_the_same_id() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "relance").await?;
    f.receive(MailFolder::Inbox, simple("nadia@example.net"), AutoAcks::On).await?;
    f.receive(MailFolder::Inbox, email("omar@example.net", "b@example.net", "Écran", ""), AutoAcks::On).await?;
    let fake = Fake::failing(SendFailure::Network);
    f.send(&fake, T0).await?;
    assert_eq!(fake.calls().len(), 1, "le passage s'arrête");
    f.send(&fake, T0 + MINUTE).await?;
    let ids: Vec<Option<String>> =
        fake.calls().iter().map(|m| parsed(m).map(|e| e.message_id)).collect::<Result<_, _>>()?;
    assert_eq!(ids.len(), 3);
    assert!(ids.iter().skip(1).any(|id| Some(id) == ids.first()));
    assert_eq!(f.count("SELECT count(*) FROM outbox WHERE sent_at IS NOT NULL").await?, 2);
    Ok(())
}

/// Un travailleur mort en plein envoi laisse un bail échu : l'accusé est clos « résultat inconnu », jamais renvoyé.
#[tokio::test]
async fn ac_p1_t16_lost_ack_is_never_sent_again() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "perdu").await?;
    f.receive(MailFolder::Inbox, simple("nadia@example.net"), AutoAcks::On).await?;
    let now = Timestamp::from_unix_micros(T0)?;
    store::ack::claim(&f.pool, &testkit::send_worker_capability(), now).await?.ok_or("réservé")?;
    let fake = Fake::default();
    f.send(&fake, T0 + 10 * MINUTE).await?;
    assert_eq!(fake.calls().len(), 0);
    assert_eq!(f.count("SELECT count(*) FROM outbox WHERE send_error = 'unknown_result'").await?, 1);
    Ok(())
}

/// Contre un abus : au-delà de la borne horaire, la demande s'ouvre sans accusé, et une alerte sans adresse le dit.
#[tokio::test]
async fn ac_p1_t16_flood_is_capped_and_logged() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "abus").await?;
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload, recipient, created_at, sent_at)
         SELECT 'ack_email', 'ack:' || n, '{}', 'x' || n || '@example.com', t.at, t.at
         FROM generate_series(1, $1) AS n, (SELECT 'epoch'::timestamptz + $2::bigint * interval '1 microsecond' AS at) t",
    )
    .bind(i32::try_from(limits::ACK_MAX_PER_HOUR)?)
    .bind(T0)
    .execute(&f.pool)
    .await?;
    let (capture, _guard) = support::Capture::install();
    f.receive(MailFolder::Inbox, simple("nadia@example.net"), AutoAcks::On).await?;
    f.receive(MailFolder::Inbox, email("omar@example.net", "b@example.net", "Écran", ""), AutoAcks::On).await?;
    let alerts = capture
        .messages("trop d'accusés de réception en une heure : les suivants ne partent pas, un abus est possible");
    let [alert] = <[_; 1]>::try_from(alerts).map_err(|_| "une alerte attendue")?;
    let names: Vec<&str> = alert.keys().map(String::as_str).collect();
    assert_eq!(names, ["level", "max", "message"]);
    assert_eq!(alert.get("level").map(String::as_str), Some("ERROR"));
    assert_eq!(f.count(ACKS).await?, i64::from(limits::ACK_MAX_PER_HOUR));
    assert_eq!(f.count("SELECT count(*) FROM conversations").await?, 2);
    Ok(())
}

/// Mot de passe refusé ou serveur en panne : un seul accusé essaie pour toute sa boîte, les autres attendent son prochain
/// essai (des identifications refusées en rafale font bloquer un compte), puis tous partent, une fois chacun.
#[tokio::test]
async fn ac_p1_t16_acks_wait_for_a_mailbox_that_is_down() -> R<()> {
    for failure in [SendFailure::Auth { code: Some(535) }, SendFailure::Network] {
        let (pool, _db) = testkit::db::fresh().await?;
        let mut f = Fixture::new(pool, &failure.error_code().replace(':', "-")).await?;
        f.receive(MailFolder::Inbox, simple("nadia@example.net"), AutoAcks::On).await?;
        f.receive(MailFolder::Inbox, email("omar@example.net", "b@example.net", "Écran", ""), AutoAcks::On).await?;
        let fake = Fake::failing(failure);
        for at in [T0, T0 + 1, T0 + MINUTE - 1] {
            f.send(&fake, at).await?;
            assert_eq!(fake.calls().len(), 1);
        }
        f.send(&fake, T0 + MINUTE).await?;
        let mut to: Vec<String> = fake.calls().iter().skip(1).map(|mail| mail.to.as_str().to_owned()).collect();
        to.sort();
        assert_eq!(to, ["nadia@example.net", "omar@example.net"]);
    }
    Ok(())
}

/// Mot de passe refusé : les accusés d'une boîte suivent ensemble le barème des réponses, un essai par heure à la fin, même
/// quand un autre prend le relais, et l'alerte sonne. Le mot de passe corrigé, tous partent.
#[tokio::test]
async fn ac_p1_t16_acks_share_the_pace_of_a_refused_password() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "rythme").await?;
    f.receive(MailFolder::Inbox, simple("nadia@example.net"), AutoAcks::On).await?;
    f.receive(MailFolder::Inbox, email("omar@example.net", "b@example.net", "Écran", ""), AutoAcks::On).await?;
    let refused = SendFailure::Auth { code: Some(535) };
    let fake = Fake { script: Mutex::new(vec![refused; 100]), ..Fake::default() };
    let mut tries = Vec::new();
    for minute in 0..=330 {
        if minute == 100 {
            // Une réponse de l'équipe rend l'un des deux inutile : l'autre garde le rythme.
            sqlx::query("UPDATE outbox SET cancelled_at = now() WHERE recipient = 'nadia@example.net'")
                .execute(&f.pool)
                .await?;
        }
        let before = fake.calls().len();
        f.send(&fake, T0 + minute * MINUTE).await?;
        tries.extend(std::iter::repeat_n(minute, fake.calls().len() - before));
        assert_eq!(
            store::send::blocked_by_mailbox(
                &f.pool,
                domain::outgoing::Sending::Replies,
                Timestamp::from_unix_micros(T0 + minute * MINUTE)?
            )
            .await?,
            minute >= 1
        );
    }
    assert_eq!(tries, [0, 1, 6, 21, 81, 141, 201, 261, 321]);
    f.send(&Fake::default(), T0 + 381 * MINUTE).await?;
    assert_eq!(f.count("SELECT count(*) FROM outbox WHERE sent_at IS NOT NULL").await?, 1);
    Ok(())
}

/// Trace impossible à écrire : rien ne part, et l'accusé est repris plus tard au lieu de finir « résultat inconnu ».
#[tokio::test]
async fn ac_p1_t16_ack_without_trace_is_not_sent_but_retried() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "trace").await?;
    f.receive(MailFolder::Inbox, simple("nadia@example.net"), AutoAcks::On).await?;
    sqlx::query("ALTER TABLE outbound_emails ADD CONSTRAINT panne CHECK (false) NOT VALID").execute(&f.pool).await?;
    let fake = Fake::default();
    f.send(&fake, T0).await?;
    assert_eq!(fake.calls().len(), 0);
    sqlx::query("ALTER TABLE outbound_emails DROP CONSTRAINT panne").execute(&f.pool).await?;
    f.send(&fake, T0 + MINUTE).await?;
    assert_eq!(fake.calls().len(), 1);
    Ok(())
}

/// Une alerte par heure, pas une par email.
#[test]
fn ac_p1_t16_flood_alert_once_per_hour() -> R<()> {
    let alert = FloodAlert::default();
    let hour = 60 * MINUTE;
    let due = |at| Timestamp::from_unix_micros(at).map(|at| alert.due(at));
    assert_eq!(
        [due(T0)?, due(T0)?, due(T0 + hour - 1)?, due(T0 + hour)?, due(T0 + hour + 1)?],
        [true, false, false, true, false]
    );
    Ok(())
}

/// Un accusé abandonné est signalé au journal, une fois ; un passage sans abandon ne dit rien.
#[tokio::test]
async fn ac_p1_t16_abandoned_acks_are_logged() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "abandon").await?;
    f.receive(MailFolder::Inbox, simple("nadia@example.net"), AutoAcks::On).await?;
    let fake = Fake::default();
    let (capture, _guard) = support::Capture::install();
    let logged = || capture.messages("accusés de réception qui ne partiront pas").len();
    f.send(&fake, T0 - 1).await?;
    assert_eq!(logged(), 0);
    f.send(&fake, T0 + 24 * 60 * MINUTE).await?;
    assert_eq!(logged(), 1);
    f.send(&fake, T0 + 24 * 60 * MINUTE).await?;
    assert_eq!(logged(), 0, "déjà dit");
    assert_eq!(fake.calls().len(), 0);
    Ok(())
}

/// L'arrêt demandé ne commence pas d'accusé ; une boîte sans secret lisible est un échec temporaire, sans appel réseau.
#[tokio::test]
async fn ac_p1_t16_ack_pass_stops_and_survives_a_closed_mailbox() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "arret").await?;
    f.receive(MailFolder::Inbox, simple("nadia@example.net"), AutoAcks::On).await?;
    let fake = Fake::default();
    let open = |_: &store::send::MailboxSmtp| Ok::<_, SendFailure>(Shared(&fake));
    let clock = testkit::FakeClock::new(Timestamp::from_unix_micros(T0)?);
    jobs::ack::run_batch(&f.pool, f.keys.signer(), &f.prefix, &NO_LINK, open, &clock, || true).await?;
    assert_eq!(fake.calls().len(), 0);
    let closed = |_: &store::send::MailboxSmtp| Err::<Shared<'_>, _>(SendFailure::Tls);
    let once = |at| Timestamp::from_unix_micros(at).map(testkit::FakeClock::new);
    let outcome = jobs::ack::run_once(&f.pool, f.keys.signer(), &f.prefix, &NO_LINK, closed, &once(T0)?).await?;
    assert_eq!(outcome, Outcome::Retry);
    let outcome = jobs::ack::run_once(&f.pool, f.keys.signer(), &f.prefix, &NO_LINK, open, &once(T0 + MINUTE)?).await?;
    assert_eq!(outcome, Outcome::Sent);
    let outcome = jobs::ack::run_once(&f.pool, f.keys.signer(), &f.prefix, &NO_LINK, open, &once(T0 + MINUTE)?).await?;
    assert_eq!(outcome, Outcome::Idle);
    Ok(())
}

struct Easy;

impl ChallengeCrypto for Easy {
    fn mac(&self, _: &[u8]) -> [u8; 32] {
        [1; 32]
    }
    fn sha256(&self, _: &[u8]) -> [u8; 32] {
        [0; 32]
    }
}

impl Fixture {
    /// Une demande du formulaire, `n` la distingue des autres, accusés allumés depuis la boîte du support.
    async fn submit(&self, n: u8, address: &str, message: &str) -> R<()> {
        let now = Timestamp::from_unix_micros(T0)?;
        let submission = Submission {
            email: address.to_owned(),
            message: message.to_owned(),
            locale: Some("fr".to_owned()),
            product: None,
            from: None,
            joined: Joined::default(),
            trap: String::new(),
            challenge: issue([n; 16], Difficulty::default(), now, &Easy)?,
            solution: "0".to_owned(),
        };
        let request = submission.admit(&DisposableDomains::default(), &Easy)?;
        let key = IdempotencyKey::parse(&format!("cle-de-test-inventee-{n:03}"))?;
        let from = EmailAddress::parse("support@example.org")?;
        let _ = store::contact_form::create(&self.pool, &request, &[], &key, Some(&from), now, async || {
            Ok::<_, store::conversation::RepoError>(())
        })
        .await?;
        Ok(())
    }
}

/// F-WIDGET-4 : l'accusé du formulaire porte le lien de suivi, seul endroit où le jeton existe en clair : ni la base ni le
/// journal ne l'ont. La demande ne change pas. Répondre à l'accusé entre dans la demande, sans relier la fiche provisoire.
#[tokio::test]
async fn ac_p3_t1c_form_ack_carries_the_only_copy_of_the_token() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "formulaire").await?;
    f.submit(1, "nadia@example.net", "Bonjour, l'horaire affiché est faux depuis hier").await?;
    let before = f.request().await?;
    let fake = Fake::default();
    let (capture, guard) = support::Capture::install();
    f.send(&fake, T0).await?;
    f.send(&fake, T0 + MINUTE).await?;
    assert_eq!(f.request().await?, before);
    let [mail] = <[_; 1]>::try_from(fake.calls()).map_err(|_| "un seul accusé attendu")?;
    assert_eq!((mail.from.as_str(), mail.to.as_str()), ("support@example.org", "nadia@example.net"));
    let token = "5a".repeat(16);
    let ack = parsed(&mail)?;
    let text = ack.text.clone().unwrap_or_default();
    assert!(text.contains(&format!("\r\n{ORIGIN}/w/v1/track/{token}\r\n")), "{text}");
    assert!(ack.in_reply_to.is_empty() && ack.references.is_empty());

    drop(guard);
    let logged = format!("{:?}", capture.all());
    assert!(!logged.contains(&token) && !logged.contains("nadia"), "{logged}");
    let everything: String = sqlx::query_scalar(
        "SELECT string_agg(query_to_xml(format('SELECT * FROM %I.%I', schemaname, tablename), true, false, '')::text, '')
         FROM pg_tables WHERE schemaname IN ('public', 'audit')",
    )
    .fetch_one(&f.pool)
    .await?;
    let bytes = "Wlpa".repeat(5); // les mêmes octets en base 64, forme XML d'un `bytea`
    assert!(everything.contains("nadia@example.net"), "témoin : la base est bien lue");
    assert!(!everything.contains(&token) && !everything.contains(&bytes), "le jeton est en base");
    assert_eq!(f.count("SELECT count(*) FROM tracking_tokens WHERE revoked_at IS NULL").await?, 1);

    let raw = String::from_utf8(mail.raw)?;
    let to = raw.lines().find_map(|l| l.strip_prefix("Reply-To: ")).ok_or("Reply-To absent")?;
    let reply =
        email("nadia@example.net", "b@example.net", "Re", "").replace("To: support@example.org", &format!("To: {to}"));
    f.receive(MailFolder::Inbox, reply, AutoAcks::On).await?;
    assert_eq!(f.count("SELECT count(DISTINCT conversation_id) FROM messages").await?, 1);
    let linked = "SELECT count(*) FROM conversations c JOIN contact_emails e ON e.contact_id = c.contact_id";
    assert_eq!(f.count(linked).await?, 0, "la fiche provisoire reste sans adresse confirmée");
    let doubted = "SELECT count(*) FROM email_meta WHERE sender_mismatch";
    assert_eq!(f.count(doubted).await?, 0, "l'adresse tapée est bien celle de la demande (P3-T1d3)");
    // Écrit au nom d'une autre fiche que la provisoire, cet email est quand même celui auquel l'agent répond.
    let id: String = sqlx::query_scalar("SELECT id::text FROM conversations").fetch_one(&f.pool).await?;
    let seen =
        store::send::preview_context(&mut *f.pool.acquire().await?, &domain::ConversationId::parse(&id)?).await?;
    assert!(seen.is_some_and(|seen| seen.quoted.is_some()), "rien à citer");
    Ok(())
}

/// Un échec passager tire un autre jeton au nouvel essai ; sans aléa, rien ne part et la ligne est close.
#[tokio::test]
async fn ac_p3_t1c_form_ack_retry_draws_another_token() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "relance").await?;
    f.submit(1, "nadia@example.net", "Question").await?;
    let fake = Fake::failing(SendFailure::Network);
    let open = |_: &store::send::MailboxSmtp| Ok::<_, SendFailure>(Shared(&fake));
    for (byte, at, outcome) in [(1, T0, Outcome::Retry), (2, T0 + MINUTE, Outcome::Sent)] {
        let tokens = move || Ok(TrackingToken::from_bytes([byte; 16]));
        let links = TrackingLinks { origin: ORIGIN, tokens: &tokens };
        let clock = testkit::FakeClock::new(Timestamp::from_unix_micros(at)?);
        assert_eq!(jobs::ack::run_once(&f.pool, f.keys.signer(), &f.prefix, &links, open, &clock).await?, outcome);
    }
    let last = fake.calls().pop().ok_or("aucun envoi")?;
    assert!(parsed(&last)?.text.unwrap_or_default().contains(&"02".repeat(16)));
    let live = "SELECT count(*) FROM tracking_tokens WHERE revoked_at IS NULL
                AND token_hash = sha256(decode(repeat('02', 16), 'hex'))";
    assert_eq!(f.count(live).await?, 1);
    assert_eq!(f.count("SELECT count(*) FROM tracking_tokens").await?, 2);

    f.submit(2, "omar@example.net", "Question").await?;
    let clock = testkit::FakeClock::new(Timestamp::from_unix_micros(T0)?);
    let done = jobs::ack::run_once(&f.pool, f.keys.signer(), &f.prefix, &NO_LINK, open, &clock).await?;
    assert_eq!((done, fake.calls().len()), (Outcome::Failed, 2));
    assert_eq!(f.count("SELECT count(*) FROM outbox WHERE dead_at IS NOT NULL").await?, 1);
    Ok(())
}

/// AC-WIDGET-4 : quoi que le visiteur écrive, aucune suite de 8 caractères de son message n'est dans l'accusé, qui ne
/// dépend que de la langue, du numéro et du jeton. Son adresse n'est que dans `To`.
#[tokio::test]
async fn ac_p3_t1c_form_ack_never_echoes_input() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "echo").await?;
    let fake = Fake::default();
    let hostile = [
        "Gagnez un lot sur https://piege.example/gain maintenant",
        "Objet : x\r\nBcc: victime@example.com\r\n\r\nCorps piégé",
        "<a href=\"https://piege.example\">Cliquez ici vite</a>",
        "=?utf-8?B?cGllZ2UtcGllZ2U=?= {n} {l} {n}{n}{n}{n}",
        "مرحبا، اربحوا جائزة كبيرة من هنا الآن",
        "WS-9999 texte inventé \u{202e}egeip\u{202c}",
        "🎁🎁🎁🎁🎁🎁🎁🎁🎁🎁",
    ];
    for (n, message) in (1..).zip(hostile) {
        f.submit(n, &format!("piegelocal{n}@d{n}.example.com"), message).await?;
        f.send(&fake, T0).await?;
        assert_eq!(fake.calls().len(), usize::from(n));
        let mail = fake.calls().pop().ok_or("aucun accusé")?;
        let ack = parsed(&mail)?;
        // Notre propre lien, seul texte variable avec le numéro, est retiré : il partage « https:// » avec ceux du visiteur.
        let link = TrackingToken::from_bytes([0x5a + n - 1; 16]).link(ORIGIN);
        let text = ack.text.unwrap_or_default();
        assert_eq!(text.matches(&link).count(), 1, "{text}");
        let shown = format!("{}{}", ack.subject, text.replace(&link, ""));
        let raw = String::from_utf8(mail.raw)?;
        assert!(!shown.contains("piege") && !raw.contains("Bcc:"), "{raw}");
        assert_eq!(raw.matches("piegelocal").count(), 1, "l'adresse n'est que dans `To` : {raw}");
        let written: Vec<char> = message.chars().collect();
        for window in written.windows(8) {
            let window: String = window.iter().collect();
            assert!(!shown.contains(&window), "{window:?} dans {shown}");
        }
    }
    Ok(())
}

/// P3-T1d2 : au plafond, l'accusé est différé, pas perdu ; une alerte par heure en donne le nombre, sans adresse ni domaine,
/// et il part à son heure.
#[tokio::test]
async fn ac_p3_t1d_capped_ack_deferred_and_counted() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "differe").await?;
    let (capture, _guard) = support::Capture::install();
    let max = u8::try_from(limits::WIDGET_ACK_DOMAIN_MAX_PER_HOUR)?;
    let alert = FloodAlert::default();
    let report = |at| {
        let (pool, alert) = (&f.pool, &alert);
        async move {
            jobs::ack::report_deferred(pool, alert, Timestamp::from_unix_micros(at)?)
                .await
                .map_err(Box::<dyn std::error::Error>::from)
        }
    };
    const TEXT: &str = "accusés de réception du formulaire différés : borne de l'heure atteinte, un abus est possible";
    for n in 0..max {
        f.submit(n, &format!("v{n}@example.net"), "Question").await?;
    }
    report(T0).await?;
    assert_eq!(capture.messages(TEXT).len(), 0, "rien de différé");
    for n in [100, 101] {
        f.submit(n, &format!("v{n}@example.net"), "Question").await?;
    }
    report(T0).await?;
    report(T0 + MINUTE).await?;
    let [line] = <[_; 1]>::try_from(capture.messages(TEXT)).map_err(|_| "une alerte attendue")?;
    assert_eq!(line.keys().map(String::as_str).collect::<Vec<_>>(), ["deferred", "level", "message"]);
    assert_eq!(
        (line.get("deferred").map(String::as_str), line.get("level").map(String::as_str)),
        (Some("2"), Some("ERROR"))
    );
    let fake = Fake::default();
    f.send(&fake, T0).await?;
    let sent = fake.calls().len();
    let hour = 60 * MINUTE;
    f.send(&fake, (T0.div_euclid(hour) + 1) * hour).await?;
    f.send(&fake, (T0.div_euclid(hour) + 1) * hour).await?;
    assert_eq!(
        (sent <= usize::from(max), f.count("SELECT count(*) FROM outbox WHERE sent_at IS NOT NULL").await?),
        (true, i64::from(max) + 2)
    );
    report((T0.div_euclid(hour) + 1) * hour).await?;
    assert_eq!(capture.messages(TEXT).len(), 0, "plus rien n'attend");
    Ok(())
}

/// P2-T35a : un accusé et son expéditeur portent le nom choisi.
#[tokio::test]
async fn ac_p2_t35_ack_carries_the_chosen_name() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query("UPDATE service_settings SET tool_name = 'Aide Exemple'").execute(&pool).await?;
    let mut f = Fixture::new(pool, "nom").await?;
    f.receive(MailFolder::Inbox, simple("nadia@example.net"), AutoAcks::On).await?;
    let fake = Fake::default();
    f.send(&fake, T0).await?;
    let [mail] = <[_; 1]>::try_from(fake.calls()).map_err(|_| "un seul accusé attendu")?;
    let raw = String::from_utf8_lossy(&mail.raw).into_owned();
    assert!(raw.contains("From: \"Aide Exemple\" <support@example.org>\r\n"), "{raw}");
    assert!(parsed(&mail)?.text.is_some_and(|text| text.trim_end().ends_with("\nAide Exemple")), "{raw}");
    assert!(!raw.contains("Waqf Support"), "{raw}");
    Ok(())
}

/// P2-T32c : l'accusé dit les horaires réglés au moment de l'envoi, pas à celui de l'écriture.
#[tokio::test]
async fn ac_p2_t32_sent_ack_reads_the_hours_in_force() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool.clone(), "horaires").await?;
    f.receive(MailFolder::Inbox, simple("nadia@example.net"), AutoAcks::On).await?;
    sqlx::query("UPDATE service_settings SET time_zone = 'Europe/Paris', team_hours[6] = '09:00-12:00'")
        .execute(&pool)
        .await?;
    let fake = Fake::default();
    f.send(&fake, T0).await?;
    let [mail] = <[_; 1]>::try_from(fake.calls()).map_err(|_| "un seul accusé attendu")?;
    let text = parsed(&mail)?.text.ok_or("pas de texte")?;
    let said = "Notre équipe répond le samedi, de 09:00 à 12:00 (fuseau horaire : Europe/Paris).";
    assert!(text.contains(said), "{text}");
    Ok(())
}

/// P1-T22n : demande sans langue connue, l'accusé part dans la langue réglée.
#[tokio::test]
async fn ac_p1_t22_ack_written_in_the_set_language() -> R<()> {
    for (lang, said) in [("fr", "Nous avons bien reçu"), ("ar", "وصلتنا"), ("en", "We have received")] {
        let (pool, _db) = testkit::db::fresh().await?;
        sqlx::query("UPDATE team_settings SET responses_unknown_lang = $1").bind(lang).execute(&pool).await?;
        let mut f = Fixture::new(pool.clone(), &format!("langue-{lang}")).await?;
        f.receive(MailFolder::Inbox, simple("nadia@example.net"), AutoAcks::On).await?;
        sqlx::query("UPDATE conversations SET language = NULL").execute(&pool).await?;
        let fake = Fake::default();
        f.send(&fake, T0).await?;
        let [mail] = <[_; 1]>::try_from(fake.calls()).map_err(|_| "un seul accusé attendu")?;
        let text = parsed(&mail)?.text.ok_or("pas de texte")?;
        assert!(text.contains(said), "{lang} : {text}");
    }
    Ok(())
}

/// P2-T19e : un accusé écrit la même ligne « envoi » qu'une réponse, à chaque tentative.
#[tokio::test]
async fn ac_p2_t19_every_ack_attempt_writes_its_line() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "journal").await?;
    f.receive(MailFolder::Inbox, simple("nadia@example.net"), AutoAcks::On).await?;
    let id: String =
        sqlx::query_scalar("SELECT id::text FROM outbox WHERE kind = 'ack_email'").fetch_one(&f.pool).await?;
    let fake = Fake::failing(SendFailure::Network);
    let (capture, _guard) = support::Capture::install();
    f.send(&fake, T0).await?;
    f.send(&fake, T0 + 60 * MINUTE).await?;
    let lines = capture.all();
    let expected = [
        sending::sending_line("WARN", "accuse", &id, 1, Some("network")),
        sending::sending_line("INFO", "accuse", &id, 2, None),
    ];
    assert_eq!(sending::sendings(&lines), expected);
    let logged = format!("{lines:?}").to_lowercase();
    assert!(!logged.contains("nadia") && !logged.contains("example."), "{logged}");
    Ok(())
}
