//! Tracés des chiffres du bot (P5-T8b2) : courbes par semaine, barre des issues, schéma du chemin des visiteurs. Des coordonnées seulement,
//! écrites en attributs SVG : ni script, ni `style=` (la CSP le refuse). Pur.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use domain::bot::graph::{Block, BlockId, BlockKind, Flow};
use domain::limits;

/// Graduations d'un graphique, au-dessus de zéro.
const TICKS: u64 = 4;
/// Une carte du schéma, l'écart entre deux colonnes, la hauteur d'un rang, et le ruban le plus large.
pub(crate) const CARD: (usize, usize) = (224, 92);
const GAP: usize = 88;
const ROW: usize = 108;
const RIBBON: u64 = 56;

/// Pas des graduations : 1, 2 ou 5 suivi de zéros, le plus petit qui contient `max`.
pub(crate) fn step(max: u64) -> u64 {
    let mut unit = 1_u64;
    loop {
        for step in [1, 2, 5].map(|n| unit.saturating_mul(n)) {
            if step.saturating_mul(TICKS) >= max {
                return step;
            }
        }
        unit = unit.saturating_mul(10);
    }
}

/// Graduations, de haut en bas.
pub(crate) fn ticks(step: u64) -> Vec<u64> {
    (0..=TICKS).rev().map(|n| n.saturating_mul(step)).collect()
}

/// Une courbe dans un cadre de 100 par semaine sur 100 de haut ; elle se coupe à une semaine masquée. `dots` : un point par semaine, en
/// traits de longueur nulle.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Curve {
    pub(crate) line: String,
    pub(crate) dots: String,
}

pub(crate) fn curve(values: &[Option<u64>], step: u64) -> Curve {
    let top = step.saturating_mul(TICKS).max(1);
    let (mut line, mut dots, mut pen) = (String::new(), String::new(), 'M');
    for (week, value) in values.iter().enumerate() {
        let Some(value) = value else {
            pen = 'M';
            continue;
        };
        let (x, y) = (week * 100 + 50, 100 - (value.saturating_mul(100) / top).min(100));
        line.push_str(&format!("{pen}{x} {y}"));
        dots.push_str(&format!("M{x} {y}h0"));
        pen = 'L';
    }
    Curve { line, dots }
}

/// Un morceau de barre, en millièmes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Slice {
    pub(crate) class: &'static str,
    pub(crate) x: u64,
    pub(crate) width: u64,
}

/// Les issues d'un écran bout à bout ; ce qui est masqué fait un seul morceau, à la fin.
pub(crate) fn bar(seen: u64, parts: &[(&'static str, Option<u64>)]) -> Vec<Slice> {
    let sum: u64 = parts.iter().filter_map(|(_, n)| *n).fold(0, u64::saturating_add);
    let whole = seen.max(sum).max(1);
    let (mut slices, mut x) = (Vec::new(), 0);
    for (class, n) in parts.iter().filter_map(|(class, n)| n.map(|n| (*class, n))) {
        let width = n.saturating_mul(1_000) / whole;
        slices.push(Slice { class, x, width });
        x += width;
    }
    if sum < seen {
        slices.push(Slice { class: "part-masque", x, width: 1_000_u64.saturating_sub(x) });
    }
    slices
}

/// Les écrans où mène ce bloc, chacun une fois : les blocs sans écran sont traversés.
fn after(flow: &Flow, from: &Block) -> Vec<BlockId> {
    let (mut found, mut passed) = (Vec::new(), BTreeSet::new());
    let mut next: VecDeque<BlockId> = from.kind.exits().into_iter().flatten().collect();
    while let Some(id) = next.pop_front() {
        if !passed.insert(id) {
            continue;
        }
        let Some(block) = flow.blocks.iter().find(|block| block.id == id) else { continue };
        if block.kind.is_screen() {
            found.push(id);
        } else {
            next.extend(block.kind.exits().into_iter().flatten());
        }
    }
    found
}

/// Le premier écran de ce parcours même ; celui d'un sous-parcours a son schéma.
fn entry(flow: &Flow) -> Option<BlockId> {
    let start = flow.blocks.iter().find(|block| matches!(block.kind, BlockKind::Start { .. }))?;
    after(flow, start).first().copied()
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Node {
    pub(crate) id: BlockId,
    pub(crate) x: usize,
    pub(crate) y: usize,
    /// Suites sans ruban : au-delà des plus visitées, ou déjà tracées sous un autre écran.
    pub(crate) more: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Ribbon {
    pub(crate) path: String,
    pub(crate) width: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Scheme {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) nodes: Vec<Node>,
    pub(crate) ribbons: Vec<Ribbon>,
}

/// Le chemin des visiteurs dans ce parcours, une colonne par écran franchi. Un ruban est large comme les visites de l'écran où il mène,
/// quand lui seul y mène ; sinon on ne sait pas d'où elles viennent, et ce n'est qu'un trait. `seen` : les nombres sûrs. `rtl` : le chemin part de la droite.
pub(crate) fn scheme(flow: &Flow, seen: &BTreeMap<BlockId, Option<u64>>, rtl: bool) -> Option<Scheme> {
    let first = entry(flow)?;
    let visits = |id: &BlockId| seen.get(id).copied().flatten();
    // Chaque écran est tracé une fois, sous celui qui y mène par le chemin le plus court.
    let (mut columns, mut origins) = (BTreeMap::from([(first, 0_usize)]), BTreeMap::<BlockId, usize>::new());
    let mut kept: BTreeMap<BlockId, (Vec<BlockId>, usize)> = BTreeMap::new();
    let mut waiting = VecDeque::from([first]);
    while let Some(id) = waiting.pop_front() {
        let Some(block) = flow.blocks.iter().find(|block| block.id == id) else { continue };
        let column = columns.get(&id).copied().unwrap_or_default();
        let mut own = Vec::new();
        let targets = after(flow, block);
        for target in &targets {
            let target = *target;
            *origins.entry(target).or_default() += 1;
            if let Entry::Vacant(place) = columns.entry(target) {
                place.insert(column + 1);
                own.push(target);
                waiting.push_back(target);
            }
        }
        // Les plus visités d'abord, sinon l'ordre du parcours.
        own.sort_by_key(|id| std::cmp::Reverse(visits(id)));
        let most = if column == 0 { own.len() } else { limits::BOT_FIGURES_NEXT_MAX };
        own.truncate(most);
        let more = targets.len().saturating_sub(own.len());
        kept.insert(id, (own, more));
    }
    // Chaque écran sans suite tracée prend un rang ; les autres se placent au milieu des leurs. Parcours en profondeur : un écran
    // attend ses suites, d'où les deux passages.
    let (mut places, mut row) = (BTreeMap::<BlockId, usize>::new(), 0);
    let mut stack = vec![(first, false)];
    while let Some((id, ready)) = stack.pop() {
        let own = kept.get(&id).map(|(own, _)| own.as_slice()).unwrap_or_default();
        if own.is_empty() {
            places.insert(id, row * ROW);
            row += 1;
        } else if ready {
            let (top, bottom) = (own.first().and_then(|id| places.get(id)), own.last().and_then(|id| places.get(id)));
            let middle = top.zip(bottom).map(|(top, bottom)| usize::midpoint(*top, *bottom));
            places.insert(id, middle.unwrap_or_default());
        } else {
            stack.push((id, true));
            stack.extend(own.iter().rev().map(|id| (*id, false)));
        }
    }
    let (card, tall) = CARD;
    let deepest = places.keys().filter_map(|id| columns.get(id)).max().copied().unwrap_or_default();
    let width = deepest * (card + GAP) + card;
    let left = |id: &BlockId| columns.get(id).copied().unwrap_or_default() * (card + GAP);
    let turned = |x: usize| if rtl { width.saturating_sub(x) } else { x };
    let largest = places.keys().filter_map(visits).max().unwrap_or(1).max(1);
    let mut ribbons = Vec::new();
    for (id, y) in &places {
        let Some((own, _)) = kept.get(id) else { continue };
        let wide = |target: &BlockId| {
            let sure = origins.get(target) == Some(&1);
            visits(target).filter(|_| sure).map_or(1, |n| (n.saturating_mul(RIBBON) / largest).max(2))
        };
        let all: u64 = own.iter().map(wide).sum();
        let mut from = (*y as u64 + tall as u64 / 2).saturating_sub(all / 2);
        for target in own {
            let Some(to) = places.get(target) else { continue };
            let size = wide(target);
            let (x1, x2) = (left(id) + card, left(target));
            let (x1, middle, x2) = (turned(x1), turned(usize::midpoint(x1, x2)), turned(x2));
            let (y1, y2) = (from + size / 2, to + tall / 2);
            ribbons.push(Ribbon { path: format!("M{x1} {y1}C{middle} {y1} {middle} {y2} {x2} {y2}"), width: size });
            from += size;
        }
    }
    let node = |(id, y): (&BlockId, &usize)| {
        let x = if rtl { width.saturating_sub(left(id) + card) } else { left(id) };
        Node { id: *id, x, y: *y, more: kept.get(id).map_or(0, |(_, more)| *more) }
    };
    let mut nodes: Vec<Node> = places.iter().map(node).collect();
    // Lus au clavier dans l'ordre du chemin.
    nodes.sort_by_key(|node| (columns.get(&node.id).copied(), node.y));
    Some(Scheme { width, height: row.max(1) * ROW - (ROW - tall), nodes, ribbons })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use domain::bot::graph::{BlockId, BlockKind, Button};

    use super::{Curve, Slice, bar, curve, entry, scheme, step, ticks};

    type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

    #[test]
    fn ac_p5_t8_scale_holds_the_highest_value() {
        assert_eq!([0, 4, 5, 8, 9, 20, 21, 40, 41, 78, 5_000].map(step), [1, 1, 2, 2, 5, 5, 10, 10, 20, 20, 2_000]);
        assert_eq!(ticks(20), [80, 60, 40, 20, 0]);
        assert!(step(u64::MAX) > 0);
    }

    /// Une semaine masquée coupe la courbe ; une semaine seule garde son point.
    #[test]
    fn ac_p5_t8_curve_breaks_on_a_masked_week() {
        let line = curve(&[Some(80), Some(40), None, Some(0)], 20);
        let (first, then, dots) = ("M50 0", "L150 50", "M50 0h0M150 50h0M350 100h0");
        assert_eq!(line, Curve { line: format!("{first}{then}M350 100"), dots: dots.to_owned() });
        assert_eq!(curve(&[None], 1).line, "");
    }

    #[test]
    fn ac_p5_t8_bar_keeps_what_is_masked() {
        let slice = |class, x, width| Slice { class, x, width };
        let shown = bar(200, &[("a", Some(100)), ("b", None), ("c", Some(50))]);
        assert_eq!(shown, [slice("a", 0, 500), slice("c", 500, 250), slice("part-masque", 750, 250)]);
        assert_eq!(bar(10, &[("a", Some(10))]), [slice("a", 0, 1_000)]);
        // Des sorties en trop : la barre reste entière.
        assert_eq!(bar(10, &[("a", Some(15)), ("b", Some(5))]), [slice("a", 0, 750), slice("b", 750, 250)]);
    }

    /// Le premier écran (2) mène à 3 (par le message 7) et à 4 ; 3 mène à 4, 5, 6, 8 et 9.
    fn plan() -> R<domain::bot::graph::GraphDraft> {
        let fr = [domain::Locale::parse("fr")?];
        let to = |n: u32| -> R<_> { Ok(Some(BlockId::new(n)?)) };
        let buttons = |targets: &[u32]| -> R<BlockKind> {
            let button = |n: &u32| -> R<_> { Ok(Button { label: testkit::bot::label(&fr, "Oui")?, next: to(*n)? }) };
            let buttons = targets.iter().map(button).collect::<R<Vec<_>>>()?;
            Ok(BlockKind::Buttons { text: testkit::bot::message(&fr, "Quoi ?")?, buttons })
        };
        testkit::bot::single_flow(vec![
            BlockKind::Start { next: to(2)? },
            buttons(&[7, 4])?,
            buttons(&[4, 5, 6, 8, 9])?,
            BlockKind::Team,
            BlockKind::Team,
            BlockKind::Team,
            BlockKind::Message { text: testkit::bot::message(&fr, "Bien")?, next: to(3)? },
            BlockKind::Team,
            BlockKind::Team,
        ])
    }

    #[test]
    fn ac_p5_t8_scheme_follows_the_visitors() -> R {
        let draft = plan()?;
        let flow = draft.graph().flows().first().ok_or("parcours")?;
        assert_eq!(entry(flow).map(BlockId::get), Some(2));
        let counts =
            [(2, Some(200)), (3, Some(100)), (4, Some(80)), (5, None), (6, Some(20)), (8, Some(50)), (9, Some(10))];
        let seen = counts.iter().map(|(id, n)| Ok((BlockId::new(*id)?, *n))).collect::<R<BTreeMap<_, _>>>()?;
        let drawn = scheme(flow, &seen, false).ok_or("schéma")?;
        let nodes: Vec<_> = drawn.nodes.iter().map(|n| (n.id.get(), n.x, n.y, n.more)).collect();
        // 5, masqué, est le moins visité, et 4 est tracé sous le premier écran : comptés, sans ruban.
        assert_eq!(
            nodes,
            [(2, 0, 216, 0), (3, 312, 108, 2), (4, 312, 324, 0), (8, 624, 0, 0), (6, 624, 108, 0), (9, 624, 216, 0)]
        );
        assert_eq!((drawn.width, drawn.height), (848, 416));
        // 4 se joint de deux écrans : un trait, sans largeur.
        let widths: Vec<_> = drawn.ribbons.iter().map(|r| r.width).collect();
        assert_eq!(widths, [28, 1, 14, 5, 2]);
        assert_eq!(drawn.ribbons.first().map(|r| r.path.as_str()), Some("M224 262C268 262 268 154 312 154"));
        assert_eq!(drawn.ribbons.get(1).map(|r| r.path.as_str()), Some("M224 276C268 276 268 370 312 370"));
        let turned = scheme(flow, &seen, true).ok_or("schéma")?;
        assert_eq!(turned.nodes.first().map(|n| n.x), Some(624));
        assert_eq!(turned.ribbons.first().map(|r| r.path.as_str()), Some("M624 262C580 262 580 154 536 154"));
        Ok(())
    }
}
