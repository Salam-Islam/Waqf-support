//! Rôles et droits (SPEC §0, ADR 0020) : la liste fermée des 24 droits, les huit droits en plus d'un agent, et
//! les règles « qui peut changer quoi » (G8, G10). Pur : aucun accès à la base, aucune horloge.
//!
//! Un droit n'est jamais stocké : il se calcule ici, à partir du rôle, du tableau réglé par le propriétaire
//! (`role_rights`, P2-T39) et des droits en plus actifs.

use std::time::Duration;

use crate::ids::AgentId;
use crate::limits::{GRANT_MAX_DAYS, GRANT_MIN_DAYS};
use crate::role::Role;
use crate::role_rights::RoleRights;
use crate::timestamp::Timestamp;

/// Les 24 droits de SPEC §0. Le numéro `Dn` est donné par [`Right::number`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Right {
    SeeConversations,
    HandleConversations,
    PersonData,
    PersonalMacros,
    SharedMacros,
    TagCatalog,
    SeeBot,
    FollowBot,
    StopBot,
    EditBot,
    PublishBot,
    ResumeBot,
    EditHelpCenter,
    PublishHelpCenter,
    SeeReports,
    ManageTeam,
    Settings,
    AuditLog,
    ManageAdmins,
    SensitiveSettings,
    DataExport,
    AdministerBot,
    Reception,
    BulkReply,
}

/// Échelons des rôles emboîtés : chacun peut tout ce que peut le précédent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Rank {
    Viewer,
    Agent,
    Admin,
    Owner,
}

impl Right {
    /// Dans l'ordre des numéros D1 à D24.
    pub const ALL: [Right; 24] = [
        Right::SeeConversations,
        Right::HandleConversations,
        Right::PersonData,
        Right::PersonalMacros,
        Right::SharedMacros,
        Right::TagCatalog,
        Right::SeeBot,
        Right::FollowBot,
        Right::StopBot,
        Right::EditBot,
        Right::PublishBot,
        Right::ResumeBot,
        Right::EditHelpCenter,
        Right::PublishHelpCenter,
        Right::SeeReports,
        Right::ManageTeam,
        Right::Settings,
        Right::AuditLog,
        Right::ManageAdmins,
        Right::SensitiveSettings,
        Right::DataExport,
        Right::AdministerBot,
        Right::Reception,
        Right::BulkReply,
    ];

    /// Numéro `Dn` de SPEC §0 : l'ordre de déclaration, qui est celui de [`Right::ALL`], à partir de 1. Sans boucle :
    /// les preuves Kani passent par ici à chaque capacité.
    #[must_use]
    pub fn number(self) -> u8 {
        self as u8 + 1
    }

    /// Droits marqués « clé » : la clé d'accès est redemandée au moment du geste.
    #[must_use]
    pub fn needs_reauth(self) -> bool {
        // Liste des droits SANS clé : un droit oublié ici, ou absent de `ALL` (numéro 0), demande la clé.
        !matches!(self.number(), 1 | 2 | 4..=10 | 13..=15 | 17 | 18 | 23 | 24)
    }

    /// Le plus faible rôle qui a toujours ce droit, quel que soit le tableau des droits (colonnes de SPEC §0).
    fn least_rank(self) -> Rank {
        match self.number() {
            1 | 7 | 15 => Rank::Viewer,
            2 | 4 | 8 | 9 => Rank::Agent,
            // Droits réglables (`role_rights`), D19 à D21, et par prudence tout droit oublié ci-dessus : propriétaire.
            _ => Rank::Owner,
        }
    }
}

/// Les huit droits qu'on peut cocher sur un agent. Les noms sont ceux de l'énumération SQL `agent_grant` (`DATA_MODEL.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Extra {
    EditBot,
    PublishBot,
    ResumeBot,
    EditHelpCenter,
    PublishHelpCenter,
    SharedMacros,
    TagCatalog,
    BulkReply,
}

impl Extra {
    pub const ALL: [Extra; 8] = [
        Extra::EditBot,
        Extra::PublishBot,
        Extra::ResumeBot,
        Extra::EditHelpCenter,
        Extra::PublishHelpCenter,
        Extra::SharedMacros,
        Extra::TagCatalog,
        Extra::BulkReply,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Extra::EditBot => "bot_edit",
            Extra::PublishBot => "bot_publish",
            Extra::ResumeBot => "bot_resume",
            Extra::EditHelpCenter => "kb_edit",
            Extra::PublishHelpCenter => "kb_publish",
            Extra::SharedMacros => "shared_macros",
            Extra::TagCatalog => "tag_catalog",
            Extra::BulkReply => "bulk_reply",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Extra> {
        Extra::ALL.into_iter().find(|extra| extra.as_str() == name)
    }

    /// Le droit que donne ce droit en plus.
    #[must_use]
    pub fn right(self) -> Right {
        match self {
            Extra::EditBot => Right::EditBot,
            Extra::PublishBot => Right::PublishBot,
            Extra::ResumeBot => Right::ResumeBot,
            Extra::EditHelpCenter => Right::EditHelpCenter,
            Extra::PublishHelpCenter => Right::PublishHelpCenter,
            Extra::SharedMacros => Right::SharedMacros,
            Extra::TagCatalog => Right::TagCatalog,
            Extra::BulkReply => Right::BulkReply,
        }
    }

    /// Mettre en ligne exige de pouvoir modifier.
    #[must_use]
    pub fn requires(self) -> Option<Extra> {
        match self {
            Extra::PublishBot => Some(Extra::EditBot),
            Extra::PublishHelpCenter => Some(Extra::EditHelpCenter),
            _ => None,
        }
    }

    /// Seuls « mettre en ligne le bot » et « relancer le bot » portent une date de fin.
    #[must_use]
    pub fn may_expire(self) -> bool {
        matches!(self, Extra::PublishBot | Extra::ResumeBot)
    }

    /// Un bit par droit en plus, à sa place dans [`Extra::ALL`] (ordre de déclaration), sans boucle.
    fn bit(self) -> u8 {
        1 << (self as u8)
    }

    /// Le droit en plus qui donne `right`, s'il y en a un (inverse de [`Extra::right`]).
    fn giving(right: Right) -> Option<Extra> {
        match right {
            Right::EditBot => Some(Extra::EditBot),
            Right::PublishBot => Some(Extra::PublishBot),
            Right::ResumeBot => Some(Extra::ResumeBot),
            Right::EditHelpCenter => Some(Extra::EditHelpCenter),
            Right::PublishHelpCenter => Some(Extra::PublishHelpCenter),
            Right::SharedMacros => Some(Extra::SharedMacros),
            Right::TagCatalog => Some(Extra::TagCatalog),
            Right::BulkReply => Some(Extra::BulkReply),
            _ => None,
        }
    }
}

/// Un ensemble de droits en plus, sans doublon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Extras(u8);

impl Extras {
    pub const EMPTY: Extras = Extras(0);

    #[must_use]
    pub fn from_list(extras: &[Extra]) -> Extras {
        Extras(extras.iter().fold(0, |bits, extra| bits | extra.bit()))
    }

    #[must_use]
    pub fn contains(self, extra: Extra) -> bool {
        self.0 & extra.bit() != 0
    }

    pub fn iter(self) -> impl Iterator<Item = Extra> {
        Extra::ALL.into_iter().filter(move |extra| self.contains(*extra))
    }

    /// Droits en plus que le rôle historique `kb_editor` vaut (ADR 0020), jusqu'à sa conversion (P5-T14d).
    fn of_kb_editor() -> Extras {
        Extras::from_list(&[Extra::EditBot, Extra::PublishBot, Extra::EditHelpCenter, Extra::PublishHelpCenter])
    }
}

/// Refus d'un droit en plus. Ne contient aucune donnée personnelle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum GrantError {
    #[error("droit en plus réservé au rôle agent")]
    NotAnAgent,
    #[error("droit en plus qui en exige un autre")]
    Requires(Extra),
    #[error("droit en plus sans date de fin possible")]
    CannotExpire(Extra),
    #[error("durée hors des bornes")]
    Duration,
}

/// Un rôle et ses droits en plus actifs, déjà vérifiés : seul [`Access::new`] le construit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Access {
    rank: Rank,
    extras: Extras,
    table: RoleRights,
}

impl Access {
    /// `table` : le tableau des droits en vigueur, jamais supposé (`store::role_rights::in_force`). Refuse un droit en plus sur un autre rôle qu'agent, et D11 sans D10 ou D14 sans D13.
    pub fn new(role: Role, extras: Extras, table: RoleRights) -> Result<Access, GrantError> {
        let rank = match role {
            Role::Viewer => Rank::Viewer,
            Role::Agent | Role::KbEditor => Rank::Agent,
            Role::Admin => Rank::Admin,
            Role::Owner => Rank::Owner,
        };
        if role != Role::Agent && extras != Extras::EMPTY {
            return Err(GrantError::NotAnAgent);
        }
        if let Some(needed) = extras.iter().filter_map(Extra::requires).find(|needed| !extras.contains(*needed)) {
            return Err(GrantError::Requires(needed));
        }
        let extras = if role == Role::KbEditor { Extras::of_kb_editor() } else { extras };
        Ok(Access { rank, extras, table })
    }

    #[must_use]
    pub fn allows(&self, right: Right) -> bool {
        self.by_role(right) || Extra::giving(right).is_some_and(|extra| self.extras.contains(extra))
    }

    /// Le droit vient du rôle, sans compter les droits en plus.
    fn by_role(&self, right: Right) -> bool {
        self.rank >= right.least_rank()
            || match self.rank {
                Rank::Viewer | Rank::Owner => false,
                Rank::Agent => self.table.agent_has(right),
                Rank::Admin => self.table.admin_has(right),
            }
    }

    /// Administrateur ou propriétaire, même si le tableau lui a retiré des droits ; jamais un agent, même s'il gère l'équipe.
    #[must_use]
    pub fn administers(&self) -> bool {
        self.rank >= Rank::Admin
    }

    /// « On ne donne que ce qu'on a » (F-RBAC-4) : seulement ce que le rôle donne, car un droit en plus ne se donne pas
    /// en cascade.
    #[must_use]
    pub fn may_give(&self, extra: Extra) -> bool {
        self.by_role(Right::ManageTeam) && self.by_role(extra.right())
    }
}

/// Durée choisie pour « mettre en ligne » ou « relancer » : de 1 à 90 jours, ou sans fin. Champ privé : la borne ne se
/// contourne pas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrantLength(Option<u16>);

impl GrantLength {
    pub const FOREVER: GrantLength = GrantLength(None);

    pub fn days(days: u16) -> Result<GrantLength, GrantError> {
        if (GRANT_MIN_DAYS..=GRANT_MAX_DAYS).contains(&days) {
            Ok(GrantLength(Some(days)))
        } else {
            Err(GrantError::Duration)
        }
    }
}

/// Un droit en plus donné à une personne, avec sa date de fin éventuelle (`agent_grants`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grant {
    extra: Extra,
    ends_at: Option<Timestamp>,
}

impl Grant {
    /// Un droit coché maintenant. La date de fin se compte en durée écoulée depuis `granted_at`.
    pub fn new(extra: Extra, granted_at: Timestamp, length: GrantLength) -> Result<Grant, GrantError> {
        match length.0 {
            None => Ok(Grant { extra, ends_at: None }),
            Some(_) if !extra.may_expire() => Err(GrantError::CannotExpire(extra)),
            Some(days) => {
                let length = Duration::from_hours(24).saturating_mul(u32::from(days));
                let ends_at = granted_at.checked_add(length).map_err(|_| GrantError::Duration)?;
                Ok(Grant { extra, ends_at: Some(ends_at) })
            }
        }
    }

    /// Un droit relu en base.
    pub fn stored(extra: Extra, ends_at: Option<Timestamp>) -> Result<Grant, GrantError> {
        if ends_at.is_some() && !extra.may_expire() {
            return Err(GrantError::CannotExpire(extra));
        }
        Ok(Grant { extra, ends_at })
    }

    #[must_use]
    pub fn extra(&self) -> Extra {
        self.extra
    }

    #[must_use]
    pub fn ends_at(&self) -> Option<Timestamp> {
        self.ends_at
    }
}

/// Droits en plus encore actifs à `now` : un droit arrivé à sa date de fin tombe.
#[must_use]
pub fn active_extras(grants: &[Grant], now: Timestamp) -> Extras {
    let active: Vec<Extra> =
        grants.iter().filter(|grant| grant.ends_at.is_none_or(|end| now < end)).map(Grant::extra).collect();
    Extras::from_list(&active)
}

/// Un changement dans l'équipe, demandé par une personne connectée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TeamChange {
    /// Inviter une personne avec ce rôle.
    Invite { role: Role },
    /// Changer le rôle d'une personne.
    SetRole { target: AgentId, from: Role, to: Role },
    /// Donner ou retirer des droits en plus à une personne de ce rôle.
    SetExtras { target: AgentId, role: Role },
    /// Désactiver, réactiver le compte d'une autre personne de ce rôle ou fermer ses sessions (fermer ses propres sessions
    /// relève de son compte, pas de ce changement).
    Account { target: AgentId, role: Role },
}

/// Refus d'un changement dans l'équipe. Ne contient aucune donnée personnelle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ManageError {
    #[error("personne ne change son propre compte")]
    OwnAccount,
    #[error("changement non permis à ce rôle")]
    NotAllowed,
}

/// Rôles qu'une personne gère si le tableau lui donne D16 : l'agent et l'administrateur, les agents et observateurs ; le
/// propriétaire, aussi les administrateurs. Un propriétaire n'est jamais géré dans l'application (commande du serveur, G9).
fn manages(actor: Access, role: Role) -> bool {
    actor.by_role(Right::ManageTeam)
        && match role {
            Role::Viewer | Role::Agent | Role::KbEditor => true,
            Role::Admin => actor.rank == Rank::Owner,
            Role::Owner => false,
        }
}

/// Un rôle qu'on peut donner : `kb_editor` ne s'attribue plus, `owner` seulement par le serveur.
fn assignable(actor: Access, role: Role) -> bool {
    role != Role::KbEditor && manages(actor, role)
}

/// « On ne donne que ce qu'on a » (G8, G10) : personne ne touche à son propre compte, seul un propriétaire touche aux
/// administrateurs, et aucun propriétaire n'est nommé ici.
pub fn may_change(actor_id: AgentId, actor: Access, change: &TeamChange) -> Result<(), ManageError> {
    let target = match change {
        TeamChange::Invite { .. } => None,
        TeamChange::SetRole { target, .. }
        | TeamChange::SetExtras { target, .. }
        | TeamChange::Account { target, .. } => Some(*target),
    };
    if target == Some(actor_id) {
        return Err(ManageError::OwnAccount);
    }
    let allowed = match *change {
        TeamChange::Invite { role } => assignable(actor, role),
        TeamChange::SetRole { from, to, .. } => from != to && manages(actor, from) && assignable(actor, to),
        TeamChange::SetExtras { role, .. } => role == Role::Agent && manages(actor, role),
        TeamChange::Account { role, .. } => manages(actor, role),
    };
    if allowed { Ok(()) } else { Err(ManageError::NotAllowed) }
}
