//! Export complet de portabilité (P2-T13, SPEC F-GDPR-3, D21) : les tables de l'outil, une par fichier JSONL, lues dans un
//! seul instantané, les contenus rangés (emails bruts, fichiers), puis un manifeste. L'import et l'écran du propriétaire
//! viennent dans les lots suivants.
//!
//! Chaque table de la base est soit dans `TABLES`, soit dans `LEFT_OUT` avec sa raison : un test compare ces listes au
//! catalogue de PostgreSQL, pour qu'une table ajoutée plus tard ne soit jamais oubliée en silence.

use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{BufWriter, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditValue};
use domain::authz::CanExportEverything;
use domain::ports::{BlobError, BlobStore, RawSha256};
use domain::{Timestamp, limits};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection};

use crate::attachments::sha_of;
use crate::audit;
use crate::contact_export::{Bounds, ExportError, Folder, Output, Target};
use crate::conversation::RepoError;
use crate::setup::MIGRATOR;

#[derive(Debug, thiserror::Error)]
pub enum FullExportError {
    #[error("écriture d'un fichier impossible ({0})")]
    Files(ErrorKind),
    #[error("stockage des contenus illisible")]
    Blobs,
    #[error("trop de contenus pour un export : rien n'est écrit")]
    TooLarge,
    #[error("une personne a été effacée pendant l'export : rien n'est écrit, à relancer")]
    ErasedMeanwhile,
    #[error(transparent)]
    Folder(#[from] ExportError),
    #[error(transparent)]
    Store(#[from] RepoError),
    #[error(transparent)]
    Audit(#[from] audit::AuditStoreError),
}

impl From<sqlx::Error> for FullExportError {
    fn from(error: sqlx::Error) -> Self {
        Self::Store(error.into())
    }
}

impl From<std::io::Error> for FullExportError {
    fn from(error: std::io::Error) -> Self {
        Self::Files(error.kind())
    }
}

/// Une table exportée. La requête est écrite en entier ici : aucun nom n'est jamais collé dans du SQL.
#[derive(Debug, Clone, Copy)]
pub struct Table {
    pub name: &'static str,
    open: &'static str,
}

/// Tables laissées de côté, et pourquoi.
pub const LEFT_OUT: &[(&str, &str)] = &[
    ("agent_invitations", "secret : lien d'invitation, propre à cette adresse du service"),
    ("agent_passkeys", "clé d'accès liée au domaine du service : à refaire après un déménagement"),
    ("agent_recovery_codes", "secret : codes de secours"),
    ("bot_approvals", "éphémère : accords en attente de la version suivante"),
    ("canary_probes", "éphémère : sondes de l'email canari"),
    ("contact_form_challenges", "éphémère : défis du formulaire"),
    ("contact_form_replies", "éphémère : anti-doublon du formulaire"),
    ("presence", "éphémère : qui regarde quelle demande"),
    ("sessions", "secret : sessions ouvertes"),
    ("tracking_tokens", "secret : liens de suivi, propres à cette adresse du service"),
];

/// Ordre : une table vient après celles qu'elle cite, autant que possible.
pub const TABLES: &[Table] = &[
    Table {
        name: "agents",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.agents t",
    },
    Table {
        name: "agent_sponsors",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.agent_sponsors t",
    },
    Table {
        name: "agent_grants",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.agent_grants t",
    },
    Table {
        name: "teams",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.teams t",
    },
    Table {
        name: "team_members",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.team_members t",
    },
    Table {
        name: "team_settings",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.team_settings t",
    },
    Table {
        name: "service_settings",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.service_settings t",
    },
    Table {
        name: "settings",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.settings t",
    },
    Table {
        name: "mailboxes",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.mailboxes t",
    },
    Table {
        name: "contacts",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.contacts t",
    },
    Table {
        name: "contact_emails",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.contact_emails t",
    },
    Table {
        name: "contact_erasures",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.contact_erasures t",
    },
    Table {
        name: "erased_raws",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.erased_raws t",
    },
    Table {
        name: "erasure_blobs",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.erasure_blobs t",
    },
    Table {
        name: "erasure_followups",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.erasure_followups t",
    },
    Table {
        name: "conversations",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.conversations t",
    },
    Table {
        name: "tags",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.tags t",
    },
    Table {
        name: "conversation_tags",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.conversation_tags t",
    },
    Table {
        name: "tag_proposals",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.tag_proposals t",
    },
    Table {
        name: "catalogue_items",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.catalogue_items t",
    },
    Table {
        name: "routing_rules",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.routing_rules t",
    },
    Table {
        name: "routing_shares",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.routing_shares t",
    },
    Table {
        name: "messages",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.messages t",
    },
    Table {
        name: "note_mentions",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.note_mentions t",
    },
    Table {
        name: "conversation_events",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.conversation_events t",
    },
    Table {
        name: "email_meta",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.email_meta t",
    },
    Table {
        name: "attachments",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.attachments t",
    },
    Table {
        name: "drafts",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.drafts t",
    },
    Table {
        name: "responses",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.responses t",
    },
    Table {
        name: "response_revisions",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.response_revisions t",
    },
    Table {
        name: "reply_files",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.reply_files t",
    },
    Table {
        name: "reply_file_cleanups",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.reply_file_cleanups t",
    },
    Table {
        name: "reply_actions",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.reply_actions t",
    },
    Table {
        name: "outbox",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.outbox t",
    },
    Table {
        name: "outbound_emails",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.outbound_emails t",
    },
    Table {
        name: "inbound_emails",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.inbound_emails t",
    },
    Table {
        name: "inbound_copies",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.inbound_copies t",
    },
    Table {
        name: "inbound_outcomes",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.inbound_outcomes t",
    },
    Table {
        name: "inbound_purges",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.inbound_purges t",
    },
    Table {
        name: "inbound_queue",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.inbound_queue t",
    },
    Table {
        name: "inbound_starts",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.inbound_starts t",
    },
    Table {
        name: "bulletins",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bulletins t",
    },
    Table {
        name: "bulletin_texts",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bulletin_texts t",
    },
    Table {
        name: "kb_collections",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.kb_collections t",
    },
    Table {
        name: "articles",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.articles t",
    },
    Table {
        name: "article_versions",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.article_versions t",
    },
    Table {
        name: "article_images",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.article_images t",
    },
    Table {
        name: "article_version_images",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.article_version_images t",
    },
    Table {
        name: "article_feedback",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.article_feedback t",
    },
    Table {
        name: "bot_versions",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_versions t",
    },
    Table {
        name: "bot_version_images",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_version_images t",
    },
    Table {
        name: "bot_answers",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_answers t",
    },
    Table {
        name: "bot_reports",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_reports t",
    },
    Table {
        name: "bot_stats_daily",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_stats_daily t",
    },
    Table {
        name: "bot_lists",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_lists t",
    },
    Table {
        name: "bot_list_entries",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_list_entries t",
    },
    Table {
        name: "bot_list_answers",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_list_answers t",
    },
    Table {
        name: "bot_draft",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_draft t",
    },
    Table {
        name: "bot_draft_ops",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_draft_ops t",
    },
    Table {
        name: "bot_layout",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_layout t",
    },
    Table {
        name: "bot_discarded",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_discarded t",
    },
    Table {
        name: "bot_live",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_live t",
    },
    Table {
        name: "reconcile_reports",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.reconcile_reports t",
    },
    Table {
        name: "reconcile_gaps",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.reconcile_gaps t",
    },
    Table {
        name: "reconcile_pending",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.reconcile_pending t",
    },
    Table {
        name: "audit_anchors",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.audit_anchors t",
    },
];

/// Ce qui a été écrit pour une table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Written {
    pub table: &'static str,
    pub rows: u64,
    pub sha256: RawSha256,
}

/// Bilan d'un export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exported {
    pub tables: Vec<Written>,
    /// Contenus copiés.
    pub files: usize,
    /// Contenus que la base cite encore mais que le stockage n'a plus, ou a abîmés : dits dans `files.jsonl`.
    pub missing: usize,
}

/// Nom du format, dans `manifest.json`.
pub const FORMAT: &str = "full-export-v1";

/// Une ligne à la fois : une seule image d'article fait jusqu'à 16 Mio une fois écrite en hexadécimal.
const FETCH: &str = "FETCH 1 FROM export_rows";

/// Contenus encore gardés : la même règle que `erasure::clean_blob`, qui supprime les autres. Un contenu purgé ou effacé,
/// même encore sur le disque, n'en est pas ; ni un brut effacé que la base a retrouvé après une restauration (`erased_raws`).
const KEPT: &str = "SELECT blob_sha256 FROM attachments WHERE purged_at IS NULL
     UNION SELECT rendered_sha256 FROM attachments WHERE purged_at IS NULL AND rendered_sha256 IS NOT NULL
     UNION SELECT blob_sha256 FROM reply_files WHERE purged_at IS NULL
     UNION SELECT raw_sha256 FROM inbound_emails i WHERE raw_sha256 IS NOT NULL
              AND NOT EXISTS (SELECT 1 FROM inbound_purges p WHERE p.inbound_id = i.id)
              AND (NOT EXISTS (SELECT 1 FROM erased_raws e WHERE e.raw_sha256 = i.raw_sha256)
                   OR EXISTS (SELECT 1 FROM messages m WHERE m.raw_blob_sha256 = i.raw_sha256 AND NOT message_of_erased(m.id)))
     ORDER BY 1 LIMIT $1";

/// Exporte tout dans `dir`, qui ne doit pas exister et dont le parent est fermé (0700). Le dossier paraît entier sous son
/// nom, une fois la ligne d'audit validée, ou pas du tout. L'appelant a déjà vérifié la clé d'accès (D21, « clé »).
/// Les lectures et écritures de fichiers bloquent le fil : à lancer hors de la boucle des requêtes.
pub async fn export<B: BlobStore + ?Sized>(
    conn: &mut PgConnection,
    blobs: &B,
    cap: &CanExportEverything,
    dir: &Path,
    now: Timestamp,
) -> Result<Exported, FullExportError> {
    let mut folder = Folder::create(Target { dir, bounds: Bounds::default() })?;
    let Snapshot { tables, kept, erasures } = read_tables(conn, &folder.temp).await?;
    let (files, missing) = copy_files(blobs, &mut folder, &kept)?;
    let done = Exported { tables, files, missing };
    folder.file("manifest.json", format!("{:#}\n", manifest(&done, now)).as_bytes())?;
    record(conn, cap, &done, erasures).await?;
    folder.publish(dir)?;
    Ok(done)
}

/// L'instantané lu en base.
struct Snapshot {
    tables: Vec<Written>,
    kept: Vec<RawSha256>,
    /// Personnes déjà effacées : revérifié avant que l'export paraisse.
    erasures: i64,
}

const ERASURES: &str = "SELECT count(*) FROM contact_erasures";

/// Écrit `<table>.jsonl` pour chaque table, une ligne JSON par ligne de la base, et rend les empreintes des contenus gardés.
/// Tout est lu dans une transaction `REPEATABLE READ` en lecture seule, ligne par ligne : la mémoire ne dépend pas de la
/// taille des tables.
async fn read_tables(conn: &mut PgConnection, dir: &Path) -> Result<Snapshot, FullExportError> {
    let mut tx = conn.begin().await?;
    sqlx::raw_sql("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let mut done = Vec::with_capacity(TABLES.len());
    for table in TABLES {
        let mut out = BufWriter::new(create(dir, &format!("{}.jsonl", table.name))?);
        let (mut hash, mut rows) = (Sha256::new(), 0_u64);
        sqlx::raw_sql(table.open).execute(&mut *tx).await?;
        loop {
            let line: Option<String> = sqlx::query_scalar(FETCH).persistent(false).fetch_optional(&mut *tx).await?;
            let Some(mut line) = line else { break };
            line.push('\n');
            hash.update(line.as_bytes());
            out.write_all(line.as_bytes())?;
            rows = rows.saturating_add(1);
        }
        sqlx::raw_sql("CLOSE export_rows").execute(&mut *tx).await?;
        out.flush()?;
        out.get_ref().sync_all()?;
        done.push(Written { table: table.name, rows, sha256: RawSha256::from_bytes(hash.finalize().into()) });
    }
    let most = i64::try_from(limits::FULL_EXPORT_FILES_MAX).map_err(|_| FullExportError::TooLarge)?;
    let kept: Vec<Vec<u8>> = sqlx::query_scalar(KEPT).bind(most.saturating_add(1)).fetch_all(&mut *tx).await?;
    let erasures: i64 = sqlx::query_scalar(ERASURES).fetch_one(&mut *tx).await?;
    tx.rollback().await?;
    within_bounds(kept.len())?;
    let kept = kept.into_iter().map(sha_of).collect::<Result<_, _>>()?;
    Ok(Snapshot { tables: done, kept, erasures })
}

fn within_bounds(files: usize) -> Result<(), FullExportError> {
    if files > limits::FULL_EXPORT_FILES_MAX { Err(FullExportError::TooLarge) } else { Ok(()) }
}

/// Copie chaque contenu dans `files/<empreinte>`, et dit son état dans `files.jsonl`. Un contenu absent ou abîmé n'arrête
/// pas l'export : il serait impossible de partir à cause d'un seul fichier. Un stockage illisible, si.
fn copy_files<B: BlobStore + ?Sized>(
    blobs: &B,
    folder: &mut Folder,
    kept: &[RawSha256],
) -> Result<(usize, usize), FullExportError> {
    DirBuilder::new().mode(0o700).create(folder.temp.join("files"))?;
    let mut list = BufWriter::new(create(&folder.temp, "files.jsonl")?);
    let (mut files, mut missing) = (0_usize, 0_usize);
    for sha in kept {
        let name = sha.to_hex();
        let (state, bytes) = match blobs.get(*sha) {
            Ok(Some(content)) => {
                folder.file(&format!("files/{name}"), &content)?;
                files = files.saturating_add(1);
                ("present", Some(content.len()))
            }
            Ok(None) => ("absent", None),
            Err(BlobError::Corrupted | BlobError::TooLarge) => ("damaged", None),
            Err(BlobError::Unavailable) => return Err(FullExportError::Blobs),
        };
        if bytes.is_none() {
            missing = missing.saturating_add(1);
        }
        writeln!(list, "{}", json!({ "sha256": name, "state": state, "bytes": bytes }))?;
    }
    list.flush()?;
    list.get_ref().sync_all()?;
    File::open(folder.temp.join("files"))?.sync_all()?;
    Ok((files, missing))
}

fn manifest(done: &Exported, now: Timestamp) -> Value {
    let tables: Vec<_> = done
        .tables
        .iter()
        .map(|table| json!({ "table": table.table, "rows": table.rows, "sha256": table.sha256.to_hex() }))
        .collect();
    let left_out: Vec<_> = LEFT_OUT.iter().map(|(table, reason)| json!({ "table": table, "reason": reason })).collect();
    json!({
        "format": FORMAT,
        "exported_at_unix_micros": now.as_unix_micros(),
        "schema_version": MIGRATOR.iter().map(|migration| migration.version).max(),
        "tables": tables,
        "left_out": left_out,
        "files": { "present": done.files, "missing": done.missing },
    })
}

/// La ligne d'audit, validée avant que l'export paraisse : l'auteur et des nombres. Une personne effacée depuis l'instantané
/// fait échouer l'export : ses données y seraient encore.
async fn record(
    conn: &mut PgConnection,
    cap: &CanExportEverything,
    done: &Exported,
    erasures: i64,
) -> Result<(), FullExportError> {
    let corrupt = |_| RepoError::Corrupt;
    let mut details = AuditDetails::new();
    for (name, count) in [("files", done.files), ("missing", done.missing)] {
        let count = i64::try_from(count).map_err(|_| RepoError::Corrupt)?;
        details.insert(AuditCode::from_static(name).map_err(corrupt)?, AuditValue::Int(count)).map_err(corrupt)?;
    }
    let entry = AuditEntry {
        actor: AuditActor::Agent(cap.agent()),
        action: AuditCode::from_static("data.exported").map_err(corrupt)?,
        target: None,
        ip_hash: None,
        details,
    };
    let mut tx = conn.begin().await?;
    if sqlx::query_scalar::<_, i64>(ERASURES).fetch_one(&mut *tx).await? != erasures {
        return Err(FullExportError::ErasedMeanwhile);
    }
    audit::append(&mut tx, &entry).await?;
    Ok(tx.commit().await?)
}

/// Un fichier neuf en 0600 ; `create_new` refuse ce qui existe et ne suit aucun lien.
fn create(dir: &Path, name: &str) -> std::io::Result<File> {
    OpenOptions::new().write(true).create_new(true).mode(0o600).open(dir.join(name))
}

#[cfg(test)]
mod tests {
    use domain::limits::FULL_EXPORT_FILES_MAX;

    use super::{FullExportError, TABLES, within_bounds};

    /// Chaque fichier porte bien la table de son nom.
    #[test]
    fn ac_p2_t13_each_file_reads_its_own_table() {
        for table in TABLES {
            let from = format!(" SELECT to_jsonb(t)::text FROM public.{} t", table.name);
            assert!(table.open.ends_with(&from), "{} : {}", table.name, table.open);
        }
    }

    #[test]
    fn ac_p2_t13_files_bound_is_exact() {
        assert!(within_bounds(FULL_EXPORT_FILES_MAX).is_ok());
        assert!(matches!(within_bounds(FULL_EXPORT_FILES_MAX + 1), Err(FullExportError::TooLarge)));
    }
}
