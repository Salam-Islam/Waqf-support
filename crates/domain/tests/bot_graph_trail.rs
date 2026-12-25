//! P5-T4c2 : d'où vient, dans le bot, la demande d'un visiteur (F-BOT-4, BOT §9). Textes inventés.

use domain::bot::graph::trail::{Trail, VersionMark, way};
use domain::bot::graph::walk::{At, Origin};
use domain::bot::graph::{Block, BlockId, BlockKind, Button, Flow, FlowId, FlowKind, Graph};
use domain::bot::{Label, Message, Texts};
use domain::{Locale, ResponseId};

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
