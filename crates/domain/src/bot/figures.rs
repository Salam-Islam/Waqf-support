//! Ce que les compteurs du bot laissent voir (P5-T8b, F-BOT-10, BOT §11) : combien de visites chaque écran a reçues, et comment elles
//! l'ont quitté. Petits nombres masqués comme les chiffres de l'équipe ([`report_mask`]). Pur.

use std::collections::{BTreeMap, BTreeSet};

use super::count::Event;
use super::graph::BlockId;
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

/// Comment finissent les visites, une semaine ou toute la période : commencées, terminées, vers le formulaire, parties sans suite.
/// `None` : moins de 5, ou masqué avec un voisin.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Ends {
    pub seen: Option<u64>,
    pub done: Option<u64>,
    pub team: Option<u64>,
    pub left: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Visits {
    pub weeks: Vec<Ends>,
    pub total: Ends,
    pub doubtful: bool,
}

/// Les visites du bot, semaine par semaine. Une visite commence au premier écran d'un parcours (`entries`) ; celle qui n'est ni terminée
/// ni passée au formulaire est partie. Chaque ligne et chaque colonne s'additionne : aucune ne garde une seule case masquée, que les
/// autres donneraient.
pub fn visits(entries: &[BlockId], weeks: &[Vec<Count>]) -> Visits {
    let ends = |counts: &Vec<Count>| {
        let sum = |wanted: &dyn Fn(&Count) -> bool| {
            counts.iter().filter(|count| wanted(count)).fold(0_u64, |sum, count| sum.saturating_add(count.count))
        };
        let seen = sum(&|count| count.event == Event::Shown && entries.contains(&count.block));
        let done = sum(&|count| matches!(count.event, Event::Solved | Event::Listed));
        let team = sum(&|count| count.event == Event::Team);
        [seen, done, team, seen.saturating_sub(done).saturating_sub(team)]
    };
    let mut rows: Vec<[u64; 4]> = weeks.iter().map(ends).collect();
    let total = rows.iter().fold([0_u64; 4], |[a, b, c, d], [e, f, g, h]| {
        [a.saturating_add(*e), b.saturating_add(*f), c.saturating_add(*g), d.saturating_add(*h)]
    });
    rows.push(total);
    let cells: BTreeMap<(usize, usize), u64> = rows
        .iter()
        .enumerate()
        .flat_map(|(row, cells)| cells.iter().enumerate().map(move |(column, n)| ((row, column), *n)))
        .collect();
    let mut shown: BTreeMap<(usize, usize), u64> =
        cells.iter().filter(|(_, n)| report_mask::count(**n).is_some()).map(|(at, n)| (*at, *n)).collect();
    let lines: Vec<Vec<(usize, usize)>> = (0..rows.len())
        .map(|row| (0..4).map(|column| (row, column)).collect())
        .chain((0..4).map(|column| (0..rows.len()).map(|row| (row, column)).collect()))
        .collect();
    // Chaque tour masque une case : il y en a un nombre fini.
    while let Some(least) = lines.iter().find_map(|line: &Vec<(usize, usize)>| {
        let mut hidden = line.iter().filter(|at| !shown.contains_key(at));
        let alone = hidden.next().filter(|_| hidden.next().is_none())?;
        let small = cells.get(alone).is_some_and(|n| *n > 0);
        let kept = line.iter().filter_map(|at| shown.get(at).map(|n| (*n, *at)));
        kept.min().filter(|_| small).map(|(_, at)| at)
    }) {
        shown.remove(&least);
    }
    let read = |row: usize| {
        let cell = |column| shown.get(&(row, column)).copied();
        Ends { seen: cell(0), done: cell(1), team: cell(2), left: cell(3) }
    };
    Visits {
        weeks: (0..weeks.len()).map(read).collect(),
        total: read(weeks.len()),
        doubtful: weeks.iter().flatten().any(|count| count.capped),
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
