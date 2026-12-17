//! Table d'écrans du graphe (P5-T1e4b, BOT §9 et §16) : pour chaque parcours à déclencheur ou par défaut, son premier
//! écran et chaque écran atteignable avec ses boutons et l'écran où chacun mène, calculés par le moteur de [`walk`].
//! Le bouton public suit la table sans règle propre ; les textes s'y ajoutent avec la version (P5-T3, P5-T4a).

use std::collections::BTreeSet;

use super::walk::{Arrival, Screen, Tap, start, step};
use super::{FlowId, FlowKind, Graph};
use crate::limits;

/// Un écran et chaque bouton montré, avec l'arrivée.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub screen: Screen,
    pub taps: Vec<(Tap, Arrival)>,
}

/// Table d'un parcours : premier écran, puis une ligne par écran atteignable, dans l'ordre de découverte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub root: FlowId,
    pub first: Arrival,
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TableError {
    /// Plus de `BOT_TABLE_ROWS_MAX` lignes (sous-parcours appelés depuis beaucoup de blocs) : garde-fou du calcul, la
    /// taille en octets de la table de chaque langue (256 Kio, BOT §5) reste vérifiée à la mise en ligne (P5-T3b).
    #[error("table d'écrans trop grande")]
    TooLarge,
}

/// Tous les boutons possibles, dans l'ordre d'affichage : ceux du bloc, puis les boutons fixes.
fn taps() -> impl Iterator<Item = Tap> {
    (0..limits::BOT_BUTTONS_MAX).map(Tap::Choice).chain([
        Tap::Received,
        Tap::Skipped,
        Tap::DontKnow,
        Tap::WriteTeam,
        Tap::Solved,
        Tap::Restart,
    ])
}

/// Compile la table de chaque parcours, dans l'ordre de priorité. Bornée : au plus `BOT_TABLE_ROWS_MAX` lignes en tout.
pub fn compile(graph: &Graph) -> Result<Vec<Entry>, TableError> {
    compile_within(graph, limits::BOT_TABLE_ROWS_MAX)
}

/// Comme [`compile`], avec au plus `max` lignes en tout (montre la borne exacte dans les tests).
pub fn compile_within(graph: &Graph, max: usize) -> Result<Vec<Entry>, TableError> {
    let mut entries = Vec::new();
    let mut total = 0_usize;
    for flow in graph.flows().iter().filter(|f| !matches!(f.kind, FlowKind::Sub { .. })) {
        let Some(first) = start(graph, flow.id) else { continue };
        let mut seen = BTreeSet::from([first.screen]);
        let mut todo = vec![first.screen];
        let mut rows = Vec::new();
        // Parcours en largeur : chaque écran n'entre qu'une fois, la boucle s'arrête à la borne.
        let mut at = 0;
        while let Some(screen) = todo.get(at).copied() {
            at += 1;
            total += 1;
            if total > max {
                return Err(TableError::TooLarge);
            }
            let row: Vec<(Tap, Arrival)> =
                taps().filter_map(|t| step(graph, flow.id, screen, t).map(|a| (t, a))).collect();
            for (_, arrival) in &row {
                if seen.insert(arrival.screen) {
                    todo.push(arrival.screen);
                }
            }
            rows.push(Row { screen, taps: row });
        }
        entries.push(Entry { root: flow.id, first, rows });
    }
    Ok(entries)
}
