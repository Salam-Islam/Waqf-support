//! Durées de conservation (P2-T8b4, migration 0095) : marque en base les bruts et les fichiers envoyés dont la durée est
//! passée, et met leur contenu dans `erasure_blobs`, dans la même requête. La tâche `effacement` supprime ensuite le
//! fichier (`erasure::clean_blob`), sous le verrou de l'empreinte et s'il ne sert plus : un arrêt entre les deux ne
//! perd rien. Les lignes restent. La base refuse un email trop récent ou pas traité, et une demande pas fermée.

use domain::Timestamp;
use domain::limits;
use domain::service_settings::Kept;
use sqlx::PgPool;

use crate::conversation::RepoError;

/// Où reprendre la lecture du registre : le dernier brut marqué. Sans lui, chaque lot relirait tous les bruts purgés.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawCursor {
    received_us: i64,
    id: String,
}

impl Default for RawCursor {
    fn default() -> Self {
        Self { received_us: 0, id: "00000000-0000-0000-0000-000000000000".to_owned() }
    }
}

/// Ce qu'une suppression emporterait : nombre d'éléments et octets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Due {
    pub items: i64,
    pub bytes: i64,
}

/// Marque au plus `RETENTION_BATCH_MAX` bruts reçus avant `cutoff`, après `after`, les plus anciens d'abord. Jamais un
/// email sans issue, refusé, en échec ou encore dans la file de traitement : il se lit ou se rejoue depuis son brut. Rend leur nombre et avance `after`.
pub async fn purge_raws(
    pool: &PgPool,
    cutoff: Timestamp,
    now: Timestamp,
    after: &mut RawCursor,
) -> Result<usize, RepoError> {
    let rows: Vec<(i64, String)> = sqlx::query_as(
        "WITH due AS (
           SELECT i.id, i.received_at, i.raw_sha256 FROM inbound_emails i JOIN inbound_outcomes o ON o.inbound_id = i.id
            WHERE i.status = 'stored' AND i.received_at < 'epoch'::timestamptz + $1 * interval '1 microsecond'
              AND (i.received_at, i.id) > ('epoch'::timestamptz + $2 * interval '1 microsecond', $3::uuid)
              AND o.outcome IN ('ingested', 'duplicate', 'canary')
              AND NOT EXISTS (SELECT 1 FROM inbound_purges p WHERE p.inbound_id = i.id)
              AND NOT EXISTS (SELECT 1 FROM inbound_queue q WHERE q.inbound_id = i.id)
            ORDER BY i.received_at, i.id LIMIT $4
         ), purged AS (
           INSERT INTO inbound_purges (inbound_id, reason, purged_at)
             SELECT id, 'retention', 'epoch'::timestamptz + $5 * interval '1 microsecond' FROM due
           ON CONFLICT (inbound_id) DO NOTHING RETURNING inbound_id
         ), queued AS (
           INSERT INTO erasure_blobs (blob_sha256, queued_at)
             SELECT d.raw_sha256, 'epoch'::timestamptz + $5 * interval '1 microsecond'
               FROM due d JOIN purged p ON p.inbound_id = d.id
           ON CONFLICT (blob_sha256) DO NOTHING
         )
         SELECT (extract(epoch FROM received_at) * 1000000)::bigint, id::text FROM due ORDER BY received_at, id",
    )
    .bind(cutoff.as_unix_micros())
    .bind(after.received_us)
    .bind(&after.id)
    .bind(i64::from(limits::RETENTION_BATCH_MAX))
    .bind(now.as_unix_micros())
    .fetch_all(pool)
    .await?;
    if let Some((received_us, id)) = rows.last() {
        *after = RawCursor { received_us: *received_us, id: id.clone() };
    }
    Ok(rows.len())
}

/// Marque au plus `RETENTION_BATCH_MAX` fichiers envoyés d'une demande fermée avant `cutoff`, leur réponse partie. Une
/// demande fermée ne se rouvre pas ; une demande jamais fermée garde ses fichiers. Rend leur nombre.
pub async fn purge_sent_files(pool: &PgPool, cutoff: Timestamp, now: Timestamp) -> Result<usize, RepoError> {
    let purged = sqlx::query_scalar::<_, i64>(
        "WITH due AS (
           SELECT f.id FROM reply_files f JOIN conversations c ON c.id = f.conversation_id
            WHERE f.message_id IS NOT NULL AND f.purged_at IS NULL AND c.status = 'closed'
              AND c.status_since < 'epoch'::timestamptz + $1 * interval '1 microsecond'
              AND NOT EXISTS (SELECT 1 FROM outbox o WHERE o.message_id = f.message_id AND o.kind = 'send_email'
                                AND o.sent_at IS NULL)
            LIMIT $2 FOR UPDATE OF f SKIP LOCKED
         ), purged AS (
           UPDATE reply_files SET purged_at = 'epoch'::timestamptz + $3 * interval '1 microsecond'
            WHERE id IN (SELECT id FROM due) RETURNING blob_sha256
         ), queued AS (
           INSERT INTO erasure_blobs (blob_sha256, queued_at)
             SELECT DISTINCT blob_sha256, 'epoch'::timestamptz + $3 * interval '1 microsecond' FROM purged
           ON CONFLICT (blob_sha256) DO NOTHING
         )
         SELECT count(*) FROM purged",
    )
    .bind(cutoff.as_unix_micros())
    .bind(i64::from(limits::RETENTION_BATCH_MAX))
    .bind(now.as_unix_micros())
    .fetch_one(pool)
    .await?;
    usize::try_from(purged).map_err(|_| RepoError::Corrupt)
}

/// Essai : les bruts que `purge_raws` emporterait, en plusieurs lots. Lecture seule.
pub async fn due_raws(pool: &PgPool, cutoff: Timestamp) -> Result<Due, RepoError> {
    due(
        pool,
        "SELECT count(*), coalesce(sum(i.size_bytes), 0)::bigint
           FROM inbound_emails i JOIN inbound_outcomes o ON o.inbound_id = i.id
          WHERE i.status = 'stored' AND i.received_at < 'epoch'::timestamptz + $1 * interval '1 microsecond'
            AND o.outcome IN ('ingested', 'duplicate', 'canary')
            AND NOT EXISTS (SELECT 1 FROM inbound_purges p WHERE p.inbound_id = i.id)
            AND NOT EXISTS (SELECT 1 FROM inbound_queue q WHERE q.inbound_id = i.id)",
        cutoff,
    )
    .await
}

/// Essai : les fichiers que `purge_sent_files` emporterait, en plusieurs lots. Lecture seule.
pub async fn due_sent_files(pool: &PgPool, cutoff: Timestamp) -> Result<Due, RepoError> {
    due(
        pool,
        "SELECT count(*), coalesce(sum(f.size_bytes), 0)::bigint
           FROM reply_files f JOIN conversations c ON c.id = f.conversation_id
          WHERE f.message_id IS NOT NULL AND f.purged_at IS NULL AND c.status = 'closed'
            AND c.status_since < 'epoch'::timestamptz + $1 * interval '1 microsecond'
            AND NOT EXISTS (SELECT 1 FROM outbox o WHERE o.message_id = f.message_id AND o.kind = 'send_email'
                                AND o.sent_at IS NULL)",
        cutoff,
    )
    .await
}

/// Ce que ces durées emporteraient à `now`, dans l'ordre de `Kept`. Lecture seule.
pub async fn due_kept(pool: &PgPool, kept: Kept, now: Timestamp) -> Result<[i64; 5], RepoError> {
    let micros = |keep| now.checked_sub(keep).map(|at| at.as_unix_micros()).map_err(|_| RepoError::Corrupt);
    let (files, emails, entries, reports, feedback) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM attachments a JOIN messages m ON m.id = a.message_id
                  WHERE a.purged_at IS NULL
                    AND attachment_expiry(m.created_at, $2) <= 'epoch'::timestamptz + $1 * interval '1 microsecond'),
                (SELECT count(*) FROM bot_list_answers a JOIN bot_list_entries e ON e.id = a.entry_id
                  WHERE a.is_email AND e.created_at < 'epoch'::timestamptz + $3 * interval '1 microsecond'),
                (SELECT count(*) FROM bot_list_entries WHERE status IN ('done', 'discarded')
                    AND status_since < 'epoch'::timestamptz + $4 * interval '1 microsecond'),
                (SELECT count(*) FROM bot_reports WHERE outcome IS NOT NULL
                    AND settled_at < 'epoch'::timestamptz + $5 * interval '1 microsecond'),
                (SELECT count(*) FROM article_feedback
                  WHERE created_at < 'epoch'::timestamptz + $6 * interval '1 microsecond')",
    )
    .bind(now.as_unix_micros())
    .bind(i32::try_from(kept.received_file_days()).map_err(|_| RepoError::Corrupt)?)
    .bind(micros(kept.list_email())?)
    .bind(micros(kept.list_settled())?)
    .bind(micros(kept.report())?)
    .bind(micros(kept.feedback())?)
    .fetch_one(pool)
    .await?;
    Ok([files, emails, entries, reports, feedback])
}

async fn due(pool: &PgPool, sql: &'static str, cutoff: Timestamp) -> Result<Due, RepoError> {
    let (items, bytes) = sqlx::query_as(sql).bind(cutoff.as_unix_micros()).fetch_one(pool).await?;
    Ok(Due { items, bytes })
}
