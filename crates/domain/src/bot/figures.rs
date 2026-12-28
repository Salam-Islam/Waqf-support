//! Ce que les compteurs du bot laissent voir (P5-T8b, F-BOT-10, BOT §11) : combien de visites chaque écran a reçues, et comment elles
//! l'ont quitté. Petits nombres masqués comme les chiffres de l'équipe ([`report_mask`]). Pur.

use std::collections::{BTreeMap, BTreeSet};

use super::count::Event;
use super::graph::walk::{self, Arrival, Screen, start};
use super::graph::{BlockId, FlowId, Graph};
use crate::report_mask::{self, Share};
use crate::{Timestamp, limits};

/// Un compteur, additionné sur la période. `capped` : il s'est arrêté à son plafond au moins un jour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Count {
    pub block: BlockId,
    pub event: Event,
    pub count: u64,
    pub capped: bool,
}

/// Comment une visite quitte un écran : une seule issue par écran vu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Exit {
    /// Vers un autre écran du bot.
    Next,
    /// « C'est réglé », ou une réponse rangée dans une liste.
    Done,
    /// Vers le formulaire.
    Team,
    /// Partie sans rien toucher, ou revenue en arrière.
    Left,
}

/// Les nombres d'un bloc, pas encore masqués : ne se montrent que par [`Totals::shown`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Totals {
    seen: u64,
    next: u64,
    done: u64,
    team: u64,
    pub doubtful: bool,
}

/// Les mêmes, tels qu'on peut les montrer. `None` : moins de 5, ou masqué avec un voisin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Figures {
    pub seen: Option<u64>,
    /// Les issues que cet écran offre, et elles seules.
    pub exits: BTreeMap<Exit, Option<u64>>,
    /// Part des visites parties sans suite.
    pub left: Option<Share>,
    /// Demandes créées depuis ce bloc.
    pub requests: Option<u64>,
    /// Un compteur s'est arrêté à son plafond.
    pub doubtful: bool,
}

impl Totals {
    pub fn of(block: BlockId, counts: &[Count]) -> Self {
        let mut totals = Self::default();
        for count in counts.iter().filter(|count| count.block == block) {
            let total = match count.event {
                Event::Shown => &mut totals.seen,
                Event::Next => &mut totals.next,
                Event::Solved | Event::Listed => &mut totals.done,
                Event::Team => &mut totals.team,
            };
            *total = total.saturating_add(count.count);
            totals.doubtful |= count.capped;
        }
        totals
    }

    fn left(&self) -> u64 {
        self.seen.saturating_sub(self.next).saturating_sub(self.done).saturating_sub(self.team)
    }

    /// `possible` : ce que cet écran peut compter ; `requests` : demandes créées depuis lui.
    pub fn shown(&self, possible: &[Event], requests: u64) -> Figures {
        let seen = report_mask::count(self.seen);
        let offered = |events: &[Event]| events.iter().any(|event| possible.contains(event));
        let exits = [
            (Exit::Next, self.next, offered(&[Event::Next])),
            (Exit::Done, self.done, offered(&[Event::Solved, Event::Listed])),
            (Exit::Team, self.team, offered(&[Event::Team])),
            (Exit::Left, self.left(), true),
        ];
        let exits: BTreeMap<Exit, u64> =
            exits.into_iter().filter(|(.., offered)| *offered).map(|(exit, n, _)| (exit, n)).collect();
        let parts = if seen.is_some() { report_mask::parts(&exits) } else { BTreeMap::new() };
        Figures {
            seen,
            // La part suit le nombre : l'une dirait l'autre.
            left: parts.get(&Exit::Left).and_then(|left| report_mask::share(*left, self.seen)),
            exits: exits.into_keys().map(|exit| (exit, parts.get(&exit).copied())).collect(),
            requests: report_mask::count(requests),
            doubtful: self.doubtful,
        }
    }
}

/// Les compteurs d'une semaine. `begun` : visites du premier écran d'un parcours ([`entries`]), celui de leur version.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Week {
    pub begun: u64,
    pub counts: Vec<Count>,
}

/// L'écran où commence une visite de chaque parcours à déclencheur ou par défaut : son premier, même dans un sous-parcours.
pub fn entries(graph: &Graph) -> BTreeMap<FlowId, BlockId> {
    let first = |arrival: Arrival| match arrival.screen {
        Screen::Block(at) | Screen::Team(walk::Origin::Block(at)) => Some(at.block),
        Screen::Solved(_) | Screen::Team(_) => None,
    };
    graph.flows().iter().filter_map(|flow| Some((flow.id, start(graph, flow.id).and_then(first)?))).collect()
}

/// Les visites commencées dans un parcours, pas encore masquées : ne se montrent que par [`begun`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Begun {
    pub count: u64,
    pub capped: bool,
}

/// Les visites de chaque parcours, avec `true` si elles sont douteuses. `None` : moins de 5, ou masqué avec un voisin : cette liste et le
/// total du bot ne le donnent pas (les écrans, comptés un par un, peuvent le laisser deviner : BOT §11).
pub fn begun(flows: &BTreeMap<FlowId, Begun>) -> BTreeMap<FlowId, (Option<u64>, bool)> {
    let parts = report_mask::parts(&flows.iter().map(|(flow, begun)| (*flow, begun.count)).collect());
    flows.iter().map(|(flow, begun)| (*flow, (parts.get(flow).copied(), begun.capped))).collect()
}

/// Comment finissent les visites, une semaine ou toute la période : commencées, terminées, vers le formulaire, parties sans suite.
/// `None` : moins de 5, ou masqué avec un voisin.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Ends {
    pub seen: Option<u64>,
    pub done: Option<u64>,
    pub team: Option<u64>,
    pub left: Option<u64>,
    /// Un compteur s'est arrêté à son plafond.
    pub doubtful: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Visits {
    pub weeks: Vec<Ends>,
    pub total: Ends,
    /// Une visite peut se terminer dans le bot ; sinon `done` est toujours `None`.
    pub ending: bool,
}

/// Les visites du bot, semaine par semaine ; celle qui n'est ni terminée ni passée au formulaire est partie. `ending` : un écran offre de
/// terminer. Chaque ligne et chaque colonne s'additionne : ce qui y est masqué ne se retrouve pas par ce qui reste.
pub fn visits(weeks: &[Week], ending: bool) -> Visits {
    let ends = |week: &Week| {
        let sum = |events: &[Event]| {
            let counted = week.counts.iter().filter(|count| events.contains(&count.event));
            counted.fold(0_u64, |sum, count| sum.saturating_add(count.count))
        };
        let (done, team) = (sum(&[Event::Solved, Event::Listed]), sum(&[Event::Team]));
        [week.begun, done, team, week.begun.saturating_sub(done).saturating_sub(team)]
    };
    let mut rows: Vec<[u64; 4]> = weeks.iter().map(ends).collect();
    let total = rows.iter().fold([0_u64; 4], |[a, b, c, d], [e, f, g, h]| {
        [a.saturating_add(*e), b.saturating_add(*f), c.saturating_add(*g), d.saturating_add(*h)]
    });
    rows.push(total);
    // Une version passée a pu l'offrir. Sans objet, la colonne ne cache rien : elle donnerait ses voisines.
    let [_, done, ..] = total;
    let ending = ending || done > 0;
    let columns: &[usize] = if ending { &[0, 1, 2, 3] } else { &[0, 2, 3] };
    let mut hidden: BTreeMap<(usize, usize), u64> = BTreeMap::new();
    let mut shown: BTreeMap<(usize, usize), u64> = BTreeMap::new();
    for (row, cells) in rows.iter().enumerate() {
        for (column, n) in cells.iter().enumerate().filter(|(column, _)| columns.contains(column)) {
            let cells = if report_mask::count(*n).is_some() { &mut shown } else { &mut hidden };
            cells.insert((row, column), *n);
        }
    }
    let lines: Vec<Vec<(usize, usize)>> = (0..rows.len())
        .map(|row| columns.iter().map(|column| (row, *column)).collect())
        .chain(columns.iter().map(|column| (0..rows.len()).map(|row| (row, *column)).collect()))
        .collect();
    // Trop peu caché : une case seule, ou des cases qui ne font qu'un petit nombre ensemble. Chaque tour en cache une de plus.
    while let Some((at, n)) = lines.iter().find_map(|line: &Vec<(usize, usize)>| {
        let held: Vec<u64> = line.iter().filter_map(|at| hidden.get(at).copied()).collect();
        let sum = held.iter().fold(0_u64, |sum, n| sum.saturating_add(*n));
        let told = sum > 0 && (held.iter().filter(|n| **n > 0).count() == 1 || report_mask::count(sum).is_none());
        let least = line.iter().filter_map(|at| shown.get(at).map(|n| (*n, *at))).min();
        least.filter(|_| told).map(|(n, at)| (at, n))
    }) {
        shown.remove(&at);
        hidden.insert(at, n);
    }
    let doubtful = |week: &Week| week.counts.iter().any(|count| count.capped);
    let read = |row: usize, doubtful: bool| {
        let cell = |column| shown.get(&(row, column)).copied();
        Ends { seen: cell(0), done: cell(1), team: cell(2), left: cell(3), doubtful }
    };
    Visits {
        weeks: weeks.iter().enumerate().map(|(row, week)| read(row, doubtful(week))).collect(),
        total: read(weeks.len(), weeks.iter().any(doubtful)),
        ending,
    }
}

/// Pourquoi un bloc est à regarder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// On le quitte souvent sans répondre.
    Left,
    /// Cette réponse ne suffit souvent pas : on écrit à l'équipe.
    Team,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Watched {
    pub block: BlockId,
    pub why: Why,
    /// `None` : masqué dans le tableau, donc ici aussi.
    pub count: Option<u64>,
}

/// Les `BOT_WATCH_MAX` blocs qui perdent le plus de visites, le plus grand nombre d'abord ; ni ceux dont le chiffre est douteux ou petit,
/// ni ceux qui en perdent moins de `BOT_WATCH_PERCENT_MIN` %. Partir après une réponse n'est pas une perte : elle a pu suffire.
pub fn to_watch(screens: &[(BlockId, Totals, &[Event])]) -> Vec<Watched> {
    let watched = |(block, totals, possible): &(BlockId, Totals, &[Event])| {
        let (why, exit, lost) = if possible.contains(&Event::Solved) {
            (Why::Team, Exit::Team, totals.team)
        } else {
            (Why::Left, Exit::Left, totals.left())
        };
        let enough = totals.seen >= limits::REPORT_PERCENT_MIN && report_mask::count(lost).is_some();
        let often = lost.saturating_mul(100) >= totals.seen.saturating_mul(limits::BOT_WATCH_PERCENT_MIN);
        let count = totals.shown(possible, 0).exits.get(&exit).copied().flatten();
        (enough && often && !totals.doubtful).then_some((lost, Watched { block: *block, why, count }))
    };
    let mut found: Vec<(u64, Watched)> = screens.iter().filter_map(watched).collect();
    found.sort_by_key(|(lost, watched)| (std::cmp::Reverse(*lost), watched.block));
    found.truncate(limits::BOT_WATCH_MAX);
    found.into_iter().map(|(_, watched)| watched).collect()
}

/// D'où vient une version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    First,
    /// Les changements en attente.
    Publish,
    /// Une correction ou un retrait, à partir de la version en ligne.
    Fix,
    /// Le contenu d'une version passée.
    Rollback,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub number: i64,
    pub origin: Origin,
    /// Empreinte de son contenu.
    pub content: [u8; 32],
    pub at: Timestamp,
}

/// Les versions dont les blocs portent les mêmes numéros que la dernière : leurs compteurs s'additionnent. Un import numérote les
/// blocs à sa façon, et la mise en ligne suivante en hérite. `releases` : dans l'ordre des numéros.
pub fn same_numbering(releases: &[Release], imports: &[Timestamp]) -> BTreeSet<i64> {
    // La numérotation de chaque version, nommée par la première qui la porte.
    let mut known: Vec<(&Release, i64)> = Vec::new();
    // La dernière version faite des changements en attente.
    let mut prepared: Option<(Timestamp, i64)> = None;
    for release in releases {
        let same = known.iter().find(|(old, _)| old.content == release.content).map(|(_, numbering)| *numbering);
        let before = known.last().map(|(_, numbering)| *numbering);
        let numbering = match release.origin {
            Origin::Fix | Origin::Rollback => same.or(before),
            Origin::First | Origin::Publish => {
                let kept = prepared.filter(|(at, _)| !imports.iter().any(|i| i > at && *i <= release.at));
                same.or(kept.map(|(_, numbering)| numbering))
            }
        };
        let numbering = numbering.unwrap_or(release.number);
        if matches!(release.origin, Origin::First | Origin::Publish) {
            prepared = Some((release.at, numbering));
        }
        known.push((release, numbering));
    }
    let last = known.last().map(|(_, numbering)| *numbering);
    known.into_iter().filter(|(_, numbering)| Some(*numbering) == last).map(|(release, _)| release.number).collect()
}

/// Les versions dont les blocs portent les numéros des changements en attente : aucune, si un import les a renumérotés depuis.
pub fn numbered_as_draft(releases: &[Release], imports: &[Timestamp], now: Timestamp) -> BTreeSet<i64> {
    // Les mettre en ligne maintenant, avec un contenu encore jamais vu.
    let draft = Release { number: i64::MAX, origin: Origin::Publish, content: [0; 32], at: now };
    let releases: Vec<Release> = releases.iter().cloned().chain([draft]).collect();
    let mut same = same_numbering(&releases, imports);
    same.remove(&i64::MAX);
    same
}
