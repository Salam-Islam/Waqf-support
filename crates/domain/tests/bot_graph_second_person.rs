//! P5-T3c (V1, ADR 0019 §6, BOT §16) : changements à risque d'une mise en ligne, qui demandent l'accord d'une deuxième
//! personne. Textes inventés.

use domain::bot::graph::risk::Shown;
use domain::bot::graph::second_person::{SecondPerson, second_person};
use domain::bot::graph::{
    AnswerKind, AnswerName, Block, BlockId, BlockKind, Button, Flow, FlowId, FlowKind, Graph, Skip, Trigger,
};
use domain::bot::{Label, Message, Texts};
use domain::{Locale, ResponseId};

/// Langues servies, réponses citées, réponses officielles.
#[cfg(test)]
type Side<'a> = (&'a [Locale], &'a [(ResponseId, Vec<(Locale, String)>)], &'a [ResponseId]);

/// Une personne suffit.
#[cfg(test)]
const NONE: [&str; 0] = [];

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
fn l(code: &str) -> Locale {
    Locale::parse(code).unwrap()
}

#[cfg(test)]
fn b(n: u32) -> Option<BlockId> {
    BlockId::new(n).ok()
}

#[cfg(test)]
fn flow(id: u32, kind: FlowKind, blocks: Vec<(u32, BlockKind)>) -> Flow {
    let blocks = blocks.into_iter().map(|(n, kind)| Block { id: b(n).unwrap(), kind }).collect();
    Flow { id: FlowId::new(id).unwrap(), name: Label::parse("Parcours").unwrap(), kind, blocks }
}

#[cfg(test)]
fn say(text: &str, next: u32) -> BlockKind {
    BlockKind::Message { text: Texts::new(vec![(l("fr"), Message::parse(text).unwrap())]).unwrap(), next: b(next) }
}

#[cfg(test)]
fn on(lang: &str) -> FlowKind {
    FlowKind::Main(Trigger { channels: vec![], paths: vec![], locales: vec![l(lang)] })
}

/// Parcours à déclencheur (1 à 9), sous-parcours (20 à 29), parcours par défaut (30 à 39). `calls` : le parcours par
/// défaut appelle aussi le sous-parcours.
#[cfg(test)]
fn flows(main: BlockKind, sub: &str, calls: bool) -> Vec<Flow> {
    let id = FlowId::new(2).unwrap();
    let go = |next| BlockKind::GoTo { flow: id, exits: vec![b(next)] };
    let last = if calls { go(32) } else { say("Bonjour", 32) };
    vec![
        flow(1, on("fr"), vec![(1, BlockKind::Start { next: b(2) }), (2, main), (3, go(4)), (4, BlockKind::Team)]),
        flow(3, FlowKind::Default, vec![(30, BlockKind::Start { next: b(31) }), (31, last), (32, BlockKind::Team)]),
        flow(
            2,
            FlowKind::Sub { exits: vec![Label::parse("Suite").unwrap()] },
            vec![(20, BlockKind::Start { next: b(21) }), (21, say(sub, 22)), (22, BlockKind::SubEnd { exit: 0 })],
        ),
    ]
}

#[cfg(test)]
fn graph(flows: Vec<Flow>) -> Graph {
    Graph::new(flows).unwrap()
}

/// Raisons, en codes, du passage d'un graphe à l'autre.
#[cfg(test)]
fn of_graphs(before: Vec<Flow>, after: Vec<Flow>) -> Vec<&'static str> {
    let (before, after, languages) = (graph(before), graph(after), [l("fr")]);
    let shown = |graph| Shown { graph, languages: &languages, responses: &[], official: &[] };
    second_person(&shown(&before), &shown(&after)).into_iter().map(SecondPerson::as_str).collect()
}

/// Un texte, un ordre de blocs ou un nom changés : une personne suffit.
#[test]
fn ac_p5_t3_ordinary_change_needs_one_person() {
    let before = || flows(say("Un", 3), "Deux", false);
    assert_eq!(of_graphs(before(), before()), NONE);
    assert_eq!(of_graphs(before(), flows(say("Autre", 3), "Encore", false)), NONE);
}

#[test]
fn ac_p5_t3_risky_identifier_and_triggers() {
    let ask = |name: &str, skipped| question(name, b(3), b(skipped));
    let plain = || flows(say("Un", 3), "Deux", false);
    let asking = |code: &str, skipped| flows(ask(code, skipped), "Deux", false);
    assert_eq!(of_graphs(plain(), asking("Un", 3)), ["question"]);
    assert_eq!(of_graphs(asking("Un", 3), asking("Deux", 3)), ["question"]);
    assert_eq!(of_graphs(asking("Un", 3), asking("Un", 4)), ["question"]);
    // La retirer ne demande rien de plus au visiteur.
    assert_eq!(of_graphs(asking("Un", 3), plain()), NONE);

    let main = |id, block, lang: &str| {
        flow(id, on(lang), vec![(block, BlockKind::Start { next: b(block + 1) }), (block + 1, BlockKind::Team)])
    };
    let with = |extra: Vec<Flow>| extra.into_iter().chain(plain()).collect::<Vec<_>>();
    let (four, five) = (|| main(4, 40, "ar"), || main(5, 50, "en"));
    assert_eq!(of_graphs(plain(), with(vec![four()])), ["trigger"]);
    assert_eq!(of_graphs(with(vec![four()]), with(vec![main(4, 40, "tr")])), ["trigger"]);
    assert_eq!(of_graphs(with(vec![four(), five()]), with(vec![five(), four()])), ["trigger"]);
    assert_eq!(of_graphs(with(vec![four()]), plain()), ["trigger", "flow_removed"]);
}

/// Un sous-parcours modifié compte dès que deux parcours l'appellent, avant ou après ; supprimé, toujours.
#[test]
fn ac_p5_t3_risky_shared_flow() {
    let with = |sub: &str, calls| flows(say("Un", 3), sub, calls);
    assert_eq!(of_graphs(with("Deux", true), with("Trois", true)), ["shared_flow"]);
    assert_eq!(of_graphs(with("Deux", true), with("Trois", false)), ["shared_flow"]);
    assert_eq!(of_graphs(with("Deux", false), with("Trois", true)), ["shared_flow"]);
    assert_eq!(of_graphs(with("Deux", true), with("Deux", true)), NONE);
    let mut lone = with("Deux", false);
    lone.pop();
    for flow in &mut lone {
        flow.blocks.retain(|block| !matches!(block.kind, BlockKind::GoTo { .. }));
        for block in &mut flow.blocks {
            if let BlockKind::Message { next, .. } = &mut block.kind {
                *next = if flow.id.get() == 1 { b(4) } else { b(32) };
            }
        }
    }
    assert_eq!(of_graphs(with("Deux", false), lone), ["flow_removed"]);
}

#[test]
fn ac_p5_t3_risky_links_languages_and_official() {
    let g = graph(flows(say("Un", 3), "Deux", false));
    let id = |n: u8| ResponseId::parse(&format!("00000000-0000-4000-8000-00000000000{n}")).unwrap();
    let texts = |fr: &str, en: &str| vec![(id(1), vec![(l("fr"), fr.to_owned()), (l("en"), en.to_owned())])];
    let (fr, both, one) = ([l("fr")], [l("en"), l("fr")], [id(1)]);
    let found = |a: Side<'_>, z: Side<'_>| -> Vec<&'static str> {
        let shown = |(languages, responses, official)| Shown { graph: &g, languages, responses, official };
        second_person(&shown(a), &shown(z)).into_iter().map(SecondPerson::as_str).collect()
    };
    let old = texts("Voir [aide](https://a.example/x).", "Read");
    let moved = texts("Voir [aide](https://b.example/x).", "Read");
    let more = texts("Voir [aide](https://a.example/x) et [don](https://a.example/y).", "Read");
    let reworded = texts("Lire [aide](https://a.example/x).", "Read");
    let relabelled = texts("Voir [don](https://a.example/x).", "Read");
    assert_eq!(found((&fr, &old, &[]), (&fr, &relabelled, &[])), ["link"]);
    let bare = texts("Voir.", "Read");
    assert_eq!(found((&fr, &old, &[]), (&fr, &moved, &[])), ["link"]);
    assert_eq!(found((&fr, &old, &[]), (&fr, &more, &[])), ["link"]);
    assert_eq!(found((&fr, &[], &[]), (&fr, &old, &[])), ["link"]);
    assert_eq!(found((&fr, &old, &[]), (&fr, &reworded, &[])), NONE);
    assert_eq!(found((&fr, &old, &[]), (&fr, &bare, &[])), NONE);
    // Langue servie ajoutée ou retirée ; leur ordre ne compte pas.
    assert_eq!(found((&fr, &old, &[]), (&both, &old, &[])), ["language"]);
    assert_eq!(found((&both, &old, &[]), (&fr, &old, &[])), ["language"]);
    assert_eq!(found((&both, &old, &[]), (&[l("fr"), l("en")], &old, &[])), NONE);
    // Procédure officielle : texte touché, marque retirée ou posée, réponse retirée ; pas une langue non servie.
    assert_eq!(found((&fr, &old, &one), (&fr, &reworded, &one)), ["official"]);
    assert_eq!(found((&fr, &old, &one), (&fr, &old, &[])), ["official"]);
    assert_eq!(found((&fr, &old, &[]), (&fr, &old, &one)), ["official"]);
    assert_eq!(found((&fr, &old, &one), (&fr, &[], &[])), ["official"]);
    let unserved = texts("Voir [aide](https://a.example/x).", "See");
    assert_eq!(found((&fr, &old, &one), (&fr, &unserved, &one)), NONE);
}

/// Parcours par défaut : boutons (2) vers les blocs de `exits`, réponses (3) officielle, (4) et (5) ordinaires ;
/// `sub` : un sous-parcours en plus, appelé ou non, qui montre la réponse officielle.
#[cfg(test)]
fn menu(exits: [u32; 2], third: u8, sub: bool) -> Vec<Flow> {
    let r = |n: u8| ResponseId::parse(&format!("00000000-0000-4000-8000-00000000000{n}")).unwrap();
    let label = || Texts::new(vec![(l("fr"), Label::parse("Choix").unwrap())]).unwrap();
    let buttons = exits.map(|to| Button { label: label(), next: b(to) }).to_vec();
    let text = Texts::new(vec![(l("fr"), Message::parse("Quoi ?").unwrap())]).unwrap();
    let blocks = vec![
        (1, BlockKind::Start { next: b(6) }),
        (6, say("Bonjour", 2)),
        (2, BlockKind::Buttons { text, buttons }),
        (3, BlockKind::Answer(r(third))),
        (4, BlockKind::Answer(r(2))),
        (5, BlockKind::Answer(r(2))),
    ];
    let mut flows = vec![flow(1, FlowKind::Default, blocks)];
    if sub {
        let exits = vec![Label::parse("Suite").unwrap()];
        let blocks = vec![(20, BlockKind::Start { next: b(21) }), (21, BlockKind::Answer(r(1)))];
        flows.push(flow(2, FlowKind::Sub { exits }, blocks));
    }
    flows
}

/// La réponse officielle (1) garde son texte : c'est le chemin du visiteur qui change.
#[test]
fn ac_p5_t3_official_answer_rerouted() {
    let one = [ResponseId::parse("00000000-0000-4000-8000-000000000001").unwrap()];
    let of = |before: Vec<Flow>, after: Vec<Flow>| -> Vec<&'static str> {
        let (before, after, languages) = (graph(before), graph(after), [l("fr")]);
        let shown = |graph| Shown { graph, languages: &languages, responses: &[], official: &one };
        second_person(&shown(&before), &shown(&after)).into_iter().map(SecondPerson::as_str).collect()
    };
    let live = || menu([3, 4], 1, false);
    assert_eq!(of(live(), live()), NONE);
    // Bouton d'à côté : la procédure officielle garde son chemin.
    assert_eq!(of(live(), menu([3, 5], 1, false)), NONE);
    // Remplacée, et gardée dans un sous-parcours que rien n'appelle ; détournée ; boutons échangés.
    assert_eq!(of(live(), menu([3, 4], 2, true)), ["official"]);
    assert_eq!(of(live(), menu([4, 4], 1, false)), ["official"]);
    assert_eq!(of(live(), menu([4, 3], 1, false)), ["official"]);
    // Citée deux fois, un seul chemin changé ; premier pas détourné, loin d'elle.
    assert_eq!(of(menu([3, 3], 1, false), live()), ["official"]);
    let mut around = live();
    for block in around.iter_mut().flat_map(|f| &mut f.blocks) {
        if block.id.get() == 1 {
            block.kind = BlockKind::Start { next: b(4) };
        }
    }
    assert_eq!(of(live(), around), ["official"]);
    // Un sous-parcours que rien n'appelle ne montre rien au public.
    assert_eq!(of(live(), menu([3, 4], 1, true)), NONE);
}

/// La procédure officielle dans un sous-parcours : ne plus l'appeler change son chemin.
#[test]
fn ac_p5_t3_official_answer_behind_sub_flow() {
    let r = |n: u8| ResponseId::parse(&format!("00000000-0000-4000-8000-00000000000{n}")).unwrap();
    let official = [r(1)];
    let calling = |target: u32, shown: u8| {
        let sub = |id: u32, response| {
            let exits = vec![Label::parse("Suite").unwrap()];
            let blocks = vec![
                (id * 10, BlockKind::Start { next: b(id * 10 + 1) }),
                (id * 10 + 1, BlockKind::Answer(r(response))),
            ];
            flow(id, FlowKind::Sub { exits }, blocks)
        };
        let go = BlockKind::GoTo { flow: FlowId::new(target).unwrap(), exits: vec![b(3)] };
        let main = vec![(1, BlockKind::Start { next: b(2) }), (2, go), (3, BlockKind::Team)];
        graph(vec![flow(1, FlowKind::Default, main), sub(2, 1), sub(3, shown)])
    };
    let of = |before: &Graph, after: &Graph| -> Vec<&'static str> {
        let languages = [l("fr")];
        let shown = |graph| Shown { graph, languages: &languages, responses: &[], official: &official };
        second_person(&shown(before), &shown(after)).into_iter().map(SecondPerson::as_str).collect()
    };
    assert_eq!(of(&calling(2, 2), &calling(3, 2)), ["official"]);
    assert_eq!(of(&calling(2, 2), &calling(2, 3)), NONE);
}

/// Un sous-parcours partagé remplacé par une copie, ou qui perd un appel, compte comme modifié ; un nouveau chemin vers
/// une demande d'identifiant compte comme une demande.
#[test]
fn ac_p5_t3_shared_flow_copied_and_prompt_reached() {
    let live = || flows(say("Un", 3), "Deux", true);
    let mut copied = live();
    let two = FlowId::new(2).unwrap();
    let mut copy = copied.iter().find(|f| f.id == two).unwrap().clone();
    copy.id = FlowId::new(9).unwrap();
    for block in &mut copy.blocks {
        block.id = b(block.id.get() + 70).unwrap();
        match &mut block.kind {
            BlockKind::Start { next } | BlockKind::Message { next, .. } => *next = b(next.unwrap().get() + 70),
            _ => {}
        }
    }
    copied.push(copy);
    for block in copied.iter_mut().flat_map(|f| &mut f.blocks) {
        if let BlockKind::GoTo { flow, .. } = &mut block.kind {
            *flow = FlowId::new(9).unwrap();
        }
    }
    assert_eq!(of_graphs(live(), copied), ["shared_flow"]);
    assert_eq!(of_graphs(live(), flows(say("Un", 3), "Deux", false)), ["shared_flow"]);

    let ask = question("Numéro", b(4), b(4));
    let asking = |first: u32| {
        let blocks =
            vec![(1, BlockKind::Start { next: b(first) }), (2, say("Un", 3)), (3, ask.clone()), (4, BlockKind::Team)];
        vec![flow(1, FlowKind::Default, blocks)]
    };
    assert_eq!(of_graphs(asking(2), asking(3)), ["question"]);
    assert_eq!(of_graphs(asking(4), asking(2)), ["question"]);
    assert_eq!(of_graphs(asking(2), asking(4)), NONE);
}
