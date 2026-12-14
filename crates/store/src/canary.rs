//! Sondes de l'email canari (P2-T17, table `canary_probes`). Rôle `app_rw`. La base ne voit que l'empreinte du jeton.

use domain::canary::ProbeToken;
use domain::ids::MailboxId;
use domain::limits::CANARY_PROBE_MAX_AGE;
use domain::timestamp::Timestamp;
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::conversation::RepoError;
use crate::ingest::Pending;

fn fingerprint(token: &ProbeToken) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// Inscrit une sonde AVANT son envoi : si l'envoi échoue ou se perd, la sonde reste « jamais vue », et c'est justement
/// ce que le canari doit signaler.
pub async fn record_sent(
    pool: &PgPool,
    mailbox: MailboxId,
    token: &ProbeToken,
    now: Timestamp,
) -> Result<(), RepoError> {
    sqlx::query(
        "INSERT INTO canary_probes (mailbox_id, token_hash, sent_at)
         VALUES ($1::uuid, $2, 'epoch'::timestamptz + $3 * interval '1 microsecond')",
    )
    .bind(mailbox.to_string())
    .bind(&fingerprint(token)[..])
    .bind(now.as_unix_micros())
    .execute(pool)
    .await?;
    Ok(())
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
    .bind(i64::try_from(CANARY_PROBE_MAX_AGE.as_secs()).map_err(|_| RepoError::Corrupt)?)
    .execute(pool)
    .await?;
    Ok(written.rows_affected() == 1)
}
