//! P2-T13 : export complet de portabilité (SPEC F-GDPR-3). Aucune table oubliée.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

use domain::authz::can_export_everything;
use domain::ports::{BlobError, BlobStore, RawSha256};
use domain::{AgentId, Role, Timestamp};
use serde_json::Value;
use sqlx::PgPool;
use store::contact_export::ExportError;
use store::full_export::{Exported, FullExportError, LEFT_OUT, TABLES, export};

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
}

impl BlobStore for Blobs {
    fn put(&self, _: &[u8]) -> Result<RawSha256, BlobError> {
        Err(BlobError::Unavailable)
    }
    fn get(&self, key: RawSha256) -> Result<Option<Vec<u8>>, BlobError> {
        let first = Some(key.as_bytes()[0]);
        match () {
            () if self.down => Err(BlobError::Unavailable),
            () if self.damaged == first => Err(BlobError::Corrupted),
            () if self.absent == first => Ok(None),
            () => Ok(Some(key.to_hex().into_bytes())),
        }
    }
    fn delete(&self, _: RawSha256) -> Result<(), BlobError> {
        Err(BlobError::Unavailable)
    }
}

/// L'export comme le ferait le propriétaire, sous le rôle de l'application.
async fn run(pool: &PgPool, blobs: &Blobs, dir: &Path) -> TestResult<Result<Exported, FullExportError>> {
    let owner = testkit::active_principal(AgentId::parse(testkit::erasure::ADMIN)?, Role::Owner)?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let now = Timestamp::from_unix_micros(1_796_205_600_000_000)?;
    let done = export(&mut conn, blobs, &can_export_everything(&owner)?, dir, now).await;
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

/// Chaque contenu encore gardé est copié sous son empreinte ; un contenu purgé ne l'est pas, un absent ou un abîmé est dit.
#[tokio::test]
async fn ac_p2_t13_kept_files_copied_and_the_missing_told() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    let room = Room::new("files")?;
    let whole = room.0.join("entier");
    let done = run(&pool, &Blobs::default(), &whole).await??;
    let all = names(&whole.join("files"))?;
    assert!(all.len() > 2, "{all:?}");
    assert_eq!((done.files, done.missing), (all.len(), 0));
    for name in &all {
        assert_eq!(&fs::read_to_string(whole.join("files").join(name))?, name);
    }
    let raws: Vec<String> =
        sqlx::query_scalar("SELECT encode(raw_sha256, 'hex') FROM inbound_emails WHERE status = 'stored'")
            .fetch_all(&pool)
            .await?;
    let attached: Vec<String> =
        sqlx::query_scalar("SELECT encode(blob_sha256, 'hex') FROM attachments WHERE purged_at IS NULL")
            .fetch_all(&pool)
            .await?;
    assert!(!raws.is_empty() && !attached.is_empty());
    assert!(raws.iter().chain(&attached).all(|sha| all.contains(sha)), "{all:?}");

    let first = |name: Option<&String>| -> TestResult<u8> { Ok(u8::from_str_radix(&name.ok_or("nom")?[..2], 16)?) };
    let (absent, damaged) = (first(all.first())?, first(all.last())?);
    assert_ne!(absent, damaged);
    let holed = room.0.join("troue");
    let blobs = Blobs { absent: Some(absent), damaged: Some(damaged), down: false };
    let done = run(&pool, &blobs, &holed).await??;
    let listed = lines(&holed.join("files.jsonl"))?;
    let count = |state: &str| listed.iter().filter(|line| line["state"] == state).count();
    assert!(count("absent") > 0 && count("damaged") > 0);
    assert_eq!((done.files, done.missing), (count("present"), count("absent") + count("damaged")));
    assert_eq!(listed.len(), all.len());
    assert_eq!(names(&holed.join("files"))?.len(), done.files);
    let manifest: Value = serde_json::from_slice(&fs::read(holed.join("manifest.json"))?)?;
    assert_eq!(manifest["files"], serde_json::json!({ "present": done.files, "missing": done.missing }));

    sqlx::query("UPDATE attachments SET purged_at = now()").execute(&pool).await?;
    let purged = room.0.join("purge");
    run(&pool, &Blobs::default(), &purged).await??;
    let left = names(&purged.join("files"))?;
    assert!(left.len() < all.len());
    assert!(raws.iter().all(|sha| left.contains(sha)));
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
    let line = format!("{}|{{\"files\": {}, \"missing\": 0}}", testkit::erasure::ADMIN, done.files);
    assert_eq!(audited(&pool).await?, [line.clone()]);
    for (path, mode) in [(dir.clone(), 0o700), (dir.join("files"), 0o700), (dir.join("messages.jsonl"), 0o600)] {
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, mode, "{}", path.display());
    }
    let again = run(&pool, &Blobs::default(), &dir).await?;
    assert!(matches!(again, Err(FullExportError::Folder(ExportError::Exists))), "{again:?}");
    fs::set_permissions(&room.0, fs::Permissions::from_mode(0o755))?;
    let open = run(&pool, &Blobs::default(), &room.0.join("autre")).await?;
    assert!(matches!(open, Err(FullExportError::Folder(ExportError::Parent))), "{open:?}");
    assert_eq!(audited(&pool).await?, [line]);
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
