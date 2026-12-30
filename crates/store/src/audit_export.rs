//! Export du journal d'audit à la demande (P2-T24, D21) : un fichier signé (`audit::export_after`), lu au rôle `app_ro`, contre
//! une ré-authentification faite pour ce geste. La ligne `audit.exported` est écrite après la lecture : pas de fichier sans
//! elle, et il ne la contient pas. L'envoi quotidien hors du serveur est à part (P2-T14).

use domain::Timestamp;
use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditError, AuditValue};
use domain::authz::CanExportAudit;
use sqlx::{PgPool, Postgres, Transaction};

use crate::audit::{self, AuditExport, AuditExportKey, AuditStoreError};
use crate::sessions::{self, ReauthTokenHash, SessionError, SessionHash};

#[derive(Debug, thiserror::Error)]
pub enum AuditExportError {
    #[error("ré-authentification absente, expirée ou déjà utilisée")]
    Reauth,
    #[error(transparent)]
    Store(#[from] AuditStoreError),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error("entrée d'audit invalide")]
    Entry(#[from] AuditError),
}

impl From<sqlx::Error> for AuditExportError {
    fn from(error: sqlx::Error) -> Self {
        Self::Store(error.into())
    }
}

/// Ce qui est demandé : les lignes qui suivent `after` (0 : depuis la première), dans un fichier d'au plus `max_bytes`.
#[derive(Clone, Copy)]
pub struct Asked<'a> {
    pub session: &'a SessionHash,
    pub token: &'a ReauthTokenHash,
    pub after: i64,
    pub max_bytes: usize,
}

/// Le dernier fichier remis à ce compte : sa dernière ligne, et s'il allait jusqu'au bout du journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Last {
    pub seq: i64,
    pub complete: bool,
}

/// Son dernier export écrit au journal ; pas celui d'un autre propriétaire, qui aurait gardé le début pour lui.
pub async fn last(ro: &PgPool, cap: &CanExportAudit) -> Result<Option<Last>, sqlx::Error> {
    let found: Option<(i64, bool)> = sqlx::query_as(
        "SELECT (details->>'last')::bigint, (details->>'complete')::boolean FROM audit.audit_log
         WHERE action = 'audit.exported' AND actor_id = $1::uuid ORDER BY seq DESC LIMIT 1",
    )
    .bind(cap.agent().to_string())
    .fetch_optional(ro)
    .await?;
    Ok(found.map(|(seq, complete)| Last { seq, complete }))
}

/// Une transaction où la clé est consommée ; l'annuler la rend.
async fn confirmed<'a>(
    pool: &PgPool,
    cap: &CanExportAudit,
    asked: &Asked<'_>,
    now: Timestamp,
) -> Result<Transaction<'a, Postgres>, AuditExportError> {
    let mut tx = pool.begin().await?;
    if sessions::consume_reauth(&mut tx, asked.session, cap.agent(), asked.token, now).await? {
        Ok(tx)
    } else {
        Err(AuditExportError::Reauth)
    }
}

/// Clé vérifiée, lecture, puis clé consommée et ligne d'audit ensemble : une lecture qui échoue laisse la clé servir encore.
/// Aucune transaction ne reste ouverte pendant la lecture.
pub async fn export(
    ro: &PgPool,
    pool: &PgPool,
    cap: &CanExportAudit,
    asked: Asked<'_>,
    key: &AuditExportKey,
    now: Timestamp,
) -> Result<AuditExport, AuditExportError> {
    confirmed(pool, cap, &asked, now).await?.rollback().await?;
    let file = audit::export_after(&mut *ro.acquire().await?, asked.after, asked.max_bytes, key).await?;
    let mut details = AuditDetails::new();
    let rows = i64::try_from(file.rows).unwrap_or(i64::MAX);
    for (name, value) in [
        ("after", AuditValue::Int(asked.after)),
        ("last", AuditValue::Int(file.last_seq)),
        ("rows", AuditValue::Int(rows)),
        ("complete", AuditValue::Bool(file.complete)),
    ] {
        details.insert(AuditCode::from_static(name)?, value)?;
    }
    let entry = AuditEntry {
        actor: AuditActor::Agent(cap.agent()),
        action: AuditCode::from_static("audit.exported")?,
        target: None,
        ip_hash: None,
        details,
    };
    let mut tx = confirmed(pool, cap, &asked, now).await?;
    audit::append(&mut tx, &entry).await?;
    tx.commit().await?;
    Ok(file)
}
