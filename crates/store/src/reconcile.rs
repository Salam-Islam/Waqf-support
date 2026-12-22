//! Rapprochement de chaque boîte avec le registre des emails reçus (P2-T10b, EMAIL §4.7, tables `reconcile_reports` et
//! `reconcile_gaps`). Rôle `app_rw`. Rien de personnel n'est lu ni écrit ici : des UID, des identifiants internes et des
//! nombres. Les `Message-ID` de la boîte ne servent qu'à une comparaison, jamais gardés.

use domain::ids::MailboxId;
use domain::limits::{
    MAX_MAILBOXES, RECONCILE_KEEP, RECONCILE_MAX_GAPS, RECONCILE_PERIOD, RECONCILE_UNPROCESSED_GRACE,
};
use domain::mailbox::{ImapUid, MailCursor, MailFolder, UidValidity};
use domain::reconcile::{Compared, Listing, Seen, compare};
use domain::timestamp::Timestamp;
use sqlx::PgPool;

use crate::conversation::RepoError;

fn seconds(duration: std::time::Duration) -> Result<i64, RepoError> {
    i64::try_from(duration.as_secs()).map_err(|_| RepoError::Corrupt)
}

fn folder_name(folder: MailFolder) -> &'static str {
    match folder {
        MailFolder::Inbox => "inbox",
        MailFolder::Junk => "junk",
    }
}

/// Les boîtes activées sans rapport abouti depuis `RECONCILE_PERIOD` : leur rapport est dû. Au plus `MAX_MAILBOXES`.
pub async fn due(pool: &PgPool, now: Timestamp) -> Result<Vec<MailboxId>, RepoError> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT b.id::text FROM mailboxes b
         WHERE b.enabled AND NOT EXISTS (
           SELECT 1 FROM reconcile_reports r WHERE r.mailbox_id = b.id AND r.outcome = 'done'
             AND r.ran_at > 'epoch'::timestamptz + $1 * interval '1 microsecond' - $2 * interval '1 second'
             AND r.ran_at <= 'epoch'::timestamptz + $1 * interval '1 microsecond')
         ORDER BY b.id LIMIT $3",
    )
    .bind(now.as_unix_micros())
    .bind(seconds(RECONCILE_PERIOD)?)
    .bind(i64::try_from(MAX_MAILBOXES).map_err(|_| RepoError::Corrupt)?)
    .fetch_all(pool)
    .await?;
    ids.iter().map(|id| MailboxId::parse(id).map_err(|_| RepoError::Corrupt)).collect()
}

/// Compare un dossier listé au registre : curseur de relève, lignes inscrites sous ces UID et `Message-ID` déjà reçus,
/// lus dans un seul instantané (une relève qui écrit pendant ce temps est vue en entier ou pas du tout).
pub async fn compare_folder(
    pool: &PgPool,
    mailbox: MailboxId,
    folder: MailFolder,
    listing: &Listing,
) -> Result<Compared, RepoError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let cursor: Option<(Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT CASE WHEN $2 = 'inbox' THEN uid_validity ELSE junk_uid_validity END,
                CASE WHEN $2 = 'inbox' THEN last_uid ELSE junk_last_uid END
         FROM mailboxes WHERE id = $1::uuid",
    )
    .bind(mailbox.to_string())
    .bind(folder_name(folder))
    .fetch_optional(&mut *tx)
    .await?;
    let cursor = match cursor.ok_or(RepoError::NotFound)? {
        (Some(validity), Some(last)) => Some(MailCursor {
            uid_validity: u32::try_from(validity).ok().and_then(UidValidity::new).ok_or(RepoError::Corrupt)?,
            last_uid: u32::try_from(last).map_err(|_| RepoError::Corrupt)?,
        }),
        _ => None,
    };
    let uids: Vec<i64> = listing.emails.iter().map(|(uid, _)| i64::from(uid.get())).collect();
    let ids: Vec<Option<String>> = listing.emails.iter().map(|(_, id)| id.clone()).collect();
    let rows: Vec<(i64, bool, bool)> = sqlx::query_as(
        "SELECT l.uid,
                EXISTS (SELECT 1 FROM inbound_emails i WHERE i.mailbox_id = $1::uuid AND i.folder = $2
                          AND i.uid_validity = $3 AND i.uid = l.uid),
                l.mid IS NOT NULL AND EXISTS (SELECT 1 FROM email_meta e WHERE e.rfc_message_id = l.mid)
         FROM unnest($4::bigint[], $5::text[]) AS l(uid, mid)",
    )
    .bind(mailbox.to_string())
    .bind(folder_name(folder))
    .bind(i64::from(listing.uid_validity.get()))
    .bind(&uids)
    .bind(&ids)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let seen = rows
        .into_iter()
        .map(|(uid, registered, known_message_id)| {
            let uid = u32::try_from(uid).ok().and_then(ImapUid::new).ok_or(RepoError::Corrupt)?;
            Ok(Seen { uid, registered, known_message_id })
        })
        .collect::<Result<Vec<_>, RepoError>>()?;
    Ok(compare(listing.uid_validity, cursor, &seen))
}

/// Écarts du côté du registre, sur `RECONCILE_PERIOD` : identifiants des lignes, au plus `RECONCILE_MAX_GAPS` de chaque
/// sorte, et leur nombre exact.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RegistryGaps {
    /// Stockés sans issue depuis plus de `RECONCILE_UNPROCESSED_GRACE`.
    pub unprocessed: (u32, Vec<String>),
    /// Rejetés à la relève (trop gros) ou refusés au traitement (`refused`, `failed`).
    pub refused: (u32, Vec<String>),
}

pub async fn registry_gaps(pool: &PgPool, mailbox: MailboxId, now: Timestamp) -> Result<RegistryGaps, RepoError> {
    let rows: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT kind, id::text, total FROM (
           SELECT kind, id, count(*) OVER (PARTITION BY kind) AS total,
                  row_number() OVER (PARTITION BY kind ORDER BY received_at, id) AS n
           FROM (SELECT i.id, i.received_at,
                        CASE WHEN i.status = 'rejected' OR o.outcome IN ('refused', 'failed') THEN 'refused'
                             WHEN o.inbound_id IS NULL
                              AND i.received_at <= 'epoch'::timestamptz + $2 * interval '1 microsecond' - $4 * interval '1 second'
                             THEN 'unprocessed' END AS kind
                 FROM inbound_emails i LEFT JOIN inbound_outcomes o ON o.inbound_id = i.id
                 WHERE i.mailbox_id = $1::uuid
                   AND i.received_at > 'epoch'::timestamptz + $2 * interval '1 microsecond' - $3 * interval '1 second'
                   AND i.received_at <= 'epoch'::timestamptz + $2 * interval '1 microsecond') AS e
           WHERE kind IS NOT NULL) AS g
         WHERE n <= $5 ORDER BY kind, n",
    )
    .bind(mailbox.to_string())
    .bind(now.as_unix_micros())
    .bind(seconds(RECONCILE_PERIOD)?)
    .bind(seconds(RECONCILE_UNPROCESSED_GRACE)?)
    .bind(i64::from(RECONCILE_MAX_GAPS))
    .fetch_all(pool)
    .await?;
    let mut gaps = RegistryGaps::default();
    for (kind, id, total) in rows {
        let entry = if kind == "refused" { &mut gaps.refused } else { &mut gaps.unprocessed };
        entry.0 = u32::try_from(total).map_err(|_| RepoError::Corrupt)?;
        entry.1.push(id);
    }
    Ok(gaps)
}

/// Ce que le rapport d'une boîte a trouvé.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    pub listed: u32,
    pub pending: u32,
    /// Emails de la boîte absents du registre : dossier, UIDVALIDITY et UID.
    pub missing: Vec<(MailFolder, UidValidity, ImapUid)>,
    pub registry: RegistryGaps,
}

impl Found {
    /// Nombre d'écarts, toutes sortes confondues.
    pub fn gaps(&self) -> u64 {
        let missing = u64::try_from(self.missing.len()).unwrap_or(u64::MAX);
        missing
            .saturating_add(u64::from(self.registry.unprocessed.0))
            .saturating_add(u64::from(self.registry.refused.0))
    }
}

/// Inscrit le rapport d'une boîte (abouti, ou impossible avec son code) et ses écarts, dans une transaction. Au plus
/// `RECONCILE_MAX_GAPS` emails absents sont gardés un à un ; leur nombre, lui, est exact.
pub async fn record(
    pool: &PgPool,
    mailbox: MailboxId,
    now: Timestamp,
    found: &Result<Found, &'static str>,
) -> Result<(), RepoError> {
    let count = |n: usize| i32::try_from(n).map_err(|_| RepoError::Corrupt);
    let number = |n: u32| i32::try_from(n).map_err(|_| RepoError::Corrupt);
    let (failure, listed, pending, missing, unprocessed, refused) = match found {
        Ok(f) => (
            None,
            number(f.listed)?,
            number(f.pending)?,
            count(f.missing.len())?,
            number(f.registry.unprocessed.0)?,
            number(f.registry.refused.0)?,
        ),
        Err(code) => (Some(*code), 0, 0, 0, 0, 0),
    };
    let mut tx = pool.begin().await?;
    let report: String = sqlx::query_scalar(
        "INSERT INTO reconcile_reports (mailbox_id, ran_at, outcome, failure, listed, pending, missing, unprocessed, refused)
         VALUES ($1::uuid, 'epoch'::timestamptz + $2 * interval '1 microsecond', CASE WHEN $3::text IS NULL THEN 'done' ELSE 'failed' END,
                 $3, $4, $5, $6, $7, $8)
         RETURNING id::text",
    )
    .bind(mailbox.to_string())
    .bind(now.as_unix_micros())
    .bind(failure)
    .bind(listed)
    .bind(pending)
    .bind(missing)
    .bind(unprocessed)
    .bind(refused)
    .fetch_one(&mut *tx)
    .await?;
    if let Ok(found) = found {
        let kept = usize::try_from(RECONCILE_MAX_GAPS).map_err(|_| RepoError::Corrupt)?;
        let missing = found.missing.iter().take(kept);
        let folders: Vec<&str> = missing.clone().map(|(folder, _, _)| folder_name(*folder)).collect();
        let validities: Vec<i64> = missing.clone().map(|(_, validity, _)| i64::from(validity.get())).collect();
        let uids: Vec<i64> = missing.map(|(_, _, uid)| i64::from(uid.get())).collect();
        sqlx::query(
            "INSERT INTO reconcile_gaps (report_id, kind, folder, uid_validity, uid)
             SELECT $1::uuid, 'missing', f, v, u FROM unnest($2::text[], $3::bigint[], $4::bigint[]) AS g(f, v, u)",
        )
        .bind(&report)
        .bind(&folders)
        .bind(&validities)
        .bind(&uids)
        .execute(&mut *tx)
        .await?;
        for (kind, ids) in [("unprocessed", &found.registry.unprocessed.1), ("refused", &found.registry.refused.1)] {
            sqlx::query(
                "INSERT INTO reconcile_gaps (report_id, kind, inbound_id)
                 SELECT $1::uuid, $2, i::uuid FROM unnest($3::text[]) AS g(i)",
            )
            .bind(&report)
            .bind(kind)
            .bind(ids)
            .execute(&mut *tx)
            .await?;
        }
    }
    Ok(tx.commit().await?)
}

/// Verdict des derniers rapports des boîtes activées : boîtes dont le dernier rapport porte des écarts, et boîtes dont
/// le dernier rapport est impossible.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Latest {
    pub with_gaps: u32,
    pub failed: u32,
}

pub async fn latest(pool: &PgPool, now: Timestamp) -> Result<Latest, RepoError> {
    let (with_gaps, failed): (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE r.outcome = 'done' AND r.missing + r.unprocessed + r.refused > 0),
                count(*) FILTER (WHERE r.outcome = 'failed')
         FROM mailboxes b JOIN LATERAL (
           SELECT outcome, missing, unprocessed, refused FROM reconcile_reports r
            WHERE r.mailbox_id = b.id AND r.ran_at <= 'epoch'::timestamptz + $1 * interval '1 microsecond'
            ORDER BY r.ran_at DESC, r.id DESC LIMIT 1) AS r ON true
         WHERE b.enabled",
    )
    .bind(now.as_unix_micros())
    .fetch_one(pool)
    .await?;
    Ok(Latest {
        with_gaps: u32::try_from(with_gaps).map_err(|_| RepoError::Corrupt)?,
        failed: u32::try_from(failed).map_err(|_| RepoError::Corrupt)?,
    })
}

/// Supprime les rapports plus vieux que `RECONCILE_KEEP` (leurs écarts suivent) et rend leur nombre.
pub async fn purge(pool: &PgPool, now: Timestamp) -> Result<u64, RepoError> {
    let deleted = sqlx::query(
        "DELETE FROM reconcile_reports
          WHERE ran_at < 'epoch'::timestamptz + $1 * interval '1 microsecond' - $2 * interval '1 second'",
    )
    .bind(now.as_unix_micros())
    .bind(seconds(RECONCILE_KEEP)?)
    .execute(pool)
    .await?;
    Ok(deleted.rows_affected())
}
