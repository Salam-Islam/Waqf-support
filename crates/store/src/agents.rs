//! Agents et passkeys (P0-T8a) : création d'un agent avec sa première passkey.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget, AuditValue};
use domain::authz::{AccountState, CanAssign};
use domain::rights::{Extra, Grant, Right};
use domain::role::Role;
use domain::routing::Availability;
use domain::{AgentId, DisplayName, Timestamp};
use sqlx::{Connection, PgConnection, Postgres, Transaction};

use crate::articles::{self, ArticlesError};
use crate::audit;
use crate::conversation::RepoError;
use crate::invitations::{AcceptedInvitation, InvitationError, role_entry};

/// Crée l'agent `id` de l'invitation acceptée (son adresse, son rôle) et enregistre sa première passkey
/// (sérialisation JSON de webauthn-rs). Seul `invitations::accept` fournit une `AcceptedInvitation`, consommée ici :
/// à appeler dans la transaction qui l'a acceptée, tout réussit ou rien n'est écrit.
/// L'acceptation est inscrite à l'audit en dernier, dans la même transaction, sans l'adresse.
/// Preuve qu'un agent vient d'être créé par une invitation acceptée, dans cette transaction : seul
/// `create_with_passkey` la donne (champ privé, ni `Clone` ni `Copy`).
#[derive(Debug)]
pub struct NewAgent {
    agent: AgentId,
}

impl NewAgent {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}

/// Note un changement de sécurité du compte : clé d'accès ajoutée, code de secours utilisé, rôle changé, droit en plus
/// coché. Il bloque les gestes du bot à clé d'accès pendant le délai de sécurité, si un propriétaire l'a coché (G6,
/// `bot_rules`). La création compte par la valeur par défaut de la colonne. La date n'avance que vers l'avant.
pub(crate) async fn security_changed(
    conn: &mut PgConnection,
    agent: AgentId,
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE agents SET security_changed_at = greatest(security_changed_at,
                to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond')
         WHERE id = $1::uuid",
    )
    .bind(agent.to_string())
    .bind(now.as_unix_micros())
    .execute(conn)
    .await?;
    Ok(())
}

/// Garde qui a fait entrer ou monter ce compte (V1) : ses accords ne comptent pas pour les changements de `sponsor`.
pub(crate) async fn sponsored(conn: &mut PgConnection, agent: AgentId, sponsor: AgentId) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO agent_sponsors (agent_id, sponsor_id) VALUES ($1::uuid, $2::uuid) ON CONFLICT DO NOTHING")
        .bind(agent.to_string())
        .bind(sponsor.to_string())
        .execute(conn)
        .await?;
    Ok(())
}

pub async fn create_with_passkey(
    tx: &mut Transaction<'_, Postgres>,
    invitation: AcceptedInvitation,
    id: AgentId,
    display_name: &DisplayName,
    credential_id: &[u8],
    passkey_json: &str,
    now: Timestamp,
) -> Result<NewAgent, InvitationError> {
    let conn: &mut PgConnection = tx;
    let role = invitation.role();
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, $2, $3, $4::agent_role)")
        .bind(id.as_uuid().to_string())
        .bind(invitation.email().as_str())
        .bind(display_name.as_str())
        .bind(role.as_str())
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "INSERT INTO agent_passkeys (credential_id, agent_id, passkey_json, label)
         VALUES ($1, $2::uuid, $3::jsonb, 'Passkey 1')",
    )
    .bind(credential_id)
    .bind(id.as_uuid().to_string())
    .bind(passkey_json)
    .execute(&mut *conn)
    .await?;
    if let Some(host) = invitation.created_by() {
        sponsored(conn, id, host).await?;
    }
    let target = AuditTarget::new("agent", id.as_uuid())?;
    let entry = role_entry(AuditActor::Agent(id), "agent.invitation.accepted", Some(target), role)?;
    let seq = audit::append(conn, &entry).await?;
    // G5 et demande du propriétaire (19 déc. 2026) : chaque administrateur et propriétaire actif apprend qu'une
    // personne a rejoint l'équipe ; l'annonce ne porte ni son adresse ni son nom.
    let template = if matches!(role, Role::Admin | Role::Owner) { "team_admin_joined" } else { "team_member_joined" };
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload)
         SELECT 'notify_agent', $1 || ':' || $2 || ':' || id,
                jsonb_build_object('template', $1::text, 'agent_id', id::text, 'about', $3::text, 'at_us', $4::bigint)
         FROM agents WHERE disabled_at IS NULL AND role IN ('admin', 'owner') AND id <> $3::uuid",
    )
    .bind(template)
    .bind(seq)
    .bind(id.to_string())
    .bind(now.as_unix_micros())
    .execute(&mut *conn)
    .await?;
    Ok(NewAgent { agent: id })
}

/// Un agent à qui une conversation peut être assignée : actif, et dont le rôle traite les conversations.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Assignable {
    pub id: String,
    pub display_name: String,
    /// Faux : en absence.
    pub available: bool,
}

/// Les agents assignables, par nom puis identifiant, au plus `ASSIGNABLE_AGENTS_MAX` (un `viewer` ou un compte
/// désactivé n'y figure jamais). Même liste pour le choix de l'écran et pour la vérification de l'assignation.
pub async fn assignable(conn: &mut PgConnection) -> Result<Vec<Assignable>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id::text AS id, display_name, available FROM agents
         WHERE disabled_at IS NULL AND role IN ('owner', 'admin', 'agent', 'kb_editor') ORDER BY display_name, id LIMIT $1",
    )
    .bind(i64::try_from(domain::limits::ASSIGNABLE_AGENTS_MAX).unwrap_or(i64::MAX))
    .fetch_all(conn)
    .await
}

/// Nom d'un agent dont le rôle traite les conversations, compte désactivé compris (ses demandes restent à retrouver) :
/// celui qu'on peut nommer dans le filtre de la liste. `None` pour un `viewer` ou un identifiant d'aucun agent.
pub async fn assignee_name(conn: &mut PgConnection, agent: AgentId) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT display_name FROM agents WHERE id = $1::uuid AND role IN ('owner', 'admin', 'agent', 'kb_editor')",
    )
    .bind(agent.to_string())
    .fetch_optional(conn)
    .await
}

/// Nom affiché d'un agent (pied de la zone des vues) ; `None` si le compte n'existe plus.
pub async fn display_name(conn: &mut PgConnection, agent: AgentId) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT display_name FROM agents WHERE id = $1::uuid")
        .bind(agent.to_string())
        .fetch_optional(conn)
        .await
}

/// Nom affiché d'un agent et sa présence (navigation, à chaque page) ; `None` si le compte n'existe plus.
pub async fn name_and_availability(
    conn: &mut PgConnection,
    agent: AgentId,
) -> Result<Option<(String, Availability)>, sqlx::Error> {
    let row: Option<(String, bool)> = sqlx::query_as("SELECT display_name, available FROM agents WHERE id = $1::uuid")
        .bind(agent.to_string())
        .fetch_optional(conn)
        .await?;
    Ok(row.map(|(name, available)| (name, if available { Availability::Here } else { Availability::Away })))
}

/// Présence de l'agent de la capacité, et de lui seul (P1-T13a), avec sa ligne de journal dans la même transaction. Le
/// même choix deux fois n'écrit rien.
pub async fn set_availability(
    conn: &mut PgConnection,
    cap: &CanAssign,
    to: Availability,
) -> Result<(), InvitationError> {
    let mut tx = conn.begin().await?;
    let changed = sqlx::query("UPDATE agents SET available = $2 WHERE id = $1::uuid AND available <> $2")
        .bind(cap.agent().to_string())
        .bind(to == Availability::Here)
        .execute(&mut *tx)
        .await?;
    if changed.rows_affected() == 0 {
        return Ok(());
    }
    let mut details = AuditDetails::new();
    details.insert(AuditCode::from_static("to")?, AuditValue::Code(AuditCode::from_static(to.as_str())?))?;
    let entry = AuditEntry {
        actor: AuditActor::Agent(cap.agent()),
        action: AuditCode::from_static("agent.availability")?,
        target: Some(AuditTarget::new("agent", cap.agent().as_uuid())?),
        ip_hash: None,
        details,
    };
    audit::append(&mut tx, &entry).await?;
    tx.commit().await?;
    Ok(())
}

/// Rôle et état du compte d'un agent, lus en base ; `None` s'il n'existe pas. Seule la couche d'authentification
/// en fait des droits (`authn::for_queued_actions`, P1-T12e3).
pub async fn account(conn: &mut PgConnection, agent: AgentId) -> Result<Option<(Role, AccountState)>, sqlx::Error> {
    let row: Option<(String, bool)> =
        sqlx::query_as("SELECT role::text, disabled_at IS NOT NULL FROM agents WHERE id = $1::uuid")
            .bind(agent.to_string())
            .fetch_optional(conn)
            .await?;
    Ok(row.and_then(|(role, disabled)| {
        let state = if disabled { AccountState::Disabled } else { AccountState::Active };
        Role::parse(&role).map(|role| (role, state))
    }))
}

/// Droits en plus d'un agent (`agent_grants`, P5-T14b), date de fin comprise, échus ou non : `domain::rights`
/// décide lesquels sont actifs et ce qu'ils permettent. Une ligne illisible rend `Corrupt`, jamais un droit deviné.
pub async fn grants(conn: &mut PgConnection, agent: AgentId) -> Result<Vec<Grant>, RepoError> {
    let rows: Vec<(String, Option<i64>)> = sqlx::query_as(
        "SELECT grant_name::text, (extract(epoch FROM ends_at) * 1000000)::bigint FROM agent_grants
         WHERE agent_id = $1::uuid ORDER BY grant_name",
    )
    .bind(agent.to_string())
    .fetch_all(conn)
    .await?;
    rows.into_iter().map(|(name, end)| stored_grant(&name, end).ok_or(RepoError::Corrupt)).collect()
}

/// Ce compte est encore actif et a encore ce droit, relus et tenus jusqu'au COMMIT (`articles::still_allowed`) : un retrait
/// en cours est attendu puis vu, un retrait qui arrive attend ce geste. `Denied` sinon.
pub(crate) async fn still_allowed(
    tx: &mut PgConnection,
    agent: AgentId,
    right: Right,
    now: Timestamp,
) -> Result<(), RepoError> {
    articles::still_allowed(tx, agent, right, now).await.map_err(|error| match error {
        ArticlesError::Denied => RepoError::Denied,
        ArticlesError::Busy => RepoError::Database { sqlstate: Some("55P03".to_owned()) },
        ArticlesError::Database { code } => RepoError::Database { sqlstate: code },
        _ => RepoError::Corrupt,
    })
}

/// Un droit en plus lu en base (nom, fin en microsecondes), ou `None` s'il est illisible.
pub(crate) fn stored_grant(name: &str, end: Option<i64>) -> Option<Grant> {
    let end = end.map(Timestamp::from_unix_micros).transpose().ok()?;
    Grant::stored(Extra::parse(name)?, end).ok()
}

/// Même règle que `assignable`, pour un seul agent, à appeler dans la transaction qui écrit l'assignation : la ligne
/// est verrouillée en partage jusqu'au COMMIT, donc une désactivation concurrente attend et ne passe pas entre les deux.
pub(crate) async fn lock_assignable(tx: &mut PgConnection, agent: &str) -> Result<bool, sqlx::Error> {
    let found = sqlx::query(
        "SELECT 1 FROM agents WHERE id = $1::uuid AND disabled_at IS NULL AND role IN ('owner', 'admin', 'agent', 'kb_editor')
         FOR SHARE",
    )
    .bind(agent)
    .fetch_optional(tx)
    .await?;
    Ok(found.is_some())
}
