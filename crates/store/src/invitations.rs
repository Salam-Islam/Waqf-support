//! Invitations d'agents (P0-T8a, SPEC F-AUTH-2) : usage unique, validité `limits::INVITATION_VALIDITY`.
//! Le jeton n'arrive jamais ici : seulement son empreinte SHA-256 (INV-9).

use std::fmt;

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditError, AuditTarget, AuditValue};
use domain::{AgentId, EmailAddress, Role, Timestamp, TimestampError, limits};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection, Postgres, Transaction};

use crate::audit::{self, AuditStoreError};

/// Clé du verrou consultatif (transactionnel) qui sérialise les acceptations d'invitation.
pub(crate) const ACCEPT_LOCK: i64 = 0x6d71_5f69_6e76; // « ws_inv »

/// Empreinte SHA-256 du jeton d'une invitation. On ne peut la construire qu'en hachant un jeton :
/// impossible d'enregistrer par erreur le jeton lui-même à sa place.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct TokenHash([u8; 32]);

impl TokenHash {
    #[must_use]
    pub fn of_token(token: &[u8; 32]) -> Self {
        Self(Sha256::digest(token).into())
    }
}

impl fmt::Debug for TokenHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TokenHash(<masquée>)")
    }
}

/// Invitation consommée par `accept` : seul droit de créer l'agent de cette adresse, avec ce rôle
/// (`agents::create_with_passkey` la consomme). Champs privés, ni `Clone` ni `Copy` : un seul agent par acceptation.
#[derive(Debug)]
pub struct AcceptedInvitation {
    email: EmailAddress,
    role: Role,
    created_by: Option<AgentId>,
}

impl AcceptedInvitation {
    /// Qui a invité ; `None` pour une invitation du serveur.
    pub(crate) fn created_by(&self) -> Option<AgentId> {
        self.created_by
    }

    #[must_use]
    pub fn email(&self) -> &EmailAddress {
        &self.email
    }

    #[must_use]
    pub fn role(&self) -> Role {
        self.role
    }
}

/// Invitation encore utilisable, lue sans être consommée (`peek`) : sert à l'affichage, ne crée rien.
#[derive(Debug)]
pub struct UsableInvitation {
    email: EmailAddress,
}

impl UsableInvitation {
    #[must_use]
    pub fn email(&self) -> &EmailAddress {
        &self.email
    }
}

#[derive(Debug, thiserror::Error)]
pub enum InvitationError {
    #[error("invitation inconnue")]
    Unknown,
    #[error("invitation déjà utilisée")]
    AlreadyUsed,
    #[error("invitation expirée")]
    Expired,
    /// Son créateur est désactivé ou n'est plus admin.
    #[error("invitation révoquée")]
    Revoked,
    /// Invitation du premier admin refusée : un agent existe déjà (P0-T8c).
    #[error("des agents existent déjà")]
    AgentsExist,
    #[error("échéance de l'invitation hors limites")]
    Time(#[from] TimestampError),
    #[error("entrée d'audit invalide")]
    AuditEntry(#[from] AuditError),
    #[error(transparent)]
    Audit(#[from] AuditStoreError),
    #[error("invitation illisible en base")]
    Corrupt,
    /// Codes de récupération émis en fin d'enrôlement (P0-T8b3b).
    #[error(transparent)]
    RecoveryCodes(#[from] crate::sessions::SessionError),
    /// Seul le code SQLSTATE est gardé : le détail de PostgreSQL peut citer une valeur, comme une adresse email.
    #[error("erreur de base de données (SQLSTATE {code:?})")]
    Database { code: Option<String> },
}

impl From<sqlx::Error> for InvitationError {
    fn from(error: sqlx::Error) -> Self {
        crate::tally::note_error(&error);
        let code = error.as_database_error().and_then(|e| e.code()).map(|code| code.into_owned());
        InvitationError::Database { code }
    }
}

/// Crée une invitation qui expire `limits::INVITATION_VALIDITY` après `now`.
pub async fn create(
    conn: &mut PgConnection,
    hash: &TokenHash,
    email: &EmailAddress,
    role: Role,
    created_by: AgentId,
    now: Timestamp,
) -> Result<(), InvitationError> {
    let expires_at = now.checked_add(limits::INVITATION_VALIDITY)?;
    // Instant exact à la microseconde depuis un `bigint` (le produit par un intervalle passe par un flottant :
    // chaque facteur reste sous 2^53, donc exact).
    sqlx::query(
        "INSERT INTO agent_invitations (token_hash, email, role, created_by, expires_at)
         VALUES ($1, $2, $3::agent_role, $4::uuid,
                 to_timestamp(0) + ($5 / 1000000) * interval '1 second' + ($5 % 1000000) * interval '1 microsecond')",
    )
    .bind(hash.0.as_slice())
    .bind(email.as_str())
    .bind(role.as_str())
    .bind(created_by.as_uuid().to_string())
    .bind(expires_at.as_unix_micros())
    .execute(conn)
    .await?;
    Ok(())
}

/// Entrée d'audit d'une invitation : seul détail, le rôle (jamais l'adresse).
pub(crate) fn role_entry(
    actor: AuditActor,
    action: &'static str,
    target: Option<AuditTarget>,
    role: Role,
) -> Result<AuditEntry, AuditError> {
    let mut details = AuditDetails::new();
    details.insert(AuditCode::from_static("role")?, AuditValue::Code(AuditCode::from_static(role.as_str())?))?;
    Ok(AuditEntry { actor, action: AuditCode::from_static(action)?, target, ip_hash: None, details })
}

/// Invitation du premier compte (P0-T8c) : sans créateur, rôle propriétaire depuis P5-T14b2 (ADR 0020), créée seulement
/// si aucun agent n'existe,
/// et inscrite à l'audit dans la même transaction (sans l'adresse : ni email ni phrase dans l'audit).
pub async fn create_bootstrap(
    conn: &mut PgConnection,
    hash: &TokenHash,
    email: &EmailAddress,
    now: Timestamp,
) -> Result<(), InvitationError> {
    let expires_at = now.checked_add(limits::INVITATION_VALIDITY)?;
    let mut tx = conn.begin().await?;
    let created = sqlx::query(
        "INSERT INTO agent_invitations (token_hash, email, role, expires_at)
         SELECT $1, $2, 'owner',
                to_timestamp(0) + ($3 / 1000000) * interval '1 second' + ($3 % 1000000) * interval '1 microsecond'
         WHERE NOT EXISTS (SELECT 1 FROM agents)",
    )
    .bind(hash.0.as_slice())
    .bind(email.as_str())
    .bind(expires_at.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    if created.rows_affected() != 1 {
        return Err(InvitationError::AgentsExist);
    }
    let entry = role_entry(AuditActor::System, "agent.invitation.bootstrap", None, Role::Owner)?;
    audit::append(&mut tx, &entry).await?;
    tx.commit().await?;
    Ok(())
}

/// Invitation encore utilisable (ni acceptée, ni expirée), sans la modifier.
pub async fn peek(
    conn: &mut PgConnection,
    hash: &TokenHash,
    now: Timestamp,
) -> Result<Option<UsableInvitation>, InvitationError> {
    let row: Option<(String, String)> = sqlx::query_as(
        "SELECT i.email::text, i.role::text FROM agent_invitations i
         WHERE i.token_hash = $1
           AND agent_invitation_acceptable(i, to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond')",
    )
    .bind(hash.0.as_slice())
    .bind(now.as_unix_micros())
    .fetch_optional(conn)
    .await?;
    row.map(|(email, role)| parse_row(&email, &role).map(|(email, _)| UsableInvitation { email })).transpose()
}

fn parse_row(email: &str, role: &str) -> Result<(EmailAddress, Role), InvitationError> {
    let email = EmailAddress::parse(email).map_err(|_| InvitationError::Corrupt)?;
    let role = Role::parse(role).ok_or(InvitationError::Corrupt)?;
    Ok((email, role))
}

/// Accepte l'invitation une seule fois : la vérification et le marquage tiennent dans une seule requête,
/// donc deux acceptations simultanées ne peuvent pas réussir toutes les deux. Son créateur doit être encore
/// un admin actif : désactiver un admin compromis révoque aussi ses invitations en attente. Une invitation sans
/// créateur (premier admin, P0-T8c) n'est valable que tant qu'aucun agent n'existe.
///
/// Exige une transaction (hors transaction, le verrou serait relâché aussitôt), et l'agent invité **doit être créé dans
/// cette même transaction** (P0-T8a, partie 2a-ii) : le verrou `ACCEPT_LOCK` sérialise les acceptations jusqu'à sa fin,
/// donc deux invitations sans créateur ne peuvent pas créer deux premiers admins. En REPEATABLE READ, où l'instantané
/// précède l'attente du verrou, l'index unique partiel de la migration 0005 garantit la même chose (refus `Revoked`).
pub async fn accept(
    tx: &mut Transaction<'_, Postgres>,
    hash: &TokenHash,
    now: Timestamp,
) -> Result<AcceptedInvitation, InvitationError> {
    let conn: &mut PgConnection = tx;
    // Attente bornée, comme pour le verrou de la chaîne d'audit (P0-T6a).
    sqlx::query("SET LOCAL lock_timeout = '2s'").execute(&mut *conn).await?;
    // Le compte du créateur d'abord, comme les gestes de l'équipe (`team::lock`, puis `ACCEPT_LOCK`) : sa désactivation ou sa
    // rétrogradation attend la fin de l'acceptation, ou celle-ci la voit. Aucun compte ne naît après elle (P2-T1c3).
    sqlx::query(
        "SELECT 1 FROM agents a JOIN agent_invitations i ON i.created_by = a.id WHERE i.token_hash = $1 FOR SHARE OF a",
    )
    .bind(hash.0.as_slice())
    .execute(&mut *conn)
    .await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(ACCEPT_LOCK).execute(&mut *conn).await?;
    let accepted: Option<(String, String, Option<String>)> = sqlx::query_as(
        "UPDATE agent_invitations AS i
         SET used_at = to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond'
         WHERE i.token_hash = $1
           AND agent_invitation_acceptable(i, to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond')
         RETURNING i.email::text, i.role::text, i.created_by::text",
    )
    .bind(hash.0.as_slice())
    .bind(now.as_unix_micros())
    .fetch_optional(&mut *conn)
    .await
    .map_err(|error| match InvitationError::from(error) {
        // Index `agent_invitations_one_bootstrap_used` : une autre invitation sans créateur a déjà servi.
        InvitationError::Database { code: Some(code) } if code == "23505" => InvitationError::Revoked,
        other => other,
    })?;
    if let Some((email, role, created_by)) = accepted {
        let created_by = created_by.map(|id| AgentId::parse(&id)).transpose().map_err(|_| InvitationError::Corrupt)?;
        return parse_row(&email, &role).map(|(email, role)| AcceptedInvitation { email, role, created_by });
    }
    // Refus : on cherche seulement pourquoi, sans rien modifier.
    let state: Option<(bool, bool)> = sqlx::query_as(
        "SELECT i.used_at IS NOT NULL,
                i.expires_at <= to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond'
         FROM agent_invitations i WHERE i.token_hash = $1",
    )
    .bind(hash.0.as_slice())
    .bind(now.as_unix_micros())
    .fetch_optional(conn)
    .await?;
    Err(match state {
        None => InvitationError::Unknown,
        Some((true, _)) => InvitationError::AlreadyUsed,
        Some((false, false)) => InvitationError::Revoked,
        Some((false, true)) => InvitationError::Expired,
    })
}
