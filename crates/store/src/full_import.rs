//! Import d'un export complet (P2-T13c, SPEC F-GDPR-3) dans une base neuve : les lignes et les fichiers écrits par
//! `store::full_export`, remis par la commande du serveur `app import-all`, avant d'inviter un premier compte.
//!
//! Une seule transaction, sous le rôle `migrator`, propriétaire des tables : les déclencheurs et les clés étrangères sont
//! suspendus le temps de poser les lignes (certains refusent une ligne telle quelle, ou en écrivent d'autres), puis remis,
//! et PostgreSQL revérifie alors chaque clé étrangère sur toutes les lignes. Tout est refusé si un fichier n'a pas
//! l'empreinte ou le nombre de lignes du manifeste. Ces empreintes montrent un dossier abîmé, pas un dossier falsifié :
//! il vaut une sauvegarde, à garder et à transporter comme elle.
//!
//! **Rien de ce qui attendait un envoi ne part après l'import** : l'ancien serveur l'a peut-être envoyé depuis. Les
//! boîtes arrivent en marche parallèle ; `app mailbox-send-mode` rallume l'envoi, une fois l'ancien serveur arrêté.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditValue};
use domain::authz::CanImportEverything;
use domain::ports::{BlobError, BlobStore, RawSha256};
use domain::{Timestamp, limits};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection};

use crate::audit;
use crate::blobs::sha256;
use crate::conversation::RepoError;
use crate::full_export::{FORMAT, TABLES, Table};
use crate::setup::{self, MIGRATOR, SetupError};

#[derive(Debug, thiserror::Error)]
pub enum FullImportError {
    #[error("lecture du dossier impossible ({0})")]
    Files(ErrorKind),
    #[error("le dossier de l'export est ouvert à d'autres (0700 attendu), ou n'est pas un dossier")]
    Folder,
    #[error("manifeste absent, illisible ou d'un autre format")]
    Manifest,
    #[error("export fait par une autre version de l'outil : importer avec la même version, puis mettre à jour")]
    Version,
    #[error("la base n'est pas vide (table {0}) : importer dans une base neuve, avant d'inviter un premier compte")]
    NotEmpty(String),
    #[error("{0} : abîmé ou incomplet, rien n'est importé")]
    Damaged(String),
    #[error("stockage des contenus indisponible")]
    Blobs,
    #[error(transparent)]
    Setup(#[from] SetupError),
    #[error(transparent)]
    Store(#[from] RepoError),
    #[error(transparent)]
    Audit(#[from] audit::AuditStoreError),
}

impl From<sqlx::Error> for FullImportError {
    fn from(error: sqlx::Error) -> Self {
        Self::Store(error.into())
    }
}

impl From<std::io::Error> for FullImportError {
    fn from(error: std::io::Error) -> Self {
        Self::Files(error.kind())
    }
}

/// Bilan d'un import.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Imported {
    pub rows: u64,
    pub files: u64,
    /// Contenus que l'export disait déjà absents ou abîmés.
    pub missing: u64,
    /// Envois qui attendaient, et qui ne partiront pas.
    pub held: u64,
}

/// Suspend les déclencheurs et les clés étrangères. Les noms viennent du catalogue, écrits par `format('%I')`. Les verrous
/// pris (`ACCESS EXCLUSIVE`) durent jusqu'à la fin : personne ne lit ni n'écrit pendant l'import. Une clé déclarée
/// `NOT VALID` (jamais vérifiée sur ses anciennes lignes) reste en service : la remettre la vérifierait, et la changerait.
/// La migration 0025 tolère de même d'anciennes lignes d'envoi sans message : sa règle est remise telle quelle ensuite.
const SUSPEND: &str = "DO $$ DECLARE r record; BEGIN
  FOR r IN SELECT c.relname FROM pg_class c WHERE c.relnamespace = 'public'::regnamespace AND c.relkind = 'r'
              AND c.relname <> '_sqlx_migrations' ORDER BY 1 LOOP
    EXECUTE format('ALTER TABLE public.%I DISABLE TRIGGER USER', r.relname);
  END LOOP;
  FOR r IN SELECT c.relname, k.conname FROM pg_constraint k JOIN pg_class c ON c.oid = k.conrelid
            WHERE c.relnamespace = 'public'::regnamespace AND k.contype = 'f' AND k.convalidated ORDER BY 1, 2 LOOP
    EXECUTE format('ALTER TABLE public.%I ALTER CONSTRAINT %I NOT ENFORCED', r.relname, r.conname);
  END LOOP;
END $$; ALTER TABLE outbox DROP CONSTRAINT outbox_send_email_message_link";

/// Remet tout, et vérifie chaque clé étrangère sur toutes les lignes.
const RESUME: &str = "DO $$ DECLARE r record; BEGIN
  FOR r IN SELECT c.relname, k.conname FROM pg_constraint k JOIN pg_class c ON c.oid = k.conrelid
            WHERE c.relnamespace = 'public'::regnamespace AND k.contype = 'f' AND NOT k.conenforced ORDER BY 1, 2 LOOP
    EXECUTE format('ALTER TABLE public.%I ALTER CONSTRAINT %I ENFORCED', r.relname, r.conname);
  END LOOP;
  FOR r IN SELECT c.relname FROM pg_class c WHERE c.relnamespace = 'public'::regnamespace AND c.relkind = 'r'
              AND c.relname <> '_sqlx_migrations' ORDER BY 1 LOOP
    EXECUTE format('ALTER TABLE public.%I ENABLE TRIGGER USER', r.relname);
  END LOOP;
END $$;
ALTER TABLE outbox ADD CONSTRAINT outbox_send_email_message_link CHECK (kind <> 'send_email' OR message_id IS NOT NULL) NOT VALID;
SET CONSTRAINTS ALL IMMEDIATE";

/// Retient la première table qui a une ligne, hors les réglages que les migrations posent (une ligne chacun) et le relevé
/// d'empreintes de l'audit, que ce serveur a pu commencer avec son propre journal.
const FIND_ROWS: &str = "DO $$ DECLARE r record; found boolean; BEGIN
  PERFORM set_config('waqf.import_not_empty', '', true);
  FOR r IN SELECT c.relname FROM pg_class c WHERE c.relnamespace = 'public'::regnamespace AND c.relkind = 'r'
              AND c.relname NOT IN ('_sqlx_migrations', 'audit_anchors', 'team_settings', 'service_settings', 'role_rights', 'bot_live') ORDER BY 1 LOOP
    EXECUTE format('SELECT EXISTS (SELECT 1 FROM public.%I)', r.relname) INTO found;
    IF found THEN PERFORM set_config('waqf.import_not_empty', r.relname, true); EXIT; END IF;
  END LOOP;
END $$";

/// Les réglages posés par les migrations laissent la place à ceux de l'export.
const DROP_SEEDS: &str =
    "DELETE FROM team_settings; DELETE FROM service_settings; DELETE FROM role_rights; DELETE FROM bot_live";

/// Les compteurs repartent après la dernière ligne importée (`setval` ignore une table vide).
const COUNTERS: &str = "SELECT setval('public.conversation_number_seq', (SELECT max(number) FROM conversations));
SELECT setval('public.bot_draft_ops_id_seq', (SELECT max(id) FROM bot_draft_ops));
SELECT setval('public.bot_discarded_id_seq', (SELECT max(id) FROM bot_discarded));
SELECT setval('public.article_feedback_id_seq', (SELECT max(id) FROM article_feedback))";

/// Arrête tout ce qui attendait, et rend le nombre de lignes. Un email déjà confié au travailleur d'envoi (bail) est
/// peut-être parti : sa ligne reste telle quelle, et le travailleur la finira en « résultat inconnu » sans jamais la
/// renvoyer (EMAIL §4.4), comme après une panne. Une copie dans « Envoyés », elle, serait reprise : arrêtée aussi.
const HOLD: &str = "WITH held AS (
    UPDATE outbox SET cancelled_at = t.now, lease_until = NULL,
           held_at = CASE WHEN kind IN ('send_email', 'ack_email') THEN t.now END
      FROM (SELECT 'epoch'::timestamptz + $1 * interval '1 microsecond' AS now) t
     WHERE sent_at IS NULL AND cancelled_at IS NULL AND dead_at IS NULL
       AND (lease_until IS NULL OR kind NOT IN ('send_email', 'ack_email', 'notify_agent'))
    RETURNING kind, message_id),
  told AS (UPDATE messages m SET delivery = 'held' FROM held
            WHERE held.kind = 'send_email' AND m.id = held.message_id AND m.delivery = 'queued')
  SELECT count(*) FROM held";

/// Ce qui dépendait de l'ancien serveur : l'envoi (coupé), et la liste des effacements gardée hors de la base, à réécrire
/// ici en entier par la tâche `effacement`.
const SETTLE: &str = "UPDATE mailboxes SET send_mode = 'parallel';
UPDATE contact_erasures SET listed_at = NULL;
UPDATE erased_raws SET listed_at = NULL";

/// Remet l'export `dir` dans la base de `conn` (rôle `migrator`) et ses contenus dans `blobs`. `app` est une connexion à
/// la même base sous le rôle de l'application, le seul à écrire au journal d'audit : la ligne `data.imported` est validée
/// juste avant l'import. Un échec ne laisse rien en base ; des contenus peuvent rester rangés, réécrits à l'identique par
/// un nouvel essai. Les lectures et écritures de fichiers bloquent le fil.
pub async fn import<B: BlobStore + ?Sized>(
    conn: &mut PgConnection,
    app: &mut PgConnection,
    blobs: &B,
    _cap: &CanImportEverything,
    dir: &Path,
    now: Timestamp,
) -> Result<Imported, FullImportError> {
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
        return Err(FullImportError::Folder);
    }
    let manifest = Manifest::read(dir)?;
    let mut rows = 0_u64;
    for (table, noted) in TABLES.iter().zip(&manifest.tables) {
        check_file(dir, table, noted)?;
        rows = rows.saturating_add(noted.rows);
    }
    let mut tx = conn.begin().await?;
    check_base(&mut tx).await?;
    sqlx::raw_sql(SUSPEND).execute(&mut *tx).await?;
    sqlx::raw_sql(FIND_ROWS).execute(&mut *tx).await?;
    let full: String =
        sqlx::query_scalar("SELECT current_setting('waqf.import_not_empty')").fetch_one(&mut *tx).await?;
    if !full.is_empty() {
        return Err(FullImportError::NotEmpty(full));
    }
    sqlx::raw_sql(DROP_SEEDS).execute(&mut *tx).await?;
    for table in TABLES {
        load(&mut tx, dir, table).await?;
    }
    sqlx::raw_sql(COUNTERS).execute(&mut *tx).await?;
    let held: i64 = sqlx::query_scalar(HOLD).bind(now.as_unix_micros()).fetch_one(&mut *tx).await?;
    let held = u64::try_from(held).map_err(|_| RepoError::Corrupt)?;
    sqlx::raw_sql(SETTLE).execute(&mut *tx).await?;
    sqlx::raw_sql(RESUME).execute(&mut *tx).await?;
    let (files, missing) = copy_files(blobs, dir)?;
    if (files, missing) != (manifest.files, manifest.missing) {
        return Err(damaged("files.jsonl"));
    }
    let done = Imported { rows, files, missing, held };
    record(app, &done).await?;
    tx.commit().await?;
    Ok(done)
}

/// Le bon rôle, et une base à la version de ce binaire, celle de l'export (`Manifest::read`).
async fn check_base(tx: &mut PgConnection) -> Result<(), FullImportError> {
    let user: String = sqlx::query_scalar("SELECT current_user::text").fetch_one(&mut *tx).await?;
    if user != "migrator" {
        return Err(SetupError::NotMigrator.into());
    }
    setup::bound(tx, "lock_timeout", limits::DB_MIGRATE_LOCK_TIMEOUT).await?;
    let version: Option<i64> =
        sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations").fetch_one(&mut *tx).await?;
    if version == latest() { Ok(()) } else { Err(FullImportError::Version) }
}

fn latest() -> Option<i64> {
    MIGRATOR.iter().map(|migration| migration.version).max()
}

fn damaged(name: &str) -> FullImportError {
    FullImportError::Damaged(name.to_owned())
}

/// Ce que le manifeste annonce, table par table dans l'ordre de `TABLES`.
struct Manifest {
    tables: Vec<Noted>,
    files: u64,
    missing: u64,
}

struct Noted {
    rows: u64,
    sha256: String,
}

impl Manifest {
    fn read(dir: &Path) -> Result<Self, FullImportError> {
        let bytes = read_bounded(&dir.join("manifest.json"), limits::FULL_IMPORT_MANIFEST_MAX_BYTES)?;
        let bytes = bytes.ok_or(FullImportError::Manifest)?;
        let json: Value = serde_json::from_slice(&bytes).map_err(|_| FullImportError::Manifest)?;
        if json.get("format").and_then(Value::as_str) != Some(FORMAT) {
            return Err(FullImportError::Manifest);
        }
        if json.get("schema_version").and_then(Value::as_i64) != latest() {
            return Err(FullImportError::Version);
        }
        Self::parse(&json).ok_or(FullImportError::Manifest)
    }

    fn parse(json: &Value) -> Option<Self> {
        let listed = json.get("tables")?.as_array()?;
        if listed.len() != TABLES.len() {
            return None;
        }
        let noted = |(table, noted): (&Table, &Value)| {
            let same = noted.get("table")?.as_str()? == table.name;
            let sha256 = noted.get("sha256")?.as_str()?.to_owned();
            same.then_some(Noted { rows: noted.get("rows")?.as_u64()?, sha256 })
        };
        let files = json.get("files")?;
        Some(Self {
            tables: TABLES.iter().zip(listed).map(noted).collect::<Option<_>>()?,
            files: files.get("present")?.as_u64()?,
            missing: files.get("missing")?.as_u64()?,
        })
    }
}

/// Compare un fichier au manifeste, avant d'en poser la moindre ligne : une ligne abîmée ferait écrire son contenu par
/// PostgreSQL dans son propre journal.
fn check_file(dir: &Path, table: &Table, noted: &Noted) -> Result<(), FullImportError> {
    let name = format!("{}.jsonl", table.name);
    let mut lines = Lines::open(&dir.join(&name))?;
    let (mut hash, mut rows) = (Sha256::new(), 0_u64);
    while let Some(line) = lines.next(limits::FULL_IMPORT_LINE_MAX_BYTES)? {
        hash.update(&line);
        rows = rows.saturating_add(1);
    }
    let read = RawSha256::from_bytes(hash.finalize().into()).to_hex();
    if rows == noted.rows && read == noted.sha256 { Ok(()) } else { Err(damaged(&name)) }
}

/// Pose les lignes d'une table, chacune relue à l'identique.
async fn load(tx: &mut PgConnection, dir: &Path, table: &Table) -> Result<(), FullImportError> {
    let name = format!("{}.jsonl", table.name);
    let mut lines = Lines::open(&dir.join(&name))?;
    while let Some(line) = lines.next(limits::FULL_IMPORT_LINE_MAX_BYTES)? {
        let line = String::from_utf8(line).map_err(|_| damaged(&name))?;
        let same: Option<bool> = sqlx::query_scalar(table.insert).bind(line).fetch_one(&mut *tx).await?;
        if same != Some(true) {
            return Err(damaged(&name));
        }
    }
    Ok(())
}

/// Range chaque contenu présent sous son empreinte, et compte les présents et les manquants de `files.jsonl`.
fn copy_files<B: BlobStore + ?Sized>(blobs: &B, dir: &Path) -> Result<(u64, u64), FullImportError> {
    let mut lines = Lines::open(&dir.join("files.jsonl"))?;
    let (mut files, mut missing) = (0_u64, 0_u64);
    while let Some(line) = lines.next(limits::FULL_IMPORT_MANIFEST_MAX_BYTES)? {
        let line: Value = serde_json::from_slice(&line).map_err(|_| damaged("files.jsonl"))?;
        let field = |name: &str| line.get(name).and_then(Value::as_str);
        if field("state") != Some("present") {
            missing = missing.saturating_add(1);
            continue;
        }
        // Relue avant de devenir un nom de fichier : 64 chiffres hexadécimaux, donc jamais un chemin.
        let sha = field("sha256").and_then(parse_sha).ok_or_else(|| damaged("files.jsonl"))?;
        let name = format!("files/{}", sha.to_hex());
        let content = read_bounded(&dir.join(&name), limits::MAX_RAW_EMAIL_BYTES)?.ok_or_else(|| damaged(&name))?;
        // Avant de ranger : `put` classerait un contenu abîmé sous une autre empreinte.
        if sha256(&content) != sha {
            return Err(damaged(&name));
        }
        blobs.put(&content).map_err(|_: BlobError| FullImportError::Blobs)?;
        files = files.saturating_add(1);
    }
    Ok((files, missing))
}

fn parse_sha(hex: &str) -> Option<RawSha256> {
    let bytes = data_encoding::HEXLOWER.decode(hex.as_bytes()).ok()?;
    Some(RawSha256::from_bytes(bytes.try_into().ok()?))
}

/// La ligne d'audit : des nombres seulement.
async fn record(app: &mut PgConnection, done: &Imported) -> Result<(), FullImportError> {
    let corrupt = |_| RepoError::Corrupt;
    let mut details = AuditDetails::new();
    for (name, count) in [("rows", done.rows), ("files", done.files), ("missing", done.missing), ("held", done.held)] {
        let count = i64::try_from(count).map_err(|_| RepoError::Corrupt)?;
        details.insert(AuditCode::from_static(name).map_err(corrupt)?, AuditValue::Int(count)).map_err(corrupt)?;
    }
    let entry = AuditEntry {
        actor: AuditActor::System,
        action: AuditCode::from_static("data.imported").map_err(corrupt)?,
        target: None,
        ip_hash: None,
        details,
    };
    let mut tx = app.begin().await?;
    audit::append(&mut tx, &entry).await?;
    Ok(tx.commit().await?)
}

/// Le contenu d'un fichier ; `None` s'il dépasse `max`.
fn read_bounded(path: &Path, max: usize) -> Result<Option<Vec<u8>>, FullImportError> {
    let mut content = Vec::new();
    File::open(path)?.take(one_more(max)).read_to_end(&mut content)?;
    Ok((content.len() <= max).then_some(content))
}

fn one_more(max: usize) -> u64 {
    u64::try_from(max).unwrap_or(u64::MAX).saturating_add(1)
}

/// Un fichier lu ligne par ligne, fin de ligne comprise.
struct Lines(BufReader<File>);

impl Lines {
    fn open(path: &Path) -> Result<Self, FullImportError> {
        Ok(Self(BufReader::new(File::open(path)?)))
    }

    /// Une ligne de plus de `max` octets, ou coupée avant sa fin, arrête l'import.
    fn next(&mut self, max: usize) -> Result<Option<Vec<u8>>, FullImportError> {
        let mut line = Vec::new();
        (&mut self.0).take(one_more(max)).read_until(b'\n', &mut line)?;
        match line.last() {
            None => Ok(None),
            Some(b'\n') if line.len() <= max => Ok(Some(line)),
            Some(_) => Err(damaged("ligne trop longue ou coupée")),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{FullImportError, Lines, one_more, read_bounded};

    /// Les bornes de lecture sont exactes ; une ligne trop longue ou coupée est refusée, jamais tronquée.
    #[test]
    fn ac_p2_t13_import_reads_within_exact_bounds() -> Result<(), Box<dyn std::error::Error>> {
        let path = std::env::temp_dir().join(format!("waqf-import-bornes-{}", std::process::id()));
        fs::write(&path, "abc\nde\n")?;
        assert_eq!(read_bounded(&path, 7)?, Some(b"abc\nde\n".to_vec()));
        assert_eq!(read_bounded(&path, 6)?, None);
        let mut lines = Lines::open(&path)?;
        assert_eq!(lines.next(4)?, Some(b"abc\n".to_vec()));
        assert_eq!(lines.next(4)?, Some(b"de\n".to_vec()));
        assert_eq!(lines.next(4)?, None);
        assert!(matches!(Lines::open(&path)?.next(3), Err(FullImportError::Damaged(_))));
        fs::write(&path, "abc")?;
        assert!(matches!(Lines::open(&path)?.next(4), Err(FullImportError::Damaged(_))));
        assert_eq!(one_more(4), 5);
        Ok(fs::remove_file(&path)?)
    }
}
