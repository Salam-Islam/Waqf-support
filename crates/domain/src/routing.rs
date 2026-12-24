//! Répartition des nouvelles demandes (P1-T13, F-COLLAB-6) : qui peut en recevoir, et le tirage au hasard.

use crate::classify::Category;
use crate::ids::{AgentId, ConversationId};
use crate::{Timestamp, limits};

/// Un agent est présent, ou en absence : il garde alors ses demandes et n'en reçoit plus de nouvelles tout seul.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    Here,
    Away,
}

impl Availability {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Here => "here",
            Self::Away => "away",
        }
    }

    /// Valeur d'un formulaire : une des deux écritures exactes, rien d'autre.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [Self::Here, Self::Away].into_iter().find(|a| a.as_str() == text)
    }
}

/// La répartition est allumée, ou coupée par l'équipe : toute nouvelle demande arrive alors dans « Libres ».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Routing {
    On,
    Off,
}

impl Routing {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
        }
    }

    /// Valeur d'un formulaire : une des deux écritures exactes, rien d'autre.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [Self::On, Self::Off].into_iter().find(|r| r.as_str() == text)
    }
}

/// Le hasard d'une répartition : les 62 bits que PostgreSQL a tirés en créant l'identifiant de la demande (`uuidv7()`,
/// RFC 9562, champ `rand_b`). Rien à tirer en plus ni à garder : même demande et mêmes présents, même choix, que l'on
/// peut refaire après coup. L'expéditeur n'y peut rien : il ne choisit pas l'identifiant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Draw(u64);

impl Draw {
    const RANDOM_BITS: u128 = (1 << 62) - 1;

    #[must_use]
    pub fn of(id: ConversationId) -> Self {
        Self(u64::try_from(id.as_uuid().as_u128() & Self::RANDOM_BITS).unwrap_or_default())
    }

    /// Un rang de 0 à `n` exclu ; `None` si `n` vaut 0. L'écart au hasard parfait est de l'ordre de `n` / 2^62.
    fn below(self, n: usize) -> Option<usize> {
        let rank = self.0.checked_rem(u64::try_from(n).ok()?)?;
        usize::try_from(rank).ok()
    }
}

/// La demande ouverte par cet email est-elle donnée à quelqu'un ? Seulement si une personne l'a écrit (ni indésirable, ni
/// réponse automatique), et pas il y a longtemps : `date` (secondes Unix, l'heure de l'expéditeur) de plus de
/// `ROUTING_MAX_AGE` reste dans « Libres ». Sans date lisible : donnée, une personne attend peut-être.
#[must_use]
pub fn email_is_given(category: Category, date: Option<i64>, now: Timestamp) -> bool {
    let max = i64::try_from(limits::ROUTING_MAX_AGE.as_secs()).unwrap_or(i64::MAX);
    let oldest = now.as_unix_micros().div_euclid(1_000_000).saturating_sub(max);
    category == Category::Human && date.is_none_or(|date| date >= oldest)
}

/// À qui donner une nouvelle demande, au hasard parmi les agents présents, chacun avec la même chance ; `None` si personne
/// n'est présent (elle reste dans « Libres »).
#[must_use]
pub fn pick_assignee(present: &[AgentId], draw: Draw) -> Option<AgentId> {
    present.get(draw.below(present.len())?).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ac_p1_t13a_availability_has_two_exact_spellings() {
        assert_eq!(Availability::parse("here"), Some(Availability::Here));
        assert_eq!(Availability::parse("away"), Some(Availability::Away));
        assert_eq!((Availability::Here.as_str(), Availability::Away.as_str()), ("here", "away"));
        for text in ["", "Here", "away ", "true"] {
            assert_eq!(Availability::parse(text), None, "{text}");
        }
    }

    #[test]
    fn ac_p1_t13d_routing_has_two_exact_spellings() {
        for routing in [Routing::On, Routing::Off] {
            assert_eq!(Routing::parse(routing.as_str()), Some(routing));
        }
        assert_eq!((Routing::On.as_str(), Routing::Off.as_str()), ("on", "off"));
        for text in ["", "On", "true"] {
            assert_eq!(Routing::parse(text), None, "{text}");
        }
    }

    #[test]
    fn ac_p1_t13d_old_or_automatic_email_is_not_given() {
        let now = Timestamp::from_unix_micros(1_796_205_600_000_000).unwrap();
        let week = 7 * 24 * 3600;
        let given = |date| email_is_given(Category::Human, date, now);
        assert!(given(None) && given(Some(1_796_205_600 - week)));
        assert!(given(Some(1_796_205_600 + week)), "horloge de l'expéditeur en avance");
        assert!(!given(Some(1_796_205_600 - week - 1)));
        for category in [Category::Spam, Category::Bulk, Category::Loop] {
            assert!(!email_is_given(category, None, now), "{category:?}");
        }
    }

    fn agents(n: usize) -> Vec<AgentId> {
        (1..=n).map(|i| AgentId::from_uuid(uuid::Uuid::from_u128(i as u128)).unwrap()).collect()
    }

    /// Identifiant tel que `uuidv7()` le compose : date, version, variante, et `random` dans les 62 bits du hasard.
    fn conversation(millis: u64, random: u64) -> ConversationId {
        let fixed = (u128::from(millis) << 80) | (0x7 << 76) | (0b10 << 62);
        ConversationId::from_uuid(uuid::Uuid::from_u128(fixed | (u128::from(random) & Draw::RANDOM_BITS))).unwrap()
    }

    proptest::proptest! {
        /// Même demande et mêmes présents : même choix, toujours l'un d'eux, quelle que soit l'heure ; personne : aucun.
        #[test]
        fn prop_p1_t13d_pick_assignee_deterministic_and_fair(
            n in 1_usize..=200, millis in 1_u64..(1 << 48), random in proptest::prelude::any::<u64>()
        ) {
            let present = agents(n);
            let picked = pick_assignee(&present, Draw::of(conversation(millis, random)));
            proptest::prop_assert!(picked.is_some_and(|agent| present.contains(&agent)));
            proptest::prop_assert_eq!(picked, pick_assignee(&present, Draw::of(conversation(1, random))));
            // Équitable : des tirages qui se suivent passent par chacun, une fois.
            let random = random >> 3;
            let mut around: Vec<_> = (0..n as u64)
                .filter_map(|i| pick_assignee(&present, Draw::of(conversation(millis, random + i))))
                .collect();
            around.sort_by_key(AgentId::as_uuid);
            proptest::prop_assert_eq!(around, present);
            proptest::prop_assert_eq!(pick_assignee(&[], Draw::of(conversation(millis, random))), None);
        }
    }
}
