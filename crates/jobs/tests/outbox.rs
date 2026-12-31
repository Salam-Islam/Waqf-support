//! P1-T9b2b : travailleur d'envoi des réponses (outbox → composition → envoi). Faux expéditeur en mémoire, base jetable.
//! Données inventées, domaines `example.*`.

#[path = "support/capture.rs"]
mod capture;
#[path = "support/inbound.rs"]
mod inbound;
#[path = "support/sending.rs"]
mod sending;

use std::sync::Mutex;

use domain::authz::can_reply;
use domain::ports::{OutboundMail, OutgoingMail, SendFailure, TaskHealth};
use domain::reply_token::{RecipientToken, recipients_token};
use domain::role::Role;
use domain::timestamp::Timestamp;
use domain::{AgentId, ConversationId, ConversationPrefix, MessageId};
use inbound::{client_writes, email_enters};
use jobs::outbox::{Outcome, run_once};
use mail::reply::{ReplyKey, ReplyKeys};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::blobs::FsBlobStore;

type Error = Box<dyn std::error::Error>;
type TestResult = Result<(), Error>;

const CONVERSATION: &str = "0190a8f0-0000-7000-8000-0000000000c1";
const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const MESSAGE: &str = "0190a8f0-0000-7000-8000-0000000000e1";
const T0: i64 = 1_796_205_600_000_000;

/// Faux serveur : répond selon la liste `script` (puis succès) et garde chaque message présenté.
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

/// `run_once` prend l'expéditeur par valeur : une référence au faux, pour garder ses appels.
struct Shared<'a>(&'a Fake);

impl OutboundMail for Shared<'_> {
    async fn send(&self, mail: &OutgoingMail) -> Result<(), SendFailure> {
        self.0.send(mail).await
    }
}

impl OutboundMail for Fake {
    async fn send(&self, mail: &OutgoingMail) -> Result<(), SendFailure> {
        if let Ok(mut sent) = self.sent.lock() {
            sent.push(mail.clone());
        }
        let mut script = self.script.lock().map_err(|_| SendFailure::Network)?;
        if script.is_empty() { Ok(()) } else { script.remove(0) }
    }
}

/// Les connexions de l'application agissent en `app_rw`.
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

/// Une conversation avec un message du client, une réponse en file et sa ligne d'outbox disponible depuis l'origine.
/// `emails` : les adresses du contact, de la plus ancienne à la plus récente, avec leur statut.
async fn fixture(pool: &PgPool, emails: &[(&str, &str)]) -> Result<(), Error> {
    sqlx::raw_sql(
        "INSERT INTO agents (id, email, display_name, role) VALUES ('0190a8f0-0000-7000-8000-00000000000a', 'a@example.org', 'Aïcha', 'agent');
         INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
           VALUES ('0190a8f0-0000-7000-8000-0000000000b1', 'support@example.org', 'reply.example.org', 'imap.example.org', 993,
                   'smtp.example.org', 587, 'mailbox-support');
         INSERT INTO contacts (id, display_name) VALUES ('0190a8f0-0000-7000-8000-0000000000d1', 'Nadia');
         INSERT INTO conversations (id, contact_id, mailbox_id, channel, subject, status, status_since)
           VALUES ('0190a8f0-0000-7000-8000-0000000000c1', '0190a8f0-0000-7000-8000-0000000000d1',
                   '0190a8f0-0000-7000-8000-0000000000b1', 'email', 'Écran noir', 'open', now());
         INSERT INTO messages (id, conversation_id, kind, author_contact_id, body_text, body_new_text)
           VALUES ('0190a8f0-0000-7000-8000-0000000000e0', '0190a8f0-0000-7000-8000-0000000000c1', 'inbound',
                   '0190a8f0-0000-7000-8000-0000000000d1', 'Bonjour,\nl''écran reste noir.', NULL);
         INSERT INTO email_meta (message_id_pk, rfc_message_id, message_id_hash, raw_sha256, in_reply_to, references_ids,
                                 from_address, auth_results, category)
           VALUES ('0190a8f0-0000-7000-8000-0000000000e0', 'client-1@example.net', decode(repeat('01', 32), 'hex'),
                   decode(repeat('02', 32), 'hex'), 'client-0@example.net', ARRAY['client-0@example.net'],
                   'nadia@example.net', '{}', 'human');
         INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery)
           VALUES ('0190a8f0-0000-7000-8000-0000000000e1', '0190a8f0-0000-7000-8000-0000000000c1', 'public_reply',
                   '0190a8f0-0000-7000-8000-00000000000a', 'Salam, c''est corrigé.', 'queued');
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, not_before, next_attempt_at)
           VALUES ('send_email', 'send_email:0190a8f0-0000-7000-8000-0000000000e1',
                   '{\"message_id\": \"0190a8f0-0000-7000-8000-0000000000e1\", \"conversation_id\": \"0190a8f0-0000-7000-8000-0000000000c1\"}',
                   '0190a8f0-0000-7000-8000-0000000000e1', 'epoch', 'epoch')",
    )
    .execute(pool)
    .await?;
    for (offset, (email, status)) in (1..).zip(emails) {
        sqlx::query(
            "INSERT INTO contact_emails (email, contact_id, status, created_at)
             VALUES ($1, '0190a8f0-0000-7000-8000-0000000000d1', $2::email_status, 'epoch'::timestamptz + $3 * interval '1 second')",
        )
        .bind(email)
        .bind(status)
        .bind(offset)
        .execute(pool)
        .await?;
    }
    Ok(())
}

fn keys() -> Result<ReplyKeys, Error> {
    Ok(ReplyKeys::new(ReplyKey::from_hex("33".repeat(32).as_bytes(), "reply-key")?, None))
}

async fn run(app: &PgPool, fake: &Fake, at: i64) -> Result<Outcome, Error> {
    let keys = keys()?;
    let prefix = ConversationPrefix::parse("WS")?;
    let open = |_: &store::send::MailboxSmtp| Ok::<_, SendFailure>(Shared(fake));
    Ok(run_once(app, keys.signer(), &prefix, None::<&FsBlobStore>, open, Timestamp::from_unix_micros(at)?).await?)
}

/// Comme `run`, avec le stockage des fichiers joints.
async fn run_with(app: &PgPool, fake: &Fake, blobs: &FsBlobStore) -> Result<Outcome, Error> {
    let keys = keys()?;
    let prefix = ConversationPrefix::parse("WS")?;
    let open = |_: &store::send::MailboxSmtp| Ok::<_, SendFailure>(Shared(fake));
    Ok(run_once(app, keys.signer(), &prefix, Some(blobs), open, Timestamp::from_unix_micros(T0)?).await?)
}

async fn state(pool: &PgPool) -> Result<(Option<String>, String), Error> {
    Ok(sqlx::query_as("SELECT o.send_error, m.delivery::text FROM outbox o JOIN messages m ON m.id = o.message_id")
        .fetch_one(pool)
        .await?)
}

/// La réponse part vers la première adresse qui ne rebondit pas, rattachée au fil du client, avec le `Message-ID`
/// réservé à la mise en file, et le message passe en « envoyé ».
#[tokio::test]
async fn ac_p1_t9b_worker_sends_composed_reply() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("ancienne@example.net", "bouncing"), ("nadia@example.net", "unverified")]).await?;
    sqlx::query("UPDATE mailboxes SET plus_addressing = true").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![]);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Sent);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Idle);
    let [mail] = fake.calls().try_into().map_err(|_| "un seul envoi attendu")?;
    assert_eq!((mail.from.as_str(), mail.to.as_str()), ("support@example.org", "nadia@example.net"));
    let raw = String::from_utf8(mail.raw)?.replace("\r\n ", " ");
    let header = |name: &str| {
        raw.lines()
            .find(|l| l.to_ascii_lowercase().starts_with(&format!("{name}:")))
            .map(|l| l[name.len() + 1..].trim().to_owned())
    };
    assert_eq!(header("message-id").as_deref(), Some(format!("<{MESSAGE}@reply.example.org>").as_str()));
    assert_eq!(header("in-reply-to").as_deref(), Some("<client-1@example.net>"));
    assert!(raw.contains("reste noir"), "le dernier message du client est cité : {raw}");
    assert_eq!(header("references").as_deref(), Some("<client-0@example.net> <client-1@example.net>"));
    assert!(header("subject").is_some_and(|s| s.contains("[WS-")), "{raw}");
    let reply_to = header("reply-to").ok_or("pas de Reply-To")?;
    let token = recipients_token(&[reply_to], "reply.example.org", &[keys()?.signer()]);
    assert_eq!(token, RecipientToken::Valid(ConversationId::parse(CONVERSATION)?));
    assert_eq!(state(&pool).await?, (None, "sent".to_owned()));
    Ok(())
}

/// P2-T19 : un passage d'envoi rend le nombre de lignes qu'il a prises en main, puis zéro quand il n'y a plus rien.
#[tokio::test]
async fn ac_p2_t19_send_batch_counts_what_it_handled() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![]);
    let (keys, prefix) = (keys()?, ConversationPrefix::parse("WS")?);
    let clock = testkit::FakeClock::new(Timestamp::from_unix_micros(T0)?);
    let open = |_: &store::send::MailboxSmtp| Ok::<_, SendFailure>(Shared(&fake));
    let (handled, end) =
        jobs::outbox::run_batch(&app, keys.signer(), &prefix, None::<&FsBlobStore>, open, &clock, || false).await;
    assert_eq!((handled, end.is_ok()), (1, true));
    let (handled, end) =
        jobs::outbox::run_batch(&app, keys.signer(), &prefix, None::<&FsBlobStore>, open, &clock, || false).await;
    assert_eq!((handled, end.is_ok()), (0, true));
    assert_eq!(fake.calls().len(), 1);
    app.close().await;
    let (handled, end) =
        jobs::outbox::run_batch(&app, keys.signer(), &prefix, None::<&FsBlobStore>, open, &clock, || false).await;
    assert_eq!((handled, end.is_err()), (0, true), "base fermée : le passage rend son erreur");
    Ok(())
}

/// Audit du 22 déc. 2026 (T3) : l'arrêt demandé pendant un envoi finit cet envoi, sans commencer le suivant ; l'autre
/// réponse attend dans la file, sans tentative comptée, et part au passage qui suit le redémarrage.
#[tokio::test]
async fn ac_p1_t9b_stop_ends_the_batch_between_two_replies() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    sqlx::raw_sql(
        "INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery)
           VALUES ('0190a8f0-0000-7000-8000-0000000000e2', '0190a8f0-0000-7000-8000-0000000000c1', 'public_reply',
                   '0190a8f0-0000-7000-8000-00000000000a', 'Une précision.', 'queued');
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, not_before, next_attempt_at)
           VALUES ('send_email', 'send_email:0190a8f0-0000-7000-8000-0000000000e2',
                   '{\"message_id\": \"0190a8f0-0000-7000-8000-0000000000e2\", \"conversation_id\": \"0190a8f0-0000-7000-8000-0000000000c1\"}',
                   '0190a8f0-0000-7000-8000-0000000000e2', 'epoch', 'epoch')",
    )
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![]);
    let (keys, prefix) = (keys()?, ConversationPrefix::parse("WS")?);
    let clock = testkit::FakeClock::new(Timestamp::from_unix_micros(T0)?);
    let open = |_: &store::send::MailboxSmtp| Ok::<_, SendFailure>(Shared(&fake));
    let stop = || !fake.calls().is_empty();
    let (handled, end) =
        jobs::outbox::run_batch(&app, keys.signer(), &prefix, None::<&FsBlobStore>, open, &clock, stop).await;
    end?;
    assert_eq!((handled, fake.calls().len()), (1, 1));
    let waiting: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM outbox
         WHERE kind = 'send_email' AND sent_at IS NULL AND attempts = 0 AND lease_until IS NULL AND dead_at IS NULL",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(waiting, 1);
    let (handled, end) =
        jobs::outbox::run_batch(&app, keys.signer(), &prefix, None::<&FsBlobStore>, open, &clock, || false).await;
    end?;
    assert_eq!((handled, fake.calls().len()), (1, 2));
    Ok(())
}

/// Boîte sans adresses « + » (réglage par défaut, EMAIL §3) : la réponse part sans `Reply-To` signé, le contact
/// répond donc à l'adresse de la boîte. Le réglage lu est celui de la base au moment de l'envoi.
#[tokio::test]
async fn ac_p1_t9b_worker_no_signed_reply_to_without_plus_addressing() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![]);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Sent);
    let [mail] = fake.calls().try_into().map_err(|_| "un seul envoi attendu")?;
    let raw = String::from_utf8(mail.raw)?;
    assert!(!raw.lines().any(|l| l.to_ascii_lowercase().starts_with("reply-to:")) && !raw.contains("+r."), "{raw}");
    assert!(raw.contains("In-Reply-To: <client-1@example.net>"), "{raw}");
    Ok(())
}

/// 5xx : un seul essai, le message est en échec, le code est gardé sans adresse.
#[tokio::test]
async fn ac_p1_t9b_worker_permanent_error_stops() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![Err(SendFailure::Permanent { code: Some(550) })]);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Failed);
    assert_eq!(run(&app, &fake, T0 + 86_400_000_000).await?, Outcome::Idle);
    assert_eq!(fake.calls().len(), 1);
    assert_eq!(state(&pool).await?, (Some("smtp_permanent:550".to_owned()), "failed".to_owned()));
    Ok(())
}

/// 4xx : relancé une minute plus tard avec le même `Message-ID` (un doublon éventuel reste un seul message pour le client).
#[tokio::test]
async fn ac_p1_t9b_worker_transient_error_retried_with_same_message_id() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![Err(SendFailure::Transient { code: Some(451) })]);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Retry);
    assert_eq!(run(&app, &fake, T0 + 30_000_000).await?, Outcome::Idle);
    assert_eq!(state(&pool).await?, (Some("smtp_transient:451".to_owned()), "queued".to_owned()));
    assert_eq!(run(&app, &fake, T0 + 61_000_000).await?, Outcome::Sent);
    let calls = fake.calls();
    let id = |m: &OutgoingMail| {
        String::from_utf8_lossy(&m.raw).lines().find(|l| l.starts_with("Message-ID:")).map(str::to_owned)
    };
    assert_eq!(calls.len(), 2);
    assert!(id(&calls[0]).is_some() && id(&calls[0]) == id(&calls[1]));
    assert_eq!(state(&pool).await?, (None, "sent".to_owned()));
    Ok(())
}

/// AC-MAIL-OUT-2 : un SMTP qui échoue trois fois puis réussit livre exactement un email. Chaque essai attend l'échéance
/// du barème (1 min, 5 min, 15 min), aucun essai avant elle, le même `Message-ID` à chaque essai (un doublon éventuel
/// reste un seul message pour le client), et plus rien ne part une fois l'envoi accepté.
#[tokio::test]
async fn ac_p1_t9b_smtp_retry_sends_once() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let app = app_pool(&pool).await?;
    let failures = [SendFailure::Transient { code: Some(451) }, SendFailure::Network, SendFailure::Tls];
    let fake = Fake::new(failures.into_iter().map(Err).collect());
    const SECOND: i64 = 1_000_000;
    let mut at = T0;
    for wait in [60, 300, 900] {
        assert_eq!(run(&app, &fake, at).await?, Outcome::Retry);
        assert_eq!(
            run(&app, &fake, at + (wait - 1) * SECOND).await?,
            Outcome::Idle,
            "essai avant l'échéance de {wait} s"
        );
        assert_eq!(state(&pool).await?.1, "queued");
        at += (wait + 1) * SECOND;
    }
    assert_eq!(run(&app, &fake, at).await?, Outcome::Sent);
    for later in [SECOND, 3_600 * SECOND, 30 * 86_400 * SECOND] {
        assert_eq!(run(&app, &fake, at + later).await?, Outcome::Idle);
    }
    let calls = fake.calls();
    assert_eq!(calls.len(), 4, "trois échecs puis un seul envoi accepté");
    let ids: Vec<Option<String>> = calls
        .iter()
        .map(|m| String::from_utf8_lossy(&m.raw).lines().find(|l| l.starts_with("Message-ID:")).map(str::to_owned))
        .collect();
    assert!(ids.iter().all(|id| id.is_some() && *id == ids[0]), "{ids:?}");
    assert_eq!(state(&pool).await?, (None, "sent".to_owned()));
    Ok(())
}

/// Résultat inconnu (coupure après le contenu) : jamais relancé, même des jours plus tard ; le message est en échec
/// `unknown_result` et la page dit de vérifier « Envoyés » avant de renvoyer.
#[tokio::test]
async fn ac_p1_t9c_unknown_result_never_retried() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![Err(SendFailure::Unknown)]);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Failed);
    for days in [1, 30] {
        assert_eq!(run(&app, &fake, T0 + days * 86_400_000_000).await?, Outcome::Idle);
    }
    assert_eq!(fake.calls().len(), 1);
    assert_eq!(state(&pool).await?, (Some("unknown_result".to_owned()), "failed".to_owned()));
    let number: i64 = sqlx::query_scalar("SELECT number FROM conversations").fetch_one(&pool).await?;
    let mut conn = pool.acquire().await?;
    let page = store::inbox::conversation(&mut conn, domain::ConversationNumber::new(number.try_into()?)?, None)
        .await?
        .ok_or("conversation absente")?;
    let delivery: Vec<&str> = page.messages.iter().map(|m| m.delivery.as_str()).collect();
    assert!(delivery.contains(&"unknown"), "{delivery:?}");
    Ok(())
}

/// Serveur injoignable (rien n'est parti) : relance normale avec le même `Message-ID`, puis succès.
#[tokio::test]
async fn ac_p1_t9c_unreachable_server_is_retried() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![Err(SendFailure::Network)]);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Retry);
    assert_eq!(state(&pool).await?, (Some("network".to_owned()), "queued".to_owned()));
    assert_eq!(run(&app, &fake, T0 + 61_000_000).await?, Outcome::Sent);
    Ok(())
}

/// Audit du 22 déc. 2026 (E4) : une boîte inutilisable (chiffrement ou identifiants refusés) garde la réponse en file, un
/// essai par heure après le barème, jusqu'à `OUTBOX_HOLD_MAX`. Une fois la boîte réparée, elle part une seule fois.
#[tokio::test]
async fn ac_p1_t9c_reply_waits_for_a_broken_mailbox() -> TestResult {
    const SECOND: i64 = 1_000_000;
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    sqlx::query("UPDATE outbox SET not_before = 'epoch'::timestamptz + $1 * interval '1 microsecond'")
        .bind(T0)
        .execute(&pool)
        .await?;
    let app = app_pool(&pool).await?;
    let refused = SendFailure::Auth { code: Some(535) };
    let fake = Fake::new([vec![Err(refused); 7], vec![Err(SendFailure::Tls); 2]].concat());
    let health = jobs::health::Health::default();
    let mut at = T0;
    for (done, wait) in [60, 300, 900, 3_600, 3_600, 3_600, 3_600, 3_600, 3_600].into_iter().enumerate() {
        let (capture, guard) = capture::Capture::install();
        assert_eq!(run(&app, &fake, at).await?, Outcome::Retry);
        drop(guard);
        let refused = capture.messages("mot de passe d'envoi refusé : corriger le secret de la boîte");
        assert_eq!(refused.len(), usize::from(done < 7), "essai {done}");
        assert!(refused.iter().all(|line| line.get("level").is_some_and(|level| level == "ERROR")));
        // Un refus isolé n'alerte pas ; dès le deuxième, la surveillance le dit.
        health.sending.refresh(&app, domain::outgoing::Sending::Replies, Timestamp::from_unix_micros(at)?).await?;
        let named = health.stalled(Timestamp::from_unix_micros(at)?);
        assert_eq!(named, if done >= 1 { vec!["envoi_bloque"] } else { vec![] }, "essai {done}");
        assert_eq!(batch(&app, &fake, at + (wait - 1) * SECOND).await?, 0, "essai avant l'échéance de {wait} s");
        assert_eq!(state(&pool).await?.1, "queued");
        at += wait * SECOND;
    }
    assert_eq!(run(&app, &fake, at).await?, Outcome::Sent);
    assert_eq!(run(&app, &fake, at + 86_400 * SECOND).await?, Outcome::Idle);
    assert_eq!(fake.calls().len(), 10, "neuf refus, puis un seul envoi accepté");
    assert_eq!(state(&pool).await?, (None, "sent".to_owned()));
    health.sending.refresh(&app, domain::outgoing::Sending::Replies, Timestamp::from_unix_micros(at)?).await?;
    assert!(health.stalled(Timestamp::from_unix_micros(at)?).is_empty(), "la file est débloquée");
    // La trace de remise garde une ligne par essai.
    assert_eq!(handovers(&pool).await?.iter().map(|r| r.3).collect::<Vec<_>>(), (1..=10).collect::<Vec<_>>());
    Ok(())
}

/// P2-T40a7 : le fournisseur refuse l'adresse de la boîte. Chaque réponse échoue au premier essai ; à la troisième personne
/// touchée la surveillance le dit, même si l'auteur a coupé l'avis « réponse en échec ». Une réponse qui part l'éteint.
#[tokio::test]
async fn ac_p2_t40_refused_replies_reach_the_watch() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    sqlx::raw_sql(
        "UPDATE outbox SET recipient = 'nadia@example.net';
         WITH m AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
           SELECT '0190a8f0-0000-7000-8000-0000000000c1', 'public_reply', '0190a8f0-0000-7000-8000-00000000000a',
                  'Suite', 'queued' FROM generate_series(1, 3) RETURNING *)
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, not_before, next_attempt_at)
           SELECT 'send_email', 'send_email:' || id, jsonb_build_object('message_id', id), id, id || '@example.net', 'epoch', 'epoch' FROM m",
    )
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![Err(SendFailure::Permanent { code: Some(550) }); 3]);
    let health = jobs::health::Health::default();
    for (second, (end, named)) in (0_i64..).zip([
        (Outcome::Failed, vec![]),
        (Outcome::Failed, vec![]),
        (Outcome::Failed, vec!["envoi_bloque"]),
        (Outcome::Sent, vec![]),
    ]) {
        let at = T0 + second * 1_000_000;
        assert_eq!(run(&app, &fake, at).await?, end, "essai {second}");
        let now = Timestamp::from_unix_micros(at)?;
        health.sending.refresh(&app, domain::outgoing::Sending::Replies, now).await?;
        assert_eq!(health.stalled(now), named, "essai {second}");
    }
    Ok(())
}

/// Un serveur qui ne rend sa réponse qu'au bout de deux minutes.
struct Slow<'a>(&'a testkit::FakeClock, Result<(), SendFailure>);

impl OutboundMail for Slow<'_> {
    async fn send(&self, _: &OutgoingMail) -> Result<(), SendFailure> {
        self.0.advance(std::time::Duration::from_mins(2)).map_err(|_| SendFailure::Unknown)?;
        self.1
    }
}

/// Audit du 22 déc. 2026 (08, T12) : l'heure d'un envoi et celle de la reprise partent de la fin de l'envoi, pas de son
/// début : après deux minutes d'attente, la reprise « dans une minute » était déjà échue.
#[tokio::test]
async fn ac_p1_t9b_outcome_dated_after_the_send() -> TestResult {
    for (result, column) in [
        (Err(SendFailure::Network), "SELECT (extract(epoch FROM next_attempt_at) * 1000000)::bigint FROM outbox"),
        (Ok(()), "SELECT (extract(epoch FROM sent_at) * 1000000)::bigint FROM outbox"),
    ] {
        let (pool, _db) = testkit::db::fresh().await?;
        fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
        let (app, keys) = (app_pool(&pool).await?, keys()?);
        let clock = testkit::FakeClock::new(Timestamp::from_unix_micros(T0)?);
        let open = |_: &store::send::MailboxSmtp| Ok::<_, SendFailure>(Slow(&clock, result));
        let prefix = ConversationPrefix::parse("WS")?;
        let (handled, done) =
            jobs::outbox::run_batch(&app, keys.signer(), &prefix, None::<&FsBlobStore>, open, &clock, || false).await;
        done?;
        assert_eq!(handled, 1);
        let at: i64 = sqlx::query_scalar(column).fetch_one(&pool).await?;
        assert_eq!((at - T0) / 1_000_000, if result.is_ok() { 120 } else { 180 }, "{column}");
    }
    Ok(())
}

/// Audit du 22 déc. 2026 (T6) : une panne du serveur de courrier de plus de 81 minutes ne perd plus la réponse. Elle attend
/// en file, un essai par heure, puis part une seule fois avec le même `Message-ID` ; un jour après son départ prévu, elle
/// passe en échec et la demande revient à l'équipe.
#[tokio::test]
async fn ac_p1_t9c_reply_survives_a_long_server_outage() -> TestResult {
    const HOUR: i64 = 3_600_000_000;
    let start = |pool: PgPool| async move {
        fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
        sqlx::query(
            "UPDATE outbox SET not_before = 'epoch'::timestamptz + $1 * interval '1 microsecond', attempts = 4",
        )
        .bind(T0)
        .execute(&pool)
        .await?;
        app_pool(&pool).await
    };
    let (pool, _db) = testkit::db::fresh().await?;
    let app = start(pool.clone()).await?;
    let down = [SendFailure::Network, SendFailure::Transient { code: Some(421) }, SendFailure::Network];
    let fake = Fake::new(down.into_iter().map(Err).collect());
    let verdict = jobs::outbox::Verdict::default();
    for hours in 2..5 {
        assert_eq!(run(&app, &fake, T0 + hours * HOUR).await?, Outcome::Retry, "{hours} h");
        assert_eq!(run(&app, &fake, T0 + (hours + 1) * HOUR - 1_000_000).await?, Outcome::Idle, "{hours} h");
        verdict.refresh(&app, domain::outgoing::Sending::Replies, Timestamp::from_unix_micros(T0)?).await?;
        assert!(verdict.blocked(), "une longue panne se voit : {hours} h");
    }
    assert_eq!(run(&app, &fake, T0 + 5 * HOUR).await?, Outcome::Sent);
    assert_eq!(run(&app, &fake, T0 + 48 * HOUR).await?, Outcome::Idle);
    let ids: Vec<Option<String>> = fake
        .calls()
        .iter()
        .map(|m| String::from_utf8_lossy(&m.raw).lines().find(|l| l.starts_with("Message-ID:")).map(str::to_owned))
        .collect();
    assert_eq!(ids.len(), 4, "trois pannes, puis un seul envoi accepté");
    assert!(ids.iter().all(|id| id.is_some() && *id == ids[0]), "{ids:?}");
    verdict.refresh(&app, domain::outgoing::Sending::Replies, Timestamp::from_unix_micros(T0)?).await?;
    assert!(!verdict.blocked());

    let (pool, _db) = testkit::db::fresh().await?;
    let app = start(pool.clone()).await?;
    set_status(&pool, "resolved").await?;
    let fake = Fake::new(vec![Err(SendFailure::Network); 2]);
    assert_eq!(run(&app, &fake, T0 + 23 * HOUR).await?, Outcome::Retry);
    assert_eq!(run(&app, &fake, T0 + 24 * HOUR).await?, Outcome::Failed);
    assert_eq!(state(&pool).await?, (Some("network".to_owned()), "failed".to_owned()));
    assert_eq!(conversation(&pool).await?.0, "open");
    Ok(())
}

/// Relecture : trente réponses en file devant un mot de passe refusé ne font pas trente identifications par heure (le
/// fournisseur verrouillerait le compte). Une seule réponse essaie, les autres attendent son prochain essai ; toutes
/// passent en échec après un jour, et toutes partent dès que le mot de passe est corrigé.
#[tokio::test]
async fn ac_p1_t9c_refused_password_tried_once_for_the_whole_mailbox() -> TestResult {
    const MINUTE: i64 = 60_000_000;
    for repaired in [false, true] {
        let (pool, _db) = testkit::db::fresh().await?;
        fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
        sqlx::raw_sql(
            "WITH m AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
               SELECT '0190a8f0-0000-7000-8000-0000000000c1', 'public_reply', '0190a8f0-0000-7000-8000-00000000000a',
                      'Suite', 'queued' FROM generate_series(1, 29) RETURNING *)
             INSERT INTO outbox (kind, idempotency_key, payload, message_id, not_before, next_attempt_at)
               SELECT 'send_email', 'send_email:' || id, jsonb_build_object('message_id', id), id, 'epoch', 'epoch' FROM m",
        )
        .execute(&pool)
        .await?;
        sqlx::query("UPDATE outbox SET not_before = 'epoch'::timestamptz + $1 * interval '1 microsecond'")
            .bind(T0)
            .execute(&pool)
            .await?;
        let app = app_pool(&pool).await?;
        let fake = Fake::new(vec![Err(SendFailure::Auth { code: Some(535) }); if repaired { 5 } else { 1_000 }]);
        let mut tries = Vec::new();
        for minute in 0..=(25 * 60) {
            let before = fake.calls().len();
            batch(&app, &fake, T0 + minute * MINUTE).await?;
            tries.extend(std::iter::repeat_n(minute, fake.calls().len() - before));
        }
        let ended: Vec<(String, i64)> =
            sqlx::query_as("SELECT delivery::text, count(*) FROM messages WHERE kind = 'public_reply' GROUP BY 1")
                .fetch_all(&pool)
                .await?;
        if repaired {
            assert_eq!(tries.get(..5), Some(&[0, 1, 6, 21, 81][..]));
            assert_eq!(tries.last(), Some(&142), "20 réponses par passage : {tries:?}");
            assert_eq!(ended, [("sent".to_owned(), 30)]);
        } else {
            assert_eq!(tries.len(), 4 + 24, "{tries:?}");
            assert_eq!(ended, [("failed".to_owned(), 30)]);
        }
    }
    Ok(())
}

/// Suite de la relecture : les annonces à l'équipe partent de la même boîte. Trente annonces et une réponse devant un mot
/// de passe refusé ne font ensemble qu'un essai par heure, au barème des réponses, et la surveillance le dit même si c'est
/// une annonce qui essaie. Mot de passe corrigé dans la journée : tout part. Sinon la réponse échoue après 24 h.
#[tokio::test]
async fn ac_p1_t9c_notices_and_replies_share_one_try_per_hour() -> TestResult {
    const MINUTE: i64 = 60_000_000;
    for repaired in [false, true] {
        let (pool, _db) = testkit::db::fresh().await?;
        fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
        sqlx::query("UPDATE outbox SET not_before = 'epoch'::timestamptz + $1 * interval '1 microsecond'")
            .bind(T0)
            .execute(&pool)
            .await?;
        let app = app_pool(&pool).await?;
        let fake = Fake::new(vec![Err(SendFailure::Auth { code: Some(535) }); if repaired { 26 } else { 1_000 }]);
        let prefix = ConversationPrefix::parse("WS")?;
        let open = |_: &store::send::MailboxSmtp| Ok::<_, SendFailure>(Shared(&fake));
        let verdict = jobs::outbox::Verdict::default();
        let mut tries = Vec::new();
        for minute in 0..=(25 * 60) {
            // Les annonces arrivent après le premier refus de la réponse, une par minute.
            if (1..=30).contains(&minute) {
                sqlx::query(
                    "INSERT INTO outbox (kind, idempotency_key, payload)
                     VALUES ('notify_agent', 'n:' || $1, jsonb_build_object('template', 'agent_login', 'agent_id', $2::text,
                             'about', $2::text, 'at_us', $3::bigint))",
                )
                .bind(minute)
                .bind(AGENT)
                .bind(T0 + minute * MINUTE)
                .execute(&pool)
                .await?;
            }
            let before = fake.calls().len();
            let clock = testkit::FakeClock::new(Timestamp::from_unix_micros(T0 + minute * MINUTE)?);
            jobs::notices::run_batch(&app, "https://support.example.org", &prefix, open, &clock, || false).await.1?;
            batch(&app, &fake, T0 + minute * MINUTE).await?;
            tries.extend(std::iter::repeat_n(minute, fake.calls().len() - before));
            verdict
                .refresh(&app, domain::outgoing::Sending::Replies, Timestamp::from_unix_micros(T0 + minute * MINUTE)?)
                .await?;
            if minute < 1_440 {
                assert_eq!(verdict.blocked(), (1..1_401).contains(&minute) || (!repaired && minute > 0), "{minute}");
            }
        }
        assert_eq!(tries.get(..6), Some(&[0, 1, 6, 21, 81, 141][..]), "{tries:?}");
        let sent: i64 =
            sqlx::query_scalar("SELECT count(*) FROM outbox WHERE sent_at IS NOT NULL").fetch_one(&pool).await?;
        let reply: String = sqlx::query_scalar("SELECT delivery::text FROM messages WHERE id = $1::uuid")
            .bind(MESSAGE)
            .fetch_one(&pool)
            .await?;
        if repaired {
            assert_eq!((sent, reply.as_str()), (31, "sent"));
        } else {
            assert_eq!((sent, reply.as_str()), (0, "failed"));
            let day: Vec<i64> = tries.iter().copied().filter(|minute| *minute < 1_440).collect();
            assert_eq!(day.len(), 4 + 23, "{tries:?}");
            assert_eq!(tries.len(), day.len() + 1, "une ligne trop ancienne ne libère pas la suivante : {tries:?}");
        }
    }
    Ok(())
}

/// Relecture de sécurité (m2) : la réponse qui prend le relais de celle qui essayait (annulée, ou morte après 24 h) garde le
/// rythme atteint par la boîte, un essai par heure, au lieu de repartir à 1, 5 et 15 minutes.
#[tokio::test]
async fn ac_p1_t9c_next_reply_keeps_the_hourly_pace() -> TestResult {
    const MINUTE: i64 = 60_000_000;
    // Minute de l'annulation, départ prévu de la seconde, durée suivie, derniers essais. Annulée dès son premier essai : la
    // seconde compte ce refus avec le sien (5, 15 puis 60 minutes).
    for (cancelled, due, end, expected) in [
        (Some(100), 90, 330, [141, 201, 261, 321]),
        (None, 600, 1_710, [1_521, 1_581, 1_641, 1_701]),
        (Some(1), 1, 90, [1, 6, 21, 81]),
    ] {
        let (pool, _db) = testkit::db::fresh().await?;
        fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
        sqlx::query("UPDATE outbox SET not_before = 'epoch'::timestamptz + $1 * interval '1 microsecond'")
            .bind(T0)
            .execute(&pool)
            .await?;
        sqlx::query(
            "WITH m AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
               VALUES ($1::uuid, 'public_reply', $2::uuid, 'Suite', 'queued') RETURNING id)
             INSERT INTO outbox (kind, idempotency_key, payload, message_id, not_before, next_attempt_at)
               SELECT 'send_email', 'send_email:' || id, jsonb_build_object('message_id', id), id, t, t
                 FROM m, (SELECT 'epoch'::timestamptz + $3 * interval '1 microsecond' AS t) due",
        )
        .bind(CONVERSATION)
        .bind(AGENT)
        .bind(T0 + due * MINUTE)
        .execute(&pool)
        .await?;
        let app = app_pool(&pool).await?;
        let fake = Fake::new(vec![Err(SendFailure::Auth { code: Some(535) }); 1_000]);
        let mut tries = Vec::new();
        for minute in 0..=end {
            if cancelled == Some(minute) {
                sqlx::query("UPDATE outbox SET cancelled_at = now() WHERE message_id = $1::uuid")
                    .bind(MESSAGE)
                    .execute(&pool)
                    .await?;
            }
            let before = fake.calls().len();
            batch(&app, &fake, T0 + minute * MINUTE).await?;
            tries.extend(std::iter::repeat_n(minute, fake.calls().len() - before));
        }
        assert_eq!(tries.get(tries.len().saturating_sub(4)..), Some(&expected[..]), "{tries:?}");
    }
    Ok(())
}

/// L'attente est bornée : un jour après le départ prévu, la réponse passe en échec, la demande revient à l'équipe et la
/// surveillance se tait. Un échec passager ordinaire n'est pas dit « boîte bloquée ».
#[tokio::test]
async fn ac_p1_t9c_wait_for_a_broken_mailbox_is_bounded() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    set_status(&pool, "resolved").await?;
    sqlx::query(
        "UPDATE outbox SET not_before = 'epoch'::timestamptz + $1 * interval '1 microsecond', attempts = 4,
                           send_error = 'smtp_transient:451'",
    )
    .bind(T0)
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    let verdict = jobs::outbox::Verdict::default();
    verdict.refresh(&app, domain::outgoing::Sending::Replies, Timestamp::from_unix_micros(T0)?).await?;
    assert!(!verdict.blocked(), "451 : échec ordinaire");
    let fake = Fake::new(vec![Err(SendFailure::Auth { code: None }); 2]);
    let day = 86_400_000_000;
    assert_eq!(run(&app, &fake, T0 + day - 3_600_000_000).await?, Outcome::Retry);
    verdict.refresh(&app, domain::outgoing::Sending::Replies, Timestamp::from_unix_micros(T0)?).await?;
    assert!(verdict.blocked());
    verdict.clear();
    assert!(!verdict.blocked(), "envoi éteint à l'écran : plus rien en panne");
    verdict.refresh(&app, domain::outgoing::Sending::Replies, Timestamp::from_unix_micros(T0)?).await?;
    assert!(verdict.blocked());
    assert_eq!(run(&app, &fake, T0 + day).await?, Outcome::Failed);
    assert_eq!(state(&pool).await?, (Some("smtp_transient".to_owned()), "failed".to_owned()));
    assert_eq!(conversation(&pool).await?.0, "open");
    verdict.refresh(&app, domain::outgoing::Sending::Replies, Timestamp::from_unix_micros(T0)?).await?;
    assert!(!verdict.blocked());
    Ok(())
}

/// Audit du 22 déc. 2026 (07, E9) : la réponse cite les identifiants tels que le client les a écrits, relus dans le brut de
/// son email, et non leur forme normalisée. Un brut qui porte d'autres identifiants n'est pas cru.
#[tokio::test]
async fn ac_p1_t9b_reply_cites_ids_as_sent() -> TestResult {
    let blobs = blob_store("ids")?;
    // Dans le brut : `Message-ID`, `References` ; puis ce que cite la réponse.
    let as_sent = ("Client-1@EXAMPLE.net", "client-0@Example.NET");
    let kept = ("Client-1@example.net", "client-0@example.net");
    use domain::ports::BlobStore;
    for (sent, cited) in
        [(as_sent, as_sent), (("Autre@EXAMPLE.net", as_sent.1), kept), ((as_sent.0, "autre@example.net"), kept)]
    {
        let (pool, _db) = testkit::db::fresh().await?;
        fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
        let raw = format!("Message-ID: <{}>\r\nReferences: <{}>\r\n\r\nBonjour", sent.0, sent.1);
        sqlx::query("UPDATE email_meta SET rfc_message_id = 'Client-1@example.net', raw_sha256 = $1")
            .bind(blobs.put(raw.as_bytes())?.as_bytes().as_slice())
            .execute(&pool)
            .await?;
        let fake = Fake::new(vec![]);
        assert_eq!(run_with(&app_pool(&pool).await?, &fake, &blobs).await?, Outcome::Sent);
        let raw = String::from_utf8(fake.calls().first().ok_or("rien n'est parti")?.raw.clone())?;
        let lines: Vec<&str> = raw.lines().collect();
        assert!(lines.contains(&format!("In-Reply-To: <{}>", cited.0).as_str()), "{raw}");
        assert!(lines.contains(&format!("References: <{}> <{}>", cited.1, cited.0).as_str()), "{raw}");
    }
    Ok(())
}

/// Plus aucune adresse utilisable au moment de partir : rien n'est envoyé, le message est en échec.
#[tokio::test]
async fn ac_p1_t9b_worker_without_recipient_fails_no_recipient() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "bouncing")]).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![]);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Failed);
    assert!(fake.calls().is_empty());
    assert_eq!(state(&pool).await?, (Some("no_recipient".to_owned()), "failed".to_owned()));
    Ok(())
}

/// Aucune adresse ne figure dans la ligne d'outbox ni dans son erreur (INV-11).
#[tokio::test]
async fn ac_p1_t9b_outbox_row_keeps_no_address_after_send() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![Err(SendFailure::Transient { code: Some(451) })]);
    run(&app, &fake, T0).await?;
    let dump: String = sqlx::query_scalar("SELECT o::text FROM outbox o").fetch_one(&pool).await?;
    assert!(!dump.contains("nadia") && !dump.contains("example.net"), "{dump}");
    Ok(())
}

/// Un domaine de réponse que la construction MIME refuse : rien ne part, fin définitive en `compose_failed`.
#[tokio::test]
async fn ac_p1_t9b_worker_compose_failure_ends_as_compose_failed() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    sqlx::query("UPDATE mailboxes SET reply_domain = 'domaine invalide'").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![]);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Failed);
    assert!(fake.calls().is_empty());
    assert_eq!(state(&pool).await?, (Some("compose_failed".to_owned()), "failed".to_owned()));
    Ok(())
}

/// Un secret qui n'est pas `mailbox-…` n'est jamais lu pour une boîte, même présent et valide dans le dossier des
/// secrets (`db_password`, `csrf_key`, `reply_key` partiraient vers le serveur SMTP de la boîte).
#[test]
fn ac_p1_t9b_opener_refuses_non_mailbox_secret() -> TestResult {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("opener");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    for name in ["db_password", "csrf_key", "reply_key", "mailbox-ok"] {
        std::fs::write(dir.join(name), "aaaa")?;
        std::fs::set_permissions(dir.join(name), std::fs::Permissions::from_mode(0o400))?;
    }
    let open = jobs::outbox::smtp_opener(&dir);
    let mailbox = |secret: &str| store::send::MailboxSmtp {
        address: "support@example.org".to_owned(),
        reply_domain: "reply.example.org".to_owned(),
        host: "smtp.example.org".to_owned(),
        port: 587,
        user: "support@example.org".to_owned(),
        secret_ref: secret.to_owned(),
        plus_addressing: false,
    };
    for refused in ["db_password", "csrf_key", "reply_key", "../db_password", "mailbox-absent", "mailbox-"] {
        assert!(open(&mailbox(refused)).is_err(), "{refused}");
    }
    assert!(open(&mailbox("mailbox-ok")).is_ok());
    Ok(())
}

/// (statut, version, types des événements) de la conversation de test.
async fn conversation(pool: &PgPool) -> Result<(String, i64, Vec<String>), Error> {
    let (status, version): (String, i64) =
        sqlx::query_as("SELECT status::text, version FROM conversations WHERE id = $1::uuid")
            .bind(CONVERSATION)
            .fetch_one(pool)
            .await?;
    let events =
        sqlx::query_scalar("SELECT type FROM conversation_events WHERE conversation_id = $1::uuid ORDER BY id")
            .bind(CONVERSATION)
            .fetch_all(pool)
            .await?;
    Ok((status, version, events))
}

/// F-MAIL-OUT-5 : la conversation reste « ouverte » tant que rien n'est parti (mise en file, échec, relance) et passe
/// « en attente » dans la même transaction que `delivery = 'sent'`, avec le fait `PublicReplySent`, une seule fois.
#[tokio::test]
async fn ac_p1_t9c_status_pending_only_after_send() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let app = app_pool(&pool).await?;
    let (status, version, events) = conversation(&pool).await?;
    assert_eq!((status.as_str(), events.len()), ("open", 0));
    let fake = Fake::new(vec![Err(SendFailure::Transient { code: Some(451) })]);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Retry);
    assert_eq!(conversation(&pool).await?, ("open".to_owned(), version, vec![]));
    assert_eq!(run(&app, &fake, T0 + 61_000_000).await?, Outcome::Sent);
    assert_eq!(state(&pool).await?, (None, "sent".to_owned()));
    let (status, after, events) = conversation(&pool).await?;
    assert_eq!((status.as_str(), after), ("pending", version + 1));
    assert_eq!(events, vec!["PublicReplySent".to_owned(), "StatusChanged".to_owned()]);
    // Une seconde passe ne rejoue rien.
    assert_eq!(run(&app, &fake, T0 + 3_600_000_000).await?, Outcome::Idle);
    assert_eq!(conversation(&pool).await?.1, version + 1);
    Ok(())
}

/// Un refus définitif ne change pas le statut d'une demande restée ouverte : rien n'est parti. Le fait est au journal.
#[tokio::test]
async fn ac_p1_t9c_failed_send_keeps_status() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let app = app_pool(&pool).await?;
    let (_, version, _) = conversation(&pool).await?;
    let fake = Fake::new(vec![Err(SendFailure::Permanent { code: Some(550) })]);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Failed);
    let failed = ("open".to_owned(), version + 1, vec!["PublicReplyFailed".to_owned()]);
    assert_eq!(conversation(&pool).await?, failed);
    Ok(())
}

/// 168 h après `at`, le passage des échéances ; rend le statut de la demande.
async fn status_a_week_later(app: &PgPool, at: i64) -> Result<String, Error> {
    let later = Timestamp::from_unix_micros(at + 168 * 3_600_000_000)?;
    let repo = store::conversation::PgRepo::new(app.clone());
    jobs::timers::auto_status_pass(&repo, later, 100, domain::sla::AutoClose::On, domain::sla::AutoDelays::default())
        .await?;
    Ok(conversation(app).await?.0)
}

/// Audit du 22 déc. 2026 (D-1, B2, T1) : le client écrit entre la mise en file et l'envoi. La réponse part, mais la
/// demande reste « ouverte » : personne n'a lu ce message. Une semaine plus tard, elle l'est toujours.
#[tokio::test]
async fn ac_p1_t9_client_message_before_send_keeps_request_open() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![Err(SendFailure::Transient { code: Some(451) })]);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Retry);
    client_writes(&pool, &app, CONVERSATION, T0 + 30_000_000).await?;
    assert_eq!(run(&app, &fake, T0 + 61_000_000).await?, Outcome::Sent);
    let (status, _, events) = conversation(&pool).await?;
    assert_eq!(status, "open");
    assert_eq!(events, ["MessageReceived", "PublicReplySent"]);
    assert_eq!(status_a_week_later(&app, T0 + 61_000_000).await?, "open");
    Ok(())
}

/// Même cas, avec un message daté du début de son lot de réception, donc « avant » la réponse, mais entré après elle :
/// c'est l'ordre d'entrée qui compte, pas les dates.
#[tokio::test]
async fn ac_p1_t9_client_message_from_an_earlier_batch_keeps_request_open() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let app = app_pool(&pool).await?;
    sqlx::query(
        "UPDATE messages SET created_at = 'epoch'::timestamptz + $1 * interval '1 microsecond' WHERE id = $2::uuid",
    )
    .bind(T0)
    .bind(MESSAGE)
    .execute(&pool)
    .await?;
    client_writes(&pool, &app, CONVERSATION, T0 - 20_000_000).await?;
    assert_eq!(run(&app, &Fake::new(vec![]), T0 + 15_000_000).await?, Outcome::Sent);
    assert_eq!(conversation(&pool).await?.0, "open");
    assert_eq!(status_a_week_later(&app, T0 + 15_000_000).await?, "open");
    Ok(())
}

/// Relecture : un message rangé en indésirable entre la mise en file et l'envoi ne rouvre rien, mais personne ne l'a lu : la
/// demande reste « ouverte » et ne se résout pas seule une semaine après.
#[tokio::test]
async fn ac_p1_t9_junk_message_before_send_keeps_request_open() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let app = app_pool(&pool).await?;
    email_enters(&pool, &app, CONVERSATION, T0, domain::classify::Category::Spam).await?;
    assert_eq!(run(&app, &Fake::new(vec![]), T0 + 15_000_000).await?, Outcome::Sent);
    let (status, _, events) = conversation(&pool).await?;
    assert_eq!((status.as_str(), events), ("open", vec!["PublicReplySent".to_owned()]));
    assert_eq!(status_a_week_later(&app, T0 + 15_000_000).await?, "open");
    Ok(())
}

/// Une réponse automatique ou un rebond entré pendant l'envoi n'est pas un message du client : la demande passe « en
/// attente » comme d'habitude (AC-MAIL-IN-3).
#[tokio::test]
async fn ac_p1_t9_automatic_email_before_send_does_not_hold_pending() -> TestResult {
    use domain::classify::{AutoReplySignal, Category};
    for category in [Category::AutoReply(AutoReplySignal::Header), Category::Bounce] {
        let (pool, _db) = testkit::db::fresh().await?;
        fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
        let app = app_pool(&pool).await?;
        email_enters(&pool, &app, CONVERSATION, T0, category).await?;
        assert_eq!(run(&app, &Fake::new(vec![]), T0 + 15_000_000).await?, Outcome::Sent);
        let (status, _, events) = conversation(&pool).await?;
        assert_eq!(status, "pending", "{category:?}");
        assert_eq!(events, ["PublicReplySent", "StatusChanged"], "{category:?}");
    }
    Ok(())
}

/// La base refuse d'écrire l'issue d'un envoi, avec le code `sqlstate` ; `essais` compte les tentatives (une séquence
/// garde son compte malgré l'annulation de la transaction).
async fn refuse_outcome(pool: &PgPool, delivery: &str, sqlstate: &str) -> Result<(), Error> {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE SEQUENCE essais; GRANT USAGE ON SEQUENCE essais TO app_rw;
         CREATE FUNCTION refus() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN IF NEW.delivery = '{delivery}' AND NEW.id = '{MESSAGE}' AND nextval('essais') <= 10 THEN
             RAISE EXCEPTION 'refus injecté' USING ERRCODE = '{sqlstate}';
         END IF; RETURN NEW; END $$;
         CREATE TRIGGER refus BEFORE UPDATE ON messages FOR EACH ROW EXECUTE FUNCTION refus()"
    )))
    .execute(pool)
    .await?;
    Ok(())
}

async fn attempts(pool: &PgPool) -> Result<i64, Error> {
    Ok(sqlx::query_scalar("SELECT CASE WHEN is_called THEN last_value ELSE 0 END FROM essais").fetch_one(pool).await?)
}

/// Un échec connu que la base, gênée, refuse un instant d'écrire est réessayé un nombre borné de fois ; une erreur qui ne
/// passera pas seule ne l'est pas.
#[tokio::test]
async fn ac_p1_t9_known_failure_write_retried_only_when_transient() -> TestResult {
    for (sqlstate, tries) in [("40001", i64::from(domain::limits::SEND_RECORD_ATTEMPTS)), ("23514", 1)] {
        let (pool, _db) = testkit::db::fresh().await?;
        fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
        refuse_outcome(&pool, "failed", sqlstate).await?;
        let app = app_pool(&pool).await?;
        let fake = Fake::new(vec![Err(SendFailure::Permanent { code: Some(550) })]);
        assert!(run(&app, &fake, T0).await.is_err(), "{sqlstate}");
        assert_eq!(attempts(&pool).await?, tries, "{sqlstate}");
    }
    Ok(())
}

/// Même règle pour « envoyé », une fois l'email parti : un nombre borné d'essais d'écriture, et un seul email.
#[tokio::test]
async fn ac_p2_t19_sent_write_retried_only_when_transient() -> TestResult {
    for (sqlstate, tries) in [("40001", i64::from(domain::limits::SEND_RECORD_ATTEMPTS)), ("23514", 1)] {
        let (pool, _db) = testkit::db::fresh().await?;
        fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
        refuse_outcome(&pool, "sent", sqlstate).await?;
        let app = app_pool(&pool).await?;
        let fake = Fake::new(vec![]);
        assert!(run(&app, &fake, T0).await.is_err(), "{sqlstate}");
        assert_eq!((attempts(&pool).await?, fake.calls().len()), (tries, 1), "{sqlstate}");
    }
    Ok(())
}

/// Un passage d'envoi complet ; rend le nombre de lignes prises en main.
async fn batch(app: &PgPool, fake: &Fake, at: i64) -> Result<u64, Error> {
    let (keys, prefix) = (keys()?, ConversationPrefix::parse("WS")?);
    let clock = testkit::FakeClock::new(Timestamp::from_unix_micros(at)?);
    let open = |_: &store::send::MailboxSmtp| Ok::<_, SendFailure>(Shared(fake));
    let (handled, end) =
        jobs::outbox::run_batch(app, keys.signer(), &prefix, None::<&FsBlobStore>, open, &clock, || false).await;
    end?;
    Ok(handled)
}

/// Audit du 22 déc. 2026 (08, T5) : une boîte injoignable, ou qui coupe en plein envoi, coûte une attente par passage, pas
/// une par réponse. Ses autres réponses attendent sans tentative comptée, celles des autres boîtes partent. Un refus qui
/// vise un message n'écarte pas sa boîte.
#[tokio::test]
async fn ac_p1_t9b_slow_mailbox_set_aside_for_the_pass() -> TestResult {
    let refused = SendFailure::Permanent { code: Some(550) };
    let busy = SendFailure::Transient { code: Some(451) };
    for (failure, calls, untouched) in [
        (SendFailure::Network, 2, 2),
        (SendFailure::Tls, 2, 2),
        (SendFailure::Transient { code: Some(421) }, 2, 2),
        (SendFailure::Unknown, 2, 2),
        (SendFailure::Auth { code: Some(535) }, 2, 2),
        (refused, 4, 0),
        (busy, 4, 0),
    ] {
        let (pool, _db) = testkit::db::fresh().await?;
        fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
        // Trois réponses dans la boîte malade, puis une dans une autre boîte, la dernière de la file.
        sqlx::raw_sql(
            "INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
               VALUES ('0190a8f0-0000-7000-8000-0000000000b2', 'autre@example.org', 'reply.example.org', 'imap', 993,
                       'smtp', 587, 'mailbox-autre');
             INSERT INTO conversations (id, contact_id, mailbox_id, channel, subject, status, status_since)
               VALUES ('0190a8f0-0000-7000-8000-0000000000c2', '0190a8f0-0000-7000-8000-0000000000d1',
                       '0190a8f0-0000-7000-8000-0000000000b2', 'email', 'Autre', 'open', now());
             WITH m AS (INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery)
               SELECT ('0190a8f0-0000-7000-8000-0000000000e' || n)::uuid,
                      ('0190a8f0-0000-7000-8000-0000000000c' || CASE n WHEN 4 THEN 2 ELSE 1 END)::uuid, 'public_reply',
                      '0190a8f0-0000-7000-8000-00000000000a', 'Suite', 'queued' FROM generate_series(2, 4) n RETURNING *)
             INSERT INTO outbox (kind, idempotency_key, payload, message_id, not_before, next_attempt_at)
               SELECT 'send_email', 'send_email:' || id, jsonb_build_object('message_id', id), id, 'epoch',
                      'epoch'::timestamptz + interval '1 second' * right(id::text, 1)::int FROM m",
        )
        .execute(&pool)
        .await?;
        sqlx::query("UPDATE outbox SET not_before = 'epoch'::timestamptz + $1 * interval '1 microsecond'")
            .bind(T0)
            .execute(&pool)
            .await?;
        let app = app_pool(&pool).await?;
        let fake = Fake::new(vec![Err(failure)]);
        batch(&app, &fake, T0).await?;
        let sent = fake.calls();
        assert_eq!(sent.len(), calls, "{failure:?}");
        assert_eq!(sent.last().map(|m| m.from.as_str().to_owned()).as_deref(), Some("autre@example.org"));
        let waiting = "SELECT count(*) FROM outbox
                       WHERE kind = 'send_email' AND attempts = 0 AND lease_until IS NULL AND dead_at IS NULL";
        assert_eq!(sqlx::query_scalar::<_, i64>(waiting).fetch_one(&pool).await?, untouched, "{failure:?}");
        // Écartée pour ce passage seulement ; un mot de passe refusé, jusqu'au prochain essai de la réponse refusée.
        batch(&app, &fake, T0).await?;
        let held = if matches!(failure, SendFailure::Auth { .. }) { untouched } else { 0 };
        assert_eq!(sqlx::query_scalar::<_, i64>(waiting).fetch_one(&pool).await?, held, "{failure:?}");
        batch(&app, &fake, T0 + 60_000_000).await?;
        assert_eq!(sqlx::query_scalar::<_, i64>(waiting).fetch_one(&pool).await?, 0, "{failure:?}");
    }
    Ok(())
}

/// Relecture : les baux échus se classent une fois par passage. Une ligne que la base refuse de classer n'est tentée
/// qu'une fois et n'empêche pas les autres réponses de partir.
#[tokio::test]
async fn ac_p1_t9_lost_sends_handled_once_per_batch() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    sqlx::query("UPDATE outbox SET attempts = 1, lease_until = 'epoch'::timestamptz + $1 * interval '1 microsecond'")
        .bind(T0)
        .execute(&pool)
        .await?;
    sqlx::query(
        "WITH m AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
                    SELECT conversation_id, kind, author_agent_id, 'Autre chose.', 'queued' FROM messages, generate_series(1, 3)
                    WHERE id = $1::uuid RETURNING id)
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, not_before, next_attempt_at)
         SELECT 'send_email', 'send_email:' || id, '{}', id, 'epoch', 'epoch' FROM m",
    )
    .bind(MESSAGE)
    .execute(&pool)
    .await?;
    refuse_outcome(&pool, "failed", "23514").await?;
    let app = app_pool(&pool).await?;
    assert_eq!(batch(&app, &Fake::new(vec![]), T0).await?, 3);
    assert_eq!(attempts(&pool).await?, 1);
    Ok(())
}

/// Un message entré avant la réponse (celui auquel elle répond) ne retient rien : la demande passe « en attente ».
#[tokio::test]
async fn ac_p1_t9_client_message_before_reply_does_not_hold_pending() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let app = app_pool(&pool).await?;
    client_writes(&pool, &app, CONVERSATION, T0).await?;
    // La réponse est mise en file après lui : son identifiant est tiré à ce moment-là.
    let message: String = sqlx::query_scalar(
        "WITH m AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
                    SELECT conversation_id, kind, author_agent_id, 'Salam, bien reçu.', 'queued' FROM messages
                    WHERE id = $1::uuid RETURNING id)
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, not_before, next_attempt_at)
         SELECT 'send_email', 'send_email:' || id, '{}', id, 'epoch', 'epoch' FROM m RETURNING message_id::text",
    )
    .bind(MESSAGE)
    .fetch_one(&pool)
    .await?;
    sqlx::query("DELETE FROM outbox WHERE message_id <> $1::uuid").bind(&message).execute(&pool).await?;
    assert_eq!(run(&app, &Fake::new(vec![]), T0 + 15_000_000).await?, Outcome::Sent);
    assert_eq!(conversation(&pool).await?.0, "pending");
    Ok(())
}

/// Met la demande de test dans un statut que l'agent ou l'envoi précédent lui a donné.
async fn set_status(pool: &PgPool, status: &str) -> Result<(), Error> {
    sqlx::query(
        "UPDATE conversations SET status = $1::conv_status, status_since = 'epoch'::timestamptz + $2 * interval '1 microsecond',
                status_by_kind = CASE WHEN $1 = 'resolved' THEN 'system' END,
                snoozed_until = CASE WHEN $1 = 'snoozed' THEN 'epoch'::timestamptz + $2 * interval '1 microsecond' + interval '30 days' END",
    )
    .bind(status)
    .bind(T0)
    .execute(pool)
    .await?;
    Ok(())
}

/// Audit du 22 déc. 2026 (D-3) : une réponse définitivement refusée ramène devant l'équipe une demande sortie
/// d'« ouverte », avec un fait au journal ; elle n'est plus résolue toute seule.
#[tokio::test]
async fn ac_p1_t9_failed_reply_brings_request_back() -> TestResult {
    for status in ["pending", "resolved", "snoozed"] {
        let (pool, _db) = testkit::db::fresh().await?;
        fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
        set_status(&pool, status).await?;
        let app = app_pool(&pool).await?;
        let fake = Fake::new(vec![Err(SendFailure::Permanent { code: Some(550) })]);
        assert_eq!(run(&app, &fake, T0).await?, Outcome::Failed);
        let (after, version, events) = conversation(&pool).await?;
        assert_eq!((after.as_str(), version), ("open", 1), "{status}");
        assert_eq!(events, ["PublicReplyFailed", "StatusChanged"], "{status}");
        assert_eq!(status_a_week_later(&app, T0).await?, "open", "{status}");
    }
    Ok(())
}

/// Même règle quand le travailleur a disparu : bail échu, résultat inconnu, un humain doit regarder. Une seule fois.
#[tokio::test]
async fn ac_p1_t9_lost_send_brings_request_back() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    set_status(&pool, "resolved").await?;
    sqlx::query("UPDATE outbox SET attempts = 1, lease_until = 'epoch'::timestamptz + $1 * interval '1 microsecond'")
        .bind(T0)
        .execute(&pool)
        .await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![]);
    for _ in 0..2 {
        assert_eq!(batch(&app, &fake, T0).await?, 0);
        assert_eq!(state(&pool).await?, (Some("unknown_result".to_owned()), "failed".to_owned()));
        let (status, version, events) = conversation(&pool).await?;
        assert_eq!((status.as_str(), version), ("open", 1));
        assert_eq!(events, ["PublicReplyFailed", "StatusChanged"]);
    }
    assert!(fake.calls().is_empty());
    Ok(())
}

type Gesture = fn(domain::authz::CanAssign) -> domain::decide::Command;

/// Un geste de statut de l'agent sur la demande, par le même chemin que l'écran.
async fn gesture(app: &PgPool, command: Gesture) -> Result<(), Error> {
    use domain::decide::{State, decide};
    let repo = store::conversation::PgRepo::new(app.clone());
    let conversation = repo.load(domain::ConversationId::parse(CONVERSATION)?).await?.ok_or("absente")?;
    let agent = domain::AgentId::parse("0190a8f0-0000-7000-8000-00000000000a")?;
    let cap = domain::authz::can_assign(&testkit::active_principal(agent, domain::role::Role::Agent)?)?;
    let now = Timestamp::from_unix_micros(T0)?;
    let decided = decide(&State::Opened(Box::new(conversation)), command(cap), now)?;
    repo.commit(store::conversation::Change { decided: &decided, now, outbox: &[], audit: None }).await?;
    Ok(())
}

/// Audit du 22 déc. 2026 (B8) : l'agent envoie, puis résout, reporte ou rouvre avant le départ. Son dernier geste gagne :
/// l'envoi s'écrit au journal et le statut reste, échéance du report comprise. Un échec ramène toujours la demande.
#[tokio::test]
async fn ac_p1_t9_status_chosen_after_the_reply_is_kept() -> TestResult {
    use domain::decide::Command;
    let resolve: Gesture = |cap| Command::Resolve { cap };
    let reopen: Gesture = |cap| Command::Reopen { cap };
    let snooze: Gesture =
        |cap| Command::Snooze { cap, until: Timestamp::from_unix_micros(T0 + 86_400_000_000).unwrap() };
    for (gestures, kept) in [(vec![resolve], "resolved"), (vec![snooze], "snoozed"), (vec![resolve, reopen], "open")] {
        for refused in [false, true] {
            let (pool, _db) = testkit::db::fresh().await?;
            fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
            let app = app_pool(&pool).await?;
            for command in &gestures {
                gesture(&app, *command).await?;
            }
            let state = "SELECT row(status, status_since, snoozed_until, status_by_agent)::text FROM conversations";
            let before: String = sqlx::query_scalar(state).fetch_one(&pool).await?;
            let script = if refused { vec![Err(SendFailure::Permanent { code: Some(550) })] } else { vec![] };
            run(&app, &Fake::new(script), T0 + 15_000_000).await?;
            let (status, _, events) = conversation(&pool).await?;
            if refused {
                assert_eq!(status, "open", "{kept} : un échec revient devant l'équipe");
                continue;
            }
            assert_eq!(status, kept);
            assert_eq!(sqlx::query_scalar::<_, String>(state).fetch_one(&pool).await?, before, "{kept}");
            assert_eq!(events.last().map(String::as_str), Some("PublicReplySent"), "{kept}");
        }
    }
    Ok(())
}

/// Le geste compte seulement s'il est encore le dernier mot : fait avant la réponse, avant un renvoi, ou déjà remplacé
/// par le système (échec qui a rouvert la demande), il ne retient pas « en attente ».
#[tokio::test]
async fn ac_p1_t9_status_chosen_before_the_send_does_not_hold_pending() -> TestResult {
    use domain::decide::Command;
    let resolve: Gesture = |cap| Command::Resolve { cap };
    // Résolue, puis réponse (la ligne d'envoi est écrite après le geste).
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let app = app_pool(&pool).await?;
    gesture(&app, resolve).await?;
    sqlx::query("UPDATE outbox SET id = uuidv7()").execute(&pool).await?;
    assert_eq!(run(&app, &Fake::new(vec![]), T0 + 15_000_000).await?, Outcome::Sent);
    assert_eq!(conversation(&pool).await?.0, "pending");
    // Réponse, résolue, résultat inconnu (la demande revient), puis copie retrouvée.
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let app = app_pool(&pool).await?;
    gesture(&app, resolve).await?;
    let unknown = Fake::new(vec![Err(SendFailure::Unknown)]);
    assert_eq!(run(&app, &unknown, T0 + 15_000_000).await?, Outcome::Failed);
    assert_eq!(conversation(&pool).await?.0, "open");
    let (outbox_id, mailbox_id): (String, String) =
        sqlx::query_as("SELECT o.id::text, b.id::text FROM outbox o, mailboxes b").fetch_one(&pool).await?;
    let item = store::send::Unsettled { outbox_id, message_id: MESSAGE.to_owned(), mailbox_id };
    let now = Timestamp::from_unix_micros(T0 + 90_000_000)?;
    assert!(store::send::settle_sent(&app, testkit::send_worker_capability(), &item, now).await?);
    assert_eq!(conversation(&pool).await?.0, "pending");
    Ok(())
}

/// Deux réponses en file : la seconde échoue, puis la première, relancée, part. L'échec reste devant l'équipe.
#[tokio::test]
async fn ac_p1_t9_older_reply_sent_does_not_hide_a_failed_one() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    sqlx::query(
        "WITH m AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
                    SELECT conversation_id, kind, author_agent_id, 'Autre chose.', 'queued' FROM messages
                    WHERE id = $1::uuid RETURNING id)
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, not_before, next_attempt_at)
         SELECT 'send_email', 'send_email:' || id, '{}', id, 'epoch', 'epoch'::timestamptz + interval '1 second' FROM m",
    )
    .bind(MESSAGE)
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![
        Err(SendFailure::Transient { code: Some(451) }),
        Err(SendFailure::Permanent { code: Some(550) }),
    ]);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Retry);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Failed);
    assert_eq!(run(&app, &fake, T0 + 61_000_000).await?, Outcome::Sent);
    let (status, _, events) = conversation(&pool).await?;
    assert_eq!(status, "open");
    assert_eq!(events, ["PublicReplyFailed", "PublicReplySent"]);
    Ok(())
}

/// Conversation devenue spam entre la mise en file et l'envoi : le message est parti, il est noté « envoyé » et le fait
/// est écrit, mais le statut reste « spam » (jamais une erreur qui laisserait un message envoyé sans trace).
#[tokio::test]
async fn ac_p1_t9c_send_after_spam_records_fact_without_status_change() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    sqlx::query(
        "UPDATE conversations SET status = 'spam', status_since = now(), status_by_kind = 'system' WHERE id = $1::uuid",
    )
    .bind(CONVERSATION)
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![]);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Sent);
    assert_eq!(state(&pool).await?, (None, "sent".to_owned()));
    let (status, _, events) = conversation(&pool).await?;
    assert_eq!((status.as_str(), events), ("spam", vec!["PublicReplySent".to_owned()]));
    Ok(())
}

/// Panne réseau, puis résultat inconnu : la conversation reste « ouverte » (rien n'est parti à coup sûr). Le renvoi humain
/// (nouvelle ligne d'outbox, même `Message-ID`, message de nouveau en file) qui réussit fait seul passer « en attente ».
#[tokio::test]
async fn ac_p1_t9c_unknown_then_human_resend_sets_pending() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let app = app_pool(&pool).await?;
    let before = conversation(&pool).await?;
    let fake = Fake::new(vec![Err(SendFailure::Network), Err(SendFailure::Unknown)]);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Retry);
    assert_eq!(run(&app, &fake, T0 + 61_000_000).await?, Outcome::Failed);
    assert_eq!(state(&pool).await?, (Some("unknown_result".to_owned()), "failed".to_owned()));
    let failed = ("open".to_owned(), before.1 + 1, vec!["PublicReplyFailed".to_owned()]);
    assert_eq!(conversation(&pool).await?, failed);
    // Le geste de l'agent, par la vraie fonction (audit du 22 déc. 2026, T5) : ce qu'elle écrit doit convenir au travailleur.
    let later = T0 + 3_600_000_000;
    let agent = testkit::active_principal(AgentId::parse(AGENT)?, Role::Agent).map_err(|_| "agent refusé")?;
    let cap = can_reply(&agent).map_err(|_| "réponse refusée")?;
    let (id, message) = (ConversationId::parse(CONVERSATION)?, MessageId::parse(MESSAGE)?);
    store::reply::resend_unknown(&app, &cap, &id, &message, Timestamp::from_unix_micros(later)?).await?;
    // Pas avant le geste, puis une seule fois.
    assert_eq!(run(&app, &fake, later - 1).await?, Outcome::Idle);
    assert_eq!(run(&app, &fake, later).await?, Outcome::Sent);
    assert_eq!(run(&app, &fake, later + 3_600_000_000).await?, Outcome::Idle);
    let (status, version, events) = conversation(&pool).await?;
    assert_eq!((status.as_str(), version), ("pending", before.1 + 2));
    assert_eq!(events, ["PublicReplyFailed", "PublicReplySent", "StatusChanged"]);
    // Le client reçoit le même message : même destinataire, même `Message-ID` à chaque présentation.
    let calls = fake.calls();
    let id_line = |mail: &OutgoingMail| {
        let raw = String::from_utf8_lossy(&mail.raw).into_owned();
        raw.lines().find(|l| l.to_ascii_lowercase().starts_with("message-id:")).map(str::to_owned)
    };
    let expected = Some(format!("Message-ID: <{MESSAGE}@reply.example.org>"));
    assert_eq!(calls.iter().map(id_line).collect::<Vec<_>>(), vec![expected; 3]);
    assert!(calls.iter().all(|mail| mail.to.as_str() == "nadia@example.net"), "destinataire figé");
    Ok(())
}

/// Un message entrant de plus dans la conversation, plus récent que celui du client, entré avant la réponse. `author` : le contact de la
/// conversation (`d1`) ou un tiers (`d2`, créé ici).
async fn later_inbound(pool: &PgPool, author: &str, unverified: bool, category: &str) -> Result<(), Error> {
    sqlx::query(
        "WITH third AS (INSERT INTO contacts (id, display_name) VALUES ('0190a8f0-0000-7000-8000-0000000000d2', 'Tiers')),
              m AS (INSERT INTO messages (id, conversation_id, kind, author_contact_id, body_text, created_at)
                    VALUES ('0190a8f0-0000-7000-8000-0000000000df', '0190a8f0-0000-7000-8000-0000000000c1', 'inbound',
                            $1::uuid, 'TEXTE-A-NE-PAS-CITER', now() + interval '1 minute') RETURNING id)
         INSERT INTO email_meta (message_id_pk, rfc_message_id, message_id_hash, raw_sha256, from_address, auth_results,
                                 category, sender_mismatch, attached_unverified)
         SELECT id, 'autre-9@example.com', decode(repeat('03', 32), 'hex'), decode(repeat('04', 32), 'hex'),
                'tiers@example.com', '{}', $3, $1 <> '0190a8f0-0000-7000-8000-0000000000d1', $2 FROM m",
    )
    .bind(author)
    .bind(unverified)
    .bind(category)
    .execute(pool)
    .await?;
    Ok(())
}

/// Le seul email envoyé, en-têtes dépliés.
async fn sent_raw(pool: &PgPool) -> Result<String, Error> {
    let app = app_pool(pool).await?;
    let fake = Fake::new(vec![]);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Sent);
    let [mail] = fake.calls().try_into().map_err(|_| "un seul envoi attendu")?;
    assert_eq!(mail.to.as_str(), "nadia@example.net");
    Ok(String::from_utf8(mail.raw)?.replace("\r\n ", " "))
}

/// Audit du 9 déc. 2026 (G2) : le dernier message entrant vient d'un tiers (expéditeur différent, rattaché par jeton).
/// La réponse au contact ne cite pas son texte et reste rattachée au dernier email du contact (EMAIL §4).
#[tokio::test]
async fn ac_p1_t9b_quote_ignores_third_party_message() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    later_inbound(&pool, "0190a8f0-0000-7000-8000-0000000000d2", false, "human").await?;
    // L'auteur seul suffit à l'écarter, même sans la marque « expéditeur différent ».
    sqlx::query("UPDATE email_meta SET sender_mismatch = false").execute(&pool).await?;
    let raw = sent_raw(&pool).await?;
    assert!(!raw.contains("TEXTE-A-NE-PAS-CITER"), "{raw}");
    assert!(!raw.contains("autre-9@example.com"), "{raw}");
    assert!(
        !raw.contains("reste noir"),
        "le dernier message reçu n'est pas celui du contact : rien n'est cité : {raw}"
    );
    assert!(raw.contains("In-Reply-To: <client-1@example.net>"), "{raw}");
    Ok(())
}

/// Un email au nom du contact mais rattaché sans authentification (usurpation possible) sert au fil mais n'est pas
/// cité, et la réponse ne cite pas non plus un message plus ancien.
#[tokio::test]
async fn ac_p1_t9b_quote_ignores_unverified_attachment() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    later_inbound(&pool, "0190a8f0-0000-7000-8000-0000000000d1", true, "human").await?;
    let raw = sent_raw(&pool).await?;
    assert!(!raw.contains("TEXTE-A-NE-PAS-CITER"), "{raw}");
    assert!(!raw.contains("reste noir"), "pas de retour à un message plus ancien : {raw}");
    assert!(raw.contains("In-Reply-To: <autre-9@example.com>"), "{raw}");
    Ok(())
}

/// Une réponse automatique du contact sert au fil (`In-Reply-To`) mais son texte n'est pas cité.
#[tokio::test]
async fn ac_p1_t9b_quote_ignores_automatic_message() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    later_inbound(&pool, "0190a8f0-0000-7000-8000-0000000000d1", false, "auto_reply_header").await?;
    let raw = sent_raw(&pool).await?;
    assert!(!raw.contains("TEXTE-A-NE-PAS-CITER"), "{raw}");
    assert!(raw.contains("In-Reply-To: <autre-9@example.com>"), "{raw}");
    Ok(())
}

/// Relecture : une réponse peut attendre un jour en file. Elle répond au message que l'agent a lu, pas à celui que le client
/// a écrit depuis : ni son fil ni son texte ne sont cités.
#[tokio::test]
async fn ac_p1_t9b_waiting_reply_cites_the_message_it_answers() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    sqlx::query("UPDATE messages SET created_at = 'epoch' WHERE kind = 'inbound'").execute(&pool).await?;
    client_writes(&pool, &app_pool(&pool).await?, CONVERSATION, T0 - 1_000_000).await?;
    let raw = sent_raw(&pool).await?;
    assert!(raw.contains("In-Reply-To: <client-1@example.net>"), "{raw}");
    assert!(raw.contains("reste noir"), "{raw}");
    assert!(!raw.contains("ca-ne-marche-pas@example.net") && !raw.contains("mosqu"), "{raw}");
    Ok(())
}

/// Conversation liée ouverte par une autre adresse que celle du fil d'origine : son premier email porte « expéditeur
/// différent » mais vient de son propre contact. La réponse garde le fil et la citation (relecture de la PR #89).
#[tokio::test]
async fn ac_p1_t9b_quote_kept_for_linked_conversation_opener() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    sqlx::query("UPDATE email_meta SET sender_mismatch = true").execute(&pool).await?;
    let raw = sent_raw(&pool).await?;
    assert!(raw.contains("In-Reply-To: <client-1@example.net>"), "{raw}");
    assert!(raw.contains("reste noir"), "{raw}");
    Ok(())
}

/// Expéditeur qui « envoie » puis laisse une autre session tenir la ligne de la conversation un peu plus longtemps que
/// le délai de verrou de la base : la première écriture de « envoyé » échoue (55P03), la suivante passe.
struct SentWhileLocked(PgPool);

impl OutboundMail for SentWhileLocked {
    async fn send(&self, _: &OutgoingMail) -> Result<(), SendFailure> {
        let mut holder = self.0.begin().await.map_err(|_| SendFailure::Network)?;
        sqlx::query("SELECT 1 FROM conversations WHERE id = $1::uuid FOR UPDATE")
            .bind(CONVERSATION)
            .execute(&mut *holder)
            .await
            .map_err(|_| SendFailure::Network)?;
        tokio::spawn(async move {
            tokio::time::sleep(domain::limits::DB_LOCK_TIMEOUT + std::time::Duration::from_secs(1)).await;
            let _ = holder.rollback().await;
        });
        Ok(())
    }
}

/// Audit du 9 déc. 2026 (M9, relecture) : l'email est parti, la base est gênée un instant (verrou tenu ailleurs). Le
/// travailleur réessaie d'écrire « envoyé » au lieu de laisser un envoi réussi « au résultat inconnu ».
#[tokio::test]
async fn ac_p1_t9b_sent_recorded_despite_brief_lock() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let options = pool.connect_options().as_ref().clone().options([("role", "app_rw")]);
    let jobs = store::setup::jobs_pool_options().connect_lazy_with(options);
    let keys = keys()?;
    let prefix = ConversationPrefix::parse("WS")?;
    let open = |_: &store::send::MailboxSmtp| Ok::<_, SendFailure>(SentWhileLocked(pool.clone()));
    let outcome =
        run_once(&jobs, keys.signer(), &prefix, None::<&FsBlobStore>, open, Timestamp::from_unix_micros(T0)?).await?;
    assert_eq!(outcome, Outcome::Sent);
    assert_eq!(state(&pool).await?, (None, "sent".to_owned()));
    Ok(())
}

/// (destinataire, empreinte hexadécimale, taille, numéro de tentative) de chaque remise inscrite, dans l'ordre.
async fn handovers(pool: &PgPool) -> Result<Vec<(String, String, i64, i32)>, Error> {
    Ok(sqlx::query_as(
        "SELECT recipient, encode(raw_sha256, 'hex'), size_bytes, attempt FROM outbound_emails ORDER BY attempt",
    )
    .fetch_all(pool)
    .await?)
}

fn digest(raw: &[u8]) -> String {
    Sha256::digest(raw).iter().map(|b| format!("{b:02x}")).collect()
}

/// Audit du 9 déc. 2026 (G4) : avant d'envoyer, la remise est inscrite (destinataire réel, empreinte et taille du brut
/// présenté au serveur de courrier, tentative) ; une seule ligne après un envoi réussi du premier coup.
#[tokio::test]
async fn ac_p1_t9b_handover_recorded_before_send() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![]);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Sent);
    let [mail] = fake.calls().try_into().map_err(|_| "un seul envoi attendu")?;
    assert_eq!(
        handovers(&pool).await?,
        vec![("nadia@example.net".to_owned(), digest(&mail.raw), i64::try_from(mail.raw.len())?, 1)]
    );
    Ok(())
}

/// Un échec passager puis un succès : une ligne par tentative (1 puis 2), le même destinataire.
#[tokio::test]
async fn ac_p1_t9b_handover_one_row_per_attempt() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![Err(SendFailure::Transient { code: Some(451) })]);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Retry);
    assert_eq!(run(&app, &fake, T0 + 61_000_000).await?, Outcome::Sent);
    let rows = handovers(&pool).await?;
    assert_eq!(
        rows.iter().map(|r| (r.0.as_str(), r.3)).collect::<Vec<_>>(),
        vec![("nadia@example.net", 1), ("nadia@example.net", 2)]
    );
    Ok(())
}

/// Le destinataire est celui de la mise en file : un changement d'adresse du contact entre-temps ne détourne pas la réponse.
#[tokio::test]
async fn ac_p1_t9b_frozen_recipient_survives_contact_change() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    sqlx::query("UPDATE outbox SET recipient = 'nadia@example.net'").execute(&pool).await?;
    sqlx::query("UPDATE contact_emails SET status = 'bouncing'").execute(&pool).await?;
    sqlx::query(
        "INSERT INTO contact_emails (email, contact_id, status) VALUES ('autre@example.net', '0190a8f0-0000-7000-8000-0000000000d1', 'verified')",
    )
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![]);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Sent);
    let [mail] = fake.calls().try_into().map_err(|_| "un seul envoi attendu")?;
    assert_eq!(mail.to.as_str(), "nadia@example.net");
    assert_eq!(handovers(&pool).await?.first().map(|r| r.0.as_str()), Some("nadia@example.net"));
    Ok(())
}

/// Jamais d'envoi sans trace : si la remise ne peut pas s'inscrire, le serveur de courrier n'est pas appelé.
#[tokio::test]
async fn ac_p1_t9b_no_send_when_handover_not_recorded() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    sqlx::query("REVOKE INSERT ON outbound_emails FROM app_rw").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![]);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Retry);
    assert!(fake.calls().is_empty(), "rien ne doit partir sans trace");
    // On sait que rien n'est parti : reprise plus tard, jamais « résultat inconnu ».
    assert_eq!(state(&pool).await?, (Some("network".to_owned()), "queued".to_owned()));
    let lease: Option<bool> = sqlx::query_scalar("SELECT lease_until IS NOT NULL FROM outbox").fetch_one(&pool).await?;
    assert_eq!(lease, Some(false), "bail rendu");
    Ok(())
}

/// (statut, assigné) de la conversation de test.
async fn status_and_assignee(pool: &PgPool) -> Result<(String, Option<String>), Error> {
    Ok(sqlx::query_as("SELECT status::text, assignee_id::text FROM conversations WHERE id = $1::uuid")
        .bind(CONVERSATION)
        .fetch_one(pool)
        .await?)
}

/// P1-T12e3 : les actions de macro jointes à la réponse s'exécutent quand elle est partie, après le passage « en
/// attente » (un « résolue » n'est pas écrasé) ; un envoi en échec (ici temporaire) ne les exécute pas.
#[tokio::test]
async fn ac_p1_t12_macro_actions_run_after_reply_sent() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    sqlx::query(
        "INSERT INTO reply_actions (message_id, agent_id, assign, status)
         VALUES ($1::uuid, '0190a8f0-0000-7000-8000-00000000000a', 'me', 'resolve')",
    )
    .bind(MESSAGE)
    .execute(&pool)
    .await?;
    let app = app_pool(&pool).await?;
    let refused = Fake::new(vec![Err(SendFailure::Transient { code: Some(451) })]);
    assert_eq!(run(&app, &refused, T0).await?, Outcome::Retry);
    assert_eq!(status_and_assignee(&pool).await?, ("open".to_owned(), None), "rien n'est parti, rien n'est fait");
    let fake = Fake::new(vec![]);
    assert_eq!(run(&app, &fake, T0 + 61_000_000).await?, Outcome::Sent);
    assert_eq!(
        status_and_assignee(&pool).await?,
        ("resolved".to_owned(), Some("0190a8f0-0000-7000-8000-00000000000a".to_owned()))
    );
    Ok(())
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR-synthetic";
const PDF: &[u8] = b"%PDF-1.4\n% synthetic test file\n";

/// Un stockage des blobs vide, propre au test.
fn blob_store(test: &str) -> Result<FsBlobStore, Error> {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("outbox-files").join(test);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(FsBlobStore::open(&dir)?)
}

/// Joint `content` (rangé ou non dans `blobs`) à la réponse en file, sous `name`.
async fn attach(pool: &PgPool, blobs: Option<&FsBlobStore>, name: &str, mime: &str, content: &[u8]) -> TestResult {
    use domain::ports::BlobStore;
    let sha: [u8; 32] = Sha256::digest(content).into();
    if let Some(blobs) = blobs {
        blobs.put(content)?;
    }
    sqlx::query(
        "INSERT INTO reply_files (conversation_id, agent_id, message_id, blob_sha256, filename, sniffed_mime, size_bytes,
                                  created_at)
         VALUES ($1::uuid, '0190a8f0-0000-7000-8000-00000000000a', $2::uuid, $3, $4, $5, $6, clock_timestamp())",
    )
    .bind(CONVERSATION)
    .bind(MESSAGE)
    .bind(&sha[..])
    .bind(name)
    .bind(mime)
    .bind(i64::try_from(content.len())?)
    .execute(pool)
    .await?;
    Ok(())
}

/// P1-T7d2 : les fichiers joints partent avec la réponse, relus du stockage au moment de l'envoi : mêmes octets, mêmes
/// noms, dans l'ordre d'ajout.
#[tokio::test]
async fn ac_p1_t7_worker_sends_reply_files() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let blobs = blob_store("sends")?;
    attach(&pool, Some(&blobs), "écran.png", "image/png", PNG).await?;
    attach(&pool, Some(&blobs), "reçu.pdf", "application/pdf", PDF).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![]);
    assert_eq!(run_with(&app, &fake, &blobs).await?, Outcome::Sent);
    let [mail] = fake.calls().try_into().map_err(|_| "un seul envoi attendu")?;
    let files: Vec<(String, Vec<u8>)> =
        mail::parse::attachment_files(&mail.raw).into_iter().map(|f| (f.name.as_str().to_owned(), f.content)).collect();
    assert_eq!(files, [("écran.png".to_owned(), PNG.to_vec()), ("reçu.pdf".to_owned(), PDF.to_vec())]);
    assert_eq!(state(&pool).await?, (None, "sent".to_owned()));
    Ok(())
}

/// P1-T7d2 : un fichier dont le contenu manque au stockage : rien ne part (jamais une réponse sans sa pièce), échec
/// définitif `attachment_missing`. Sans stockage configuré, même issue.
#[tokio::test]
async fn ac_p1_t7_worker_refuses_missing_file() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let blobs = blob_store("missing")?;
    attach(&pool, Some(&blobs), "écran.png", "image/png", PNG).await?;
    attach(&pool, None, "reçu.pdf", "application/pdf", PDF).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![]);
    assert_eq!(run_with(&app, &fake, &blobs).await?, Outcome::Failed);
    assert!(fake.calls().is_empty());
    assert_eq!(state(&pool).await?, (Some("attachment_missing".to_owned()), "failed".to_owned()));
    Ok(())
}

/// P1-T7d2 : sans stockage des blobs, une réponse avec fichier ne part pas (`attachment_missing`).
#[tokio::test]
async fn ac_p1_t7_worker_without_store_refuses_files() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    attach(&pool, None, "reçu.pdf", "application/pdf", PDF).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![]);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Failed);
    assert!(fake.calls().is_empty());
    assert_eq!(state(&pool).await?, (Some("attachment_missing".to_owned()), "failed".to_owned()));
    Ok(())
}

/// P1-T7d2 : un contenu modifié sur le disque (empreinte différente) ou dont le type ne correspond plus n'est jamais
/// envoyé : échec définitif `attachment_missing`.
#[tokio::test]
async fn ac_p1_t7_worker_refuses_altered_file() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    use std::os::unix::fs::PermissionsExt;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let blobs = blob_store("altered")?;
    attach(&pool, Some(&blobs), "écran.png", "image/png", PNG).await?;
    let hex: String = Sha256::digest(PNG).iter().map(|b| format!("{b:02x}")).collect();
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("outbox-files/altered/sha256");
    let path = dir.join(&hex[..2]).join(&hex[2..4]).join(&hex);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    // Un octet change, la signature du fichier reste celle d'un PNG et sa taille est la même : seule l'empreinte peut
    // le refuser (audit du 22 déc. 2026, T9). Le type est vérifié par `ac_p1_t7_worker_refuses_file_of_other_type`.
    let mut altered = PNG.to_vec();
    *altered.last_mut().ok_or("fichier vide")? ^= 1;
    std::fs::write(&path, &altered)?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![]);
    assert_eq!(run_with(&app, &fake, &blobs).await?, Outcome::Failed);
    assert!(fake.calls().is_empty());
    assert_eq!(state(&pool).await?, (Some("attachment_missing".to_owned()), "failed".to_owned()));
    Ok(())
}

/// P1-T7d2 : un type enregistré qui ne correspond pas au contenu relu : rien ne part.
#[tokio::test]
async fn ac_p1_t7_worker_refuses_file_of_other_type() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let blobs = blob_store("other-type")?;
    attach(&pool, Some(&blobs), "écran.png", "image/gif", PNG).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![]);
    assert_eq!(run_with(&app, &fake, &blobs).await?, Outcome::Failed);
    assert!(fake.calls().is_empty());
    assert_eq!(state(&pool).await?, (Some("attachment_missing".to_owned()), "failed".to_owned()));
    Ok(())
}

/// Stockage en panne : toute lecture rend `Unavailable`.
#[derive(Clone)]
struct DownBlobs;

impl domain::ports::BlobStore for DownBlobs {
    fn put(&self, _: &[u8]) -> Result<domain::ports::RawSha256, domain::ports::BlobError> {
        Err(domain::ports::BlobError::Unavailable)
    }
    fn get(&self, _: domain::ports::RawSha256) -> Result<Option<Vec<u8>>, domain::ports::BlobError> {
        Err(domain::ports::BlobError::Unavailable)
    }
    fn delete(&self, _: domain::ports::RawSha256) -> Result<(), domain::ports::BlobError> {
        Err(domain::ports::BlobError::Unavailable)
    }
}

/// P1-T7d2 : stockage des fichiers momentanément illisible : rien ne part, la ligne est reprise au barème du réseau
/// (`attachment_unavailable`), le message reste en file ; au dernier essai, échec définitif sans aucun envoi.
#[tokio::test]
async fn ac_p1_t7_worker_retries_when_store_unavailable() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    attach(&pool, None, "reçu.pdf", "application/pdf", PDF).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![]);
    let (keys, prefix) = (keys()?, ConversationPrefix::parse("WS")?);
    let open = |_: &store::send::MailboxSmtp| Ok::<_, SendFailure>(Shared(&fake));
    let mut at = T0;
    let mut outcomes = Vec::new();
    for _ in 0..domain::limits::OUTBOX_MAX_ATTEMPTS {
        let now = Timestamp::from_unix_micros(at)?;
        outcomes.push(run_once(&app, keys.signer(), &prefix, Some(&DownBlobs), open, now).await?);
        if outcomes.len() == 1 {
            assert_eq!(state(&pool).await?, (Some("attachment_unavailable".to_owned()), "queued".to_owned()));
        }
        at += 3_601_000_000;
    }
    let last = outcomes.pop();
    assert!(outcomes.iter().all(|o| *o == Outcome::Retry), "{outcomes:?}");
    assert_eq!(last, Some(Outcome::Failed));
    assert!(fake.calls().is_empty(), "jamais d'envoi sans la pièce");
    assert_eq!(state(&pool).await?, (Some("attachment_unavailable".to_owned()), "failed".to_owned()));
    Ok(())
}

/// P2-T10a : boîte en marche parallèle, le travailleur ne présente rien au serveur de courrier ; la réponse est retenue
/// (ni envoyée, ni en échec), la demande ne passe pas « en attente » et les actions de macro ne s'exécutent pas.
#[tokio::test]
async fn ac_p2_t10_worker_sends_nothing_for_a_parallel_mailbox() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    sqlx::query(
        "INSERT INTO reply_actions (message_id, agent_id, assign, status)
         VALUES ($1::uuid, '0190a8f0-0000-7000-8000-00000000000a', 'me', 'resolve')",
    )
    .bind(MESSAGE)
    .execute(&pool)
    .await?;
    sqlx::query("UPDATE mailboxes SET send_mode = 'parallel'").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    let fake = Fake::new(vec![]);
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Idle);
    assert!(fake.calls().is_empty(), "rien n'est présenté au serveur");
    assert_eq!(state(&pool).await?, (None, "held".to_owned()));
    assert_eq!(status_and_assignee(&pool).await?, ("open".to_owned(), None));
    Ok(())
}

/// AC-ADMIN-5-1, partie envoi (P2-T38a) : une boîte sans réglage d'envoi se connecte comme avant, avec son adresse et son
/// secret ; réglée, elle se connecte avec l'identifiant et le secret du fournisseur d'envoi, et l'email part toujours de
/// l'adresse de la boîte.
#[tokio::test]
async fn ac_p2_t38_send_login_separate() -> TestResult {
    let own =
        "UPDATE mailboxes SET smtp_host = 'smtp.example.net', smtp_user = 'apikey', smtp_secret_ref = 'mailbox-send'";
    for (change, host, user, secret) in [
        ("SELECT 1", "smtp.example.org", "support@example.org", "mailbox-support"),
        (own, "smtp.example.net", "apikey", "mailbox-send"),
    ] {
        let (pool, _db) = testkit::db::fresh().await?;
        fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
        sqlx::query(change).execute(&pool).await?;
        let app = app_pool(&pool).await?;
        let (fake, opened) = (Fake::new(vec![]), std::sync::Mutex::new(vec![]));
        let open = |mailbox: &store::send::MailboxSmtp| {
            opened.lock().map_err(|_| SendFailure::Tls)?.push(mailbox.clone());
            Ok::<_, SendFailure>(Shared(&fake))
        };
        let (keys, prefix) = (keys()?, ConversationPrefix::parse("WS")?);
        let now = Timestamp::from_unix_micros(T0)?;
        assert_eq!(run_once(&app, keys.signer(), &prefix, None::<&FsBlobStore>, open, now).await?, Outcome::Sent);
        let [mailbox] = opened.into_inner()?.try_into().map_err(|_| "une connexion attendue")?;
        let settings = jobs::outbox::smtp_settings(&mailbox);
        assert_eq!((settings.host.as_str(), settings.port, settings.implicit_tls), (host, 587, false));
        assert_eq!((settings.user.as_str(), mailbox.secret_ref.as_str()), (user, secret));
        assert_eq!(settings.hello_name, "reply.example.org");
        let [mail] = fake.calls().try_into().map_err(|_| "un seul envoi attendu")?;
        assert_eq!(mail.from.as_str(), "support@example.org", "l'identifiant d'envoi n'est jamais l'expéditeur");
        assert!(!String::from_utf8(mail.raw)?.contains("apikey"), "ni dans l'email");
    }
    let implicit = store::send::MailboxSmtp {
        address: "support@example.org".to_owned(),
        reply_domain: "reply.example.org".to_owned(),
        host: "smtp.example.net".to_owned(),
        port: 465,
        user: "apikey".to_owned(),
        secret_ref: "mailbox-send".to_owned(),
        plus_addressing: false,
    };
    assert!(jobs::outbox::smtp_settings(&implicit).implicit_tls, "465 : chiffré dès la connexion");
    Ok(())
}

/// P2-T19e : chaque tentative écrit une ligne « envoi », faite de ces champs et d'aucun autre : ni adresse, ni sujet, ni
/// texte, ni nom de serveur. La même ligne d'outbox garde son identifiant d'un essai à l'autre.
#[tokio::test]
async fn ac_p2_t19_every_reply_attempt_writes_its_line() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let app = app_pool(&pool).await?;
    let id: String = sqlx::query_scalar("SELECT id::text FROM outbox").fetch_one(&pool).await?;
    let fake = Fake::new(vec![Err(SendFailure::Transient { code: Some(451) })]);
    let (capture, _guard) = capture::Capture::install();
    assert_eq!(run(&app, &fake, T0).await?, Outcome::Retry);
    let refused = capture.all();
    assert_eq!(run(&app, &fake, T0 + 86_400_000_000).await?, Outcome::Sent);
    let sent = capture.all();
    let failure = sending::sending_line("WARN", "reponse", &id, 1, Some("smtp_transient:451"));
    assert_eq!(sending::sendings(&refused), [failure]);
    assert_eq!(sending::sendings(&sent), [sending::sending_line("INFO", "reponse", &id, 2, None)]);
    let logged = format!("{refused:?}{sent:?}").to_lowercase();
    for private in ["nadia", "support@", "example.", "écran", "corrigé", "aïcha", "ws-"] {
        assert!(!logged.contains(private), "{private} : {logged}");
    }
    Ok(())
}

/// P2-T19e : la durée est celle de l'échange avec le serveur.
#[tokio::test]
async fn ac_p2_t19_reply_line_times_the_exchange() -> TestResult {
    struct Slow;
    impl OutboundMail for Slow {
        async fn send(&self, _: &OutgoingMail) -> Result<(), SendFailure> {
            tokio::time::sleep(std::time::Duration::from_millis(60)).await;
            Err(SendFailure::Unknown)
        }
    }
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let (keys, prefix) = (keys()?, ConversationPrefix::parse("WS")?);
    let (capture, _guard) = capture::Capture::install();
    let now = Timestamp::from_unix_micros(T0)?;
    let done = run_once(&pool, keys.signer(), &prefix, None::<&FsBlobStore>, |_| Ok(Slow), now).await?;
    assert_eq!(done, Outcome::Failed);
    let [line] = <[_; 1]>::try_from(capture.messages("envoi")).map_err(|_| "une ligne attendue")?;
    let duration: u64 = line.get("duration_ms").ok_or("sans durée")?.parse()?;
    assert!((60..60_000).contains(&duration), "{duration} ms");
    assert_eq!(line.get("code").map(String::as_str), Some("\"unknown_result\""));
    Ok(())
}

/// P2-T19e : une réponse abandonnée avant tout échange n'est pas une tentative, mais sa ligne dit laquelle.
#[tokio::test]
async fn ac_p2_t19_dropped_reply_names_its_row() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[]).await?;
    let id: String = sqlx::query_scalar("SELECT id::text FROM outbox").fetch_one(&pool).await?;
    let (capture, _guard) = capture::Capture::install();
    assert_eq!(run(&pool, &Fake::new(vec![]), T0).await?, Outcome::Failed);
    let lines = capture.all();
    assert!(sending::sendings(&lines).is_empty());
    let dropped = lines.iter().find(|l| l.get("message").is_some_and(|m| m == "réponse abandonnée avant l'envoi"));
    assert_eq!(dropped.and_then(|l| l.get("outbox_id")), Some(&format!("{id:?}")));
    Ok(())
}

/// P2-T19e : un envoi coupé par l'arrêt de son travailleur n'a pas écrit sa ligne ; le passage qui le classe le nomme, une
/// seule fois.
#[tokio::test]
async fn ac_p2_t19_interrupted_send_is_named_once() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool, &[("nadia@example.net", "unverified")]).await?;
    let id: String = sqlx::query_scalar(
        "UPDATE outbox SET attempts = 1, lease_until = 'epoch'::timestamptz + $1 * interval '1 microsecond' RETURNING id::text",
    )
    .bind(T0)
    .fetch_one(&pool)
    .await?;
    let (capture, _guard) = capture::Capture::install();
    for expected in [vec![format!("{id:?}")], vec![]] {
        assert_eq!(batch(&pool, &Fake::new(vec![]), T0).await?, 0);
        let named: Vec<_> = capture.messages("envoi interrompu : résultat inconnu");
        let ids: Vec<_> = named.iter().filter_map(|line| line.get("outbox_id").cloned()).collect();
        assert_eq!(ids, expected);
    }
    Ok(())
}
