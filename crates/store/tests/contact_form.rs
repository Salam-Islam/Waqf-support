//! P3-T1a et b : un défi de preuve de travail ne sert qu'une fois (F-WIDGET-6) ; création de la demande, contact provisoire
//! (AC-WIDGET-6) et relance (`Idempotency-Key`), en `app_rw` comme l'application. Horloge
//! simulée, hachage de remplacement (toujours résolu).

use std::time::Duration;

use domain::contact_form::{AdmittedRequest, DisposableDomains, IdempotencyKey, Submission};
use domain::proof_of_work::{ChallengeCrypto, Difficulty, SolvedChallenge, issue, verify};
use domain::{ConversationId, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::contact_form::{Creation, Spend, create, purge, spend};
use store::inbox::{AddressRequests, address_requests};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Easy;

impl ChallengeCrypto for Easy {
    fn mac(&self, _: &[u8]) -> [u8; 32] {
        [1; 32]
    }
    fn sha256(&self, _: &[u8]) -> [u8; 32] {
        [0; 32]
    }
}

fn now() -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros(1_798_000_000_000_000)?)
}

fn solved(n: u8, at: Timestamp) -> TestResult<SolvedChallenge> {
    Ok(verify(&issue([n; 16], Difficulty::default(), at, &Easy)?, "0", &Easy)?)
}

/// Le pool tel que l'application le verra : chaque connexion agit en `app_rw`.
async fn app_pool(pool: &PgPool) -> TestResult<PgPool> {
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

async fn kept(pool: &PgPool) -> TestResult<i64> {
    Ok(sqlx::query_scalar("SELECT count(*) FROM contact_form_challenges").fetch_one(pool).await?)
}

#[tokio::test]
async fn ac_p3_t1_challenge_spent_once() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let challenge = solved(1, now()?)?;
    let mut tx = pool.begin().await?;
    assert_eq!(spend(&mut tx, &challenge, now()?).await?, Spend::First);
    assert_eq!(spend(&mut tx, &challenge, now()?).await?, Spend::AlreadySpent);
    tx.commit().await?;
    let mut tx = pool.begin().await?;
    assert_eq!(spend(&mut tx, &challenge, now()?).await?, Spend::AlreadySpent);
    assert_eq!(spend(&mut tx, &solved(2, now()?)?, now()?).await?, Spend::First);
    Ok(())
}

/// Création annulée : le visiteur peut renvoyer sa demande avec le même défi.
#[tokio::test]
async fn ac_p3_t1_challenge_kept_when_creation_fails() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let challenge = solved(1, now()?)?;
    let mut tx = pool.begin().await?;
    assert_eq!(spend(&mut tx, &challenge, now()?).await?, Spend::First);
    tx.rollback().await?;
    let mut tx = pool.begin().await?;
    assert_eq!(spend(&mut tx, &challenge, now()?).await?, Spend::First);
    Ok(())
}

/// Deux demandes en même temps avec le même défi : une seule passe.
#[tokio::test]
async fn ac_p3_t1_challenge_concurrent_spend_one_winner() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let challenge = solved(1, now()?)?;
    let mut first = pool.begin().await?;
    assert_eq!(spend(&mut first, &challenge, now()?).await?, Spend::First);
    let (other_pool, other_challenge, at) = (pool.clone(), challenge.clone(), now()?);
    let second = tokio::spawn(async move {
        let mut tx = other_pool.begin().await?;
        spend(&mut tx, &other_challenge, at).await
    });
    // La seconde attend l'issue de la première : le verrou refusé se voit dans `pg_locks`.
    let mut waiting = false;
    for _ in 0..200 {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(&admin)
        .await?;
        waiting = count == 1;
        if waiting {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(waiting, "la seconde demande devait attendre la première");
    first.commit().await?;
    assert_eq!(second.await??, Spend::AlreadySpent);
    Ok(())
}

/// Un défi reste inscrit jusqu'à une heure après son échéance incluse, puis s'oublie, par lots bornés.
#[tokio::test]
async fn ac_p3_t1_spent_challenges_purged_late_and_bounded() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let batch = u8::try_from(limits::WIDGET_SPENT_PURGE_MAX)?;
    let mut tx = pool.begin().await?;
    for n in 0..=batch {
        assert_eq!(spend(&mut tx, &solved(n, now()?)?, now()?).await?, Spend::First);
    }
    tx.commit().await?;
    let edge = now()?.checked_add(limits::WIDGET_POW_VALIDITY + limits::WIDGET_SPENT_GRACE)?;
    assert_eq!(purge(&pool, edge).await?, 0);
    let after = edge.checked_add(Duration::from_micros(1))?;
    assert_eq!(purge(&pool, after).await?, u64::from(batch));
    assert_eq!(kept(&pool).await?, 1);
    assert_eq!(purge(&pool, after).await?, 1);
    Ok(())
}

const EMAIL: &str = "nadia@example.net";
const MESSAGE: &str = "السلام عليكم، أوقات الصلاة في مسجدنا غير صحيحة منذ أسبوع";
const TABLES: [&str; 8] = [
    "contacts",
    "contact_emails",
    "conversations",
    "conversation_events",
    "messages",
    "outbox",
    "contact_form_replies",
    "contact_form_challenges",
];

/// Demande admise, avec le défi `n` donné à `now()`.
fn request(n: u8, email: &str, message: &str) -> TestResult<AdmittedRequest> {
    let submission = Submission {
        email: email.to_owned(),
        message: message.to_owned(),
        locale: Some("fr".to_owned()),
        trap: String::new(),
        challenge: issue([n; 16], Difficulty::default(), now()?, &Easy)?,
        solution: "0".to_owned(),
    };
    Ok(submission.admit(&DisposableDomains::default(), &Easy)?)
}

fn key(n: u8) -> TestResult<IdempotencyKey> {
    Ok(IdempotencyKey::parse(&format!("cle-de-test-inventee-{n:03}"))?)
}

fn after(delta: Duration) -> TestResult<Timestamp> {
    Ok(now()?.checked_add(delta)?)
}

/// Nombre de lignes de chaque table écrite par une création.
async fn rows(pool: &PgPool) -> TestResult<Vec<i64>> {
    let mut counts = Vec::new();
    for table in TABLES {
        let xml = "SELECT (xpath('/row/n/text()', query_to_xml(format('SELECT count(*) AS n FROM %I', $1), false, true, '')))[1]::text::bigint";
        counts.push(sqlx::query_scalar(xml).bind(table).fetch_one(pool).await?);
    }
    Ok(counts)
}

fn created(done: Creation) -> TestResult<ConversationId> {
    match done {
        Creation::Created { conversation } => Ok(conversation),
        other => Err(format!("création attendue : {other:?}").into()),
    }
}

/// Une transaction écrit tout : demande ouverte, événements au nom du système, message, accusé à envoyer sans rien du
/// visiteur. Une seule ligne de chaque.
#[tokio::test]
async fn ac_p3_t1_creation_writes_everything_once() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let id = created(create(&pool, &request(1, EMAIL, MESSAGE)?, &key(1)?, now()?).await?)?;
    assert_eq!(rows(&admin).await?, [1, 0, 1, 2, 1, 1, 1, 1]);
    let conversation: String = sqlx::query_scalar(
        "SELECT concat_ws('|', c.channel, c.status, c.language, c.version, c.subject, c.mailbox_id, t.unverified_email,
                          (extract(epoch FROM c.status_since) * 1000000)::bigint)
         FROM conversations c JOIN contacts t ON t.id = c.contact_id WHERE c.id = $1::uuid",
    )
    .bind(id.to_string())
    .fetch_one(&admin)
    .await?;
    assert_eq!(conversation, format!("widget|open|ar|1||{EMAIL}|{}", now()?.as_unix_micros()));
    let events: Vec<String> =
        sqlx::query_scalar("SELECT concat_ws('|', type, actor_kind, actor_id) FROM conversation_events ORDER BY id")
            .fetch_all(&admin)
            .await?;
    assert_eq!(events, ["ConversationOpened|system", "LanguageChanged|system"]);
    let (kind, body, language): (String, String, Option<String>) = sqlx::query_as(
        "SELECT m.kind::text, m.body_text, m.language FROM messages m
         JOIN conversations c ON c.id = m.conversation_id AND c.contact_id = m.author_contact_id",
    )
    .fetch_one(&admin)
    .await?;
    assert_eq!((kind.as_str(), body.as_str(), language.as_deref()), ("inbound", MESSAGE, Some("ar")));
    let ack: String = sqlx::query_scalar(
        "SELECT concat_ws('|', o.kind, o.payload, o.recipient, o.idempotency_key = 'ack_email:' || m.id)
         FROM outbox o JOIN messages m ON m.id = o.message_id",
    )
    .fetch_one(&admin)
    .await?;
    assert_eq!(ack, "ack_email|{}|t");
    Ok(())
}

/// AC-WIDGET-6 : l'adresse d'une fiche existante, tapée par n'importe qui, ne touche pas la fiche ; la demande n'en montre
/// que le nombre de demandes. Deux demandes de la même adresse ont deux contacts provisoires.
#[tokio::test]
async fn ac_p3_t1_unverified_not_linked_to_contact() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let nadia: String = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id, status) SELECT 'Nadia@Example.net', id, 'verified' FROM c),
              v AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since)
                    SELECT id, 'email', 'secret', 'open', now() FROM c)
         SELECT id::text FROM c",
    )
    .fetch_one(&admin)
    .await?;
    let known = created(create(&pool, &request(1, EMAIL, MESSAGE)?, &key(1)?, now()?).await?)?;
    let again = created(create(&pool, &request(2, EMAIL, MESSAGE)?, &key(2)?, now()?).await?)?;
    let contacts: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT contact_id::text FROM conversations WHERE id = ANY ($1::uuid[]) AND contact_id <> $2::uuid",
    )
    .bind(vec![known.to_string(), again.to_string()])
    .bind(&nadia)
    .fetch_all(&admin)
    .await?;
    assert_eq!(contacts.len(), 2, "deux contacts provisoires, aucun n'est la fiche");
    let card: String = sqlx::query_scalar(
        "SELECT concat_ws('|', c.display_name, c.unverified_email, e.status, (SELECT count(*) FROM contact_emails),
                          (SELECT count(*) FROM conversations v WHERE v.contact_id = c.id))
         FROM contacts c JOIN contact_emails e ON e.contact_id = c.id WHERE c.id = $1::uuid",
    )
    .bind(&nadia)
    .fetch_one(&admin)
    .await?;
    assert_eq!(card, "Nadia|verified|1|1", "fiche intacte");
    let mut conn = pool.acquire().await?;
    let seen = address_requests(&mut conn, &known.to_string()).await?;
    assert!(matches!(seen, AddressRequests::Hidden { total: 2 }), "{seen:?}");
    // Adresse inconnue : même issue, un contact provisoire de la même forme.
    created(create(&pool, &request(3, "omar@example.net", MESSAGE)?, &key(3)?, now()?).await?)?;
    Ok(())
}

/// Même clé et même demande dans les 24 heures : même réponse, rien de plus en base, même si le défi a servi, a expiré ou
/// est neuf. À 24 heures pile, la clé redevient libre.
#[tokio::test]
async fn ac_p3_t1_idempotency_key_replays_first_response() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let conversation = created(create(&pool, &request(1, EMAIL, MESSAGE)?, &key(1)?, now()?).await?)?;
    let before = rows(&admin).await?;
    let last = after(limits::IDEMPOTENCY_KEEP - Duration::from_micros(1))?;
    for (nonce, at) in [(1, now()?), (2, now()?), (1, last)] {
        let again = create(&pool, &request(nonce, EMAIL, MESSAGE)?, &key(1)?, at).await?;
        assert_eq!(again, Creation::Replayed { conversation });
    }
    assert_eq!(rows(&admin).await?, before);
    let late = after(limits::IDEMPOTENCY_KEEP)?;
    assert_eq!(create(&pool, &request(1, EMAIL, MESSAGE)?, &key(1)?, late).await?, Creation::ProofExpired);
    Ok(())
}

/// Même clé pour une autre demande (adresse ou message) : refus, rien d'écrit, le défi reste utilisable.
#[tokio::test]
async fn ac_p3_t1_idempotency_key_reused_for_other_request_refused() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    created(create(&pool, &request(1, EMAIL, MESSAGE)?, &key(1)?, now()?).await?)?;
    let before = rows(&admin).await?;
    for (email, message) in [("omar@example.net", MESSAGE), (EMAIL, "Autre message")] {
        let other = request(2, email, message)?;
        assert_eq!(create(&pool, &other, &key(1)?, now()?).await?, Creation::KeyReused);
    }
    assert_eq!(rows(&admin).await?, before);
    created(create(&pool, &request(2, EMAIL, "Autre message")?, &key(2)?, now()?).await?)?;
    Ok(())
}

/// Défi déjà utilisé sous une autre clé, ou échu : refus, rien d'écrit.
#[tokio::test]
async fn ac_p3_t1_creation_refuses_spent_or_expired_proof() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    created(create(&pool, &request(1, EMAIL, MESSAGE)?, &key(1)?, now()?).await?)?;
    let before = rows(&admin).await?;
    assert_eq!(create(&pool, &request(1, EMAIL, "Autre")?, &key(2)?, now()?).await?, Creation::ProofSpent);
    let end = after(limits::WIDGET_POW_VALIDITY)?;
    assert_eq!(create(&pool, &request(2, EMAIL, "Autre")?, &key(2)?, end).await?, Creation::ProofExpired);
    assert_eq!(rows(&admin).await?, before);
    Ok(())
}

/// Un défi trop vieux pour qu'une réponse existe encore, ou venu du futur, est refusé sans aucune requête : la base est
/// fermée ici. Juste avant cette limite, la base est consultée (une relance honnête reste possible).
#[tokio::test]
async fn ac_p3_t1_creation_with_stale_proof_never_reaches_the_database() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    pool.close().await;
    let (request, key, tick) = (request(1, EMAIL, MESSAGE)?, key(1)?, Duration::from_micros(1));
    let end = after(limits::WIDGET_POW_VALIDITY + limits::IDEMPOTENCY_KEEP)?;
    for refused in [end, end.checked_add(tick)?, now()?.checked_sub(tick)?] {
        assert_eq!(create(&pool, &request, &key, refused).await?, Creation::ProofExpired);
    }
    for consulted in [end.checked_sub(tick)?, now()?] {
        assert!(create(&pool, &request, &key, consulted).await.is_err());
    }
    Ok(())
}

/// Panne au dernier pas (accusé impossible à inscrire) : ni contact, ni demande, ni défi consommé.
#[tokio::test]
async fn ac_p3_t1_creation_is_all_or_nothing() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let refuse = "ALTER TABLE outbox ADD CONSTRAINT panne CHECK (kind <> 'ack_email')";
    sqlx::query(refuse).execute(&admin).await?;
    assert!(create(&pool, &request(1, EMAIL, MESSAGE)?, &key(1)?, now()?).await.is_err());
    assert_eq!(rows(&admin).await?, [0; 8]);
    sqlx::query("ALTER TABLE outbox DROP CONSTRAINT panne").execute(&admin).await?;
    created(create(&pool, &request(1, EMAIL, MESSAGE)?, &key(1)?, now()?).await?)?;
    Ok(())
}

/// Double clic : deux envois simultanés de même clé donnent une seule demande.
#[tokio::test]
async fn ac_p3_t1_concurrent_same_key_creates_one_request() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let (first, second, key, at) = (request(1, EMAIL, MESSAGE)?, request(2, EMAIL, MESSAGE)?, key(1)?, now()?);
    let (a, b) = tokio::join!(create(&pool, &first, &key, at), create(&pool, &second, &key, at));
    let replayed = [a?, b?].iter().filter(|done| matches!(done, Creation::Replayed { .. })).count();
    assert_eq!(replayed, 1);
    assert_eq!(rows(&admin).await?, [1, 0, 1, 2, 1, 1, 1, 1]);
    Ok(())
}

/// La réponse gardée ne permet pas de deviner l'adresse (empreinte salée par la clé), et s'oublie à son échéance.
#[tokio::test]
async fn ac_p3_t1_kept_reply_has_no_personal_data_and_expires() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    created(create(&pool, &request(1, EMAIL, MESSAGE)?, &key(1)?, now()?).await?)?;
    created(create(&pool, &request(2, EMAIL, MESSAGE)?, &key(2)?, now()?).await?)?;
    let distinct: i64 =
        sqlx::query_scalar("SELECT count(DISTINCT request_sha256) FROM contact_form_replies").fetch_one(&admin).await?;
    assert_eq!(distinct, 2, "même demande, deux clés : deux empreintes");
    let last = after(limits::IDEMPOTENCY_KEEP - Duration::from_micros(1))?;
    assert_eq!(purge(&pool, last).await?, 2, "les deux défis seulement");
    assert_eq!(purge(&pool, after(limits::IDEMPOTENCY_KEEP)?).await?, 2, "les deux réponses");
    Ok(())
}
