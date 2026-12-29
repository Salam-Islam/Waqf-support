//! Profils de réglages (P2-T36b, SPEC F-ADMIN-4) : ce qui dépend du nombre de personnes, rempli d'un geste. Un profil n'est pas
//! gardé : il change des réglages, qui restent modifiables un par un. Il ne touche ni aux durées, ni au blocage d'un compte qui
//! vient de changer (`KeyLockout`), ni aux droits des personnes.

use crate::bot_rules::{BotRules, Schedule, SecondPersonPolicy};
use crate::routing::Routing;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    /// Une seule personne : tout lui arrive, rien n'attend un accord.
    Solo,
    /// Chacun prend ses demandes ; un responsable publie seul.
    SmallTeam,
    /// Les demandes sont réparties, et deux personnes voient chaque mise en ligne du bot.
    Controlled,
}

impl Profile {
    pub const ALL: [Self; 3] = [Self::Solo, Self::SmallTeam, Self::Controlled];

    /// Valeur du formulaire.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Solo => "solo",
            Self::SmallTeam => "small-team",
            Self::Controlled => "controlled",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|profile| profile.as_str() == text)
    }

    #[must_use]
    pub fn routing(self) -> Routing {
        match self {
            Self::Solo | Self::Controlled => Routing::On,
            Self::SmallTeam => Routing::Off,
        }
    }

    #[must_use]
    pub fn second(self) -> SecondPersonPolicy {
        match self {
            Self::Solo => SecondPersonPolicy::Never,
            Self::SmallTeam => SecondPersonPolicy::RiskyAgents,
            Self::Controlled => SecondPersonPolicy::Always,
        }
    }

    /// Les protections du bot que ce profil demande ; la durée du blocage reste celle déjà demandée.
    #[must_use]
    pub fn rules(self, schedule: Schedule) -> BotRules {
        BotRules { second: self.second(), ..schedule.asked() }
    }

    /// Le profil que ces réglages suivent, un changement qui attend compris ; `None` : réglés un par un.
    #[must_use]
    pub fn of(routing: Routing, schedule: Schedule) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.routing() == routing && p.second() == schedule.asked().second)
    }
}
