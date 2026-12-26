//! P5-T1e1 : graphe du bot et règles « bien formé » (ADR 0019, BOT §16, AC-BOT-9). Un graphe qui ne les tient pas ne
//! peut pas être construit, quel que soit le chemin (écran, requête forgée, import). Textes inventés.

use domain::bot::graph::Filing;
use domain::bot::graph::{
    AnswerKind, AnswerName, Block, BlockId, BlockKind, Button, Channel, Depth, Flow, FlowId, FlowKind, Graph,
    GraphError, PathPrefix, Skip, Trigger,
};
use domain::bot::{Label, Message, Texts};
use domain::{Locale, ResponseId, TagId, limits};

/// Question d'un texte court, sans intitulé ni mot de remplacement.
#[cfg(test)]
fn question(name: &str, received: Option<BlockId>, skipped: Option<BlockId>) -> BlockKind {
    BlockKind::Question {
        name: AnswerName::parse(name).unwrap(),
        answer: AnswerKind::ShortText,
        text: Texts::new(vec![]).unwrap(),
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
fn b(n: u32) -> BlockId {
    BlockId::new(n).unwrap()
}

#[cfg(test)]
fn f(n: u32) -> FlowId {
    FlowId::new(n).unwrap()
}

#[cfg(test)]
fn name(text: &str) -> Label {
    Label::parse(text).unwrap()
}

#[cfg(test)]
fn text(t: &str) -> Texts<Message> {
    Texts::new(vec![(fr(), Message::parse(t).unwrap())]).unwrap()
}

#[cfg(test)]
fn block(n: u32, kind: BlockKind) -> Block {
    Block { id: b(n), kind }
}

#[cfg(test)]
fn start(n: u32, next: u32) -> Block {
    block(n, BlockKind::Start { next: Some(b(next)) })
}

#[cfg(test)]
fn message(n: u32, next: Option<u32>) -> Block {
    block(n, BlockKind::Message { text: text("Bonjour."), next: next.map(b) })
}

#[cfg(test)]
fn team(n: u32) -> Block {
    block(n, BlockKind::Team)
}

#[cfg(test)]
fn buttons(n: u32, targets: &[Option<u32>]) -> Block {
    let label = Texts::new(vec![(fr(), name("Choix"))]).unwrap();
    let buttons = targets.iter().map(|t| Button { label: label.clone(), next: t.map(b) }).collect();
    block(n, BlockKind::Buttons { text: text("Que voulez-vous ?"), buttons })
}

#[cfg(test)]
fn flow(id: u32, kind: FlowKind, blocks: Vec<Block>) -> Flow {
    Flow { id: f(id), name: name("Parcours"), kind, blocks }
}

#[cfg(test)]
fn site() -> FlowKind {
    FlowKind::Main(Trigger { channels: vec![Channel::Site], paths: vec![], locales: vec![fr()] })
}

/// Une chaîne Début → Message × (`len` − 2) → Équipe, numérotée à partir de `first` : `len` blocs sur la marche.
#[cfg(test)]
fn chain(first: u32, len: u32) -> Vec<Block> {
    let mut blocks = vec![start(first, first + 1)];
    for n in first + 1..first + len - 1 {
        blocks.push(message(n, Some(n + 1)));
    }
    blocks.push(team(first + len - 1));
    blocks
}

#[test]
fn ac_p5_t1_graph_cycle_refused() {
    // Début → 2 → 3 → 2 : boucle.
    let looped = vec![start(1, 2), message(2, Some(3)), message(3, Some(2))];
    assert_eq!(Graph::new(vec![flow(1, site(), looped)]), Err(GraphError::Cycle(f(1))));
    // Un bloc qui se vise lui-même, même hors de toute marche depuis le Début.
    let selfish = vec![start(1, 2), team(2), message(3, Some(3))];
    assert_eq!(Graph::new(vec![flow(1, site(), selfish)]), Err(GraphError::Cycle(f(1))));
    // Boucle par une des sorties d'un bloc Boutons.
    let by_button = vec![start(1, 2), buttons(2, &[Some(3), Some(4)]), team(3), message(4, Some(2))];
    assert_eq!(Graph::new(vec![flow(1, site(), by_button)]), Err(GraphError::Cycle(f(1))));
    // Un bloc à deux entrées n'est pas une boucle.
    let diamond = vec![start(1, 2), buttons(2, &[Some(3), Some(4)]), message(3, Some(4)), team(4)];
    let graph = Graph::new(vec![flow(1, site(), diamond)]).unwrap();
    assert_eq!(graph.depth(f(1)), Some(depth(2, 4)));
}

#[test]
fn ac_p5_t1_graph_cross_flow_link_refused() {
    let other = flow(2, FlowKind::Default, chain(10, 2));
    let crossing = vec![start(1, 2), message(2, Some(11))];
    assert_eq!(Graph::new(vec![flow(1, site(), crossing), other.clone()]), Err(GraphError::CrossFlow(b(2))));
    let dangling = vec![start(1, 2), message(2, Some(99))];
    assert_eq!(Graph::new(vec![flow(1, site(), dangling), other.clone()]), Err(GraphError::UnknownLink(b(2))));
    let to_start = vec![start(1, 2), message(2, Some(1))];
    assert_eq!(Graph::new(vec![flow(1, site(), to_start), other]), Err(GraphError::LinkToStart(b(2))));
    // Le Début d'un sous-parcours non plus.
    let sub = flow(5, FlowKind::Sub { exits: vec![name("Fini")] }, vec![start(50, 51), message(51, Some(50))]);
    assert_eq!(Graph::new(vec![sub]), Err(GraphError::LinkToStart(b(51))));
}

#[cfg(test)]
fn depth(screens: usize, blocks: usize) -> Depth {
    Depth { screens, blocks, questions: 0 }
}

/// Un sous-parcours 9 fait d'un Début (100), de messages et d'une fin : `len` blocs.
#[cfg(test)]
fn quiet_sub(len: u32) -> Flow {
    let mut blocks = chain(100, len);
    blocks.pop();
    blocks.push(block(99 + len, BlockKind::SubEnd { exit: 0 }));
    flow(9, FlowKind::Sub { exits: vec![name("Fini")] }, blocks)
}

/// Une chaîne de `len` blocs dont le dernier est « Aller à » 9, puis l'Équipe.
#[cfg(test)]
fn caller(len: u32) -> Flow {
    let mut blocks = chain(1, len);
    let last = blocks.pop().unwrap();
    blocks.push(block(last.id.get(), BlockKind::GoTo { flow: f(9), exits: vec![Some(b(500))] }));
    blocks.push(team(500));
    flow(1, site(), blocks)
}

#[test]
fn ac_p5_t1_graph_depth_refused() {
    let max = u32::try_from(limits::BOT_PATH_BLOCKS_MAX).unwrap();
    let graph = Graph::new(vec![flow(1, site(), chain(1, max))]).unwrap();
    assert_eq!(graph.depth(f(1)), Some(depth(1, limits::BOT_PATH_BLOCKS_MAX)));
    assert_eq!(graph.depth(f(2)), None);
    assert_eq!(Graph::new(vec![flow(1, site(), chain(1, max + 1))]), Err(GraphError::TooManyPathBlocks(f(1))));
    // Sous-parcours dépliés : « Aller à » compte pour la marche du sous-parcours sans son Début. Ici : Début, 34 messages,
    // Aller à (= 4 blocs du sous-parcours : 3 messages et la fin), Équipe = 40.
    let graph = Graph::new(vec![caller(36), quiet_sub(5)]).unwrap();
    assert_eq!((graph.depth(f(1)), graph.depth(f(9))), (Some(depth(1, 40)), Some(depth(0, 5))));
    assert_eq!(Graph::new(vec![caller(37), quiet_sub(5)]), Err(GraphError::TooManyPathBlocks(f(1))));
    // Sous-parcours absent : « Aller à » compte pour un bloc ; un appel sans sortie est refusé.
    assert_eq!(Graph::new(vec![caller(max - 1)]).map(|g| g.depth(f(1))), Ok(Some(depth(1, 40))));
    assert_eq!(Graph::new(vec![caller(max)]), Err(GraphError::TooManyPathBlocks(f(1))));
    let empty = vec![start(1, 2), block(2, BlockKind::GoTo { flow: f(9), exits: vec![] })];
    assert_eq!(Graph::new(vec![flow(1, site(), empty)]), Err(GraphError::Exits(b(2))));
    // Un sous-parcours trop profond est refusé pour lui-même.
    assert_eq!(Graph::new(vec![quiet_sub(max + 1)]), Err(GraphError::TooManyPathBlocks(f(9))));
    // Une chaîne non atteinte depuis le Début ne compte pas (constat « prêt »), même plus longue que la limite.
    let mut unreached = chain(1, 2);
    unreached.extend(chain(100, max + 5).into_iter().skip(1));
    assert_eq!(Graph::new(vec![flow(1, site(), unreached)]).map(|g| g.depth(f(1))), Ok(Some(depth(1, 2))));
}

/// Début (`first`) → `menus` blocs Boutons à la suite, chaque bouton menant au suivant → `end`.
#[cfg(test)]
fn menus(first: u32, menus: u32, end: BlockKind) -> Vec<Block> {
    let mut blocks = vec![start(first, first + 1)];
    blocks.extend((first + 1..=first + menus).map(|n| buttons(n, &[Some(n + 1), Some(n + 1)])));
    blocks.push(block(first + menus + 1, end));
    blocks
}

/// Le visiteur ressent des écrans, pas des blocs : 12 au plus sur un chemin, l'Équipe comprise (ADR 0027 §10).
#[test]
fn ac_p5_t15_path_counts_screens() {
    let graph = |blocks| Graph::new(vec![flow(1, site(), blocks)]).map(|g| g.depth(f(1)));
    assert_eq!(graph(menus(1, 11, BlockKind::Team)), Ok(Some(depth(12, 13))));
    assert_eq!(graph(menus(1, 12, BlockKind::Team)), Err(GraphError::TooManyScreens(f(1))));
    // Message et Marquer s'affichent avec l'écran suivant, ou pas du tout : aucun écran de plus.
    let tag = domain::TagId::parse("0193b5f0-0000-7000-8000-000000000002").unwrap();
    let mut long = menus(1, 11, BlockKind::Mark { set: Filing::Tag(tag), next: Some(b(14)) });
    long.extend([message(14, Some(15)), team(15)]);
    assert_eq!(graph(long), Ok(Some(depth(12, 15))));
    // Réponse et question sont des écrans.
    let answer = BlockKind::Answer(domain::ResponseId::parse("0193b5f0-0000-7000-8000-000000000001").unwrap());
    let ask = question("Numéro", Some(b(3)), None);
    assert_eq!(
        graph(vec![start(1, 2), block(2, ask), block(3, answer)]),
        Ok(Some(Depth { questions: 1, ..depth(2, 3) }))
    );
    // La plus longue marche en écrans et celle en blocs peuvent être deux chemins différents : chacune a sa borne.
    let forked = vec![
        start(1, 2),
        buttons(2, &[Some(3), Some(4)]),
        buttons(3, &[Some(7), Some(7)]),
        message(4, Some(5)),
        message(5, Some(6)),
        message(6, Some(7)),
        team(7),
    ];
    assert_eq!(graph(forked), Ok(Some(depth(3, 6))));
}

/// Les écrans d'un sous-parcours comptent dans chaque parcours qui l'appelle.
#[test]
fn ac_p5_t15_path_screens_unfold_sub_flows() {
    let sub = |n| flow(9, FlowKind::Sub { exits: vec![name("Fini")] }, menus(100, n, BlockKind::SubEnd { exit: 0 }));
    let main = |n| {
        let mut blocks = menus(1, n, BlockKind::GoTo { flow: f(9), exits: vec![Some(b(50))] });
        blocks.push(team(50));
        flow(1, site(), blocks)
    };
    let graph = Graph::new(vec![main(6), sub(5)]).unwrap();
    assert_eq!((graph.depth(f(1)), graph.depth(f(9))), (Some(depth(12, 14)), Some(depth(5, 7))));
    assert_eq!(Graph::new(vec![main(7), sub(5)]), Err(GraphError::TooManyScreens(f(1))));
    assert_eq!(Graph::new(vec![main(1), sub(13)]), Err(GraphError::TooManyScreens(f(9))));
    // Absent, il n'ajoute aucun écran.
    assert_eq!(Graph::new(vec![main(11)]).map(|g| g.depth(f(1))), Ok(Some(depth(12, 14))));
}

#[test]
fn ac_p5_t1_graph_shape_refused() {
    let ok = |blocks| Graph::new(vec![flow(1, site(), blocks)]);
    // Début en premier, et lui seul.
    assert_eq!(ok(vec![team(2), start(1, 2)]), Err(GraphError::Start(f(1))));
    assert_eq!(ok(vec![start(1, 2), start(3, 2), team(2)]), Err(GraphError::Start(f(1))));
    assert_eq!(ok(vec![]), Err(GraphError::Start(f(1))));
    // Identifiants uniques dans tout le bot.
    assert_eq!(ok(vec![start(1, 2), team(2), team(2)]), Err(GraphError::DuplicateBlock(b(2))));
    let twice = Graph::new(vec![flow(1, site(), chain(1, 2)), flow(1, FlowKind::Default, chain(5, 2))]);
    assert_eq!(twice, Err(GraphError::DuplicateFlow(f(1))));
    let shared = Graph::new(vec![flow(1, site(), chain(1, 2)), flow(2, FlowKind::Default, chain(2, 2))]);
    assert_eq!(shared, Err(GraphError::DuplicateBlock(b(2))));
    // Boutons : de 2 à 9 sorties.
    for (count, accepted) in [(1, false), (2, true), (9, true), (10, false)] {
        let targets: Vec<Option<u32>> = vec![Some(3); count];
        let result = ok(vec![start(1, 2), buttons(2, &targets), team(3)]);
        assert_eq!(result.is_ok(), accepted, "{count} boutons");
        if !accepted {
            assert_eq!(result, Err(GraphError::Buttons(b(2))));
        }
    }
    // Parcours par défaut : un seul, après tous les parcours à déclencheur.
    let default = |id, first| flow(id, FlowKind::Default, chain(first, 2));
    assert_eq!(Graph::new(vec![default(1, 1), flow(2, site(), chain(5, 2))]), Err(GraphError::DefaultMisplaced(f(2))));
    assert_eq!(Graph::new(vec![default(1, 1), default(2, 5)]), Err(GraphError::DefaultMisplaced(f(2))));
    let sub = flow(
        3,
        FlowKind::Sub { exits: vec![name("Fini")] },
        vec![start(8, 9), block(9, BlockKind::SubEnd { exit: 0 })],
    );
    assert!(Graph::new(vec![flow(2, site(), chain(5, 2)), default(1, 1), sub]).is_ok());
}

#[test]
fn ac_p5_t1_graph_sub_flows_one_level() {
    let sub = |id, exits: usize, end: usize| {
        let names = (0..exits).map(|_| name("Sortie")).collect();
        flow(
            id,
            FlowKind::Sub { exits: names },
            vec![start(100 + id, 101 + id), block(101 + id, BlockKind::SubEnd { exit: end })],
        )
    };
    let call = |target: u32, exits: usize| {
        let mut blocks =
            vec![start(1, 2), block(2, BlockKind::GoTo { flow: f(target), exits: vec![Some(b(3)); exits] })];
        blocks.push(team(3));
        flow(1, site(), blocks)
    };
    assert!(Graph::new(vec![call(5, 1), sub(5, 1, 0)]).is_ok());
    // Sorties : le nombre du sous-parcours, de 1 à 9 ; une fin vise une sortie déclarée.
    assert_eq!(Graph::new(vec![call(5, 2), sub(5, 1, 0)]), Err(GraphError::Exits(b(2))));
    assert_eq!(Graph::new(vec![call(5, 1), sub(5, 1, 1)]), Err(GraphError::Exits(b(106))));
    assert_eq!(Graph::new(vec![call(5, 1), sub(5, 0, 0)]), Err(GraphError::SubExits(f(5))));
    assert!(Graph::new(vec![call(5, 9), sub(5, 9, 8)]).is_ok());
    assert_eq!(Graph::new(vec![call(5, 10), sub(5, 10, 0)]), Err(GraphError::SubExits(f(5))));
    // Sous-parcours encore absent : la vérification « prêt » le signalera ; de 1 à 9 suites.
    assert!(Graph::new(vec![call(5, 3)]).is_ok());
    assert!(Graph::new(vec![call(5, 9)]).is_ok());
    assert_eq!(Graph::new(vec![call(5, 10)]), Err(GraphError::Exits(b(2))));
    // Un seul niveau : un sous-parcours n'appelle rien ; « Aller à » vise un sous-parcours ; une fin n'est que dans un
    // sous-parcours.
    let nested = flow(
        5,
        FlowKind::Sub { exits: vec![name("Fini")] },
        vec![
            start(205, 206),
            block(206, BlockKind::GoTo { flow: f(6), exits: vec![Some(b(207))] }),
            block(207, BlockKind::SubEnd { exit: 0 }),
        ],
    );
    assert_eq!(Graph::new(vec![call(5, 1), nested, sub(6, 1, 0)]), Err(GraphError::Call(b(206))));
    let main = flow(5, FlowKind::Default, chain(105, 2));
    assert_eq!(Graph::new(vec![call(5, 1), main]), Err(GraphError::Call(b(2))));
    let stray = vec![start(1, 2), block(2, BlockKind::SubEnd { exit: 0 })];
    assert_eq!(Graph::new(vec![flow(1, site(), stray)]), Err(GraphError::Exits(b(2))));
}

#[test]
fn ac_p5_t1_graph_sizes_bounded() {
    let per_flow = u32::try_from(limits::BOT_FLOW_BLOCKS_MAX).unwrap();
    // Un parcours plein : Début vers une Équipe, le reste des blocs en « Équipe » isolés (un bloc non atteint est un
    // constat « prêt », pas « bien formé »).
    let full = |id: u32, first: u32, count: u32| {
        let mut blocks = vec![start(first, first + 1), team(first + 1)];
        blocks.extend((first + 2..first + count).map(team));
        flow(id, if id == 1 { site() } else { FlowKind::Default }, blocks)
    };
    assert!(Graph::new(vec![full(1, 1, per_flow)]).is_ok());
    assert_eq!(Graph::new(vec![full(1, 1, per_flow + 1)]), Err(GraphError::FlowBlocks(f(1))));
    // 600 blocs au plus dans le bot : quatre parcours plus un de 2 blocs, 600 passent, 601 sont refusés.
    let bot = |first_size: u32| {
        let mut flows = vec![full(1, 1000, first_size)];
        flows.extend((2..=4).map(|i| full(i, i * 1000, per_flow)));
        flows.push(full(5, 9000, 2));
        for flow in &mut flows {
            flow.kind = site();
        }
        Graph::new(flows)
    };
    assert!(bot(per_flow - 2).is_ok());
    assert_eq!(bot(per_flow - 1), Err(GraphError::TooManyBlocks));
    // 20 parcours et sous-parcours au plus.
    let flows = |count: u32| {
        Graph::new(
            (1..=count)
                .map(|i| full(i, i * 10, 2))
                .map(|mut fl| {
                    fl.kind = site();
                    fl
                })
                .collect(),
        )
    };
    assert!(flows(u32::try_from(limits::BOT_FLOWS_MAX).unwrap()).is_ok());
    assert_eq!(flows(u32::try_from(limits::BOT_FLOWS_MAX).unwrap() + 1), Err(GraphError::TooManyFlows));
}

#[test]
fn ac_p5_t1_graph_trigger_and_blocks_parsed() {
    // Préfixe de chemin : commence par « / », caractères sûrs, longueur bornée.
    for good in ["/", "/aide", "/fr/aide-en-ligne_2.html"] {
        assert_eq!(PathPrefix::parse(good).unwrap().as_str(), good);
    }
    let long = format!("/{}", "a".repeat(limits::BOT_TRIGGER_PATH_MAX_CHARS));
    for bad in ["", "aide", "/a b", "/a?b=1", "/a#b", "//hôte", "/a/../b", "/./a", "/a/..", long.as_str()] {
        assert!(PathPrefix::parse(bad).is_err(), "{bad}");
    }
    assert!(PathPrefix::parse(long.get(..limits::BOT_TRIGGER_PATH_MAX_CHARS).unwrap()).is_ok());
    // Au plus 10 préfixes, sans doublon.
    let paths = |n: usize| (0..n).map(|i| PathPrefix::parse(&format!("/p{i}")).unwrap()).collect::<Vec<_>>();
    let with = |paths| FlowKind::Main(Trigger { channels: vec![], paths, locales: vec![] });
    assert!(Graph::new(vec![flow(1, with(paths(limits::BOT_TRIGGER_PATHS_MAX)), chain(1, 2))]).is_ok());
    let many = Graph::new(vec![flow(1, with(paths(limits::BOT_TRIGGER_PATHS_MAX + 1)), chain(1, 2))]);
    assert_eq!(many, Err(GraphError::Trigger(f(1))));
    // Le numéro d'un parcours se relit tel quel (fichier d'échange, P5-T2e).
    assert_eq!([f(1).get(), f(7).get()], [1, 7]);
    let twice = vec![PathPrefix::parse("/a").unwrap(), PathPrefix::parse("/a").unwrap()];
    assert_eq!(Graph::new(vec![flow(1, with(twice), chain(1, 2))]), Err(GraphError::Trigger(f(1))));
    let channels =
        FlowKind::Main(Trigger { channels: vec![Channel::App, Channel::App], paths: vec![], locales: vec![] });
    assert_eq!(Graph::new(vec![flow(1, channels, chain(1, 2))]), Err(GraphError::Trigger(f(1))));
    let locales = FlowKind::Main(Trigger { channels: vec![], paths: vec![], locales: vec![fr(), fr()] });
    assert_eq!(Graph::new(vec![flow(1, locales, chain(1, 2))]), Err(GraphError::Trigger(f(1))));
    // Au plus `BOT_LANGUAGES_MAX` langues (la vérification des doublons reste bornée).
    let codes: Vec<Locale> = (b'a'..=b'z')
        .flat_map(|x| (b'a'..=b'z').map(move |y| Locale::parse(&format!("{}{}", x as char, y as char)).unwrap()))
        .collect();
    let languages = |n: usize| {
        FlowKind::Main(Trigger { channels: vec![], paths: vec![], locales: codes.iter().take(n).copied().collect() })
    };
    assert!(Graph::new(vec![flow(1, languages(limits::BOT_LANGUAGES_MAX), chain(1, 2))]).is_ok());
    let many = Graph::new(vec![flow(1, languages(limits::BOT_LANGUAGES_MAX + 1), chain(1, 2))]);
    assert_eq!(many, Err(GraphError::Trigger(f(1))));
    // Question, Réponse et Marquer.
    let response = ResponseId::parse("0193b5f0-0000-7000-8000-0000000000a1").unwrap();
    let tag = TagId::parse("0193b5f0-0000-7000-8000-0000000000b1").unwrap();
    let blocks = vec![
        start(1, 2),
        block(2, BlockKind::Mark { set: Filing::Tag(tag), next: Some(b(3)) }),
        block(3, question("Numéro", Some(b(4)), Some(b(5)))),
        block(4, BlockKind::Answer(response)),
        team(5),
    ];
    let graph = Graph::new(vec![flow(1, site(), blocks)]).unwrap();
    assert_eq!(graph.flows().len(), 1);
    assert_eq!(graph.depth(f(1)), Some(Depth { questions: 1, ..depth(2, 4) }));
    // Identifiants : zéro refusé.
    assert!(BlockId::new(0).is_err() && FlowId::new(0).is_err());
}
