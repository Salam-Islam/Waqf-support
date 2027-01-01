//! P2-T13 : export complet de portabilité (SPEC F-GDPR-3). Aucune table oubliée.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use domain::authz::can_export_everything;
use domain::ports::{BlobError, BlobStore, RawSha256};
use domain::{AgentId, Role, Timestamp};
use serde_json::Value;
use sqlx::postgres::PgConnectOptions;
use sqlx::{Connection, PgConnection, PgPool};
use store::audit::{AuditExportKey, verify_export};
use store::contact_export::ExportError;
use store::full_export::{Exported, FullExportError, Guard, Journal, LEFT_OUT, TABLES, export, free_bytes};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Toute table de la base est exportée, ou laissée de côté avec une raison ; jamais les deux.
#[tokio::test]
async fn ac_p2_t13_every_table_is_exported_or_left_out_with_a_reason() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let found: Vec<String> = sqlx::query_scalar(
        "SELECT c.relname::text FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
          WHERE c.relkind IN ('r', 'p') AND n.nspname = 'public' AND c.relname <> '_sqlx_migrations'",
    )
    .fetch_all(&pool)
    .await?;
    let found: BTreeSet<&str> = found.iter().map(String::as_str).collect();
    let exported: BTreeSet<&str> = TABLES.iter().map(|table| table.name).collect();
    let left: BTreeSet<&str> = LEFT_OUT.iter().map(|(name, _)| *name).collect();
    assert_eq!(exported.intersection(&left).count(), 0);
    assert_eq!(found, exported.union(&left).copied().collect::<BTreeSet<_>>());
    assert!(LEFT_OUT.iter().all(|(_, reason)| !reason.is_empty()));
    Ok(())
}

/// Un dossier parent fermé, effacé à la fin.
struct Room(PathBuf);

impl Room {
    fn new(name: &str) -> TestResult<Self> {
        let dir = std::env::temp_dir().join(format!("waqf-full-{name}-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn names(dir: &Path) -> std::io::Result<BTreeSet<String>> {
    fs::read_dir(dir)?.map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned())).collect()
}

fn lines(path: &Path) -> TestResult<Vec<Value>> {
    Ok(fs::read_to_string(path)?.lines().map(serde_json::from_str).collect::<Result<_, _>>()?)
}

/// Stockage inventé : un contenu par empreinte, sauf ceux dont le premier octet est cité.
#[derive(Default)]
struct Blobs {
    absent: Option<u8>,
    damaged: Option<u8>,
    down: bool,
    /// Plus aucun contenu, sur un disque qui répond.
    empty: bool,
    /// Seul contenu que le disque ne sait pas lire.
    unreadable: Option<u8>,
    /// Pendant la lecture d'un contenu, une personne est effacée par une autre connexion.
    erase: Option<PgConnectOptions>,
}

/// `get` n'est pas asynchrone : l'effacement passe par un fil à lui.
fn erase_someone(options: PgConnectOptions) -> Result<(), BlobError> {
    let work = move || -> Result<(), sqlx::Error> {
        tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
            let mut conn = PgConnection::connect_with(&options).await?;
            sqlx::query("SELECT erase_contact($1::uuid, now())")
                .bind(testkit::erasure::KARIM)
                .execute(&mut conn)
                .await?;
            conn.close().await
        })
    };
    std::thread::spawn(work).join().map_err(|_| BlobError::Unavailable)?.map_err(|_| BlobError::Unavailable)
}

impl BlobStore for Blobs {
    fn put(&self, _: &[u8]) -> Result<RawSha256, BlobError> {
        Err(BlobError::Unavailable)
    }
    fn get(&self, key: RawSha256) -> Result<Option<Vec<u8>>, BlobError> {
        if let Some(options) = &self.erase {
            erase_someone(options.clone())?;
        }
        let first = Some(key.as_bytes()[0]);
        match () {
            () if self.down || self.unreadable == first => Err(BlobError::Unavailable),
            () if self.damaged == first => Err(BlobError::Corrupted),
            () if self.empty || self.absent == first => Ok(None),
            () => Ok(Some(key.to_hex().into_bytes())),
        }
    }
    fn delete(&self, _: RawSha256) -> Result<(), BlobError> {
        Err(BlobError::Unavailable)
    }
}

/// L'export comme le ferait le propriétaire, sous le rôle de l'application.
async fn run(pool: &PgPool, blobs: &Blobs, dir: &Path) -> TestResult<Result<Exported, FullExportError>> {
    guarded(pool, blobs, dir, Guard { stop: &AtomicBool::new(false), free: |_| Ok(u64::MAX) }).await
}

async fn guarded(
    pool: &PgPool,
    blobs: &Blobs,
    dir: &Path,
    guard: Guard<'_>,
) -> TestResult<Result<Exported, FullExportError>> {
    let owner = testkit::active_principal(AgentId::parse(testkit::erasure::ADMIN)?, Role::Owner)?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let now = Timestamp::from_unix_micros(1_796_205_600_000_000)?;
    let done = export(&mut conn, blobs, &can_export_everything(&owner)?, dir, (None, guard), now).await;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(done)
}

async fn audited(pool: &PgPool) -> TestResult<Vec<String>> {
    let sql =
        "SELECT concat_ws('|', actor_id, details) FROM audit.audit_log WHERE action = 'data.exported' ORDER BY seq";
    Ok(sqlx::query_scalar(sql).fetch_all(pool).await?)
}

/// Les fichiers écrits portent toutes les lignes, avec leur nombre et leur empreinte dans le manifeste ; aucun secret.
#[tokio::test]
async fn ac_p2_t13_tables_written_with_counts_and_digests() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    let room = Room::new("tables")?;
    let dir = room.0.join("export");
    let done = run(&pool, &Blobs::default(), &dir).await??;
    let manifest: Value = serde_json::from_slice(&fs::read(dir.join("manifest.json"))?)?;
    assert_eq!(manifest["format"], "full-export-v1");
    let latest: i64 = sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations").fetch_one(&pool).await?;
    assert_eq!(manifest["schema_version"], latest);
    assert_eq!(manifest["audit"], Value::Null);
    assert_eq!(done.tables.len(), TABLES.len());
    for (table, noted) in done.tables.iter().zip(manifest["tables"].as_array().ok_or("tables")?) {
        let path = dir.join(format!("{}.jsonl", table.table));
        assert_eq!(u64::try_from(lines(&path)?.len())?, table.rows, "{}", table.table);
        assert_eq!(noted["rows"], table.rows);
        assert_eq!(noted["sha256"], store::blobs::sha256(&fs::read(&path)?).to_hex());
    }
    let messages = done.tables.iter().find(|table| table.table == "messages").ok_or("messages")?;
    let expected: i64 = sqlx::query_scalar("SELECT count(*) FROM messages").fetch_one(&pool).await?;
    assert!(expected > 0);
    assert_eq!(messages.rows, u64::try_from(expected)?);
    let mut expected: BTreeSet<String> = TABLES.iter().map(|table| format!("{}.jsonl", table.name)).collect();
    expected.extend(["manifest.json", "files.jsonl", "files"].map(str::to_owned));
    assert_eq!(names(&dir)?, expected, "aucune table laissée de côté");
    Ok(())
}

/// Premier octet (en hexadécimal) de chaque contenu copié : le jeu de données répète un octet par contenu.
async fn copied(pool: &PgPool, room: &Room, name: &str) -> TestResult<Vec<String>> {
    let dir = room.0.join(name);
    let done = run(pool, &Blobs::default(), &dir).await??;
    let found = names(&dir.join("files"))?;
    assert_eq!((done.files, done.missing), (found.len(), 0));
    for sha in &found {
        assert_eq!(&fs::read_to_string(dir.join("files").join(sha))?, sha, "rangé sous une autre empreinte");
    }
    Ok(found.iter().map(|sha| sha.chars().take(2).collect()).collect())
}

/// Chaque contenu encore gardé est copié sous son empreinte, et aucun contenu purgé ou effacé, source par source.
#[tokio::test]
async fn ac_p2_t13_only_kept_files_are_copied() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    let room = Room::new("gardes")?;
    assert_eq!(copied(&pool, &room, "tout").await?, ["01", "02", "04", "a1", "a2", "a3", "f1"]);
    // Deux bruts effacés que la base a retrouvés : 04 porte encore le message d'une personne non effacée.
    let raws = "INSERT INTO erased_raws (raw_sha256) VALUES (decode(repeat('02', 32), 'hex')), (decode(repeat('04', 32), 'hex'))";
    sqlx::query(raws).execute(&pool).await?;
    assert_eq!(copied(&pool, &room, "effaces").await?, ["01", "04", "a1", "a2", "a3", "f1"]);
    let purge = "INSERT INTO inbound_purges (inbound_id, reason, purged_at)
                 SELECT id, 'retention', now() FROM inbound_emails WHERE raw_sha256 = decode(repeat('01', 32), 'hex')";
    sqlx::query(purge).execute(&pool).await?;
    assert_eq!(copied(&pool, &room, "bruts").await?, ["04", "a1", "a2", "a3", "f1"]);
    sqlx::query("UPDATE attachments SET purged_at = now() WHERE filename LIKE 'nadia%'").execute(&pool).await?;
    assert_eq!(copied(&pool, &room, "jointes").await?, ["04", "a3", "f1"], "a3 sert encore à Karim");
    // Sans le garde-fou de la base, qui exige une demande fermée depuis longtemps.
    let purge = "SET LOCAL session_replication_role = replica; UPDATE reply_files SET purged_at = now()";
    sqlx::raw_sql(purge).execute(&pool).await?;
    assert_eq!(copied(&pool, &room, "envoyes").await?, ["04", "a3"]);
    // Un message dont l'email n'est pas au registre : son brut est gardé, il sort donc avec les autres (04 n'a plus de message).
    let outside =
        "UPDATE messages SET raw_blob_sha256 = decode(repeat('0c', 32), 'hex') WHERE body_text = 'karim-texte'";
    assert_eq!(sqlx::query(outside).execute(&pool).await?.rows_affected(), 1);
    assert_eq!(copied(&pool, &room, "hors-registre").await?, ["0c", "a3"]);
    Ok(())
}

/// Un contenu absent ou abîmé n'arrête pas l'export : `files.jsonl` et le bilan le disent.
#[tokio::test]
async fn ac_p2_t13_missing_files_are_told() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    let room = Room::new("manques")?;
    let dir = room.0.join("export");
    let blobs = Blobs { absent: Some(0x01), damaged: Some(0xf1), ..Blobs::default() };
    let done = run(&pool, &blobs, &dir).await??;
    assert_eq!((done.files, done.missing), (5, 2));
    let listed = lines(&dir.join("files.jsonl"))?;
    let states: Vec<_> = listed.iter().filter_map(|line| line["state"].as_str()).collect();
    assert_eq!(states, ["absent", "present", "present", "present", "present", "present", "damaged"]);
    assert_eq!(listed[0], serde_json::json!({ "sha256": "01".repeat(32), "state": "absent", "bytes": null }));
    assert_eq!(listed[1], serde_json::json!({ "sha256": "02".repeat(32), "state": "present", "bytes": 64 }));
    assert_eq!(names(&dir.join("files"))?.len(), 5);
    let manifest: Value = serde_json::from_slice(&fs::read(dir.join("manifest.json"))?)?;
    assert_eq!(manifest["files"], serde_json::json!({ "present": 5, "missing": 2 }));
    Ok(())
}

/// Une personne effacée pendant la copie des fichiers : rien ne paraît, ses données y seraient encore.
#[tokio::test]
async fn ac_p2_t13_erasure_during_the_export_refuses_it() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    let room = Room::new("efface")?;
    let blobs = Blobs { erase: Some(pool.connect_options().as_ref().clone()), ..Blobs::default() };
    let done = run(&pool, &blobs, &room.0.join("export")).await?;
    assert!(matches!(done, Err(FullExportError::ErasedMeanwhile)), "{done:?}");
    assert_eq!(names(&room.0)?, BTreeSet::new());
    assert_eq!(audited(&pool).await?, Vec::<String>::new());
    run(&pool, &Blobs::default(), &room.0.join("export")).await??;
    Ok(())
}

/// Le dossier paraît entier avec sa ligne d'audit, ou pas du tout ; jamais par-dessus un autre, jamais dans un dossier ouvert.
#[tokio::test]
async fn ac_p2_t13_export_is_whole_private_and_audited() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    let room = Room::new("dossier")?;
    let dir = room.0.join("export");
    let down = run(&pool, &Blobs { down: true, ..Blobs::default() }, &dir).await?;
    assert!(matches!(down, Err(FullExportError::Blobs)), "{down:?}");
    assert_eq!(names(&room.0)?, BTreeSet::new(), "rien ne reste d'un échec");
    assert_eq!(audited(&pool).await?, Vec::<String>::new());

    let done = run(&pool, &Blobs::default(), &dir).await??;
    assert_eq!(names(&room.0)?, BTreeSet::from(["export".to_owned()]));
    let line = [format!("{}|{{\"files\": {}, \"missing\": 0}}", testkit::erasure::ADMIN, done.files)];
    assert_eq!(audited(&pool).await?, line);
    for (path, mode) in [(dir.clone(), 0o700), (dir.join("files"), 0o700), (dir.join("messages.jsonl"), 0o600)] {
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, mode, "{}", path.display());
    }
    let again = run(&pool, &Blobs::default(), &dir).await?;
    assert!(matches!(again, Err(FullExportError::Folder(ExportError::Exists))), "{again:?}");
    fs::set_permissions(&room.0, fs::Permissions::from_mode(0o755))?;
    let open = run(&pool, &Blobs::default(), &room.0.join("autre")).await?;
    assert!(matches!(open, Err(FullExportError::Folder(ExportError::Parent))), "{open:?}");
    assert_eq!(audited(&pool).await?, line);
    Ok(())
}

/// D21 : ni un agent ni un administrateur n'exporte toutes les données.
#[test]
fn ac_p2_t13_full_export_is_owner_only() -> TestResult {
    let id = AgentId::parse(testkit::erasure::ADMIN)?;
    for role in [Role::Viewer, Role::Agent, Role::Admin] {
        assert!(can_export_everything(&testkit::active_principal(id, role)?).is_err(), "{role:?}");
    }
    assert!(can_export_everything(&testkit::active_principal(id, Role::Owner)?).is_ok());
    Ok(())
}

/// Un contenu que le disque ne lit plus n'arrête pas l'export ; un stockage dont rien ne se lit, si.
#[tokio::test]
async fn ac_p2_t13_one_unreadable_file_does_not_stop_the_export() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    let room = Room::new("illisible")?;
    let dir = room.0.join("export");
    let done = run(&pool, &Blobs { unreadable: Some(0x02), ..Blobs::default() }, &dir).await??;
    assert_eq!((done.files, done.missing), (6, 1));
    let line = serde_json::json!({ "sha256": "02".repeat(32), "state": "unreadable", "bytes": null });
    assert_eq!(lines(&dir.join("files.jsonl"))?[1], line);
    // Des fichiers tous perdus ne sont pas une panne : la base part quand même, et l'export le dit.
    let lost = run(&pool, &Blobs { empty: true, ..Blobs::default() }, &room.0.join("perdus")).await??;
    assert_eq!((lost.files, lost.missing), (0, 7));
    Ok(())
}

/// Trop peu de place, place illisible ou service qui s'arrête : rien ne paraît, rien ne reste, rien au journal.
#[tokio::test]
async fn ac_p2_t13_export_stops_before_filling_the_disk() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    let room = Room::new("place")?;
    let (go, stop) = (AtomicBool::new(false), AtomicBool::new(true));
    let run = async |guard: Guard<'_>| guarded(&pool, &Blobs::default(), &room.0.join("export"), guard).await;
    let full = run(Guard { stop: &go, free: |_| Ok(domain::limits::FULL_EXPORT_FREE_MIN_BYTES) }).await?;
    assert!(matches!(full, Err(FullExportError::NoRoom)), "{full:?}");
    let blind = run(Guard { stop: &go, free: |_| Err(std::io::Error::other("illisible")) }).await?;
    assert!(matches!(blind, Err(FullExportError::Files(_))), "{blind:?}");
    let stopped = run(Guard { stop: &stop, free: |_| Ok(u64::MAX) }).await?;
    assert!(matches!(stopped, Err(FullExportError::Stopped)), "{stopped:?}");
    assert_eq!(names(&room.0)?, BTreeSet::new());
    assert_eq!(audited(&pool).await?, Vec::<String>::new());
    // La vraie mesure : un nombre plausible, et une erreur pour un dossier absent.
    assert!(free_bytes(&room.0)? > 0);
    assert!(free_bytes(&room.0.join("absent")).is_err());
    Ok(())
}

/// Le journal d'audit joint se vérifie hors de la base avec la clé tirée du secret du serveur, et avec elle seule.
#[tokio::test]
async fn ac_p2_t13_signed_audit_log_is_part_of_the_export() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    let room = Room::new("journal")?;
    // Une première copie laisse une ligne au journal.
    run(&pool, &Blobs::default(), &room.0.join("avant")).await??;
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM audit.audit_log").fetch_one(&pool).await?;
    assert!(rows > 0);
    let (secret, dir) = ("5a".repeat(32), room.0.join("export"));
    let key = AuditExportKey::derive_from_hex(&format!("{secret}\n"))?;
    let owner = testkit::active_principal(AgentId::parse(testkit::erasure::ADMIN)?, Role::Owner)?;
    let (mut rw, mut ro) = (pool.acquire().await?, pool.acquire().await?);
    sqlx::query("SET ROLE app_rw").execute(&mut *rw).await?;
    sqlx::query("SET ROLE app_ro").execute(&mut *ro).await?;
    let (go, now) = (AtomicBool::new(false), Timestamp::from_unix_micros(1_796_205_600_000_000)?);
    let guard = Guard { stop: &go, free: |_| Ok(u64::MAX) };
    let journal = Some(Journal { conn: &mut ro, key: &key, part_bytes: domain::limits::AUDIT_EXPORT_MAX_BYTES });
    let cap = can_export_everything(&owner)?;
    let done = export(&mut rw, &Blobs::default(), &cap, &dir, (journal, guard), now).await?;
    assert_eq!(done.audit, Some(u64::try_from(rows)?));
    let file = fs::read_to_string(dir.join("audit-000001.jsonl"))?;
    let verified = verify_export(&file, &key, &[0; 32])?;
    assert!(verified.complete && i64::try_from(verified.rows)? == rows);
    let raw = AuditExportKey::from_bytes(&[0x5a; 32])?;
    assert!(verify_export(&file, &raw, &[0; 32]).is_err(), "la clé est une sous-clé, pas le secret");
    let manifest: Value = serde_json::from_slice(&fs::read(dir.join("manifest.json"))?)?;
    assert_eq!(manifest["audit"], serde_json::json!({ "rows": rows, "kid": key.kid() }));
    let on_disk: u64 = {
        let sizes = |dir: &Path| -> std::io::Result<u64> {
            fs::read_dir(dir)?.map(|e| e?.metadata().map(|m| if m.is_file() { m.len() } else { 0 })).sum()
        };
        sizes(&dir)? + sizes(&dir.join("files"))? - fs::metadata(dir.join("manifest.json"))?.len()
    };
    assert_eq!(done.bytes, on_disk);
    assert!(audited(&pool).await?[1].contains(&format!("\"audit_rows\": {rows}")));
    for refused in ["", "5a5a", "pas de l'hexadécimal"] {
        assert!(AuditExportKey::derive_from_hex(refused).is_err(), "{refused}");
    }

    // Un long journal se coupe en fichiers qui se suivent, sans ligne perdue ni répétée.
    sqlx::query(
        "SELECT audit.audit_append('system', NULL, 'tag.created', NULL, NULL, '{}'::jsonb) FROM generate_series(1, 30)",
    )
    .execute(&pool)
    .await?;
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM audit.audit_log").fetch_one(&pool).await?;
    let (guard, dir) = (Guard { stop: &go, free: |_| Ok(u64::MAX) }, room.0.join("long"));
    let journal = Some(Journal { conn: &mut ro, key: &key, part_bytes: 4_096 });
    let done = export(&mut rw, &Blobs::default(), &cap, &dir, (journal, guard), now).await?;
    assert_eq!(done.audit, Some(u64::try_from(rows)?));
    let (mut anchor, mut read, mut complete, mut part) = ([0; 32], 0, false, 0);
    while !complete {
        part += 1;
        let file = fs::read_to_string(dir.join(format!("audit-{part:06}.jsonl")))?;
        let verified = verify_export(&file, &key, &anchor)?;
        (anchor, read, complete) = (verified.last_hash, read + verified.rows, verified.complete);
    }
    assert!(part > 2 && i64::try_from(read)? == rows, "{part} fichiers, {read} lignes");
    assert!(!dir.join(format!("audit-{:06}.jsonl", part + 1)).exists());

    // Une ligne plus grosse qu'un fichier : erreur, jamais une boucle sans fin.
    let (guard, dir) = (Guard { stop: &go, free: |_| Ok(u64::MAX) }, room.0.join("trop-petit"));
    let journal = Some(Journal { conn: &mut ro, key: &key, part_bytes: 1 });
    let stuck = export(&mut rw, &Blobs::default(), &cap, &dir, (journal, guard), now).await;
    assert!(matches!(stuck, Err(FullExportError::Store(_))), "{stuck:?}");
    Ok(())
}
