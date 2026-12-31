//! P5-T4c2 : d'où vient, dans le bot, la demande d'un visiteur (F-BOT-4, BOT §9). Textes inventés.

use domain::bot::graph::Filing;
use domain::bot::graph::trail::{Path, Trail, VersionMark, chosen, last_read, replay, tagged, way};
use domain::bot::graph::walk::{At, Origin, Screen, Tap};
use domain::bot::graph::{
    AnswerKind, AnswerName, Block, BlockId, BlockKind, Button, Flow, FlowId, FlowKind, Graph, Skip,
};
use domain::bot::{Label, Message, Texts};
use domain::conversation::Priority;
use domain::{Locale, ResponseId, TagId};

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
fn say(t: &str) -> Texts<Message> {
    Texts::new(vec![(fr(), Message::parse(t).unwrap())]).unwrap()
}

#[cfg(test)]
fn tap(t: &str, next: Option<u32>) -> Button {
    Button { label: Texts::new(vec![(fr(), Label::parse(t).unwrap())]).unwrap(), next: next.map(b) }
}

#[cfg(test)]
fn flow(id: u32, kind: FlowKind, blocks: Vec<(u32, BlockKind)>) -> Flow {
    let blocks = blocks.into_iter().map(|(n, kind)| Block { id: b(n), kind }).collect();
    Flow { id: FlowId::new(id).unwrap(), name: Label::parse("Parcours").unwrap(), kind, blocks }
}

/// Début 1 → Boutons 2 : « Compte » → Boutons 3 (« Accès » → Réponse 4, « Équipe » → Équipe 5) ; « Direct » → Équipe 5 ;
/// « Appel » → sous-parcours 9 (Début 90 → Boutons 91, deux sorties) ; « Vide » → rien. Bloc 7 : jamais atteint.
#[cfg(test)]
fn sample() -> Graph {
    let answer = || BlockKind::Answer(ResponseId::parse("0193b5f0-0000-7000-8000-000000000001").unwrap());
    let list = |buttons| BlockKind::Buttons { text: say("Lequel ?"), buttons };
    let home = vec![tap("Compte", Some(3)), tap("Direct", Some(5)), tap("Appel", Some(6)), tap("Vide", None)];
    let main = vec![
        (1, BlockKind::Start { next: Some(b(2)) }),
        (2, list(home)),
        (3, list(vec![tap("Accès", Some(4)), tap("Équipe", Some(5))])),
        (4, answer()),
        (5, BlockKind::Team),
        (6, BlockKind::GoTo { flow: FlowId::new(9).unwrap(), exits: vec![Some(b(4))] }),
        (7, answer()),
    ];
    let sub = vec![
        (90, BlockKind::Start { next: Some(b(91)) }),
        (91, list(vec![tap("Oui", Some(92)), tap("Non", Some(92))])),
        (92, BlockKind::SubEnd { exit: 0 }),
    ];
    let exits = vec![Label::parse("Suite").unwrap()];
    // Le sous-parcours d'abord : le parcours de départ se trouve par son bloc, pas par son rang.
    Graph::new(vec![flow(9, FlowKind::Sub { exits }, sub), flow(1, FlowKind::Default, main)]).unwrap()
}

#[cfg(test)]
fn at(flow: u32, block: u32, call: Option<u32>) -> At {
    At { flow: FlowId::new(flow).unwrap(), block: b(block), call: call.map(b) }
}

/// L'agent lit les boutons choisis, au plus court ; une origine qu'aucun visiteur n'atteint est écartée.
#[test]
fn ac_p5_t4_way_to_the_form() {
    let graph = sample();
    let read = |origin| {
        way(&graph, origin)
            .map(|labels| labels.iter().map(|l| l.get(&fr()).unwrap().as_str().to_owned()).collect::<Vec<_>>())
    };
    for (origin, expected) in [
        (Origin::WriteTeam(at(1, 2, None)), vec![]),
        (Origin::DontKnow(at(1, 3, None)), vec!["Compte"]),
        (Origin::WriteTeam(at(1, 4, None)), vec!["Compte", "Accès"]),
        (Origin::Solved(at(1, 4, None)), vec!["Compte", "Accès"]),
        (Origin::Block(at(1, 5, None)), vec!["Direct"]),
        (Origin::WriteTeam(at(9, 91, Some(6))), vec!["Appel"]),
        (Origin::Gap(at(1, 2, None)), vec!["Vide"]),
    ] {
        assert_eq!(read(origin), Some(expected.into_iter().map(str::to_owned).collect()), "{origin:?}");
    }
    for forged in [
        Origin::WriteTeam(at(1, 7, None)),
        Origin::WriteTeam(at(1, 99, None)),
        Origin::DontKnow(at(1, 4, None)),
        Origin::Block(at(1, 4, None)),
        Origin::WriteTeam(at(2, 2, None)),
        Origin::WriteTeam(at(9, 91, None)),
        Origin::WriteTeam(at(9, 91, Some(3))),
        Origin::WriteTeam(at(1, 2, Some(6))),
        Origin::WriteTeam(at(9, 91, Some(99))),
    ] {
        assert_eq!(read(forged), None, "{forged:?}");
    }
}

/// P1-T22w : les boutons choisis se lisent dans les sorties prises : deux chemins vers le même bloc restent distincts. Une suite
/// qui n'y mène pas ne dit rien.
#[test]
fn ac_p1_t22_buttons_chosen_read_from_the_exits() {
    let graph = sample();
    let read = |origin, taps: &[Tap]| {
        let labels = chosen(&graph, origin, taps)?;
        Some(labels.iter().map(|l| l.get(&fr()).unwrap().as_str().to_owned()).collect::<Vec<_>>())
    };
    let team = Origin::Block(at(1, 5, None));
    let said = |labels: &[&str]| Some(labels.iter().map(|l| (*l).to_owned()).collect::<Vec<_>>());
    assert_eq!(read(team, &[Tap::Choice(1)]), said(&["Direct"]));
    assert_eq!(read(team, &[Tap::Choice(0), Tap::Choice(1)]), said(&["Compte", "Équipe"]));
    assert_eq!(read(Origin::WriteTeam(at(1, 2, None)), &[Tap::WriteTeam]), said(&[]));
    let call = [Tap::Choice(2), Tap::Choice(1), Tap::WriteTeam];
    assert_eq!(read(Origin::WriteTeam(at(1, 4, None)), &call), said(&["Appel", "Non"]));
    for unknown in [&[][..], &[Tap::Choice(0)], &[Tap::Choice(1), Tap::Choice(1)], &[Tap::WriteTeam]] {
        assert_eq!(read(team, unknown), None, "{unknown:?}");
    }
}

/// P5-T5d : ce que le visiteur a lu en dernier, jamais le bloc Équipe ni un classement, qui ne disent rien.
#[test]
fn ac_p5_t5_last_text_read_before_the_form() {
    let graph = sample();
    for (origin, taps, expected) in [
        (Origin::WriteTeam(at(1, 2, None)), vec![Tap::WriteTeam], Some(2)),
        (Origin::Solved(at(1, 4, None)), vec![Tap::Choice(0), Tap::Choice(0), Tap::Solved, Tap::WriteTeam], Some(4)),
        (Origin::Block(at(1, 5, None)), vec![Tap::Choice(1)], Some(2)),
        (Origin::Block(at(1, 5, None)), vec![Tap::Choice(0), Tap::Choice(1)], Some(3)),
        (Origin::WriteTeam(at(9, 91, Some(6))), vec![Tap::Choice(2), Tap::WriteTeam], Some(91)),
        (Origin::Gap(at(1, 2, None)), vec![Tap::Choice(3)], Some(2)),
        // Chemin inconnu : l'écran d'où il est venu écrire est sûr, celui d'avant le bloc Équipe ne l'est pas.
        (Origin::WriteTeam(at(1, 4, None)), vec![], Some(4)),
        (Origin::Block(at(1, 5, None)), vec![], None),
        (Origin::Block(at(1, 5, None)), vec![Tap::Choice(0)], None),
    ] {
        assert_eq!(last_read(&graph, origin, &taps), expected.map(b), "{origin:?}");
    }
    let mark = |next| BlockKind::Mark { set: Filing::Priority(Priority::High), next: Some(b(next)) };
    let direct = |blocks| Graph::new(vec![flow(1, FlowKind::Default, blocks)]).unwrap();
    let told = direct(vec![
        (1, BlockKind::Start { next: Some(b(2)) }),
        (2, BlockKind::Message { text: say("Bonjour."), next: Some(b(3)) }),
        (3, mark(4)),
        (4, BlockKind::Team),
    ]);
    assert_eq!(last_read(&told, Origin::Block(at(1, 4, None)), &[]), Some(b(2)));
    let silent = direct(vec![(1, BlockKind::Start { next: Some(b(3)) }), (3, mark(4)), (4, BlockKind::Team)]);
    assert_eq!(last_read(&silent, Origin::Block(at(1, 4, None)), &[]), None);
    assert_eq!(last_read(&silent, Origin::Gap(at(1, 3, None)), &[]), None, "un classement ne dit rien");
}

/// P6-T8 : une étiquette posée au début ou après un bouton se voit sur le chemin ; une priorité n'en est pas une.
#[test]
fn ac_p6_t8_tag_found_on_the_way() {
    let mark = |set, next| BlockKind::Mark { set, next: Some(b(next)) };
    let tag = || Filing::Tag(TagId::parse("0190a8f0-0000-7000-8000-000000000003").unwrap());
    let direct = |blocks| Graph::new(vec![flow(1, FlowKind::Default, blocks)]).unwrap();
    let home = |first| {
        direct(vec![
            (1, BlockKind::Start { next: Some(b(first)) }),
            (
                2,
                BlockKind::Buttons {
                    text: say("Quoi ?"), buttons: vec![tap("Reçu", Some(3)), tap("Urgent", Some(5))]
                },
            ),
            (3, mark(tag(), 4)),
            (4, BlockKind::Team),
            (5, mark(Filing::Priority(Priority::High), 6)),
            (6, BlockKind::Team),
            (7, mark(tag(), 2)),
        ])
    };
    let found = |graph: &Graph| [4, 6, 9].map(|block| tagged(graph, Origin::Block(at(1, block, None))));
    assert_eq!(found(&home(2)), [true, false, false]);
    assert_eq!(found(&home(7)), [true, true, false]);
    // Classé, puis resté sur un écran : la question suivante n'y change rien.
    assert!(tagged(&home(7), Origin::DontKnow(at(1, 2, None))) && !tagged(&home(2), Origin::DontKnow(at(1, 2, None))));
}

/// Une seule écriture par origine ; tout le reste est inconnu.
#[test]
fn ac_p5_t4_trail_has_one_spelling() {
    let version = VersionMark::of(&[0, 0x1f, 2, 3, 4, 5, 6, 0xab, 9, 9]).unwrap();
    assert_eq!((version.as_bytes(), VersionMark::of(&[1; 7])), (&[0, 0x1f, 2, 3, 4, 5, 6, 0xab][..], None));
    let call = at(9, 91, Some(6));
    for (origin, code) in [
        (Origin::Block(at(1, 5, None)), "1.5.0.b"),
        (Origin::WriteTeam(call), "9.91.6.w"),
        (Origin::DontKnow(call), "9.91.6.d"),
        (Origin::Solved(call), "9.91.6.s"),
        (Origin::Gap(at(u32::MAX, u32::MAX, Some(u32::MAX))), "4294967295.4294967295.4294967295.g"),
    ] {
        let trail = Trail { version, origin };
        assert_eq!((origin.code().as_str(), Origin::parse(code)), (code, Some(origin)));
        assert_eq!(trail.encode(), format!("001f0203040506ab.{code}"));
        assert_eq!(Trail::parse(&trail.encode()), Some(trail));
    }
    for bad in [
        "",
        "001f0203040506ab",
        "001f0203040506ab.",
        "001F0203040506AB.1.5.0.b",
        "1f0203040506ab.1.5.0.b",
        "0001f0203040506ab.1.5.0.b",
        "+01f0203040506ab.1.5.0.b",
        "001f0203040506ab.0.5.0.b",
        "001f0203040506ab.1.0.0.b",
        "001f0203040506ab.01.5.0.b",
        "001f0203040506ab.1.5.b",
        "001f0203040506ab.1.5.0.x",
        "001f0203040506ab.1.5.0.b.",
        "001f0203040506ab.1.5.4294967296.b",
        "001f0203040506ab.1.5.0.b\n",
    ] {
        assert_eq!(Trail::parse(bad), None, "{bad:?}");
    }
}

/// Début 1 → Boutons 2 : « Email » → Marquer 3 → Message 4 → Équipe 5 ; « Autre » → Équipe 5 ; « Appel » → sous-parcours 9
/// (Début 90 → Boutons 91 → Fin 92) → sous-parcours 9 encore → Réponse 8.
#[cfg(test)]
fn joined() -> Graph {
    let list = |buttons| BlockKind::Buttons { text: say("Lequel ?"), buttons };
    let call = |to| BlockKind::GoTo { flow: FlowId::new(9).unwrap(), exits: vec![Some(b(to))] };
    let main = vec![
        (1, BlockKind::Start { next: Some(b(2)) }),
        (2, list(vec![tap("Email", Some(3)), tap("Autre", Some(5)), tap("Appel", Some(6))])),
        (
            3,
            BlockKind::Mark {
                set: Filing::Tag(TagId::parse("0193b5f0-0000-7000-8000-000000000002").unwrap()),
                next: Some(b(4)),
            },
        ),
        (4, BlockKind::Message { text: say("Bien."), next: Some(b(5)) }),
        (5, BlockKind::Team),
        (6, call(7)),
        (7, call(8)),
        (8, BlockKind::Answer(ResponseId::parse("0193b5f0-0000-7000-8000-000000000001").unwrap())),
    ];
    let sub = vec![
        (90, BlockKind::Start { next: Some(b(91)) }),
        (91, list(vec![tap("Oui", Some(92)), tap("Non", Some(92))])),
        (92, BlockKind::SubEnd { exit: 0 }),
    ];
    let exits = vec![Label::parse("Suite").unwrap()];
    Graph::new(vec![flow(1, FlowKind::Default, main), flow(9, FlowKind::Sub { exits }, sub)]).unwrap()
}

#[cfg(test)]
fn replayed(taps: &[Tap]) -> Option<(Screen, Vec<u32>)> {
    let Path { screen, blocks, .. } = replay(&joined(), FlowId::new(1).unwrap(), taps)?;
    Some((screen, blocks.into_iter().map(BlockId::get).collect()))
}

/// Deux chemins qui finissent au même bloc ne posent pas la même étiquette : seules les sorties prises le disent.
#[test]
fn ac_p5_t15_replayed_path_decides_tags() {
    let form = Screen::Team(Origin::Block(at(1, 5, None)));
    assert_eq!(replayed(&[Tap::Choice(0)]), Some((form, vec![2, 3, 4])));
    assert_eq!(replayed(&[Tap::Choice(1)]), Some((form, vec![2])));
}

#[test]
fn ac_p5_t15_replayed_path_lists_blocks_in_order() {
    assert_eq!(replayed(&[]), Some((Screen::Block(at(1, 2, None)), vec![2])));
    // Un sous-parcours suivi deux fois montre deux fois son écran.
    let twice = [Tap::Choice(2), Tap::Choice(0), Tap::Choice(1), Tap::Solved, Tap::WriteTeam];
    let end = Screen::Team(Origin::Solved(at(1, 8, None)));
    assert_eq!(replayed(&twice), Some((end, vec![2, 91, 91, 8])));
    assert_eq!(replayed(&[Tap::DontKnow]), Some((Screen::Team(Origin::DontKnow(at(1, 2, None))), vec![2])));
}

/// Une suite que la page ne peut pas envoyer ne donne aucun chemin, même si son début est bon.
#[test]
fn ac_p5_t15_forged_path_refused() {
    for forged in [
        &[Tap::Choice(3)][..],
        &[Tap::Received],
        // Rien ne suit le formulaire.
        &[Tap::Choice(1), Tap::WriteTeam],
        // La page raccourcit la suite au « Retour au début » : il n'y figure jamais.
        &[Tap::Restart],
        &[Tap::Choice(2), Tap::Restart, Tap::Choice(0)],
    ] {
        assert_eq!(replayed(forged), None, "{forged:?}");
    }
    let graph = joined();
    for root in [9, 99] {
        assert_eq!(replay(&graph, FlowId::new(root).unwrap(), &[]), None);
    }
}

/// Une demande au visiteur figure dans le chemin, qu'il y ait répondu ou qu'il l'ait passée.
#[test]
fn ac_p5_t15_replayed_path_tells_what_was_asked() {
    let blocks = vec![
        (1, BlockKind::Start { next: Some(b(2)) }),
        (2, question("Numéro", Some(b(3)), Some(b(4)))),
        (3, BlockKind::Message { text: say("Merci."), next: Some(b(4)) }),
        (4, BlockKind::Team),
    ];
    let graph = Graph::new(vec![flow(1, FlowKind::Default, blocks)]).unwrap();
    let seen = |tap| replay(&graph, FlowId::new(1).unwrap(), &[tap]).map(|path| path.blocks);
    assert_eq!(seen(Tap::Received), Some(vec![b(2), b(3)]));
    assert_eq!(seen(Tap::Skipped), Some(vec![b(2)]));
    assert_eq!(seen(Tap::Choice(0)), None);
}
