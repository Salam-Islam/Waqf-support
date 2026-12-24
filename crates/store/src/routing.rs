//! Répartition des nouvelles demandes (P1-T13, F-COLLAB-6) : à l'ouverture d'une demande, dans la même transaction, un
//! agent présent la reçoit. Elle ne joue qu'une fois ; personne n'est présent, ou la répartition est coupée : la demande
//! reste dans « Libres ».

use domain::audit::AuditActor;
use domain::conversation::DomainError;
use domain::decide::{Conversation, Decided};
use domain::routing::{Draw, Routing, pick_assignee};
use domain::{AgentId, ConversationId, Timestamp, limits};
use sqlx::PgConnection;

use crate::conversation::{Change, RepoError, read, write_change};

/// La répartition est-elle allumée ?
pub async fn state(conn: &mut PgConnection) -> Result<Routing, sqlx::Error> {
    let on: bool = sqlx::query_scalar("SELECT routing_on FROM service_settings").fetch_one(conn).await?;
    Ok(if on { Routing::On } else { Routing::Off })
}

/// Les agents qui peuvent recevoir une demande : les assignables (`agents::assignable`) présents.
async fn present(tx: &mut PgConnection) -> Result<Vec<AgentId>, RepoError> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id::text FROM agents WHERE available AND disabled_at IS NULL
           AND role IN ('owner', 'admin', 'agent', 'kb_editor') ORDER BY id LIMIT $1",
    )
    .bind(i64::try_from(limits::ASSIGNABLE_AGENTS_MAX).unwrap_or(i64::MAX))
    .fetch_all(tx)
    .await?;
    ids.iter().map(|id| AgentId::parse(id).map_err(|_| RepoError::Corrupt)).collect()
}

/// Encore présent et assignable ? Sa ligne est alors verrouillée en partage jusqu'au COMMIT : une absence ou une
/// désactivation concurrente attend.
async fn lock_present(tx: &mut PgConnection, agent: AgentId) -> Result<bool, RepoError> {
    let found = sqlx::query(
        "SELECT 1 FROM agents WHERE id = $1::uuid AND available AND disabled_at IS NULL
           AND role IN ('owner', 'admin', 'agent', 'kb_editor') FOR SHARE",
    );
    Ok(found.bind(agent.to_string()).fetch_optional(tx).await?.is_some())
}

/// Donne à un agent présent la demande `id`, que cette transaction vient d'ouvrir. `route` en fait la décision, avec la
/// capacité de qui l'a ouverte (réception d'un email, formulaire).
pub(crate) async fn give(
    tx: &mut PgConnection,
    id: ConversationId,
    now: Timestamp,
    route: impl FnOnce(Conversation, AgentId) -> Result<Decided, DomainError> + Send,
) -> Result<(), RepoError> {
    if state(tx).await? == Routing::Off {
        return Ok(());
    }
    let mut left = present(tx).await?;
    let mut chosen = None;
    for _ in 0..left.len() {
        let Some(agent) = pick_assignee(&left, Draw::of(id)) else { break };
        if lock_present(tx, agent).await? {
            chosen = Some(agent);
            break;
        }
        // Parti entre la lecture et le verrou : on tire parmi les autres.
        left.retain(|other| *other != agent);
    }
    let Some(agent) = chosen else { return Ok(()) };
    let opened = read(tx, &id.to_string()).await?.ok_or(RepoError::NotFound)?;
    let version = opened.version();
    let decided = route(opened, agent)?;
    let change = Change { decided: &decided, now, outbox: &[], audit: None };
    write_change(tx, change, AuditActor::System, version).await?;
    Ok(())
}
