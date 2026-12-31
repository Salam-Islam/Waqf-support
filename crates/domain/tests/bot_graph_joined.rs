//! P5-T15d : réponses du visiteur jointes à sa demande, jugées sur la version suivie (F-BOT-14, AC-BOT-21, BOT §17). Textes inventés.

use domain::bot::graph::joined::{Joined, Told, asked_as};
use domain::bot::graph::walk::{At, Origin, Tap};
use domain::bot::graph::{
    AnswerKind, AnswerName, Block, BlockId, BlockKind, Button, Flow, FlowId, FlowKind, Graph, Skip,
};
use domain::bot::{Label, Message, Texts};
use domain::{Locale, limits};

#[cfg(test)]
fn b(n: u32) -> BlockId {
    BlockId::new(n).unwrap()
}

#[cfg(test)]
fn fr() -> Locale {
    Locale::parse("fr").unwrap()
}

#[cfg(test)]
fn say(t: &str) -> Texts<Message> {
    Texts::new(vec![(fr(), Message::parse(t).unwrap())]).unwrap()
}

#[cfg(test)]
fn label(t: &str) -> Texts<Label> {
    Texts::new(vec![(fr(), Label::parse(t).unwrap())]).unwrap()
}

#[cfg(test)]
fn ask(name: &str, answer: AnswerKind, text: &str, fallback: &str, next: u32) -> BlockKind {
    BlockKind::Question {
        name: AnswerName::parse(name).unwrap(),
        answer,
        text: say(text),
        fallback: label(fallback),
        received: Some(b(next)),
        skipped: Skip::To(Some(b(next))),
    }
}

/// Début 1 → Boutons 2 : « Compte » → prénom 3 → jour 4 → Équipe 6 ; « Autre » → numéro 5 → Équipe 6 ; « Appel » → sous-parcours
/// 9 (Début 90 → email 91 → Fin 92) → Équipe 6.
#[cfg(test)]
fn graph() -> Graph {
    let to = |t: &str, next| Button { label: label(t), next: Some(b(next)) };
    let main = vec![
        (1, BlockKind::Start { next: Some(b(2)) }),
        (
            2,
            BlockKind::Buttons {
                text: say("Quel souci ?"),
                buttons: vec![to("Compte", 3), to("Autre", 5), to("Appel", 7)],
            },
        ),
        (3, ask("Prénom", AnswerKind::ShortText, "Votre prénom ?", "ami", 4)),
        (4, ask("Jour", AnswerKind::Date, "{{3}}, depuis quel jour ? ({{5}})", "un jour", 6)),
        (5, ask("Numéro", AnswerKind::Identifier, "Quel numéro ?", "sans numéro", 6)),
        (6, BlockKind::Team),
        (7, BlockKind::GoTo { flow: FlowId::new(9).unwrap(), exits: vec![Some(b(6))] }),
    ];
    let sub = vec![
        (90, BlockKind::Start { next: Some(b(91)) }),
        (91, ask("Courriel", AnswerKind::Email, "Quelle adresse ?", "rien", 92)),
        (92, BlockKind::SubEnd { exit: 0 }),
    ];
    let flow = |id, kind, blocks: Vec<(u32, BlockKind)>| Flow {
        id: FlowId::new(id).unwrap(),
        name: Label::parse("Parcours").unwrap(),
        kind,
        blocks: blocks.into_iter().map(|(n, kind)| Block { id: b(n), kind }).collect(),
    };
    let exits = vec![Label::parse("Suite").unwrap()];
    Graph::new(vec![flow(9, FlowKind::Sub { exits }, sub), flow(1, FlowKind::Default, main)]).unwrap()
}

#[cfg(test)]
fn joined(path: Option<&str>, answers: &[(u32, &str)]) -> Joined {
    Joined::parse(path, answers.iter().map(|(id, text)| Some((*id, (*text).to_owned()))))
}

#[cfg(test)]
fn shown(told: &Told) -> (Vec<(u32, &str)>, bool) {
    (told.answers.iter().map(|(id, value)| (id.get(), value.as_str())).collect(), told.lost)
}

#[cfg(test)]
fn form(flow: u32, block: u32, call: Option<u32>) -> At {
    At { flow: FlowId::new(flow).unwrap(), block: b(block), call: call.map(b) }
}

/// Une sortie s'écrit et se relit d'une seule façon.
#[test]
fn ac_p5_t15_exit_code_has_one_spelling() {
    let taps =
        [Tap::Choice(0), Tap::Choice(12), Tap::Received, Tap::Skipped, Tap::DontKnow, Tap::WriteTeam, Tap::Solved];
    for tap in taps {
        assert_eq!(Tap::parse(&tap.code().unwrap()), Some(tap));
    }
    for bad in ["", "x", "R", "00", "+1", "-1", " 1", "r ", "99999999999999999999999"] {
        assert_eq!(Tap::parse(bad), None, "{bad:?}");
    }
}

/// Les réponses du chemin suivi, lues selon leur type, dans l'ordre du parcours et non de l'envoi.
#[test]
fn ac_p5_t15_answers_of_the_followed_path_kept() {
    let team = Origin::Block(form(1, 6, None));
    let sent = joined(Some("0.r.r"), &[(4, "2026-12-01"), (3, " Amina <b> ")]);
    assert_eq!(shown(&sent.check(&graph(), team)), (vec![(3, "Amina <b>"), (4, "2026-12-01")], false));
    // P1-T22w : le chemin vérifié est rendu avec elles.
    let taps = vec![Tap::Choice(0), Tap::Received, Tap::Received];
    assert_eq!(sent.check(&graph(), team).taps, Some(taps));
    // Question passée, ou réponse retirée avant l'envoi : rien ne manque.
    for (path, answers) in [("0.p.r", &[(4, "2026-12-01")][..]), ("0.r.r", &[(4, "2026-12-01")]), ("0.p.p", &[])] {
        let told = joined(Some(path), answers).check(&graph(), team);
        assert_eq!(shown(&told), (answers.to_vec(), false), "{path}");
    }
    // Autre branche, chiffres arabes ; sous-parcours ; formulaire atteint depuis une question.
    let other = joined(Some("1.r"), &[(5, "٠١٢")]).check(&graph(), team);
    assert_eq!(shown(&other), (vec![(5, "012")], false));
    let called = joined(Some("2.r"), &[(91, "Amina@Example.net")]).check(&graph(), team);
    assert_eq!(shown(&called), (vec![(91, "amina@example.net")], false));
    let early = joined(Some("0.r.w"), &[(3, "Amina")]).check(&graph(), Origin::WriteTeam(form(1, 4, None)));
    assert_eq!(shown(&early), (vec![(3, "Amina")], false));
    let inside = joined(Some("2.w"), &[]).check(&graph(), Origin::WriteTeam(form(9, 91, Some(7))));
    assert_eq!(shown(&inside), (vec![], false));
}

/// AC-BOT-21 : ce que le chemin n'explique pas est écarté, et cela se dit.
#[test]
fn ac_p5_t15_forged_answers_dropped() {
    let team = Origin::Block(form(1, 6, None));
    let long = "a".repeat(limits::BOT_SHORT_ANSWER_MAX_CHARS + 1);
    for (path, answers, kept) in [
        // Question d'une autre branche, passée, inconnue, ou bloc qui n'en est pas une.
        (Some("0.r.r"), &[(3, "Amina"), (5, "12")][..], &[(3, "Amina")][..]),
        (Some("0.r.p"), &[(3, "Amina"), (4, "2026-12-01")], &[(3, "Amina")]),
        (Some("0.r.r"), &[(3, "Amina"), (99, "x")], &[(3, "Amina")]),
        (Some("0.r.r"), &[(3, "Amina"), (2, "x"), (0, "x")], &[(3, "Amina")]),
        // Type ou longueur faux, réponse en double.
        (Some("0.r.r"), &[(3, "Amina"), (4, "hier")], &[(3, "Amina")]),
        (Some("0.r.r"), &[(3, &long), (4, "2026-12-01")], &[(4, "2026-12-01")]),
        (Some("0.r.r"), &[(3, "Amina"), (3, "Karim")], &[(3, "Amina")]),
        // Suite que la page ne peut pas envoyer, qui finit ailleurs, mal écrite ou absente.
        (Some("0.r.r.r"), &[(3, "Amina")], &[]),
        (Some("0.r"), &[(3, "Amina")], &[]),
        (Some("0.r.w"), &[(3, "Amina")], &[]),
        (Some("0.r.x"), &[(3, "Amina")], &[]),
        (Some(""), &[(3, "Amina")], &[]),
        (None, &[(3, "Amina")], &[]),
    ] {
        let told = joined(path, answers).check(&graph(), team);
        assert_eq!(shown(&told), (kept.to_vec(), true), "{path:?} {answers:?}");
        assert_eq!(told.taps.is_some(), !kept.is_empty(), "{path:?} : chemin gardé seulement s'il est vérifié");
    }
    let sub = Origin::WriteTeam(form(9, 91, Some(99)));
    assert_eq!(shown(&joined(Some("2.w"), &[(91, "a@example.net")]).check(&graph(), sub)), (vec![], true));
}

/// Bornes à la réception : cinq réponses, treize sorties ; un élément qui n'est pas une réponse se dit.
#[test]
fn ac_p5_t15_joined_answers_bounded() {
    let five = [(1, "a"), (2, "b"), (3, "c"), (4, "d"), (5, "e")];
    let told = joined(None, &five).unverified();
    assert_eq!(shown(&told), (five.to_vec(), false));
    let six = [&five[..], &[(6, "f")]].concat();
    assert_eq!(shown(&joined(None, &six).unverified()), (five.to_vec(), true));
    let unread = Joined::parse(None, [None, Some((1, "a".to_owned()))]);
    assert_eq!((shown(&unread.unverified()), unread.is_empty()), ((vec![(1, "a")], true), false));
    let only_lost = Joined::parse(None, [None]);
    assert_eq!((only_lost.is_empty(), only_lost.answers().len()), (false, 0));
    assert!(joined(Some("0.r.r"), &[]).is_empty());
    let sized = |n: usize| joined(Some(&vec!["0"; n].join(".")), &[]);
    assert_ne!(sized(limits::BOT_PATH_TAPS_MAX), Joined::default(), "treize sorties se lisent");
    assert_eq!(sized(limits::BOT_PATH_TAPS_MAX + 1), Joined::default(), "quatorze : aucune");
}

/// Sans version pour vérifier : du texte, dans les bornes d'un texte long, vide exclu.
#[test]
fn ac_p5_t15_unverified_answers_bounded_text() {
    let max = "é".repeat(limits::BOT_LONG_ANSWER_MAX_CHARS);
    let over = format!("{max}é");
    let told = joined(Some("x"), &[(7, "a\nb\u{202E}"), (8, &max), (9, &over), (10, " ")]).unverified();
    assert_eq!(shown(&told), (vec![(7, "a\nb"), (8, &max)], true));
}

/// Rien d'une réponse ne va dans un journal.
#[test]
fn ac_p5_t15_joined_answers_masked_in_logs() {
    let sent = joined(None, &[(3, "Amina")]);
    assert_eq!(format!("{sent:?}"), "Joined(<1 réponses masquées>)");
    assert!(!format!("{:?}", sent.unverified()).contains("Amina"));
}

/// L'agent lit l'intitulé que le visiteur a lu : réponse citée, sinon mot de remplacement.
#[test]
fn ac_p5_t15_question_read_as_the_visitor_did() {
    let read = |id, given: &[(BlockId, String)]| asked_as(&graph(), b(id), given);
    let one = |text: &str| Some(vec![(fr(), text.to_owned())]);
    let given = [(b(3), "Amina".to_owned())];
    assert_eq!(read(4, &given), one("Amina, depuis quel jour ? (sans numéro)"));
    assert_eq!(read(4, &[]), one("ami, depuis quel jour ? (sans numéro)"));
    assert_eq!((read(2, &given), read(99, &given)), (None, None));
}
