//! Signalements d'un texte du bot (P5-T5d, F-BOT-8, BOT §13, migration 0148) : envoyés par qui suit le bot (`CanFollowBot`, D8),
//! traités par qui le modifie (`CanEditBot`, D10). L'audit garde le bloc, le motif et la suite, jamais le commentaire.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditError, AuditTarget, AuditValue};
use domain::authz::{CanEditBot, CanFollowBot};
use domain::bot::graph::BlockId;
use domain::bot::report::{ReportComment, ReportOutcome, ReportReason};
use domain::{AgentId, BotReportId, Locale, Timestamp, limits};
use sqlx::{Connection, FromRow, PgConnection, PgPool};

use crate::audit::{self, AuditStoreError};
use crate::conversation::RepoError;

/// Clé du verrou consultatif (transactionnel) qui sérialise les envois : le nombre d'ouverts est compté dessous.
const REPORTS_LOCK: i64 = 0x7773_7369_676e; // « wssign » en ASCII

#[derive(Debug, thiserror::Error)]
pub enum ReportError {
    /// Cette personne a déjà signalé ce bloc pour ce motif, et personne n'y a encore répondu.
    #[error("déjà signalé par cette personne")]
    Already,
    #[error("trop de signalements ouverts")]
    Full,
    #[error("trop de signalements ouverts de cette personne")]
    FullForAuthor,
    /// Inconnu, ou déjà traité par quelqu'un d'autre.
    #[error("signalement absent ou déjà traité")]
    Gone,
    #[error("entrée d'audit invalide")]
    AuditEntry(#[from] AuditError),
    #[error(transparent)]
    Audit(#[from] AuditStoreError),
    #[error(transparent)]
    Store(#[from] RepoError),
}

impl From<sqlx::Error> for ReportError {
    fn from(error: sqlx::Error) -> Self {
        Self::Store(error.into())
    }
}

/// Un signalement neuf.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewReport {
    pub block: BlockId,
    /// Version que la personne avait sous les yeux ; `None` : les changements en attente.
    pub version: Option<u64>,
    pub reason: ReportReason,
    pub comment: Option<ReportComment>,
}

/// Enregistre un signalement (`bot.report.sent`).
pub async fn send(
    conn: &mut PgConnection,
    cap: &CanFollowBot,
    report: &NewReport,
    now: Timestamp,
) -> Result<BotReportId, ReportError> {
    let version = report.version.map(i64::try_from).transpose().map_err(|_| RepoError::Corrupt)?;
    let mut tx = conn.begin().await?;
    sqlx::query("SET LOCAL lock_timeout = '2s'").execute(&mut *tx).await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(REPORTS_LOCK).execute(&mut *tx).await?;
    let id: Option<String> = sqlx::query_scalar(
        "INSERT INTO bot_reports (block, version, reason, lang, comment, author_id, created_at)
         VALUES ($1, $2, $3, $4, $5, $6::uuid, 'epoch'::timestamptz + $7 * interval '1 microsecond')
         ON CONFLICT DO NOTHING RETURNING id::text",
    )
    .bind(i64::from(report.block.get()))
    .bind(version)
    .bind(report.reason.code())
    .bind(report.reason.locale().map(|locale| locale.as_str().to_owned()))
    .bind(report.comment.as_ref().map(ReportComment::as_str))
    .bind(cap.agent().to_string())
    .bind(now.as_unix_micros())
    .fetch_optional(&mut *tx)
    .await?;
    let id = BotReportId::parse(&id.ok_or(ReportError::Already)?).map_err(|_| RepoError::Corrupt)?;
    let (open, own): (i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE author_id = $1::uuid) FROM bot_reports WHERE outcome IS NULL",
    )
    .bind(cap.agent().to_string())
    .fetch_one(&mut *tx)
    .await?;
    let over = |count: i64, most: usize| usize::try_from(count).unwrap_or(usize::MAX) > most;
    if over(own, limits::BOT_REPORTS_OPEN_PER_AUTHOR) {
        return Err(ReportError::FullForAuthor);
    }
    if over(open, limits::BOT_REPORTS_OPEN_MAX) {
        return Err(ReportError::Full);
    }
    let mut details = AuditDetails::new();
    details.insert(AuditCode::from_static("block")?, AuditValue::Int(i64::from(report.block.get())))?;
    details
        .insert(AuditCode::from_static("reason")?, AuditValue::Code(AuditCode::from_static(report.reason.code())?))?;
    record(&mut tx, cap.agent(), "bot.report.sent", id, details).await?;
    tx.commit().await?;
    Ok(id)
}

/// Dit ce qui a été fait d'un signalement (`bot.report.settled`), une seule fois.
pub async fn settle(
    conn: &mut PgConnection,
    cap: &CanEditBot,
    id: BotReportId,
    outcome: ReportOutcome,
    now: Timestamp,
) -> Result<(), ReportError> {
    let mut tx = conn.begin().await?;
    let done = sqlx::query(
        "UPDATE bot_reports SET outcome = $2, settled_by = $3::uuid, settled_at = 'epoch'::timestamptz + $4 * interval '1 microsecond'
         WHERE id = $1::uuid AND outcome IS NULL",
    )
    .bind(id.as_uuid().to_string())
    .bind(outcome.as_str())
    .bind(cap.agent().to_string())
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() == 0 {
        return Err(ReportError::Gone);
    }
    let mut details = AuditDetails::new();
    details.insert(AuditCode::from_static("outcome")?, AuditValue::Code(AuditCode::from_static(outcome.as_str())?))?;
    record(&mut tx, cap.agent(), "bot.report.settled", id, details).await?;
    tx.commit().await?;
    Ok(())
}

/// La suite donnée, par qui et quand (`AAAA-MM-JJ HH:MI`, UTC).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settled {
    pub outcome: ReportOutcome,
    pub by: String,
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub id: BotReportId,
    pub block: BlockId,
    pub version: Option<u64>,
    pub reason: ReportReason,
    pub comment: Option<String>,
    pub author: String,
    /// `AAAA-MM-JJ HH:MI`, UTC.
    pub at: String,
    /// `None` : personne n'y a encore répondu.
    pub settled: Option<Settled>,
}

#[derive(FromRow)]
struct Row {
    id: String,
    block: i64,
    version: Option<i64>,
    reason: String,
    lang: Option<String>,
    comment: Option<String>,
    author: String,
    at: String,
    outcome: Option<String>,
    settled_by: Option<String>,
    settled_at: Option<String>,
}

impl Row {
    /// `None` : une valeur que le code n'écrit jamais.
    fn read(self) -> Option<Report> {
        let lang = self.lang.map(|lang| Locale::parse(&lang)).transpose().ok()?;
        let settled = match (self.outcome, self.settled_by, self.settled_at) {
            (Some(outcome), Some(by), Some(at)) => Some(Settled { outcome: ReportOutcome::parse(&outcome)?, by, at }),
            _ => None,
        };
        Some(Report {
            id: BotReportId::parse(&self.id).ok()?,
            block: BlockId::new(u32::try_from(self.block).ok()?).ok()?,
            version: self.version.map(u64::try_from).transpose().ok()?,
            reason: ReportReason::read(&self.reason, lang)?,
            comment: self.comment,
            author: self.author,
            at: self.at,
            settled,
        })
    }
}

/// Les signalements ouverts de toute l'équipe, du plus ancien au plus récent.
pub async fn open(conn: &mut PgConnection, cap: &CanFollowBot) -> Result<Vec<Report>, RepoError> {
    read(conn, cap, None).await
}

/// Les suites données depuis `BOT_REPORT_ANSWER_SHOWN` aux signalements de cette personne, la plus récente d'abord.
pub async fn answered(conn: &mut PgConnection, cap: &CanFollowBot, now: Timestamp) -> Result<Vec<Report>, RepoError> {
    let since = now.checked_sub(limits::BOT_REPORT_ANSWER_SHOWN).map_err(|_| RepoError::Corrupt)?;
    read(conn, cap, Some(since)).await
}

async fn read(
    conn: &mut PgConnection,
    cap: &CanFollowBot,
    answered_since: Option<Timestamp>,
) -> Result<Vec<Report>, RepoError> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT r.id::text, r.block, r.version, r.reason, r.lang, r.comment, a.display_name AS author,
                to_char(r.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS at, r.outcome, s.display_name AS settled_by,
                to_char(r.settled_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS settled_at
         FROM bot_reports r JOIN agents a ON a.id = r.author_id LEFT JOIN agents s ON s.id = r.settled_by
         WHERE CASE WHEN $2::bigint IS NULL THEN r.outcome IS NULL
                    ELSE r.author_id = $1::uuid AND r.settled_at >= 'epoch'::timestamptz + $2 * interval '1 microsecond' END
         ORDER BY r.settled_at DESC, r.created_at, r.id LIMIT $3",
    )
    .bind(cap.agent().to_string())
    .bind(answered_since.map(|since| since.as_unix_micros()))
    .bind(i64::try_from(limits::BOT_REPORTS_OPEN_MAX).map_err(|_| RepoError::Corrupt)?)
    .fetch_all(conn)
    .await?;
    rows.into_iter().map(|row| row.read().ok_or(RepoError::Corrupt)).collect()
}

/// Supprime les signalements traités depuis plus de `BOT_REPORT_SETTLED_KEEP`, au plus `ACCESS_PURGE_BATCH_MAX` ; rend leur
/// nombre. Un signalement ouvert reste.
pub async fn purge(pool: &PgPool, now: Timestamp) -> Result<u64, RepoError> {
    let Ok(cutoff) = now.checked_sub(limits::BOT_REPORT_SETTLED_KEEP) else { return Ok(0) };
    let done = sqlx::query(
        "DELETE FROM bot_reports WHERE id IN (
           SELECT id FROM bot_reports WHERE outcome IS NOT NULL
            AND settled_at < 'epoch'::timestamptz + $1 * interval '1 microsecond' LIMIT $2)",
    )
    .bind(cutoff.as_unix_micros())
    .bind(limits::ACCESS_PURGE_BATCH_MAX)
    .execute(pool)
    .await?;
    Ok(done.rows_affected())
}

async fn record(
    tx: &mut PgConnection,
    by: AgentId,
    action: &'static str,
    id: BotReportId,
    details: AuditDetails,
) -> Result<(), ReportError> {
    let target = Some(AuditTarget::new("bot_report", id.as_uuid())?);
    let (actor, action) = (AuditActor::Agent(by), AuditCode::from_static(action)?);
    audit::append(tx, &AuditEntry { actor, action, target, ip_hash: None, details }).await?;
    Ok(())
}
