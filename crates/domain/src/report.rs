//! Chiffres de l'équipe, priorité 1 (P2-T6a, SPEC F-REPORT-1, F-REPORT-5) : calcul pur, semaine par semaine, sur des
//! faits déjà lus par `store::report` (rôle `app_ro`). Aucun texte, aucune donnée de contact, aucun identifiant de demande.
//! Chiffres bruts : l'écran et l'export ne montrent que ce que rend `report_mask`.
//!
//! Une semaine va du lundi 0 h au lundi suivant 0 h (exclu), dans le fuseau de l'organisation (P2-T40a). Chaque chiffre tombe dans la semaine de son fait :
//! l'ouverture pour le volume, la première réponse publique envoyée pour le délai de première réponse, la première
//! résolution par un agent pour le délai de résolution et les réouvertures, la première résolution par le système pour
//! le compte à part. Les réouvertures d'une semaine bougent encore pendant les 7 jours qui la suivent. Délais en durées écoulées depuis l'ouverture ; médiane et
//! p90 au rang le plus proche (une valeur réellement observée, sans interpolation).

use std::collections::BTreeMap;
use std::time::Duration;

use crate::conversation::Priority;
use crate::report_mask;
use crate::sla::SlaPolicy;
use crate::time_zone::TimeZone;
use crate::{AgentId, Timestamp, limits};

const DAY_MICROS: i64 = 24 * 3600 * 1_000_000;
const WEEK_MICROS: i64 = 7 * DAY_MICROS;
/// Le 1ᵉʳ janvier 1970 est un jeudi : le premier lundi suit de 4 jours.
const FIRST_MONDAY_MICROS: i64 = 4 * DAY_MICROS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ReportError {
    #[error("nombre de semaines hors limites")]
    Weeks,
    #[error("canal inconnu")]
    Channel,
    #[error("débuts de semaine incohérents")]
    Starts,
}

/// Semaine du calendrier, comptée depuis le lundi 5 janvier 1970, sans dire dans quel fuseau : `Period` le sait.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Week(i64);

impl Week {
    /// La semaine de cet instant, en UTC.
    pub fn containing(at: Timestamp) -> Week {
        Week((at.as_unix_micros() - FIRST_MONDAY_MICROS).div_euclid(WEEK_MICROS))
    }

    /// Son lundi, à 0 h si le fuseau est UTC, en microsecondes depuis l'epoch (négatif pour la semaine du 1ᵉʳ janvier 1970) :
    /// un jour à écrire. L'instant où elle commence est dans `Period::starts`.
    pub fn start_micros(&self) -> i64 {
        self.0 * WEEK_MICROS + FIRST_MONDAY_MICROS
    }

    /// Le lundi suivant, de même.
    pub fn end_micros(&self) -> i64 {
        self.start_micros() + WEEK_MICROS
    }

    fn plus(self, weeks: i64) -> Week {
        Week(self.0 + weeks)
    }

    /// Rang de cette semaine depuis `first` ; `None` avant. Le rang est borné par celui qui l'utilise (`get_mut`).
    fn slot(self, first: Week) -> Option<usize> {
        usize::try_from(self.0 - first.0).ok()
    }
}

/// Semaines entières qui finissent avant la semaine en cours : jamais le jour en cours. Elles vont du lundi 0 h au lundi 0 h
/// du fuseau `zone` : au changement d'heure, une semaine dure 167 ou 169 heures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Period {
    zone: TimeZone,
    first: Week,
    weeks: u8,
    /// Début de chaque semaine, en microsecondes : celles de la tendance (`limits::REPORT_TREND_WEEKS`), celles de la période,
    /// puis la fin de la dernière.
    starts: Vec<i64>,
}

impl Period {
    /// Les `weeks` dernières semaines entières avant celle de `now` (de 1 à `limits::REPORT_WEEKS_MAX`), en UTC.
    pub fn ending_before(now: Timestamp, weeks: u8) -> Result<Period, ReportError> {
        let current = Week::containing(now);
        let starts = Self::before(current, weeks).map(|week| week.start_micros()).collect();
        Self::in_zone(TimeZone::default(), current, weeks, starts)
    }

    /// De même dans `zone`, où la semaine en cours est `current` ; la base, qui connaît l'heure d'été, donne `starts`.
    pub fn in_zone(zone: TimeZone, current: Week, weeks: u8, starts: Vec<i64>) -> Result<Period, ReportError> {
        if !(1..=limits::REPORT_WEEKS_MAX).contains(&weeks) {
            return Err(ReportError::Weeks);
        }
        // Aucun fuseau n'est à plus d'un jour d'UTC.
        let near = |(week, start): (Week, &i64)| (week.start_micros() - start).abs() < DAY_MICROS;
        let expected = Self::before(current, weeks);
        if starts.len() != expected.clone().count() || !expected.zip(&starts).all(near) {
            return Err(ReportError::Starts);
        }
        Ok(Period { zone, first: current.plus(-i64::from(weeks)), weeks, starts })
    }

    /// Les semaines de la tendance, les `weeks` de la période, puis `current`.
    fn before(current: Week, weeks: u8) -> impl Iterator<Item = Week> + Clone {
        (0..=i64::from(limits::REPORT_TREND_WEEKS) + i64::from(weeks)).rev().map(move |back| current.plus(-back))
    }

    pub fn zone(&self) -> &TimeZone {
        &self.zone
    }

    pub fn first(&self) -> Week {
        self.first
    }

    pub fn last(&self) -> Week {
        self.first.plus(i64::from(self.weeks) - 1)
    }

    pub fn weeks(&self) -> u8 {
        self.weeks
    }

    /// Ses semaines, dans l'ordre.
    pub fn each(&self) -> impl Iterator<Item = Week> {
        let first = self.first;
        (0..self.weeks).map(move |i| first.plus(i64::from(i)))
    }

    /// La semaine de cet instant, de la première de la tendance à la dernière de la période ; `None` en dehors.
    pub fn week_of(&self, at: Timestamp) -> Option<Week> {
        let rank = self.starts.partition_point(|start| *start <= at.as_unix_micros());
        let week = self.trend_first().plus(i64::try_from(rank).ok()?.checked_sub(1)?);
        (rank > 0 && rank < self.starts.len()).then_some(week)
    }

    /// Début des `count` dernières semaines de la période (ou de la tendance avant elle), puis sa fin.
    pub fn starts(&self, count: u8) -> &[i64] {
        let from = self.starts.len().saturating_sub(usize::from(count) + 1);
        self.starts.get(from..).unwrap_or_default()
    }

    /// Début des semaines de la tendance, puis celui de la période.
    pub fn trend_starts(&self) -> &[i64] {
        self.starts.get(..=usize::from(limits::REPORT_TREND_WEEKS)).unwrap_or_default()
    }

    pub fn start_micros(&self) -> i64 {
        self.starts(self.weeks).first().copied().unwrap_or_default()
    }

    pub fn end_micros(&self) -> i64 {
        self.starts.last().copied().unwrap_or_default()
    }

    /// `limits::REPORT_TREND_WEEKS` avant la première.
    fn trend_first(&self) -> Week {
        self.first.plus(-i64::from(limits::REPORT_TREND_WEEKS))
    }
}

/// Canal d'arrivée (`conv_channel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Channel {
    Email,
    Widget,
    Bot,
}

impl Channel {
    pub const ALL: [Self; 3] = [Self::Email, Self::Widget, Self::Bot];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Email => "email",
            Self::Widget => "widget",
            Self::Bot => "bot",
        }
    }

    pub fn parse(text: &str) -> Result<Channel, ReportError> {
        match text {
            "email" => Ok(Channel::Email),
            "widget" => Ok(Channel::Widget),
            "bot" => Ok(Channel::Bot),
            _ => Err(ReportError::Channel),
        }
    }
}

/// Première résolution d'une demande par un agent, et les premiers retours du client après elle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution {
    pub at: Timestamp,
    /// Premier message du client (`MessageReceived`) après cette résolution, quel que soit le statut à ce moment (un
    /// agent qui rouvre ou le réveil d'une demande reportée ne sont pas des messages).
    pub reopened: Option<Timestamp>,
    /// Première demande liée à celle-ci (`previous_conversation_id`), ouverte après cette résolution.
    pub follow_up: Option<Timestamp>,
}

/// Faits d'une demande, sans texte ni donnée de contact. Langue, produit et thème tels qu'en base (codes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationFacts {
    pub opened: Timestamp,
    pub channel: Channel,
    /// Passée par le bot avant d'arriver (parcours non vide).
    pub via_bot: bool,
    /// Priorité actuelle : elle donne l'objectif (F-SLA-1), comme pour la vue « En retard ».
    pub priority: Priority,
    pub language: Option<String>,
    pub product: Option<String>,
    pub topic: Option<String>,
    /// Première réponse publique d'un agent réellement envoyée.
    pub first_reply: Option<Timestamp>,
    /// Première résolution par un agent (F-REPORT-1.4) : délai, résolues par l'équipe, réouvertures.
    pub team_resolution: Option<Resolution>,
    /// Première résolution par le système (sans réponse du client, F-CONV-4) : comptée à part, sans délai.
    pub system_resolution: Option<Timestamp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StockStatus {
    Open,
    Pending,
    Snoozed,
}

/// Âge depuis l'ouverture (`limits::REPORT_STOCK_YOUNG`, `limits::REPORT_STOCK_OLD`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgeBand {
    UnderThreeDays,
    ThreeToSevenDays,
    OverSevenDays,
}

/// Demandes dans ce statut et cette tranche d'âge à la fin de `week` (dimanche 24:00).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StockCount {
    pub week: Week,
    pub status: StockStatus,
    pub age: AgeBand,
    pub count: u64,
}

/// Demandes ouvertes pendant `week`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeekCount {
    pub week: Week,
    pub count: u64,
}

/// Un instant d'une demande, et l'agent à qui elle était assignée alors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssignedAt {
    pub at: Timestamp,
    pub agent: Option<AgentId>,
}

/// Ce qu'une demande dit du travail de chaque agent (F-REPORT-4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentFacts {
    pub opened: Timestamp,
    /// Première réponse publique d'un agent réellement envoyée.
    pub first_reply: Option<AssignedAt>,
    /// Première résolution par un agent, puis son auteur s'il est connu.
    pub resolution: Option<(AssignedAt, Option<AgentId>)>,
}

/// Réponses publiques d'un agent parties pendant `week`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentReplies {
    pub agent: AgentId,
    pub week: Week,
    pub count: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Received {
    pub total: u64,
    /// Total des `limits::REPORT_TREND_WEEKS` semaines précédentes : la tendance est `total` moins cette somme divisée
    /// par 13 (gardée entière ici, pour un chiffre exact).
    pub previous_weeks_total: u64,
    /// L'une de ces semaines est sous `limits::REPORT_SMALL_COUNT` : la tendance trahirait ce petit nombre.
    pub previous_week_small: bool,
    /// Arrivées par le canal du bot ou passées par lui.
    pub from_bot: u64,
    pub by_channel: BTreeMap<Channel, u64>,
    pub by_language: BTreeMap<Option<String>, u64>,
    pub by_product: BTreeMap<Option<String>, u64>,
    pub by_topic: BTreeMap<Option<String>, u64>,
}

/// Stock au dimanche 24:00 : demandes ouvertes par âge ; en attente du client et reportées à part.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stock {
    pub open_under_3_days: u64,
    pub open_3_to_7_days: u64,
    pub open_over_7_days: u64,
    pub pending: u64,
    pub snoozed: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Delays {
    pub count: u64,
    pub median: Option<Duration>,
    pub p90: Option<Duration>,
    /// Délais inférieurs ou égaux à l'objectif de la priorité de chaque demande.
    pub within_target: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeekFigures {
    pub week: Week,
    pub received: Received,
    pub stock: Stock,
    pub first_response: Delays,
    /// Résolutions par l'équipe seulement.
    pub resolution: Delays,
    /// Résolues par le système : comptées à part, hors délai.
    pub resolved_by_system: u64,
    /// Parmi les résolues par l'équipe, celles qui reviennent dans `limits::REPORT_RETURN_WINDOW` : une fois chacune.
    pub reopened: u64,
}

/// Valeur au rang le plus proche (`p` en pour cent) d'une liste triée ; `None` si elle est vide.
pub fn nearest_rank(sorted: &[Duration], p: usize) -> Option<Duration> {
    let rank = (sorted.len() * p).div_ceil(100);
    sorted.get(rank.saturating_sub(1)).copied()
}

/// Chaque délai avec son objectif.
fn delays(values: Vec<(Duration, Duration)>) -> Delays {
    let within_target = values.iter().filter(|(d, target)| d <= target).count() as u64;
    let mut values: Vec<Duration> = values.into_iter().map(|(d, _)| d).collect();
    values.sort_unstable();
    Delays {
        count: values.len() as u64,
        median: nearest_rank(&values, 50),
        p90: nearest_rank(&values, 90),
        within_target,
    }
}

fn returned_in_window(resolution: &Resolution) -> bool {
    let within = |t: &Timestamp| t.duration_since(resolution.at).is_some_and(|d| d <= limits::REPORT_RETURN_WINDOW);
    resolution.reopened.iter().chain(resolution.follow_up.iter()).any(within)
}

/// Délai depuis l'ouverture ; un fait daté avant l'ouverture (horloges décalées) compte pour zéro.
fn since(opened: Timestamp, at: Timestamp) -> Duration {
    at.duration_since(opened).unwrap_or_default()
}

/// Chiffres de chaque semaine de `period`, dans l'ordre. `opened_before` : demandes ouvertes par semaine pendant les
/// `limits::REPORT_TREND_WEEKS` semaines d'avant la période (tendance). Faits, comptes et stock hors de leur plage sont
/// ignorés.
pub fn weekly(
    period: &Period,
    facts: &[ConversationFacts],
    opened_before: &[WeekCount],
    stock: &[StockCount],
    policy: &SlaPolicy,
) -> Vec<WeekFigures> {
    let len = usize::from(period.weeks);
    let trend = usize::from(limits::REPORT_TREND_WEEKS);
    let trend_first = period.trend_first();
    let mut totals = vec![0_u64; trend + len];
    let mut weeks: Vec<WeekFigures> = period
        .each()
        .map(|week| WeekFigures {
            week,
            received: Received::default(),
            stock: Stock::default(),
            first_response: Delays::default(),
            resolution: Delays::default(),
            resolved_by_system: 0,
            reopened: 0,
        })
        .collect();
    let mut replies = vec![Vec::new(); len];
    let mut solved = vec![Vec::new(); len];
    let week_of = |at: Timestamp| period.week_of(at)?.slot(period.first);
    for f in facts {
        let targets = policy.targets(f.priority);
        if let Some(r) = week_of(f.opened).and_then(|i| weeks.get_mut(i)).map(|w| &mut w.received) {
            r.total += 1;
            r.from_bot += u64::from(f.channel == Channel::Bot || f.via_bot);
            *r.by_channel.entry(f.channel).or_default() += 1;
            *r.by_language.entry(f.language.clone()).or_default() += 1;
            *r.by_product.entry(f.product.clone()).or_default() += 1;
            *r.by_topic.entry(f.topic.clone()).or_default() += 1;
        }
        if let Some(reply) = f.first_reply
            && let Some(list) = week_of(reply).and_then(|i| replies.get_mut(i))
        {
            list.push((since(f.opened, reply), targets.first_response()));
        }
        if let Some(res) = &f.team_resolution
            && let Some(i) = week_of(res.at)
            && let (Some(w), Some(list)) = (weeks.get_mut(i), solved.get_mut(i))
        {
            list.push((since(f.opened, res.at), targets.resolution()));
            w.reopened += u64::from(returned_in_window(res));
        }
        if let Some(w) = f.system_resolution.and_then(week_of).and_then(|i| weeks.get_mut(i)) {
            w.resolved_by_system += 1;
        }
    }
    for s in stock {
        if let Some(w) = s.week.slot(period.first).and_then(|i| weeks.get_mut(i)) {
            let cell = match (s.status, s.age) {
                (StockStatus::Open, AgeBand::UnderThreeDays) => &mut w.stock.open_under_3_days,
                (StockStatus::Open, AgeBand::ThreeToSevenDays) => &mut w.stock.open_3_to_7_days,
                (StockStatus::Open, AgeBand::OverSevenDays) => &mut w.stock.open_over_7_days,
                (StockStatus::Pending, _) => &mut w.stock.pending,
                (StockStatus::Snoozed, _) => &mut w.stock.snoozed,
            };
            *cell += s.count;
        }
    }
    for c in opened_before {
        if let Some(total) = c.week.slot(trend_first).and_then(|i| totals.get_mut(i)) {
            *total += c.count;
        }
    }
    for (total, w) in totals.iter_mut().skip(trend).zip(&weeks) {
        *total = w.received.total;
    }
    for (i, ((w, reply), solve)) in weeks.iter_mut().zip(replies).zip(solved).enumerate() {
        // Les 13 semaines qui précèdent la semaine `i` occupent les rangs `i` à `i + 12` de `totals`.
        let previous = || totals.iter().skip(i).take(trend);
        w.received.previous_weeks_total = previous().sum();
        w.received.previous_week_small = previous().any(|n| *n < limits::REPORT_SMALL_COUNT);
        w.first_response = delays(reply);
        w.resolution = delays(solve);
    }
    weeks
}

/// Une semaine d'un agent (F-REPORT-4), déjà masquée (`report_mask`) : l'écran et l'export ne voient rien d'autre.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AgentWeek {
    /// Demandes dont il a fait la première résolution par un agent. Une part du total de l'équipe, masquée comme telle :
    /// la petite part d'un collègue ne se déduit pas.
    pub resolved: Option<u64>,
    /// Réponses publiques parties.
    pub replies: Option<u64>,
    /// Délais médians des demandes qui lui étaient assignées à ce moment.
    pub first_response: Option<Duration>,
    pub resolution: Option<Duration>,
}

/// Chiffres masqués de chaque agent qui a au moins un fait dans la période : une valeur par semaine, dans l'ordre. Les
/// résolutions sans auteur connu comptent dans les parts de l'équipe, sans être à personne.
pub fn agents(period: &Period, facts: &[AgentFacts], replies: &[AgentReplies]) -> BTreeMap<AgentId, Vec<AgentWeek>> {
    let len = usize::from(period.weeks);
    let slot = |week: Week| week.slot(period.first).filter(|i| *i < len);
    let slot_at = |at: Timestamp| slot(period.week_of(at)?);
    let mut resolved: Vec<BTreeMap<Option<AgentId>, u64>> = vec![BTreeMap::new(); len];
    let mut firsts: BTreeMap<(AgentId, usize), Vec<Duration>> = BTreeMap::new();
    let mut solved = firsts.clone();
    let mut sent: BTreeMap<(AgentId, usize), u64> = BTreeMap::new();
    for f in facts {
        if let Some(AssignedAt { at, agent: Some(agent) }) = f.first_reply
            && let Some(i) = slot_at(at)
        {
            firsts.entry((agent, i)).or_default().push(since(f.opened, at));
        }
        if let Some((AssignedAt { at, agent }, by)) = f.resolution
            && let Some(i) = slot_at(at)
        {
            if let Some(week) = resolved.get_mut(i) {
                *week.entry(by).or_default() += 1;
            }
            if let Some(agent) = agent {
                solved.entry((agent, i)).or_default().push(since(f.opened, at));
            }
        }
    }
    for r in replies {
        if let Some(i) = slot(r.week) {
            *sent.entry((r.agent, i)).or_default() += r.count;
        }
    }
    let known = resolved.iter().flat_map(|week| week.keys().flatten().copied());
    let known = known.chain(firsts.keys().chain(solved.keys()).chain(sent.keys()).map(|(agent, _)| *agent));
    let mut figures: BTreeMap<AgentId, Vec<AgentWeek>> =
        known.map(|agent| (agent, vec![AgentWeek::default(); len])).collect();
    let resolved: Vec<_> = resolved.iter().map(report_mask::parts).collect();
    let median = |delays: &mut BTreeMap<_, Vec<Duration>>, key| {
        let mut values = delays.remove(&key).unwrap_or_default();
        values.sort_unstable();
        nearest_rank(&values, 50).filter(|_| report_mask::count(values.len() as u64).is_some())
    };
    for (agent, weeks) in &mut figures {
        for (i, (week, resolved)) in weeks.iter_mut().zip(&resolved).enumerate() {
            week.resolved = resolved.get(&Some(*agent)).copied();
            week.replies = sent.get(&(*agent, i)).copied().and_then(report_mask::count);
            week.first_response = median(&mut firsts, (*agent, i));
            week.resolution = median(&mut solved, (*agent, i));
        }
    }
    figures
}
