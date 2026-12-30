//! Archivage des vieux emails de la boîte (P2-T16, EMAIL §4.8), côté base : quelles boîtes, et lesquels de leurs emails
//! l'application a fini de traiter. Lecture seule, rôle `app_rw` ; rien de personnel n'est lu.

use domain::ids::MailboxId;
use domain::limits::MAX_MAILBOXES;
use domain::mailbox::{ImapUid, UidValidity};
use sqlx::PgExecutor;

use crate::conversation::RepoError;

/// Les boîtes activées et en service. En marche parallèle, l'ancien outil lit encore la boîte : rien n'y bouge.
pub async fn mailboxes(db: impl PgExecutor<'_>) -> Result<Vec<MailboxId>, RepoError> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id::text FROM mailboxes WHERE enabled AND send_mode = 'live' ORDER BY mailboxes.id LIMIT $1",
    )
    .bind(i64::try_from(MAX_MAILBOXES).map_err(|_| RepoError::Corrupt)?)
    .fetch_all(db)
    .await?;
    ids.iter().map(|id| MailboxId::parse(id).map_err(|_| RepoError::Corrupt)).collect()
}

/// Parmi ces UID de la réception, ceux des emails traités (demande, doublon, sonde) ou dont le brut est purgé, par UID
/// croissant. Un email inconnu, en attente, refusé, en échec ou rejeté à la relève n'y est pas : il reste en vue.
pub async fn settled(
    db: impl PgExecutor<'_>,
    mailbox: MailboxId,
    validity: UidValidity,
    uids: &[ImapUid],
) -> Result<Vec<ImapUid>, RepoError> {
    let uids: Vec<i64> = uids.iter().map(|uid| i64::from(uid.get())).collect();
    let found: Vec<i64> = sqlx::query_scalar(
        "SELECT l.uid FROM unnest($3::bigint[]) AS l(uid)
         WHERE EXISTS (
           SELECT 1 FROM (
             SELECT i.id FROM inbound_emails i
              WHERE i.mailbox_id = $1::uuid AND i.folder = 'inbox' AND i.uid_validity = $2 AND i.uid = l.uid
             UNION ALL
             SELECT k.inbound_id FROM inbound_copies k
              WHERE k.mailbox_id = $1::uuid AND k.folder = 'inbox' AND k.uid_validity = $2 AND k.uid = l.uid) AS known
           WHERE EXISTS (SELECT 1 FROM inbound_outcomes o WHERE o.inbound_id = known.id
                           AND o.outcome IN ('ingested', 'duplicate', 'canary'))
              OR EXISTS (SELECT 1 FROM inbound_purges p WHERE p.inbound_id = known.id))
         ORDER BY l.uid",
    )
    .bind(mailbox.to_string())
    .bind(i64::from(validity.get()))
    .bind(&uids)
    .fetch_all(db)
    .await?;
    found.into_iter().map(|uid| u32::try_from(uid).ok().and_then(ImapUid::new).ok_or(RepoError::Corrupt)).collect()
}
