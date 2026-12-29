//! Chiffres de priorité 2 (P2-T6c, SPEC F-REPORT-3) : calcul pur. Aucun texte ni donnée de contact. Chiffres bruts :
//! rien ne se montre sans passer par `report_mask`.

use std::collections::BTreeMap;

use crate::report::Period;
use crate::report_mask;
use crate::{Timestamp, limits};

/// Une demande résolue par l'équipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exchange {
    /// Code du thème ; `None` : sans thème.
    pub topic: Option<String>,
    /// Réponses publiques parties avant la résolution.
    pub replies: u64,
    /// L'une d'elles vient de la bibliothèque de réponses.
    pub from_library: bool,
}

/// Par thème : le nombre de demandes (pour masquer sous `REPORT_SMALL_COUNT`) et la médiane (rang le plus proche) des
/// réponses par demande.
pub fn median_replies(resolved: &[Exchange]) -> BTreeMap<Option<String>, (u64, u64)> {
    let mut by_topic: BTreeMap<Option<String>, Vec<u64>> = BTreeMap::new();
    for e in resolved {
        by_topic.entry(e.topic.clone()).or_default().push(e.replies);
    }
    by_topic
        .into_iter()
        .filter_map(|(topic, mut replies)| {
            replies.sort_unstable();
            let rank = replies.len().div_ceil(2);
            replies.get(rank.saturating_sub(1)).map(|median| (topic, (replies.len() as u64, *median)))
        })
        .collect()
}

/// Sujets à proposer au bot (F-REPORT-3.3), par code : au moins `limits::REPORT_PERCENT_MIN` demandes résolues, dont
/// la majorité stricte en une seule réponse tirée de la bibliothèque. La décision reste humaine.
pub fn automation_candidates(resolved: &[Exchange]) -> Vec<String> {
    let mut by_topic: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
    for e in resolved {
        if let Some(topic) = &e.topic {
            let (total, single) = by_topic.entry(topic).or_default();
            *total += 1;
            *single += u64::from(e.replies == 1 && e.from_library);
        }
    }
    by_topic
        .into_iter()
        .filter(|(_, (total, single))| *total >= limits::REPORT_PERCENT_MIN && single * 2 > *total)
        .map(|(topic, _)| topic.to_owned())
        .collect()
}

/// Case de la charge : jour (0 = lundi) et tranche de 4 heures (0 à 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Slot {
    pub day: u8,
    pub band: u8,
}

/// Case d'un instant, à `offset_secs` d'UTC (le décalage du fuseau de l'association à cet instant, donné par l'appelant).
pub fn slot(at: Timestamp, offset_secs: i32) -> Slot {
    let local = at.as_unix_micros().div_euclid(1_000_000) + i64::from(offset_secs);
    // Le 1ᵉʳ janvier 1970 est un jeudi (rang 3 depuis le lundi).
    let day = (local.div_euclid(86_400) + 3).rem_euclid(7);
    let band = local.rem_euclid(86_400) / (4 * 3600);
    Slot { day: u8::try_from(day).unwrap_or_default(), band: u8::try_from(band).unwrap_or_default() }
}

/// Une semaine, déjà masquée : ce que montrent l'écran et l'export.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImproveWeek {
    /// Médiane des réponses par demande résolue, par thème ; `None` : moins de `limits::REPORT_SMALL_COUNT` demandes.
    pub medians: BTreeMap<Option<String>, Option<u64>>,
    /// Demandes reçues par case ; une case absente vaut « moins de 5 ou masqué » (`report_mask::parts`).
    pub load: BTreeMap<Slot, u64>,
}

/// Les semaines de `period`, dans l'ordre. `resolved` : chaque demande et l'instant de sa résolution ; `opened` :
/// l'arrivée de chaque demande, et le décalage du fuseau à cet instant. Ce qui tombe hors de la période est ignoré.
pub fn weekly(period: &Period, resolved: &[(Timestamp, Exchange)], opened: &[(Timestamp, i32)]) -> Vec<ImproveWeek> {
    period
        .each()
        .map(|week| {
            let during = |at: Timestamp| period.week_of(at) == Some(week);
            let exchanges: Vec<Exchange> =
                resolved.iter().filter(|(at, _)| during(*at)).map(|(_, e)| e.clone()).collect();
            let medians = median_replies(&exchanges)
                .into_iter()
                .map(|(topic, (n, median))| (topic, report_mask::count(n).map(|_| median)))
                .collect();
            let mut load: BTreeMap<Slot, u64> = BTreeMap::new();
            for (at, offset) in opened.iter().filter(|(at, _)| during(*at)) {
                *load.entry(slot(*at, *offset)).or_default() += 1;
            }
            ImproveWeek { medians, load: report_mask::parts(&load) }
        })
        .collect()
}
