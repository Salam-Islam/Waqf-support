//! Copies complètes demandées depuis l'écran du propriétaire (P2-T13d, SPEC F-GDPR-3, D21) : la demande et sa clé, l'état
//! de la copie, et le ménage. La copie est un dossier du serveur, `<blob_dir>/exports/<id>` : elle ne passe jamais par le
//! navigateur, donc un compte volé ne l'emporte pas. Une seule à la fois ; elle disparaît au bout de `FULL_EXPORT_KEEP`,
//! ou dès qu'une personne est effacée, puisqu'elle garderait ses données.

use std::fs::{self, DirBuilder};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditValue};
use domain::authz::CanExportEverything;
use domain::{Timestamp, limits};
use sqlx::{Connection, PgConnection, Postgres, Transaction};

use crate::audit;
use crate::contact_export::{ExportError, closed};
use crate::conversation::RepoError;
use crate::full_export::{ERASURES, Exported, FullExportError};
use crate::sessions::{self, ReauthTokenHash, SessionError, SessionHash};

/// Le dossier des copies, dans `blob_dir`.
pub const FOLDER: &str = "exports";

#[derive(Debug, thiserror::Error)]
pub enum CopyError {
    #[error("ré-authentification exigée")]
    Reauth,
    #[error("une copie est déjà en préparation, ou prête")]
    Busy,
    #[error("dossier des copies illisible ({0})")]
    Files(ErrorKind),
    #[error(transparent)]
    Session(#[from] SessionError),
    #[error(transparent)]
    Store(#[from] RepoError),
    #[error(transparent)]
    Audit(#[from] audit::AuditStoreError),
}

impl From<sqlx::Error> for CopyError {
    fn from(error: sqlx::Error) -> Self {
        Self::Store(error.into())
    }
}

impl From<std::io::Error> for CopyError {
    fn from(error: std::io::Error) -> Self {
        Self::Files(error.kind())
    }
}

/// Une copie demandée, avec le droit de la faire : seule `request` en crée, une fois la clé d'accès consommée. Elle va à la
/// tâche de fond par la mémoire, jamais par la base : une ligne écrite en base n'exporte rien.
#[derive(Debug)]
pub struct Order {
    id: String,
    cap: CanExportEverything,
}

impl Order {
    #[must_use]
    pub fn cap(&self) -> &CanExportEverything {
        &self.cap
    }

    /// Le dossier de cette copie dans `root`.
    #[must_use]
    pub fn dir(&self, root: &Path) -> PathBuf {
        root.join(&self.id)
    }
}

/// Pourquoi une copie n'a pas été faite.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    NoRoom,
    TooLarge,
    Storage,
    Erased,
    Interrupted,
    Other,
}

impl Failure {
    pub const ALL: [Self; 6] =
        [Self::NoRoom, Self::TooLarge, Self::Storage, Self::Erased, Self::Interrupted, Self::Other];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoRoom => "no_room",
            Self::TooLarge => "too_large",
            Self::Storage => "storage",
            Self::Erased => "erased",
            Self::Interrupted => "interrupted",
            Self::Other => "other",
        }
    }

    #[must_use]
    pub fn of(error: &FullExportError) -> Self {
        match error {
            FullExportError::NoRoom
            | FullExportError::Files(ErrorKind::StorageFull)
            | FullExportError::Folder(ExportError::Files(ErrorKind::StorageFull)) => Self::NoRoom,
            FullExportError::TooLarge => Self::TooLarge,
            FullExportError::Blobs | FullExportError::Files(_) | FullExportError::Folder(_) => Self::Storage,
            FullExportError::ErasedMeanwhile => Self::Erased,
            FullExportError::Stopped => Self::Interrupted,
            FullExportError::Store(_) | FullExportError::Audit(_) => Self::Other,
        }
    }
}

/// Pourquoi une copie n'est plus là.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal {
    Asked,
    Expired,
    Erased,
    /// Son dossier a disparu du serveur (déplacé ou supprimé à la main).
    Gone,
}

impl Removal {
    pub const ALL: [Self; 4] = [Self::Asked, Self::Expired, Self::Erased, Self::Gone];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Asked => "asked",
            Self::Expired => "expired",
            Self::Erased => "erased",
            Self::Gone => "gone",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Running,
    Ready { files: i64, missing: i64, bytes: i64, audit_rows: Option<i64> },
    Failed(Failure),
    Removed(Removal),
}

/// La dernière copie demandée, telle que la page la montre. Dates en UTC (`2026-12-28T09:30:00Z`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copy {
    pub id: String,
    pub by: String,
    pub requested_at: String,
    /// Quand elle disparaîtra, si elle est prête.
    pub kept_until: Option<String>,
    pub state: State,
}

fn entry(actor: AuditActor, action: &'static str) -> Result<AuditEntry, RepoError> {
    let action = AuditCode::from_static(action).map_err(|_| RepoError::Corrupt)?;
    Ok(AuditEntry { actor, action, target: None, ip_hash: None, details: AuditDetails::new() })
}

/// Demande une copie : clé consommée, ligne en préparation, audit et alerte aux administrateurs et propriétaires, ensemble
/// ou pas du tout.
pub async fn request(
    conn: &mut PgConnection,
    cap: CanExportEverything,
    session: &SessionHash,
    token: &ReauthTokenHash,
    now: Timestamp,
) -> Result<Order, CopyError> {
    let mut tx = conn.begin().await?;
    if !sessions::consume_reauth(&mut tx, session, cap.agent(), token, now).await? {
        return Err(CopyError::Reauth);
    }
    let id: Option<String> = sqlx::query_scalar(
        "INSERT INTO full_exports (requested_by, requested_at)
         VALUES ($1::uuid, 'epoch'::timestamptz + $2::bigint * interval '1 microsecond')
         ON CONFLICT DO NOTHING RETURNING id::text",
    )
    .bind(cap.agent().to_string())
    .bind(now.as_unix_micros())
    .fetch_optional(&mut *tx)
    .await?;
    let id = id.ok_or(CopyError::Busy)?;
    let event = audit::append(&mut tx, &entry(AuditActor::Agent(cap.agent()), "data.export.requested")?).await?;
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload)
         SELECT 'notify_agent', 'data_export_requested:' || $1 || ':' || id,
                jsonb_build_object('template', 'data_export_requested', 'agent_id', id::text)
         FROM agents WHERE role IN ('admin', 'owner') AND disabled_at IS NULL",
    )
    .bind(event)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Order { id, cap })
}

type CopyRow = (String, String, String, String, String, Option<String>, Option<String>, [Option<i64>; 4]);

/// La dernière copie demandée ; `None` : jamais.
pub async fn last(conn: &mut PgConnection, _cap: &CanExportEverything) -> Result<Option<Copy>, RepoError> {
    let keep = i64::try_from(limits::FULL_EXPORT_KEEP.as_secs()).map_err(|_| RepoError::Corrupt)?;
    let row: Option<CopyRow> = sqlx::query_as(
        "SELECT e.id::text, a.display_name, to_char(e.requested_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'),
                coalesce(to_char((e.finished_at + $1 * interval '1 second') AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'), ''),
                e.status, e.failure, e.removal, ARRAY[e.files, e.missing, e.bytes, e.audit_rows]
         FROM full_exports e JOIN agents a ON a.id = e.requested_by ORDER BY e.requested_at DESC, e.id DESC LIMIT 1",
    )
    .bind(keep)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((id, by, requested_at, until, status, failure, removal, counts)) = row else { return Ok(None) };
    let state = match (status.as_str(), counts) {
        ("running", _) => State::Running,
        ("ready", [Some(files), Some(missing), Some(bytes), audit_rows]) => {
            State::Ready { files, missing, bytes, audit_rows }
        }
        ("failed", _) => {
            let known = Failure::ALL.into_iter().find(|known| Some(known.as_str()) == failure.as_deref());
            State::Failed(known.ok_or(RepoError::Corrupt)?)
        }
        ("removed", _) => {
            let known = Removal::ALL.into_iter().find(|known| Some(known.as_str()) == removal.as_deref());
            State::Removed(known.ok_or(RepoError::Corrupt)?)
        }
        _ => return Err(RepoError::Corrupt),
    };
    let kept_until = matches!(state, State::Ready { .. }).then_some(until);
    Ok(Some(Copy { id, by, requested_at, kept_until, state }))
}

/// L'issue d'une copie. `Ok(false)` : elle n'était plus en préparation (son dossier, s'il existe, part au ménage suivant).
pub async fn settle(
    conn: &mut PgConnection,
    order: &Order,
    outcome: Result<&Exported, Failure>,
    now: Timestamp,
) -> Result<bool, RepoError> {
    let count = |n: usize| i64::try_from(n).map_err(|_| RepoError::Corrupt);
    let (done, failure) = match outcome {
        Ok(done) => (Some(done), None),
        Err(failure) => (None, Some(failure.as_str())),
    };
    let settled = sqlx::query(
        "UPDATE full_exports SET status = CASE WHEN $3::text IS NULL THEN 'ready' ELSE 'failed' END,
                finished_at = 'epoch'::timestamptz + $2::bigint * interval '1 microsecond', failure = $3,
                files = $4, missing = $5, bytes = $6, audit_rows = $7, erasures = $8
         WHERE id = $1::uuid AND status = 'running'",
    )
    .bind(&order.id)
    .bind(now.as_unix_micros())
    .bind(failure)
    .bind(done.map(|done| count(done.files)).transpose()?)
    .bind(done.map(|done| count(done.missing)).transpose()?)
    .bind(done.map(|done| i64::try_from(done.bytes).map_err(|_| RepoError::Corrupt)).transpose()?)
    .bind(done.and_then(|done| done.audit).map(|n| i64::try_from(n).map_err(|_| RepoError::Corrupt)).transpose()?)
    .bind(done.map(|done| done.erasures))
    .execute(conn)
    .await?;
    Ok(settled.rows_affected() == 1)
}

/// Les copies en préparation que plus personne ne fait (service arrêté en route, demande coupée entre la base et la tâche) : à
/// dire interrompues. À n'appeler que si aucune copie ne s'écrit ; l'âge laisse à une demande neuve le temps d'arriver.
pub async fn interrupt(conn: &mut PgConnection, now: Timestamp) -> Result<u64, RepoError> {
    let since = now.checked_sub(limits::FULL_EXPORT_ORPHAN_AFTER).map_err(|_| RepoError::Corrupt)?;
    let cut = sqlx::query(
        "UPDATE full_exports SET status = 'failed', failure = 'interrupted',
                finished_at = 'epoch'::timestamptz + $1::bigint * interval '1 microsecond'
         WHERE status = 'running' AND requested_at <= 'epoch'::timestamptz + $2::bigint * interval '1 microsecond'",
    )
    .bind(now.as_unix_micros())
    .bind(since.as_unix_micros())
    .execute(conn)
    .await?;
    Ok(cut.rows_affected())
}

/// Note la copie prête `id` comme supprimée, avec l'audit. Le dossier part au ménage suivant.
async fn mark_removed(
    tx: &mut Transaction<'_, Postgres>,
    id: &str,
    actor: AuditActor,
    why: Removal,
    now: Timestamp,
) -> Result<bool, CopyError> {
    let marked = sqlx::query(
        "UPDATE full_exports SET status = 'removed', removal = $2,
                removed_at = 'epoch'::timestamptz + $3::bigint * interval '1 microsecond'
         WHERE id::text = $1 AND status = 'ready'",
    )
    .bind(id)
    .bind(why.as_str())
    .bind(now.as_unix_micros())
    .execute(&mut **tx)
    .await?;
    if marked.rows_affected() == 0 {
        return Ok(false);
    }
    let corrupt = |_| RepoError::Corrupt;
    let mut line = entry(actor, "data.export.removed")?;
    let reason = AuditValue::Code(AuditCode::from_static(why.as_str()).map_err(corrupt)?);
    line.details.insert(AuditCode::from_static("reason").map_err(corrupt)?, reason).map_err(corrupt)?;
    audit::append(tx, &line).await?;
    Ok(true)
}

/// Un propriétaire supprime la copie prête qu'il a sous les yeux. `false` : elle n'est plus là.
pub async fn remove(
    conn: &mut PgConnection,
    cap: &CanExportEverything,
    id: &str,
    now: Timestamp,
) -> Result<bool, CopyError> {
    let mut tx = conn.begin().await?;
    let removed = mark_removed(&mut tx, id, AuditActor::Agent(cap.agent()), Removal::Asked, now).await?;
    tx.commit().await?;
    Ok(removed)
}

/// La copie prête à garder dans `root`. Trop vieille, ou d'avant un effacement, ou sans son dossier, elle est notée supprimée.
pub async fn review(conn: &mut PgConnection, root: &Path, now: Timestamp) -> Result<Option<String>, CopyError> {
    let since = now.checked_sub(limits::FULL_EXPORT_KEEP).map_err(|_| RepoError::Corrupt)?;
    let ready: Option<(String, bool, i64)> = sqlx::query_as(
        "SELECT id::text, finished_at <= 'epoch'::timestamptz + $1::bigint * interval '1 microsecond', erasures
         FROM full_exports WHERE status = 'ready'",
    )
    .bind(since.as_unix_micros())
    .fetch_optional(&mut *conn)
    .await?;
    let Some((id, expired, erasures)) = ready else { return Ok(None) };
    let erased = sqlx::query_scalar::<_, i64>(ERASURES).fetch_one(&mut *conn).await? != erasures;
    let why = match (erased, expired) {
        (true, _) => Removal::Erased,
        (false, true) => Removal::Expired,
        (false, false) if !root.join(&id).is_dir() => Removal::Gone,
        (false, false) => return Ok(Some(id)),
    };
    let mut tx = conn.begin().await?;
    mark_removed(&mut tx, &id, AuditActor::System, why, now).await?;
    tx.commit().await?;
    Ok(None)
}

/// Retire de `root` tout ce qui n'est pas la copie `kept`, dont un dossier `.partiel` laissé par une coupure ; rend combien.
/// Bloque le temps des suppressions : à lancer sur un fil à part, et seulement si aucune copie ne s'écrit. Ce qui résiste
/// n'arrête pas le reste, et rend une erreur à la fin.
pub fn clean(root: &Path, kept: Option<&str>) -> std::io::Result<u64> {
    match DirBuilder::new().mode(0o700).create(root) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    // Un lien mis à la place du dossier ferait vider ce qu'il désigne.
    let meta = fs::symlink_metadata(root)?;
    if !meta.is_dir() || !closed(meta.permissions().mode()) {
        return Err(ErrorKind::PermissionDenied.into());
    }
    let (mut swept, mut stuck) = (0, None);
    for found in fs::read_dir(root)? {
        let found = found?;
        if kept.is_some_and(|kept| found.file_name() == kept) {
            continue;
        }
        // `file_type` ne suit pas les liens, `remove_dir_all` non plus.
        let gone = found.file_type().and_then(|kind| {
            if kind.is_dir() { fs::remove_dir_all(found.path()) } else { fs::remove_file(found.path()) }
        });
        match gone {
            Ok(()) => swept += 1,
            Err(error) => stuck = Some(error),
        }
    }
    stuck.map_or(Ok(swept), Err)
}
