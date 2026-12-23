//! P2-T8b (lot 1) : tâche `effacement`. Liste hors base des contacts effacés, rejeu après une restauration de la base,
//! suppression des contenus du stockage (bruts, pièces jointes, copies, fichiers joints). Données inventées, vrai
//! stockage disque, bases jetables.

mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use domain::authz::can_erase_person;
use domain::ports::{BlobError, BlobStore, RawSha256};
use domain::{AgentId, ContactId, Role, Timestamp, limits};
use jobs::erasure::{ErasureList, LIST_FILE, Pass, pass};
use sqlx::PgPool;
use store::blobs::FsBlobStore;
use store::erasure::ErasureReauth;
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};
use testkit::erasure::{ADMIN, ADMIN_SESSION, ERASE_TOKEN, NADIA, personal_data_left, seed, store_files};

type Error = Box<dyn std::error::Error>;
type TestResult = Result<(), Error>;

const NOW: i64 = 1_796_205_600_000_000;

fn dir(test: &str) -> Result<PathBuf, Error> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("erasure").join(test);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(dir)
}

/// Le jeu de données en base et ses fichiers dans le stockage.
async fn seeded(dir: &Path) -> Result<(PgPool, testkit::db::TestDb, FsBlobStore), Error> {
    let (pool, db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let blobs = FsBlobStore::open(dir)?;
    store_files(dir)?;
    Ok((pool, db, blobs))
}

async fn erase_by_admin(pool: &PgPool) -> TestResult {
    let principal = testkit::active_principal(AgentId::parse(ADMIN)?, Role::Admin)?;
    testkit::erasure::reauthenticate_admin(pool, NOW).await?;
    let (session, token) =
        (SessionHash::of_token(&ADMIN_SESSION), ReauthTokenHash::of(&ERASE_TOKEN, ReauthPurpose::ErasePerson));
    let reauth = Some(ErasureReauth { session: &session, token: &token });
    let mut conn = pool.acquire().await?;
    store::erasure::erase(&mut conn, &can_erase_person(&principal)?, reauth, ContactId::parse(NADIA)?, now()?).await?;
    Ok(())
}

fn now() -> Result<Timestamp, Error> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

fn present(dir: &Path, sha: &str) -> bool {
    let hex = sha.repeat(32);
    dir.join("sha256")
        .join(hex.get(..2).unwrap_or_default())
        .join(hex.get(2..4).unwrap_or_default())
        .join(&hex)
        .exists()
}

/// Ligne « Blobs `.eml` bruts » (et contenus des pièces jointes) : supprimés s'ils ne servent plus. Le contenu partagé
/// avec Karim et le brut de Karim restent. INV-7 sur le stockage : plus aucun fichier de Nadia.
#[tokio::test]
async fn ac_p2_t8b_erasure_raw_blobs() -> TestResult {
    let dir = dir("raw_blobs")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    erase_by_admin(&pool).await?;
    let list = ErasureList::in_dir(&dir);
    assert_eq!(pass(&pool, &blobs, &list, now()?).await?, Pass { listed: 1, replayed: 0, busy: 0, cleaned: 6 });
    for (sha, kept) in
        [("01", false), ("02", false), ("a1", false), ("a2", false), ("f1", false), ("a3", true), ("04", true)]
    {
        assert_eq!(present(&dir, sha), kept, "contenu {sha}");
    }
    assert_eq!(personal_data_left(&pool, Some(&dir), "nadia").await?, Vec::<String>::new());
    let karim = personal_data_left(&pool, Some(&dir), "karim").await?;
    assert!(karim.iter().any(|found| found.starts_with("sha256/")), "les fichiers de Karim restent");
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM erasure_blobs").fetch_one(&pool).await?;
    assert_eq!(queued, 0);
    // Rien de plus au passage suivant.
    assert_eq!(pass(&pool, &blobs, &list, now()?).await?, Pass::default());
    Ok(())
}

/// La liste hors base : l'identifiant seul, une fois, dans un fichier 0600.
#[tokio::test]
async fn ac_p2_t8b_erasure_list_kept_outside_database() -> TestResult {
    let dir = dir("list")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    erase_by_admin(&pool).await?;
    let list = ErasureList::in_dir(&dir);
    pass(&pool, &blobs, &list, now()?).await?;
    pass(&pool, &blobs, &list, now()?).await?;
    let path = dir.join(LIST_FILE);
    assert_eq!(std::fs::read_to_string(&path)?, format!("{NADIA}\n"));
    let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&path)?.permissions());
    assert_eq!(mode & 0o777, 0o600);
    let listed: i64 = sqlx::query_scalar("SELECT count(*) FROM contact_erasures WHERE listed_at IS NOT NULL")
        .fetch_one(&pool)
        .await?;
    assert_eq!(listed, 1);
    Ok(())
}

/// Une base restaurée d'avant l'effacement (ici, une base neuve avec les mêmes données) et son stockage remis en
/// place : la liste, hors de la base, fait effacer Nadia de nouveau, avec sa ligne d'audit, et ses fichiers repartent.
#[tokio::test]
async fn ac_p2_t8b_erasure_replayed_after_restore() -> TestResult {
    let dir = dir("replay")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    erase_by_admin(&pool).await?;
    let list = ErasureList::in_dir(&dir);
    pass(&pool, &blobs, &list, now()?).await?;
    drop(pool);

    let (restored, _restored_db) = testkit::db::fresh().await?;
    seed(&restored).await?;
    store_files(&dir)?;
    assert!(!personal_data_left(&restored, Some(&dir), "nadia").await?.is_empty(), "la restauration la ramène");
    let done = pass(&restored, &blobs, &list, now()?).await?;
    assert_eq!((done.replayed, done.cleaned), (1, 6));
    assert_eq!(personal_data_left(&restored, Some(&dir), "nadia").await?, Vec::<String>::new());
    let audit: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws('|', actor_kind, action, target, details::text) FROM audit.audit_log ORDER BY seq",
    )
    .fetch_all(&restored)
    .await?;
    assert_eq!(audit, [format!("system|contact.erasure.replayed|contact:{NADIA}|{{}}")]);
    // L'identifiant déjà dans la liste n'y est pas recopié, et rien n'est rejoué deux fois.
    assert_eq!(pass(&restored, &blobs, &list, now()?).await?, Pass::default());
    assert_eq!(std::fs::read_to_string(dir.join(LIST_FILE))?, format!("{NADIA}\n"));
    Ok(())
}

/// Une ligne illisible est ignorée (alerte), les autres sont rejouées ; une liste trop grande n'est pas lue.
#[tokio::test]
async fn ac_p2_t8b_erasure_list_unreadable_lines_skipped() -> TestResult {
    let dir = dir("unreadable")?;
    let list = ErasureList::in_dir(&dir);
    std::fs::write(dir.join(LIST_FILE), format!("pas-un-identifiant\n{NADIA}\n"))?;
    let (ids, unreadable) = list.read()?;
    assert_eq!((ids, unreadable), (vec![ContactId::parse(NADIA)?], 1));
    // Pile à la borne : lue (lignes vides ignorées) ; un octet de plus : refusée.
    std::fs::write(dir.join(LIST_FILE), "\n".repeat(limits::ERASURE_LIST_MAX_BYTES))?;
    assert_eq!(list.read()?, (Vec::new(), 0));
    std::fs::write(dir.join(LIST_FILE), "x".repeat(limits::ERASURE_LIST_MAX_BYTES + 1))?;
    assert!(matches!(list.read(), Err(jobs::erasure::ListError::TooLarge)));
    Ok(())
}

/// Pas encore de liste : vide. Une liste qu'on ne peut pas ouvrir pour une autre raison : erreur, jamais « vide ».
#[test]
fn ac_p2_t8b_erasure_list_missing_or_unopenable() -> TestResult {
    let dir = dir("missing")?;
    assert_eq!(ErasureList::in_dir(&dir).read()?, (Vec::new(), 0));
    let not_a_dir = dir.join("fichier");
    std::fs::write(&not_a_dir, "")?;
    assert!(matches!(ErasureList::in_dir(&not_a_dir).read(), Err(jobs::erasure::ListError::Io)));
    Ok(())
}

/// Laisse passer `n` passages, puis arrête.
struct Passes(u32);

impl jobs::reception::Pause for Passes {
    fn pause(&mut self, _: Duration) -> impl std::future::Future<Output = bool> + Send {
        self.0 = self.0.saturating_sub(1);
        std::future::ready(self.0 > 0)
    }
}

/// Un contact à rejouer refusé (réponse en file) est sauté ; refusé `ERASURE_BUSY_ALERT_PASSES` passages de suite, il
/// lève une alerte, une seule fois par série. Sans refus, jamais d'alerte.
#[tokio::test]
async fn ac_p2_t8b_erasure_replay_busy_alerts() -> TestResult {
    let dir = dir("busy")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    let list = ErasureList::in_dir(&dir);
    let clock = testkit::FakeClock::new(now()?);
    let alert = "effacement à rejouer bloqué : réponse en file ou email en cours";
    let (capture, _guard) = support::Capture::install();
    jobs::erasure::run(&pool, &blobs, &list, &clock, &mut Passes(limits::ERASURE_BUSY_ALERT_PASSES)).await;
    assert!(capture.messages(alert).is_empty(), "rien à rejouer");
    std::fs::write(dir.join(LIST_FILE), format!("{NADIA}\n"))?;
    sqlx::raw_sql(
        "INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery) VALUES
           ('0190a8f0-0000-7000-8000-0000000002f9', '0190a8f0-0000-7000-8000-0000000000d1', 'public_reply',
            '0190a8f0-0000-7000-8000-0000000000a1', 'En file', 'queued');
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient) VALUES ('send_email', 'send_email:f9',
           '{}', '0190a8f0-0000-7000-8000-0000000002f9', 'nadia-perso@example.net')",
    )
    .execute(&pool)
    .await?;
    let busy = pass(&pool, &blobs, &list, now()?).await?;
    assert_eq!(busy, Pass { listed: 0, replayed: 0, busy: 1, cleaned: 0 });
    jobs::erasure::run(&pool, &blobs, &list, &clock, &mut Passes(limits::ERASURE_BUSY_ALERT_PASSES - 1)).await;
    assert!(capture.messages(alert).is_empty(), "pas encore");
    jobs::erasure::run(&pool, &blobs, &list, &clock, &mut Passes(limits::ERASURE_BUSY_ALERT_PASSES)).await;
    assert_eq!(capture.messages(alert).len(), 1);
    Ok(())
}

struct StopAtFirst(Vec<Duration>);

impl jobs::reception::Pause for StopAtFirst {
    fn pause(&mut self, delay: Duration) -> impl std::future::Future<Output = bool> + Send {
        self.0.push(delay);
        std::future::ready(false)
    }
}

/// La boucle : un passage, sa ligne « passage » (identifiant copié et six contenus vérifiés), puis la pause annoncée.
#[tokio::test]
async fn ac_p2_t8b_erasure_pass_writes_its_line() -> TestResult {
    let dir = dir("run")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    erase_by_admin(&pool).await?;
    let clock = testkit::FakeClock::new(now()?);
    let (capture, _guard) = support::Capture::install();
    let mut pause = StopAtFirst(Vec::new());
    jobs::erasure::run(&pool, &blobs, &ErasureList::in_dir(&dir), &clock, &mut pause).await;
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 7, "effacement")]);
    assert_eq!(pause.0, [limits::ERASURE_POLL_INTERVAL]);
    Ok(())
}

/// Une ligne illisible de la liste se signale par une erreur au journal, à chaque passage ; une liste saine, jamais.
#[tokio::test]
async fn ac_p2_t8b_erasure_unreadable_list_line_alerts() -> TestResult {
    let dir = dir("alert")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    let list = ErasureList::in_dir(&dir);
    let alert = "liste des effacements : lignes illisibles ignorées";
    let (capture, _guard) = support::Capture::install();
    std::fs::write(dir.join(LIST_FILE), format!("{NADIA}\n"))?;
    pass(&pool, &blobs, &list, now()?).await?;
    assert!(capture.messages(alert).is_empty());
    std::fs::write(dir.join(LIST_FILE), "pas-un-identifiant\n")?;
    pass(&pool, &blobs, &list, now()?).await?;
    assert_eq!(capture.messages(alert).len(), 1);
    Ok(())
}

/// Stockage qui refuse toute suppression.
#[derive(Clone)]
struct Stubborn;

impl BlobStore for Stubborn {
    fn put(&self, _: &[u8]) -> Result<RawSha256, BlobError> {
        Err(BlobError::Unavailable)
    }
    fn get(&self, _: RawSha256) -> Result<Option<Vec<u8>>, BlobError> {
        Ok(None)
    }
    fn delete(&self, _: RawSha256) -> Result<(), BlobError> {
        Err(BlobError::Unavailable)
    }
}

/// Un fichier qui résiste n'arrête pas le passage : chacun reste à supprimer, les autres sont tentés.
#[tokio::test]
async fn ac_p2_t8b_erasure_stubborn_file_kept_for_next_pass() -> TestResult {
    let dir = dir("stubborn")?;
    let (pool, _db, _blobs) = seeded(&dir).await?;
    erase_by_admin(&pool).await?;
    let done = pass(&pool, &Stubborn, &ErasureList::in_dir(&dir), now()?).await?;
    // Seul le contenu partagé avec Karim n'a rien à supprimer.
    assert_eq!(done, Pass { listed: 1, replayed: 0, busy: 0, cleaned: 1 });
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM erasure_blobs").fetch_one(&pool).await?;
    assert_eq!(queued, 5);
    Ok(())
}

/// Un contact à rejouer en échec durable (ici, une base qui refuse sa fiche) est sauté avec une alerte : les suivants
/// sont rejoués et les contenus nettoyés (seconde relecture de sécurité de la PR 299).
#[tokio::test]
async fn ac_p2_t8b_erasure_failed_replay_skipped() -> TestResult {
    let dir = dir("failed_replay")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    let third = "0190a8f0-0000-7000-8000-0000000000c3";
    sqlx::raw_sql(
        "INSERT INTO contacts (id) VALUES ('0190a8f0-0000-7000-8000-0000000000c3');
         CREATE FUNCTION test_refuse() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN RAISE EXCEPTION 'refus de test' USING ERRCODE = 'XX000'; END $$;
         CREATE TRIGGER test_refuse BEFORE UPDATE ON contacts FOR EACH ROW
           WHEN (OLD.id = '0190a8f0-0000-7000-8000-0000000000c3') EXECUTE FUNCTION test_refuse();",
    )
    .execute(&pool)
    .await?;
    std::fs::write(dir.join(LIST_FILE), format!("{third}\n{NADIA}\n"))?;
    let alert = "effacement à rejouer en échec : contact sauté, nouvel essai au prochain passage";
    let (capture, _guard) = support::Capture::install();
    let done = pass(&pool, &blobs, &ErasureList::in_dir(&dir), now()?).await?;
    assert_eq!(done, Pass { listed: 0, replayed: 1, busy: 0, cleaned: 6 });
    assert_eq!(capture.messages(alert).len(), 1);
    assert_eq!(personal_data_left(&pool, Some(&dir), "nadia").await?, Vec::<String>::new());
    Ok(())
}

/// Une liste trop grande (ou illisible) fait échouer le passage, mais les contenus déjà mis de côté sont nettoyés.
#[tokio::test]
async fn ac_p2_t8b_erasure_bad_list_still_cleans() -> TestResult {
    let dir = dir("bad_list")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    erase_by_admin(&pool).await?;
    std::fs::write(dir.join(LIST_FILE), "x".repeat(limits::ERASURE_LIST_MAX_BYTES + 1))?;
    let failed = pass(&pool, &blobs, &ErasureList::in_dir(&dir), now()?).await;
    assert!(matches!(failed, Err(jobs::erasure::PassError::List(jobs::erasure::ListError::TooLarge))));
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM erasure_blobs").fetch_one(&pool).await?;
    assert_eq!(queued, 0);
    for sha in ["01", "02", "a1", "a2", "f1"] {
        assert!(!present(&dir, sha), "contenu {sha}");
    }
    Ok(())
}

/// Relecture de l'audit du 22 déc. 2026 : une liste inutilisable n'empêche pas l'effacement des contacts notés ; ceux qui
/// échouent durablement ne font qu'une ligne d'alerte, avec leur nombre, et n'arrêtent pas les autres.
#[tokio::test]
async fn ac_p2_t8b_followups_do_not_need_the_list() -> TestResult {
    let dir = dir("followups")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    sqlx::raw_sql(
        "INSERT INTO contacts (id, display_name) SELECT ('0190a8f0-0000-7000-8000-0000000000e' || n)::uuid, 'noté-' || n
           FROM generate_series(1, 3) n;
         INSERT INTO erasure_followups SELECT id, now() FROM contacts WHERE display_name LIKE 'noté-%';
         CREATE FUNCTION test_refuse() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN RAISE EXCEPTION 'refus de test' USING ERRCODE = 'XX000'; END $$;
         CREATE TRIGGER test_refuse BEFORE UPDATE ON contacts FOR EACH ROW
           WHEN (OLD.display_name IN ('noté-1', 'noté-2')) EXECUTE FUNCTION test_refuse();",
    )
    .execute(&pool)
    .await?;
    std::fs::write(dir.join(LIST_FILE), "x".repeat(limits::ERASURE_LIST_MAX_BYTES + 1))?;
    let (capture, _guard) = support::Capture::install();
    let failed = pass(&pool, &blobs, &ErasureList::in_dir(&dir), now()?).await;
    assert!(matches!(failed, Err(jobs::erasure::PassError::List(jobs::erasure::ListError::TooLarge))));
    let alerts = capture.messages("effacements à la suite en échec, nouvel essai au prochain passage");
    let counts: Vec<_> = alerts.iter().map(|line| line.get("contacts").map(String::as_str)).collect();
    assert_eq!(counts, [Some("2")]);
    let left: Vec<String> =
        sqlx::query_scalar("SELECT display_name FROM contacts WHERE display_name LIKE 'noté-%' ORDER BY 1")
            .fetch_all(&pool)
            .await?;
    assert_eq!(left, ["noté-1", "noté-2"]);
    Ok(())
}

/// Relecture de l'audit du 22 déc. 2026 : une inondation d'emails qui usurpent l'adresse de Nadia n'empêche pas de
/// l'effacer. Ses contacts sans adresse suivent par lots, d'un passage à l'autre ; celui qu'une réponse en file retient
/// attend sans arrêter les autres.
#[tokio::test]
async fn ac_p2_t8b_erasure_survives_a_flood_of_spoofed_mail() -> TestResult {
    let dir = dir("flood")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    let flood = i32::from(limits::ERASURE_FOLLOWUPS_MAX) + 5;
    sqlx::query(
        "WITH c AS (INSERT INTO contacts (display_name) SELECT 'flot-nadia-' || n FROM generate_series(1, $1) n RETURNING id),
              m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                      SELECT '0190a8f0-0000-7000-8000-0000000000d2', 'inbound', id, 'usurpé' FROM c RETURNING id)
         INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category)
           SELECT id, sha256(id::text::bytea), sha256(id::text::bytea), 'nadia-pro@example.org', '{}', 'human' FROM m",
    )
    .bind(flood)
    .execute(&pool)
    .await?;
    // Une réponse encore en file pour le premier de la suite.
    sqlx::raw_sql(
        "INSERT INTO outbox (kind, idempotency_key, payload, message_id)
           SELECT 'send_email', 'send_email:' || m.id, '{}', m.id FROM messages m JOIN contacts c ON c.id = m.author_contact_id
            WHERE c.display_name LIKE 'flot-%' ORDER BY c.id LIMIT 1",
    )
    .execute(&pool)
    .await?;
    erase_by_admin(&pool).await?;
    let left = "SELECT count(*) FROM contacts WHERE display_name LIKE 'flot-%'";
    let (list, max) = (ErasureList::in_dir(&dir), usize::from(limits::ERASURE_FOLLOWUPS_MAX));
    let first = pass(&pool, &blobs, &list, now()?).await?;
    assert_eq!((first.replayed, first.busy), (max - 1, 1));
    let second = pass(&pool, &blobs, &list, Timestamp::from_unix_micros(NOW + 60_000_000)?).await?;
    assert_eq!((second.replayed, second.busy), (5, 1));
    assert_eq!(sqlx::query_scalar::<_, i64>(left).fetch_one(&pool).await?, 1);
    sqlx::query("UPDATE outbox SET cancelled_at = now() WHERE idempotency_key LIKE 'send_email:%' AND sent_at IS NULL")
        .execute(&pool)
        .await?;
    assert_eq!(pass(&pool, &blobs, &list, now()?).await?.replayed, 1);
    assert_eq!(sqlx::query_scalar::<_, i64>(left).fetch_one(&pool).await?, 0);
    // Chacun finit dans la liste hors base, comme Nadia.
    for _ in 0..=(max / usize::from(limits::ERASURE_BATCH_MAX) + 1) {
        pass(&pool, &blobs, &list, now()?).await?;
    }
    assert_eq!(list.read()?.0.len(), max + 6);
    Ok(())
}
