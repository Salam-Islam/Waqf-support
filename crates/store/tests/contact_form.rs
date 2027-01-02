//! P3-T1a et b : un défi de preuve de travail ne sert qu'une fois (F-WIDGET-6) ; création de la demande, contact provisoire
//! (AC-WIDGET-6) et relance (`Idempotency-Key`) ; P3-T1c : accusé de réception du formulaire, ses bornes et son jeton de
//! suivi. En `app_rw` comme l'application. Horloge simulée, hachage de remplacement (toujours résolu).

use std::time::Duration;

use domain::bot::Label;
use domain::bot::graph::joined::Joined;
use domain::contact_files::{AnnouncedFiles, ContactFile};
use domain::contact_form::{AdmittedRequest, DisposableDomains, IdempotencyKey, Submission};
use domain::ports::RawSha256;
use domain::proof_of_work::{ChallengeCrypto, Difficulty, SolvedChallenge, issue, verify};
use domain::service_settings::Kept;
use domain::tracking::TrackingToken;
use domain::{AgentId, ContactId, ConversationId, EmailAddress, Locale, MailboxId, Role, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::ack::{self, Acked};
use store::bot_trail;
use store::contact_form::{Creation, Spend, purge, spend};
use store::conversation::RepoError;
use store::erasure::{self, Erased, ErasureReauth};
use store::inbox::{AddressRequests, address_requests};
use store::sessions::SessionHash;
use testkit::erasure::{ADMIN, ADMIN_SESSION, ERASE_TOKEN, reauthenticate_admin, seed};
use testkit::send_worker_capability as cap;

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
    about(n, email, message, None)
}

/// La même, au sujet d'un produit.
fn about(n: u8, email: &str, message: &str, product: Option<&str>) -> TestResult<AdmittedRequest> {
    asked(n, email, message, product, None)
}

fn asked(
    n: u8,
    email: &str,
    message: &str,
    product: Option<&str>,
    from: Option<String>,
) -> TestResult<AdmittedRequest> {
    let submission = Submission {
        email: email.to_owned(),
        message: message.to_owned(),
        locale: Some("fr".to_owned()),
        product: product.map(str::to_owned),
        from,
        joined: Joined::default(),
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

/// Création, accusés éteints (le réglage par défaut).
async fn create(
    pool: &PgPool,
    request: &AdmittedRequest,
    key: &IdempotencyKey,
    now: Timestamp,
) -> Result<Creation, RepoError> {
    store::contact_form::create(pool, request, &[], key, None, now, async || Ok(())).await
}

fn created(done: Creation) -> TestResult<ConversationId> {
    match done {
        Creation::Created { conversation, ack_dropped: false } => Ok(conversation),
        other => Err(format!("création attendue : {other:?}").into()),
    }
}

/// Le produit est rangé si le catalogue le connaît, même retiré depuis l'ouverture de la page. Il fait partie de la demande :
/// la même clé avec un autre produit n'est pas une relance.
#[tokio::test]
async fn ac_p3_t3_product_kept_when_the_catalogue_knows_it() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    sqlx::raw_sql(
        "INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position, retired)
         VALUES ('product', 'tv', 'Télé', 'تلفاز', 'TV', 1, false), ('product', 'ancien', 'Ancien', 'قديم', 'Old', 2, true),
                ('platform', 'android', 'Android', 'أندرويد', 'Android', 1, false)",
    )
    .execute(&admin)
    .await?;
    for (n, sent, expected) in
        [(1, "tv", Some("tv")), (2, "ancien", Some("ancien")), (3, "android", None), (4, "x", None)]
    {
        let id = created(create(&pool, &about(n, EMAIL, MESSAGE, Some(sent))?, &key(n)?, now()?).await?)?;
        let kept: Option<String> = sqlx::query_scalar("SELECT product FROM conversations WHERE id = $1::uuid")
            .bind(id.to_string())
            .fetch_one(&admin)
            .await?;
        assert_eq!(kept.as_deref(), expected, "{sent}");
    }
    let again = create(&pool, &about(5, EMAIL, MESSAGE, Some("tv"))?, &key(1)?, now()?).await?;
    assert!(matches!(again, Creation::Replayed { .. }), "{again:?}");
    let other = create(&pool, &about(6, EMAIL, MESSAGE, Some("ancien"))?, &key(1)?, now()?).await?;
    assert_eq!(other, Creation::KeyReused);
    Ok(())
}

/// Une transaction écrit tout : demande ouverte, événements au nom du système, message. Une seule ligne de
/// chaque ; accusés éteints : aucun accusé en file, aucune boîte.
#[tokio::test]
async fn ac_p3_t1_creation_writes_everything_once() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let id = created(create(&pool, &request(1, EMAIL, MESSAGE)?, &key(1)?, now()?).await?)?;
    assert_eq!(rows(&admin).await?, [1, 0, 1, 2, 1, 0, 1, 1]);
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

/// Le formulaire ne s'allume que si sa boîte envoie vraiment : activée et en service.
#[tokio::test]
async fn ac_p3_t1d_mailbox_must_be_live() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let from = EmailAddress::parse("Support@example.org")?;
    assert!(!store::mailboxes::is_live(&pool, &from).await?, "boîte inconnue");
    mailbox(&admin).await?;
    assert!(store::mailboxes::is_live(&pool, &from).await?);
    for change in ["send_mode = 'parallel'", "send_mode = 'live', enabled = false"] {
        sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE mailboxes SET {change}"))).execute(&admin).await?;
        assert!(!store::mailboxes::is_live(&pool, &from).await?, "{change}");
    }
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

const PDF: &[u8] = b"%PDF-1.7 papier";

fn files(names: &[&str]) -> TestResult<Vec<ContactFile>> {
    let announced = AnnouncedFiles::parse(names.iter().map(|name| ((*name).to_owned(), PDF.len())).collect())?;
    Ok(announced.read(&PDF.repeat(names.len()))?)
}

/// P3-T3d : les fichiers entrent avec la demande, en une transaction. Le rangement n'est appelé que pour une demande créée ;
/// s'il échoue, rien n'est écrit et le contenu, annoncé avant, sera vérifié par la purge.
#[tokio::test]
async fn ac_p3_t3_files_kept_with_the_request_or_not_at_all() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let to_check = "SELECT count(*) FROM reply_file_cleanups WHERE blob_sha256 = sha256($1)
                      AND not_before = 'epoch'::timestamptz + $2::bigint * interval '1 microsecond'";
    let grace = after(limits::REPLY_FILE_ORPHAN_GRACE)?.as_unix_micros();
    let two = files(&["../reçu.exe", "copie.pdf"])?;
    let send = async |n: u8, files: &[ContactFile], works: bool| {
        let put = async || if works { Ok(()) } else { Err(RepoError::Corrupt) };
        let (request, key) = (request(n, EMAIL, MESSAGE)?, key(1)?);
        TestResult::Ok(store::contact_form::create(&pool, &request, files, &key, None, now()?, put).await)
    };
    assert!(matches!(send(1, &two, false).await?, Err(RepoError::Corrupt)));
    assert_eq!(rows(&admin).await?, [0; 8]);
    assert_eq!(sqlx::query_scalar::<_, i64>(to_check).bind(PDF).bind(grace).fetch_one(&admin).await?, 2);
    sqlx::query("DELETE FROM reply_file_cleanups").execute(&admin).await?;

    let id = created(send(1, &two, true).await??)?;
    let written: Vec<(String, String, i64, String, bool, bool)> = sqlx::query_as(
        "SELECT a.filename, a.sniffed_mime, a.size_bytes, a.scan::text, a.blob_sha256 = sha256($1),
                m.conversation_id = $2::uuid AND a.expires_at = m.created_at + interval '90 days'
         FROM attachments a JOIN messages m ON m.id = a.message_id ORDER BY a.id",
    )
    .bind(PDF)
    .bind(id.to_string())
    .fetch_all(&admin)
    .await?;
    let row = |name: &str| (name.to_owned(), "application/pdf".to_owned(), 15, "pending".to_owned(), true, true);
    assert_eq!(written, [row("reçu.exe.pdf"), row("copie.pdf")]);
    assert_eq!(sqlx::query_scalar::<_, i64>(to_check).bind(PDF).bind(grace).fetch_one(&admin).await?, 0);

    // Relance : même réponse, rien de rangé de nouveau ; un autre nom, un fichier de moins : une autre demande.
    assert_eq!(send(2, &two, false).await??, Creation::Replayed { conversation: id });
    for other in [files(&["reçu.exe", "autre.pdf"])?, files(&["reçu.exe"])?, Vec::new()] {
        assert_eq!(send(3, &other, false).await??, Creation::KeyReused);
    }
    // Défi déjà utilisé, ou échu : rien non plus à vérifier plus tard.
    let late = after(limits::WIDGET_POW_VALIDITY)?;
    for (n, at, refused) in [(1, now()?, Creation::ProofSpent), (4, late, Creation::ProofExpired)] {
        let (asked, other) = (request(n, EMAIL, MESSAGE)?, key(2)?);
        let put = async || Err(RepoError::Corrupt);
        assert_eq!(store::contact_form::create(&pool, &asked, &two, &other, None, at, put).await?, refused);
    }
    for (table, count) in [("attachments", 2_i64), ("reply_file_cleanups", 0)] {
        let sql = format!("SELECT count(*) FROM {table}");
        assert_eq!(sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql)).fetch_one(&admin).await?, count, "{table}");
    }
    Ok(())
}

/// Avant de recevoir un fichier : un défi neuf et frais, ou la clé d'une demande déjà créée.
#[tokio::test]
async fn ac_p3_t3_spent_proof_opens_no_upload() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let may = async |n: u8, k: u8, at: Timestamp| {
        TestResult::Ok(store::contact_form::may_send_files(&pool, &solved(n, now()?)?, &key(k)?, at).await?)
    };
    let expired = after(limits::WIDGET_POW_VALIDITY)?;
    assert!(may(1, 1, now()?).await?);
    assert!(!may(1, 1, expired).await?, "défi échu");
    let _ = created(create(&pool, &request(1, EMAIL, MESSAGE)?, &key(1)?, now()?).await?)?;
    assert!(!may(1, 2, now()?).await?, "défi déjà utilisé");
    assert!(may(1, 1, now()?).await? && may(1, 1, expired).await?, "relance");
    assert!(!may(1, 1, after(limits::IDEMPOTENCY_KEEP)?).await?, "réponse oubliée");
    Ok(())
}

/// Le verrou commun à tous les accusés se prend après le rangement des fichiers, comme à la réception d'un email : ni
/// interblocage, ni accusé des autres retardé par un gros fichier.
#[tokio::test]
async fn ac_p3_t3_files_are_kept_before_the_ack_is_queued() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    mailbox(&admin).await?;
    let from = EmailAddress::parse(FROM)?;
    let put = async || {
        let free: bool = sqlx::query_scalar(
            "SELECT NOT EXISTS (SELECT 1 FROM outbox)
             AND (SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND granted
                    AND database = (SELECT oid FROM pg_database WHERE datname = current_database())) = 2",
        )
        .fetch_one(&admin)
        .await?;
        // Verrous tenus : la clé de la demande et le contenu du fichier, rien d'autre.
        if free { Ok(()) } else { Err(RepoError::Corrupt) }
    };
    let (asked, file) = (request(1, EMAIL, MESSAGE)?, files(&["a.pdf"])?);
    let _ = created(store::contact_form::create(&pool, &asked, &file, &key(1)?, Some(&from), now()?, put).await?)?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM outbox WHERE kind = 'ack_email'").fetch_one(&admin).await?,
        1
    );
    Ok(())
}

/// Panne au dernier pas (accusé impossible à inscrire) : ni contact, ni demande, ni défi consommé.
#[tokio::test]
async fn ac_p3_t1_creation_is_all_or_nothing() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    mailbox(&admin).await?;
    let refuse = "ALTER TABLE outbox ADD CONSTRAINT panne CHECK (kind <> 'ack_email')";
    sqlx::query(refuse).execute(&admin).await?;
    assert!(acked(&pool, 1, EMAIL, now()?).await.is_err());
    assert_eq!(rows(&admin).await?, [0; 8]);
    sqlx::query("ALTER TABLE outbox DROP CONSTRAINT panne").execute(&admin).await?;
    assert!(acked(&pool, 1, EMAIL, now()?).await?);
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
    assert_eq!(rows(&admin).await?, [1, 0, 1, 2, 1, 0, 1, 1]);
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

const FROM: &str = "support@example.org";
const HOUR: Duration = Duration::from_hours(1);
const DAY: Duration = Duration::from_hours(24);
const DAY_SECS: i64 = 86_400;

/// La boîte d'envoi des accusés du formulaire et un compte d'agent.
async fn mailbox(admin: &PgPool) -> TestResult<MailboxId> {
    let id: String = sqlx::query_scalar(
        "WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('aicha@example.com', 'Aïcha', 'agent'))
         INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, plus_addressing)
         VALUES ($1, 'reply.example.org', 'imap.example.org', 993, 'smtp.example.org', 587, 'mailbox-a', true) RETURNING id::text",
    )
    .bind(FROM)
    .fetch_one(admin)
    .await?;
    Ok(MailboxId::parse(&id)?)
}

/// Demande `n`, accusés allumés : le sien est-il en file ? La création ne le dit pas, seule la base le sait.
async fn acked(pool: &PgPool, n: u8, email: &str, at: Timestamp) -> TestResult<bool> {
    let (acked, dropped) = submitted(pool, n, email, at).await?;
    if dropped { Err("accusé abandonné".into()) } else { Ok(acked) }
}

/// Un accusé est en file ; il a été abandonné.
async fn submitted(pool: &PgPool, n: u8, email: &str, at: Timestamp) -> TestResult<(bool, bool)> {
    let submission = Submission {
        email: email.to_owned(),
        message: MESSAGE.to_owned(),
        locale: Some("fr".to_owned()),
        product: None,
        from: None,
        joined: Joined::default(),
        trap: String::new(),
        challenge: issue([n; 16], Difficulty::default(), at, &Easy)?,
        solution: "0".to_owned(),
    };
    let request = submission.admit(&DisposableDomains::default(), &Easy)?;
    let from = EmailAddress::parse(FROM)?;
    match store::contact_form::create(pool, &request, &[], &key(n)?, Some(&from), at, async || Ok::<_, RepoError>(()))
        .await?
    {
        Creation::Created { conversation, ack_dropped } => Ok((
            sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM outbox o JOIN messages m ON m.id = o.message_id
                            WHERE o.kind = 'ack_email' AND m.conversation_id = $1::uuid)",
            )
            .bind(conversation.to_string())
            .fetch_one(pool)
            .await?,
            ack_dropped,
        )),
        other => Err(format!("création attendue : {other:?}").into()),
    }
}

async fn count(admin: &PgPool, sql: &'static str) -> TestResult<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(admin).await?)
}

const ACKS: &str = "SELECT count(*) FROM outbox WHERE kind = 'ack_email'";

/// Allumé : l'accusé naît avec la demande, vers l'adresse de la fiche provisoire, sans rien d'autre du visiteur, et part de
/// la boîte réglée. Le travailleur le réserve comme celui d'un email, sans email auquel répondre.
#[tokio::test]
async fn ac_p3_t1c_form_ack_written_with_the_request_and_claimed() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let from = mailbox(&admin).await?;
    assert!(acked(&pool, 1, EMAIL, now()?).await?);
    let ack: String = sqlx::query_scalar(
        "SELECT concat_ws('|', o.payload, o.recipient = k.unverified_email::text, o.idempotency_key = 'ack:' || m.id,
                          c.mailbox_id, (extract(epoch FROM o.created_at) * 1000000)::bigint, o.xmin = c.xmin,
                          (SELECT count(*) FROM contact_emails))
         FROM outbox o JOIN messages m ON m.id = o.message_id JOIN conversations c ON c.id = m.conversation_id
         JOIN contacts k ON k.id = c.contact_id",
    )
    .fetch_one(&admin)
    .await?;
    assert_eq!(ack, format!("{{}}|t|t|{from}|{}|t|0", now()?.as_unix_micros()));
    let claimed = ack::claim(&pool, &cap(), now()?).await?.ok_or("aucun accusé réservé")?;
    assert_eq!((claimed.to.as_str(), claimed.mailbox.address.as_str(), claimed.form), (EMAIL, FROM, true));
    assert_eq!((claimed.in_reply_to, claimed.references, claimed.language), (None, vec![], Some("ar".into())));
    Ok(())
}

/// Boîte réglée absente ou coupée : la demande existe, sans accusé. Ni à une de nos boîtes, ni à l'équipe, ni à une adresse
/// que personne ne lit.
#[tokio::test]
async fn ac_p3_t1c_form_ack_never_blocks_the_request() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    assert!(!acked(&pool, 1, EMAIL, now()?).await?, "boîte inconnue");
    mailbox(&admin).await?;
    let refused = ["support+a@example.org", "support@example.org", "aicha+x@example.com", "no-reply@example.net"];
    for (n, email) in (2..).zip(refused) {
        assert!(!acked(&pool, n, email, now()?).await?, "{email}");
    }
    sqlx::query("UPDATE mailboxes SET enabled = false").execute(&admin).await?;
    assert!(!acked(&pool, 9, EMAIL, now()?).await?, "boîte coupée");
    assert_eq!(count(&admin, ACKS).await?, 0);
    assert_eq!(count(&admin, "SELECT count(*) FROM conversations").await?, 6);
    Ok(())
}

/// Un accusé par personne et par 24 h, avec ceux des emails ; une étiquette `+…` ne fait pas une autre personne.
#[tokio::test]
async fn ac_p3_t1c_form_ack_one_per_address_and_day() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    mailbox(&admin).await?;
    assert!(acked(&pool, 1, "nadia+un@example.net", now()?).await?);
    for (n, email) in [(2, "nadia+un@example.net"), (3, "Nadia+deux@example.net"), (4, "nadia@example.net")] {
        assert!(!acked(&pool, n, email, after(DAY - Duration::from_micros(1))?).await?, "{email}");
    }
    // Vingt-quatre heures depuis son départ, plus tard que son écriture s'il a été différé.
    let later = "UPDATE outbox SET not_before = not_before + interval '1 hour'";
    sqlx::query(later).execute(&admin).await?;
    assert!(!acked(&pool, 7, "nadia@example.net", after(DAY)?).await?);
    assert!(acked(&pool, 5, "nadia@example.net", after(DAY + HOUR)?).await?);
    // Un accusé d'email du même jour compte aussi.
    sqlx::query("UPDATE conversations SET channel = 'email'").execute(&admin).await?;
    assert!(!acked(&pool, 6, "nadia@example.net", after(DAY + HOUR + HOUR)?).await?);
    assert_eq!(count(&admin, ACKS).await?, 2);
    Ok(())
}

/// Heures pleines de départ prévues pour les accusés, comptées depuis celle de `now()`, avec leur nombre.
async fn departures(admin: &PgPool) -> TestResult<Vec<(i64, i64)>> {
    let hour = 3_600_000_000_i64;
    Ok(sqlx::query_as(
        "SELECT floor(extract(epoch FROM not_before) * 1000000 / $2)::bigint - $1, count(*) FROM outbox
         WHERE kind = 'ack_email' AND next_attempt_at = not_before GROUP BY 1 ORDER BY 1",
    )
    .bind(now()?.as_unix_micros().div_euclid(hour))
    .bind(hour)
    .fetch_all(admin)
    .await?)
}

/// P3-T1d2 : au-delà de `WIDGET_ACK_DOMAIN_MAX_PER_HOUR` vers un domaine, ou de `WIDGET_ACK_MAX_PER_HOUR` en tout, l'accusé
/// attend la première heure pleine où il reste de la place ; un domaine saturé ne retarde pas les autres.
#[tokio::test]
async fn ac_p3_t1c_form_acks_capped_per_domain_and_in_total() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    mailbox(&admin).await?;
    let per_domain = u8::try_from(limits::WIDGET_ACK_DOMAIN_MAX_PER_HOUR)?;
    let total = u8::try_from(limits::WIDGET_ACK_MAX_PER_HOUR)?;
    assert!(per_domain < total, "un seul domaine ne prend pas tout");
    for n in 0..per_domain {
        assert!(acked(&pool, n, &format!("v{n}@example.net"), now()?).await?);
    }
    assert_eq!(ack::deferred(&pool, now()?).await?, 0, "rien n'attend tant qu'il reste de la place");
    assert!(acked(&pool, 100, "v100@Example.NET", now()?).await?);
    assert_eq!(departures(&admin).await?, [(0, i64::from(per_domain)), (1, 1)], "domaine");
    for n in per_domain..total {
        assert!(acked(&pool, n, &format!("v@d{n}.example.com"), now()?).await?);
    }
    assert!(acked(&pool, 101, "v@autre.example.com", now()?).await?);
    assert_eq!(departures(&admin).await?, [(0, i64::from(total)), (1, 2)], "total");
    assert_eq!(ack::deferred(&pool, now()?).await?, 2);
    assert_eq!(count(&admin, "SELECT count(*) FROM conversations").await?, i64::from(total) + 2);
    // L'accusé différé n'est pas réservé avant son heure ; il l'est ensuite, avant l'abandon des trop vieux.
    sqlx::query("UPDATE outbox SET sent_at = created_at WHERE not_before = created_at").execute(&admin).await?;
    let hour = 3_600_000_000_i64;
    let start = Timestamp::from_unix_micros((now()?.as_unix_micros().div_euclid(hour) + 1) * hour)?;
    let before = start.checked_sub(Duration::from_micros(1))?;
    assert!(ack::claim(&pool, &cap(), before).await?.is_none(), "pas avant son heure");
    assert_eq!(ack::sweep(&pool, &cap(), limits::ACK_MAX_AGE, start).await?, 0);
    assert_eq!(ack::deferred(&pool, start).await?, 0, "leur heure est venue");
    let claimed = ack::claim(&pool, &cap(), start).await?.ok_or("aucun accusé réservé")?;
    assert_eq!(claimed.to, "v100@example.net");
    assert!(acked(&pool, 102, "v102@example.net", after(HOUR)?).await?);
    assert_eq!(departures(&admin).await?, [(0, i64::from(total)), (1, 3)], "les différés comptent dans leur heure");
    Ok(())
}

/// Toutes les heures prises, l'accusé est abandonné, jamais la demande.
#[tokio::test]
async fn ac_p3_t1d_ack_dropped_when_every_hour_is_taken() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let from = mailbox(&admin).await?;
    let hours = i64::from(limits::WIDGET_ACK_DEFER_MAX_HOURS);
    let taken = "WITH k AS (INSERT INTO contacts DEFAULT VALUES RETURNING id),
           c AS (INSERT INTO conversations (contact_id, channel, status, status_since, mailbox_id)
                 SELECT id, 'widget', 'open', now(), $4::uuid FROM k RETURNING id),
           m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                 SELECT c.id, 'inbound', k.id, 'x' FROM c, k RETURNING id)
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, created_at, not_before, next_attempt_at)
         SELECT 'ack_email', 'ack:' || h || ':' || n, '{}', m.id, h || 'x' || n || '@example.net', t.at,
                t.at + h * interval '1 hour', t.at + h * interval '1 hour'
         FROM m, generate_series(0, $1) AS h, generate_series(1, $2) AS n,
              (SELECT 'epoch'::timestamptz + $3::bigint * interval '1 microsecond' AS at) t";
    sqlx::query(taken)
        .bind(hours)
        .bind(i64::from(limits::WIDGET_ACK_DOMAIN_MAX_PER_HOUR))
        .bind(now()?.as_unix_micros())
        .bind(from.to_string())
        .execute(&admin)
        .await?;
    let taken = submitted(&pool, 1, "nadia@example.net", now()?).await?;
    assert_eq!(taken, (false, true), "toutes les heures de ce domaine sont prises");
    assert_eq!(count(&admin, "SELECT count(*) FROM conversations").await?, 2);
    assert!(acked(&pool, 2, "nadia@example.com", now()?).await?, "un autre domaine part tout de suite");
    // La dernière heure se libère : elle sert.
    let free = "DELETE FROM outbox WHERE ctid = (SELECT ctid FROM outbox WHERE kind = 'ack_email'
                                                  ORDER BY not_before DESC LIMIT 1)";
    sqlx::query(free).execute(&admin).await?;
    assert!(acked(&pool, 3, "omar@example.net", now()?).await?);
    assert_eq!(departures(&admin).await?.last(), Some(&(hours, i64::from(limits::WIDGET_ACK_DOMAIN_MAX_PER_HOUR))));
    Ok(())
}

/// Les liens de suivi échus ou révoqués depuis plus de `ACCESS_TRACE_KEEP` sont oubliés, par lots ; jamais un lien valable.
#[tokio::test]
async fn ac_p3_t1d_expired_tracking_tokens_purged() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    created(create(&pool, &request(1, EMAIL, MESSAGE)?, &key(1)?, now()?).await?)?;
    let keep = i64::try_from(limits::ACCESS_TRACE_KEEP.as_secs())?;
    // (octet, échu il y a, révoqué il y a), en secondes ; négatif : à venir.
    let tokens: [(i32, i64, Option<i64>); 5] = [
        (1, keep + 1, None),
        (2, -DAY_SECS, Some(keep + 1)),
        (3, keep, None),
        (4, -DAY_SECS, Some(keep)),
        (5, -DAY_SECS, None),
    ];
    for (byte, expired, revoked) in tokens {
        // Un seul jeton sans révocation par demande : chacun a la sienne.
        sqlx::query(
            "WITH t AS (SELECT 'epoch'::timestamptz + $4::bigint * interval '1 microsecond' AS now),
                  c AS (INSERT INTO conversations (contact_id, channel, status, status_since)
                        SELECT contact_id, 'widget', 'open', now() FROM conversations LIMIT 1 RETURNING id)
             INSERT INTO tracking_tokens (token_hash, conversation_id, created_at, expires_at, revoked_at)
             SELECT sha256($1::text::bytea), c.id, t.now - interval '1 year', t.now - $2 * interval '1 second',
                    t.now - $3 * interval '1 second' FROM c, t",
        )
        .bind(byte)
        .bind(expired)
        .bind(revoked)
        .bind(now()?.as_unix_micros())
        .execute(&admin)
        .await?;
    }
    assert_eq!(store::access_purge::purge(&pool, Kept::default(), now()?).await?, 2);
    let kept = "SELECT count(*) FROM tracking_tokens WHERE token_hash IN (sha256('3'), sha256('4'), sha256('5'))";
    assert_eq!((count(&admin, kept).await?, count(&admin, "SELECT count(*) FROM tracking_tokens").await?), (3, 3));
    assert_eq!(store::access_purge::purge(&pool, Kept::default(), now()?).await?, 0);
    Ok(())
}

/// Les bornes du formulaire public et celles des emails sont séparées : un afflux d'un côté ne prive pas l'autre.
#[tokio::test]
async fn ac_p3_t1c_form_flood_does_not_starve_email_acks() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let from = mailbox(&admin).await?;
    for n in 0..u8::try_from(limits::WIDGET_ACK_MAX_PER_HOUR)? {
        assert!(acked(&pool, n, &format!("v@d{n}.example.com"), now()?).await?);
    }
    // Autant d'accusés d'emails que leur borne en admet, plus un : seul le dernier est refusé.
    let to = domain::ack::form_ack_to(&EmailAddress::parse("omar@example.net")?).ok_or("adresse refusée")?;
    let flood = "WITH k AS (INSERT INTO contacts DEFAULT VALUES RETURNING id),
                      c AS (INSERT INTO conversations (contact_id, channel, status, status_since) SELECT id, 'email', 'open', now() FROM k RETURNING id),
                      m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text) SELECT c.id, 'inbound', k.id, 'x' FROM c, k, generate_series(1, $1) RETURNING id),
                      o AS (INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, created_at)
                            SELECT 'ack_email', 'ack:' || id, '{}', id, id || '@example.org',
                                   'epoch'::timestamptz + $2::bigint * interval '1 microsecond' FROM m)
                 SELECT max(id::text) FROM m";
    let limit = i32::try_from(limits::ACK_MAX_PER_HOUR)?;
    for (rows, expected) in [(limit - 1, Acked::Written), (1, Acked::Capped)] {
        sqlx::query(flood).bind(rows).bind(now()?.as_unix_micros()).execute(&admin).await?;
        let message: String = sqlx::query_scalar(
            "SELECT m.id::text FROM messages m JOIN conversations c ON c.id = m.conversation_id
             WHERE c.channel = 'widget' ORDER BY m.id LIMIT 1",
        )
        .fetch_one(&admin)
        .await?;
        sqlx::query("DELETE FROM outbox WHERE message_id = $1::uuid").bind(&message).execute(&admin).await?;
        let mut tx = pool.begin().await?;
        let done = ack::enqueue(&mut tx, store::ack::AutoAcks::On, Some(&to), &message, from, now()?).await?;
        assert_eq!(done, expected);
    }
    Ok(())
}

/// Remise tracée avec le jeton : empreinte seule, échéance à 90 jours. Un nouvel essai tire un autre jeton et révoque le
/// premier : un seul lien vaut par demande.
#[tokio::test]
async fn ac_p3_t1c_tracking_token_hashed_and_replaced_on_retry() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    mailbox(&admin).await?;
    assert!(acked(&pool, 1, EMAIL, now()?).await?);
    let raw = RawSha256::from_bytes([7; 32]);
    let mut at = now()?;
    for byte in [0xa1, 0xa2] {
        let claimed = ack::claim(&pool, &cap(), at).await?.ok_or("aucun accusé réservé")?;
        assert!(ack::handed(&pool, &cap(), &claimed, None, &raw, 9, at).await.is_err(), "jamais sans jeton");
        ack::handed(&pool, &cap(), &claimed, Some(&TrackingToken::from_bytes([byte; 16])), &raw, 9, at).await?;
        ack::finish(&pool, &cap(), &claimed, Some(("network", Some(HOUR))), at).await?;
        at = at.checked_add(HOUR)?;
    }
    let tokens: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws('|', t.token_hash = sha256(decode(repeat(x.b, 16), 'hex')), t.revoked_at IS NULL,
                          t.expires_at - t.created_at = interval '2160 hours', c.channel)
         FROM (VALUES (1, 'a1'), (2, 'a2')) x (n, b)
         JOIN tracking_tokens t ON t.token_hash = sha256(decode(repeat(x.b, 16), 'hex'))
         JOIN conversations c ON c.id = t.conversation_id ORDER BY x.n",
    )
    .fetch_all(&admin)
    .await?;
    assert_eq!(tokens, ["t|f|t|widget", "t|t|t|widget"]);
    assert_eq!(count(&admin, "SELECT count(*) FROM outbound_emails").await?, 2, "la remise sans jeton n'a rien écrit");
    Ok(())
}

/// L'effacement n'attend pas un accusé en file, l'annule et révoque le lien de suivi ; aucun jeton ne s'ajoute après.
#[tokio::test]
async fn ac_p3_t1c_erasure_ends_form_ack_and_revokes_token() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    seed(&admin).await?;
    assert!(acked(&pool, 1, "piege@example.net", now()?).await?);
    let claimed = ack::claim(&pool, &cap(), now()?).await?.ok_or("aucun accusé réservé")?;
    let (token, raw) = (TrackingToken::from_bytes([1; 16]), RawSha256::from_bytes([7; 32]));
    ack::handed(&pool, &cap(), &claimed, Some(&token), &raw, 9, now()?).await?;
    ack::finish(&pool, &cap(), &claimed, Some(("network", Some(HOUR))), now()?).await?;
    let contact: String =
        sqlx::query_scalar("SELECT id::text FROM contacts WHERE unverified_email = 'piege@example.net'")
            .fetch_one(&admin)
            .await?;
    reauthenticate_admin(&admin, &contact, now()?.as_unix_micros()).await?;
    let session = SessionHash::of_token(&ADMIN_SESSION);
    let erase = domain::authz::can_erase_person(&testkit::active_principal(AgentId::parse(ADMIN)?, Role::Admin)?)?;
    let reauth = Some(ErasureReauth { session: &session, token: &ERASE_TOKEN, apart: &[], merged: &[] });
    let mut conn = pool.acquire().await?;
    let role: String = sqlx::query_scalar("SELECT current_user::text").fetch_one(&mut *conn).await?;
    assert_eq!(role, "app_rw", "l'effacement tourne avec les droits de l'application");
    let erased = erasure::erase(&mut conn, &erase, reauth, ContactId::parse(&contact)?, now()?).await?;
    assert!(matches!(erased, Erased::Now(_)));
    let left = "SELECT count(*) FROM outbox WHERE kind = 'ack_email' AND cancelled_at IS NULL";
    assert_eq!(count(&admin, left).await?, 0);
    assert_eq!(count(&admin, "SELECT count(*) FROM tracking_tokens WHERE revoked_at IS NULL").await?, 0);
    let late = TrackingToken::from_bytes([2; 16]);
    assert!(ack::handed(&pool, &cap(), &claimed, Some(&late), &raw, 9, now()?).await.is_err());
    assert_eq!(count(&admin, "SELECT count(*) FROM tracking_tokens").await?, 1);
    Ok(())
}

/// P1-T13d : une demande du formulaire va, comme un email, à un agent présent, au nom du système.
#[tokio::test]
async fn ac_p1_t13d_form_request_given_to_a_present_agent() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let present: String = sqlx::query_scalar(
        "WITH away AS (INSERT INTO agents (email, display_name, role, available)
                       VALUES ('b@example.org', 'Bilal', 'agent', false))
         INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'Aïcha', 'agent') RETURNING id::text",
    )
    .fetch_one(&admin)
    .await?;
    let id = created(create(&pool, &request(1, EMAIL, MESSAGE)?, &key(1)?, now()?).await?)?;
    let (assignee, event): (Option<String>, String) = sqlx::query_as(
        "SELECT c.assignee_id::text, e.actor_kind || '|' || (e.payload->>'agent_id') FROM conversations c
         JOIN conversation_events e ON e.conversation_id = c.id AND e.type = 'Assigned' WHERE c.id = $1::uuid",
    )
    .bind(id.to_string())
    .fetch_one(&admin)
    .await?;
    assert_eq!((assignee.as_deref(), event), (Some(present.as_str()), format!("system|{present}")));
    Ok(())
}

/// Le présent tiré se met en absence pendant l'arrivée de la demande : elle attend la fin de son geste, puis va à l'autre.
#[tokio::test]
async fn ac_p1_t13d_form_request_skips_an_agent_who_leaves() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let ids: Vec<String> = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) SELECT n || '@example.org', n, 'agent'
         FROM unnest(ARRAY['a', 'b']) n RETURNING id::text",
    )
    .fetch_all(&admin)
    .await?;
    let [leaving, staying] = ids.as_slice() else { return Err("deux agents".into()) };
    let mut skipped = false;
    // Une chance sur deux à chaque demande de tirer celui qui part ; 2^-20 de ne jamais le tirer.
    for n in 1..=20 {
        let mut gesture = admin.begin().await?;
        let away = "UPDATE agents SET available = false WHERE id = $1::uuid";
        sqlx::query(away).bind(leaving).execute(&mut *gesture).await?;
        let (pool, asked) = (pool.clone(), request(n, &format!("v{n}@example.net"), MESSAGE)?);
        let (key, at) = (key(n)?, now()?);
        let arriving = tokio::spawn(async move { create(&pool, &asked, &key, at).await.map_err(|e| e.to_string()) });
        let waiting = "SELECT count(*) FROM pg_stat_activity
                       WHERE datname = current_database() AND cardinality(pg_blocking_pids(pid)) > 0";
        while !arriving.is_finished() && !skipped {
            skipped = sqlx::query_scalar::<_, i64>(waiting).fetch_one(&admin).await? > 0;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        gesture.commit().await?;
        let id = created(arriving.await??)?;
        let assignee: Option<String> =
            sqlx::query_scalar("SELECT assignee_id::text FROM conversations WHERE id = $1::uuid")
                .bind(id.to_string())
                .fetch_one(&admin)
                .await?;
        assert_eq!(assignee.as_ref(), Some(staying));
        if skipped {
            return Ok(());
        }
        sqlx::query("UPDATE agents SET available = true").execute(&admin).await?;
    }
    Err("celui qui part n'a jamais été tiré".into())
}

/// Une règle de rang `position` et ses destinations : (agent ou équipe, part). Rend son identifiant.
async fn rule(pool: &PgPool, position: i32, channel: Option<&str>, shares: &[(&str, &str, i16)]) -> TestResult<String> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO routing_rules (name, position, channel) VALUES ('r', $1, $2::conv_channel) RETURNING id::text",
    )
    .bind(position)
    .bind(channel)
    .fetch_one(pool)
    .await?;
    for (kind, to, percent) in shares {
        sqlx::query(
            "INSERT INTO routing_shares (rule_id, agent_id, team_id, percent)
             SELECT $1::uuid, CASE $2 WHEN 'agent' THEN $3::uuid END, CASE $2 WHEN 'team' THEN $3::uuid END, $4",
        )
        .bind(&id)
        .bind(kind)
        .bind(to)
        .bind(percent)
        .execute(pool)
        .await?;
    }
    Ok(id)
}

/// Les agents `names`, présents, dans cet ordre.
async fn present_agents(pool: &PgPool, names: &[&str]) -> TestResult<Vec<String>> {
    let insert = "INSERT INTO agents (email, display_name, role) SELECT n || '@example.org', n, 'agent'
                  FROM unnest($1::text[]) WITH ORDINALITY t (n, rank) ORDER BY rank RETURNING id::text";
    Ok(sqlx::query_scalar(insert).bind(names).fetch_all(pool).await?)
}

/// L'assigné d'une demande, et la règle que son événement garde.
async fn given(pool: &PgPool, id: ConversationId) -> TestResult<(String, Option<String>)> {
    let read = "SELECT payload->>'agent_id', payload->>'rule_id' FROM conversation_events
                WHERE conversation_id = $1::uuid AND type = 'Assigned'";
    Ok(sqlx::query_as(read).bind(id.to_string()).fetch_one(pool).await?)
}

/// P1-T13e : une règle de plus de 100 % est sautée, une règle d'un autre canal ne convient pas, une équipe donne la
/// demande à son seul présent ; plus personne de l'équipe : le hasard, sans règle.
#[tokio::test]
async fn ac_p1_t13e_form_request_follows_channel_and_team_rules() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let agents = present_agents(&admin, &["a", "b", "c"]).await?;
    let [a, b, c] = agents.as_slice() else { return Err("trois agents".into()) };
    let team: String = sqlx::query_scalar(
        "WITH t AS (INSERT INTO teams (name) VALUES ('t') RETURNING id),
              m AS (INSERT INTO team_members (team_id, agent_id) SELECT t.id, unnest(ARRAY[$1, $2]::uuid[]) FROM t)
         SELECT id::text FROM t",
    )
    .bind(b)
    .bind(c)
    .fetch_one(&admin)
    .await?;
    let away = "UPDATE agents SET available = false WHERE id = $1::uuid";
    sqlx::query(away).bind(c).execute(&admin).await?;
    rule(&admin, 1, None, &[("agent", a, 60), ("agent", c, 60)]).await?;
    rule(&admin, 2, Some("email"), &[("agent", a, 100)]).await?;
    let to_team = rule(&admin, 3, Some("widget"), &[("team", &team, 100)]).await?;
    for n in 1..=4 {
        let id = created(create(&pool, &request(n, &format!("v{n}@example.net"), MESSAGE)?, &key(n)?, now()?).await?)?;
        assert_eq!(given(&admin, id).await?, (b.clone(), Some(to_team.clone())));
    }
    sqlx::query(away).bind(b).execute(&admin).await?;
    let id = created(create(&pool, &request(5, "v5@example.net", MESSAGE)?, &key(5)?, now()?).await?)?;
    assert_eq!(given(&admin, id).await?, (a.clone(), None), "personne de l'équipe : le hasard");
    let to_agent = rule(&admin, 0, None, &[("agent", a, 100)]).await?;
    let id = created(create(&pool, &request(6, "v6@example.net", MESSAGE)?, &key(6)?, now()?).await?)?;
    assert_eq!(given(&admin, id).await?, (a.clone(), Some(to_agent)), "une personne");
    Ok(())
}

/// P1-T13e : la seule personne d'une règle part pendant l'arrivée. Sa règle reste la bonne : le hasard, pas la suivante.
#[tokio::test]
async fn ac_p1_t13e_agent_leaving_never_skips_his_rule() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let agents = present_agents(&admin, &["a", "b"]).await?;
    let [a, b] = agents.as_slice() else { return Err("deux agents".into()) };
    rule(&admin, 1, None, &[("agent", a, 100)]).await?;
    rule(&admin, 2, None, &[("agent", b, 100)]).await?;
    let mut gesture = admin.begin().await?;
    let away = "UPDATE agents SET available = false WHERE id = $1::uuid";
    sqlx::query(away).bind(a).execute(&mut *gesture).await?;
    let (asked, key, at) = (request(1, EMAIL, MESSAGE)?, key(1)?, now()?);
    let arriving = tokio::spawn(async move { create(&pool, &asked, &key, at).await.map_err(|e| e.to_string()) });
    let waiting = "SELECT count(*) FROM pg_stat_activity
                   WHERE datname = current_database() AND cardinality(pg_blocking_pids(pid)) > 0";
    while !arriving.is_finished() && sqlx::query_scalar::<_, i64>(waiting).fetch_one(&admin).await? == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    gesture.commit().await?;
    assert_eq!(given(&admin, created(arriving.await??)?).await?, (b.clone(), None));
    Ok(())
}

/// F-BOT-4, BOT §9 : la version et le dernier bloc suivent la demande si la version est en ligne, ou remplacée depuis moins de
/// 24 h ; l'agent y lit les boutons choisis, sauf si la version a été caviardée. Le parcours ne change pas une relance.
#[tokio::test]
async fn ac_p5_t4_trail_kept_with_the_request() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let fr = Locale::parse("fr")?;
    let mark = testkit::bot::raw_running(&admin).await?;
    let from = |code: &str| format!("{mark}.{code}");
    let kept = async |n: u8, from: String| {
        let sent = asked(n, EMAIL, MESSAGE, None, Some(from))?;
        let proof = asked(n, EMAIL, MESSAGE, None, None)?;
        let id = created(create(&pool, &sent, &key(n)?, now()?).await?)?;
        assert_eq!(create(&pool, &proof, &key(n)?, now()?).await?, Creation::Replayed { conversation: id });
        let row: (Option<i64>, Option<String>) =
            sqlx::query_as("SELECT bot_version, bot_from FROM conversations WHERE id = $1::uuid")
                .bind(id.to_string())
                .fetch_one(&admin)
                .await?;
        Ok::<_, Box<dyn std::error::Error>>(row.0.zip(row.1))
    };
    let known = Some((1, "1.4.0.b".to_owned()));
    assert_eq!(kept(1, from("1.4.0.b")).await?, known);
    assert_eq!(kept(2, from("1.9.0.w")).await?, None, "bloc inconnu");
    let mut conn = pool.acquire().await?;
    let journey = bot_trail::read(&mut conn, 1, "1.4.0.b", &["1".to_owned()]).await?.ok_or("illisible")?;
    let shown: Vec<&str> = journey.labels.iter().flatten().filter_map(|l| l.get(&fr)).map(Label::as_str).collect();
    assert_eq!((shown, journey.origin.code()), (vec!["Autre"], "1.4.0.b".to_owned()));
    assert_eq!(journey.last_read.map(|block| block.get()), Some(2), "le bloc Équipe ne dit rien (P5-T5d)");
    assert_eq!(bot_trail::read(&mut conn, 1, "1.9.0.w", &["w".to_owned()]).await?, None);

    // Une version suivante, à l'instant donné ; l'ancienne reste acceptée 24 h, bornes comprises dans un seul sens.
    replace_version(&admin, 0).await?;
    let day = i64::try_from(limits::BOT_TRAIL_KEPT.as_micros())?;
    for (n, ago, expected) in [(3, day - 1, known.clone()), (4, day, None)] {
        sqlx::query("UPDATE bot_versions SET created_at = 'epoch'::timestamptz + $1 * interval '1 microsecond' WHERE number = 2")
            .bind(now()?.as_unix_micros() - ago)
            .execute(&admin)
            .await?;
        assert_eq!(kept(n, from("1.4.0.b")).await?, expected, "{ago}");
    }
    sqlx::query("UPDATE bot_versions SET created_at = to_timestamp(4000000000) WHERE number = 2")
        .execute(&admin)
        .await?;
    sqlx::query("UPDATE bot_live SET state = 'stopped'").execute(&admin).await?;
    assert_eq!(kept(5, from("1.4.0.b")).await?, None, "bot arrêté");
    sqlx::query("UPDATE bot_live SET state = 'running'").execute(&admin).await?;
    sqlx::query("UPDATE bot_versions SET texts = '', plan = '', note = '', redacted_at = now() WHERE number = 1")
        .execute(&admin)
        .await?;
    assert_eq!(kept(6, from("1.4.0.b")).await?, None, "caviardée");
    assert_eq!(bot_trail::read(&mut conn, 1, "1.4.0.b", &["1".to_owned()]).await?, None, "caviardée depuis");
    Ok(())
}

/// P1-T22w : les sorties prises sont gardées avec la demande quand elles expliquent l'arrivée au formulaire ; l'agent lit le chemin
/// suivi, pas le plus court. Sinon rien n'est gardé, et le chemin est inconnu.
#[tokio::test]
async fn ac_p1_t22_followed_path_kept_not_the_shortest() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let fr = Locale::parse("fr")?;
    let mark = testkit::bot::raw_running(&admin).await?;
    let mut conn = pool.acquire().await?;
    let long = vec!["Mon <compte>", "Fermer"];
    for (n, code, path, kept, labels, read) in [
        (1, "1.4.0.b", "0.1", vec!["0", "1"], Some(long), Some(3)),
        (2, "1.4.0.b", "1", vec!["1"], Some(vec!["Autre"]), Some(2)),
        (3, "1.3.0.d", "0.d", vec!["0", "d"], Some(vec!["Mon <compte>"]), Some(3)),
        (4, "1.4.0.b", "0", vec![], None, None),
        (5, "1.3.0.d", "<b>", vec![], None, Some(3)),
    ] {
        let id = created(create(&pool, &told(n, Some(format!("{mark}.{code}")), path, &[])?, &key(n)?, now()?).await?)?;
        let row: (i64, String, Vec<String>) =
            sqlx::query_as("SELECT bot_version, bot_from, bot_path FROM conversations WHERE id = $1::uuid")
                .bind(id.to_string())
                .fetch_one(&admin)
                .await?;
        assert_eq!(row, (1, code.to_owned(), kept.into_iter().map(str::to_owned).collect()), "{path}");
        let journey = bot_trail::read(&mut conn, row.0, &row.1, &row.2).await?.ok_or("illisible")?;
        let shown = journey
            .labels
            .as_ref()
            .map(|labels| labels.iter().filter_map(|label| label.get(&fr)).map(Label::as_str).collect::<Vec<_>>());
        assert_eq!((shown, journey.last_read.map(|block| block.get())), (labels, read), "{path}");
    }
    // Bot arrêté pendant la visite : rien du chemin n'est gardé.
    sqlx::query("UPDATE bot_live SET state = 'stopped'").execute(&admin).await?;
    let id = created(create(&pool, &told(6, Some(format!("{mark}.1.4.0.b")), "0.1", &[])?, &key(6)?, now()?).await?)?;
    let row: (Option<i64>, Vec<String>) =
        sqlx::query_as("SELECT bot_version, bot_path FROM conversations WHERE id = $1::uuid")
            .bind(id.to_string())
            .fetch_one(&admin)
            .await?;
    assert_eq!(row, (None, vec![]));
    Ok(())
}

/// Demande `n`, avec ce que la page du bot y joint.
fn told(n: u8, from: Option<String>, path: &str, answers: &[(u32, &str)]) -> TestResult<AdmittedRequest> {
    Ok(submission(n, from, path, answers)?.admit(&DisposableDomains::default(), &Easy)?)
}

fn submission(n: u8, from: Option<String>, path: &str, answers: &[(u32, &str)]) -> TestResult<Submission> {
    Ok(Submission {
        email: EMAIL.to_owned(),
        message: MESSAGE.to_owned(),
        locale: Some("fr".to_owned()),
        product: None,
        from,
        joined: Joined::parse(Some(path), answers.iter().map(|(id, value)| Some((*id, (*value).to_owned())))),
        trap: String::new(),
        challenge: issue([n; 16], Difficulty::default(), now()?, &Easy)?,
        solution: "0".to_owned(),
    })
}

/// Une réponse relue : son intitulé en français, sa valeur, vérifiée ou non.
type Shown = (Option<String>, String, bool);

/// Ce que l'agent lira : les réponses, et si une a été perdue.
async fn shown(pool: &PgPool, id: ConversationId) -> TestResult<(Vec<Shown>, bool)> {
    let fr = Locale::parse("fr")?;
    let mut conn = pool.acquire().await?;
    let answers = bot_trail::answers(&mut conn, &id.to_string()).await?;
    let title = |titles: Vec<(Locale, String)>| titles.into_iter().find(|(l, _)| *l == fr).map(|(_, title)| title);
    let answers = answers.into_iter().map(|a| (title(a.titles), a.value, a.verified)).collect();
    let lost = sqlx::query_scalar("SELECT bot_answers_lost FROM conversations WHERE id = $1::uuid");
    Ok((answers, lost.bind(id.to_string()).fetch_one(&mut *conn).await?))
}

/// F-BOT-14, AC-BOT-21 : les réponses du chemin suivi sont gardées avec leur question ; une réponse forgée est écartée, la
/// demande est créée, et l'agent le sait.
#[tokio::test]
async fn ac_p5_t15_forged_answer_dropped_request_kept() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let mark = testkit::bot::raw_asking(&admin).await?;
    let from = || Some(format!("{mark}.1.4.0.b"));
    let sent = async |n: u8, request: AdmittedRequest| {
        shown(&pool, created(create(&pool, &request, &key(n)?, now()?).await?)?).await
    };
    let name = (Some("Votre <prénom> ?".to_owned()), "Amina <b>".to_owned(), true);
    let day = |title: &str| (Some(title.to_owned()), "2026-12-01".to_owned(), true);
    let both = [(2, "Amina <b>"), (3, "2026-12-01")];
    assert_eq!(
        sent(1, told(1, from(), "r.r", &both)?).await?,
        (vec![name.clone(), day("Depuis quel jour, Amina <b> ?")], false)
    );
    assert_eq!(sent(2, told(2, from(), "p.r", &both[1..])?).await?, (vec![day("Depuis quel jour, ami ?")], false));
    // Question passée, inconnue, forme fausse, suite forgée.
    assert_eq!(sent(3, told(3, from(), "p.r", &both)?).await?, (vec![day("Depuis quel jour, ami ?")], true));
    assert_eq!(sent(4, told(4, from(), "r.r", &[(2, "Amina <b>"), (4, "x")])?).await?, (vec![name.clone()], true));
    assert_eq!(sent(5, told(5, from(), "r.r", &[(2, "Amina <b>"), (3, "hier")])?).await?, (vec![name], true));
    assert_eq!(sent(6, told(6, from(), "r.r.r", &both)?).await?, (vec![], true));
    let forged = Some(format!("{mark}.1.99.0.b"));
    assert_eq!(sent(7, told(7, forged, "r.r", &both)?).await?, (vec![], true));
    // Rien de joint : rien à dire.
    assert_eq!(sent(8, told(8, from(), "p.r", &[])?).await?, (vec![], false));
    let followed: Vec<Option<i64>> =
        sqlx::query_scalar("SELECT bot_version FROM conversations ORDER BY number").fetch_all(&admin).await?;
    assert_eq!(followed, [Some(1), Some(1), Some(1), Some(1), Some(1), Some(1), None, Some(1)]);
    Ok(())
}

/// P2-T56e : la page d'une demande lit le parcours et les réponses ensemble, comme `read` et `answers` les lisent chacun. Une
/// version autre que celle du parcours ne prête pas ses intitulés.
#[tokio::test]
async fn ac_p2_t56_trail_and_answers_read_together() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let mark = testkit::bot::raw_asking(&admin).await?;
    let (from, both) = (format!("{mark}.1.4.0.b"), [(2, "Amina"), (3, "2026-12-01")]);
    let id = created(create(&pool, &told(1, Some(from), "r.r", &both)?, &key(1)?, now()?).await?)?.to_string();
    let path = ["r".to_owned(), "r".to_owned()];
    let bot = Some((1, "1.4.0.b", &path[..]));
    let mut conn = pool.acquire().await?;
    let journey = bot_trail::read(&mut conn, 1, "1.4.0.b", &path).await?;
    let answers = bot_trail::answers(&mut conn, &id).await?;
    assert!(journey.is_some() && answers.len() == 2 && answers.iter().all(|answer| !answer.titles.is_empty()));
    let same = bot_trail::of_request(&mut conn, &id, bot).await?;
    assert!(same.0 == journey && same.1 == answers, "{:?}", same.0);
    let (none, alone) = bot_trail::of_request(&mut conn, &id, None).await?;
    assert!(none.is_none() && alone == answers, "sans parcours, les réponses gardent leur version");
    let untitled = |answers: &[bot_trail::GivenAnswer]| {
        answers.iter().map(|answer| answer.value.as_str()).eq(["Amina", "2026-12-01"])
            && answers.iter().all(|answer| answer.titles.is_empty())
    };
    replace_version(&admin, 0).await?;
    sqlx::query("UPDATE bot_answers SET version = 2").execute(&admin).await?;
    let (other, answers) = bot_trail::of_request(&mut conn, &id, bot).await?;
    assert!(other == journey && untitled(&answers), "{other:?}");
    sqlx::query("UPDATE bot_answers SET version = NULL, verified = false").execute(&admin).await?;
    let (none, answers) = bot_trail::of_request(&mut conn, &id, None).await?;
    assert!(none.is_none() && untitled(&answers));
    sqlx::query("DELETE FROM bot_answers").execute(&admin).await?;
    let (alone, answers) = bot_trail::of_request(&mut conn, &id, bot).await?;
    assert!(alone == journey && answers.is_empty(), "{alone:?}");
    Ok(())
}

/// Bot arrêté, version remplacée depuis plus d'un jour, caviardée ou inconnue pendant la visite : les réponses arrivent quand
/// même, comme texte non vérifié.
#[tokio::test]
async fn ac_p5_t15_answers_kept_when_bot_stops() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let mark = testkit::bot::raw_asking(&admin).await?;
    let sent = async |n: u8, from: Option<String>| {
        let request = told(n, from, "r.r", &[(2, "Amina"), (3, "hier")])?;
        shown(&pool, created(create(&pool, &request, &key(n)?, now()?).await?)?).await
    };
    let from = || Some(format!("{mark}.1.4.0.b"));
    let kept = |first: Option<&str>, second: Option<&str>| {
        let one = |title: Option<&str>, value: &str| (title.map(str::to_owned), value.to_owned(), false);
        (vec![one(first, "Amina"), one(second, "hier")], false)
    };
    sqlx::query("UPDATE bot_live SET state = 'stopped'").execute(&admin).await?;
    let titled = kept(Some("Votre <prénom> ?"), Some("Depuis quel jour, Amina ?"));
    assert_eq!(sent(1, from()).await?, titled, "bot arrêté");
    sqlx::query("UPDATE bot_live SET state = 'running'").execute(&admin).await?;
    assert_eq!(sent(2, None).await?, kept(None, None), "aucune version dite");
    // Remplacée depuis un jour, puis à l'instant.
    replace_version(&admin, now()?.as_unix_micros() - i64::try_from(limits::BOT_TRAIL_KEPT.as_micros())?).await?;
    assert_eq!(sent(7, from()).await?, titled, "version périmée");
    sqlx::query("UPDATE bot_versions SET created_at = to_timestamp(4000000000) WHERE number = 2")
        .execute(&admin)
        .await?;
    assert_eq!(sent(3, Some("0123456789abcdef.1.4.0.b".to_owned())).await?, kept(None, None), "version inconnue");
    // Illisible : même issue, jamais un refus.
    let texts: String = sqlx::query_scalar("SELECT texts FROM bot_versions WHERE number = 1").fetch_one(&admin).await?;
    sqlx::query("UPDATE bot_versions SET texts = '{}'").execute(&admin).await?;
    assert_eq!(sent(4, from()).await?, kept(None, None), "version illisible");
    sqlx::query("UPDATE bot_versions SET texts = $1").bind(texts).execute(&admin).await?;
    // Caviardée depuis : la valeur reste, l'intitulé disparaît, pour les réponses d'avant aussi.
    let before = created(create(&pool, &told(5, from(), "r.r", &[(2, "Amina")])?, &key(5)?, now()?).await?)?;
    sqlx::query("UPDATE bot_versions SET texts = '', plan = '', note = '', redacted_at = now()")
        .execute(&admin)
        .await?;
    assert_eq!(sent(6, from()).await?, kept(None, None), "caviardée");
    assert_eq!(shown(&pool, before).await?, (vec![(None, "Amina".to_owned(), true)], false));
    let followed: i64 =
        sqlx::query_scalar("SELECT count(*) FROM bot_answers WHERE version = 1").fetch_one(&admin).await?;
    assert_eq!(followed, 9, "la version connue reste dite, même hors service");
    Ok(())
}

/// Les réponses comptent dans ce qui reconnaît un renvoi ; les sorties prises, non.
#[tokio::test]
async fn ac_p5_t15_answers_tell_a_resend() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    testkit::bot::raw_asking(&admin).await?;
    let once = created(create(&pool, &told(1, None, "r.r", &[(2, "Amina")])?, &key(1)?, now()?).await?)?;
    let again = async |path: &str, answers: &[(u32, &str)]| {
        Ok::<_, Box<dyn std::error::Error>>(create(&pool, &told(1, None, path, answers)?, &key(1)?, now()?).await?)
    };
    assert_eq!(again("p.r", &[(2, "Amina")]).await?, Creation::Replayed { conversation: once });
    for other in [&[(2, "Karim")][..], &[(3, "Amina")], &[(2, "Amina"), (3, "x")], &[]] {
        assert_eq!(again("r.r", other).await?, Creation::KeyReused, "{other:?}");
    }
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM bot_answers").fetch_one(&admin).await?;
    assert_eq!(count, 1);
    Ok(())
}

/// Classement d'une demande : étiquettes, priorité, produit, et l'auteur de chaque événement de classement.
type Filing = (Vec<String>, String, Option<String>, Vec<String>);

async fn filing(pool: &PgPool, id: ConversationId) -> TestResult<Filing> {
    Ok(sqlx::query_as(
        "SELECT array(SELECT tag_id::text FROM conversation_tags WHERE conversation_id = c.id), priority::text, product,
                array(SELECT type || ' ' || actor_kind FROM conversation_events WHERE conversation_id = c.id
                        AND type IN ('Tagged', 'PriorityChanged') ORDER BY id)
         FROM conversations c WHERE id = $1::uuid",
    )
    .bind(id.to_string())
    .fetch_one(pool)
    .await?)
}

/// P2-T23 (F-CONV-3) : une règle fixe la priorité d'une demande du formulaire, d'après le produit de la personne ou du bot ; la
/// priorité dite par le bot l'emporte, même quand c'est la normale.
#[tokio::test]
async fn ac_p2_t23_form_request_ranked_by_product() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let mark = testkit::bot::raw_filing(&admin).await?;
    sqlx::query(
        "INSERT INTO routing_rules (name, position, product_id, priority)
         SELECT slug, position, id, CASE slug WHEN 'tableau' THEN 'urgent' ELSE 'low' END::conv_priority
         FROM catalogue_items WHERE kind = 'product' AND slug IN ('tableau', 'horloge')",
    )
    .execute(&admin)
    .await?;
    let sent = async |n: u8, request: AdmittedRequest| -> TestResult<String> {
        Ok(filing(&admin, created(create(&pool, &request, &key(n)?, now()?).await?)?).await?.1)
    };
    let chose = |n, product: &str| {
        let mut sent = submission(n, None, "", &[])?;
        sent.product = Some(product.to_owned());
        Ok::<_, Box<dyn std::error::Error>>(sent.admit(&DisposableDomains::default(), &Easy)?)
    };
    assert_eq!(sent(1, chose(1, "tableau")?).await?, "urgent");
    assert_eq!(sent(2, chose(2, "horloge")?).await?, "low");
    assert_eq!(sent(3, chose(3, "inconnu")?).await?, "normal");
    // Le bot dit « haute » dans ce parcours, et « normale » dans celui qui s'ouvre sur le formulaire.
    sqlx::query("UPDATE routing_rules SET priority = 'urgent', product_id = NULL").execute(&admin).await?;
    assert_eq!(sent(4, told(4, Some(format!("{mark}.1.8.0.b")), "0", &[])?).await?, "high");
    let mut direct = submission(5, Some(format!("{mark}.2.15.0.b")), "", &[])?;
    direct.joined = Joined::parse(None, []);
    assert_eq!(sent(5, direct.admit(&DisposableDomains::default(), &Easy)?).await?, "normal");
    assert_eq!(sent(6, chose(6, "inconnu")?).await?, "urgent", "sans le bot, la règle");
    Ok(())
}

/// P5-T15e : le chemin rejoué classe la demande ; un chemin forgé, un bot arrêté ou une étiquette archivée n'empêchent rien.
#[tokio::test]
async fn ac_p5_t15_followed_path_files_the_request() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let mark = testkit::bot::raw_filing(&admin).await?;
    let from = || Some(format!("{mark}.1.8.0.b"));
    let sent = async |n: u8, request: AdmittedRequest| {
        filing(&admin, created(create(&pool, &request, &key(n)?, now()?).await?)?).await
    };
    let tag = vec![testkit::bot::FILED_TAG.to_owned()];
    let (high, normal, clock) = ("high".to_owned(), "normal".to_owned(), Some("horloge".to_owned()));
    let both = vec!["Tagged system".to_owned(), "PriorityChanged system".to_owned()];
    let nothing = (vec![], normal, None, vec![]);
    let all = (tag, high.clone(), clock.clone(), both.clone());
    assert_eq!(&sent(1, told(1, from(), "0", &[])?).await?, &all);
    assert_eq!(sent(2, told(2, from(), "1", &[])?).await?, nothing, "autre branche");
    assert_eq!(sent(3, told(3, from(), "0.0", &[])?).await?, nothing, "suite forgée");
    // Le produit choisi par la personne passe avant ; inconnu du catalogue, il laisse la place à celui du bot.
    let chose = |n, product: &str| {
        let mut sent = submission(n, from(), "0", &[])?;
        sent.product = Some(product.to_owned());
        Ok::<_, Box<dyn std::error::Error>>(sent.admit(&DisposableDomains::default(), &Easy)?)
    };
    assert_eq!(sent(4, chose(4, "tableau")?).await?.2.as_deref(), Some("tableau"));
    assert_eq!(sent(5, chose(5, "inconnu")?).await?.2, clock);
    // Un parcours qui s'ouvre sur le formulaire classe sans qu'aucun bouton soit touché ; la priorité y est déjà normale.
    let mut direct = submission(8, Some(format!("{mark}.2.15.0.b")), "", &[])?;
    direct.joined = Joined::parse(None, []);
    let direct = direct.admit(&DisposableDomains::default(), &Easy)?;
    assert_eq!(sent(8, direct).await?, (all.0, "normal".to_owned(), clock.clone(), both[..1].to_vec()), "sans bouton");
    // Fusionnée depuis, l'étiquette laisse la place à celle qui la remplace ; celle-ci archivée à son tour, rien.
    let kept = "0193b5f0-0000-7000-8000-0000000000c2";
    sqlx::query("INSERT INTO tags (id, slug, label, color) VALUES ($1::uuid, 'pannes', '{\"fr\":\"P\",\"ar\":\"P\",\"en\":\"P\"}', '#112233')")
        .bind(kept)
        .execute(&admin)
        .await?;
    sqlx::query("UPDATE tags SET archived_at = now(), merged_into = $1::uuid WHERE slug = 'panne'")
        .bind(kept)
        .execute(&admin)
        .await?;
    assert_eq!(
        sent(9, told(9, from(), "0", &[])?).await?,
        (vec![kept.to_owned()], high.clone(), clock, both.clone()),
        "fusionnée"
    );
    sqlx::query("UPDATE tags SET archived_at = now()").execute(&admin).await?;
    sqlx::query("UPDATE catalogue_items SET retired = true").execute(&admin).await?;
    let priority = (vec![], high, None, both[1..].to_vec());
    assert_eq!(sent(6, told(6, from(), "0", &[])?).await?, priority, "étiquette archivée, produit retiré");
    sqlx::query("UPDATE bot_live SET state = 'stopped'").execute(&admin).await?;
    assert_eq!(sent(7, told(7, from(), "0", &[])?).await?, nothing, "bot arrêté");
    Ok(())
}

/// La répartition voit l'étiquette que le bot vient de poser (F-COLLAB-6).
#[tokio::test]
async fn ac_p5_t15_bot_tag_drives_the_routing_rule() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let mark = testkit::bot::raw_filing(&admin).await?;
    let agents = present_agents(&admin, &["amina", "bilal"]).await?;
    let [first, second] = agents.as_slice() else { return Err("deux agents".into()) };
    let tagged = rule(&admin, 1, None, &[("agent", first, 100)]).await?;
    sqlx::query("UPDATE routing_rules SET tag_id = $1::uuid").bind(testkit::bot::FILED_TAG).execute(&admin).await?;
    let rest = rule(&admin, 2, None, &[("agent", second, 100)]).await?;
    for (n, path, to) in [(1, "0", (first, &tagged)), (2, "1", (second, &rest)), (3, "0", (first, &tagged))] {
        let request = told(n, Some(format!("{mark}.1.8.0.b")), path, &[])?;
        let id = created(create(&pool, &request, &key(n)?, now()?).await?)?;
        assert_eq!(given(&admin, id).await?, (to.0.clone(), Some(to.1.clone())), "{path}");
    }
    Ok(())
}

/// Met en service une version 2, copie de la première, créée à l'instant donné (microsecondes).
async fn replace_version(admin: &PgPool, at: i64) -> TestResult {
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'a@example.org', 'A', 'admin')")
        .bind(ADMIN)
        .execute(admin)
        .await?;
    sqlx::query(
        "INSERT INTO bot_versions (number, origin, languages, texts, content_digest, record_digest, author_id, created_at)
         SELECT 2, 'publish', languages, texts, content_digest, sha256('deux'), $1::uuid, 'epoch'::timestamptz + $2 * interval '1 microsecond' FROM bot_versions",
    )
    .bind(ADMIN)
    .bind(at)
    .execute(admin)
    .await?;
    sqlx::query("UPDATE bot_live SET version = 2").execute(admin).await?;
    Ok(())
}
