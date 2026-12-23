//! P1-T9b3 (F-MAIL-OUT-6, EMAIL §4.4) : copie de chaque réponse envoyée dans « Envoyés », boîte `sent_copy = append`. Faux
//! serveurs en mémoire, base jetable ; le dépôt sur un vrai serveur IMAP est dans `crates/mail/tests/imap_dovecot.rs`.
//! Données inventées, domaines `example.*`.

#[path = "support/capture.rs"]
mod capture;

use std::sync::Mutex;

use capture::Capture;
use domain::ConversationPrefix;
use domain::mailbox::{SentMessageId, SourceError};
use domain::ports::{BlobStore, Deposited, OutboundMail, OutgoingMail, SendFailure, SentDeposit};
use domain::timestamp::Timestamp;
use jobs::outbox::{Outcome, run_once};
use jobs::sent_copy::{Copied, MissingFolders, run_batch};
use mail::reply::{ReplyKey, ReplyKeys};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::blobs::FsBlobStore;
use store::mailboxes::MailboxConfig;

type Error = Box<dyn std::error::Error>;
type TestResult = Result<(), Error>;

const MESSAGE: &str = "0190a8f0-0000-7000-8000-0000000000e1";
const T0: i64 = 1_796_205_600_000_000;
const SECOND: i64 = 1_000_000;
const HOUR: i64 = 3_600 * SECOND;
/// Le premier dépôt est dû une minute après l'envoi.
const DUE: i64 = T0 + 60 * SECOND;

/// Serveur SMTP : répond toujours `answer` et garde ce qui lui est présenté.
struct Smtp<'a>(Result<(), SendFailure>, &'a Mutex<Vec<OutgoingMail>>);

impl OutboundMail for Smtp<'_> {
    async fn send(&self, mail: &OutgoingMail) -> Result<(), SendFailure> {
        self.1.lock().map_err(|_| SendFailure::Network)?.push(mail.clone());
        self.0
    }
}

/// Ce que fait le serveur IMAP d'un dépôt.
#[derive(Clone, Copy)]
enum Act {
    /// La copie est rangée, mais l'accord du serveur se perd.
    LostOk,
    Fail(SourceError),
}

/// Dossier « Envoyés » : suit `script`, puis dépose normalement. Garde les copies et le nombre d'appels.
#[derive(Default)]
struct Folder {
    script: Mutex<Vec<Act>>,
    copies: Mutex<Vec<(String, Vec<u8>)>>,
    calls: Mutex<u32>,
}

impl Folder {
    fn new(script: Vec<Act>) -> Self {
        Self { script: Mutex::new(script), ..Self::default() }
    }
    fn copies(&self) -> Vec<(String, Vec<u8>)> {
        self.copies.lock().map(|c| c.clone()).unwrap_or_default()
    }
    fn calls(&self) -> u32 {
        self.calls.lock().map(|c| *c).unwrap_or_default()
    }
}

struct Shared<'a>(&'a Folder);

impl SentDeposit for Shared<'_> {
    async fn deposit_sent(&mut self, id: &SentMessageId, raw: &[u8]) -> Result<Deposited, SourceError> {
        *self.0.calls.lock().map_err(|_| SourceError::Protocol)? += 1;
        let mut script = self.0.script.lock().map_err(|_| SourceError::Protocol)?;
        let act = if script.is_empty() { None } else { Some(script.remove(0)) };
        if let Some(Act::Fail(error)) = act {
            return Err(error);
        }
        let mut copies = self.0.copies.lock().map_err(|_| SourceError::Protocol)?;
        if copies.iter().any(|(known, _)| known == id.as_str()) {
            return Ok(Deposited::AlreadyThere);
        }
        copies.push((id.as_str().to_owned(), raw.to_vec()));
        if act.is_some() { Err(SourceError::Unavailable) } else { Ok(Deposited::Added) }
    }
}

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

/// Une demande et une réponse en file, dans une boîte au réglage par défaut (`append`, aucun dossier réglé).
async fn fixture(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(
        "INSERT INTO agents (id, email, display_name, role) VALUES ('0190a8f0-0000-7000-8000-00000000000a', 'a@example.org', 'Aïcha', 'agent');
         INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
           VALUES ('0190a8f0-0000-7000-8000-0000000000b1', 'support@example.org', 'reply.example.org', 'imap.example.org', 993,
                   'smtp.example.org', 587, 'mailbox-support');
         INSERT INTO contacts (id, display_name) VALUES ('0190a8f0-0000-7000-8000-0000000000d1', 'Nadia');
         INSERT INTO contact_emails (email, contact_id) VALUES ('nadia@example.net', '0190a8f0-0000-7000-8000-0000000000d1');
         INSERT INTO conversations (id, contact_id, mailbox_id, channel, subject, status, status_since)
           VALUES ('0190a8f0-0000-7000-8000-0000000000c1', '0190a8f0-0000-7000-8000-0000000000d1',
                   '0190a8f0-0000-7000-8000-0000000000b1', 'email', 'Écran noir', 'open', now());",
    )
    .execute(pool)
    .await?;
    reply(pool, MESSAGE).await
}

async fn reply(pool: &PgPool, message: &str) -> TestResult {
    sqlx::query(
        "WITH m AS (INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery)
                    VALUES ($1::uuid, '0190a8f0-0000-7000-8000-0000000000c1', 'public_reply',
                            '0190a8f0-0000-7000-8000-00000000000a', 'Salam, c''est corrigé.', 'queued') RETURNING id)
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, not_before, next_attempt_at)
         SELECT 'send_email', 'send_email:' || id, '{}', id, 'nadia@example.net', 'epoch', 'epoch' FROM m",
    )
    .bind(message)
    .execute(pool)
    .await?;
    Ok(())
}

fn keys() -> Result<ReplyKeys, Error> {
    Ok(ReplyKeys::new(ReplyKey::from_hex("33".repeat(32).as_bytes(), "reply-key")?, None))
}

/// Envoie la prochaine réponse en file à `T0`, avec cette réponse du serveur ; rend ce qui lui a été présenté.
async fn send(
    app: &PgPool,
    answer: Result<(), SendFailure>,
    blobs: Option<&FsBlobStore>,
) -> Result<OutgoingMail, Error> {
    let presented = Mutex::new(Vec::new());
    let open = |_: &store::send::MailboxSmtp| Ok::<_, SendFailure>(Smtp(answer, &presented));
    let (keys, prefix) = (keys()?, ConversationPrefix::parse("WS")?);
    let outcome = run_once(app, keys.signer(), &prefix, blobs, open, Timestamp::from_unix_micros(T0)?).await?;
    assert_eq!(outcome == Outcome::Sent, answer.is_ok());
    let mut presented = presented.into_inner()?;
    presented.pop().ok_or_else(|| "rien de présenté".into())
}

async fn pass(app: &PgPool, folder: &Folder, at: i64) -> Result<Copied, Error> {
    pass_with(app, folder, None, &MissingFolders::default(), at).await
}

async fn pass_with(
    app: &PgPool,
    folder: &Folder,
    blobs: Option<&FsBlobStore>,
    missing: &MissingFolders,
    at: i64,
) -> Result<Copied, Error> {
    let connect = |_: &MailboxConfig| Ok::<_, SourceError>(Shared(folder));
    let clock = testkit::FakeClock::new(Timestamp::from_unix_micros(at)?);
    let (keys, prefix) = (keys()?, ConversationPrefix::parse("WS")?);
    Ok(run_batch(app, keys.signer(), &prefix, blobs, connect, missing, &clock).await?)
}

/// Lignes de copie : (déposée, abandonnée, annulée, essais, code).
async fn lines(pool: &PgPool) -> Result<Vec<(bool, bool, bool, i32, Option<String>)>, Error> {
    Ok(sqlx::query_as(
        "SELECT sent_at IS NOT NULL, dead_at IS NOT NULL, cancelled_at IS NOT NULL, attempts, send_error
         FROM outbox WHERE kind = 'sent_copy' ORDER BY id",
    )
    .fetch_all(pool)
    .await?)
}

/// L'état de la réponse et de la demande, que le dépôt ne doit jamais toucher.
async fn reply_state(pool: &PgPool) -> Result<String, Error> {
    Ok(sqlx::query_scalar(
        "SELECT concat_ws('|', m.delivery, c.status, c.version, o.sent_at, o.attempts, o.send_error,
                          (SELECT count(*) FROM conversation_events), (SELECT count(*) FROM outbound_emails))
         FROM messages m JOIN conversations c ON c.id = m.conversation_id
         JOIN outbox o ON o.message_id = m.id AND o.kind = 'send_email' WHERE m.id = $1::uuid",
    )
    .bind(MESSAGE)
    .fetch_one(pool)
    .await?)
}

const fn copied(added: u32, present: u32, failed: u32) -> Copied {
    Copied { added, present, failed }
}

/// La copie est, à l'octet près, l'email parti, sous son `Message-ID` ; une seule, pas avant une minute.
#[tokio::test]
async fn ac_p1_t9b3_sent_reply_is_copied_byte_for_byte() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    let mail = send(&app, Ok(()), None).await?;
    let state = reply_state(&pool).await?;
    let folder = Folder::default();
    assert_eq!(pass(&app, &folder, DUE - 1).await?, copied(0, 0, 0), "le serveur a une minute pour déposer la sienne");
    assert_eq!(pass(&app, &folder, DUE).await?, copied(1, 0, 0));
    assert_eq!(folder.copies(), [(format!("<{MESSAGE}@reply.example.org>"), mail.raw)]);
    assert_eq!(pass(&app, &folder, DUE + 100 * HOUR).await?, copied(0, 0, 0));
    assert_eq!(lines(&pool).await?, [(true, false, false, 1, None)]);
    assert_eq!(reply_state(&pool).await?, state);
    // La ligne ne porte ni adresse ni contenu.
    let line: (Option<String>, String, String) =
        sqlx::query_as("SELECT recipient, payload::text, idempotency_key FROM outbox WHERE kind = 'sent_copy'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(line, (None, "{}".to_owned(), format!("sent_copy:{MESSAGE}")));
    Ok(())
}

/// Écrite dans la transaction de « envoyé » : si elle ne s'écrit pas, « envoyé » non plus.
#[tokio::test]
async fn ac_p1_t9b3_copy_line_is_written_with_the_success() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    send(&app, Ok(()), None).await?;
    let together: bool = sqlx::query_scalar(
        "SELECT c.xmin = s.xmin AND c.xmin = m.xmin FROM outbox c JOIN outbox s USING (message_id)
         JOIN messages m ON m.id = c.message_id WHERE c.kind = 'sent_copy' AND s.kind = 'send_email'",
    )
    .fetch_one(&pool)
    .await?;
    assert!(together);
    Ok(())
}

/// L'accord du serveur s'est perdu après le dépôt : l'essai suivant trouve la copie, sans en ajouter une seconde.
#[tokio::test]
async fn ac_p1_t9b3_lost_answer_gives_one_copy() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    send(&app, Ok(()), None).await?;
    let folder = Folder::new(vec![Act::LostOk]);
    assert_eq!(pass(&app, &folder, DUE).await?, copied(0, 0, 1));
    assert_eq!(lines(&pool).await?, [(false, false, false, 1, Some("network".to_owned()))]);
    assert_eq!(pass(&app, &folder, DUE + 60 * SECOND).await?, copied(0, 1, 0));
    assert_eq!(folder.copies().len(), 1);
    assert_eq!(lines(&pool).await?, [(true, false, false, 2, None)]);
    Ok(())
}

/// Un travailleur disparu en plein dépôt : reprise au bail échu, pas avant.
#[tokio::test]
async fn ac_p1_t9b3_expired_lease_is_resumed() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    send(&app, Ok(()), None).await?;
    let cap = testkit::send_worker_capability();
    let claimed = store::sent_copy::claim(&app, &cap, Timestamp::from_unix_micros(DUE)?).await?;
    assert!(claimed.is_some());
    let folder = Folder::default();
    assert_eq!(pass(&app, &folder, DUE + 299 * SECOND).await?, copied(0, 0, 0));
    assert_eq!(pass(&app, &folder, DUE + 300 * SECOND).await?, copied(1, 0, 0));
    Ok(())
}

/// Serveur injoignable : un seul essai pour toutes les copies de la boîte, au barème puis chaque heure ; revenu, tout est
/// déposé. La réponse ne change jamais.
#[tokio::test]
async fn ac_p1_t9b3_unreachable_server_then_back() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    reply(&pool, "0190a8f0-0000-7000-8000-0000000000e2").await?;
    let app = app_pool(&pool).await?;
    send(&app, Ok(()), None).await?;
    send(&app, Ok(()), None).await?;
    let state = reply_state(&pool).await?;
    let folder = Folder::new(vec![Act::Fail(SourceError::Unavailable); 6]);
    let mut at = DUE;
    // Après chaque échec : rien juste avant l'heure, un essai à l'heure.
    for (n, delay) in (1..).zip([60, 300, 900, 3_600, 3_600, 3_600]) {
        assert_eq!(pass(&app, &folder, at).await?, copied(0, 0, 1), "essai {n}");
        assert_eq!(folder.calls(), n, "une seule des deux copies essaie");
        at += delay * SECOND;
        assert_eq!(pass(&app, &folder, at - 1).await?, copied(0, 0, 0), "essai {n}");
    }
    assert_eq!(reply_state(&pool).await?, state);
    assert_eq!(pass(&app, &folder, at).await?, copied(2, 0, 0));
    assert_eq!(folder.copies().len(), 2);
    assert_eq!(reply_state(&pool).await?, state);
    Ok(())
}

/// Panne sans fin : la copie est abandonnée 72 h après l'envoi, avec une alerte ; la réponse reste « envoyée ».
#[tokio::test]
async fn ac_p1_t9b3_copy_given_up_after_72_hours() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    send(&app, Ok(()), None).await?;
    let state = reply_state(&pool).await?;
    let folder = Folder::new(vec![Act::Fail(SourceError::AuthFailed); 9]);
    assert_eq!(pass(&app, &folder, T0 + 72 * HOUR - 1).await?, copied(0, 0, 1));
    let (capture, _guard) = Capture::install();
    assert_eq!(pass(&app, &folder, T0 + 72 * HOUR).await?, copied(0, 0, 0));
    assert_eq!(capture.messages("copies dans « Envoyés » abandonnées : dépôt impossible trop longtemps").len(), 1);
    assert_eq!(lines(&pool).await?, [(false, true, false, 1, Some("imap_auth".to_owned()))]);
    assert_eq!(reply_state(&pool).await?, state);
    Ok(())
}

/// Dossier introuvable : une seule alerte par boîte, sans adresse ni contenu ; réglé, la copie est déposée, et une nouvelle
/// panne se signale de nouveau.
#[tokio::test]
async fn ac_p1_t9b3_missing_folder_alerts_once() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    send(&app, Ok(()), None).await?;
    let folder = Folder::new(vec![Act::Fail(SourceError::FolderMissing); 3]);
    let missing = MissingFolders::default();
    let (capture, _guard) = Capture::install();
    let alert = "dossier « Envoyés » introuvable : copies des réponses non déposées, régler `mailboxes.sent_folder`";
    let warning = "copie dans « Envoyés » non déposée";
    let mut at = DUE;
    let mut logged = Vec::new();
    for (delay, message, lines) in [(60, alert, 1), (300, alert, 0), (900, warning, 1)] {
        assert_eq!(pass_with(&app, &folder, None, &missing, at).await?, copied(0, 0, 1));
        let found = capture.messages(message);
        assert_eq!(found.len(), lines, "{message}");
        logged.extend(found);
        at += delay * SECOND;
    }
    let text = format!("{logged:?}");
    assert!(text.contains("0190a8f0-0000-7000-8000-0000000000b1"), "la boîte, par son identifiant : {text}");
    for private in ["@", "Nadia", "Aïcha", "corrigé", "Écran noir", MESSAGE] {
        assert!(!text.contains(private), "{private} : {text}");
    }
    assert_eq!(pass_with(&app, &folder, None, &missing, at).await?, copied(1, 0, 0));
    Ok(())
}

/// Envoi refusé, à refaire ou au résultat inconnu, réponse retenue (marche parallèle), boîte dont le serveur dépose la
/// copie : aucune ligne, rien n'est déposé.
#[tokio::test]
async fn ac_p1_t9b3_nothing_without_a_known_success() -> TestResult {
    let refused = SendFailure::Permanent { code: Some(550) };
    for answer in [Err(refused), Err(SendFailure::Network), Err(SendFailure::Unknown), Ok(())] {
        let (pool, _db) = testkit::db::fresh().await?;
        fixture(&pool).await?;
        if answer.is_ok() {
            sqlx::query("UPDATE mailboxes SET sent_copy = 'server'").execute(&pool).await?;
        }
        let app = app_pool(&pool).await?;
        send(&app, answer, None).await?;
        let folder = Folder::default();
        assert_eq!(pass(&app, &folder, DUE).await?, copied(0, 0, 0), "{answer:?}");
        assert_eq!((lines(&pool).await?, folder.calls()), (vec![], 0), "{answer:?}");
    }
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    sqlx::query("UPDATE mailboxes SET send_mode = 'parallel'").execute(&pool).await?;
    let app = app_pool(&pool).await?;
    // Retenue : le serveur n'est pas appelé, sa réponse prévue ne compte pas.
    let unused = Err(SendFailure::Network);
    assert!(send(&app, unused, None).await.is_err_and(|e| e.to_string() == "rien de présenté"));
    assert_eq!(lines(&pool).await?, []);
    Ok(())
}

/// Un avis de non-remise arrivé avant le dépôt n'empêche pas la copie : l'email est bien parti.
#[tokio::test]
async fn ac_p1_t9b3_bounced_reply_is_still_copied() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    let mail = send(&app, Ok(()), None).await?;
    sqlx::raw_sql(
        "UPDATE messages SET delivery = 'failed'; UPDATE outbox SET send_error = 'smtp_permanent' WHERE kind = 'send_email'",
    )
    .execute(&pool)
    .await?;
    let folder = Folder::default();
    assert_eq!(pass(&app, &folder, DUE).await?, copied(1, 0, 0));
    assert_eq!(folder.copies().pop().map(|(_, raw)| raw), Some(mail.raw));
    Ok(())
}

/// Ce qui est recomposé n'est plus, à l'octet près, ce qui est parti (nom de l'agent changé) : rien n'est déposé, la ligne
/// se clôt, les autres copies passent.
#[tokio::test]
async fn ac_p1_t9b3_never_deposits_a_different_email() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    send(&app, Ok(()), None).await?;
    sqlx::query("UPDATE agents SET display_name = 'Autre nom'").execute(&pool).await?;
    reply(&pool, "0190a8f0-0000-7000-8000-0000000000e2").await?;
    send(&app, Ok(()), None).await?;
    let folder = Folder::default();
    assert_eq!(pass(&app, &folder, DUE).await?, copied(1, 0, 1));
    assert_eq!(folder.calls(), 1);
    let dead = (false, true, false, 1, Some("compose_failed".to_owned()));
    assert_eq!(lines(&pool).await?, [dead, (true, false, false, 1, None)]);
    Ok(())
}

/// Une réponse avec un fichier joint : la copie le porte aussi, à l'octet près.
#[tokio::test]
async fn ac_p1_t9b3_copy_carries_the_attached_file() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    fixture(&pool).await?;
    let app = app_pool(&pool).await?;
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("copie-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    let blobs = FsBlobStore::open(&dir)?;
    let content = b"%PDF-1.4\nfacture\n%%EOF\n";
    let sha = store::blobs::sha256(content);
    assert_eq!(blobs.put(content)?, sha);
    sqlx::query(
        "INSERT INTO reply_files (conversation_id, agent_id, message_id, blob_sha256, filename, sniffed_mime, size_bytes, created_at)
         VALUES ('0190a8f0-0000-7000-8000-0000000000c1', '0190a8f0-0000-7000-8000-00000000000a', $1::uuid, $2,
                 'facture.pdf', 'application/pdf', $3, now())",
    )
    .bind(MESSAGE)
    .bind(sha.as_bytes().as_slice())
    .bind(i64::try_from(content.len())?)
    .execute(&pool)
    .await?;
    let mail = send(&app, Ok(()), Some(&blobs)).await?;
    assert!(String::from_utf8_lossy(&mail.raw).contains("facture.pdf"));
    let folder = Folder::default();
    assert_eq!(pass_with(&app, &folder, Some(&blobs), &MissingFolders::default(), DUE).await?, copied(1, 0, 0));
    assert_eq!(folder.copies().pop().map(|(_, raw)| raw), Some(mail.raw));
    std::fs::remove_dir_all(&dir)?;
    Ok(())
}
