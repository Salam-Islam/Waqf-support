//! Export complet de portabilité (P2-T13a, SPEC F-GDPR-3, D21) : les tables de l'outil, une par fichier JSONL, lues dans un
//! seul instantané, puis un manifeste. Les contenus rangés (`blob_dir`), l'audit et l'import viennent dans les lots suivants.
//!
//! Chaque table de la base est soit dans `TABLES`, soit dans `LEFT_OUT` avec sa raison : un test compare ces listes au
//! catalogue de PostgreSQL, pour qu'une table ajoutée plus tard ne soit jamais oubliée en silence.

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, ErrorKind, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use domain::Timestamp;
use domain::authz::CanExportEverything;
use domain::ports::RawSha256;
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection};

#[derive(Debug, thiserror::Error)]
pub enum FullExportError {
    #[error("écriture d'un fichier impossible ({0})")]
    Files(ErrorKind),
    #[error("lecture de la base impossible")]
    Database(#[from] sqlx::Error),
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
        name: "bot_draft",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_draft t",
    },
    Table {
        name: "bot_draft_ops",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_draft_ops t",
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

/// Nom du format, dans `manifest.json`.
pub const FORMAT: &str = "full-export-v1";

/// Une ligne à la fois : une seule image d'article fait jusqu'à 16 Mio une fois écrite en hexadécimal.
const FETCH: &str = "FETCH 1 FROM export_rows";

/// Écrit `<table>.jsonl` pour chaque table (une ligne JSON par ligne de la base), puis `manifest.json`, dans `dir`, dossier
/// vide et fermé que l'appelant a créé. Tout est lu dans une transaction `REPEATABLE READ` en lecture seule, ligne par ligne :
/// la mémoire ne dépend pas de la taille de la base. Le manifeste vient en dernier : sans lui, l'export est incomplet.
pub async fn write_database(
    conn: &mut PgConnection,
    _cap: &CanExportEverything,
    dir: &Path,
    now: Timestamp,
) -> Result<Vec<Written>, FullExportError> {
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
    tx.rollback().await?;
    let tables: Vec<_> = done
        .iter()
        .map(|table| json!({ "table": table.table, "rows": table.rows, "sha256": table.sha256.to_hex() }))
        .collect();
    let left_out: Vec<_> = LEFT_OUT.iter().map(|(table, reason)| json!({ "table": table, "reason": reason })).collect();
    let manifest = json!({
        "format": FORMAT,
        "exported_at_unix_micros": now.as_unix_micros(),
        "tables": tables,
        "left_out": left_out,
    });
    let mut out = create(dir, "partiel-manifest.json")?;
    out.write_all(format!("{manifest:#}\n").as_bytes())?;
    out.sync_all()?;
    std::fs::rename(dir.join("partiel-manifest.json"), dir.join("manifest.json"))?;
    Ok(done)
}

/// Un fichier neuf en 0600 ; `create_new` refuse ce qui existe et ne suit aucun lien.
fn create(dir: &Path, name: &str) -> std::io::Result<File> {
    OpenOptions::new().write(true).create_new(true).mode(0o600).open(dir.join(name))
}

#[cfg(test)]
mod tests {
    use super::TABLES;

    /// Chaque fichier porte bien la table de son nom.
    #[test]
    fn ac_p2_t13_each_file_reads_its_own_table() {
        for table in TABLES {
            let from = format!(" SELECT to_jsonb(t)::text FROM public.{} t", table.name);
            assert!(table.open.ends_with(&from), "{} : {}", table.name, table.open);
        }
    }
}
