//! P2-T8b (lot 1) : tâche `effacement`. Liste hors base des contacts effacés, rejeu après une restauration de la base,
//! suppression des contenus du stockage (bruts, pièces jointes, copies, fichiers joints). Données inventées, vrai
//! stockage disque, bases jetables.

mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use domain::authz::can_erase_person;
use domain::ports::{BlobError, BlobStore, RawSha256};
use domain::{AgentId, ContactId, Role, Timestamp, limits};
use jobs::erasure::{ErasureList, LIST_FILE, Pass, Verdict, pass};
use sqlx::{PgPool, Row as _};
use store::blobs::FsBlobStore;
use store::erasure::ErasureReauth;
use store::erasure::{ListEntry, ListKey};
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
    let reauth = Some(ErasureReauth { session: &session, token: &token, apart: &[], merged: &[] });
    let mut conn = pool.acquire().await?;
    store::erasure::erase(&mut conn, &can_erase_person(&principal)?, reauth, ContactId::parse(NADIA)?, now()?).await?;
    Ok(())
}

/// Clé de test de la liste (un secret inventé de 32 octets).
fn key() -> Result<ListKey, Error> {
    Ok(ListKey::derive_from_hex(&"5a".repeat(32))?)
}

fn signed(dir: &Path) -> Result<ErasureList, Error> {
    Ok(ErasureList::in_dir(dir, Some(key()?)))
}

/// Les lignes signées de ces entrées, comme la tâche les écrit.
fn sealed(entries: &[ListEntry]) -> Result<String, Error> {
    let key = key()?;
    Ok(entries.iter().map(|entry| format!("{}\n", key.seal(*entry))).collect())
}

/// Ce que la liste contient après l'effacement de Nadia : elle, puis les empreintes de ses deux bruts.
fn nadia_lines() -> Result<String, Error> {
    sealed(&[
        ListEntry::Contact(ContactId::parse(NADIA)?),
        ListEntry::Raw(RawSha256::from_bytes([0x01; 32])),
        ListEntry::Raw(RawSha256::from_bytes([0x02; 32])),
    ])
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
    let list = signed(&dir)?;
    assert_eq!(
        pass(&pool, &blobs, &list, now()?).await?,
        Pass { listed: 3, replayed: 0, busy: 0, failed: 0, cleaned: 6, ..Pass::default() }
    );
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
    let list = signed(&dir)?;
    pass(&pool, &blobs, &list, now()?).await?;
    pass(&pool, &blobs, &list, now()?).await?;
    let path = dir.join(LIST_FILE);
    assert_eq!(std::fs::read_to_string(&path)?, nadia_lines()?);
    let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&path)?.permissions());
    assert_eq!(mode & 0o777, 0o600);
    let listed: i64 = sqlx::query_scalar("SELECT count(*) FROM contact_erasures WHERE listed_at IS NOT NULL")
        .fetch_one(&pool)
        .await?;
    assert_eq!(listed, 1);
    Ok(())
}

/// La liste disparaît du disque (ou n'a plus que d'autres personnes) : le passage le dit, compte comme raté, et la refait
/// d'après la base. Une personne rendue anonyme, jamais inscrite, n'y entre pas et ne fait pas sonner.
#[tokio::test]
async fn ac_p2_t8b_lost_erasure_list_is_rebuilt() -> TestResult {
    let dir = dir("lost")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    erase_by_admin(&pool).await?;
    let list = signed(&dir)?;
    pass(&pool, &blobs, &list, now()?).await?;
    let path = dir.join(LIST_FILE);
    let other = ListEntry::Contact(ContactId::parse("0190a8f0-0000-7000-8000-0000000000ff")?);
    for left in [None, Some(String::new()), Some(sealed(&[other])?)] {
        std::fs::remove_file(&path)?;
        if let Some(left) = &left {
            std::fs::write(&path, left)?;
        }
        let verdict = Verdict::default();
        let lost = pass(&pool, &blobs, &list, now()?).await;
        verdict.set(&lost);
        assert_eq!(lost?, Pass { relisted: 3, ..Pass::default() });
        for minute in 0..limits::ERASURE_RELIST_ALERT_PASSES {
            assert!(verdict.broken(), "visible une heure dans /tasksz, même par une sonde espacée : {minute}");
            verdict.set(&Ok(Pass::default()));
        }
        assert!(!verdict.broken(), "puis plus");
        assert_eq!(pass(&pool, &blobs, &list, now()?).await?, Pass { listed: 3, ..Pass::default() });
        assert_eq!(std::fs::read_to_string(&path)?, left.unwrap_or_default() + &nadia_lines()?);
        assert_eq!(pass(&pool, &blobs, &list, now()?).await?, Pass::default());
    }
    // Comme `anonymise` : la date de l'effacement. Les empreintes ne se distinguent plus, la liste ne les reprend pas.
    sqlx::query("UPDATE contact_erasures SET listed_at = erased_at").execute(&pool).await?;
    std::fs::remove_file(&path)?;
    assert_eq!(pass(&pool, &blobs, &list, now()?).await?, Pass::default());
    assert!(!path.exists());
    Ok(())
}

/// Le passage qui refait la liste échoue ensuite (ici, une table illisible) : l'alerte reste une heure quand même.
#[tokio::test]
async fn ac_p2_t8b_lost_list_alert_survives_a_failed_pass() -> TestResult {
    let dir = dir("lost_then_failed")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    erase_by_admin(&pool).await?;
    let list = signed(&dir)?;
    let alert = "liste des effacements incomplète ou perdue : refaite d'après la base";
    let (capture, _guard) = support::Capture::install();
    pass(&pool, &blobs, &list, now()?).await?;
    assert!(capture.messages(alert).is_empty(), "rien de perdu");
    std::fs::remove_file(dir.join(LIST_FILE))?;
    sqlx::query("ALTER TABLE erasure_followups RENAME TO ailleurs").execute(&pool).await?;
    let clock = testkit::FakeClock::new(now()?);
    let verdict = Verdict::default();
    jobs::erasure::run(&pool, &blobs, &list, &clock, &verdict, &mut Passes(1)).await;
    sqlx::query("ALTER TABLE ailleurs RENAME TO erasure_followups").execute(&pool).await?;
    jobs::erasure::run(&pool, &blobs, &list, &clock, &verdict, &mut Passes(limits::ERASURE_RELIST_ALERT_PASSES - 1))
        .await;
    assert!(verdict.broken(), "une heure, échec compris");
    jobs::erasure::run(&pool, &blobs, &list, &clock, &verdict, &mut Passes(1)).await;
    assert!(!verdict.broken(), "puis plus");
    assert_eq!(capture.messages(alert).len(), 1, "dit une fois au journal");
    Ok(())
}

/// La question que la copie hors du serveur pose à la base (`ERASED` de `offsite.sh`, comparée à celle du cluster par
/// `testkit`) : qui doit être dans la liste. L'effacement d'il y a moins d'une heure peut encore y manquer, et une personne
/// rendue anonyme n'y est jamais.
#[tokio::test]
async fn ac_p2_t8b_offsite_asks_who_must_be_listed() -> TestResult {
    let script = include_str!("../../../deploy/stack/offsite.sh");
    let sql: &'static str =
        script.split_once("readonly ERASED=\"").and_then(|(_, rest)| rest.split('"').next()).ok_or("ERASED")?;
    let dir = dir("asked")?;
    let (pool, _db, _blobs) = seeded(&dir).await?;
    erase_by_admin(&pool).await?;
    // Comme `psql` : la réponse en texte.
    let asked = async || -> Result<Vec<String>, sqlx::Error> {
        let rows = sqlx::raw_sql(sql).fetch_all(&pool).await?;
        rows.iter().map(|row| row.try_get_unchecked("contact_id")).collect()
    };
    sqlx::query("UPDATE contact_erasures SET erased_at = now(), listed_at = NULL").execute(&pool).await?;
    assert!(asked().await?.is_empty(), "effacée à l'instant");
    let age = "UPDATE contact_erasures SET erased_at = now() - interval '61 minutes', listed_at = NULL";
    sqlx::query(age).execute(&pool).await?;
    assert_eq!(asked().await?, [NADIA], "jamais écrite dans la liste");
    sqlx::query("UPDATE contact_erasures SET listed_at = now()").execute(&pool).await?;
    assert_eq!(asked().await?.len(), 1, "écrite");
    sqlx::query("UPDATE contact_erasures SET listed_at = erased_at").execute(&pool).await?;
    assert!(asked().await?.is_empty(), "rendue anonyme");
    Ok(())
}

/// Une base restaurée d'avant l'effacement (ici, une base neuve avec les mêmes données) et son stockage remis en
/// place : la liste, hors de la base, fait effacer Nadia de nouveau, avec sa ligne d'audit, et ses fichiers repartent.
#[tokio::test]
async fn ac_p2_t8b_erasure_replayed_after_restore() -> TestResult {
    let dir = dir("replay")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    erase_by_admin(&pool).await?;
    let list = signed(&dir)?;
    pass(&pool, &blobs, &list, now()?).await?;
    drop(pool);

    let (restored, _restored_db) = testkit::db::fresh().await?;
    seed(&restored).await?;
    store_files(&dir)?;
    assert!(!personal_data_left(&restored, Some(&dir), "nadia").await?.is_empty(), "la restauration la ramène");
    let done = pass(&restored, &blobs, &list, now()?).await?;
    // Nadia d'abord : elle emporte ses bruts et leurs empreintes, déjà dans la liste (rien à remettre).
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
    assert_eq!(std::fs::read_to_string(dir.join(LIST_FILE))?, nadia_lines()?);
    Ok(())
}

/// Une ligne illisible est ignorée (alerte), les autres sont rejouées ; une liste trop grande n'est pas lue.
#[tokio::test]
async fn ac_p2_t8b_erasure_list_unreadable_lines_skipped() -> TestResult {
    let dir = dir("unreadable")?;
    let list = signed(&dir)?;
    let nadia = ListEntry::Contact(ContactId::parse(NADIA)?);
    std::fs::write(dir.join(LIST_FILE), format!("pas-un-identifiant\n{}", sealed(&[nadia])?))?;
    assert_eq!(list.read()?, (vec![nadia], 1));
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
    assert_eq!(signed(&dir)?.read()?, (Vec::new(), 0));
    let not_a_dir = dir.join("fichier");
    std::fs::write(&not_a_dir, "")?;
    assert!(matches!(signed(&not_a_dir)?.read(), Err(jobs::erasure::ListError::Io)));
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

/// Après une restauration, le traitement attend le premier passage : le rejeu ne peut donc pas attendre, lui, qu'une
/// autre boîte ait vidé sa file, sinon la personne reviendrait.
#[tokio::test]
async fn ac_p2_t8b_replay_ignores_other_mailbox_queue() -> TestResult {
    let dir = dir("other_mailbox")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    std::fs::write(dir.join(LIST_FILE), sealed(&[ListEntry::Contact(ContactId::parse(NADIA)?)])?)?;
    sqlx::raw_sql(
        "INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
           VALUES ('0190a8f0-0000-7000-8000-0000000000b2', 'autre@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-autre');
         INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
           VALUES ('0190a8f0-0000-7000-8000-0000000000b2', 'inbox', 1, 1, 'stored', decode(repeat('0a', 32), 'hex'), 1)",
    )
    .execute(&pool)
    .await?;
    let done = pass(&pool, &blobs, &signed(&dir)?, now()?).await?;
    assert_eq!((done.replayed, done.busy), (1, 0));
    Ok(())
}

/// Un contact à rejouer refusé (réponse en file) est sauté ; refusé `ERASURE_BUSY_ALERT_PASSES` passages de suite, il
/// lève une alerte, une seule fois par série. Sans refus, jamais d'alerte.
#[tokio::test]
async fn ac_p2_t8b_erasure_replay_busy_alerts() -> TestResult {
    let dir = dir("busy")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    let list = signed(&dir)?;
    let clock = testkit::FakeClock::new(now()?);
    let alert = "effacement à rejouer bloqué : réponse en file, email en cours ou conflit de verrou";
    let (capture, _guard) = support::Capture::install();
    jobs::erasure::run(
        &pool,
        &blobs,
        &list,
        &clock,
        &Verdict::default(),
        &mut Passes(limits::ERASURE_BUSY_ALERT_PASSES),
    )
    .await;
    assert!(capture.messages(alert).is_empty(), "rien à rejouer");
    std::fs::write(dir.join(LIST_FILE), sealed(&[ListEntry::Contact(ContactId::parse(NADIA)?)])?)?;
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
    assert_eq!(busy, Pass { listed: 0, replayed: 0, busy: 1, failed: 0, cleaned: 0, ..Pass::default() });
    jobs::erasure::run(
        &pool,
        &blobs,
        &list,
        &clock,
        &Verdict::default(),
        &mut Passes(limits::ERASURE_BUSY_ALERT_PASSES - 1),
    )
    .await;
    assert!(capture.messages(alert).is_empty(), "pas encore");
    jobs::erasure::run(
        &pool,
        &blobs,
        &list,
        &clock,
        &Verdict::default(),
        &mut Passes(limits::ERASURE_BUSY_ALERT_PASSES),
    )
    .await;
    assert_eq!(capture.messages(alert).len(), 1);
    Ok(())
}

struct StopAtFirst(Vec<Duration>);

impl jobs::reception::Pause for StopAtFirst {
    fn pause(&mut self, delay: Duration) -> impl std::future::Future<Output = bool> + Send {
        self.0.push(delay);
        assert!(self.0.len() < 10, "l'attente ne s'arrête pas quand la pause le demande");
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
    jobs::erasure::run(&pool, &blobs, &signed(&dir)?, &clock, &Verdict::default(), &mut pause).await;
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 9, "effacement")]);
    assert_eq!(pause.0, [limits::ERASURE_POLL_INTERVAL]);
    Ok(())
}

/// La ligne « passage » additionne les quatre sortes d'éléments traités, et elles seules.
#[test]
fn ac_p2_t8b_erasure_items_add_up() {
    let done = jobs::erasure::Pass {
        listed: 2,
        replayed: 3,
        followed: 5,
        cleaned: 7,
        busy: 100,
        failed: 100,
        ..Default::default()
    };
    assert_eq!(done.items(), 17);
}

/// Une ligne illisible de la liste se signale par une erreur au journal, à chaque passage ; une liste saine, jamais.
#[tokio::test]
async fn ac_p2_t8b_erasure_unreadable_list_line_alerts() -> TestResult {
    let dir = dir("alert")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    let list = signed(&dir)?;
    let alert = "liste des effacements : lignes illisibles ignorées";
    let (capture, _guard) = support::Capture::install();
    std::fs::write(dir.join(LIST_FILE), sealed(&[ListEntry::Contact(ContactId::parse(NADIA)?)])?)?;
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
    let done = pass(&pool, &Stubborn, &signed(&dir)?, now()?).await?;
    // Seul le contenu partagé avec Karim n'a rien à supprimer.
    assert_eq!(done, Pass { listed: 3, replayed: 0, busy: 0, failed: 0, cleaned: 1, ..Pass::default() });
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM erasure_blobs").fetch_one(&pool).await?;
    assert_eq!(queued, 5);
    Ok(())
}

/// Chaque ligne est signée par une sous-clé du secret de l'application : une ligne modifiée, ajoutée à la main ou
/// signée par une autre clé est ignorée (alerte) ; les bonnes restent.
#[test]
fn ac_p2_t8b_erasure_list_lines_signed() -> TestResult {
    let dir = dir("signed")?;
    let list = signed(&dir)?;
    let nadia = ListEntry::Contact(ContactId::parse(NADIA)?);
    let raw = ListEntry::Raw(RawSha256::from_bytes([0x01; 32]));
    list.append(&[nadia, raw])?;
    let good = std::fs::read_to_string(dir.join(LIST_FILE))?;
    let other = ListKey::derive_from_hex(&"a5".repeat(32))?.seal(nadia);
    let forged =
        good.replace("contact 0190a8f0-0000-7000-8000-0000000000c1", "contact 0190a8f0-0000-7000-8000-0000000000c2");
    std::fs::write(dir.join(LIST_FILE), format!("{good}{other}\n{forged}{NADIA}\n"))?;
    assert_eq!(list.read()?, (vec![nadia, raw, raw], 3));
    Ok(())
}

/// Une dernière ligne coupée (écriture interrompue) ne mange pas la suivante : l'ajout commence par un saut de ligne.
#[test]
fn ac_p2_t8b_erasure_list_newline_before_append() -> TestResult {
    let dir = dir("newline")?;
    let list = signed(&dir)?;
    std::fs::write(dir.join(LIST_FILE), "contact coupé")?;
    let nadia = ListEntry::Contact(ContactId::parse(NADIA)?);
    list.append(&[nadia])?;
    assert_eq!(std::fs::read_to_string(dir.join(LIST_FILE))?, format!("contact coupé\n{}", sealed(&[nadia])?));
    assert_eq!(list.read()?, (vec![nadia], 1));
    list.append(&[nadia])?;
    assert_eq!(list.read()?, (vec![nadia, nadia], 1), "fin de fichier saine : rien d'ajouté devant");
    Ok(())
}

/// Liste sans clé (secret illisible) ou illisible : le passage échoue, mais les fichiers effacés partent quand même,
/// et rien n'est noté « copié dans la liste ».
#[tokio::test]
async fn ac_p2_t8b_erasure_list_failure_keeps_cleaning() -> TestResult {
    let dir = dir("nokey")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    erase_by_admin(&pool).await?;
    let failed = pass(&pool, &blobs, &ErasureList::in_dir(&dir, None), now()?).await;
    assert!(matches!(failed, Err(jobs::erasure::PassError::List { error: jobs::erasure::ListError::NoKey, .. })));
    assert!(!present(&dir, "01") && !present(&dir, "a1"), "fichiers supprimés malgré la liste");
    let listed: i64 = sqlx::query_scalar("SELECT count(*) FROM contact_erasures WHERE listed_at IS NOT NULL")
        .fetch_one(&pool)
        .await?;
    assert_eq!(listed, 0);
    assert!(!dir.join(LIST_FILE).exists());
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
    let entries = [ListEntry::Contact(ContactId::parse(third)?), ListEntry::Contact(ContactId::parse(NADIA)?)];
    let list = signed(&dir)?;
    list.append(&entries)?;
    let alert = "effacement à rejouer en échec : contact sauté, nouvel essai au prochain passage";
    let (capture, _guard) = support::Capture::install();
    let done = pass(&pool, &blobs, &list, now()?).await?;
    assert_eq!(done, Pass { listed: 0, replayed: 1, busy: 0, failed: 1, cleaned: 6, ..Pass::default() });
    assert_eq!(capture.messages(alert).len(), 1);
    assert_eq!(personal_data_left(&pool, Some(&dir), "nadia").await?, Vec::<String>::new());
    // La ligne « passage » de la boucle le dit aussi (les deux empreintes de Nadia y sont copiées dans la liste).
    let clock = testkit::FakeClock::new(now()?);
    jobs::erasure::run(&pool, &blobs, &list, &clock, &Verdict::default(), &mut StopAtFirst(Vec::new())).await;
    assert_eq!(capture.passes(), [support::pass_line("WARN", "failed", 2, "effacement")]);
    Ok(())
}

/// Une liste trop grande (ou illisible) fait échouer le passage, mais les contenus déjà mis de côté sont nettoyés.
#[tokio::test]
async fn ac_p2_t8b_erasure_bad_list_still_cleans() -> TestResult {
    let dir = dir("bad_list")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    erase_by_admin(&pool).await?;
    std::fs::write(dir.join(LIST_FILE), "x".repeat(limits::ERASURE_LIST_MAX_BYTES + 1))?;
    let failed = pass(&pool, &blobs, &signed(&dir)?, now()?).await;
    assert!(matches!(failed, Err(jobs::erasure::PassError::List { error: jobs::erasure::ListError::TooLarge, .. })));
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM erasure_blobs").fetch_one(&pool).await?;
    assert_eq!(queued, 0);
    for sha in ["01", "02", "a1", "a2", "f1"] {
        assert!(!present(&dir, sha), "contenu {sha}");
    }
    Ok(())
}

/// Un brut enregistré par une relève en cours quand son empreinte arrive (aucune des deux transactions ne voit l'autre)
/// est purgé au passage suivant, et son fichier supprimé (relecture de la PR 321).
#[tokio::test]
async fn ac_p2_t8b_fingerprint_after_email_swept() -> TestResult {
    let dir = dir("swept")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    let mut receiving = pool.begin().await?;
    sqlx::query(
        "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
         VALUES ('0190a8f0-0000-7000-8000-0000000000b1', 'inbox', 9, 1, 'stored', decode(repeat('a1', 32), 'hex'), 1)",
    )
    .execute(&mut *receiving)
    .await?;
    let list = signed(&dir)?;
    list.append(&[ListEntry::Raw(RawSha256::from_bytes([0xa1; 32]))])?;
    assert_eq!(pass(&pool, &blobs, &list, now()?).await?, Pass { replayed: 1, ..Pass::default() });
    receiving.commit().await?;
    sqlx::query("DELETE FROM attachments").execute(&pool).await?;
    assert_eq!(pass(&pool, &blobs, &list, now()?).await?, Pass { cleaned: 1, ..Pass::default() });
    assert!(!present(&dir, "a1"));
    let purged: Vec<String> = sqlx::query_scalar(
        "SELECT p.reason FROM inbound_purges p JOIN inbound_emails i ON i.id = p.inbound_id WHERE i.uid_validity = 9",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(purged, ["erasure"]);
    assert_eq!(pass(&pool, &blobs, &list, now()?).await?, Pass::default());
    Ok(())
}

/// Au rejeu, un contact lié à une fiche qui a une adresse vérifiée est effacé de nouveau (il l'avait été, P2-T8b2) ;
/// l'autre fiche, jamais effacée, reste entière.
#[tokio::test]
async fn ac_p2_t8b_replay_spares_linked_contact() -> TestResult {
    let dir = dir("linked")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    let shadow = "0190a8f0-0000-7000-8000-0000000000c3";
    sqlx::raw_sql(
        "INSERT INTO contacts (id, unverified_email) VALUES ('0190a8f0-0000-7000-8000-0000000000c3', 'x@example.net'),
           ('0190a8f0-0000-7000-8000-0000000000c4', 'x@example.net');
         INSERT INTO contact_emails (email, contact_id) VALUES ('v@example.org', '0190a8f0-0000-7000-8000-0000000000c4')",
    )
    .execute(&pool)
    .await?;
    let list = signed(&dir)?;
    list.append(&[ListEntry::Contact(ContactId::parse(shadow)?), ListEntry::Contact(ContactId::parse(NADIA)?)])?;
    let done = pass(&pool, &blobs, &list, now()?).await?;
    assert_eq!((done.busy, done.replayed, done.failed), (0, 2, 0));
    let erased: Vec<String> =
        sqlx::query_scalar("SELECT id::text FROM contacts WHERE erased_at IS NOT NULL ORDER BY id")
            .fetch_all(&pool)
            .await?;
    assert_eq!(erased, [NADIA, shadow]);
    Ok(())
}

/// Des lignes ignorées (clé changée, fichier retouché) : la ligne « passage » est en échec, pas « ok ».
#[tokio::test]
async fn ac_p2_t8b_ignored_lines_fail_the_pass() -> TestResult {
    let dir = dir("rotated")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    let old = ErasureList::in_dir(&dir, Some(ListKey::derive_from_hex(&"a5".repeat(32))?));
    old.append(&[ListEntry::Contact(ContactId::parse(NADIA)?)])?;
    let clock = testkit::FakeClock::new(now()?);
    let (capture, _guard) = support::Capture::install();
    let verdict = Verdict::default();
    jobs::erasure::run(&pool, &blobs, &signed(&dir)?, &clock, &verdict, &mut StopAtFirst(Vec::new())).await;
    assert_eq!(capture.passes(), [support::pass_line("WARN", "failed", 0, "effacement")]);
    assert!(verdict.broken());
    Ok(())
}

/// Un email déjà traité quand son empreinte arrive : son message (contact en service) n'est ni effacé ni privé de son
/// brut, mais compté, avec une alerte à chaque passage ; plus rien une fois ce contact effacé.
#[tokio::test]
async fn ac_p2_t8b_revived_message_alerts() -> TestResult {
    let dir = dir("revived")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    let list = signed(&dir)?;
    list.append(&[ListEntry::Raw(RawSha256::from_bytes([0x01; 32]))])?;
    let alert = "email d'une personne effacée revenu dans une demande : à effacer";
    let (capture, _guard) = support::Capture::install();
    assert_eq!(pass(&pool, &blobs, &list, now()?).await?, Pass { revived: 1, ..Pass::default() });
    assert_eq!(capture.messages(alert).len(), 1);
    assert!(present(&dir, "01"));
    // Empreinte inscrite en base (course avec le traitement) : comptée de même, une seule fois.
    sqlx::query("INSERT INTO erased_raws VALUES (decode(repeat('01', 32), 'hex'), now())").execute(&pool).await?;
    assert_eq!(pass(&pool, &blobs, &list, now()?).await?.revived, 1);
    // Ce qu'elle a écrit dans la demande d'un autre est vidé avec elle : il ne fait pas sonner pour toujours.
    sqlx::query(
        "UPDATE messages SET raw_blob_sha256 = decode(repeat('02', 32), 'hex') WHERE body_text = 'nadia-chez-karim'",
    )
    .execute(&pool)
    .await?;
    erase_by_admin(&pool).await?;
    assert_eq!(capture.messages(alert).len(), 1);
    assert_eq!(pass(&pool, &blobs, &list, now()?).await?.revived, 0);
    assert!(capture.messages(alert).is_empty());
    Ok(())
}

/// Une liste pleine refuse l'ajout en entier (rien n'est noté « copié »), avec une alerte, et se rejoue toujours : la
/// borne ne bloque pas les effacements déjà inscrits. Pile à la borne, l'ajout passe.
#[tokio::test]
async fn ac_p2_t8b_full_list_still_replayed() -> TestResult {
    let dir = dir("full")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    let (list, path) = (signed(&dir)?, dir.join(LIST_FILE));
    let raw = ListEntry::Raw(RawSha256::from_bytes([0xee; 32]));
    let nadia = sealed(&[ListEntry::Contact(ContactId::parse(NADIA)?)])?;
    let line = sealed(&[raw])?.len();
    std::fs::write(&path, format!("{}{nadia}", "\n".repeat(limits::ERASURE_LIST_MAX_BYTES - nadia.len() - line)))?;
    list.append(&[raw])?;
    assert_eq!(std::fs::metadata(&path)?.len(), u64::try_from(limits::ERASURE_LIST_MAX_BYTES)?);
    assert!(matches!(list.append(&[raw]), Err(jobs::erasure::ListError::TooLarge)));
    sqlx::query("INSERT INTO erased_raws (raw_sha256) VALUES (decode(repeat('ed', 32), 'hex'))").execute(&pool).await?;
    let alert = "liste des effacements pleine : effacements non copiés";
    let (capture, _guard) = support::Capture::install();
    let clock = testkit::FakeClock::new(now()?);
    let verdict = Verdict::default();
    jobs::erasure::run(&pool, &blobs, &list, &clock, &verdict, &mut StopAtFirst(Vec::new())).await;
    assert_eq!(capture.messages(alert).len(), 1);
    assert!(verdict.broken());
    let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM erasure_blobs").fetch_one(&pool).await?;
    assert_eq!((personal_data_left(&pool, Some(&dir), "nadia").await?, queued), (Vec::new(), 0), "Nadia est rejouée");
    let unlisted: i64 =
        sqlx::query_scalar("SELECT count(*) FROM erased_raws WHERE listed_at IS NULL").fetch_one(&pool).await?;
    assert_eq!(unlisted, 3, "ed, et les deux bruts de Nadia, absents de la liste");
    Ok(())
}

/// Relève et traitement attendent le premier passage. Il les ouvre s'il est allé au bout, ou si seule la liste est
/// inutilisable (jamais en silence : `/tasksz`) ; pas quand la base échoue. Un arrêt demandé avant n'ouvre rien.
#[tokio::test]
async fn ac_p2_t8b_reception_waits_for_first_pass() -> TestResult {
    use jobs::erasure::{ListError, PassError};
    use store::conversation::RepoError;
    let verdict = Verdict::default();
    assert!(!verdict.broken());
    let mut pause = StopAtFirst(Vec::new());
    assert!(!verdict.wait(&mut pause).await, "arrêt demandé");
    assert_eq!(pause.0, [limits::ERASURE_GATE_POLL_INTERVAL]);
    verdict.set(&Err(PassError::Store(RepoError::Corrupt)));
    assert!(verdict.broken() && !verdict.wait(&mut StopAtFirst(Vec::new())).await, "base en échec");
    verdict.set(&Err(PassError::from(ListError::NoKey)));
    assert!(verdict.broken() && verdict.wait(&mut StopAtFirst(Vec::new())).await, "liste inutilisable");
    let healthy = Verdict::default();
    healthy.set(&Ok(Pass { busy: 1, revived: 2, ..Pass::default() }));
    assert!(!healthy.broken() && healthy.wait(&mut StopAtFirst(Vec::new())).await);
    healthy.set(&Err(PassError::Store(RepoError::Corrupt)));
    assert_eq!(healthy.revived(), 2, "le dernier compte connu reste");
    assert!(healthy.wait(&mut StopAtFirst(Vec::new())).await, "ouverte pour de bon");
    for unsound in [
        Pass { failed: 1, ..Pass::default() },
        Pass { ignored: 1, ..Pass::default() },
        Pass { refused: 1, ..Pass::default() },
    ] {
        healthy.set(&Ok(unsound));
        assert!(healthy.broken(), "{unsound:?}");
    }
    Ok(())
}

/// Une base joignable qui refuse chaque passage (ligne corrompue, requête trop longue) n'arrête pas le support pour
/// toujours : au bout de `ERASURE_GATE_MAX_FAILURES` échecs, relève et traitement démarrent, alarme gardée. Une coupure ne
/// compte pas : rien ne se relève sans base, et le rejeu passera avant au retour.
#[tokio::test]
async fn ac_p2_t8b_lasting_database_error_opens_reception() -> TestResult {
    use jobs::erasure::PassError;
    use store::conversation::RepoError;
    let failure = |code: Option<&str>| Err(PassError::Store(RepoError::Database { sqlstate: code.map(str::to_owned) }));
    let verdict = Verdict::default();
    for outage in [None, Some("08006"), Some("57P01"), Some("57P02"), Some("57P03"), Some("53300")] {
        for _ in 0..limits::ERASURE_GATE_MAX_FAILURES {
            verdict.set(&failure(outage));
        }
        assert!(!verdict.wait(&mut StopAtFirst(Vec::new())).await, "coupure {outage:?}");
    }
    for _ in 1..limits::ERASURE_GATE_MAX_FAILURES {
        verdict.set(&failure(Some("57014")));
    }
    assert!(!verdict.wait(&mut StopAtFirst(Vec::new())).await, "pas encore");
    verdict.set(&Err(PassError::Store(RepoError::Corrupt)));
    assert!(verdict.wait(&mut StopAtFirst(Vec::new())).await);
    assert!(verdict.broken(), "alarme gardée");
    Ok(())
}

/// Liste en panne : les empreintes de la base suffisent à purger un brut arrivé avant la sienne et à compter un message
/// revenu ; un compte partiel ne fait pas taire l'alarme d'un revenu déjà vu.
#[tokio::test]
async fn ac_p2_t8b_broken_list_still_sweeps_and_counts() -> TestResult {
    let dir = dir("broken_sweep")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    sqlx::query("INSERT INTO erased_raws VALUES (decode(repeat('01', 32), 'hex')), (decode(repeat('02', 32), 'hex'))")
        .execute(&pool)
        .await?;
    let verdict = Verdict::default();
    let broken = ErasureList::in_dir(&dir, None);
    let clock = testkit::FakeClock::new(now()?);
    jobs::erasure::run(&pool, &blobs, &broken, &clock, &verdict, &mut StopAtFirst(Vec::new())).await;
    let purged: Vec<String> =
        sqlx::query_scalar("SELECT right(inbound_id::text, 3) FROM inbound_purges ORDER BY 1").fetch_all(&pool).await?;
    assert_eq!(purged, ["101", "102"]);
    assert!(!present(&dir, "02"), "fichier supprimé au même passage");
    assert_eq!((verdict.revived(), verdict.broken()), (1, true));
    verdict.set(&Ok(Pass { revived: 2, ..Pass::default() }));
    jobs::erasure::run(&pool, &blobs, &broken, &clock, &verdict, &mut StopAtFirst(Vec::new())).await;
    assert_eq!(verdict.revived(), 2, "compte sans la liste : partiel");
    Ok(())
}

/// Une inondation d'emails qui usurpent l'adresse de Nadia (DMARC en échec : une fiche, une demande et un brut par email) ne
/// retarde pas son effacement, fait d'une seule transaction et d'une seule ré-authentification. Les fiches suivent par lots,
/// d'un passage à l'autre, même quand la liste est inutilisable ; celle qu'une réponse en file retient passe derrière les
/// autres.
#[tokio::test]
async fn ac_p2_t8b_erasure_survives_a_flood_of_spoofed_mail() -> TestResult {
    let dir = dir("flood")?;
    let (pool, _db, blobs) = seeded(&dir).await?;
    let max = usize::from(limits::ERASURE_FOLLOWUPS_MAX);
    sqlx::raw_sql(
        "CREATE TEMP TABLE flood AS SELECT n, uuidv7() AS contact, uuidv7() AS conversation, uuidv7() AS message,
                uuidv7() AS inbound, sha256(('flot' || n)::bytea) AS raw FROM generate_series(1, 505) n;
         INSERT INTO contacts (id, display_name) SELECT contact, 'nadia-flot' FROM flood;
         INSERT INTO conversations (id, contact_id, mailbox_id, channel, status, status_since, subject)
           SELECT conversation, contact, '0190a8f0-0000-7000-8000-0000000000b1', 'email', 'open', now(), 'usurpé' FROM flood;
         INSERT INTO messages (id, conversation_id, kind, author_contact_id, body_text, raw_blob_sha256)
           SELECT message, conversation, 'inbound', contact, 'usurpé', raw FROM flood;
         INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category)
           SELECT message, raw, raw, 'nadia-perso@example.net', '{\"dmarc\": \"fail\"}', 'human' FROM flood;
         INSERT INTO inbound_emails (id, mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
           SELECT inbound, '0190a8f0-0000-7000-8000-0000000000b1', 'inbox', 9, n, 'stored', raw, 1 FROM flood;
         INSERT INTO inbound_outcomes (inbound_id, outcome, message_id) SELECT inbound, 'ingested', message FROM flood;",
    )
    .execute(&mut *pool.acquire().await?)
    .await?;
    // Une réponse encore en file pour la première.
    sqlx::raw_sql(
        "INSERT INTO outbox (kind, idempotency_key, payload, message_id)
           SELECT 'send_email', 'send_email:f7', '{}', m.id FROM messages m JOIN contacts c ON c.id = m.author_contact_id
            WHERE c.display_name = 'nadia-flot' ORDER BY c.id LIMIT 1",
    )
    .execute(&pool)
    .await?;
    erase_by_admin(&pool).await?;
    let left = async || {
        let left = "SELECT count(*) FROM contacts WHERE display_name = 'nadia-flot'";
        sqlx::query_scalar::<_, i64>(left).fetch_one(&pool).await
    };
    let erased: bool = sqlx::query_scalar("SELECT erased_at IS NOT NULL FROM contacts WHERE id = $1::uuid")
        .bind(NADIA)
        .fetch_one(&pool)
        .await?;
    assert!(erased, "elle d'abord");
    assert_eq!(left().await?, 505);
    let first = pass(&pool, &blobs, &signed(&dir)?, now()?).await?;
    assert_eq!((first.followed, first.busy, first.failed), (max - 1, 1, 0));
    let later = Timestamp::from_unix_micros(NOW + 60_000_000)?;
    assert!(pass(&pool, &blobs, &ErasureList::in_dir(&dir, None), later).await.is_err(), "liste sans clé");
    assert_eq!(left().await?, 1);
    sqlx::query("UPDATE outbox SET cancelled_at = now() WHERE idempotency_key = 'send_email:f7'")
        .execute(&pool)
        .await?;
    assert_eq!(pass(&pool, &blobs, &signed(&dir)?, now()?).await?.followed, 1);
    assert_eq!(left().await?, 0);
    let unpurged = "SELECT count(*) FROM inbound_emails i WHERE i.uid_validity = 9
                      AND NOT EXISTS (SELECT 1 FROM inbound_purges p WHERE p.inbound_id = i.id)";
    assert_eq!(sqlx::query_scalar::<_, i64>(unpurged).fetch_one(&pool).await?, 0, "chaque brut est purgé");
    Ok(())
}

/// Des fiches à la suite en échec durable ne font qu'une alerte, avec leur nombre, et n'arrêtent pas les autres.
#[tokio::test]
async fn ac_p2_t8b_failed_followups_alert_once() -> TestResult {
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
    let (capture, _guard) = support::Capture::install();
    let done = pass(&pool, &blobs, &signed(&dir)?, now()?).await?;
    assert_eq!((done.followed, done.failed), (1, 2));
    let alerts = capture.messages("fiches liées à un effacé en échec, nouvel essai au prochain passage");
    let counts: Vec<_> = alerts.iter().map(|line| line.get("contacts").map(String::as_str)).collect();
    assert_eq!(counts, [Some("2")]);
    // Une base qui s'arrête arrête le passage : aucune fiche n'est comptée en échec ni repoussée.
    let order = "SELECT string_agg(contact_id || ' ' || queued_at, ',' ORDER BY contact_id) FROM erasure_followups";
    let queued: Option<String> = sqlx::query_scalar(order).fetch_one(&pool).await?;
    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION test_refuse() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN RAISE EXCEPTION 'arrêt de test' USING ERRCODE = '57P01'; END $$",
    )
    .execute(&pool)
    .await?;
    let stopped = pass(&pool, &blobs, &signed(&dir)?, now()?).await;
    assert!(matches!(stopped, Err(jobs::erasure::PassError::Store(_))), "{stopped:?}");
    assert_eq!(sqlx::query_scalar::<_, Option<String>>(order).fetch_one(&pool).await?, queued);
    // Réparée : tout est effacé, sans nouvelle alerte.
    sqlx::raw_sql("DROP TRIGGER test_refuse ON contacts").execute(&pool).await?;
    let done = pass(&pool, &blobs, &signed(&dir)?, now()?).await?;
    assert_eq!((done.followed, done.failed), (2, 0));
    let again = capture.messages("fiches liées à un effacé en échec, nouvel essai au prochain passage");
    assert!(again.is_empty(), "alerte sans échec : {again:?}");
    Ok(())
}
