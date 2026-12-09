//! Autorisation par capacités (ARCHITECTURE §4, SPEC §0). Une capacité ne se construit **que** dans ce module :
//! ses champs sont privés et il n'existe aucun autre constructeur. Une commande qui l'exige ne peut donc pas
//! être fabriquée sans passer par ces fonctions. Rien ici n'est `Clone` ni `Copy` (relecture de sécurité, M1) :
//! une capacité vaut pour une commande et ne se garde pas dans un état durable.

use crate::conversation::Sensitivity;
use crate::ids::{AgentId, ConversationId};
use crate::role::Role;

/// Jeton privé : rend les capacités impossibles à écrire littéralement hors de ce module.
#[derive(Debug, PartialEq, Eq)]
struct Private;

/// État du compte, lu en base avec le rôle (`agents.disabled_at`). Un compte désactivé n'a aucun droit (F-AUTH-5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountState {
    Active,
    Disabled,
}

/// Un agent authentifié et actif, et son rôle (lu en base par la couche d'authentification, session vérifiée).
#[derive(Debug, PartialEq, Eq)]
pub struct Principal {
    agent: AgentId,
    role: Role,
}

impl Principal {
    /// Réservé à la couche d'authentification, une fois la session vérifiée : qui crée un `Principal` obtient
    /// toutes les capacités de son rôle. Interdit ailleurs par `disallowed-methods` (`clippy.toml`) ; exceptions dans
    /// le `Cargo.toml` des crates autorisées (`domain`, `testkit`, puis la crate `authn` de P0-T8b), relues une fois.
    pub fn new(agent: AgentId, role: Role, state: AccountState) -> Result<Self, Denied> {
        match state {
            AccountState::Active => Ok(Self { agent, role }),
            AccountState::Disabled => Err(Denied::Disabled),
        }
    }
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
    #[must_use]
    pub fn role(&self) -> Role {
        self.role
    }
}

/// Refus d'autorisation. Ne contient aucune donnée personnelle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Denied {
    #[error("rôle insuffisant")]
    Role,
    #[error("la 2ᵉ validation doit venir d'un autre agent")]
    SameAgent,
    #[error("compte désactivé")]
    Disabled,
}

/// Répondre publiquement au contact.
#[derive(Debug, PartialEq, Eq)]
pub struct CanReply {
    agent: AgentId,
    _p: Private,
}

/// Écrire une note interne.
#[derive(Debug, PartialEq, Eq)]
pub struct CanNote {
    agent: AgentId,
    _p: Private,
}

/// Traiter une conversation : l'assigner, la taguer, changer son statut.
#[derive(Debug, PartialEq, Eq)]
pub struct CanAssign {
    agent: AgentId,
    _p: Private,
}

/// Administrer : agents, configuration, exports RGPD, IA.
#[derive(Debug, PartialEq, Eq)]
pub struct CanAdmin {
    agent: AgentId,
    _p: Private,
}

/// Inviter un agent (PLAN P0-T8a : préalable à toute route qui crée une invitation).
#[derive(Debug, PartialEq, Eq)]
pub struct CanInviteAgent {
    agent: AgentId,
    _p: Private,
}

/// Modifier articles, bulletins et arbre du bot.
#[derive(Debug, PartialEq, Eq)]
pub struct CanEditKb {
    agent: AgentId,
    _p: Private,
}

/// Résoudre **une** demande sensible : un agent qui traite, plus la 2ᵉ validation d'un admin distinct (quatre yeux),
/// donnée pour cette conversation seulement. La checklist et le refus d'une autre conversation s'ajoutent à P2-T9.
#[derive(Debug, PartialEq, Eq)]
pub struct CanResolveSensitive {
    agent: AgentId,
    second: AgentId,
    conversation: ConversationId,
    _p: Private,
}

/// Capacité **système** du job de réception (F-MAIL-IN-1) : ouvrir une conversation, classer un email en spam.
/// Aucun agent derrière : l'auteur est `Actor::System`. Seul le job de réception la crée (`disallowed-methods`).
#[derive(Debug, PartialEq, Eq)]
pub struct CanIngest {
    _p: Private,
}

impl CanIngest {
    /// Réservé au job de réception. Interdit ailleurs par `disallowed-methods` (`clippy.toml`), comme la création d'un `Principal`.
    #[must_use]
    pub fn for_reception_job() -> Self {
        Self { _p: Private }
    }
}

/// Capacité **système** du travailleur d'envoi (F-MAIL-OUT-5) : noter qu'une réponse publique est réellement partie
/// (ou, pour `claim` et `finish_failed`, qu'elle ne partira pas). Aucun agent derrière : l'auteur est `Actor::System`.
/// Seul le travailleur d'envoi (`jobs::outbox`) la crée (`disallowed-methods` + garde textuelle) : un agent ne peut pas
/// faire passer une conversation « en attente » sans qu'un message soit réellement parti.
#[derive(Debug, PartialEq, Eq)]
pub struct CanRecordSend {
    _p: Private,
}

impl CanRecordSend {
    /// Réservé au travailleur d'envoi. Interdit ailleurs par `disallowed-methods` (`clippy.toml`), comme `CanIngest`.
    #[must_use]
    pub fn for_send_worker() -> Self {
        Self { _p: Private }
    }
}

impl CanReply {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}
impl CanNote {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}
impl CanAssign {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}
impl CanAdmin {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}
impl CanInviteAgent {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}
impl CanEditKb {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}
impl CanResolveSensitive {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
    #[must_use]
    pub fn second(&self) -> AgentId {
        self.second
    }
    #[must_use]
    pub fn conversation(&self) -> ConversationId {
        self.conversation
    }
}

/// SPEC §0 : `agent`, `kb_editor` et `admin` traitent les conversations ; `viewer` ne fait que lire.
fn handles_conversations(role: Role) -> bool {
    match role {
        Role::Admin | Role::Agent | Role::KbEditor => true,
        Role::Viewer => false,
    }
}

fn allow(granted: bool) -> Result<(), Denied> {
    if granted { Ok(()) } else { Err(Denied::Role) }
}

/// Conversations qu'un agent peut lire (P1-T8a, D3 ; décision du propriétaire du 9 déc. 2026) : une conversation
/// sensible n'est visible que de l'admin et de la personne assignée. L'identité de l'agent est passée à part aux requêtes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadScope {
    /// Admin : tout.
    All,
    /// Rôles qui traitent des conversations, hors admin : les non sensibles, et les sensibles qui leur sont assignées.
    AssignedSensitive,
    /// `viewer` : jamais une conversation sensible, même assignée.
    NonSensitive,
}

pub fn read_scope(p: &Principal) -> ReadScope {
    match p.role {
        Role::Admin => ReadScope::All,
        Role::Agent | Role::KbEditor => ReadScope::AssignedSensitive,
        Role::Viewer => ReadScope::NonSensitive,
    }
}

/// Une conversation est-elle lisible pour `agent` sous la portée `scope` ? Même règle que les requêtes de lecture de
/// `store`, rejouée sur la conversation chargée : l'état décidé est alors l'état vérifié.
#[must_use]
pub fn may_read(scope: ReadScope, agent: AgentId, sensitivity: Sensitivity, assignee: Option<AgentId>) -> bool {
    match (scope, sensitivity) {
        (ReadScope::All, _) | (_, Sensitivity::Normal) => true,
        (ReadScope::AssignedSensitive, Sensitivity::Sensitive) => assignee == Some(agent),
        (ReadScope::NonSensitive, Sensitivity::Sensitive) => false,
    }
}

pub fn can_reply(p: &Principal) -> Result<CanReply, Denied> {
    allow(handles_conversations(p.role)).map(|()| CanReply { agent: p.agent, _p: Private })
}

pub fn can_note(p: &Principal) -> Result<CanNote, Denied> {
    allow(handles_conversations(p.role)).map(|()| CanNote { agent: p.agent, _p: Private })
}

pub fn can_assign(p: &Principal) -> Result<CanAssign, Denied> {
    allow(handles_conversations(p.role)).map(|()| CanAssign { agent: p.agent, _p: Private })
}

pub fn can_admin(p: &Principal) -> Result<CanAdmin, Denied> {
    allow(p.role == Role::Admin).map(|()| CanAdmin { agent: p.agent, _p: Private })
}

/// Administrateur seulement. La ré-authentification pour inviter un admin et l'audit arrivent avec P0-T8c.
pub fn can_invite_agent(p: &Principal) -> Result<CanInviteAgent, Denied> {
    allow(p.role == Role::Admin).map(|()| CanInviteAgent { agent: p.agent, _p: Private })
}

pub fn can_edit_kb(p: &Principal) -> Result<CanEditKb, Denied> {
    allow(matches!(p.role, Role::Admin | Role::KbEditor)).map(|()| CanEditKb { agent: p.agent, _p: Private })
}

/// `first` traite la conversation `conversation` ; `second`, un admin distinct, valide celle-ci et nulle autre.
pub fn can_resolve_sensitive(
    first: &Principal,
    second: &Principal,
    conversation: ConversationId,
) -> Result<CanResolveSensitive, Denied> {
    allow(handles_conversations(first.role) && second.role == Role::Admin)?;
    if first.agent == second.agent {
        return Err(Denied::SameAgent);
    }
    Ok(CanResolveSensitive { agent: first.agent, second: second.agent, conversation, _p: Private })
}
