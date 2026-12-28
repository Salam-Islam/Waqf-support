//! Sondes de l'email canari (P2-T17, table `canary_probes`). Rôle `app_rw`. La base ne voit que l'empreinte du jeton.

use domain::canary::ProbeToken;
use domain::ids::MailboxId;
use domain::limits::{CANARY_KEEP, CANARY_MAX_DELAY, CANARY_PROBE_MAX_AGE, CANARY_VERDICT_WINDOW, MAX_MAILBOXES};
use domain::timestamp::Timestamp;
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::conversation::RepoError;
use crate::ingest::Pending;
use crate::send::MailboxSmtp;

type WatchedRow = (String, String, String, String, i32, String, String, bool, Option<i64>, bool);

fn seconds(duration: std::time::Duration) -> Result<i64, RepoError> {
    i64::try_from(duration.as_secs()).map_err(|_| RepoError::Corrupt)
}

fn fingerprint(token: &ProbeToken) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// Inscrit une sonde AVANT son envoi : si l'envoi échoue ou se perd, la sonde reste « jamais vue », et c'est justement
/// ce que le canari doit signaler. Rend l'identifiant de la sonde (sans secret : il sert au `Message-ID`).
pub async fn record_sent(
    pool: &PgPool,
    mailbox: MailboxId,
    token: &ProbeToken,
    now: Timestamp,
) -> Result<String, RepoError> {
    let id = sqlx::query_scalar(
        "INSERT INTO canary_probes (mailbox_id, token_hash, sent_at)
         VALUES ($1::uuid, $2, 'epoch'::timestamptz + $3 * interval '1 microsecond') RETURNING id::text",
    )
    .bind(mailbox.to_string())
    .bind(&fingerprint(token)[..])
    .bind(now.as_unix_micros())
    .fetch_one(pool)
    .await?;
    Ok(id)
}

/// L'email `pending` porte le jeton `token` : s'il correspond à une sonde de la même boîte pas encore vue, la marque vue
/// et inscrit l'issue `canary` de l'email, en une seule écriture, puis rend `true`. Sinon rien n'est écrit et l'email
/// suit le chemin ordinaire : un jeton inconnu, rejoué, d'une autre boîte ou d'une sonde plus vieille que
/// `CANARY_PROBE_MAX_AGE` donne une demande visible des agents.
pub async fn seen(pool: &PgPool, pending: &Pending, token: &ProbeToken, now: Timestamp) -> Result<bool, RepoError> {
    // Une seule instruction, donc atomique : la sonde n'est marquée que si l'email n'a pas déjà d'issue, et l'issue
    // n'est inscrite que si la sonde vient d'être marquée. Si un autre traitement inscrit entre-temps une issue pour le
    // même email, l'INSERT échoue (clé primaire) et toute l'instruction est annulée, sonde comprise : l'essai suivant
    // voit l'issue et rend `false`. Ne pas ajouter `ON CONFLICT DO NOTHING` : la sonde serait vue sans issue `canary`.
    let written = sqlx::query(
        "WITH seen AS (
           UPDATE canary_probes SET seen_at = 'epoch'::timestamptz + $4 * interval '1 microsecond', inbound_id = $1::uuid
            WHERE token_hash = $2 AND mailbox_id = $3::uuid AND seen_at IS NULL
              AND sent_at > 'epoch'::timestamptz + $4 * interval '1 microsecond' - $5 * interval '1 second'
              AND NOT EXISTS (SELECT 1 FROM inbound_outcomes o WHERE o.inbound_id = $1::uuid)
           RETURNING 1)
         INSERT INTO inbound_outcomes (inbound_id, outcome) SELECT $1::uuid, 'canary' FROM seen",
    )
    .bind(pending.id())
    .bind(&fingerprint(token)[..])
    .bind(pending.mailbox.to_string())
    .bind(now.as_unix_micros())
    .bind(seconds(CANARY_PROBE_MAX_AGE)?)
    .execute(pool)
    .await?;
    Ok(written.rows_affected() == 1)
}

/// Une boîte activée, vue par le canari : de quoi envoyer la sonde, l'heure de la dernière sonde, et le verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watched {
    pub mailbox: MailboxId,
    pub smtp: MailboxSmtp,
    /// Dernière sonde envoyée, sans compter une sonde datée du futur (horloge qui a sauté) : elle bloquerait les envois.
    pub last_sent: Option<Timestamp>,
    /// La plus récente des sondes qui ont eu `CANARY_MAX_DELAY` pour revenir, parmi celles de moins de
    /// `CANARY_VERDICT_WINDOW`, n'est pas revenue.
    pub lost: bool,
}

/// Les boîtes activées et l'état de leur canari à `now`, au plus `MAX_MAILBOXES`.
pub async fn watched(pool: &PgPool, now: Timestamp) -> Result<Vec<Watched>, RepoError> {
    let rows: Vec<WatchedRow> = sqlx::query_as(
        "SELECT b.id::text, b.address::text, b.reply_domain, b.smtp_host, b.smtp_port,
                coalesce(b.smtp_user, b.address::text), coalesce(b.smtp_secret_ref, b.secret_ref), b.plus_addressing,
                (SELECT (extract(epoch FROM max(p.sent_at)) * 1000000)::bigint FROM canary_probes p
                  WHERE p.mailbox_id = b.id AND p.sent_at <= 'epoch'::timestamptz + $1 * interval '1 microsecond'),
                coalesce((SELECT p.seen_at IS NULL FROM canary_probes p
                           WHERE p.mailbox_id = b.id
                             AND p.sent_at <= 'epoch'::timestamptz + $1 * interval '1 microsecond' - $2 * interval '1 second'
                             AND p.sent_at > 'epoch'::timestamptz + $1 * interval '1 microsecond' - $4 * interval '1 second'
                           ORDER BY p.sent_at DESC, p.id DESC LIMIT 1), false)
         FROM mailboxes b WHERE b.enabled ORDER BY b.id LIMIT $3",
    )
    .bind(now.as_unix_micros())
    .bind(seconds(CANARY_MAX_DELAY)?)
    .bind(i64::try_from(MAX_MAILBOXES).map_err(|_| RepoError::Corrupt)?)
    .bind(seconds(CANARY_VERDICT_WINDOW)?)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|(id, address, reply_domain, host, port, user, secret_ref, plus_addressing, last_us, lost)| {
            Ok(Watched {
                mailbox: MailboxId::parse(&id).map_err(|_| RepoError::Corrupt)?,
                smtp: MailboxSmtp {
                    address,
                    reply_domain,
                    host,
                    port: u16::try_from(port).map_err(|_| RepoError::Corrupt)?,
                    user,
                    secret_ref,
                    plus_addressing,
                },
                last_sent: last_us.map(Timestamp::from_unix_micros).transpose().map_err(|_| RepoError::Corrupt)?,
                lost,
            })
        })
        .collect()
}

/// Supprime les sondes plus vieilles que `CANARY_KEEP` et rend leur nombre.
pub async fn purge(pool: &PgPool, now: Timestamp) -> Result<u64, RepoError> {
    let deleted = sqlx::query(
        "DELETE FROM canary_probes
          WHERE sent_at < 'epoch'::timestamptz + $1 * interval '1 microsecond' - $2 * interval '1 second'",
    )
    .bind(now.as_unix_micros())
    .bind(seconds(CANARY_KEEP)?)
    .execute(pool)
    .await?;
    Ok(deleted.rows_affected())
}
