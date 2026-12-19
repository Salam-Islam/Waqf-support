//! Autorisation par capacités (ARCHITECTURE §4, SPEC §0). Une capacité ne se construit **que** dans ce module :
//! ses champs sont privés et il n'existe aucun autre constructeur. Une commande qui l'exige ne peut donc pas
//! être fabriquée sans passer par ces fonctions. Rien ici n'est `Clone` ni `Copy` (relecture de sécurité, M1) :
//! une capacité vaut pour une commande et ne se garde pas dans un état durable.

use crate::ids::AgentId;
use crate::rights::{Access, Extras, Right};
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

/// Un agent authentifié et actif, son rôle et ses droits (lus en base par la couche d'authentification, session
/// vérifiée). Les droits se calculent depuis le rôle et les droits en plus actifs (P5-T14, SPEC §0), jamais copiés.
#[derive(Debug, PartialEq, Eq)]
pub struct Principal {
    agent: AgentId,
    role: Role,
    access: Access,
}

impl Principal {
    /// Réservé à la couche d'authentification, une fois la session vérifiée : qui crée un `Principal` obtient
    /// toutes les capacités de son rôle. Interdit ailleurs par `disallowed-methods` (`clippy.toml`) ; exceptions dans
    /// le `Cargo.toml` des crates autorisées (`domain`, `testkit`, puis la crate `authn` de P0-T8b), relues une fois.
    /// `extras` : droits en plus actifs à cet instant (`rights::active_extras`). Une combinaison interdite (droit en
    /// plus hors agent, D11 sans D10, D14 sans D13) ne donne rien : `Denied::Grants`, à signaler par l'appelant.
    pub fn new(agent: AgentId, role: Role, extras: Extras, state: AccountState) -> Result<Self, Denied> {
        match state {
            AccountState::Active => {
                Access::new(role, extras).map(|access| Self { agent, role, access }).map_err(|_| Denied::Grants)
            }
            AccountState::Disabled => Err(Denied::Disabled),
        }
    }
    #[must_use]
    pub fn allows(&self, right: Right) -> bool {
        self.access.allows(right)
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
    #[error("compte désactivé")]
    Disabled,
    #[error("droits en plus incohérents")]
    Grants,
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

/// Provisoire : relance du bot (D17 en attendant D12, P5-T14c2b).
#[derive(Debug, PartialEq, Eq)]
pub struct CanAdmin {
    agent: AgentId,
    _p: Private,
}

/// D6 : créer, archiver, restaurer une étiquette du catalogue.
#[derive(Debug, PartialEq, Eq)]
pub struct CanManageTags {
    agent: AgentId,
    _p: Private,
}

/// D23 : réception des emails (sortir une demande des indésirables, page des emails non traités).
#[derive(Debug, PartialEq, Eq)]
pub struct CanReception {
    agent: AgentId,
    _p: Private,
}

/// D5 ou D10 : créer, modifier, retirer une réponse publique de la bibliothèque (macros de l'équipe, textes du bot).
#[derive(Debug, PartialEq, Eq)]
pub struct CanEditSharedResponses {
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
impl CanManageTags {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}

impl CanReception {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }
}

impl CanEditSharedResponses {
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

/// Chaque capacité demande un droit de SPEC §0 (P5-T14c1).
fn allow(p: &Principal, right: Right) -> Result<(), Denied> {
    allow_all(p, &[right])
}

fn allow_all(p: &Principal, rights: &[Right]) -> Result<(), Denied> {
    if rights.iter().all(|right| p.access.allows(*right)) { Ok(()) } else { Err(Denied::Role) }
}

/// D2 : traiter les conversations (`viewer` ne fait que lire, D1).
pub fn can_reply(p: &Principal) -> Result<CanReply, Denied> {
    allow(p, Right::HandleConversations).map(|()| CanReply { agent: p.agent, _p: Private })
}

pub fn can_note(p: &Principal) -> Result<CanNote, Denied> {
    allow(p, Right::HandleConversations).map(|()| CanNote { agent: p.agent, _p: Private })
}

pub fn can_assign(p: &Principal) -> Result<CanAssign, Denied> {
    allow(p, Right::HandleConversations).map(|()| CanAssign { agent: p.agent, _p: Private })
}

/// Provisoire : D17 (réglages courants, administrateur et propriétaire). Ne sert plus qu'à la relance du bot, qui
/// passe à D12 avec les capacités du bot (P5-T14c2b).
pub fn can_admin(p: &Principal) -> Result<CanAdmin, Denied> {
    allow(p, Right::Settings).map(|()| CanAdmin { agent: p.agent, _p: Private })
}

pub fn can_manage_tags(p: &Principal) -> Result<CanManageTags, Denied> {
    allow(p, Right::TagCatalog).map(|()| CanManageTags { agent: p.agent, _p: Private })
}

pub fn can_reception(p: &Principal) -> Result<CanReception, Denied> {
    allow(p, Right::Reception).map(|()| CanReception { agent: p.agent, _p: Private })
}

/// D5 (macros de l'équipe) ou D10 (modifier le bot : ses textes sont des réponses publiques de la bibliothèque, BOT §5).
/// Une révision n'atteint le public qu'à la mise en ligne du bot, qui demande D11 (F-MACRO-4).
pub fn can_edit_shared_responses(p: &Principal) -> Result<CanEditSharedResponses, Denied> {
    if p.access.allows(Right::SharedMacros) || p.access.allows(Right::EditBot) {
        Ok(CanEditSharedResponses { agent: p.agent, _p: Private })
    } else {
        Err(Denied::Role)
    }
}

/// D16 : gérer l'équipe des agents et des observateurs.
pub fn can_invite_agent(p: &Principal) -> Result<CanInviteAgent, Denied> {
    allow(p, Right::ManageTeam).map(|()| CanInviteAgent { agent: p.agent, _p: Private })
}

/// Provisoire : D10, D11, D13 et D14 ensemble, les droits de `kb_editor` (agent + ces quatre droits en plus). Elle
/// garde aujourd'hui l'édition et la mise en ligne du bot : un seul de ces droits n'y suffit pas. Scindée au lot c2b en
/// modifier (D10) et mettre en ligne (D11) ; le centre d'aide (D13, D14) viendra avec P4.
pub fn can_edit_kb(p: &Principal) -> Result<CanEditKb, Denied> {
    allow_all(p, &[Right::EditBot, Right::PublishBot, Right::EditHelpCenter, Right::PublishHelpCenter])
        .map(|()| CanEditKb { agent: p.agent, _p: Private })
}
