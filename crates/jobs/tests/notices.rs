//! P5-T14e1 : travailleur des annonces d'équipe par email (SECURITY §4 G5, EMAIL §4.5). Faux expéditeur en mémoire,
//! base jetable. Données inventées, domaines `example.*`.

#[path = "support/capture.rs"]
mod capture;
#[path = "support/sending.rs"]
mod sending;

use std::sync::Mutex;

use domain::authz::can_manage_team;
use domain::parsed::ParseOutcome;
use domain::ports::{OutboundMail, OutgoingMail, SendFailure};
use domain::{AgentId, Role, Timestamp};
use jobs::notices::run_batch;
use jobs::outbox::Outcome;
use sqlx::PgPool;

type Error = Box<dyn std::error::Error>;
type TestResult = Result<(), Error>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const ADMIN: &str = "0190a8f0-0000-7000-8000-00000000000b";
const ORIGIN: &str = "https://support.example.org";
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

fn ws() -> Result<domain::ConversationPrefix, Error> {
    Ok(domain::ConversationPrefix::parse("WS")?)
}

struct Clock(i64);

impl domain::ports::Clock for Clock {
    fn now(&self) -> Timestamp {
        Timestamp::from_unix_micros(self.0).unwrap_or(Timestamp::EPOCH)
    }
}

async fn seed(pool: &PgPool, mailbox: bool) -> TestResult {
    sqlx::raw_sql(
        "INSERT INTO agents (id, email, display_name, role, locale) VALUES
           ('0190a8f0-0000-7000-8000-00000000000a', 'zaynab@example.org', 'Zaynab Qorchi', 'agent', 'ar'),
           ('0190a8f0-0000-7000-8000-00000000000b', 'idriss@example.org', 'Idriss Belhaj', 'admin', 'en'),
           ('0190a8f0-0000-7000-8000-00000000000c', 'maryam@example.org', 'Maryam Touati', 'owner', 'fr');",
    )
    .execute(pool)
    .await?;
    if mailbox {
        add_mailbox(pool).await?;
    }
    Ok(())
}

async fn add_mailbox(pool: &PgPool) -> TestResult {
    sqlx::query(
        "INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('0190a8f0-0000-7000-8000-0000000000b1', 'support@example.org', 'reply.example.org', 'imap.example.org',
                 993, 'smtp.example.org', 587, 'mailbox-support')",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// L'admin passe l'agent en observateur, à T0 : trois annonces (l'agent, l'admin, le propriétaire).
async fn change(pool: &PgPool) -> TestResult {
    let admin = can_manage_team(&testkit::active_principal(AgentId::parse(ADMIN)?, Role::Admin)?)?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    store::team::set_role(&mut conn, &admin, AgentId::parse(AGENT)?, Role::Viewer, Timestamp::from_unix_micros(T0)?)
        .await?;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(())
}

fn parsed(mail: &OutgoingMail) -> Result<domain::parsed::ParsedEmail, Error> {
    match mail::parse::parse(&mail.raw, None, &[]) {
        ParseOutcome::Parsed(email) => Ok(*email),
        ParseOutcome::Refused(refusal) => Err(format!("{refusal:?}").into()),
    }
}

/// Chaque annonce part de la boîte du support vers l'adresse du compte, dans sa langue, marquée automatique, avec
/// le lien utile : la page de l'équipe pour qui gère, l'outil pour la personne concernée. Elle ne nomme personne et
/// ne porte aucune autre adresse. La ligne est close.
#[tokio::test]
async fn ac_p5_t14_team_notice_emailed() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool, true).await?;
    change(&pool).await?;
    let fake = Fake::new(Vec::new());
    let (handled, result) =
        run_batch(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), &Clock(T0 + 1_000_000), || false).await;
    result?;
    assert_eq!(handled, 3);
    let mut seen = Vec::new();
    for mail in fake.calls() {
        assert_eq!(mail.from.as_str(), "support@example.org");
        let email = parsed(&mail)?;
        let text = email.text.clone().unwrap_or_default();
        let raw = String::from_utf8_lossy(&mail.raw).into_owned();
        assert!(raw.contains("Auto-Submitted: auto-generated"), "{raw}");
        let id = email.message_id.clone().unwrap_or_default();
        assert!(id.starts_with("notice-") && id.ends_with("@reply.example.org"), "{id}");
        for secret in ["Zaynab", "Idriss", "Maryam", "Qorchi", "Belhaj", "Touati"] {
            assert!(!raw.contains(secret) && !text.contains(secret), "{secret}");
        }
        let others = ["zaynab@", "idriss@", "maryam@"].into_iter().filter(|a| !mail.to.as_str().starts_with(a));
        for other in others {
            assert!(!raw.contains(other), "{other}");
        }
        seen.push((mail.to.as_str().to_owned(), email.subject.clone(), text));
    }
    seen.sort();
    let [(admin, admin_subject, admin_text), (owner, owner_subject, owner_text), (agent, agent_subject, agent_text)] =
        <[_; 3]>::try_from(seen).map_err(|_| "trois emails attendus")?;
    assert_eq!((admin.as_str(), admin_subject.as_str()), ("idriss@example.org", "Team role change"));
    assert!(admin_text.contains(
        "The role of a team member has changed.\r\n\r\nWhen it happened:\r\n2026-12-02 10:00 (UTC)\r\n\r\nSee the team\r\nhttps://support.example.org/admin/team\r\n"
    ));
    assert_eq!((owner.as_str(), owner_subject.as_str()), ("maryam@example.org", "Changement de rôle dans l'équipe"));
    assert!(owner_text.contains("Le rôle d'un membre de l'équipe a changé."));
    assert_eq!((agent.as_str(), agent_subject.as_str()), ("zaynab@example.org", "تغيير دور في الفريق"));
    assert!(agent_text.contains("تغيّر دورك في أداة الدعم."));
    assert!(agent_text.contains("https://support.example.org/") && !agent_text.contains("/admin/team"));
    let sent: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox WHERE sent_at IS NOT NULL AND lease_until IS NULL")
        .fetch_one(&pool)
        .await?;
    assert_eq!(sent, 3);
    Ok(())
}

/// Sans boîte activée, rien n'est réservé : les annonces attendent. Un refus temporaire est repris plus tard ; un résultat
/// inconnu clôt la ligne ; aucune autre annonce n'est perdue.
#[tokio::test]
async fn ac_p5_t14_team_notice_failures() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool, false).await?;
    change(&pool).await?;
    let fake = Fake::new(Vec::new());
    let (handled, result) =
        run_batch(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), &Clock(T0 + 1_000_000), || false).await;
    result?;
    assert_eq!((handled, fake.calls().len()), (0, 0));
    let claimed: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox WHERE attempts > 0").fetch_one(&pool).await?;
    assert_eq!(claimed, 0);

    add_mailbox(&pool).await?;
    let now = T0 + 2_000_000;
    let fake = Fake::new(vec![Err(SendFailure::Transient { code: Some(451) }), Err(SendFailure::Unknown)]);
    let first =
        jobs::notices::run_once(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), Timestamp::from_unix_micros(now)?)
            .await?;
    let second =
        jobs::notices::run_once(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), Timestamp::from_unix_micros(now)?)
            .await?;
    let third =
        jobs::notices::run_once(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), Timestamp::from_unix_micros(now)?)
            .await?;
    let idle = jobs::notices::run_once(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), Timestamp::from_unix_micros(now)?)
        .await?;
    assert_eq!([first, second, third, idle], [Outcome::Retry, Outcome::Failed, Outcome::Sent, Outcome::Idle]);
    let ends: Vec<(Option<String>, bool, bool)> = sqlx::query_as(
        "SELECT send_error, sent_at IS NOT NULL, dead_at IS NOT NULL FROM outbox ORDER BY send_error NULLS FIRST",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        ends,
        [
            (None, true, false),
            (Some("smtp_transient:451".to_owned()), false, false),
            (Some("unknown_result".to_owned()), false, true),
        ]
    );
    // Boîte injoignable : l'annonce est rendue sans compter de tentative et le passage s'arrête ; une panne de la boîte
    // n'épuise pas les tentatives. Le vrai expéditeur n'ouvre la connexion que dans `send` : la panne sort de là, et de
    // `open` seulement pour un secret illisible.
    let outages = [
        ("network", SendFailure::Network, true),
        ("tls", SendFailure::Tls, true),
        ("tls", SendFailure::Tls, false),
        ("smtp_transient:421", SendFailure::Transient { code: Some(421) }, true),
        ("smtp_transient:535", SendFailure::Auth { code: Some(535) }, true),
    ];
    for (minutes, (code, failure, opens)) in (2_i64..).step_by(2).zip(outages) {
        let fake = Fake::new(vec![Err(failure)]);
        let open = |_: &store::send::MailboxSmtp| if opens { Ok(Shared(&fake)) } else { Err(failure) };
        let at = Timestamp::from_unix_micros(now + minutes * 60_000_000)?;
        assert_eq!(jobs::notices::run_once(&pool, ORIGIN, &ws()?, open, at).await?, Outcome::Idle, "{code}");
        assert_eq!(fake.calls().len(), usize::from(opens));
        let (attempts, error): (i32, Option<String>) =
            sqlx::query_as("SELECT attempts, send_error FROM outbox WHERE sent_at IS NULL AND dead_at IS NULL")
                .fetch_one(&pool)
                .await?;
        // Un mot de passe refusé compte, pour espacer les essais, mais n'épuise jamais l'annonce.
        let counted = if matches!(failure, SendFailure::Auth { .. }) { 2 } else { 1 };
        assert_eq!((attempts, error.as_deref()), (counted, Some(code)));
    }
    // Un mois plus tard, la reprise n'est jamais partie : elle part, avec la date des faits (P2-T40a, AC-NOTIF-8).
    let fake = Fake::new(Vec::new());
    let (handled, result) =
        run_batch(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), &Clock(T0 + 30 * 24 * 3_600_000_000), || false).await;
    result?;
    assert_eq!((handled, fake.calls().len()), (1, 1));
    Ok(())
}

/// Un serveur qui refuse « pour l'instant » pendant des jours (boîte pleine) ne fait perdre ni un avis de demande ni une
/// alerte de l'équipe.
#[tokio::test]
async fn ac_p2_t40_temporary_refusals_never_lose_a_notice() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool, true).await?;
    digest_due(&pool).await?;
    sqlx::query("UPDATE agents SET digest_at = NULL, digest_zone = NULL").execute(&pool).await?;
    let mut now = T0 + 2_000_000;
    let mut waits = Vec::new();
    for attempt in 1..=8 {
        let fake = Fake::new(vec![Err(SendFailure::Transient { code: Some(452) })]);
        let at = Timestamp::from_unix_micros(now)?;
        let end = jobs::notices::run_once(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), at).await?;
        assert_eq!((end, fake.calls().len()), (Outcome::Retry, 1), "essai {attempt}");
        let next: i64 = sqlx::query_scalar(
            "SELECT (extract(epoch FROM next_attempt_at) * 1000000)::bigint FROM outbox WHERE dead_at IS NULL AND cancelled_at IS NULL",
        )
        .fetch_one(&pool)
        .await?;
        waits.push((next - now) / 60_000_000);
        now = next;
    }
    assert_eq!(waits, [1, 5, 15, 60, 60, 60, 60, 60]);
    let fake = Fake::new(Vec::new());
    let at = Timestamp::from_unix_micros(now)?;
    assert_eq!(jobs::notices::run_once(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), at).await?, Outcome::Sent);
    // Une alerte de l'équipe n'est pas perdue non plus (AC-NOTIF-8).
    sqlx::query("DELETE FROM outbox").execute(&pool).await?;
    change(&pool).await?;
    sqlx::query("DELETE FROM outbox WHERE payload->>'agent_id' <> $1").bind(ADMIN).execute(&pool).await?;
    let mut now = T0 + 1_000_000;
    for attempt in 1..=6 {
        let fake = Fake::new(vec![Err(SendFailure::Transient { code: Some(452) })]);
        let at = Timestamp::from_unix_micros(now)?;
        let end = jobs::notices::run_once(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), at).await?;
        assert_eq!(end, Outcome::Retry, "essai {attempt}");
        now += 3_600_000_000;
    }
    Ok(())
}

/// Serveur SMTP qui accepte la connexion et refuse l'expéditeur : à `MAIL FROM` (Postfix), ou après le contenu (Amazon SES).
/// Une session après l'autre, dans l'ordre de `refusals` ; ensuite il accepte tout. Rend le nombre de messages acceptés.
fn picky_server(
    refusals: Vec<(&'static str, &'static str)>,
) -> Result<(std::net::SocketAddr, std::sync::Arc<std::sync::atomic::AtomicUsize>), Error> {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let accepted = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = accepted.clone();
    std::thread::spawn(move || {
        let mut refusals = refusals.into_iter();
        for stream in listener.incoming().map_while(Result::ok) {
            let refusal = refusals.next();
            let Ok(mut out) = stream.try_clone() else { return };
            let _ = out.write_all(b"220 test ESMTP\r\n");
            let mut body = false;
            for line in BufReader::new(stream).lines().map_while(Result::ok) {
                let step = if body { "END" } else { line.get(..4).unwrap_or_default() };
                if body && line != "." {
                    continue;
                }
                body = false;
                let reply = match refusal {
                    Some((at, reply)) if at == step => reply,
                    _ if step == "DATA" => {
                        body = true;
                        "354 go"
                    }
                    _ => {
                        if step == "END" {
                            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        }
                        "250 ok"
                    }
                };
                if out.write_all(format!("{reply}\r\n").as_bytes()).is_err() || step == "QUIT" {
                    break;
                }
            }
        }
    });
    Ok((addr, accepted))
}

/// P2-T40a6 : le vrai expéditeur, face à un serveur qui accepte la boîte mais refuse l'expéditeur pendant des jours. Aucune
/// alerte n'est close, chacune réessaie une fois par heure, la surveillance le dit dès le deuxième refus, et toutes partent
/// une fois la boîte corrigée.
#[tokio::test]
async fn ac_p2_t40_refused_sender_loses_no_alert() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool, true).await?;
    change(&pool).await?;
    sqlx::query("UPDATE outbox SET created_at = 'epoch'::timestamptz + $1::bigint * interval '1 microsecond'")
        .bind(T0)
        .execute(&pool)
        .await?;
    // Une annonce est déjà partie un jour : l'installation est faite, rien n'est plus abandonné pour son âge (P2-T40a5).
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload, sent_at)
         VALUES ('notify_agent', 'agent_login:0', '{}', 'epoch'::timestamptz + ($1::bigint - 60000000) * interval '1 microsecond')",
    )
    .bind(T0)
    .execute(&pool)
    .await?;
    let refusals =
        [("MAIL", "550 5.7.60 not allowed to send as this sender"), ("END", "554 5.7.1 sender not verified")];
    let days = refusals.into_iter().cycle().take(3 * 60).collect();
    let (addr, accepted) = picky_server(days)?;
    let open = |_: &store::send::MailboxSmtp| mail::smtp::SmtpSender::plaintext_loopback(addr);
    for hour in 0..60 {
        for (minute, tries) in [(0, 3), (59, 0)] {
            let clock = Clock(T0 + (hour * 60 + minute) * 60_000_000);
            let (handled, result) = run_batch(&pool, ORIGIN, &ws()?, open, &clock, || false).await;
            result?;
            assert_eq!(handled, tries, "heure {hour}, minute {minute}");
        }
        let closed: i64 =
            sqlx::query_scalar("SELECT count(*) FROM outbox WHERE dead_at IS NOT NULL OR cancelled_at IS NOT NULL")
                .fetch_one(&pool)
                .await?;
        assert_eq!(closed, 0, "alerte perdue à l'heure {hour}");
        for sending in domain::outgoing::Sending::ALL {
            assert_eq!(
                store::send::blocked_by_mailbox(
                    &pool,
                    sending,
                    domain::ports::Clock::now(&Clock(T0 + hour * 3_600_000_000))
                )
                .await?,
                hour > 0,
                "heure {hour}, {sending:?}"
            );
        }
    }
    run_batch(&pool, ORIGIN, &ws()?, open, &Clock(T0 + 60 * 3_600_000_000), || false).await.1?;
    let sent: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM outbox WHERE sent_at IS NOT NULL AND idempotency_key <> 'agent_login:0'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((sent, accepted.load(std::sync::atomic::Ordering::SeqCst)), (3, 3));
    assert!(
        !store::send::blocked_by_mailbox(&pool, domain::outgoing::Sending::Replies, Timestamp::from_unix_micros(T0)?)
            .await?
    );
    Ok(())
}

/// P2-T40a6 : une seule adresse refusée pendant que les autres emails partent. Ses annonces finissent par être closes, après
/// cinq refus comptés, un par heure ; ni le premier ni un refus sans rien de parti depuis le précédent ne comptent. Seule la boîte qui envoie les annonces sert de preuve.
#[tokio::test]
async fn ac_p2_t40_refused_address_is_given_up_when_others_leave() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool, true).await?;
    sqlx::raw_sql(
        "INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('0190a8f0-0000-7000-8000-0000000000b2', 'autre@example.org', 'reply.example.org', 'imap.example.org',
                 993, 'smtp.example.org', 587, 'mailbox-autre');
         INSERT INTO contacts (id) VALUES ('0190a8f0-0000-7000-8000-0000000000d1');
         INSERT INTO conversations (id, number, contact_id, channel, status, status_since, mailbox_id) VALUES
           ('0190a8f0-0000-7000-8000-0000000000c1', 71, '0190a8f0-0000-7000-8000-0000000000d1', 'email', 'open', now(), '0190a8f0-0000-7000-8000-0000000000b1'),
           ('0190a8f0-0000-7000-8000-0000000000c2', 72, '0190a8f0-0000-7000-8000-0000000000d1', 'email', 'open', now(), '0190a8f0-0000-7000-8000-0000000000b2');
         INSERT INTO messages (id, conversation_id, kind, body_text, delivery, author_agent_id) VALUES
           ('0190a8f0-0000-7000-8000-0000000000e1', '0190a8f0-0000-7000-8000-0000000000c1', 'public_reply', 'x', 'sent', '0190a8f0-0000-7000-8000-00000000000a'),
           ('0190a8f0-0000-7000-8000-0000000000e2', '0190a8f0-0000-7000-8000-0000000000c2', 'public_reply', 'x', 'sent', '0190a8f0-0000-7000-8000-00000000000a');",
    )
    .execute(&pool)
    .await?;
    let refused: String = sqlx::query_scalar(
        "INSERT INTO outbox (kind, idempotency_key, payload, created_at) VALUES ('notify_agent', 'agent_login:1',
           jsonb_build_object('template', 'agent_login', 'agent_id', $1::text, 'about', $1::text), 'epoch'::timestamptz + $2::bigint * interval '1 microsecond')
         RETURNING id::text",
    )
    .bind(AGENT)
    .bind(T0)
    .fetch_one(&pool)
    .await?;
    // Ce qui part une demi-heure après chaque refus, le compte attendu au refus suivant, et la surveillance.
    let (reply, notice, elsewhere, nothing) = ("send_email", "notify_agent", "autre boîte", "rien");
    let steps = [
        (reply, 0, false),
        (nothing, 1, false),
        (reply, 1, true),
        (elsewhere, 2, false),
        (notice, 2, true),
        (reply, 3, false),
        (notice, 4, false),
        (nothing, 5, false),
    ];
    let count = steps.len();
    for (hour, (sent, attempts, blocked)) in (0_i64..).zip(steps) {
        let now = T0 + hour * 3_600_000_000;
        let fake = Fake::new(vec![Err(SendFailure::Permanent { code: Some(550) })]);
        let at = Timestamp::from_unix_micros(now)?;
        let end = jobs::notices::run_once(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), at).await?;
        let last = usize::try_from(hour)? + 1 == count;
        assert_eq!(end, if last { Outcome::Failed } else { Outcome::Retry }, "heure {hour}");
        let row: (i32, bool, Option<String>) =
            sqlx::query_as("SELECT attempts, dead_at IS NOT NULL, send_error FROM outbox WHERE id = $1::uuid")
                .bind(&refused)
                .fetch_one(&pool)
                .await?;
        assert_eq!(row, (attempts, last, Some("smtp_permanent:550".to_owned())), "heure {hour}");
        assert_eq!(
            store::send::blocked_by_mailbox(&pool, domain::outgoing::Sending::Replies, at).await?,
            blocked,
            "heure {hour}"
        );
        let (kind, message) = match sent {
            "rien" => continue,
            "notify_agent" => (sent, None),
            "send_email" => (sent, Some("0190a8f0-0000-7000-8000-0000000000e1")),
            _ => ("send_email", Some("0190a8f0-0000-7000-8000-0000000000e2")),
        };
        sqlx::query(
            "INSERT INTO outbox (kind, idempotency_key, payload, message_id, sent_at)
             VALUES ($1::outbox_kind, 'parti:' || $2, '{}', $3::uuid, 'epoch'::timestamptz + $4::bigint * interval '1 microsecond')",
        )
        .bind(kind)
        .bind(hour)
        .bind(message)
        .bind(now + 1_800_000_000)
        .execute(&pool)
        .await?;
    }
    Ok(())
}

/// Audit du 22 déc. 2026 (T2) : le vrai expéditeur, face à un serveur éteint 23 heures. Aucune annonce n'est close, et
/// toutes partent au retour du serveur.
#[tokio::test]
async fn ac_p5_t14_team_notice_survives_a_day_long_outage() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool, true).await?;
    change(&pool).await?;
    // Port libéré aussitôt : plus personne n'y écoute.
    let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
    let open = |_: &store::send::MailboxSmtp| mail::smtp::SmtpSender::plaintext_loopback(closed);
    for minutes in (0..23 * 60).step_by(5) {
        run_batch(&pool, ORIGIN, &ws()?, open, &Clock(T0 + minutes * 60_000_000), || false).await.1?;
    }
    let dead: i64 =
        sqlx::query_scalar("SELECT count(*) FROM outbox WHERE dead_at IS NOT NULL OR cancelled_at IS NOT NULL")
            .fetch_one(&pool)
            .await?;
    assert_eq!(dead, 0, "aucune annonce perdue pendant la panne");
    let fake = Fake::new(Vec::new());
    let back = Clock(T0 + 23 * 3_600_000_000 + 60_000_000);
    let (handled, result) = run_batch(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), &back, || false).await;
    result?;
    assert_eq!((handled, fake.calls().len()), (3, 3));
    Ok(())
}

/// Audit du 22 déc. 2026 (T3) : l'arrêt demandé pendant un envoi finit cet envoi, sans commencer le suivant ; le reste
/// attend dans la file, sans tentative comptée.
#[tokio::test]
async fn ac_p5_t14_stop_ends_the_batch_between_two_notices() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool, true).await?;
    change(&pool).await?;
    let fake = Fake::new(Vec::new());
    let stop = || !fake.calls().is_empty();
    let (handled, result) = run_batch(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), &Clock(T0 + 1_000_000), stop).await;
    result?;
    assert_eq!((handled, fake.calls().len()), (1, 1));
    let waiting: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM outbox WHERE sent_at IS NULL AND attempts = 0 AND lease_until IS NULL AND dead_at IS NULL",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(waiting, 2);
    Ok(())
}

/// Résultat inconnu (coupure après le début du contenu) : l'annonce est close, jamais renvoyée ; les autres partent.
#[tokio::test]
async fn ac_p5_t14_team_notice_unknown_not_resent() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool, true).await?;
    change(&pool).await?;
    let fake = Fake::new(vec![Err(SendFailure::Unknown)]);
    let (handled, result) =
        run_batch(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), &Clock(T0 + 1_000_000), || false).await;
    result?;
    assert_eq!((handled, fake.calls().len()), (3, 3));
    let (unknown, sent): (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE send_error = 'unknown_result' AND dead_at IS NOT NULL),
                count(*) FILTER (WHERE sent_at IS NOT NULL) FROM outbox",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((unknown, sent), (1, 2));
    let (again, _) =
        run_batch(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), &Clock(T0 + 3_600_000_000), || false).await;
    assert_eq!((again, fake.calls().len()), (0, 3));
    Ok(())
}

/// P5-T14e2 : une alerte de sécurité part à la personne concernée seule, dans sa langue, avec le lien vers ses
/// passkeys ; une annonce du bot part à l'administration avec le lien vers l'outil, pas vers l'équipe.
#[tokio::test]
async fn ac_p5_t14_security_and_bot_notices_emailed() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool, true).await?;
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload) VALUES
           ('notify_agent', 'agent_login:1', jsonb_build_object('template', 'agent_login', 'agent_id', $1::text, 'about', $1::text)),
           ('notify_agent', 'bot_stopped:1:b', jsonb_build_object('template', 'bot_stopped', 'agent_id', $2::text))",
    )
    .bind(AGENT)
    .bind(ADMIN)
    .execute(&pool)
    .await?;
    let fake = Fake::new(Vec::new());
    let (handled, result) = run_batch(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), &Clock(T0), || false).await;
    result?;
    assert_eq!(handled, 2);
    let mut seen = Vec::new();
    for mail in fake.calls() {
        let email = parsed(&mail)?;
        seen.push((mail.to.as_str().to_owned(), email.subject.clone(), email.text.clone().unwrap_or_default()));
    }
    seen.sort();
    let [(admin, admin_subject, admin_text), (agent, agent_subject, agent_text)] =
        <[_; 2]>::try_from(seen).map_err(|_| "deux emails attendus")?;
    assert_eq!((admin.as_str(), admin_subject.as_str()), ("idriss@example.org", "Bot stopped"));
    assert!(
        admin_text.contains("it no longer answers visitors.\r\n\r\nWhen it happened:\r\n")
            && admin_text.contains(" (UTC)\r\n\r\nOpen the tool\r\nhttps://support.example.org/\r\n")
    );
    assert!(!admin_text.contains("/admin/team"), "{admin_text}");
    assert_eq!((agent.as_str(), agent_subject.as_str()), ("zaynab@example.org", "تسجيل دخول جديد إلى حسابك"));
    assert!(agent_text.contains("عرض مفاتيح المرور\r\nhttps://support.example.org/passkeys\r\n"), "{agent_text}");
    Ok(())
}

/// P1-T10c2 : une mention et une assignation partent à l'agent nommé, dans sa langue, avec le lien de la demande et
/// son numéro ; ni le texte de la note, ni le nom du contact, ni celui du collègue.
#[tokio::test]
async fn ac_p1_t10_mention_and_assignment_emailed() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool, true).await?;
    // L'annonce d'une assignation ne part que si l'agent a toujours la demande.
    let assigned: i64 = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since, assignee_id)
         SELECT c.id, 'email', 'open', now(), $1::uuid FROM c RETURNING number",
    )
    .bind(ADMIN)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        "WITH c AS (INSERT INTO conversations (number, contact_id, channel, status, status_since)
                    SELECT 42, id, 'email', 'open', now() FROM contacts RETURNING id),
              note AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
                       SELECT id, 'internal_note', $1::uuid, 'x', 'none' FROM c RETURNING id, conversation_id)
         INSERT INTO note_mentions (message_id, agent_id, conversation_id) SELECT id, $2::uuid, conversation_id FROM note",
    )
    .bind(ADMIN)
    .bind(AGENT)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload) VALUES
           ('notify_agent', 'm:1', jsonb_build_object('template', 'conversation_mentioned', 'agent_id', $1::text,
                                                      'about', $1::text, 'at_us', $3::bigint, 'conversation', 42)),
           ('notify_agent', 'a:1', jsonb_build_object('template', 'conversation_assigned', 'agent_id', $2::text,
                                                      'about', $2::text, 'at_us', $3::bigint, 'conversation', $4::bigint))",
    )
    .bind(AGENT)
    .bind(ADMIN)
    .bind(T0)
    .bind(assigned)
    .execute(&pool)
    .await?;
    let fake = Fake::new(Vec::new());
    let (handled, result) = run_batch(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), &Clock(T0), || false).await;
    result?;
    assert_eq!(handled, 2);
    let mut seen = Vec::new();
    for mail in fake.calls() {
        let email = parsed(&mail)?;
        seen.push((mail.to.as_str().to_owned(), email.subject.clone(), email.text.clone().unwrap_or_default()));
    }
    seen.sort();
    let [(admin, admin_subject, admin_text), (agent, agent_subject, agent_text)] =
        <[_; 2]>::try_from(seen).map_err(|_| "deux emails attendus")?;
    assert_eq!(
        (admin.as_str(), admin_subject),
        ("idriss@example.org", format!("Request assigned to you: WS-{assigned}"))
    );
    let link = format!("Open the request\r\nhttps://support.example.org/c/WS-{assigned}\r\n");
    assert!(admin_text.contains(&link), "{admin_text}");
    assert_eq!((agent.as_str(), agent_subject.as_str()), ("zaynab@example.org", "إشارة إليك في الطلب WS-42"));
    assert!(agent_text.contains("https://support.example.org/c/WS-42\r\n"), "{agent_text}");
    // Une annonce sans numéro de demande ne part pas : elle n'aurait pas de lien.
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload) VALUES
           ('notify_agent', 'm:2', jsonb_build_object('template', 'conversation_reply_failed', 'agent_id', $1::text,
                                                      'about', $1::text, 'at_us', $2::bigint))",
    )
    .bind(AGENT)
    .bind(T0)
    .execute(&pool)
    .await?;
    let (_, result) = run_batch(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), &Clock(T0), || false).await;
    result?;
    assert_eq!(fake.calls().len(), 2, "rien de plus n'est parti");
    let error: Option<String> =
        sqlx::query_scalar("SELECT send_error FROM outbox WHERE idempotency_key = 'm:2'").fetch_one(&pool).await?;
    assert_eq!(error.as_deref(), Some("compose_failed"));
    Ok(())
}

/// P2-T10a : en marche parallèle, les annonces d'équipe partent quand même : elles vont aux comptes de l'équipe, jamais
/// au public, et ce sont des alertes de sécurité (G5) qu'un essai ne doit pas faire taire.
#[tokio::test]
async fn ac_p2_t10_team_notice_still_sent_from_a_parallel_mailbox() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool, true).await?;
    sqlx::query("UPDATE mailboxes SET send_mode = 'parallel'").execute(&pool).await?;
    change(&pool).await?;
    let fake = Fake::new(Vec::new());
    let (handled, result) =
        run_batch(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), &Clock(T0 + 1_000_000), || false).await;
    result?;
    assert_eq!((handled, fake.calls().len()), (3, 3));
    Ok(())
}

/// P2-T35a : une annonce et son expéditeur portent le nom choisi.
#[tokio::test]
async fn ac_p2_t35_notice_carries_the_chosen_name() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool, true).await?;
    change(&pool).await?;
    sqlx::query("UPDATE service_settings SET tool_name = 'Aide Exemple'").execute(&pool).await?;
    let fake = Fake::new(Vec::new());
    run_batch(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), &Clock(T0 + 1_000_000), || false).await.1?;
    assert_eq!(fake.calls().len(), 3);
    for mail in fake.calls() {
        let raw = String::from_utf8_lossy(&mail.raw).into_owned();
        assert!(raw.contains("From: \"Aide Exemple\" <support@example.org>\r\n"), "{raw}");
        assert!(parsed(&mail)?.text.is_some_and(|text| text.trim_end().ends_with("\nAide Exemple")), "{raw}");
        assert!(!raw.contains("Waqf Support"), "{raw}");
    }
    Ok(())
}

/// P2-T12f2 : un avis de demande devenu inutile se lit au journal (un nombre), sans alerte ; rien à dire, rien d'écrit.
#[tokio::test]
async fn ac_p2_t12_outdated_notice_is_noted_not_alarmed() -> TestResult {
    const NOTED: &str = "avis de demande devenus inutiles avant de partir";
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool, true).await?;
    let (capture, _guard) = capture::Capture::install();
    let fake = Fake::new(Vec::new());
    run_batch(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), &Clock(T0), || false).await.1?;
    assert!(capture.messages(NOTED).is_empty());
    // Une assignation dont la demande n'est plus à cet agent.
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload) VALUES ('notify_agent', 'conversation_assigned:1',
           jsonb_build_object('template', 'conversation_assigned', 'agent_id', $1::text, 'about', $1::text, 'conversation', 1))",
    )
    .bind(AGENT)
    .execute(&pool)
    .await?;
    run_batch(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), &Clock(T0), || false).await.1?;
    let counts: Vec<_> = capture.messages(NOTED).iter().map(|line| line.get("outdated").cloned()).collect();
    assert_eq!(counts, [Some("1".to_owned())]);
    assert!(capture.messages("annonces qui ne partiront pas").is_empty());
    assert!(fake.calls().is_empty());
    Ok(())
}

/// P2-T12d : à l'heure choisie, un seul email dans la langue de l'agent, avec les liens et rien d'autre ; une boîte
/// injoignable ne le perd pas et ne l'envoie pas deux fois.
#[tokio::test]
async fn ac_p2_t12_digest_sent_once_with_links_only() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool, true).await?;
    sqlx::raw_sql(
        "UPDATE agents SET digest_at = ('epoch'::timestamptz + interval '1796205600 seconds' + interval '1 minute') AT TIME ZONE 'UTC',
                digest_zone = 'UTC' WHERE email = 'zaynab@example.org';
         INSERT INTO contacts (id) VALUES ('0190a8f0-0000-7000-8000-0000000000d1');
         INSERT INTO conversations (number, contact_id, channel, subject, status, status_since, assignee_id)
           SELECT n, '0190a8f0-0000-7000-8000-0000000000d1', 'email', 'Sujet privé', 'open', now(),
                  '0190a8f0-0000-7000-8000-00000000000a' FROM generate_series(11, 12) n;
         INSERT INTO outbox (kind, idempotency_key, payload)
           SELECT 'notify_agent', 'conversation_assigned:' || number, jsonb_build_object('template', 'conversation_assigned',
             'agent_id', assignee_id::text, 'about', assignee_id::text, 'conversation', number, 'at_us', 1796205600000000)
           FROM conversations",
    )
    .execute(&pool)
    .await?;
    let fake = Fake::new(vec![Err(SendFailure::Network)]);
    let send = async |at: i64| {
        run_batch(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), &Clock(at), || false).await.1.map_err(Error::from)
    };
    send(T0 + 59_000_000).await?;
    assert_eq!(fake.calls().len(), 0, "avant l'heure");
    // Boîte injoignable, puis rétablie.
    for (minutes, presented) in [(1, 1), (3, 2), (4, 2)] {
        send(T0 + minutes * 60_000_000).await?;
        assert_eq!(fake.calls().len(), presented, "{minutes}");
    }
    let calls = fake.calls();
    let [first, second] = calls.as_slice() else { return Err("deux présentations".into()) };
    let (mail, again) = (parsed(second)?, parsed(first)?);
    assert_eq!((second.to.as_str(), mail.subject.as_str()), ("zaynab@example.org", "ملخّص تنبيهاتك"));
    assert_eq!(mail.message_id, again.message_id, "le même email, repris");
    let text = mail.text.unwrap_or_default().replace('\r', "");
    assert!(text.contains("\nhttps://support.example.org/c/WS-11\nhttps://support.example.org/c/WS-12\n"), "{text}");
    assert!(!text.contains("Sujet privé"), "{text}");
    Ok(())
}

/// L'agent attend un résumé dont l'heure vient de passer, avec une assignation en file.
async fn digest_due(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(
        "UPDATE agents SET digest_at = ('epoch'::timestamptz + interval '1796205600 seconds') AT TIME ZONE 'UTC',
                digest_zone = 'UTC' WHERE email = 'zaynab@example.org';
         INSERT INTO contacts (id) VALUES ('0190a8f0-0000-7000-8000-0000000000d1');
         INSERT INTO conversations (number, contact_id, channel, status, status_since, assignee_id)
           VALUES (11, '0190a8f0-0000-7000-8000-0000000000d1', 'email', 'open', now(), '0190a8f0-0000-7000-8000-00000000000a');
         INSERT INTO outbox (kind, idempotency_key, payload)
           SELECT 'notify_agent', 'conversation_assigned:11', jsonb_build_object('template', 'conversation_assigned',
             'agent_id', assignee_id::text, 'about', assignee_id::text, 'conversation', number, 'at_us', 1796205600000000)
           FROM conversations",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// EMAIL §4.6 : en marche parallèle, le résumé part comme les autres annonces : il va à l'équipe, jamais au public.
#[tokio::test]
async fn ac_p2_t12_digest_still_sent_from_a_parallel_mailbox() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool, true).await?;
    sqlx::query("UPDATE mailboxes SET send_mode = 'parallel'").execute(&pool).await?;
    digest_due(&pool).await?;
    let fake = Fake::new(Vec::new());
    run_batch(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), &Clock(T0 + 60_000_000), || false).await.1?;
    let sent: Vec<_> = fake.calls().iter().map(|mail| mail.to.as_str().to_owned()).collect();
    assert_eq!(sent, ["zaynab@example.org"]);
    Ok(())
}

async fn digests(pool: &PgPool) -> Result<i64, Error> {
    let sql = "SELECT count(*) FROM outbox WHERE payload->>'template' = 'conversation_digest'";
    Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
}

/// Le contenu d'un résumé est fixé à l'écriture : tant qu'aucune boîte ne peut l'envoyer, il n'est pas écrit.
#[tokio::test]
async fn ac_p2_t12_digest_written_only_when_it_can_leave() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool, false).await?;
    digest_due(&pool).await?;
    let fake = Fake::new(Vec::new());
    let pass = async |stop: bool| {
        run_batch(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), &Clock(T0), || stop).await.1.map_err(Error::from)
    };
    pass(false).await?;
    assert_eq!(digests(&pool).await?, 0, "aucune boîte");
    add_mailbox(&pool).await?;
    pass(true).await?;
    assert_eq!(digests(&pool).await?, 0, "arrêt demandé");
    pass(false).await?;
    assert_eq!((digests(&pool).await?, fake.calls().len()), (1, 1));
    Ok(())
}

/// Un résumé qui ne s'écrit pas ne retient pas une alerte de sécurité, et l'erreur se voit.
#[tokio::test]
async fn ac_p2_t12_broken_digest_never_holds_a_security_alert() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool, true).await?;
    digest_due(&pool).await?;
    sqlx::raw_sql(
        "ALTER TABLE outbox ADD CONSTRAINT no_digest CHECK (payload->>'template' IS DISTINCT FROM 'conversation_digest');
         INSERT INTO outbox (kind, idempotency_key, payload) SELECT 'notify_agent', 'agent_login:1',
           jsonb_build_object('template', 'agent_login', 'agent_id', id::text, 'about', id::text, 'at_us', 1796205600000000)
         FROM agents WHERE email = 'zaynab@example.org'",
    )
    .execute(&pool)
    .await?;
    let fake = Fake::new(Vec::new());
    let (handled, outcome) = run_batch(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), &Clock(T0), || false).await;
    assert_eq!((handled, fake.calls().len(), outcome.is_err()), (1, 1, true));
    Ok(())
}

/// Deux agents attendent leur résumé à la même heure : un seul passage sert les deux.
#[tokio::test]
async fn ac_p2_t12_one_pass_serves_every_digest_due() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool, true).await?;
    digest_due(&pool).await?;
    sqlx::raw_sql(
        "UPDATE agents a SET digest_at = z.digest_at, digest_zone = z.digest_zone FROM agents z
         WHERE a.email = 'idriss@example.org' AND z.email = 'zaynab@example.org';
         INSERT INTO conversations (number, contact_id, channel, status, status_since, assignee_id)
           SELECT 12, '0190a8f0-0000-7000-8000-0000000000d1', 'email', 'open', now(), id FROM agents WHERE email = 'idriss@example.org';
         INSERT INTO outbox (kind, idempotency_key, payload)
           SELECT 'notify_agent', 'conversation_assigned:12', jsonb_build_object('template', 'conversation_assigned',
             'agent_id', assignee_id::text, 'about', assignee_id::text, 'conversation', number, 'at_us', 1796205600000000)
           FROM conversations WHERE number = 12",
    )
    .execute(&pool)
    .await?;
    let fake = Fake::new(Vec::new());
    run_batch(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), &Clock(T0), || false).await.1?;
    let mut to: Vec<String> = fake.calls().iter().map(|mail| mail.to.as_str().to_owned()).collect();
    to.sort();
    assert_eq!(to, ["idriss@example.org", "zaynab@example.org"]);
    Ok(())
}

/// P2-T19e : une annonce écrit la même ligne « envoi » qu'une réponse, boîte injoignable comprise.
#[tokio::test]
async fn ac_p2_t19_every_notice_attempt_writes_its_line() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool, true).await?;
    let id: String = sqlx::query_scalar(
        "INSERT INTO outbox (kind, idempotency_key, payload) VALUES ('notify_agent', 'agent_login:1',
           jsonb_build_object('template', 'agent_login', 'agent_id', $1::text, 'about', $1::text)) RETURNING id::text",
    )
    .bind(AGENT)
    .fetch_one(&pool)
    .await?;
    let fake = Fake::new(vec![Err(SendFailure::Network), Err(SendFailure::Permanent { code: Some(550) })]);
    let (capture, _guard) = capture::Capture::install();
    for at in [T0, T0 + 3_600_000_000] {
        run_batch(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), &Clock(at), || false).await.1?;
    }
    let lines = capture.all();
    // Une panne de la boîte ne compte pas de tentative : les deux essais portent le numéro 1.
    let expected =
        ["network", "smtp_permanent:550"].map(|code| sending::sending_line("WARN", "annonce", &id, 1, Some(code)));
    assert_eq!(sending::sendings(&lines), expected);
    let logged = format!("{lines:?}").to_lowercase();
    assert!(!logged.contains("zaynab") && !logged.contains("example."), "{logged}");
    Ok(())
}

/// Issue 74 : chaque type d'annonce a un travailleur qui la prend et l'envoie ; aucune ne reste en file.
#[tokio::test]
async fn ac_p2_t19_every_notice_kind_is_sent() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool, true).await?;
    // Une demande pour laquelle chaque avis sert encore : assignée, note pas lue, réponse en échec.
    sqlx::query(
        "WITH contact AS (INSERT INTO contacts DEFAULT VALUES RETURNING id),
              c AS (INSERT INTO conversations (number, contact_id, channel, status, status_since, assignee_id)
                    SELECT 70, id, 'email', 'open', now(), $1::uuid FROM contact RETURNING id),
              reply AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
                        SELECT id, 'public_reply', $1::uuid, 'x', 'failed' FROM c),
              note AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
                       SELECT id, 'internal_note', $2::uuid, 'x', 'none' FROM c RETURNING id, conversation_id)
         INSERT INTO note_mentions (message_id, agent_id, conversation_id) SELECT id, $1::uuid, conversation_id FROM note",
    )
    .bind(ADMIN)
    .bind(AGENT)
    .execute(&pool)
    .await?;
    let kinds = domain::notice::Notice::ALL.map(domain::notice::Notice::as_str);
    // Le résumé à part : il réunirait en un seul email les avis de demande encore en file.
    let (digest, alone): (Vec<&str>, Vec<&str>) = kinds.into_iter().partition(|kind| *kind == "conversation_digest");
    let fake = Fake::new(Vec::new());
    for (queued, expected) in [(alone, kinds.len() - 1), (digest, kinds.len())] {
        sqlx::query(
            "INSERT INTO outbox (kind, idempotency_key, payload)
             SELECT 'notify_agent', t || ':1', jsonb_build_object('template', t, 'agent_id', $2::text, 'about', $2::text,
                    'at_us', $3::bigint, 'conversation', 70, 'mentioned', jsonb_build_array(70))
             FROM unnest($1::text[]) t",
        )
        .bind(queued)
        .bind(ADMIN)
        .bind(T0)
        .execute(&pool)
        .await?;
        // Un passage envoie au plus `OUTBOX_BATCH_MAX` annonces.
        for pass in 1..=3 {
            let clock = Clock(T0 + pass * 1_000_000);
            run_batch(&pool, ORIGIN, &ws()?, |_| Ok(Shared(&fake)), &clock, || false).await.1?;
        }
        let left: Vec<String> = sqlx::query_scalar("SELECT payload->>'template' FROM outbox WHERE sent_at IS NULL")
            .fetch_all(&pool)
            .await?;
        assert!(left.is_empty(), "{left:?}");
        assert_eq!(fake.calls().len(), expected);
    }
    Ok(())
}
