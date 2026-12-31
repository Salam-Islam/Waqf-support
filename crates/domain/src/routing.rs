//! Règles des nouvelles demandes : à qui elles vont (P1-T13, F-COLLAB-6), par une règle ou au hasard, et leur priorité
//! (P2-T23, F-CONV-3).

use crate::classify::Category;
use crate::conversation::Priority;
use crate::ids::{AgentId, CatalogueItemId, ConversationId, RuleId, TagId, TeamId};
use crate::locale::Locale;
use crate::report::Channel;
use crate::response::forbidden;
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

/// La suite d'une demande fermée revient à qui suivait celle-ci, s'il est présent, ou se donne comme une demande nouvelle
/// (P1-T24, choix de l'organisation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowUps {
    SamePerson,
    AsNew,
}

impl FollowUps {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SamePerson => "same_person",
            Self::AsNew => "as_new",
        }
    }

    /// Valeur d'un formulaire ou du fichier des réglages : une des deux écritures exactes, rien d'autre.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [Self::SamePerson, Self::AsNew].into_iter().find(|f| f.as_str() == text)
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
        self.split(u64::try_from(n).ok()?).and_then(|(rank, _)| usize::try_from(rank).ok())
    }

    /// Un rang de 0 à `n` exclu, et le hasard qui reste pour un second tirage, indépendant du premier.
    fn split(self, n: u64) -> Option<(u64, Self)> {
        Some((self.0.checked_rem(n)?, Self(self.0.checked_div(n)?)))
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

/// Une règle fixe-t-elle la priorité de la demande ouverte par cet email ? Seulement si une personne l'a écrit, de tout âge : un
/// indésirable ou une réponse automatique garde la priorité normale, un vieil email, que personne ne reçoit, a la sienne.
#[must_use]
pub fn email_is_ranked(category: Category) -> bool {
    category == Category::Human
}

/// À qui donner une nouvelle demande, au hasard parmi les agents présents, chacun avec la même chance ; `None` si personne
/// n'est présent (elle reste dans « Libres »).
#[must_use]
pub fn pick_assignee(present: &[AgentId], draw: Draw) -> Option<AgentId> {
    present.get(draw.below(present.len())?).copied()
}

/// Nom d'une équipe ou d'une règle : une ligne de 1 à `ROUTING_NAME_MAX_CHARS` caractères, sans caractère invisible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutingName(String);

impl RoutingName {
    /// Les blancs autour sont retirés ; `None` si le nom est vide, trop long ou porte un caractère interdit.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let name = text.trim();
        let fits = (1..=limits::ROUTING_NAME_MAX_CHARS).contains(&name.chars().count());
        let clean = !name.chars().any(|c| c.is_control() || forbidden(c));
        (fits && clean).then(|| Self(name.to_owned()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// À qui une règle donne une demande : une personne, ou l'un des membres présents d'une équipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Destination {
    Agent(AgentId),
    Team(TeamId),
}

/// Une destination et sa part des demandes de la règle, en pour cent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Share {
    pub to: Destination,
    pub percent: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SharesError {
    #[error("aucune destination")]
    Empty,
    #[error("trop de destinations")]
    TooMany,
    #[error("destination répétée")]
    Repeated,
    #[error("part nulle, ou plus de 100 % en tout")]
    Percent,
}

/// Les destinations d'une règle : de 1 à `ROUTING_SHARES_MAX`, distinctes, 100 % au plus en tout. Le reste va au hasard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shares(Vec<Share>);

impl Shares {
    pub fn new(shares: Vec<Share>) -> Result<Self, SharesError> {
        if shares.is_empty() {
            return Err(SharesError::Empty);
        }
        if shares.len() > limits::ROUTING_SHARES_MAX {
            return Err(SharesError::TooMany);
        }
        let distinct: std::collections::BTreeSet<_> = shares.iter().map(|s| s.to).collect();
        if distinct.len() != shares.len() {
            return Err(SharesError::Repeated);
        }
        if shares.iter().any(|s| s.percent == 0) || total(shares.iter().map(|s| s.percent)) > 100 {
            return Err(SharesError::Percent);
        }
        Ok(Self(shares))
    }

    #[must_use]
    pub fn as_slice(&self) -> &[Share] {
        &self.0
    }
}

fn total(percents: impl Iterator<Item = u8>) -> u64 {
    percents.map(u64::from).sum()
}

/// Ce qu'une règle regarde ; `None` : ce critère ne filtre pas. Tous les critères posés doivent convenir.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Filters {
    pub language: Option<Locale>,
    pub channel: Option<Channel>,
    pub tag: Option<TagId>,
    pub product: Option<CatalogueItemId>,
}

/// Ce qu'une règle fait d'une demande : la donner, fixer sa priorité, ou les deux ; jamais rien.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Give(Shares),
    Rank(Priority),
    Both(Shares, Priority),
}

impl Effect {
    /// `None` : la règle ne ferait rien.
    #[must_use]
    pub fn of(shares: Option<Shares>, priority: Option<Priority>) -> Option<Self> {
        match (shares, priority) {
            (Some(shares), None) => Some(Self::Give(shares)),
            (None, Some(priority)) => Some(Self::Rank(priority)),
            (Some(shares), Some(priority)) => Some(Self::Both(shares, priority)),
            (None, None) => None,
        }
    }

    /// Les destinations, dans l'ordre ; vide si la règle ne donne la demande à personne.
    #[must_use]
    pub fn shares(&self) -> &[Share] {
        match self {
            Self::Give(shares) | Self::Both(shares, _) => shares.as_slice(),
            Self::Rank(_) => &[],
        }
    }

    #[must_use]
    pub fn priority(&self) -> Option<Priority> {
        match self {
            Self::Give(_) => None,
            Self::Rank(priority) | Self::Both(_, priority) => Some(*priority),
        }
    }
}

/// Une règle allumée. Une étiquette archivée ou un produit retiré ne sert plus de filtre : la règle est à revoir, et sautée.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub id: RuleId,
    pub filters: Filters,
    pub filter_gone: bool,
    pub effect: Effect,
}

/// Ce que l'on sait d'une demande à son arrivée. `tags` : posées par le bot ou l'IA, jamais à la main (F-COLLAB-6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arrival {
    pub language: Option<Locale>,
    pub channel: Channel,
    pub tags: Vec<TagId>,
    /// Choisi par la personne sur le formulaire, ou par le bot.
    pub product: Option<CatalogueItemId>,
    /// Qui suivait la demande fermée dont celle-ci est la suite, du même contact ; `None` aussi si l'organisation ne la lui
    /// rend pas (`FollowUps::AsNew`).
    pub before: Option<AgentId>,
}

/// Les agents assignables, présents ou en absence, et les membres des équipes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Roster {
    pub agents: Vec<(AgentId, Availability)>,
    pub members: Vec<(TeamId, AgentId)>,
}

/// Pourquoi la répartition a choisi cet agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    Chance,
    Rule(RuleId),
    /// Il suivait la demande fermée dont celle-ci est la suite.
    FollowUp,
}

/// L'agent choisi, et pourquoi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Given {
    pub agent: AgentId,
    pub why: Why,
}

/// La priorité d'une nouvelle demande, et la règle qui la fixe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ranked {
    pub priority: Priority,
    pub rule: RuleId,
}

impl Roster {
    fn in_destination(&self, to: Destination, agent: AgentId) -> bool {
        match to {
            Destination::Agent(only) => only == agent,
            Destination::Team(team) => self.members.contains(&(team, agent)),
        }
    }

    fn present(&self) -> Vec<AgentId> {
        self.agents.iter().filter(|(_, a)| *a == Availability::Here).map(|(id, _)| *id).collect()
    }

    fn present_in(&self, to: Destination) -> Vec<AgentId> {
        self.present().into_iter().filter(|id| self.in_destination(to, *id)).collect()
    }
}

impl Rule {
    /// À revoir : un filtre plus en service, ou des destinations sans plus personne qui puisse traiter une demande, même en
    /// absence. Dans ce second cas, sa priorité joue encore.
    #[must_use]
    pub fn needs_review(&self, roster: &Roster) -> bool {
        self.filter_gone || (!self.effect.shares().is_empty() && !self.has_people(roster))
    }

    /// L'une de ses destinations a quelqu'un, présent ou en absence.
    fn has_people(&self, roster: &Roster) -> bool {
        self.effect.shares().iter().any(|s| roster.agents.iter().any(|(id, _)| roster.in_destination(s.to, *id)))
    }

    /// L'une de ses destinations a quelqu'un de présent ; sinon la règle laisse place au hasard.
    #[must_use]
    pub fn has_present(&self, roster: &Roster) -> bool {
        self.effect.shares().iter().any(|s| !roster.present_in(s.to).is_empty())
    }

    /// Elle a des destinations, dont les parts font moins de 100 % : le reste va au hasard.
    #[must_use]
    pub fn leaves_a_rest(&self) -> bool {
        (1..100).contains(&total(self.effect.shares().iter().map(|s| s.percent)))
    }

    fn matches(&self, arrival: &Arrival) -> bool {
        self.filters.language.is_none_or(|l| arrival.language == Some(l))
            && self.filters.channel.is_none_or(|c| arrival.channel == c)
            && self.filters.tag.is_none_or(|t| arrival.tags.contains(&t))
            && self.filters.product.is_none_or(|p| arrival.product == Some(p))
    }

    /// Le tirage des parts, puis celui de la personne. `None` : le reste au hasard, ou personne de la règle n'est présent.
    /// La part d'une destination sans personne de présent va aux autres destinations de la règle.
    fn pick(&self, roster: &Roster, draw: Draw) -> Option<AgentId> {
        let (rank, draw) = draw.split(100)?;
        if rank >= total(self.effect.shares().iter().map(|s| s.percent)) {
            return None;
        }
        let open: Vec<(Share, Vec<AgentId>)> = self
            .effect
            .shares()
            .iter()
            .map(|s| (*s, roster.present_in(s.to)))
            .filter(|(_, ids)| !ids.is_empty())
            .collect();
        let (mut rank, draw) = draw.split(total(open.iter().map(|(s, _)| s.percent)))?;
        for (share, ids) in &open {
            match rank.checked_sub(u64::from(share.percent)) {
                Some(rest) => rank = rest,
                None => return pick_assignee(ids, draw),
            }
        }
        None
    }
}

/// La première règle qui convient et donne la demande à quelqu'un ; celles à revoir sont sautées.
#[must_use]
pub fn matching(rules: &[Rule], arrival: &Arrival, roster: &Roster) -> Option<Rule> {
    rules.iter().find(|r| !r.filter_gone && r.has_people(roster) && r.matches(arrival)).cloned()
}

/// La priorité d'une nouvelle demande : la première règle qui convient et en fixe une, quoi qu'elle fasse d'autre. `None` :
/// aucune règle n'en dit rien.
#[must_use]
pub fn rank(rules: &[Rule], arrival: &Arrival) -> Option<Ranked> {
    let mut fitting = rules.iter().filter(|r| !r.filter_gone && r.matches(arrival));
    fitting.find_map(|r| Some(Ranked { priority: r.effect.priority()?, rule: r.id }))
}

/// À qui donner une nouvelle demande : la personne qui suivait la demande fermée qu'elle suit, si elle est présente ; sinon la
/// première règle qui convient (celles à revoir sont sautées), sinon le hasard entre les présents ; `None` si personne n'est présent.
#[must_use]
pub fn give(rules: &[Rule], arrival: &Arrival, roster: &Roster, draw: Draw) -> Option<Given> {
    if let Some(agent) = arrival.before.filter(|agent| roster.agents.contains(&(*agent, Availability::Here))) {
        return Some(Given { agent, why: Why::FollowUp });
    }
    if let Some((rule, agent)) = matching(rules, arrival, roster).and_then(|r| Some((r.id, r.pick(roster, draw)?))) {
        return Some(Given { agent, why: Why::Rule(rule) });
    }
    // Le tirage des parts a pris le premier rang : la personne se tire dans ce qui reste, pas dans le même nombre.
    let (_, rest) = draw.split(100)?;
    pick_assignee(&roster.present(), rest).map(|agent| Given { agent, why: Why::Chance })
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

    #[test]
    fn ac_p2_t23_only_a_person_s_email_is_ranked() {
        assert!(email_is_ranked(Category::Human));
        for category in [Category::Spam, Category::Bulk, Category::Loop, Category::Bounce] {
            assert!(!email_is_ranked(category), "{category:?}");
        }
    }

    #[test]
    fn ac_p1_t24_follow_ups_have_two_exact_spellings() {
        for choice in [FollowUps::SamePerson, FollowUps::AsNew] {
            assert_eq!(FollowUps::parse(choice.as_str()), Some(choice));
        }
        assert_eq!((FollowUps::SamePerson.as_str(), FollowUps::AsNew.as_str()), ("same_person", "as_new"));
        for text in ["", "Same_person", "on"] {
            assert_eq!(FollowUps::parse(text), None, "{text}");
        }
    }

    /// La suite d'une demande fermée revient à qui la suivait, avant toute règle ; en absence ou parti, elle est donnée comme une
    /// demande nouvelle.
    #[test]
    fn ac_p1_t24_follow_up_returns_to_the_same_person_if_present() {
        let ids = agents(3);
        let [a, b, c] = ids[..] else { panic!("trois agents") };
        let rules = [rule(1, Filters::default(), &[(Destination::Agent(b), 100)])];
        let follow = Arrival { before: Some(c), ..arrival("fr", &[]) };
        let mut roster = here(&ids);
        assert!(draws(50).all(|d| give(&rules, &follow, &roster, d) == Some(Given { agent: c, why: Why::FollowUp })));
        roster.agents[2].1 = Availability::Away;
        let by_rule = Some(Given { agent: b, why: Why::Rule(rules[0].id) });
        assert!(draws(50).all(|d| give(&rules, &follow, &roster, d) == by_rule), "en absence");
        assert!(draws(50).all(|d| give(&rules, &follow, &here(&[a, b]), d) == by_rule), "compte parti");
    }

    fn agents(n: usize) -> Vec<AgentId> {
        (1..=n).map(|i| AgentId::from_uuid(uuid::Uuid::from_u128(i as u128)).unwrap()).collect()
    }

    /// Identifiant tel que `uuidv7()` le compose : date, version, variante, et `random` dans les 62 bits du hasard.
    fn conversation(millis: u64, random: u64) -> ConversationId {
        let fixed = (u128::from(millis) << 80) | (0x7 << 76) | (0b10 << 62);
        ConversationId::from_uuid(uuid::Uuid::from_u128(fixed | (u128::from(random) & Draw::RANDOM_BITS))).unwrap()
    }

    fn arrival(language: &str, tags: &[u128]) -> Arrival {
        let tags = tags.iter().map(|n| TagId::from_uuid(uuid::Uuid::from_u128(*n)).unwrap()).collect();
        Arrival { language: Locale::parse(language).ok(), channel: Channel::Email, tags, product: None, before: None }
    }

    /// La règle qui a choisi l'agent.
    fn by(given: &Given) -> Option<RuleId> {
        if let Why::Rule(rule) = given.why { Some(rule) } else { None }
    }

    fn rule(n: u128, filters: Filters, shares: &[(Destination, u8)]) -> Rule {
        let shares = shares.iter().map(|(to, percent)| Share { to: *to, percent: *percent }).collect();
        let id = RuleId::parse(&uuid::Uuid::from_u128(n).hyphenated().to_string()).unwrap();
        Rule { id, filters, filter_gone: false, effect: Effect::Give(Shares::new(shares).unwrap()) }
    }

    fn here(ids: &[AgentId]) -> Roster {
        Roster { agents: ids.iter().map(|id| (*id, Availability::Here)).collect(), members: vec![] }
    }

    /// Un tirage étalé sur les 62 bits, toujours le même pour un même rang.
    fn draws(n: u64) -> impl Iterator<Item = Draw> {
        (1..=n).map(|i| {
            let mixed = i.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            Draw((mixed ^ (mixed >> 31)).wrapping_mul(0xBF58_476D_1CE4_E5B9) >> 2)
        })
    }

    #[test]
    fn ac_p1_t13e_first_matching_rule_wins() {
        let ids = agents(3);
        let [a, b, c] = ids[..] else { panic!("trois agents") };
        let tag = arrival("fr", &[7]).tags[0];
        let arabic = Filters { language: Locale::parse("ar").ok(), ..Filters::default() };
        let tagged = Filters { tag: Some(tag), channel: Some(Channel::Email), ..Filters::default() };
        let rules = [
            rule(1, arabic, &[(Destination::Agent(a), 100)]),
            rule(2, tagged, &[(Destination::Agent(b), 100)]),
            rule(3, tagged, &[(Destination::Agent(c), 100)]),
        ];
        for draw in draws(50) {
            let given = |arrival| give(&rules, &arrival, &here(&ids), draw).map(|g| (g.agent, by(&g)));
            assert_eq!(given(arrival("ar", &[7])), Some((a, Some(rules[0].id))), "l'ordre décide");
            assert_eq!(given(arrival("fr", &[7])), Some((b, Some(rules[1].id))));
            assert_eq!(given(Arrival { channel: Channel::Widget, ..arrival("fr", &[7]) }).unwrap().1, None, "canal");
            assert_eq!(given(arrival("fr", &[8])).unwrap().1, None, "autre étiquette");
            assert_eq!(given(arrival("??", &[])).unwrap().1, None, "langue inconnue");
        }
    }

    #[test]
    fn ac_p1_t13f_rule_says_who_is_there_and_what_is_left() {
        let ids = agents(2);
        let [a, b] = ids[..] else { panic!("deux agents") };
        let roster = Roster { agents: vec![(a, Availability::Away), (b, Availability::Here)], members: vec![] };
        let of = |shares: &[(Destination, u8)]| rule(1, Filters::default(), shares);
        assert!(!of(&[(Destination::Agent(a), 100)]).has_present(&roster));
        assert!(of(&[(Destination::Agent(a), 50), (Destination::Agent(b), 50)]).has_present(&roster));
        assert!(!of(&[(Destination::Agent(a), 50), (Destination::Agent(b), 50)]).leaves_a_rest());
        assert!(of(&[(Destination::Agent(a), 99)]).leaves_a_rest());
    }

    /// « Une fois sur deux à telle personne » : sa part est tenue, le reste va au hasard entre tous les présents.
    #[test]
    fn ac_p1_t13e_half_share_respected() {
        let ids = agents(4);
        let half = [rule(1, Filters::default(), &[(Destination::Agent(ids[0]), 50)])];
        let given: Vec<_> = draws(20_000).filter_map(|d| give(&half, &arrival("fr", &[]), &here(&ids), d)).collect();
        assert_eq!(given.len(), 20_000);
        let by_rule = given.iter().filter(|g| by(g).is_some()).count();
        assert!((9_700..=10_300).contains(&by_rule), "{by_rule}");
        assert!(given.iter().all(|g| by(g).is_none() || g.agent == ids[0]));
        for id in &ids {
            let by_chance = given.iter().filter(|g| by(g).is_none() && g.agent == *id).count();
            assert!((2_300..=2_700).contains(&by_chance), "{by_chance}");
        }
    }

    #[test]
    fn ac_p1_t13e_absent_share_goes_to_the_others_of_the_rule() {
        let ids = agents(4);
        let shares =
            [(Destination::Agent(ids[0]), 60), (Destination::Agent(ids[1]), 20), (Destination::Agent(ids[2]), 20)];
        let rules = [rule(1, Filters::default(), &shares)];
        let mut roster = here(&ids);
        roster.agents[0].1 = Availability::Away;
        let given: Vec<_> = draws(10_000).filter_map(|d| give(&rules, &arrival("fr", &[]), &roster, d)).collect();
        assert!(given.iter().all(|g| by(g).is_some()), "la règle a encore du monde");
        let second = given.iter().filter(|g| g.agent == ids[1]).count();
        let third = given.iter().filter(|g| g.agent == ids[2]).count();
        assert!((4_700..=5_300).contains(&second) && second + third == 10_000, "{second} {third}");
        roster.agents[1].1 = Availability::Away;
        roster.agents[2].1 = Availability::Away;
        let last = Some(Given { agent: ids[3], why: Why::Chance });
        assert!(draws(50).all(|d| give(&rules, &arrival("fr", &[]), &roster, d) == last), "sinon, le hasard");
    }

    #[test]
    fn ac_p1_t13e_team_member_present_receives_the_request() {
        let ids = agents(4);
        let team = |n| TeamId::parse(&uuid::Uuid::from_u128(n).hyphenated().to_string()).unwrap();
        let mut roster = here(&ids);
        roster.members = vec![(team(1), ids[0]), (team(1), ids[1]), (team(1), ids[2]), (team(2), ids[3])];
        roster.agents[2].1 = Availability::Away;
        let rules = [rule(1, Filters::default(), &[(Destination::Team(team(1)), 100)])];
        let mut seen: Vec<_> = draws(100).map(|d| give(&rules, &arrival("fr", &[]), &roster, d).unwrap()).collect();
        assert!(seen.iter().all(|g| g.why == Why::Rule(rules[0].id)));
        seen.sort_by_key(|g| g.agent);
        seen.dedup();
        assert_eq!(seen.iter().map(|g| g.agent).collect::<Vec<_>>(), ids[..2]);
    }

    /// Étiquette archivée, compte parti ou équipe vide : la règle est à revoir, et la suivante décide.
    #[test]
    fn ac_p1_t13e_rule_to_review_is_skipped() {
        let ids = agents(3);
        let [a, b, gone] = ids[..] else { panic!("trois agents") };
        let empty = TeamId::parse(&uuid::Uuid::from_u128(9).hyphenated().to_string()).unwrap();
        let roster = here(&[a, b]);
        let next = rule(2, Filters::default(), &[(Destination::Agent(b), 100)]);
        let archived = Rule { filter_gone: true, ..rule(1, Filters::default(), &[(Destination::Agent(a), 100)]) };
        let left = rule(1, Filters::default(), &[(Destination::Agent(gone), 100)]);
        let nobody = rule(1, Filters::default(), &[(Destination::Team(empty), 100)]);
        for broken in [archived, left, nobody] {
            assert!(broken.needs_review(&roster));
            let given = give(&[broken, next.clone()], &arrival("fr", &[]), &roster, Draw(3));
            assert_eq!(given, Some(Given { agent: b, why: Why::Rule(next.id) }));
        }
        let mut away = roster.clone();
        away.agents[1].1 = Availability::Away;
        assert!(!next.needs_review(&away), "une absence passe, la règle reste bonne");
        assert_eq!(give(&[], &arrival("fr", &[]), &Roster::default(), Draw(3)), None, "personne");
    }

    fn product(n: u128) -> CatalogueItemId {
        CatalogueItemId::parse(&uuid::Uuid::from_u128(n).hyphenated().to_string()).unwrap()
    }

    /// Une règle qui ne fait que fixer la priorité.
    fn ranking(n: u128, filters: Filters, priority: Priority) -> Rule {
        Rule { effect: Effect::Rank(priority), ..rule(n, filters, &[(Destination::Agent(agents(1)[0]), 100)]) }
    }

    /// La première règle qui convient **et** dit une priorité la fixe ; celles qui donnent seulement la demande passent.
    #[test]
    fn ac_p2_t23_first_rule_with_a_priority_ranks() {
        let [a] = agents(1)[..] else { panic!("un agent") };
        let screen = Filters { product: Some(product(5)), ..Filters::default() };
        let rules = [
            rule(1, Filters::default(), &[(Destination::Agent(a), 100)]),
            ranking(2, screen, Priority::High),
            ranking(3, Filters::default(), Priority::Low),
        ];
        let about = |n: Option<u128>| Arrival { product: n.map(product), ..arrival("fr", &[]) };
        let ranked = |rules: &[Rule], arrival| rank(rules, &arrival).map(|r| (r.priority, r.rule));
        assert_eq!(ranked(&rules, about(Some(5))), Some((Priority::High, rules[1].id)));
        assert_eq!(ranked(&rules, about(Some(6))), Some((Priority::Low, rules[2].id)), "autre produit");
        assert_eq!(ranked(&rules, about(None)), Some((Priority::Low, rules[2].id)), "produit inconnu");
        assert_eq!(ranked(&rules[..2], about(None)), None, "aucune règle ne convient");
        let retired = Rule { filter_gone: true, ..rules[1].clone() };
        assert_eq!(ranked(std::slice::from_ref(&retired), about(Some(5))), None, "produit retiré");
        assert!(retired.needs_review(&here(&[a])));
    }

    /// Une règle de priorité seule ne donne la demande à personne, et n'arrête pas la recherche de qui la reçoit.
    #[test]
    fn ac_p2_t23_ranking_and_giving_are_decided_apart() {
        let ids = agents(3);
        let [a, b, gone] = ids[..] else { panic!("trois agents") };
        let roster = here(&[a, b]);
        let urgent = ranking(1, Filters::default(), Priority::Urgent);
        let given = rule(2, Filters::default(), &[(Destination::Agent(b), 100)]);
        let rules = [urgent.clone(), given.clone()];
        let asked = arrival("fr", &[]);
        assert_eq!(give(&rules, &asked, &roster, Draw(3)), Some(Given { agent: b, why: Why::Rule(given.id) }));
        assert_eq!(give(&rules[..1], &asked, &roster, Draw(3)).unwrap().why, Why::Chance);
        assert!(!urgent.needs_review(&roster) && !urgent.leaves_a_rest() && !urgent.has_present(&roster));
        // Plus personne pour la recevoir : à revoir, mais sa priorité joue encore.
        let lost = Shares::new(vec![Share { to: Destination::Agent(gone), percent: 50 }]).unwrap();
        let both = Rule { effect: Effect::Both(lost, Priority::High), ..given.clone() };
        assert!(both.needs_review(&roster) && both.leaves_a_rest());
        assert_eq!(rank(std::slice::from_ref(&both), &asked), Some(Ranked { priority: Priority::High, rule: both.id }));
        assert_eq!(give(&[both], &asked, &roster, Draw(3)).unwrap().why, Why::Chance);
    }

    #[test]
    fn ac_p2_t23_rule_always_does_something() {
        let shares = Shares::new(vec![Share { to: Destination::Agent(agents(1)[0]), percent: 40 }]).unwrap();
        assert_eq!(Effect::of(None, None), None);
        for (to, priority) in [(true, None), (false, Some(Priority::Low)), (true, Some(Priority::Urgent))] {
            let effect = Effect::of(to.then(|| shares.clone()), priority).unwrap();
            assert_eq!((effect.shares().len(), effect.priority()), (usize::from(to), priority));
        }
    }

    #[test]
    fn ac_p2_t25_team_name_is_one_clean_line() {
        let longest = "é".repeat(limits::ROUTING_NAME_MAX_CHARS);
        assert_eq!(RoutingName::parse(" Android TV ").unwrap().as_str(), "Android TV");
        assert!(RoutingName::parse(&longest).is_some() && RoutingName::parse("فريق الشاشات").is_some());
        for text in ["", "  ", "a\nb", "a\u{202E}b", &format!("{longest}x")] {
            assert_eq!(RoutingName::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn ac_p1_t13e_shares_are_bounded() {
        let ids = agents(limits::ROUTING_SHARES_MAX + 1);
        let shares = |parts: &[(usize, u8)]| {
            Shares::new(parts.iter().map(|(n, p)| Share { to: Destination::Agent(ids[*n]), percent: *p }).collect())
        };
        assert_eq!(shares(&[(0, 60), (1, 40)]).unwrap().as_slice().len(), 2);
        assert_eq!(shares(&[]), Err(SharesError::Empty));
        assert_eq!(shares(&[(0, 60), (1, 41)]), Err(SharesError::Percent));
        assert_eq!(shares(&[(0, 60), (1, 0)]), Err(SharesError::Percent));
        assert_eq!(shares(&[(0, 10), (0, 10)]), Err(SharesError::Repeated));
        let many: Vec<_> = (0..=limits::ROUTING_SHARES_MAX).map(|n| (n, 1)).collect();
        assert_eq!(shares(&many), Err(SharesError::TooMany));
        assert!(shares(&many[1..]).is_ok());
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
