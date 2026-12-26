//! P5-T1e2 : règles « prêt » et conseils du graphe du bot (ADR 0019, BOT §16). Un constat ne porte que des codes et
//! des identifiants. Textes inventés.

use domain::bot::graph::Filing;
use domain::bot::graph::walk::{Origin, Screen};
use domain::bot::graph::{
    AnswerKind, AnswerName, Block, BlockId, BlockKind, Button, Channel, Flow, FlowId, FlowKind, Graph, PathPrefix,
    Skip, Trigger, compile,
};
use domain::bot::graph_ready::{GraphCode, GraphPlace, Served, check_graph, ready_graph};
use domain::bot::{Label, Level, Message, ResponseUse, Texts};
use domain::response::AllowedLinks;
use domain::{Locale, ResponseId, TagId, limits};
use proptest::prelude::*;

type Seen = (Level, GraphCode, GraphPlace, Option<Locale>);

/// Question d'un texte court, sans mot de remplacement.
#[cfg(test)]
fn question(name: &str, received: Option<BlockId>, skipped: Option<BlockId>) -> BlockKind {
    BlockKind::Question {
        name: AnswerName::parse(name).unwrap(),
        answer: AnswerKind::ShortText,
        text: text("Laquelle ?"),
        fallback: Texts::new(vec![]).unwrap(),
        received,
        skipped: Skip::To(skipped),
    }
}

#[cfg(test)]
fn fr() -> Locale {
    Locale::parse("fr").unwrap()
}

#[cfg(test)]
fn ar() -> Locale {
    Locale::parse("ar").unwrap()
}

#[cfg(test)]
fn b(n: u32) -> BlockId {
    BlockId::new(n).unwrap()
}

#[cfg(test)]
fn f(n: u32) -> FlowId {
    FlowId::new(n).unwrap()
}

#[cfg(test)]
fn rid(n: u8) -> ResponseId {
    ResponseId::parse(&format!("0193b5f0-0000-7000-8000-0000000000{n:02}")).unwrap()
}

#[cfg(test)]
fn text(t: &str) -> Texts<Message> {
    Texts::new(vec![(fr(), Message::parse(t).unwrap())]).unwrap()
}

#[cfg(test)]
fn label(t: &str) -> Texts<Label> {
    Texts::new(vec![(fr(), Label::parse(t).unwrap())]).unwrap()
}

#[cfg(test)]
fn block(n: u32, kind: BlockKind) -> Block {
    Block { id: b(n), kind }
}

#[cfg(test)]
fn start(n: u32, next: Option<u32>) -> Block {
    block(n, BlockKind::Start { next: next.map(b) })
}

#[cfg(test)]
fn buttons(n: u32, targets: &[Option<u32>]) -> Block {
    let buttons = targets.iter().map(|t| Button { label: label("Choix"), next: t.map(b) }).collect();
    block(n, BlockKind::Buttons { text: text("Que voulez-vous ?"), buttons })
}

#[cfg(test)]
fn flow(id: u32, kind: FlowKind, blocks: Vec<Block>) -> Flow {
    Flow { id: f(id), name: Label::parse("Parcours").unwrap(), kind, blocks }
}

#[cfg(test)]
fn trigger(channels: Vec<Channel>, paths: &[&str], locales: Vec<Locale>) -> FlowKind {
    let paths = paths.iter().map(|p| PathPrefix::parse(p).unwrap()).collect();
    FlowKind::Main(Trigger { channels, paths, locales })
}

/// Début → Boutons → (réponse 1 | équipe).
#[cfg(test)]
fn base(first: u32) -> Vec<Block> {
    vec![
        start(first, Some(first + 1)),
        buttons(first + 1, &[Some(first + 2), Some(first + 3)]),
        block(first + 2, BlockKind::Answer(rid(1))),
        block(first + 3, BlockKind::Team),
    ]
}

#[cfg(test)]
fn tag() -> TagId {
    TagId::parse("0193b5f0-0000-7000-8000-0000000000b1").unwrap()
}

#[cfg(test)]
fn served() -> Served {
    Served {
        locales: vec![fr()],
        responses: vec![(rid(1), ResponseUse::Usable { lengths: vec![(fr(), 40)] })],
        pages: vec![PathPrefix::parse("/aide").unwrap()],
        tags: vec![tag()],
        lists: vec![],
        products: vec![],
        links: AllowedLinks::parse(&["aide.example.org/articles"]).unwrap(),
        images: vec![],
        articles: vec![],
    }
}

#[cfg(test)]
fn seen(graph: &Graph, served: &Served) -> Vec<Seen> {
    check_graph(graph, served).into_iter().map(|f| (f.level, f.code, f.place, f.locale)).collect()
}

#[cfg(test)]
fn one(level: Level, code: GraphCode, place: GraphPlace) -> Vec<Seen> {
    vec![(level, code, place, None)]
}

#[test]
fn ac_p5_t1_graph_ready_accepts_complete_bot() {
    let graph = Graph::new(vec![flow(1, FlowKind::Default, base(1))]).unwrap();
    let mut s = served();
    s.locales = vec![fr(), fr()];
    assert_eq!(seen(&graph, &s), []);
    let done = ready_graph(&graph, &s).unwrap();
    assert_eq!((done.graph(), done.served()), (&graph, &[fr()][..]));
}

#[test]
fn ac_p5_t1_graph_ready_links_and_reach() {
    // Sortie non reliée, bloc non atteint, aucun parcours par défaut, aucune langue servie.
    let blocks =
        vec![start(1, Some(2)), buttons(2, &[Some(3), None]), block(3, BlockKind::Team), block(4, BlockKind::Team)];
    let graph = Graph::new(vec![flow(1, trigger(vec![Channel::Site], &[], vec![]), blocks)]).unwrap();
    let mut s = served();
    s.locales.clear();
    assert_eq!(
        seen(&graph, &s),
        [
            (Level::Error, GraphCode::NoLanguage, GraphPlace::Bot, None),
            (Level::Error, GraphCode::NoDefault, GraphPlace::Bot, None),
            (Level::Error, GraphCode::Unlinked, GraphPlace::Block(b(2)), None),
            (Level::Error, GraphCode::Unreached, GraphPlace::Block(b(4)), None),
        ]
    );
    assert_eq!(ready_graph(&graph, &s).unwrap_err().len(), 4);
    // Un Début sans suite ; une suite d'« Aller à » non reliée ; une demande d'identifiant à moitié reliée.
    let empty = Graph::new(vec![flow(1, FlowKind::Default, vec![start(1, None)])]).unwrap();
    assert_eq!(seen(&empty, &served()), one(Level::Error, GraphCode::Unlinked, GraphPlace::Block(b(1))));
    let ask = question("Numéro", Some(b(3)), None);
    let blocks = vec![start(1, Some(2)), block(2, ask), block(3, BlockKind::Team)];
    let graph = Graph::new(vec![flow(1, FlowKind::Default, blocks)]).unwrap();
    assert_eq!(seen(&graph, &served()), one(Level::Error, GraphCode::Unlinked, GraphPlace::Block(b(2))));
}

#[test]
fn ac_p5_t1_graph_ready_texts_and_responses() {
    // Langue servie sans texte : message, bouton (un constat par langue), réponse.
    let mut s = served();
    s.locales = vec![fr(), ar()];
    let mut blocks = base(1);
    blocks.insert(1, block(9, BlockKind::Message { text: text("Bonjour."), next: Some(b(2)) }));
    if let Some(Block { kind: BlockKind::Start { next }, .. }) = blocks.first_mut() {
        *next = Some(b(9));
    }
    let graph = Graph::new(vec![flow(1, FlowKind::Default, blocks)]).unwrap();
    assert_eq!(
        seen(&graph, &s),
        [
            (Level::Error, GraphCode::MissingText, GraphPlace::Block(b(9)), Some(ar())),
            (Level::Error, GraphCode::MissingText, GraphPlace::Block(b(2)), Some(ar())),
            (Level::Error, GraphCode::MissingLabel, GraphPlace::Block(b(2)), Some(ar())),
            (Level::Error, GraphCode::MissingAnswerText, GraphPlace::Block(b(3)), Some(ar())),
        ]
    );
    let graph = Graph::new(vec![flow(1, FlowKind::Default, base(1))]).unwrap();
    let mut s = served();
    for (state, code) in [
        (None, GraphCode::ResponseMissing),
        (Some(ResponseUse::AgentsOnly), GraphCode::ResponseAgentsOnly),
        (Some(ResponseUse::Archived), GraphCode::ResponseArchived),
        (Some(ResponseUse::EmailVariables), GraphCode::ResponseEmailVariables),
        (Some(ResponseUse::LinkRefused), GraphCode::ResponseLinkRefused),
    ] {
        s.responses = state.into_iter().map(|u| (rid(1), u)).collect();
        assert_eq!(seen(&graph, &s), one(Level::Error, code, GraphPlace::Block(b(3))));
    }
    // Longueurs : conseil au-delà du seuil, pas au seuil ; une procédure officielle se montre comme une réponse.
    for (n, advice) in [(limits::BOT_ANSWER_ADVICE_CHARS, false), (limits::BOT_ANSWER_ADVICE_CHARS + 1, true)] {
        s.responses = vec![(rid(1), ResponseUse::Official { lengths: vec![(fr(), n)] })];
        let want = if advice {
            vec![(Level::Advice, GraphCode::LongAnswer, GraphPlace::Block(b(3)), Some(fr()))]
        } else {
            vec![]
        };
        assert_eq!(seen(&graph, &s), want);
    }
    for (n, advice) in [(limits::BOT_LABEL_ADVICE_CHARS, false), (limits::BOT_LABEL_ADVICE_CHARS + 1, true)] {
        let wide = Texts::new(vec![
            (fr(), Label::parse(&"a".repeat(n)).unwrap()),
            (ar(), Label::parse(&"ب".repeat(n)).unwrap()),
        ])
        .unwrap();
        let mut blocks = base(1);
        if let Some(Block { kind: BlockKind::Buttons { buttons, .. }, .. }) = blocks.get_mut(1) {
            for button in buttons.iter_mut() {
                button.label = wide.clone();
            }
        }
        let graph = Graph::new(vec![flow(1, FlowKind::Default, blocks)]).unwrap();
        let want = if advice {
            vec![(Level::Advice, GraphCode::LongLabel, GraphPlace::Block(b(2)), Some(fr()))]
        } else {
            vec![]
        };
        assert_eq!(seen(&graph, &served()), want, "{n}");
    }
}

#[test]
fn ac_p5_t1_graph_ready_pages() {
    // Préfixe de chemin hors des pages autorisées (par segment).
    let rest = || flow(2, FlowKind::Default, vec![start(10, Some(11)), block(11, BlockKind::Team)]);
    let main = |paths: &[&str]| flow(1, trigger(vec![], paths, vec![]), base(1));
    let graph = Graph::new(vec![main(&["/aide/compte", "/blog"]), rest()]).unwrap();
    assert_eq!(seen(&graph, &served()), one(Level::Error, GraphCode::PathNotAllowed, GraphPlace::Flow(f(1))));
    let graph = Graph::new(vec![main(&["/aidex"]), rest()]).unwrap();
    assert_eq!(seen(&graph, &served()), one(Level::Error, GraphCode::PathNotAllowed, GraphPlace::Flow(f(1))));
    let graph = Graph::new(vec![main(&["/aide", "/aide/compte"]), rest()]).unwrap();
    assert_eq!(seen(&graph, &served()), []);
    let mut s = served();
    s.pages = vec![PathPrefix::parse("/").unwrap()];
    let graph = Graph::new(vec![main(&["/blog"]), rest()]).unwrap();
    assert_eq!(seen(&graph, &s), []);
    s.pages.clear();
    assert_eq!(seen(&graph, &s), one(Level::Error, GraphCode::PathNotAllowed, GraphPlace::Flow(f(1))));
    // Une page autorisée terminée par « / » couvre ce qui est dessous, pas la page sans la barre.
    s.pages = vec![PathPrefix::parse("/aide/").unwrap()];
    let graph = Graph::new(vec![main(&["/aide/compte"]), rest()]).unwrap();
    assert_eq!(seen(&graph, &s), []);
    let graph = Graph::new(vec![main(&["/aide"]), rest()]).unwrap();
    assert_eq!(seen(&graph, &s), one(Level::Error, GraphCode::PathNotAllowed, GraphPlace::Flow(f(1))));
}

#[test]
fn ac_p5_t1_graph_ready_sub_flows() {
    let sub = |id: u32, first: u32| {
        flow(
            id,
            FlowKind::Sub { exits: vec![Label::parse("Fini").unwrap()] },
            vec![start(first, Some(first + 1)), block(first + 1, BlockKind::SubEnd { exit: 0 })],
        )
    };
    let caller = |id: u32, first: u32, target: u32, kind: FlowKind| {
        flow(
            id,
            kind,
            vec![
                start(first, Some(first + 1)),
                block(first + 1, BlockKind::GoTo { flow: f(target), exits: vec![Some(b(first + 2))] }),
                block(first + 2, BlockKind::Team),
            ],
        )
    };
    let app = || trigger(vec![Channel::App], &[], vec![]);
    // Appelé par deux parcours : rien ; une seule fois : conseil ; jamais : conseil ; absent : erreur.
    let graph = Graph::new(vec![caller(1, 1, 9, app()), caller(2, 10, 9, FlowKind::Default), sub(9, 90)]).unwrap();
    assert_eq!(seen(&graph, &served()), []);
    let graph = Graph::new(vec![caller(2, 10, 9, FlowKind::Default), sub(9, 90)]).unwrap();
    assert_eq!(seen(&graph, &served()), one(Level::Advice, GraphCode::SubCalledOnce, GraphPlace::Flow(f(9))));
    assert!(ready_graph(&graph, &served()).is_ok(), "un conseil seul ne bloque pas");
    // Deux appels depuis le même parcours : un seul parcours appelant.
    let twice = flow(
        2,
        FlowKind::Default,
        vec![
            start(10, Some(11)),
            buttons(11, &[Some(12), Some(13)]),
            block(12, BlockKind::GoTo { flow: f(9), exits: vec![Some(b(14))] }),
            block(13, BlockKind::GoTo { flow: f(9), exits: vec![Some(b(14))] }),
            block(14, BlockKind::Team),
        ],
    );
    let graph = Graph::new(vec![twice, sub(9, 90)]).unwrap();
    assert_eq!(seen(&graph, &served()), one(Level::Advice, GraphCode::SubCalledOnce, GraphPlace::Flow(f(9))));
    // Suite d'« Aller à » non reliée ; bloc non atteint dans un sous-parcours.
    let mut lost = sub(9, 90);
    lost.blocks.push(block(99, BlockKind::SubEnd { exit: 0 }));
    let graph = Graph::new(vec![flow(1, app(), base(1)), caller(2, 10, 9, FlowKind::Default), lost]).unwrap();
    let mut unlinked = caller(2, 10, 9, FlowKind::Default);
    if let Some(Block { kind: BlockKind::GoTo { exits, .. }, .. }) = unlinked.blocks.get_mut(1) {
        *exits = vec![None];
    }
    assert_eq!(
        seen(&graph, &served()),
        [
            (Level::Advice, GraphCode::SubCalledOnce, GraphPlace::Flow(f(9)), None),
            (Level::Error, GraphCode::Unreached, GraphPlace::Block(b(99)), None),
        ]
    );
    unlinked.blocks.pop();
    let graph = Graph::new(vec![unlinked, sub(9, 90)]).unwrap();
    assert_eq!(
        seen(&graph, &served()),
        [
            (Level::Error, GraphCode::Unlinked, GraphPlace::Block(b(11)), None),
            (Level::Advice, GraphCode::SubCalledOnce, GraphPlace::Flow(f(9)), None),
        ]
    );
    let graph = Graph::new(vec![flow(2, FlowKind::Default, base(10)), sub(9, 90)]).unwrap();
    assert_eq!(seen(&graph, &served()), one(Level::Advice, GraphCode::SubUnused, GraphPlace::Flow(f(9))));
    let graph = Graph::new(vec![caller(2, 10, 8, FlowKind::Default)]).unwrap();
    assert_eq!(seen(&graph, &served()), one(Level::Error, GraphCode::MissingSub, GraphPlace::Block(b(11))));
    // Un appel depuis un bloc non atteint ne compte pas.
    let mut blocks = base(10);
    blocks.push(block(20, BlockKind::GoTo { flow: f(9), exits: vec![Some(b(13))] }));
    let graph = Graph::new(vec![flow(2, FlowKind::Default, blocks), sub(9, 90)]).unwrap();
    assert_eq!(
        seen(&graph, &served()),
        [
            (Level::Error, GraphCode::Unreached, GraphPlace::Block(b(20)), None),
            (Level::Advice, GraphCode::SubUnused, GraphPlace::Flow(f(9)), None),
        ]
    );
}

/// Parcours par défaut : Début 10 → Aller à 11 (sous-parcours 9) → (Équipe 12 | Réponse 13). Sous-parcours 9 à deux
/// sorties : Début 90 → Boutons 91 → deux fins, qui rendent les sorties `ends`.
#[cfg(test)]
fn two_exits(ends: [usize; 2]) -> Vec<Flow> {
    let exits = ["Fini", "Abandon"].map(|n| Label::parse(n).unwrap()).to_vec();
    let [left, right] = ends;
    vec![
        flow(
            2,
            FlowKind::Default,
            vec![
                start(10, Some(11)),
                block(11, BlockKind::GoTo { flow: f(9), exits: vec![Some(b(12)), Some(b(13))] }),
                block(12, BlockKind::Team),
                block(13, BlockKind::Answer(rid(1))),
            ],
        ),
        flow(
            9,
            FlowKind::Sub { exits },
            vec![
                start(90, Some(91)),
                buttons(91, &[Some(92), Some(93)]),
                block(92, BlockKind::SubEnd { exit: left }),
                block(93, BlockKind::SubEnd { exit: right }),
            ],
        ),
    ]
}

#[test]
fn ac_p5_t1_graph_ready_exit_never_returned() {
    let once = (Level::Advice, GraphCode::SubCalledOnce, GraphPlace::Flow(f(9)), None);
    let unused = (Level::Advice, GraphCode::SubExitUnused, GraphPlace::Flow(f(9)), None);
    let graph = Graph::new(two_exits([0, 1])).unwrap();
    assert_eq!(seen(&graph, &served()), [once]);
    // Aucune fin ne rend « Abandon » : le bloc branché dessus n'est jamais montré.
    let graph = Graph::new(two_exits([0, 0])).unwrap();
    let lost = |n: u32| (Level::Error, GraphCode::Unreached, GraphPlace::Block(b(n)), None);
    assert_eq!(seen(&graph, &served()), [lost(13), once, unused]);
    let graph = Graph::new(two_exits([1, 1])).unwrap();
    assert_eq!(seen(&graph, &served()), [lost(12), once, unused]);
    // Une fin que personne n'atteint ne rend rien.
    let mut flows = two_exits([0, 1]);
    if let Some(Block { kind: BlockKind::Buttons { buttons, .. }, .. }) =
        flows.get_mut(1).and_then(|s| s.blocks.get_mut(1))
    {
        for button in buttons.iter_mut() {
            button.next = Some(b(92));
        }
    }
    let graph = Graph::new(flows).unwrap();
    assert_eq!(seen(&graph, &served()), [lost(13), once, unused, lost(93)]);
    // La même suite branchée aussi sur la sortie rendue : bloc atteint, seul le conseil reste.
    let mut flows = two_exits([0, 0]);
    if let Some(caller) = flows.first_mut() {
        caller.blocks.pop();
        if let Some(Block { kind: BlockKind::GoTo { exits, .. }, .. }) = caller.blocks.get_mut(1) {
            *exits = vec![Some(b(12)), Some(b(12))];
        }
    }
    let graph = Graph::new(flows).unwrap();
    assert_eq!(seen(&graph, &served()), [once, unused]);
    assert!(ready_graph(&graph, &served()).is_ok(), "un conseil seul ne bloque pas");
    // Un sous-parcours sans suite connue (absent) : ses suites comptent comme atteintes, seule l'absence est signalée.
    let mut flows = two_exits([0, 0]);
    flows.pop();
    let graph = Graph::new(flows).unwrap();
    assert_eq!(seen(&graph, &served()), one(Level::Error, GraphCode::MissingSub, GraphPlace::Block(b(11))));
}

proptest! {
    /// « Prêt » et la table d'écrans disent la même chose : un bloc à écran est atteint si et seulement si la table le
    /// montre, quelles que soient les fins du sous-parcours.
    #[test]
    fn ac_p5_t1_graph_ready_reach_matches_table(left in 0usize..2, right in 0usize..2, swap in any::<bool>()) {
        let mut flows = two_exits([left, right]);
        if swap && let Some(Block { kind: BlockKind::GoTo { exits, .. }, .. }) =
            flows.first_mut().and_then(|c| c.blocks.get_mut(1))
        {
            exits.reverse();
        }
        let graph = Graph::new(flows).unwrap();
        let entry = compile(&graph).unwrap().remove(0);
        let shown = |n: u32| entry.rows.iter().any(|r| match r.screen {
            Screen::Block(at) | Screen::Team(Origin::Block(at)) => at.block == b(n),
            _ => false,
        });
        for n in [12, 13] {
            let lost = seen(&graph, &served())
                .contains(&(Level::Error, GraphCode::Unreached, GraphPlace::Block(b(n)), None));
            prop_assert_eq!(lost, !shown(n), "bloc {}", n);
        }
    }
}

/// Début → Boutons (7) → 7 Boutons (7) → 49 fins, dont les premières passent par un Message : `total` blocs (58 à 107),
/// profondeur 5 au plus.
#[cfg(test)]
fn busy(total: u32) -> Flow {
    let mut blocks = vec![start(1, Some(2)), buttons(2, &(3..=9).map(Some).collect::<Vec<_>>())];
    for parent in 3..=9 {
        blocks.push(buttons(parent, &(0..7).map(|k| Some(100 + (parent - 3) * 7 + k)).collect::<Vec<_>>()));
    }
    for leaf in 0..49 {
        if leaf < total - 58 {
            blocks.push(block(100 + leaf, BlockKind::Message { text: text("Suite."), next: Some(b(200 + leaf)) }));
            blocks.push(block(200 + leaf, BlockKind::Team));
        } else {
            blocks.push(block(100 + leaf, BlockKind::Team));
        }
    }
    assert_eq!(blocks.len(), usize::try_from(total).unwrap());
    flow(1, FlowKind::Default, blocks)
}

#[test]
fn ac_p5_t1_graph_ready_advice() {
    // Masqué : un parcours plus prioritaire couvre tous ses critères (un critère vide couvre tout).
    let main = |id: u32, first: u32, kind: FlowKind| flow(id, kind, base(first));
    let wide = trigger(vec![Channel::Site], &["/aide"], vec![]);
    let narrow = trigger(vec![Channel::Site], &["/aide/compte"], vec![fr()]);
    let default = || flow(3, FlowKind::Default, base(20));
    let graph = Graph::new(vec![main(1, 1, wide.clone()), main(2, 10, narrow.clone()), default()]).unwrap();
    assert_eq!(seen(&graph, &served()), one(Level::Advice, GraphCode::Masked, GraphPlace::Flow(f(2))));
    let graph = Graph::new(vec![main(1, 1, narrow), main(2, 10, wide), default()]).unwrap();
    assert_eq!(seen(&graph, &served()), []);
    let app = trigger(vec![Channel::App], &["/aide"], vec![]);
    let graph =
        Graph::new(vec![main(1, 1, trigger(vec![Channel::Site], &[], vec![])), main(2, 10, app), default()]).unwrap();
    assert_eq!(seen(&graph, &served()), []);
    let ar_only = trigger(vec![], &[], vec![ar()]);
    let graph =
        Graph::new(vec![main(1, 1, trigger(vec![], &[], vec![fr()])), main(2, 10, ar_only), default()]).unwrap();
    assert_eq!(seen(&graph, &served()), []);
    let graph = Graph::new(vec![main(1, 1, trigger(vec![], &[], vec![])), default()]).unwrap();
    assert_eq!(seen(&graph, &served()), one(Level::Advice, GraphCode::Masked, GraphPlace::Flow(f(3))));
    // Les deux canaux nommés valent « tous les canaux ».
    let both = trigger(vec![Channel::Site, Channel::App], &[], vec![]);
    let graph = Graph::new(vec![main(1, 1, both), main(2, 10, trigger(vec![], &[], vec![fr()])), default()]).unwrap();
    let masked = |n| (Level::Advice, GraphCode::Masked, GraphPlace::Flow(f(n)), None);
    assert_eq!(seen(&graph, &served()), [masked(2), masked(3)]);
    // Trop de boutons dans un bloc : conseil au-delà de `BOT_TOPICS_PER_THEME_ADVICE`.
    for (count, advice) in
        [(limits::BOT_TOPICS_PER_THEME_ADVICE, false), (limits::BOT_TOPICS_PER_THEME_ADVICE + 1, true)]
    {
        let count = u32::try_from(count).unwrap();
        let mut blocks = vec![start(1, Some(2)), buttons(2, &(3..3 + count).map(Some).collect::<Vec<_>>())];
        blocks.extend((3..3 + count).map(|n| block(n, BlockKind::Team)));
        let graph = Graph::new(vec![flow(1, FlowKind::Default, blocks)]).unwrap();
        let want = if advice { one(Level::Advice, GraphCode::ManyButtons, GraphPlace::Block(b(2))) } else { vec![] };
        assert_eq!(seen(&graph, &served()), want);
    }
    // Marche longue : plus de `BOT_PATH_SCREENS_ADVICE` écrans, l'Équipe comprise ; les messages ne comptent pas.
    let advice = u32::try_from(limits::BOT_PATH_SCREENS_ADVICE).unwrap();
    let walk = |screens: u32| {
        let said = |n: u32| block(n, BlockKind::Message { text: text("Suite."), next: Some(b(n + 1)) });
        let mut blocks = vec![start(1, Some(2))];
        blocks.extend((2..12).map(said));
        blocks.extend((12..11 + screens).map(|n| buttons(n, &[Some(n + 1), Some(n + 1)])));
        blocks.push(block(11 + screens, BlockKind::Team));
        Graph::new(vec![flow(1, FlowKind::Default, blocks)]).unwrap()
    };
    assert_eq!(seen(&walk(advice), &served()), []);
    assert_eq!(seen(&walk(advice + 1), &served()), one(Level::Advice, GraphCode::LongWalk, GraphPlace::Flow(f(1))));
    // Parcours chargé : plus de `BOT_FLOW_BLOCKS_ADVICE` blocs.
    let many = u32::try_from(limits::BOT_FLOW_BLOCKS_ADVICE).unwrap();
    assert_eq!(seen(&Graph::new(vec![busy(many)]).unwrap(), &served()), []);
    let graph = Graph::new(vec![busy(many + 1)]).unwrap();
    assert_eq!(seen(&graph, &served()), one(Level::Advice, GraphCode::ManyBlocks, GraphPlace::Flow(f(1))));
}

#[test]
fn ac_p5_t1_graph_ready_tags_and_table() {
    // Bloc Marquer : étiquette active, sinon erreur (archivée ou supprimée depuis l'enregistrement).
    let mark = |t: TagId| {
        let mut blocks = base(1);
        blocks.insert(1, block(9, BlockKind::Mark { set: Filing::Tag(t), next: Some(b(2)) }));
        if let Some(Block { kind: BlockKind::Start { next }, .. }) = blocks.first_mut() {
            *next = Some(b(9));
        }
        Graph::new(vec![flow(1, FlowKind::Default, blocks)]).unwrap()
    };
    assert_eq!(seen(&mark(tag()), &served()), []);
    let other = TagId::parse("0193b5f0-0000-7000-8000-0000000000b2").unwrap();
    assert_eq!(seen(&mark(other), &served()), one(Level::Error, GraphCode::TagUnavailable, GraphPlace::Block(b(9))));
    // Table d'écrans trop grande : un sous-parcours de 91 écrans appelé depuis 81 blocs.
    let fan = |base: u32, leaf: &dyn Fn(u32) -> BlockKind| {
        let mut blocks = vec![start(base, Some(base + 1))];
        blocks.push(buttons(base + 1, &(2..11).map(|k| Some(base + k)).collect::<Vec<_>>()));
        for k in 0..9 {
            blocks.push(buttons(base + 2 + k, &(0..9).map(|j| Some(base + 11 + k * 9 + j)).collect::<Vec<_>>()));
        }
        blocks.extend((0..81).map(|j| block(base + 11 + j, leaf(base + 92))));
        blocks
    };
    let mut sub = fan(1000, &|end| BlockKind::Buttons {
        text: text("Que voulez-vous ?"),
        buttons: vec![
            Button { label: label("Oui"), next: Some(b(end)) },
            Button { label: label("Non"), next: Some(b(end)) },
        ],
    });
    sub.push(block(1092, BlockKind::SubEnd { exit: 0 }));
    let mut main = fan(1, &|team| BlockKind::GoTo { flow: f(9), exits: vec![Some(b(team))] });
    main.push(block(93, BlockKind::Team));
    let graph = Graph::new(vec![
        flow(1, FlowKind::Default, main),
        flow(9, FlowKind::Sub { exits: vec![Label::parse("Fin").unwrap()] }, sub),
    ])
    .unwrap();
    let errors: Vec<GraphCode> =
        seen(&graph, &served()).into_iter().filter(|x| x.0 == Level::Error).map(|x| x.1).collect();
    assert_eq!(errors, [GraphCode::TableTooLarge]);
}
