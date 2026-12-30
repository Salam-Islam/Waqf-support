//! Le tableau des droits réglé par le propriétaire (P2-T39, F-RBAC-6) : ce que l'agent et l'administrateur peuvent faire,
//! pour les 14 droits réglables. Les autres droits ne bougent pas : ceux du propriétaire (D19 à D21) restent à lui seul, et ce
//! que chacun peut toujours faire lui reste. Un droit ajouté n'attend que si le propriétaire a coché une attente ; un
//! droit retiré vaut toujours tout de suite.

use crate::bot_rules::KeyLockout;
use crate::rights::Right;
use crate::timestamp::{Timestamp, TimestampError};

/// Les 14 droits réglables, dans l'ordre des numéros, et leur nom en base, dans un formulaire et au journal. Un nom
/// partagé avec un droit en plus est le même (`Extra::as_str`).
pub const ADJUSTABLE: [(Right, &str); 14] = [
    (Right::PersonData, "person_data"),
    (Right::SharedMacros, "shared_macros"),
    (Right::TagCatalog, "tag_catalog"),
    (Right::EditBot, "bot_edit"),
    (Right::PublishBot, "bot_publish"),
    (Right::ResumeBot, "bot_resume"),
    (Right::EditHelpCenter, "kb_edit"),
    (Right::PublishHelpCenter, "kb_publish"),
    (Right::ManageTeam, "manage_team"),
    (Right::Settings, "settings"),
    (Right::AuditLog, "audit_log"),
    (Right::AdministerBot, "bot_administer"),
    (Right::Reception, "reception"),
    (Right::BulkReply, "bulk_reply"),
];

/// Mettre en ligne exige de pouvoir modifier.
pub const REQUIRES: [(Right, Right); 2] =
    [(Right::PublishBot, Right::EditBot), (Right::PublishHelpCenter, Right::EditHelpCenter)];

/// Un bit par droit, à sa place dans [`Right::ALL`], sans boucle : les preuves Kani passent par ici à chaque capacité.
const fn bit(right: Right) -> u32 {
    1 << (right as u32)
}

// Somme de bits distincts : elle vaut leur réunion.
const ALL_ADJUSTABLE: u32 = bit(Right::PersonData)
    + bit(Right::SharedMacros)
    + bit(Right::TagCatalog)
    + bit(Right::EditBot)
    + bit(Right::PublishBot)
    + bit(Right::ResumeBot)
    + bit(Right::EditHelpCenter)
    + bit(Right::PublishHelpCenter)
    + bit(Right::ManageTeam)
    + bit(Right::Settings)
    + bit(Right::AuditLog)
    + bit(Right::AdministerBot)
    + bit(Right::Reception)
    + bit(Right::BulkReply);

/// Refus d'un tableau. Ne contient aucune donnée personnelle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RoleRightsError {
    #[error("droit qui ne se règle pas")]
    Fixed(Right),
    #[error("droit qui en exige un autre")]
    Requires(Right),
    /// L'administrateur a toujours au moins ce que l'agent a.
    #[error("droit donné à l'agent et pas à l'administrateur")]
    AdminLacks(Right),
}

/// Un tableau vérifié : seuls [`RoleRights::new`] et [`RoleRights::STARTING`] le construisent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoleRights {
    agent: u32,
    admin: u32,
}

impl RoleRights {
    /// Les valeurs de départ, choisies par le propriétaire le 30 déc. 2026 ; la migration 0186 porte les mêmes.
    pub const STARTING: Self = Self {
        agent: bit(Right::SharedMacros)
            + bit(Right::TagCatalog)
            + bit(Right::EditBot)
            + bit(Right::EditHelpCenter)
            + bit(Right::Reception),
        admin: ALL_ADJUSTABLE,
    };

    pub fn new(agent: &[Right], admin: &[Right]) -> Result<Self, RoleRightsError> {
        let (agent, admin) = (column(agent)?, column(admin)?);
        match first(agent & !admin) {
            Some(right) => Err(RoleRightsError::AdminLacks(right)),
            None => Ok(Self { agent, admin }),
        }
    }

    #[must_use]
    pub fn is_adjustable(right: Right) -> bool {
        ALL_ADJUSTABLE & bit(right) != 0
    }

    #[must_use]
    pub fn agent_has(self, right: Right) -> bool {
        self.agent & bit(right) != 0
    }

    #[must_use]
    pub fn admin_has(self, right: Right) -> bool {
        self.admin & bit(right) != 0
    }

    /// Ce que les deux tableaux donnent : reste un tableau valable, chaque règle étant vraie des deux.
    fn common(self, other: Self) -> Self {
        Self { agent: self.agent & other.agent, admin: self.admin & other.admin }
    }
}

fn column(rights: &[Right]) -> Result<u32, RoleRightsError> {
    if let Some(right) = rights.iter().find(|right| !RoleRights::is_adjustable(**right)) {
        return Err(RoleRightsError::Fixed(*right));
    }
    let bits = rights.iter().fold(0, |bits, right| bits | bit(*right));
    match REQUIRES.iter().find(|(right, needed)| bits & bit(*right) != 0 && bits & bit(*needed) == 0) {
        Some((_, needed)) => Err(RoleRightsError::Requires(*needed)),
        None => Ok(bits),
    }
}

fn first(bits: u32) -> Option<Right> {
    Right::ALL.into_iter().find(|right| bits & bit(*right) != 0)
}

/// Le nom d'un droit réglable.
#[must_use]
pub fn name(right: Right) -> Option<&'static str> {
    ADJUSTABLE.iter().find(|(known, _)| *known == right).map(|(_, name)| *name)
}

#[must_use]
pub fn parse(name: &str) -> Option<Right> {
    ADJUSTABLE.iter().find(|(_, known)| *known == name).map(|(right, _)| *right)
}

/// Le tableau, et l'attente avant qu'un droit ajouté prenne effet : `None`, la valeur de départ, veut dire aucune.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoleRules {
    pub rights: RoleRights,
    pub wait: Option<KeyLockout>,
}

impl RoleRules {
    pub const STARTING: Self = Self { rights: RoleRights::STARTING, wait: None };

    /// Ce que `wanted` change sans rien donner : droits retirés, attente allongée.
    fn safest(self, wanted: Self) -> Self {
        Self { rights: self.rights.common(wanted.rights), wait: self.wait.max(wanted.wait) }
    }

    /// `wanted` donne un droit de plus, ou raccourcit l'attente.
    #[must_use]
    pub fn loosened_by(self, wanted: Self) -> bool {
        self.safest(wanted) != wanted
    }
}

/// Les règles gardées, et celles qui les remplaceront à une date déjà fixée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Schedule {
    pub current: RoleRules,
    pub next: Option<(RoleRules, Timestamp)>,
}

impl Schedule {
    /// Le même état, un changement arrivé à sa date étant devenu la règle.
    #[must_use]
    pub fn settled(self, now: Timestamp) -> Self {
        match self.next {
            Some((rules, at)) if at <= now => Self { current: rules, next: None },
            _ => self,
        }
    }

    /// Les dernières règles demandées : celles qui attendent, sinon celles en vigueur.
    #[must_use]
    pub fn asked(self) -> RoleRules {
        self.next.map_or(self.current, |(rules, _)| rules)
    }

    /// Demande `wanted`. Retirer un droit et allonger l'attente valent tout de suite ; ajouter un droit, raccourcir ou
    /// décocher l'attente attendent celle en vigueur, s'il y en a une : un compte volé ne l'enlève pas d'abord.
    /// Redemander ce qui attend déjà ne change pas sa date ; toute autre demande la fait repartir.
    pub fn ask(self, wanted: RoleRules, now: Timestamp) -> Result<Self, TimestampError> {
        let settled = self.settled(now);
        if settled.asked() == wanted {
            return Ok(settled);
        }
        let before = settled.current;
        let safest = before.safest(wanted);
        match before.wait {
            Some(wait) if safest != wanted => {
                Ok(Self { current: safest, next: Some((wanted, now.checked_add(wait.duration())?)) })
            }
            _ => Ok(Self { current: wanted, next: None }),
        }
    }
}
