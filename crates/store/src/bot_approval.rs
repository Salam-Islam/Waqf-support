//! Accord d'une deuxième personne (P5-T3c, décision V1, SECURITY §4bis) : un compte qui peut mettre en ligne (D11) signe
//! avec sa clé d'accès l'empreinte d'un contenu. L'accord ne vaut que pour ce contenu, pendant `BOT_APPROVAL_VALIDITY`,
//! et jusqu'à la version suivante. Il ne compte que si, au moment de la mise en ligne, son auteur a toujours D11, n'est
//! pas bloqué (G6), et n'est ni le demandeur, ni quelqu'un que le demandeur a invité ou promu (`agent_sponsors`).

use domain::audit::{AuditActor, AuditValue};
use domain::authz::CanPublishBot;
use domain::rights::Right;
use domain::{AgentId, Timestamp, limits};
use sqlx::{Connection, PgConnection, Postgres, Transaction};

use crate::bot::BotStoreError;
use crate::bot_key::{self, BotKey};
use crate::bot_live::{locked, record};
use crate::bot_review::ContentDigest;
use crate::sessions::ReauthPurpose;

/// Quand demander l'accord : réglage du serveur, hors de portée de l'écran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SecondPersonPolicy {
    /// Changements à risque seulement (`domain::bot::graph::second_person`).
    #[default]
    Risky,
    Always,
    Never,
}

/// Donne son accord au contenu de cette empreinte, celle montrée à la relecture ; remplace l'accord précédent de la même
/// personne. Audit : l'empreinte.
pub async fn approve(
    conn: &mut PgConnection,
    approver: &CanPublishBot,
    key: BotKey<'_>,
    seen: ContentDigest,
    now: Timestamp,
) -> Result<(), BotStoreError> {
    let mut tx = conn.begin().await?;
    // Même verrou que la mise en ligne : un accord ne se glisse pas entre sa lecture et son effacement.
    locked(&mut tx).await?;
    let signed = (Right::PublishBot, ReauthPurpose::BotApprove(seen));
    bot_key::require(&mut tx, approver.agent(), key, signed, now).await?;
    sqlx::query(
        "INSERT INTO bot_approvals (approver_id, content_digest, approved_at)
         VALUES ($1::uuid, $2, to_timestamp(0) + ($3 / 1000000) * interval '1 second' + ($3 % 1000000) * interval '1 microsecond')
         ON CONFLICT (approver_id) DO UPDATE SET content_digest = excluded.content_digest, approved_at = excluded.approved_at",
    )
    .bind(approver.agent().to_string())
    .bind(seen.as_bytes().as_slice())
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    let details = vec![("content", AuditValue::Digest(*seen.as_bytes()))];
    record(&mut tx, AuditActor::Agent(approver.agent()), "bot.approval.given", details).await?;
    tx.commit().await?;
    Ok(())
}

/// La deuxième personne qui a approuvé ce contenu pour `author`, sinon `NeedsApproval`. Le demandeur et les candidats sont
/// pris en partage dans l'ordre des identifiants, comme l'écran Équipe, avant la clé du demandeur.
pub(crate) async fn second_person(
    tx: &mut Transaction<'_, Postgres>,
    author: AgentId,
    content: &ContentDigest,
    now: Timestamp,
) -> Result<AgentId, BotStoreError> {
    let before = |d| now.checked_sub(d).map(|t| t.as_unix_micros()).map_err(|_| BotStoreError::Corrupt);
    let (since, calm) = (before(limits::BOT_APPROVAL_VALIDITY)?, before(limits::BOT_KEY_LOCKOUT)?);
    let candidates: Vec<(String, bool)> = sqlx::query_as(
        "SELECT g.id::text, coalesce(g.id <> $1::uuid AND g.disabled_at IS NULL
                AND a.approved_at > to_timestamp(0) + ($3 / 1000000) * interval '1 second' + ($3 % 1000000) * interval '1 microsecond'
                AND g.security_changed_at <= to_timestamp(0) + ($4 / 1000000) * interval '1 second' + ($4 % 1000000) * interval '1 microsecond'
                AND NOT EXISTS (SELECT 1 FROM agent_sponsors s WHERE s.agent_id = g.id AND s.sponsor_id = $1::uuid), false)
         FROM agents g LEFT JOIN bot_approvals a ON a.approver_id = g.id AND a.content_digest = $2
         WHERE g.id = $1::uuid OR a.approver_id IS NOT NULL ORDER BY g.id FOR SHARE OF g",
    )
    .bind(author.to_string())
    .bind(content.as_bytes().as_slice())
    .bind(since)
    .bind(calm)
    .fetch_all(&mut **tx)
    .await?;
    for (id, counts) in candidates {
        let id = AgentId::parse(&id).map_err(|_| BotStoreError::Corrupt)?;
        if counts && bot_key::still_allowed(tx, id, Right::PublishBot, now).await? {
            return Ok(id);
        }
    }
    Err(BotStoreError::NeedsApproval)
}
