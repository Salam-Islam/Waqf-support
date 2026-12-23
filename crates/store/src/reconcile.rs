//! Rapprochement de chaque boîte avec le registre des emails reçus (P2-T10b, EMAIL §4.7, tables `reconcile_reports` et
//! `reconcile_gaps`). Rôle `app_rw`. Rien de personnel n'est lu ni écrit ici : des UID, des identifiants internes et des
//! nombres. Les `Message-ID` de la boîte ne servent qu'à une comparaison, jamais gardés.

use domain::ids::MailboxId;
use domain::limits::{
    MAX_MAILBOXES, RECONCILE_KEEP, RECONCILE_MAX_GAPS, RECONCILE_OVERDUE, RECONCILE_PERIOD, RECONCILE_UNPROCESSED_GRACE,
};
use domain::mailbox::{ImapUid, MailCursor, MailFolder, UidValidity};
use domain::reconcile::{Compared, Listing, PendingMark, Seen, carry, compare};
use domain::timestamp::Timestamp;
use sqlx::{PgConnection, PgPool};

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

fn folder_of(name: &str) -> Result<MailFolder, RepoError> {
    match name {
        "inbox" => Ok(MailFolder::Inbox),
        "junk" => Ok(MailFolder::Junk),
        _ => Err(RepoError::Corrupt),
    }
}

/// Les boîtes activées sans rapport abouti depuis `RECONCILE_PERIOD` : leur rapport est dû. Au plus `MAX_MAILBOXES`,
/// dans l'ordre où les faire : sans rapport abouti d'abord (la moins récemment tentée en tête), puis le rapport abouti le
/// plus ancien. Un passage borné par son budget ne laisse ainsi aucune boîte toujours derrière les autres.
pub async fn due(pool: &PgPool, now: Timestamp) -> Result<Vec<MailboxId>, RepoError> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT b.id::text FROM mailboxes b
         WHERE b.enabled AND NOT EXISTS (
           SELECT 1 FROM reconcile_reports r WHERE r.mailbox_id = b.id AND r.outcome = 'done'
             AND r.ran_at > 'epoch'::timestamptz + $1 * interval '1 microsecond' - $2 * interval '1 second'
             AND r.ran_at <= 'epoch'::timestamptz + $1 * interval '1 microsecond')
         ORDER BY (SELECT max(r.ran_at) FROM reconcile_reports r WHERE r.mailbox_id = b.id AND r.outcome = 'done') NULLS FIRST,
                  (SELECT max(r.ran_at) FROM reconcile_reports r WHERE r.mailbox_id = b.id) NULLS FIRST, b.id
         LIMIT $3",
    )
    .bind(now.as_unix_micros())
    .bind(seconds(RECONCILE_PERIOD)?)
    .bind(i64::try_from(MAX_MAILBOXES).map_err(|_| RepoError::Corrupt)?)
    .fetch_all(pool)
    .await?;
    ids.iter().map(|id| MailboxId::parse(id).map_err(|_| RepoError::Corrupt)).collect()
}

/// Compare un dossier listé au registre : curseur de relève, repère du rapport précédent (`carry`), lignes inscrites ou
/// copies connues sous ces UID, et `Message-ID` déjà reçus par cette boîte, lus dans un seul instantané (une relève qui écrit pendant ce temps est vue en entier ou pas du tout).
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
    // Le repère du rapport précédent, lu avec le curseur : une relève qui l'a dépassé entre-temps le fait tomber.
    let held = held_in(&mut tx, mailbox).await?.into_iter().find(|(of, _)| *of == folder).map(|(_, mark)| mark);
    let uids: Vec<i64> = listing.emails.iter().map(|(uid, _, _)| i64::from(uid.get())).collect();
    let ids: Vec<Option<String>> = listing.emails.iter().map(|(_, id, _)| id.clone()).collect();
    let rows: Vec<(i64, bool, bool)> = sqlx::query_as(
        "SELECT l.uid,
                EXISTS (SELECT 1 FROM inbound_emails i WHERE i.mailbox_id = $1::uuid AND i.folder = $2
                          AND i.uid_validity = $3 AND i.uid = l.uid)
                OR EXISTS (SELECT 1 FROM inbound_copies k WHERE k.mailbox_id = $1::uuid AND k.folder = $2
                             AND k.uid_validity = $3 AND k.uid = l.uid),
                l.mid IS NOT NULL AND EXISTS (
                  SELECT 1 FROM email_meta e JOIN messages m ON m.id = e.message_id_pk
                    JOIN conversations c ON c.id = m.conversation_id
                   WHERE e.rfc_message_id = l.mid AND c.mailbox_id = $1::uuid)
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
            // Arrivée inconnue : la plus ancienne possible, pour que le rapport suivant ne la saute pas.
            let arrived = listing
                .emails
                .iter()
                .find(|(listed, _, _)| *listed == uid)
                .and_then(|(_, _, arrived)| *arrived)
                .unwrap_or(Timestamp::EPOCH);
            Ok(Seen { uid, registered, known_message_id, arrived })
        })
        .collect::<Result<Vec<_>, RepoError>>()?;
    let mut compared = compare(listing.uid_validity, cursor, &seen);
    compared.mark = carry(listing, cursor, compared.mark, held);
    Ok(compared)
}

/// Écarts du côté du registre, reçus depuis le début de la période du rapport : identifiants des lignes, au plus `RECONCILE_MAX_GAPS` de chaque
/// sorte, et leur nombre exact.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RegistryGaps {
    /// Stockés sans issue depuis plus de `RECONCILE_UNPROCESSED_GRACE`.
    pub unprocessed: (u32, Vec<String>),
    /// Rejetés à la relève (trop gros) ou refusés au traitement (`refused`, `failed`).
    pub refused: (u32, Vec<String>),
}

/// Un email au brut purgé (personne effacée, relu ou non de la boîte) n'est jamais un écart : plus rien n'est à traiter.
pub async fn registry_gaps(
    pool: &PgPool,
    mailbox: MailboxId,
    since: Timestamp,
    now: Timestamp,
) -> Result<RegistryGaps, RepoError> {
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
                   AND NOT EXISTS (SELECT 1 FROM inbound_purges p WHERE p.inbound_id = i.id)
                   AND i.received_at > 'epoch'::timestamptz + $3 * interval '1 microsecond'
                   AND i.received_at <= 'epoch'::timestamptz + $2 * interval '1 microsecond') AS e
           WHERE kind IS NOT NULL) AS g
         WHERE n <= $5 ORDER BY kind, n",
    )
    .bind(mailbox.to_string())
    .bind(now.as_unix_micros())
    .bind(since.as_unix_micros())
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Début de la période comparée (`domain::reconcile::window`).
    pub covered_from: Timestamp,
    /// Période raccourcie par le plafond, ou dossier sauté (trop d'emails).
    pub partial: bool,
    /// Plus ancien instant pas encore vérifié : arrivée du plus ancien email pas encore relevé, ou début de la période
    /// si un dossier a été sauté. Le rapport suivant ne commence pas après.
    pub open_since: Option<Timestamp>,
    /// Repère des emails pas encore relevés, par dossier (au plus un par dossier).
    pub marks: Vec<(MailFolder, PendingMark)>,
    pub listed: u32,
    pub pending: u32,
    /// Emails de la boîte absents du registre : dossier, UIDVALIDITY et UID.
    pub missing: Vec<(MailFolder, UidValidity, ImapUid)>,
    pub registry: RegistryGaps,
}

impl Default for Found {
    fn default() -> Self {
        Self {
            covered_from: Timestamp::EPOCH,
            partial: false,
            open_since: None,
            marks: Vec::new(),
            listed: 0,
            pending: 0,
            missing: Vec::new(),
            registry: RegistryGaps::default(),
        }
    }
}

/// Début de la période du prochain rapport d'une boîte : son dernier rapport abouti, ou l'instant pas encore vérifié
/// qu'il a laissé (`open_since`) s'il est plus ancien ; à défaut son premier rapport
/// (en panne depuis le début) ; `None` si elle n'a jamais été rapprochée.
pub async fn start(pool: &PgPool, mailbox: MailboxId) -> Result<Option<Timestamp>, RepoError> {
    let start: Option<i64> = sqlx::query_scalar(
        "SELECT (extract(epoch FROM COALESCE(
                   (SELECT LEAST(ran_at, open_since) FROM reconcile_reports
                     WHERE mailbox_id = $1::uuid AND outcome = 'done' ORDER BY ran_at DESC, id DESC LIMIT 1),
                   (SELECT min(ran_at) FROM reconcile_reports WHERE mailbox_id = $1::uuid))) * 1000000)::bigint",
    )
    .bind(mailbox.to_string())
    .fetch_one(pool)
    .await?;
    start.map(|micros| Timestamp::from_unix_micros(micros).map_err(|_| RepoError::Corrupt)).transpose()
}

/// Repères du dernier rapport abouti d'une boîte que la relève n'a pas encore dépassés : son curseur n'a pas la même
/// UIDVALIDITY, ou s'arrête avant le plus grand UID du repère.
pub async fn held(pool: &PgPool, mailbox: MailboxId) -> Result<Vec<(MailFolder, PendingMark)>, RepoError> {
    let mut conn = pool.acquire().await?;
    held_in(&mut conn, mailbox).await
}

async fn held_in(conn: &mut PgConnection, mailbox: MailboxId) -> Result<Vec<(MailFolder, PendingMark)>, RepoError> {
    let rows: Vec<(String, i64, i64, i64)> = sqlx::query_as(
        "SELECT p.folder, p.uid_validity, p.uid, (extract(epoch FROM p.arrived) * 1000000)::bigint
         FROM reconcile_pending p JOIN mailboxes b ON b.id = $1::uuid
         WHERE p.report_id = (SELECT id FROM reconcile_reports WHERE mailbox_id = $1::uuid AND outcome = 'done'
                               ORDER BY ran_at DESC, id DESC LIMIT 1)
           AND NOT COALESCE(CASE WHEN p.folder = 'inbox' THEN b.uid_validity = p.uid_validity AND b.last_uid >= p.uid
                                 ELSE b.junk_uid_validity = p.uid_validity AND b.junk_last_uid >= p.uid END, false)
         ORDER BY p.folder",
    )
    .bind(mailbox.to_string())
    .fetch_all(&mut *conn)
    .await?;
    rows.into_iter()
        .map(|(folder, validity, uid, arrived)| {
            let mark = PendingMark {
                uid_validity: u32::try_from(validity).ok().and_then(UidValidity::new).ok_or(RepoError::Corrupt)?,
                last_uid: u32::try_from(uid).ok().and_then(ImapUid::new).ok_or(RepoError::Corrupt)?,
                since: Timestamp::from_unix_micros(arrived).map_err(|_| RepoError::Corrupt)?,
            };
            Ok((folder_of(&folder)?, mark))
        })
        .collect()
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
/// `RECONCILE_MAX_GAPS` emails absents sont gardés un à un ; leur nombre, lui, est exact. Rend `false`, sans rien
/// inscrire, si un rapport abouti de la période existe déjà (passage concurrent).
pub async fn record(
    pool: &PgPool,
    mailbox: MailboxId,
    now: Timestamp,
    found: &Result<Found, &'static str>,
) -> Result<bool, RepoError> {
    let count = |n: usize| i32::try_from(n).map_err(|_| RepoError::Corrupt);
    let number = |n: u32| i32::try_from(n).map_err(|_| RepoError::Corrupt);
    let (covered_from, partial, open_since) = match found {
        Ok(f) => (Some(f.covered_from.as_unix_micros()), f.partial, f.open_since.map(|at| at.as_unix_micros())),
        Err(_) => (None, false, None),
    };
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
    // Deux passages concurrents (deux instances) : un seul rapport par boîte et par période. Le verrou consultatif dure
    // le temps de cette transaction, jamais celui de la lecture IMAP.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('reconcile_reports'), hashtext($1))")
        .bind(mailbox.to_string())
        .execute(&mut *tx)
        .await?;
    let already: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM reconcile_reports WHERE mailbox_id = $1::uuid AND outcome = 'done'
           AND ran_at > 'epoch'::timestamptz + $2 * interval '1 microsecond' - $3 * interval '1 second')",
    )
    .bind(mailbox.to_string())
    .bind(now.as_unix_micros())
    .bind(seconds(RECONCILE_PERIOD)?)
    .fetch_one(&mut *tx)
    .await?;
    if already {
        return Ok(false);
    }
    let report: String = sqlx::query_scalar(
        "INSERT INTO reconcile_reports (mailbox_id, ran_at, outcome, failure, listed, pending, missing, unprocessed, refused,
                                        covered_from, partial, open_since)
         VALUES ($1::uuid, 'epoch'::timestamptz + $2 * interval '1 microsecond', CASE WHEN $3::text IS NULL THEN 'done' ELSE 'failed' END,
                 $3, $4, $5, $6, $7, $8, 'epoch'::timestamptz + $9 * interval '1 microsecond', $10,
                 'epoch'::timestamptz + $11 * interval '1 microsecond')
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
    .bind(covered_from)
    .bind(partial)
    .bind(open_since)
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
        let marks = &found.marks;
        sqlx::query(
            "INSERT INTO reconcile_pending (report_id, folder, uid_validity, uid, arrived)
             SELECT $1::uuid, f, v, u, 'epoch'::timestamptz + a * interval '1 microsecond'
             FROM unnest($2::text[], $3::bigint[], $4::bigint[], $5::bigint[]) AS m(f, v, u, a)",
        )
        .bind(&report)
        .bind(marks.iter().map(|(folder, _)| folder_name(*folder)).collect::<Vec<_>>())
        .bind(marks.iter().map(|(_, mark)| i64::from(mark.uid_validity.get())).collect::<Vec<_>>())
        .bind(marks.iter().map(|(_, mark)| i64::from(mark.last_uid.get())).collect::<Vec<_>>())
        .bind(marks.iter().map(|(_, mark)| mark.since.as_unix_micros()).collect::<Vec<_>>())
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
    tx.commit().await?;
    Ok(true)
}

/// Verdict des derniers rapports des boîtes activées : boîtes dont le dernier rapport porte des écarts, et boîtes dont
/// le dernier rapport est impossible.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Latest {
    pub with_gaps: u32,
    pub failed: u32,
    /// Boîtes dont le dernier rapport n'a pas pu couvrir toute sa période (`partial`).
    pub partial: u32,
    /// Boîtes dont un email pas encore relevé au rapport précédent l'est toujours (relève bloquée, dossier renuméroté).
    pub waiting: u32,
    /// Boîtes activées sans rapport abouti depuis `RECONCILE_OVERDUE` (jamais atteintes, ou toujours en panne).
    pub overdue: u32,
}

pub async fn latest(pool: &PgPool, now: Timestamp) -> Result<Latest, RepoError> {
    let (with_gaps, failed, partial): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE r.outcome = 'done' AND r.missing + r.unprocessed + r.refused > 0),
                count(*) FILTER (WHERE r.outcome = 'failed'), count(*) FILTER (WHERE r.partial)
         FROM mailboxes b JOIN LATERAL (
           SELECT outcome, missing, unprocessed, refused, partial FROM reconcile_reports r
            WHERE r.mailbox_id = b.id AND r.ran_at <= 'epoch'::timestamptz + $1 * interval '1 microsecond'
            ORDER BY r.ran_at DESC, r.id DESC LIMIT 1) AS r ON true
         WHERE b.enabled",
    )
    .bind(now.as_unix_micros())
    .fetch_one(pool)
    .await?;
    // `waiting` : un repère du dernier rapport abouti (email pas encore relevé) est arrivé avant le rapport abouti
    // précédent. Un dossier sauté ne compte pas ici (`partial`).
    // `overdue` : boîte activée (créée depuis plus de `RECONCILE_OVERDUE`, l'identifiant uuidv7 en porte la date) sans
    // rapport abouti depuis `RECONCILE_OVERDUE`.
    let (waiting, overdue): (i64, i64) = sqlx::query_as(
        "WITH n AS (SELECT 'epoch'::timestamptz + $1 * interval '1 microsecond' AS now)
         SELECT count(*) FILTER (WHERE (
                  SELECT EXISTS (SELECT 1 FROM reconcile_pending k WHERE k.report_id = d.id
                                   AND k.arrived <= (SELECT p.ran_at FROM reconcile_reports p
                                                      WHERE p.mailbox_id = b.id AND p.outcome = 'done' AND p.ran_at < d.ran_at
                                                      ORDER BY p.ran_at DESC, p.id DESC LIMIT 1))
                    FROM reconcile_reports d
                   WHERE d.mailbox_id = b.id AND d.outcome = 'done' AND d.ran_at <= n.now
                   ORDER BY d.ran_at DESC, d.id DESC LIMIT 1)),
                count(*) FILTER (WHERE uuid_extract_timestamp(b.id) <= n.now - $2 * interval '1 second'
                  AND NOT EXISTS (SELECT 1 FROM reconcile_reports r WHERE r.mailbox_id = b.id AND r.outcome = 'done'
                                    AND r.ran_at > n.now - $2 * interval '1 second' AND r.ran_at <= n.now))
         FROM mailboxes b, n WHERE b.enabled",
    )
    .bind(now.as_unix_micros())
    .bind(seconds(RECONCILE_OVERDUE)?)
    .fetch_one(pool)
    .await?;
    Ok(Latest {
        with_gaps: u32::try_from(with_gaps).map_err(|_| RepoError::Corrupt)?,
        failed: u32::try_from(failed).map_err(|_| RepoError::Corrupt)?,
        partial: u32::try_from(partial).map_err(|_| RepoError::Corrupt)?,
        waiting: u32::try_from(waiting).map_err(|_| RepoError::Corrupt)?,
        overdue: u32::try_from(overdue).map_err(|_| RepoError::Corrupt)?,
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
