//! Chiffres de l'équipe, priorité 1 (P2-T6a, SPEC F-REPORT-1, F-REPORT-5) : calcul pur, semaine par semaine, sur des
//! faits déjà lus par `store::report` (rôle `app_ro`). Aucun texte, aucune donnée de contact, aucun identifiant.
//!
//! Une semaine va du lundi 0 h UTC au lundi suivant 0 h (exclu). Chaque chiffre tombe dans la semaine de son fait :
//! l'ouverture pour le volume, la première réponse publique envoyée pour le délai de première réponse, la première
//! résolution par un agent pour le délai de résolution et les réouvertures, la première résolution par le système pour
//! le compte à part. Les réouvertures d'une semaine bougent encore pendant les 7 jours qui la suivent. Délais en durées écoulées depuis l'ouverture ; médiane et
//! p90 au rang le plus proche (une valeur réellement observée, sans interpolation).

use std::collections::BTreeMap;
use std::time::Duration;

use crate::{Timestamp, limits};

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
}

/// Semaine UTC entière, comptée depuis le lundi 5 janvier 1970.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Week(i64);

impl Week {
    pub fn containing(at: Timestamp) -> Week {
        Week((at.as_unix_micros() - FIRST_MONDAY_MICROS).div_euclid(WEEK_MICROS))
    }

    /// Lundi 0 h UTC, en microsecondes depuis l'epoch (négatif pour la semaine du 1ᵉʳ janvier 1970).
    pub fn start_micros(&self) -> i64 {
        self.0 * WEEK_MICROS + FIRST_MONDAY_MICROS
    }

    /// Lundi suivant 0 h UTC (exclu).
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

/// Semaines entières qui finissent avant la semaine en cours : jamais le jour en cours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Period {
    first: Week,
    weeks: u8,
}

impl Period {
    /// Les `weeks` dernières semaines entières avant celle de `now` (de 1 à `limits::REPORT_WEEKS_MAX`).
    pub fn ending_before(now: Timestamp, weeks: u8) -> Result<Period, ReportError> {
        if !(1..=limits::REPORT_WEEKS_MAX).contains(&weeks) {
            return Err(ReportError::Weeks);
        }
        Ok(Period { first: Week::containing(now).plus(-i64::from(weeks)), weeks })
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

    pub fn start_micros(&self) -> i64 {
        self.first.start_micros()
    }

    pub fn end_micros(&self) -> i64 {
        self.last().end_micros()
    }

    /// Début des semaines lues pour la tendance : `limits::REPORT_TREND_WEEKS` avant la première.
    pub fn trend_start_micros(&self) -> i64 {
        self.first.plus(-i64::from(limits::REPORT_TREND_WEEKS)).start_micros()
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

/// Demandes dans ce statut et cette tranche d'âge à la fin de `week` (dimanche 24:00 UTC).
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

/// Objectifs de F-SLA-1, donnés par l'appelant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Targets {
    pub first_response: Duration,
    pub resolution: Duration,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Received {
    pub total: u64,
    /// Total des `limits::REPORT_TREND_WEEKS` semaines précédentes : la tendance est `total` moins cette somme divisée
    /// par 13 (gardée entière ici, pour un chiffre exact).
    pub previous_weeks_total: u64,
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
    /// Délais inférieurs ou égaux à l'objectif.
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

fn delays(mut values: Vec<Duration>, target: Duration) -> Delays {
    values.sort_unstable();
    Delays {
        count: values.len() as u64,
        median: nearest_rank(&values, 50),
        p90: nearest_rank(&values, 90),
        within_target: values.iter().filter(|d| **d <= target).count() as u64,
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
    targets: &Targets,
) -> Vec<WeekFigures> {
    let len = usize::from(period.weeks);
    let trend = usize::from(limits::REPORT_TREND_WEEKS);
    let trend_first = period.first.plus(-i64::from(limits::REPORT_TREND_WEEKS));
    let mut totals = vec![0_u64; trend + len];
    let mut weeks: Vec<WeekFigures> = (0..period.weeks)
        .map(|i| WeekFigures {
            week: period.first.plus(i64::from(i)),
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
    let week_of = |at: Timestamp| Week::containing(at).slot(period.first);
    for f in facts {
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
            list.push(since(f.opened, reply));
        }
        if let Some(res) = &f.team_resolution
            && let Some(i) = week_of(res.at)
            && let (Some(w), Some(list)) = (weeks.get_mut(i), solved.get_mut(i))
        {
            list.push(since(f.opened, res.at));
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
        w.received.previous_weeks_total = totals.iter().skip(i).take(trend).sum();
        w.first_response = delays(reply, targets.first_response);
        w.resolution = delays(solve, targets.resolution);
    }
    weeks
}
