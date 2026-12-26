//! Choix du parcours et marche du visiteur dans le graphe (P5-T1e4a, BOT §3 et §16), sans texte. Une seule fonction de
//! choix, utilisée par le bouton public comme par l'outil « Qui voit quoi ? » (AC-BOT-11).
//!
//! Un écran est un bloc Boutons, Question, Réponse ou Liste, l'écran de fin après « C'est réglé », ou le formulaire. Le
//! Début, les messages, liens, vidéos, classements, « Aller à » et fins de sous-parcours sont traversés ; ceux qui montrent ou
//! classent sont rendus avec l'écran d'arrivée (textes et étiquettes lus avec la version). Les boutons fixes sont
//! ajoutés ici : personne ne peut les oublier. Une sortie sans suite ou un sous-parcours absent mène au formulaire.

use super::super::graph_ready::under;
use super::{Block, BlockId, BlockKind, Channel, Flow, FlowId, FlowKind, Graph, Skip, VisitPage};
use crate::{Locale, limits};

/// Ce que le serveur sait du visiteur : canal, page (début lisible, aucun paramètre ; `None` si inconnue), langue. Ni cookie, ni
/// identifiant, ni historique.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Visit {
    pub channel: Channel,
    pub page: Option<VisitPage>,
    pub locale: Locale,
}

/// Le premier parcours non arrêté dont le déclencheur correspond (liste vide = tout), sinon le parcours par défaut
/// s'il n'est pas arrêté, sinon `None` : le formulaire, comme pour un bot arrêté (AC-BOT-17).
pub fn choose(graph: &Graph, stopped: &[FlowId], visit: &Visit) -> Option<FlowId> {
    let fits = |kind: &FlowKind| match kind {
        FlowKind::Main(t) => {
            (t.channels.is_empty() || t.channels.contains(&visit.channel))
                && (t.locales.is_empty() || t.locales.contains(&visit.locale))
                && (t.paths.is_empty()
                    || visit.page.as_ref().is_some_and(|p| t.paths.iter().any(|a| under(p.as_prefix(), a))))
        }
        FlowKind::Default => true,
        FlowKind::Sub { .. } => false,
    };
    graph.flows().iter().find(|f| !stopped.contains(&f.id) && fits(&f.kind)).map(|f| f.id)
}

/// Un bloc dans un parcours ; `call` est le bloc « Aller à » de l'appelant quand le bloc est dans un sous-parcours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct At {
    pub flow: FlowId,
    pub block: BlockId,
    pub call: Option<BlockId>,
}

/// D'où vient le visiteur qui arrive au formulaire : sert à remplir la demande et à compter à part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    /// Bloc Équipe atteint.
    Block(At),
    /// « Écrire à l'équipe » depuis un écran.
    WriteTeam(At),
    /// « Je ne sais pas » depuis un bloc Boutons.
    DontKnow(At),
    /// « Écrire à l'équipe » après « C'est réglé ».
    Solved(At),
    /// Sortie sans suite ou sous-parcours absent (impossible dans un graphe prêt) : dernier bloc atteint.
    Gap(At),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Screen {
    /// Bloc Boutons, Question, Réponse ou Liste.
    Block(At),
    /// Après « C'est réglé » sur une réponse.
    Solved(At),
    /// Le formulaire de contact : aucun bouton du bot.
    Team(Origin),
}

/// Bouton touché : un bouton du bloc (par son rang), une sortie de la question, ou un bouton fixe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tap {
    Choice(usize),
    Received,
    Skipped,
    DontKnow,
    WriteTeam,
    Solved,
    Restart,
}

/// Écran d'arrivée et blocs Message, Lien, Vidéo et Classer traversés pour y arriver, dans l'ordre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arrival {
    pub screen: Screen,
    pub passed: Vec<BlockId>,
}

fn flow_of(graph: &Graph, id: FlowId) -> Option<&Flow> {
    graph.flows().iter().find(|f| f.id == id)
}

fn block_of(flow: &Flow, id: BlockId) -> Option<&Block> {
    flow.blocks.iter().find(|b| b.id == id)
}

/// Le bloc de `at`, si `at` est cohérent avec le parcours choisi `root` : un bloc de `root`, ou d'un sous-parcours
/// appelé par un « Aller à » de `root` qui le vise. Un écran forgé d'un autre parcours (arrêté, autre canal) n'a rien.
fn resolve(graph: &Graph, root: FlowId, at: At) -> Option<&Block> {
    let flow = flow_of(graph, at.flow)?;
    let in_sub = matches!(flow.kind, FlowKind::Sub { .. });
    match at.call {
        None if in_sub || at.flow != root => return None,
        None => {}
        // Un « Aller à » ne vise qu'un sous-parcours (`Graph::new`) : l'appel prouve que `at` est dans un sous-parcours.
        Some(call) => {
            let caller = flow_of(graph, root).and_then(|f| block_of(f, call))?;
            if caller.kind.called() != Some(at.flow) {
                return None;
            }
        }
    }
    block_of(flow, at.block)
}

/// Premier écran d'un parcours à déclencheur ou par défaut ; `None` pour un sous-parcours ou un parcours inconnu.
pub fn start(graph: &Graph, flow: FlowId) -> Option<Arrival> {
    let target = flow_of(graph, flow)?;
    if matches!(target.kind, FlowKind::Sub { .. }) {
        return None;
    }
    let first = target.blocks.first()?;
    Some(walk(graph, At { flow, block: first.id, call: None }, Some(first.id)))
}

/// Vrai si l'écran montre ce bouton (BOT §3), dans le parcours choisi `root` : Boutons → ses boutons, « Je ne sais
/// pas », « Écrire à l'équipe », « Retour au début » ; Question → « reçu », « passer » si c'est permis, « Écrire à l'équipe »,
/// « Retour au début » ; Liste → « Écrire à l'équipe », « Retour au début » ; Réponse → « C'est réglé », « Écrire à l'équipe », « Retour au début » ; fin → « Écrire à
/// l'équipe », « Retour au début » ; formulaire → rien.
pub fn offers(graph: &Graph, root: FlowId, screen: Screen, tap: Tap) -> bool {
    let (at, solved) = match screen {
        Screen::Block(at) => (at, false),
        Screen::Solved(at) => (at, true),
        Screen::Team(_) => return false,
    };
    let Some(block) = resolve(graph, root, at) else { return false };
    match &block.kind {
        BlockKind::Answer(_) => match tap {
            Tap::WriteTeam | Tap::Restart => true,
            Tap::Solved => !solved,
            Tap::Choice(_) | Tap::Received | Tap::Skipped | Tap::DontKnow => false,
        },
        // Seule une réponse a une fin après « C'est réglé ».
        BlockKind::Buttons { .. } | BlockKind::Question { .. } | BlockKind::List { .. } if solved => false,
        BlockKind::Buttons { buttons, .. } => match tap {
            Tap::Choice(i) => i < buttons.len(),
            Tap::DontKnow | Tap::WriteTeam | Tap::Restart => true,
            Tap::Received | Tap::Skipped | Tap::Solved => false,
        },
        BlockKind::List { .. } => matches!(tap, Tap::WriteTeam | Tap::Restart),
        BlockKind::Question { skipped, .. } => match tap {
            Tap::Skipped => *skipped != Skip::Never,
            Tap::Received | Tap::WriteTeam | Tap::Restart => true,
            Tap::Choice(_) | Tap::DontKnow | Tap::Solved => false,
        },
        BlockKind::Start { .. }
        | BlockKind::Message { .. }
        | BlockKind::Team
        | BlockKind::Mark { .. }
        | BlockKind::Link { .. }
        | BlockKind::Video { .. }
        | BlockKind::Image { .. }
        | BlockKind::Article { .. }
        | BlockKind::GoTo { .. }
        | BlockKind::SubEnd { .. } => false,
    }
}

/// Écran suivant dans le parcours choisi `root` (rendu par [`choose`] pour ce visiteur), `None` si l'écran ne montre
/// pas ce bouton. Ne panique jamais et ne sort jamais du graphe ni du parcours choisi.
pub fn step(graph: &Graph, root: FlowId, screen: Screen, tap: Tap) -> Option<Arrival> {
    if !offers(graph, root, screen, tap) {
        return None;
    }
    let (Screen::Block(at) | Screen::Solved(at)) = screen else { return None };
    let still = |screen| Some(Arrival { screen, passed: Vec::new() });
    let block = resolve(graph, root, at)?;
    match (&block.kind, tap) {
        (BlockKind::Buttons { buttons, .. }, Tap::Choice(i)) => Some(walk(graph, at, buttons.get(i)?.next)),
        (BlockKind::Question { received, .. }, Tap::Received) => Some(walk(graph, at, *received)),
        (BlockKind::Question { skipped: Skip::To(skipped), .. }, Tap::Skipped) => Some(walk(graph, at, *skipped)),
        (_, Tap::DontKnow) => still(Screen::Team(Origin::DontKnow(at))),
        (_, Tap::WriteTeam) if matches!(screen, Screen::Solved(_)) => still(Screen::Team(Origin::Solved(at))),
        (_, Tap::WriteTeam) => still(Screen::Team(Origin::WriteTeam(at))),
        (_, Tap::Solved) => still(Screen::Solved(at)),
        // « Retour au début » : le Début du parcours choisi.
        (_, Tap::Restart) => start(graph, root),
        // Bouton que cette sorte n'a pas : déjà refusé par `offers`. Les sortes sont nommées : celle qui offrira un de ces
        // boutons doit dire ici où il mène.
        (
            BlockKind::Start { .. }
            | BlockKind::Message { .. }
            | BlockKind::Buttons { .. }
            | BlockKind::Answer(_)
            | BlockKind::Question { .. }
            | BlockKind::Team
            | BlockKind::Mark { .. }
            | BlockKind::Link { .. }
            | BlockKind::Video { .. }
            | BlockKind::Image { .. }
            | BlockKind::Article { .. }
            | BlockKind::List { .. }
            | BlockKind::GoTo { .. }
            | BlockKind::SubEnd { .. },
            Tap::Choice(_) | Tap::Received | Tap::Skipped,
        ) => None,
    }
}

/// Suit les blocs traversés depuis `from` (atteint par une sortie de `at`) jusqu'à un écran. Borné : sans
/// boucle, la profondeur dépliée est limitée, même si deux « Aller à » traversent le même sous-parcours l'un après l'autre.
fn walk(graph: &Graph, at: At, from: Option<BlockId>) -> Arrival {
    let mut here = at;
    let mut next = from;
    let mut passed = Vec::new();
    let gap = |here: At, passed: Vec<BlockId>| Arrival { screen: Screen::Team(Origin::Gap(here)), passed };
    for _ in 0..limits::BOT_BLOCKS_MAX {
        let Some(id) = next else { return gap(here, passed) };
        let Some(block) = flow_of(graph, here.flow).and_then(|f| block_of(f, id)) else { return gap(here, passed) };
        here.block = id;
        match &block.kind {
            BlockKind::Start { next: n } => next = *n,
            BlockKind::Message { next: n, .. }
            | BlockKind::Mark { next: n, .. }
            | BlockKind::Link { next: n, .. }
            | BlockKind::Video { next: n, .. }
            | BlockKind::Image { next: n, .. }
            | BlockKind::Article { next: n, .. } => {
                passed.push(id);
                next = *n;
            }
            BlockKind::GoTo { flow, .. } => {
                let Some(first) = flow_of(graph, *flow).and_then(|f| f.blocks.first()) else {
                    return gap(here, passed);
                };
                here = At { flow: *flow, block: first.id, call: Some(id) };
                next = Some(first.id);
            }
            BlockKind::SubEnd { exit } => {
                let caller = here.call.and_then(|c| graph.flows().iter().find_map(|f| block_of(f, c).map(|b| (f, b))));
                let Some((flow, BlockKind::GoTo { exits, .. })) = caller.map(|(f, b)| (f, &b.kind)) else {
                    return gap(here, passed);
                };
                here = At { flow: flow.id, block: here.call.unwrap_or(here.block), call: None };
                next = exits.get(*exit).copied().flatten();
            }
            BlockKind::Team => return Arrival { screen: Screen::Team(Origin::Block(here)), passed },
            BlockKind::Buttons { .. } | BlockKind::Question { .. } | BlockKind::Answer(_) | BlockKind::List { .. } => {
                return Arrival { screen: Screen::Block(here), passed };
            }
        }
    }
    gap(here, passed)
}
