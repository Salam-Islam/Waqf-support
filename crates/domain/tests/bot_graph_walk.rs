//! P5-T1e4a : choix du parcours (AC-BOT-11, fonction unique aussi utilisée par « Qui voit quoi ? ») et marche du
//! visiteur dans le graphe (BOT §3 et §16) : écrans, boutons fixes ajoutés par le moteur, sous-parcours, jamais
//! d'impasse. Textes inventés.

use domain::bot::graph::Filing;
use domain::bot::graph::walk::{Arrival, At, Origin, Screen, Tap, Visit, choose, offers, start, step};
use domain::bot::graph::{
    AnswerKind, AnswerName, Block, BlockId, BlockKind, Button, Channel, Flow, FlowId, FlowKind, Graph, PathPrefix,
    Skip, Trigger, VisitPage,
};
use domain::bot::{Label, Message, Texts};
use domain::{Locale, ResponseId, TagId, limits};
use proptest::prelude::*;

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
fn name(t: &str) -> Label {
    Label::parse(t).unwrap()
}

#[cfg(test)]
fn text() -> Texts<Message> {
    Texts::new(vec![(fr(), Message::parse("Bonjour.").unwrap())]).unwrap()
}

#[cfg(test)]
fn block(n: u32, kind: BlockKind) -> Block {
    Block { id: b(n), kind }
}

#[cfg(test)]
fn begin(n: u32, next: Option<u32>) -> Block {
    block(n, BlockKind::Start { next: next.map(b) })
}

#[cfg(test)]
fn buttons(n: u32, targets: &[Option<u32>]) -> Block {
    let label = Texts::new(vec![(fr(), name("Choix"))]).unwrap();
    let buttons = targets.iter().map(|t| Button { label: label.clone(), next: t.map(b) }).collect();
    block(n, BlockKind::Buttons { text: text(), buttons })
}

#[cfg(test)]
fn answer(n: u32) -> Block {
    block(n, BlockKind::Answer(ResponseId::parse("0193b5f0-0000-7000-8000-000000000001").unwrap()))
}

#[cfg(test)]
fn at(flow: u32, block: u32, call: Option<u32>) -> At {
    At { flow: f(flow), block: b(block), call: call.map(b) }
}

#[cfg(test)]
fn trigger(channels: Vec<Channel>, paths: &[&str], locales: Vec<Locale>) -> FlowKind {
    let paths = paths.iter().map(|p| PathPrefix::parse(p).unwrap()).collect();
    FlowKind::Main(Trigger { channels, paths, locales })
}

#[cfg(test)]
fn flow(id: u32, kind: FlowKind, blocks: Vec<Block>) -> Flow {
    Flow { id: f(id), name: name("Parcours"), kind, blocks }
}

#[cfg(test)]
/// Parcours 1 (site, /aide) : Début 1 → Message 2 → Marquer 3 → Boutons 4 → (Réponse 5 | Aller à 6 → sous-parcours 9
/// → (Équipe 7 | Réponse 8)). Parcours 2 (défaut) : Début 10 → Aller à 11 → sous-parcours 9 → (Équipe 12 | Boutons 13
/// sans suite). Sous-parcours 9 : Début 90 → Identifiant 91 → (reçu : Fin 0 en 92 | passer : Fin 1 en 93).
fn sample() -> Graph {
    let tag = TagId::parse("0193b5f0-0000-7000-8000-0000000000b1").unwrap();
    Graph::new(vec![
        flow(
            1,
            trigger(vec![Channel::Site], &["/aide"], vec![]),
            vec![
                begin(1, Some(2)),
                block(2, BlockKind::Message { text: text(), next: Some(b(3)) }),
                block(3, BlockKind::Mark { set: Filing::Tag(tag), next: Some(b(4)) }),
                buttons(4, &[Some(5), Some(6)]),
                answer(5),
                block(6, BlockKind::GoTo { flow: f(9), exits: vec![Some(b(7)), Some(b(8))] }),
                block(7, BlockKind::Team),
                answer(8),
            ],
        ),
        flow(
            2,
            FlowKind::Default,
            vec![
                begin(10, Some(11)),
                block(11, BlockKind::GoTo { flow: f(9), exits: vec![Some(b(12)), Some(b(13))] }),
                block(12, BlockKind::Team),
                buttons(13, &[None, None]),
            ],
        ),
        flow(
            9,
            FlowKind::Sub { exits: vec![name("Reçu"), name("Passé")] },
            vec![
                begin(90, Some(91)),
                block(91, question("Numéro", Some(b(92)), Some(b(93)))),
                block(92, BlockKind::SubEnd { exit: 0 }),
                block(93, BlockKind::SubEnd { exit: 1 }),
            ],
        ),
    ])
    .unwrap()
}

#[cfg(test)]
fn arrive(screen: Screen, passed: &[u32]) -> Arrival {
    Arrival { screen, passed: passed.iter().map(|n| b(*n)).collect() }
}

#[test]
fn ac_p5_t1_graph_walk_flow_chosen_by_trigger() {
    let visit = |channel, page: Option<&str>, locale: &str| Visit {
        channel,
        page: page.map(|p| VisitPage::read(p).unwrap()),
        locale: Locale::parse(locale).unwrap(),
    };
    let graph = sample();
    // Premier parcours non arrêté dont le déclencheur correspond, sinon le défaut, sinon le formulaire (None).
    assert_eq!(choose(&graph, &[], &visit(Channel::Site, Some("/aide/compte"), "fr")), Some(f(1)));
    assert_eq!(choose(&graph, &[], &visit(Channel::Site, Some("/aide"), "ar")), Some(f(1)));
    assert_eq!(choose(&graph, &[], &visit(Channel::Site, Some("/aidex"), "fr")), Some(f(2)));
    assert_eq!(choose(&graph, &[], &visit(Channel::Site, None, "fr")), Some(f(2)));
    assert_eq!(choose(&graph, &[], &visit(Channel::App, Some("/aide"), "fr")), Some(f(2)));
    assert_eq!(choose(&graph, &[f(1)], &visit(Channel::Site, Some("/aide"), "fr")), Some(f(2)));
    assert_eq!(choose(&graph, &[f(1), f(2)], &visit(Channel::Site, Some("/aide"), "fr")), None);
    // Langue et ordre de priorité ; un sous-parcours n'est jamais choisi.
    let narrow = flow(3, trigger(vec![], &[], vec![fr()]), vec![begin(30, Some(31)), block(31, BlockKind::Team)]);
    let wide = flow(4, trigger(vec![], &[], vec![]), vec![begin(40, Some(41)), block(41, BlockKind::Team)]);
    let sub = flow(
        5,
        FlowKind::Sub { exits: vec![name("Fin")] },
        vec![begin(50, Some(51)), block(51, BlockKind::SubEnd { exit: 0 })],
    );
    let graph = Graph::new(vec![sub, narrow, wide]).unwrap();
    assert_eq!(choose(&graph, &[], &visit(Channel::App, None, "fr")), Some(f(3)));
    assert_eq!(choose(&graph, &[], &visit(Channel::App, None, "ar")), Some(f(4)));
    assert_eq!(choose(&graph, &[f(4)], &visit(Channel::App, None, "ar")), None);
}

/// Parcours 3 (chemins donnés), puis parcours 4 par défaut : le parcours choisi pour l'adresse `page`.
#[cfg(test)]
fn chosen(paths: &[&str], page: &str) -> Option<FlowId> {
    let team = |start: u32| vec![begin(start, Some(start + 1)), block(start + 1, BlockKind::Team)];
    let graph =
        Graph::new(vec![flow(3, trigger(vec![], paths, vec![]), team(30)), flow(4, FlowKind::Default, team(40))])
            .unwrap();
    choose(&graph, &[], &Visit { channel: Channel::Site, page: VisitPage::read(page), locale: fr() })
}

#[test]
fn ac_p5_t1_graph_walk_unreadable_page_keeps_its_section() {
    // Titre arabe (encodé ou non), signes hors de la liste, paramètres, ancre, page très longue : la partie lisible.
    let long = &format!("/ar/{}", "a".repeat(limits::BOT_TRIGGER_PATH_MAX_CHARS * 2));
    for page in
        ["/ar/%D8%A7%D9%84", "/ar/الصلاة", "/ar/~x", "/ar/a+b", "/ar/@x,y/z", "/ar?q=1", "/ar/#h", "/ar//x", long]
    {
        assert_eq!(chosen(&["/ar"], page), Some(f(3)), "{page}");
        assert_eq!(chosen(&["/fr", "/aide"], page), Some(f(4)), "{page}");
    }
    // Un préfixe écrit avec sa barre finale prend aussi ; la partie illisible ne compte jamais comme lue.
    assert_eq!(chosen(&["/ar/"], "/ar/%D8%A7"), Some(f(3)));
    assert_eq!(chosen(&["/ar/"], long), Some(f(3)));
    assert_eq!(chosen(&["/"], "/%D8%A7"), Some(f(3)));
    assert_eq!(chosen(&["/ar/x"], "/ar/%D8%A7/x"), Some(f(4)));
    assert_eq!(chosen(&["/ar"], "/ar%D8%A7"), Some(f(4)));
    assert_eq!(chosen(&["/ar"], "/?p=/ar"), Some(f(4)));
    // Bornes exactes : un préfixe de la longueur maximale, seul, suivi d'un segment ou d'un caractère de plus.
    let full = format!("/{}", "a".repeat(limits::BOT_TRIGGER_PATH_MAX_CHARS - 1));
    assert_eq!(chosen(&[&full], &full), Some(f(3)));
    assert_eq!(chosen(&[&full], &format!("{full}/x")), Some(f(3)));
    assert_eq!(chosen(&[&full], &format!("{full}a")), Some(f(4)));
    // Retour en arrière (même encodé), adresse relative ou démesurée : page inconnue, aucun préfixe ne prend.
    for page in ["/ar/../fr", "/ar/%2e%2E/fr", "/ar/./x", "/ar/é/.%2e", "ar", "", "?/ar"] {
        assert_eq!(VisitPage::read(page), None, "{page}");
        assert_eq!(chosen(&["/ar"], page), Some(f(4)), "{page}");
    }
    let edge = |n: usize| format!("/ar/{}", "%".repeat(n - 4));
    assert!(VisitPage::read(&edge(limits::BOT_VISIT_PAGE_MAX_BYTES)).is_some());
    assert_eq!(VisitPage::read(&edge(limits::BOT_VISIT_PAGE_MAX_BYTES + 1)), None);
}

proptest! {
    /// Pour toute suite d'adresse sans retour en arrière : la section prend son parcours, jamais celui d'une autre.
    #[test]
    fn ac_p5_t1_graph_walk_any_page_keeps_its_section(rest in "\\PC{0,40}") {
        let page = format!("/ar/{rest}");
        prop_assume!(VisitPage::read(&page).is_some());
        prop_assert_eq!(chosen(&["/ar"], &page), Some(f(3)));
        prop_assert_eq!(chosen(&["/ar/"], &page), Some(f(3)));
        prop_assert_eq!(chosen(&["/fr"], &page), Some(f(4)));
    }

    /// Une adresse que l'équipe pourrait écrire comme préfixe est lue en entier.
    #[test]
    fn ac_p5_t1_graph_walk_readable_page_read_whole(page in "(/[a-z0-9_-]{1,8}){1,6}") {
        let whole = PathPrefix::parse(&page).unwrap();
        prop_assert_eq!(VisitPage::read(&page).map(|p| p.as_prefix().clone()), Some(whole));
        prop_assert_eq!(chosen(&[&page], &page), Some(f(3)));
    }
}

#[test]
fn ac_p5_t1_graph_walk_screens_and_fixed_buttons() {
    let graph = sample();
    // Le Début, les messages et les marques sont traversés jusqu'au premier écran ; les blocs traversés sont rendus.
    let first = start(&graph, f(1)).unwrap();
    assert_eq!(first, arrive(Screen::Block(at(1, 4, None)), &[2, 3]));
    let screen = first.screen;
    assert_eq!(step(&graph, f(1), screen, Tap::Choice(0)), Some(arrive(Screen::Block(at(1, 5, None)), &[])));
    assert_eq!(
        step(&graph, f(1), screen, Tap::DontKnow),
        Some(arrive(Screen::Team(Origin::DontKnow(at(1, 4, None))), &[]))
    );
    assert_eq!(
        step(&graph, f(1), screen, Tap::WriteTeam),
        Some(arrive(Screen::Team(Origin::WriteTeam(at(1, 4, None))), &[]))
    );
    assert_eq!(step(&graph, f(1), screen, Tap::Choice(2)), None);
    assert_eq!(step(&graph, f(1), screen, Tap::Solved), None);
    // Réponse : « C'est réglé », « Écrire à l'équipe », « Retour au début » ; puis l'écran de fin.
    let answer = Screen::Block(at(1, 5, None));
    let solved = Screen::Solved(at(1, 5, None));
    assert_eq!(step(&graph, f(1), answer, Tap::Solved), Some(arrive(solved, &[])));
    assert_eq!(step(&graph, f(1), answer, Tap::Restart), Some(first.clone()));
    assert_eq!(
        step(&graph, f(1), solved, Tap::WriteTeam),
        Some(arrive(Screen::Team(Origin::Solved(at(1, 5, None))), &[]))
    );
    assert_eq!(step(&graph, f(1), solved, Tap::Restart), Some(first.clone()));
    assert_eq!(step(&graph, f(1), solved, Tap::Solved), None);
    assert_eq!(step(&graph, f(1), answer, Tap::DontKnow), None);
    // Le formulaire n'a aucun bouton du bot.
    let team = Screen::Team(Origin::Block(at(1, 7, Some(6))));
    for tap in [Tap::WriteTeam, Tap::Restart, Tap::Choice(0), Tap::Received] {
        assert!(!offers(&graph, f(1), team, tap));
    }
    // Un écran forgé (bloc d'un autre parcours, bloc qui n'est pas un écran, appel inventé) n'offre rien.
    for forged in
        [at(2, 4, None), at(1, 3, None), at(1, 4, Some(6)), at(9, 91, None), at(9, 91, Some(4)), at(1, 99, None)]
    {
        assert!(!offers(&graph, f(1), Screen::Block(forged), Tap::WriteTeam), "{forged:?}");
        assert!(!offers(&graph, f(1), Screen::Solved(forged), Tap::WriteTeam), "{forged:?}");
    }
    assert!(!offers(&graph, f(1), Screen::Solved(at(1, 4, None)), Tap::Restart));
    // « Retour au début » sur tout écran du bot, jamais « Retour » (le chemin dépend du visiteur).
    assert_eq!(step(&graph, f(1), screen, Tap::Restart), Some(first.clone()));
    // Un écran d'un autre parcours que celui choisi (arrêté, autre canal ou autre langue) n'offre rien.
    assert!(!offers(&graph, f(2), screen, Tap::Choice(0)));
    assert!(!offers(&graph, f(2), Screen::Block(at(9, 91, Some(6))), Tap::Skipped));
    assert!(offers(&graph, f(1), Screen::Block(at(9, 91, Some(6))), Tap::Skipped));
}

#[test]
fn ac_p5_t1_graph_walk_sub_flow_returns_to_caller() {
    let graph = sample();
    // Depuis le parcours 1 : l'identifiant reçu mène à l'Équipe 7, passé à la Réponse 8.
    let ask = step(&graph, f(1), Screen::Block(at(1, 4, None)), Tap::Choice(1)).unwrap();
    assert_eq!(ask, arrive(Screen::Block(at(9, 91, Some(6))), &[]));
    assert_eq!(
        step(&graph, f(1), ask.screen, Tap::Received),
        Some(arrive(Screen::Team(Origin::Block(at(1, 7, None))), &[]))
    );
    assert_eq!(step(&graph, f(1), ask.screen, Tap::Skipped), Some(arrive(Screen::Block(at(1, 8, None)), &[])));
    assert!(offers(&graph, f(1), ask.screen, Tap::WriteTeam));
    assert_eq!(step(&graph, f(1), ask.screen, Tap::Restart), start(&graph, f(1)));
    assert!(!offers(&graph, f(1), ask.screen, Tap::DontKnow));
    // Depuis le parcours 2, le même sous-parcours rend à son propre appel ; « Retour au début » revient au parcours 2.
    let ask = start(&graph, f(2)).unwrap();
    assert_eq!(ask, arrive(Screen::Block(at(9, 91, Some(11))), &[]));
    assert_eq!(
        step(&graph, f(2), ask.screen, Tap::Received),
        Some(arrive(Screen::Team(Origin::Block(at(2, 12, None))), &[]))
    );
    let stuck = step(&graph, f(2), ask.screen, Tap::Skipped).unwrap();
    assert_eq!(stuck, arrive(Screen::Block(at(2, 13, None)), &[]));
    // Une sortie non reliée mène au formulaire, jamais dans le vide.
    assert_eq!(
        step(&graph, f(2), stuck.screen, Tap::Choice(0)),
        Some(arrive(Screen::Team(Origin::Gap(at(2, 13, None))), &[]))
    );
    assert_eq!(step(&graph, f(2), ask.screen, Tap::Restart), start(&graph, f(2)));
    assert_eq!(start(&graph, f(9)), None);
    assert_eq!(start(&graph, f(7)), None);
}

#[test]
fn ac_p5_t1_graph_walk_answer_inside_sub_flow() {
    // Une réponse dans un sous-parcours : « C'est réglé », puis « Écrire à l'équipe » garde l'appel ; « Retour au
    // début » revient au parcours choisi.
    let graph = Graph::new(vec![
        flow(
            2,
            FlowKind::Default,
            vec![begin(10, Some(11)), block(11, BlockKind::GoTo { flow: f(9), exits: vec![None] })],
        ),
        flow(9, FlowKind::Sub { exits: vec![name("Fin")] }, vec![begin(90, Some(91)), answer(91)]),
    ])
    .unwrap();
    let first = start(&graph, f(2)).unwrap();
    let inside = at(9, 91, Some(11));
    assert_eq!(first, arrive(Screen::Block(inside), &[]));
    let solved = step(&graph, f(2), first.screen, Tap::Solved).unwrap();
    assert_eq!(solved, arrive(Screen::Solved(inside), &[]));
    assert_eq!(
        step(&graph, f(2), solved.screen, Tap::WriteTeam),
        Some(arrive(Screen::Team(Origin::Solved(inside)), &[]))
    );
    assert_eq!(step(&graph, f(2), solved.screen, Tap::Restart), Some(first.clone()));
    assert_eq!(step(&graph, f(2), first.screen, Tap::Restart), Some(first));
}

#[test]
fn ac_p5_t1_graph_walk_gaps_lead_to_team() {
    // Début sans suite, sous-parcours absent, fin de sous-parcours atteinte sans appel : formulaire.
    let missing = vec![
        begin(1, Some(2)),
        block(2, BlockKind::GoTo { flow: f(8), exits: vec![Some(b(3))] }),
        block(3, BlockKind::Team),
    ];
    let graph = Graph::new(vec![
        flow(1, trigger(vec![Channel::App], &[], vec![]), vec![begin(20, None)]),
        flow(2, FlowKind::Default, missing),
    ])
    .unwrap();
    assert_eq!(start(&graph, f(1)), Some(arrive(Screen::Team(Origin::Gap(at(1, 20, None))), &[])));
    assert_eq!(start(&graph, f(2)), Some(arrive(Screen::Team(Origin::Gap(at(2, 2, None))), &[])));
    // Sortie de sous-parcours sans suite chez l'appelant.
    let graph = Graph::new(vec![
        flow(
            2,
            FlowKind::Default,
            vec![begin(10, Some(11)), block(11, BlockKind::GoTo { flow: f(9), exits: vec![None] })],
        ),
        flow(
            9,
            FlowKind::Sub { exits: vec![name("Fin")] },
            vec![begin(90, Some(91)), block(91, BlockKind::SubEnd { exit: 0 })],
        ),
    ])
    .unwrap();
    assert_eq!(start(&graph, f(2)), Some(arrive(Screen::Team(Origin::Gap(at(2, 11, None))), &[])));
}

#[cfg(test)]
fn any_tap() -> impl Strategy<Value = Tap> {
    prop_oneof![
        (0usize..10).prop_map(Tap::Choice),
        Just(Tap::Received),
        Just(Tap::Skipped),
        Just(Tap::DontKnow),
        Just(Tap::WriteTeam),
        Just(Tap::Solved),
        Just(Tap::Restart),
    ]
}

proptest! {
    /// Un bouton non montré ne mène nulle part ; un bouton montré mène toujours à un écran, sans panique.
    #[test]
    fn ac_p5_t1_graph_walk_step_only_offered(taps in proptest::collection::vec(any_tap(), 1..40), root in 1u32..3) {
        let graph = sample();
        let mut screen = start(&graph, f(root)).unwrap().screen;
        for tap in taps {
            let next = step(&graph, f(root), screen, tap);
            prop_assert_eq!(next.is_some(), offers(&graph, f(root), screen, tap));
            if let Some(next) = next {
                screen = next.screen;
            }
        }
    }
}

/// Trois parcours à déclencheur (site sous /aide ; arabe ; application), puis le défaut ; un sous-parcours.
#[cfg(test)]
fn routes() -> Vec<Flow> {
    let team = |start: u32| vec![begin(start, Some(start + 1)), block(start + 1, BlockKind::Team)];
    vec![
        flow(1, trigger(vec![Channel::Site], &["/aide"], vec![]), team(1)),
        flow(2, trigger(vec![], &[], vec![Locale::parse("ar").unwrap()]), team(10)),
        flow(3, trigger(vec![Channel::App], &[], vec![]), team(20)),
        flow(4, FlowKind::Default, team(30)),
        flow(
            9,
            FlowKind::Sub { exits: vec![name("Fin")] },
            vec![begin(90, Some(91)), block(91, BlockKind::SubEnd { exit: 0 })],
        ),
    ]
}

#[cfg(test)]
fn any_visit() -> impl Strategy<Value = Visit> {
    let page = proptest::option::of(prop_oneof![Just("/aide"), Just("/aide/compte"), Just("/aidex"), Just("/")]);
    let channel = prop_oneof![Just(Channel::Site), Just(Channel::App)];
    (channel, page, prop_oneof![Just("fr"), Just("ar"), Just("en")]).prop_map(|(channel, page, locale)| Visit {
        channel,
        page: page.map(|p| VisitPage::read(p).unwrap()),
        locale: Locale::parse(locale).unwrap(),
    })
}

proptest! {
    /// AC-BOT-11 : le premier parcours non arrêté dont chaque critère correspond (liste vide = tout, page sous un
    /// préfixe par segment), sinon le défaut s'il n'est pas arrêté, sinon le formulaire ; jamais un sous-parcours ;
    /// arrêter un sous-parcours ou un parcours inconnu ne change rien.
    #[test]
    fn ac_p5_t10_route_first_matching_flow(
        visit in any_visit(),
        stopped in proptest::collection::vec(prop_oneof![1u32..5, Just(7), Just(9)], 0..4),
    ) {
        let graph = Graph::new(routes()).unwrap();
        let stopped: Vec<FlowId> = stopped.into_iter().map(f).collect();
        let page = visit.page.as_ref().map(|p| p.as_prefix().as_str().to_owned());
        let under_aide = page.as_deref().is_some_and(|p| p == "/aide" || p.starts_with("/aide/"));
        let wanted = [
            (1, visit.channel == Channel::Site && under_aide),
            (2, visit.locale.as_str() == "ar"),
            (3, visit.channel == Channel::App),
            (4, true),
        ]
        .into_iter()
        .find(|(id, fits)| *fits && !stopped.contains(&f(*id)))
        .map(|(id, _)| f(id));
        prop_assert_eq!(choose(&graph, &stopped, &visit), wanted);
    }

    /// AC-BOT-17 : un parcours arrêté donne la même réponse que le même bot sans ce parcours.
    #[test]
    fn ac_p5_t10_stopped_flow_same_as_absent(visit in any_visit(), gone in 1u32..5) {
        let graph = Graph::new(routes()).unwrap();
        let without = Graph::new(routes().into_iter().filter(|fl| fl.id != f(gone)).collect()).unwrap();
        prop_assert_eq!(choose(&graph, &[f(gone)], &visit), choose(&without, &[], &visit));
    }
}
