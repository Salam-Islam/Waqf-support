//! Accord d'une deuxième personne (P5-T3c, décision V1, SECURITY §4bis) : un compte qui peut mettre en ligne (D11) signe
//! avec sa clé d'accès l'empreinte d'un contenu. L'accord ne vaut que pour ce contenu, pendant `BOT_APPROVAL_VALIDITY`,
//! et jusqu'à la version suivante. Il ne compte que si, au moment de la mise en ligne, son auteur a toujours D11, n'a
//! connu aucun changement de sécurité depuis (G6 : l'accord d'un voleur ne revit pas après la remise à zéro du compte), et n'est ni le demandeur, ni
//! quelqu'un que le demandeur a invité ou promu (`agent_sponsors`), même par un compte entre deux. Un agent peut inviter (P2-T39) : lui et les comptes
//! qu'il a fait entrer ne comptent pas les uns pour les autres.

use domain::audit::{AuditActor, AuditValue};
use domain::authz::CanPublishBot;
use domain::rights::Right;
use domain::{AgentId, Timestamp, limits};
use sqlx::{Connection, PgConnection, Postgres, Transaction};

use crate::bot::{BotStoreError, Live};
use crate::bot_key::{self, BotKey};
use crate::bot_live::{locked, record};
use crate::bot_review::ContentDigest;
use crate::bot_rules;
use crate::role_rights;
use crate::sessions::ReauthPurpose;

pub use domain::bot_rules::SecondPersonPolicy;

/// Donne son accord au contenu de cette empreinte, celle montrée à la relecture face à la version `live` ; remplace l'accord précédent de la même
/// personne. Audit : l'empreinte.
pub async fn approve(
    conn: &mut PgConnection,
    approver: &CanPublishBot,
    key: BotKey<'_>,
    (seen, live): (ContentDigest, u64),
    now: Timestamp,
) -> Result<(), BotStoreError> {
    let mut tx = conn.begin().await?;
    // Même verrou que la mise en ligne : un accord ne se glisse pas entre sa lecture et son effacement.
    let (Live::Running { version: now_live } | Live::Stopped { version: Some(now_live) }) = locked(&mut tx).await?
    else {
        return Err(BotStoreError::NoVersion);
    };
    // Une autre version en ligne depuis : la différence relue n'est plus celle qui partirait.
    if now_live != live {
        return Err(BotStoreError::Changed);
    }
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

/// Un accord encore valable : récent, d'un compte actif qui a toujours D11 et n'a connu aucun changement de sécurité depuis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approval {
    pub by: AgentId,
    pub name: String,
    /// Minute, en UTC.
    pub at: String,
    /// Il compte si la personne demandée met en ligne : ce n'est pas le sien, et elle n'a ni invité ni promu son auteur (règle
    /// entière en tête de module).
    pub counts: bool,
}

/// Les accords encore valables sur ce contenu, vus par qui voudrait le mettre en ligne (`author`), dans l'ordre des
/// identifiants. Au plus un par compte.
pub(crate) async fn given(
    tx: &mut Transaction<'_, Postgres>,
    author: AgentId,
    content: &ContentDigest,
    now: Timestamp,
) -> Result<Vec<Approval>, BotStoreError> {
    // Un accord donné pendant ce qui est, avec le délai d'aujourd'hui, le blocage de son auteur ne compte pas ; sans délai,
    // un changement du compte n'écarte aucun accord.
    let rules = bot_rules::in_force(tx, SecondPersonPolicy::default(), now).await?;
    let lockout = rules.lockout.map(|delay| i32::try_from(delay.hours())).transpose();
    let since = now.checked_sub(limits::BOT_APPROVAL_VALIDITY).map_err(|_| BotStoreError::Corrupt)?;
    let rows: Vec<(String, String, String, bool)> = sqlx::query_as(
        "WITH RECURSIVE up (root, member) AS (
           SELECT id, id FROM agents WHERE id = $1::uuid OR id IN (SELECT approver_id FROM bot_approvals WHERE content_digest = $2)
           UNION SELECT up.root, s.sponsor_id FROM up JOIN agent_sponsors s ON s.agent_id = up.member)
         SELECT g.id::text, g.display_name, to_char(a.approved_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'),
                g.id <> $1::uuid AND NOT EXISTS (
                  SELECT 1 FROM up mine JOIN up theirs USING (member) JOIN agents m ON m.id = mine.member
                  WHERE mine.root = $1::uuid AND theirs.root = g.id AND (m.id = $1::uuid OR m.role NOT IN ('admin', 'owner')))
         FROM bot_approvals a JOIN agents g ON g.id = a.approver_id
         WHERE a.content_digest = $2 AND g.disabled_at IS NULL
           AND ($4::integer IS NULL OR a.approved_at >= g.security_changed_at + $4 * interval '1 hour')
           AND a.approved_at > to_timestamp(0) + ($3 / 1000000) * interval '1 second' + ($3 % 1000000) * interval '1 microsecond'
         ORDER BY g.id",
    )
    .bind(author.to_string())
    .bind(content.as_bytes().as_slice())
    .bind(since.as_unix_micros())
    .bind(lockout.map_err(|_| BotStoreError::Corrupt)?)
    .fetch_all(&mut **tx)
    .await?;
    let mut given = Vec::new();
    for (id, name, at, counts) in rows {
        let by = AgentId::parse(&id).map_err(|_| BotStoreError::Corrupt)?;
        if bot_key::still_allowed(tx, by, Right::PublishBot, now).await? {
            given.push(Approval { by, name, at, counts });
        }
    }
    Ok(given)
}

/// La deuxième personne qui a approuvé ce contenu pour `author`, sinon `NeedsApproval`. Le demandeur et les candidats sont
/// pris en partage dans l'ordre des identifiants, comme l'écran Équipe, avant la clé du demandeur.
pub(crate) async fn second_person(
    tx: &mut Transaction<'_, Postgres>,
    author: AgentId,
    content: &ContentDigest,
    now: Timestamp,
) -> Result<AgentId, BotStoreError> {
    sqlx::query(
        "SELECT 1 FROM agents g WHERE g.id = $1::uuid OR g.id IN (SELECT approver_id FROM bot_approvals WHERE content_digest = $2)
         ORDER BY g.id FOR SHARE",
    )
    .bind(author.to_string())
    .bind(content.as_bytes().as_slice())
    .fetch_all(&mut **tx)
    .await?;
    role_rights::hold(tx).await?;
    let given = given(tx, author, content, now).await?;
    given.iter().find(|approval| approval.counts).map(|approval| approval.by).ok_or(BotStoreError::NeedsApproval)
}
