//! P2-T4c2 : un avis de non-remise (DSN) relié à la réponse qu'il cite, de bout en bout : la réponse part par le vrai
//! travailleur d'envoi, puis l'avis passe par la vraie réception (registre, analyse, classement, `commit_inbound`).
//! Données inventées, domaines `example.*`.

use std::path::Path;
use std::sync::Mutex;

use domain::ConversationPrefix;
use domain::ids::MailboxId;
use domain::mailbox::{MailFolder, SecretName, UidValidity};
use domain::ports::{OutboundMail, OutgoingMail, SendFailure};
use domain::timestamp::Timestamp;
use jobs::ack::FloodAlert;
use jobs::outbox::{Outcome, run_once};
use jobs::processing::{Settings, process_batch};
use jobs::reception::ingest_once;
use mail::MemorySource;
use mail::reply::{ReplyKey, ReplyKeys};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::ack::AutoAcks;
use store::blobs::FsBlobStore;
use store::mailboxes::MailboxConfig;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const CONVERSATION: &str = "0190a8f0-0000-7000-8000-0000000000c1";
const REPLY_ID: &str = "0190a8f0-0000-7000-8000-0000000000e1@reply.example.org";
const CLIENT: &str = "nadia@example.net";
const T0: i64 = 1_796_205_600_000_000;
const HOUR: i64 = 3_600_000_000;

/// Serveur qui accepte tout et garde le brut présenté.
struct Accepting<'a>(&'a Mutex<Vec<u8>>);

impl OutboundMail for Accepting<'_> {
    async fn send(&self, mail: &OutgoingMail) -> Result<(), SendFailure> {
        self.0.lock().map_err(|_| SendFailure::Network)?.clone_from(&mail.raw);
        Ok(())
    }
}

/// Une demande en attente du client : la réponse de l'agent est partie à `T0` vers `CLIENT`.
struct Fixture {
    pool: PgPool,
    app: PgPool,
    config: MailboxConfig,
    source: MemorySource,
    blobs: FsBlobStore,
    /// Brut de la réponse, tel que remis au serveur.
    sent: Vec<u8>,
}

impl Fixture {
    async fn new(pool: PgPool, test: &str) -> TestResult<Self> {
        sqlx::raw_sql(
            "INSERT INTO agents (id, email, display_name, role)
               VALUES ('0190a8f0-0000-7000-8000-00000000000a', 'a@example.org', 'Aïcha', 'agent');
             INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, junk_folder)
               VALUES ('0190a8f0-0000-7000-8000-0000000000b1', 'support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support', 'Junk');
             INSERT INTO contacts (id, display_name) VALUES ('0190a8f0-0000-7000-8000-0000000000d1', 'Nadia');
             INSERT INTO contact_emails (email, contact_id) VALUES ('nadia@example.net', '0190a8f0-0000-7000-8000-0000000000d1');
             INSERT INTO conversations (id, contact_id, mailbox_id, channel, subject, status, status_since)
               VALUES ('0190a8f0-0000-7000-8000-0000000000c1', '0190a8f0-0000-7000-8000-0000000000d1',
                       '0190a8f0-0000-7000-8000-0000000000b1', 'email', 'Écran noir', 'open', now());
             INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery)
               VALUES ('0190a8f0-0000-7000-8000-0000000000e1', '0190a8f0-0000-7000-8000-0000000000c1', 'public_reply',
                       '0190a8f0-0000-7000-8000-00000000000a', 'Salam, c''est corrigé.', 'queued');
             INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, not_before, next_attempt_at)
               VALUES ('send_email', 'send_email:0190a8f0-0000-7000-8000-0000000000e1', '{}',
                       '0190a8f0-0000-7000-8000-0000000000e1', 'nadia@example.net', 'epoch', 'epoch')",
        )
        .execute(&pool)
        .await?;
        let app = PgPoolOptions::new()
            .after_connect(|conn, _| {
                Box::pin(async move {
                    sqlx::query("SET ROLE app_rw").execute(conn).await?;
                    Ok(())
                })
            })
            .connect_with((*pool.connect_options()).clone())
            .await?;
        let raw = Mutex::new(Vec::new());
        let keys = ReplyKeys::new(ReplyKey::from_hex("33".repeat(32).as_bytes(), "reply-key")?, None);
        let open = |_: &store::send::MailboxSmtp| Ok::<_, SendFailure>(Accepting(&raw));
        let prefix = ConversationPrefix::parse("WS")?;
        let sent = run_once(&app, keys.signer(), &prefix, None::<&FsBlobStore>, open, at(0)?).await?;
        assert_eq!(sent, Outcome::Sent);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("bounce").join(test);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        let config = MailboxConfig {
            id: MailboxId::parse("0190a8f0-0000-7000-8000-0000000000b1")?,
            secret_ref: SecretName::parse("mailbox-support")?,
            send_secret: None,
            junk_folder: Some("Junk".into()),
            sent_folder: None,
            imap_host: "imap".into(),
            imap_port: 993,
            login: "support@example.org".into(),
            authserv_id: None,
            reply_domain: "reply.example.org".into(),
            plus_addressing: false,
        };
        let source = MemorySource::new(UidValidity::new(7).ok_or("UIDVALIDITY nulle")?);
        let sent = raw.into_inner()?;
        let fixture = Self { pool, app, config, source, blobs: FsBlobStore::open(&dir)?, sent };
        assert_eq!(fixture.request().await?, ("pending".to_owned(), "sent".to_owned()));
        Ok(fixture)
    }

    /// L'avis arrive une heure après l'envoi et passe par la vraie réception.
    async fn receive(&mut self, folder: MailFolder, raw: String) -> TestResult {
        self.source.deliver(folder, raw.into_bytes())?;
        ingest_once(&mut self.source, &self.blobs, &self.app, self.config.id, folder).await?;
        let prefix = ConversationPrefix::parse("WS")?;
        let (mailboxes, flood) = (std::slice::from_ref(&self.config), FloodAlert::default());
        let settings = Settings { prefix: &prefix, keys: None, acks: AutoAcks::Off, flood: &flood };
        let done = process_batch(&self.app, &self.blobs, mailboxes, settings, at(HOUR)?, || false).await?;
        assert_eq!(done.ingested, 1, "{done:?}");
        Ok(())
    }

    /// (statut de la demande, remise de la réponse).
    async fn request(&self) -> TestResult<(String, String)> {
        Ok(sqlx::query_as(
            "SELECT c.status::text, m.delivery::text FROM conversations c JOIN messages m ON m.conversation_id = c.id
             WHERE c.id = $1::uuid AND m.kind = 'public_reply'",
        )
        .bind(CONVERSATION)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Événements de la demande depuis l'envoi réussi.
    async fn events(&self) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            "SELECT type FROM conversation_events WHERE conversation_id = $1::uuid ORDER BY id OFFSET 2",
        )
        .bind(CONVERSATION)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Pour chaque email reçu : est-il dans la demande de la réponse, et sa catégorie.
    async fn received(&self) -> TestResult<Vec<(bool, String)>> {
        Ok(sqlx::query_as(
            "SELECT m.conversation_id = $1::uuid, e.category FROM messages m JOIN email_meta e ON e.message_id_pk = m.id
             ORDER BY m.id",
        )
        .bind(CONVERSATION)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Marque SLA de la demande `offset` après l'envoi : première réponse en 3 h, résolution en 72 h, « bientôt » 4 h avant.
    async fn sla(&self, offset: i64) -> TestResult<Option<String>> {
        Ok(sqlx::query_scalar(
            "SELECT sla FROM conversation_sla(ARRAY['normal'], ARRAY[$1::bigint], ARRAY[$2::bigint], $3, $4)
             WHERE conversation_id = $5::uuid",
        )
        .bind(3 * HOUR)
        .bind(72 * HOUR)
        .bind(T0 + offset)
        .bind(T0 + offset + 4 * HOUR)
        .bind(CONVERSATION)
        .fetch_optional(&self.app)
        .await?)
    }

    /// Une semaine après l'envoi et l'avis, le passage des échéances ; rend le statut de la demande.
    async fn status_a_week_later(&self) -> TestResult<String> {
        let repo = store::conversation::PgRepo::new(self.app.clone());
        let (close, delays) = (domain::sla::AutoClose::On, domain::sla::AutoDelays::default());
        jobs::timers::auto_status_pass(&repo, at(170 * HOUR)?, 100, close, delays).await?;
        Ok(self.request().await?.0)
    }
}

fn at(offset: i64) -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros(T0 + offset)?)
}

fn both(status: &str, delivery: &str) -> (String, String) {
    (status.to_owned(), delivery.to_owned())
}

/// Un avis standard (RFC 3464) numéro `n`, qui cite `original` et donne `action` pour `recipient`.
fn dsn(n: u32, original: &str, recipient: &str, action: &str) -> String {
    format!(
        "From: Mail Delivery System <mailer-daemon@mx.example.net>\r\nTo: support@example.org\r\n\
         Subject: Undelivered Mail Returned to Sender\r\nMessage-ID: <avis-{n}@mx.example.net>\r\n\
         Auto-Submitted: auto-replied\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/report; report-type=delivery-status; boundary=\"b\"\r\n\r\n\
         --b\r\nContent-Type: text/plain\r\n\r\nNon remis.\r\n\
         --b\r\nContent-Type: message/delivery-status\r\n\r\nReporting-MTA: dns; mx.example.net\r\n\r\n\
         Final-Recipient: rfc822; {recipient}\r\nAction: {action}\r\nStatus: 5.1.1\r\n\
         --b\r\nContent-Type: text/rfc822-headers\r\n\r\nMessage-ID: <{original}>\r\n--b--\r\n"
    )
}

/// Résultat principal : l'avis d'échec entre dans la demande de la réponse, sans en ouvrir une autre ; la réponse est
/// en échec et la demande revient devant l'équipe par le même événement qu'un échec d'envoi.
#[tokio::test]
async fn ac_p2_t4_bounce_failure_reopens_the_request_of_the_reply() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "failure").await?;
    f.receive(MailFolder::Inbox, dsn(1, REPLY_ID, CLIENT, "failed")).await?;
    assert_eq!(f.received().await?, [(true, "bounce".to_owned())]);
    assert_eq!(f.request().await?, both("open", "failed"));
    assert_eq!(f.events().await?, ["PublicReplyFailed", "StatusChanged"]);
    let flags: (bool, bool) =
        sqlx::query_as("SELECT sender_mismatch, attached_unverified FROM email_meta").fetch_one(&f.pool).await?;
    assert_eq!(flags, (true, true), "l'agent voit que rien ne prouve l'expéditeur de l'avis");
    Ok(())
}

/// Le Message-ID cité est celui que la réponse a réellement porté : l'original complet, renvoyé par le serveur.
#[tokio::test]
async fn ac_p2_t4_bounce_with_the_real_original_is_linked() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "original").await?;
    let original = String::from_utf8(f.sent.clone())?;
    let headers = format!("Content-Type: text/rfc822-headers\r\n\r\nMessage-ID: <{REPLY_ID}>\r\n");
    let notice = dsn(1, REPLY_ID, CLIENT, "failed");
    let full = notice.replace(&headers, &format!("Content-Type: message/rfc822\r\n\r\n{original}\r\n"));
    assert_ne!(full, notice);
    f.receive(MailFolder::Inbox, full).await?;
    assert_eq!(f.received().await?, [(true, "bounce".to_owned())]);
    assert_eq!(f.request().await?, both("open", "failed"));
    Ok(())
}

/// Un avis de retard entre dans la demande et ne change ni son statut, ni la réponse, ni le journal.
#[tokio::test]
async fn ac_p2_t4_bounce_delay_changes_nothing() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "delay").await?;
    f.receive(MailFolder::Inbox, dsn(1, REPLY_ID, CLIENT, "delayed")).await?;
    assert_eq!(f.received().await?, [(true, "bounce".to_owned())]);
    assert_eq!(f.request().await?, both("pending", "sent"));
    assert!(f.events().await?.is_empty());
    Ok(())
}

/// Un retard est un message entré sans rouvrir : comme les autres, il retient l'auto-résolution, un agent doit le voir.
#[tokio::test]
async fn ac_p2_t4_bounce_delay_holds_auto_resolution() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "delay-hold").await?;
    f.receive(MailFolder::Inbox, dsn(1, REPLY_ID, CLIENT, "delayed")).await?;
    assert_eq!(f.status_a_week_later().await?, "pending");
    Ok(())
}

/// Écart de P2-T4b fermé : une semaine plus tard, la demande dont la réponse a rebondi est toujours ouverte.
#[tokio::test]
async fn ac_p2_t4_bounce_prevents_auto_resolution() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "auto-resolve").await?;
    f.receive(MailFolder::Inbox, dsn(1, REPLY_ID, CLIENT, "failed")).await?;
    assert_eq!(f.status_a_week_later().await?, "open");
    Ok(())
}

/// F-SLA-1 : un rebond n'arrête ni ne relance le délai. Client écrit à T0 - 1 h, objectif de 3 h, avis à T0 + 1 h :
/// l'échéance reste T0 + 2 h, comptée depuis son message.
#[tokio::test]
async fn ac_p2_t4_bounce_restores_the_original_sla_deadline() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "sla").await?;
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
         SELECT id, 'inbound', contact_id, 'Bonjour', 'epoch'::timestamptz + $2 * interval '1 microsecond'
         FROM conversations WHERE id = $1::uuid",
    )
    .bind(CONVERSATION)
    .bind(T0 - HOUR)
    .execute(&f.pool)
    .await?;
    assert_eq!(f.sla(2 * HOUR).await?, None, "en attente du client : aucune échéance");
    f.receive(MailFolder::Inbox, dsn(1, REPLY_ID, CLIENT, "delayed")).await?;
    assert_eq!(f.sla(2 * HOUR).await?, None, "un retard ne relance rien");
    f.receive(MailFolder::Inbox, dsn(2, REPLY_ID, CLIENT, "failed")).await?;
    assert_eq!(f.sla(2 * HOUR - 1).await?, Some("soon".to_owned()));
    assert_eq!(f.sla(2 * HOUR).await?, Some("late".to_owned()));
    Ok(())
}

/// Sans avis, la même demande est bien résolue seule : le test précédent ne passe pas pour une autre raison.
#[tokio::test]
async fn ac_p2_t4_bounce_absent_request_is_auto_resolved() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let f = Fixture::new(pool, "no-bounce").await?;
    assert_eq!(f.status_a_week_later().await?, "resolved");
    Ok(())
}

/// Un avis qui ne cite pas exactement l'une de nos réponses, ou pas pour son destinataire, garde le comportement
/// ordinaire : une autre demande, et rien ne change dans la première.
#[tokio::test]
async fn ac_p2_t4_bounce_forged_or_unknown_opens_another_request() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "forged").await?;
    let cases = [
        ("0190a8f0-0000-7000-8000-0000000000e2@reply.example.org", CLIENT, "failed"),
        ("0190a8f0-0000-7000-8000-0000000000e1@example.net", CLIENT, "failed"),
        (REPLY_ID, "autre@example.net", "failed"),
        (REPLY_ID, CLIENT, "relayed"),
    ];
    for (n, (original, recipient, action)) in (1..).zip(cases) {
        f.receive(MailFolder::Inbox, dsn(n, original, recipient, action)).await?;
    }
    assert_eq!(f.received().await?, vec![(false, "bounce".to_owned()); cases.len()]);
    assert_eq!(f.request().await?, both("pending", "sent"));
    assert!(f.events().await?.is_empty());
    Ok(())
}

/// Un vrai avis rangé aux indésirables par le fournisseur a le même effet : les trois correspondances le prouvent assez.
#[tokio::test]
async fn ac_p2_t4_bounce_in_junk_is_linked() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "junk").await?;
    f.receive(MailFolder::Junk, dsn(1, REPLY_ID, CLIENT, "failed")).await?;
    assert_eq!(f.received().await?, [(true, "spam".to_owned())], "la catégorie reste celle du fournisseur");
    assert_eq!(f.request().await?, both("open", "failed"));
    assert_eq!(f.events().await?, ["PublicReplyFailed", "StatusChanged"]);
    Ok(())
}

/// Aux indésirables sans les trois correspondances : du spam dans une autre demande, rien ne change dans la première.
#[tokio::test]
async fn ac_p2_t4_bounce_in_junk_without_a_match_stays_spam() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "junk-forged").await?;
    f.receive(MailFolder::Junk, dsn(1, REPLY_ID, "autre@example.net", "failed")).await?;
    assert_eq!(f.received().await?, [(false, "spam".to_owned())]);
    assert_eq!(f.request().await?, both("pending", "sent"));
    let other: String = sqlx::query_scalar("SELECT status::text FROM conversations WHERE id <> $1::uuid")
        .bind(CONVERSATION)
        .fetch_one(&f.pool)
        .await?;
    assert_eq!(other, "spam");
    Ok(())
}

/// Une rafale d'avis du même `mailer-daemon` est classée « boucle » au-delà du seuil : l'échec doit rester visible.
#[tokio::test]
async fn ac_p2_t4_bounce_in_a_burst_is_still_linked() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "burst").await?;
    let max = domain::limits::LOOP_MAX_PER_SENDER_PER_HOUR;
    for n in 0..max {
        f.receive(MailFolder::Inbox, dsn(n, "inconnu@example.net", CLIENT, "failed")).await?;
    }
    f.receive(MailFolder::Inbox, dsn(max, REPLY_ID, CLIENT, "failed")).await?;
    assert_eq!(f.received().await?.last(), Some(&(true, "loop".to_owned())));
    assert_eq!(f.request().await?, both("open", "failed"));
    Ok(())
}

/// De bout en bout : un avis réel au code `5.1.1` met l'adresse du contact « en échec ».
#[tokio::test]
async fn ac_p2_t27_a_real_notice_marks_the_address() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut f = Fixture::new(pool, "address").await?;
    f.receive(MailFolder::Inbox, dsn(1, REPLY_ID, CLIENT, "failed")).await?;
    let status: String = sqlx::query_scalar("SELECT status::text FROM contact_emails WHERE email = $1::citext")
        .bind(CLIENT)
        .fetch_one(&f.pool)
        .await?;
    assert_eq!(status, "bouncing");
    Ok(())
}
