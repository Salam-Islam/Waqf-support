//! Petits nombres masqués (P2-T6b, SPEC F-REPORT-5, AC-REPORT-3) : ce que l'écran et l'export CSV ont le droit de
//! montrer, calculé une seule fois ici. `None`, ou une valeur absente d'une répartition, veut dire « masqué ».
//!
//! Un nombre masqué ne doit pas se retrouver par soustraction :
//! - dans une répartition ([`parts`]), un petit nombre fait aussi masquer la plus petite des parts montrées quand le
//!   total et les autres parts le donneraient ;
//! - un pourcentage dont une des deux parts est petite n'est qu'une borne ([`Share`]) ;
//! - la tendance ne se calcule qu'à partir de semaines toutes montrées ;
//! - chaque semaine est masquée d'après elle seule : la période choisie (4 ou 13 semaines) n'y change rien.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::limits::{REPORT_PERCENT_MIN, REPORT_SMALL_COUNT, REPORT_TREND_WEEKS};
use crate::report::{Channel, Delays, Received, Week, WeekFigures};

/// Un nombre seul : `None` sous `REPORT_SMALL_COUNT` (« moins de 5 », zéro compris).
pub fn count(n: u64) -> Option<u64> {
    (n >= REPORT_SMALL_COUNT).then_some(n)
}

/// Parts montrées d'un total lui-même montré. Une part masquée vaut moins de `REPORT_SMALL_COUNT`, ou bien elle est
/// la plus petite des autres, masquée avec elle (toutes, à égalité) : deux parts masquées pourraient alors échanger leurs
/// valeurs sans rien changer à l'affichage.
pub fn parts<K: Ord + Clone>(cells: &BTreeMap<K, u64>) -> BTreeMap<K, u64> {
    let (mut shown, mut hidden, mut rest) = (BTreeMap::new(), 0, 0);
    for (key, n) in cells {
        if *n >= REPORT_SMALL_COUNT {
            shown.insert(key.clone(), *n);
        } else {
            hidden += 1;
            rest += *n;
        }
    }
    // Reste petit : le total le donnerait. Reste au plus haut : chaque part masquée vaudrait 4.
    if rest > 0 && (rest < REPORT_SMALL_COUNT || rest == hidden * (REPORT_SMALL_COUNT - 1)) {
        let least = shown.values().min().copied();
        shown.retain(|_, n| Some(*n) != least);
    }
    shown
}

/// Part d'un total, en pour cent. Quand la part ou son complément est petit, seulement une borne tirée du total : elle ne
/// dit rien de plus que « moins de 5 ».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Share {
    Exact(u64),
    AtLeast(u64),
    AtMost(u64),
}

/// `None` sous `REPORT_PERCENT_MIN` demandes.
pub fn share(part: u64, total: u64) -> Option<Share> {
    if total < REPORT_PERCENT_MIN {
        return None;
    }
    let small = (100 * (REPORT_SMALL_COUNT - 1)).div_ceil(total);
    Some(if part < REPORT_SMALL_COUNT {
        Share::AtMost(small)
    } else if total.saturating_sub(part) < REPORT_SMALL_COUNT {
        Share::AtLeast(100 - small)
    } else {
        Share::Exact(((100 * part + total / 2) / total).clamp(1, 99))
    })
}

/// Médiane et p90 masqués avec le nombre de délais : sous 5, ils seraient presque le délai d'une seule demande.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShownDelays {
    pub count: Option<u64>,
    pub median: Option<Duration>,
    pub p90: Option<Duration>,
    pub within_target: Option<Share>,
}

fn delays(d: &Delays) -> ShownDelays {
    let count = count(d.count);
    ShownDelays {
        count,
        median: d.median.filter(|_| count.is_some()),
        p90: d.p90.filter(|_| count.is_some()),
        within_target: share(d.within_target, d.count),
    }
}

/// Écart à la moyenne des semaines précédentes, arrondi à l'entier. `None` si cette semaine ou l'une d'elles est masquée.
fn trend(r: &Received) -> Option<i64> {
    let total = i64::try_from(count(r.total).filter(|_| !r.previous_week_small)?).ok()?;
    let weeks = i64::from(REPORT_TREND_WEEKS);
    let gap = total * weeks - i64::try_from(r.previous_weeks_total).ok()?;
    Some((2 * gap + weeks).div_euclid(2 * weeks))
}

/// Une semaine telle qu'on peut la montrer. Le nombre de demandes venues du bot n'y est pas : à côté du canal « bot », il
/// donnerait par soustraction un nombre que rien ne protège (il viendra avec les issues du bot, P5-T8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownWeek {
    pub week: Week,
    pub received: Option<u64>,
    pub trend: Option<i64>,
    pub by_channel: BTreeMap<Channel, u64>,
    pub by_language: BTreeMap<Option<String>, u64>,
    pub by_product: BTreeMap<Option<String>, u64>,
    pub by_topic: BTreeMap<Option<String>, u64>,
    pub open_under_3_days: Option<u64>,
    pub open_3_to_7_days: Option<u64>,
    pub open_over_7_days: Option<u64>,
    pub pending: Option<u64>,
    pub snoozed: Option<u64>,
    pub first_response: ShownDelays,
    pub resolution: ShownDelays,
    pub resolved_by_system: Option<u64>,
    pub reopened: Option<Share>,
}

pub fn shown(w: &WeekFigures) -> ShownWeek {
    ShownWeek {
        week: w.week,
        received: count(w.received.total),
        trend: trend(&w.received),
        by_channel: parts(&w.received.by_channel),
        by_language: parts(&w.received.by_language),
        by_product: parts(&w.received.by_product),
        by_topic: parts(&w.received.by_topic),
        open_under_3_days: count(w.stock.open_under_3_days),
        open_3_to_7_days: count(w.stock.open_3_to_7_days),
        open_over_7_days: count(w.stock.open_over_7_days),
        pending: count(w.stock.pending),
        snoozed: count(w.stock.snoozed),
        first_response: delays(&w.first_response),
        resolution: delays(&w.resolution),
        resolved_by_system: count(w.resolved_by_system),
        reopened: share(w.reopened, w.resolution.count),
    }
}
