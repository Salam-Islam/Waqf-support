//! Lecture du tableau d'écarts (P2-T10c, EMAIL §4.7), réservée à `CanReception`. Aucune donnée personnelle : des jours,
//! nos adresses de boîte, des UID, des fins d'identifiants et des numéros de demande.

use domain::authz::CanReception;
use domain::limits::{GAP_BOARD_DAYS, GAP_BOARD_ROWS};
use domain::timestamp::Timestamp;
use sqlx::PgPool;

use crate::conversation::RepoError;

/// Le rapport le plus récent d'un jour (UTC) pour une boîte.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Report {
    pub day: String,
    pub mailbox: String,
    pub done: bool,
    pub partial: bool,
    pub missing: i32,
    pub unprocessed: i32,
    pub refused: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Gap {
    pub day: String,
    pub mailbox: String,
    /// `missing`, `unprocessed` ou `refused` (contrainte de la table).
    pub kind: String,
    pub folder: Option<String>,
    pub uid: Option<i64>,
    pub id_tail: Option<String>,
    /// La ligne du registre figure dans `/admin/emails` (rejetée, refusée ou en échec, pas purgée).
    pub listed: bool,
    /// Demande de l'email, s'il a été traité depuis le rapport.
    pub number: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Held {
    /// `AAAA-MM-JJ HH:MI`, UTC.
    pub held_at: String,
    pub mailbox: String,
    pub number: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Board {
    pub reports: Vec<Report>,
    pub gaps: Vec<Gap>,
    pub held: Vec<Held>,
    /// Nombre total de réponses retenues de la période, même au-delà des lignes montrées.
    pub held_total: i64,
}

/// Le dernier rapport de chaque boîte et de chaque jour de la période ; `$1` maintenant (µs), `$2` jours, `$3` lignes.
const REPORTS: &str = "WITH last AS (
    SELECT DISTINCT ON (r.mailbox_id, (r.ran_at AT TIME ZONE 'UTC')::date)
           r.*, to_char(r.ran_at AT TIME ZONE 'UTC', 'YYYY-MM-DD') AS day
      FROM reconcile_reports r
     WHERE r.ran_at > 'epoch'::timestamptz + $1 * interval '1 microsecond' - $2 * interval '1 day'
       AND r.ran_at <= 'epoch'::timestamptz + $1 * interval '1 microsecond'
     ORDER BY r.mailbox_id, (r.ran_at AT TIME ZONE 'UTC')::date, r.ran_at DESC, r.id DESC)
    SELECT l.day, b.address AS mailbox, l.outcome = 'done' AS done, l.partial, l.missing, l.unprocessed, l.refused
      FROM last l JOIN mailboxes b ON b.id = l.mailbox_id ORDER BY l.day DESC, b.address LIMIT $3";

/// Les écarts de ces mêmes rapports.
const GAPS: &str = "WITH last AS (
    SELECT DISTINCT ON (r.mailbox_id, (r.ran_at AT TIME ZONE 'UTC')::date)
           r.*, to_char(r.ran_at AT TIME ZONE 'UTC', 'YYYY-MM-DD') AS day
      FROM reconcile_reports r
     WHERE r.ran_at > 'epoch'::timestamptz + $1 * interval '1 microsecond' - $2 * interval '1 day'
       AND r.ran_at <= 'epoch'::timestamptz + $1 * interval '1 microsecond'
     ORDER BY r.mailbox_id, (r.ran_at AT TIME ZONE 'UTC')::date, r.ran_at DESC, r.id DESC)
    SELECT l.day, b.address AS mailbox, g.kind, g.folder, g.uid, right(g.inbound_id::text, 8) AS id_tail,
           COALESCE(e.status = 'rejected' OR o.outcome IN ('refused', 'failed'), false)
             AND NOT EXISTS (SELECT 1 FROM inbound_purges p WHERE p.inbound_id = g.inbound_id) AS listed,
           c.number
      FROM last l JOIN mailboxes b ON b.id = l.mailbox_id JOIN reconcile_gaps g ON g.report_id = l.id
      LEFT JOIN inbound_emails e ON e.id = g.inbound_id
      LEFT JOIN inbound_outcomes o ON o.inbound_id = g.inbound_id
      LEFT JOIN messages m ON m.id = o.message_id
      LEFT JOIN conversations c ON c.id = m.conversation_id
     ORDER BY l.day DESC, b.address, g.kind, g.id LIMIT $3";

/// Réponses retenues seulement : un accusé de réception retenu n'a pas de message `held`.
const HELD: &str = "SELECT to_char(o.held_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS held_at,
           b.address AS mailbox, c.number
      FROM outbox o JOIN messages m ON m.id = o.message_id
      JOIN conversations c ON c.id = m.conversation_id JOIN mailboxes b ON b.id = c.mailbox_id
     WHERE o.kind = 'send_email' AND m.delivery = 'held'
       AND o.held_at > 'epoch'::timestamptz + $1 * interval '1 microsecond' - $2 * interval '1 day'
     ORDER BY o.held_at DESC, o.id DESC LIMIT $3";

const HELD_TOTAL: &str = "SELECT count(*) FROM outbox o JOIN messages m ON m.id = o.message_id
      JOIN conversations c ON c.id = m.conversation_id JOIN mailboxes b ON b.id = c.mailbox_id
     WHERE o.kind = 'send_email' AND m.delivery = 'held'
       AND o.held_at > 'epoch'::timestamptz + $1 * interval '1 microsecond' - $2 * interval '1 day'";

pub async fn read(pool: &PgPool, _reception: &CanReception, now: Timestamp) -> Result<Board, RepoError> {
    let reports: Vec<Report> = sqlx::query_as(REPORTS)
        .bind(now.as_unix_micros())
        .bind(GAP_BOARD_DAYS)
        .bind(GAP_BOARD_ROWS)
        .fetch_all(pool)
        .await?;
    let gaps: Vec<Gap> = sqlx::query_as(GAPS)
        .bind(now.as_unix_micros())
        .bind(GAP_BOARD_DAYS)
        .bind(GAP_BOARD_ROWS)
        .fetch_all(pool)
        .await?;
    let held: Vec<Held> = sqlx::query_as(HELD)
        .bind(now.as_unix_micros())
        .bind(GAP_BOARD_DAYS)
        .bind(GAP_BOARD_ROWS)
        .fetch_all(pool)
        .await?;
    let held_total: i64 =
        sqlx::query_scalar(HELD_TOTAL).bind(now.as_unix_micros()).bind(GAP_BOARD_DAYS).fetch_one(pool).await?;
    Ok(Board { reports, gaps, held, held_total })
}
