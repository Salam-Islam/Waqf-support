//! P5-T1e2 : règles « prêt » et conseils du graphe du bot (ADR 0019, BOT §16). Un constat ne porte que des codes et
//! des identifiants. Textes inventés.

use domain::bot::graph::{
    Block, BlockId, BlockKind, Button, ButtonMark, Channel, Flow, FlowId, FlowKind, Graph, PathPrefix, PromptCode,
    Trigger,
};
use domain::bot::graph_ready::{GraphCode, GraphPlace, Served, check_graph, ready_graph};
use domain::bot::{Label, Level, Message, ResponseUse, Texts};
use domain::{Locale, ResponseId, TagId, limits};

type Seen = (Level, GraphCode, GraphPlace, Option<Locale>);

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
    let buttons =
        targets.iter().map(|t| Button { label: label("Choix"), next: t.map(b), mark: ButtonMark::Ordinary }).collect();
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
        prompts: vec![PromptCode::parse("numero").unwrap()],
        pages: vec![PathPrefix::parse("/aide").unwrap()],
        tags: vec![tag()],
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
    let ask = BlockKind::AskId { prompt: PromptCode::parse("numero").unwrap(), received: Some(b(3)), skipped: None };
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
fn ac_p5_t1_graph_ready_prompts_and_pages() {
    // Demande d'identifiant hors de la configuration ; préfixe de chemin hors des pages autorisées (par segment).
    let ask = |code: &str| {
        let kind =
            BlockKind::AskId { prompt: PromptCode::parse(code).unwrap(), received: Some(b(12)), skipped: Some(b(12)) };
        flow(2, FlowKind::Default, vec![start(10, Some(11)), block(11, kind), block(12, BlockKind::Team)])
    };
    let main = |paths: &[&str]| flow(1, trigger(vec![], paths, vec![]), base(1));
    let graph = Graph::new(vec![main(&["/aide/compte", "/blog"]), ask("inconnu")]).unwrap();
    assert_eq!(
        seen(&graph, &served()),
        [
            (Level::Error, GraphCode::PathNotAllowed, GraphPlace::Flow(f(1)), None),
            (Level::Error, GraphCode::UnknownPrompt, GraphPlace::Block(b(11)), None),
        ]
    );
    let graph = Graph::new(vec![main(&["/aidex"]), ask("numero")]).unwrap();
    assert_eq!(seen(&graph, &served()), one(Level::Error, GraphCode::PathNotAllowed, GraphPlace::Flow(f(1))));
    let graph = Graph::new(vec![main(&["/aide", "/aide/compte"]), ask("numero")]).unwrap();
    assert_eq!(seen(&graph, &served()), []);
    let mut s = served();
    s.pages = vec![PathPrefix::parse("/").unwrap()];
    let graph = Graph::new(vec![main(&["/blog"]), ask("numero")]).unwrap();
    assert_eq!(seen(&graph, &s), []);
    s.pages.clear();
    assert_eq!(seen(&graph, &s), one(Level::Error, GraphCode::PathNotAllowed, GraphPlace::Flow(f(1))));
    // Une page autorisée terminée par « / » couvre ce qui est dessous, pas la page sans la barre.
    s.pages = vec![PathPrefix::parse("/aide/").unwrap()];
    let graph = Graph::new(vec![main(&["/aide/compte"]), ask("numero")]).unwrap();
    assert_eq!(seen(&graph, &s), []);
    let graph = Graph::new(vec![main(&["/aide"]), ask("numero")]).unwrap();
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
    // Marche longue : plus de `BOT_DEPTH_ADVICE` blocs.
    let advice = u32::try_from(limits::BOT_DEPTH_ADVICE).unwrap();
    let walk = |last: u32| {
        let mut blocks = vec![start(1, Some(2))];
        blocks.extend((2..last).map(|n| block(n, BlockKind::Message { text: text("Suite."), next: Some(b(n + 1)) })));
        blocks.push(block(last, BlockKind::Team));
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
        blocks.insert(1, block(9, BlockKind::Mark { tag: t, next: Some(b(2)) }));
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
            Button { label: label("Oui"), next: Some(b(end)), mark: ButtonMark::Ordinary },
            Button { label: label("Non"), next: Some(b(end)), mark: ButtonMark::Ordinary },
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

#[test]
fn ac_p5_t1_graph_ready_sensitive_button() {
    // Un bouton « délicat » mène directement à l'équipe ou à une procédure officielle (F-SENSITIVE-3).
    let marked = |second: BlockKind| {
        let mut blocks = base(1);
        if let Some(Block { kind: BlockKind::Buttons { buttons, .. }, .. }) = blocks.get_mut(1) {
            for button in buttons.iter_mut() {
                button.mark = ButtonMark::Sensitive;
            }
        }
        if let Some(block) = blocks.get_mut(3) {
            block.kind = second;
        }
        Graph::new(vec![flow(1, FlowKind::Default, blocks)]).unwrap()
    };
    // Blocs de base inchangés : bouton délicat vers une réponse ordinaire (erreur) et vers l'équipe (admis).
    let usable = marked(BlockKind::Team);
    assert_eq!(seen(&usable, &served()), one(Level::Error, GraphCode::SensitiveNotOfficial, GraphPlace::Block(b(2))));
    let mut official = served();
    official.responses = vec![(rid(1), ResponseUse::Official { lengths: vec![(fr(), 40)] })];
    assert_eq!(seen(&usable, &official), []);
    let message = marked(BlockKind::Message { text: text("Suite."), next: Some(b(3)) });
    assert_eq!(seen(&message, &official), one(Level::Error, GraphCode::SensitiveNotOfficial, GraphPlace::Block(b(2))));
    // Sortie délicate sans suite : seulement « non reliée ».
    let mut blocks = base(1);
    blocks.truncate(3);
    blocks.push(block(4, BlockKind::Team));
    if let Some(Block { kind: BlockKind::Buttons { buttons, .. }, .. }) = blocks.get_mut(1) {
        for x in buttons.iter_mut() {
            x.mark = ButtonMark::Sensitive;
        }
        if let Some(first) = buttons.first_mut() {
            first.next = None;
        }
    }
    let graph = Graph::new(vec![flow(1, FlowKind::Default, blocks)]).unwrap();
    assert_eq!(
        seen(&graph, &official),
        [
            (Level::Error, GraphCode::Unlinked, GraphPlace::Block(b(2)), None),
            (Level::Error, GraphCode::Unreached, GraphPlace::Block(b(3)), None),
        ]
    );
}

/// Début → Boutons (deux boutons : marque et suite données) → les deux suites, puis un bloc Équipe (5) qu'elles
/// peuvent viser. Compte les constats `SensitiveNotOfficial`.
#[cfg(test)]
fn sensitive_count(
    kind: FlowKind,
    first: (ButtonMark, BlockKind),
    second: (ButtonMark, BlockKind),
    s: &Served,
) -> usize {
    let button = |mark, next| Button { label: label("Choix"), next: Some(b(next)), mark };
    let blocks = vec![
        start(1, Some(2)),
        block(
            2,
            BlockKind::Buttons {
                text: text("Que voulez-vous ?"),
                buttons: vec![button(first.0, 3), button(second.0, 4)],
            },
        ),
        block(3, first.1),
        block(4, second.1),
        block(5, BlockKind::Team),
    ];
    let mut flows = vec![flow(1, kind.clone(), blocks)];
    if matches!(kind, FlowKind::Sub { .. }) {
        flows.push(flow(2, FlowKind::Default, vec![start(10, Some(11)), block(11, BlockKind::Team)]));
    }
    let graph = Graph::new(flows).unwrap();
    seen(&graph, s).into_iter().filter(|x| x.1 == GraphCode::SensitiveNotOfficial).count()
}

#[test]
fn ac_p5_t1_graph_ready_sensitive_button_targets() {
    use ButtonMark::{Ordinary, Sensitive};
    let s = served();
    let usable = || BlockKind::Answer(rid(1));
    let team = || BlockKind::Team;
    let main = FlowKind::Default;
    // Délicat vers l'équipe, ordinaire vers une réponse ordinaire : rien.
    assert_eq!(sensitive_count(main.clone(), (Sensitive, team()), (Ordinary, usable()), &s), 0);
    // Deux boutons délicats fautifs : une seule erreur pour le bloc.
    assert_eq!(sensitive_count(main.clone(), (Sensitive, usable()), (Sensitive, usable()), &s), 1);
    // Toute suite qui n'est ni l'équipe ni une réponse : erreur (Marquer, Aller à, Boutons, Identifiant).
    let others = [
        BlockKind::Mark { tag: tag(), next: Some(b(5)) },
        BlockKind::GoTo { flow: f(9), exits: vec![Some(b(5))] },
        BlockKind::Buttons {
            text: text("Encore ?"),
            buttons: vec![
                Button { label: label("Oui"), next: Some(b(5)), mark: Ordinary },
                Button { label: label("Non"), next: Some(b(5)), mark: Ordinary },
            ],
        },
        BlockKind::AskId { prompt: PromptCode::parse("numero").unwrap(), received: Some(b(5)), skipped: Some(b(5)) },
    ];
    for other in others {
        assert_eq!(sensitive_count(main.clone(), (Sensitive, other), (Ordinary, team()), &s), 1);
    }
    // Réponse délicate archivée ou absente : seul le constat de la réponse.
    let mut archived = served();
    archived.responses = vec![(rid(1), ResponseUse::Archived)];
    assert_eq!(sensitive_count(main.clone(), (Sensitive, usable()), (Ordinary, team()), &archived), 0);
    let mut missing = served();
    missing.responses.clear();
    assert_eq!(sensitive_count(main, (Sensitive, usable()), (Ordinary, team()), &missing), 0);
    // Même règle dans un sous-parcours.
    let sub = FlowKind::Sub { exits: vec![Label::parse("Fini").unwrap()] };
    assert_eq!(sensitive_count(sub, (Sensitive, usable()), (Ordinary, team()), &s), 1);
}
