//! P5-T16b : bloc « Ajouter à une liste » (F-BOT-17, BOT §17). Listes, textes et réponses inventés.

use domain::bot::graph::joined::{Joined, Listed};
use domain::bot::graph::risk::{Risk, Shown, risks};
use domain::bot::graph::second_person::{SecondPerson, second_person};
use domain::bot::graph::trail::Trail;
use domain::bot::graph::walk::{At, Screen, Tap, offers};
use domain::bot::graph::{
    AnswerKind, AnswerName, Block, BlockId, BlockKind, Body, Choice, Flow, FlowId, FlowKind, Graph, GraphChange,
    GraphDraft, GraphOp, Skip, TextOf, Word, compare, screens, undo,
};
use domain::bot::graph_ready::{GraphCode, GraphPlace, Served, check_graph};
use domain::bot::list::{ListRefusal, ListSubmission};
use domain::bot::{Label, Message, Texts};
use domain::proof_of_work::{ChallengeCrypto, Difficulty, ProofError, issue};
use domain::response::AllowedLinks;
use domain::{BotListId, ListEntryId, Locale, Timestamp};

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
fn list(n: u8) -> BotListId {
    BotListId::parse(&format!("0193b5f0-0000-7000-8000-0000000000d{n}")).unwrap()
}

#[cfg(test)]
fn ask(name: &str, answer: AnswerKind, next: u32) -> BlockKind {
    BlockKind::Question {
        name: AnswerName::parse(name).unwrap(),
        answer,
        text: say("Laquelle ?"),
        fallback: label("ami"),
        received: Some(b(next)),
        skipped: Skip::To(Some(b(next))),
    }
}

/// Début 1 → prénom 2 → idée 3 → bloc 4 ; idée 5, que rien ne montre, et Équipe 6, servent aux tests.
#[cfg(test)]
fn draft(fourth: BlockKind) -> GraphDraft {
    let kinds = vec![
        BlockKind::Start { next: Some(b(2)) },
        ask("Prénom", AnswerKind::ShortText, 3),
        ask("Courriel", AnswerKind::Email, 4),
        fourth,
        ask("Autre", AnswerKind::Date, 6),
        BlockKind::Team,
    ];
    let blocks = (1..).zip(kinds).map(|(n, kind)| Block { id: b(n), kind }).collect();
    let (id, name) = (FlowId::new(1).unwrap(), Label::parse("Accueil").unwrap());
    GraphDraft::new(Graph::new(vec![Flow { id, name, kind: FlowKind::Default, blocks }]).unwrap(), 0, 7, 2).unwrap()
}

#[cfg(test)]
fn collect(n: u8, thanks: &str) -> BlockKind {
    BlockKind::List { list: list(n), thanks: say(thanks) }
}

#[cfg(test)]
fn place(flow: u32, block: u32, call: Option<u32>) -> At {
    At { flow: FlowId::new(flow).unwrap(), block: b(block), call: call.map(b) }
}

#[cfg(test)]
fn joined(path: &str, answers: &[(u32, &str)]) -> Joined {
    Joined::parse(Some(path), answers.iter().map(|(id, text)| Some((*id, (*text).to_owned()))))
}

/// Une réponse gardée : sa question, son type, son texte.
type Kept = (u32, AnswerKind, String);

#[cfg(test)]
fn kept(listed: Option<Listed>) -> Option<(BotListId, Vec<Kept>)> {
    let own = |(id, kind, answer): (BlockId, AnswerKind, domain::bot::graph::Answer)| {
        (id.get(), kind, answer.as_str().to_owned())
    };
    listed.map(|l| (l.list, l.answers.into_iter().map(own).collect()))
}

/// Le bloc est un écran, qui finit le chemin : le remerciement y est, et seuls « Écrire à l'équipe » et « Retour au début » en sortent.
#[test]
fn ac_p5_t16_list_block_is_a_last_screen() {
    let (live, root) = (draft(collect(1, "Merci {{2}} !")), FlowId::new(1).unwrap());
    let page = screens(live.graph(), root, &fr(), |_| None).unwrap();
    let last = page.views().last().unwrap();
    let cited = Word::Answer { ask: b(2), answer: AnswerKind::ShortText, fallback: "ami".to_owned() };
    assert_eq!(last.body, Body::List(vec![Word::Text("Merci ".to_owned()), cited, Word::Text(" !".to_owned())]));
    let choices: Vec<_> = last.choices.iter().map(|(choice, _)| choice.clone()).collect();
    assert_eq!(choices, [Choice::WriteTeam, Choice::Restart]);
    let kind = &live.graph().flows()[0].blocks[3].kind;
    assert!(kind.is_screen() && kind.exits().is_empty() && kind.collects() && !kind.asks());
    let at = place(1, 4, None);
    for (tap, ok) in [
        (Tap::WriteTeam, true),
        (Tap::Restart, true),
        (Tap::Choice(0), false),
        (Tap::Received, false),
        (Tap::Skipped, false),
        (Tap::DontKnow, false),
        (Tap::Solved, false),
    ] {
        assert_eq!(offers(live.graph(), root, Screen::Block(at), tap), ok, "{tap:?}");
    }
    assert!(!offers(live.graph(), root, Screen::Solved(at), Tap::WriteTeam), "pas de « C'est réglé » ici");
    // Le remerciement compte dans le poids de la page.
    let longer = screens(draft(collect(1, "Merci {{2}} !!")).graph(), root, &fr(), |_| None).unwrap();
    assert!(longer.weight() > page.weight());
}

/// AC-BOT-25 : la liste et les réponses viennent du chemin rejoué ; ce qu'il n'explique pas en entier ne part pas.
#[test]
fn ac_p5_t16_entry_follows_the_replayed_path() {
    let graph = draft(collect(1, "Merci !"));
    let graph = graph.graph();
    let at = place(1, 4, None);
    let (name, email) =
        ((2, AnswerKind::ShortText, "Amina".to_owned()), (3, AnswerKind::Email, "a@example.net".to_owned()));
    // Dans l'ordre du parcours et non de l'envoi, chaque réponse lue selon son type.
    let whole = joined("r.r", &[(3, "A@Example.net"), (2, " Amina ")]).listed(graph, at);
    assert_eq!(kept(whole), Some((list(1), vec![name.clone(), email.clone()])));
    // Passée ou retirée avant l'envoi : le reste part.
    for path in ["r.p", "r.r"] {
        assert_eq!(
            kept(joined(path, &[(2, "Amina")]).listed(graph, at)),
            Some((list(1), vec![name.clone()])),
            "{path}"
        );
    }
    for (why, sent, at) in [
        ("aucune réponse", joined("p.p", &[]), at),
        ("question passée, réponse jointe", joined("p.r", &[(2, "Amina"), (3, "a@example.net")]), at),
        ("question d'ailleurs", joined("r.r", &[(2, "Amina"), (5, "2026-12-01")]), at),
        ("réponse illisible", joined("r.r", &[(2, "Amina"), (3, "a@")]), at),
        ("en double", joined("r.r", &[(2, "Amina"), (2, "Karim")]), at),
        ("chemin trop court", joined("r", &[(2, "Amina")]), at),
        ("chemin trop long", joined("r.r.w", &[(2, "Amina")]), at),
        ("chemin illisible", joined("r.x", &[(2, "Amina")]), at),
        ("autre bloc", joined("r", &[(2, "Amina")]), place(1, 3, None)),
        ("bloc inconnu", joined("r.r", &[(2, "Amina")]), place(1, 99, None)),
        ("formulaire", joined("r.r", &[(2, "Amina")]), place(1, 6, None)),
    ] {
        assert_eq!(sent.listed(graph, at), None, "{why}");
    }
}

/// Dans un sous-parcours, l'envoi suit le bloc qui l'appelle.
#[test]
fn ac_p5_t16_entry_from_a_sub_flow() {
    let main = vec![
        (1, BlockKind::Start { next: Some(b(2)) }),
        (2, BlockKind::GoTo { flow: FlowId::new(9).unwrap(), exits: vec![None] }),
    ];
    let sub = vec![
        (90, BlockKind::Start { next: Some(b(91)) }),
        (91, ask("Idée", AnswerKind::LongText, 92)),
        (92, collect(2, "Merci !")),
        (93, BlockKind::SubEnd { exit: 0 }),
    ];
    let flow = |id, kind, blocks: Vec<(u32, BlockKind)>| Flow {
        id: FlowId::new(id).unwrap(),
        name: Label::parse("Parcours").unwrap(),
        kind,
        blocks: blocks.into_iter().map(|(n, kind)| Block { id: b(n), kind }).collect(),
    };
    let exits = vec![Label::parse("Suite").unwrap()];
    let graph = Graph::new(vec![flow(9, FlowKind::Sub { exits }, sub), flow(1, FlowKind::Default, main)]).unwrap();
    let sent = joined("r", &[(91, "Un rappel")]);
    let own = vec![(91, AnswerKind::LongText, "Un rappel".to_owned())];
    assert_eq!(kept(sent.listed(&graph, place(9, 92, Some(2)))), Some((list(2), own)));
    assert_eq!(sent.listed(&graph, place(9, 92, None)), None, "sans le bloc qui l'appelle");
}

/// Une liste en service, un remerciement dans chaque langue servie, et une question avant : sinon le bloc est à reprendre.
#[test]
fn ac_p5_t16_ready_checks_the_list_block() {
    let served = |locales: &[&str], lists: Vec<BotListId>| Served {
        locales: locales.iter().map(|code| Locale::parse(code).unwrap()).collect(),
        responses: vec![],
        pages: vec![],
        tags: vec![],
        lists,
        products: vec![],
        links: AllowedLinks::default(),
        images: vec![],
        articles: vec![],
    };
    let codes = |graph: &GraphDraft, served: &Served| -> Vec<(GraphCode, GraphPlace)> {
        let here = GraphPlace::Block(b(4));
        check_graph(graph.graph(), served).into_iter().map(|f| (f.code, f.place)).filter(|f| f.1 == here).collect()
    };
    let at = |code| (code, GraphPlace::Block(b(4)));
    let good = draft(collect(1, "Merci {{2}} !"));
    assert_eq!(codes(&good, &served(&["fr"], vec![list(2), list(1)])), []);
    assert_eq!(codes(&good, &served(&["fr"], vec![list(2)])), [at(GraphCode::ListUnavailable)]);
    assert_eq!(codes(&good, &served(&["fr", "ar"], vec![list(1)])), [at(GraphCode::MissingText)]);
    let direct = good.clone().decide(GraphOp::Link { from: b(1), exit: 0, to: Some(b(4)) }).unwrap().0;
    let found = codes(&direct, &served(&["fr"], vec![list(1)]));
    assert!(found.contains(&at(GraphCode::ListWithoutQuestion)), "{found:?}");
}

/// Une autre liste, un autre remerciement : deux écarts, annulés un à un.
#[test]
fn ac_p5_t16_list_block_compared_and_undone() {
    let live = draft(collect(1, "Merci !"));
    let (kind, text) = (GraphChange::Kind(b(4)), GraphChange::Text { block: b(4), at: TextOf::Block, locale: fr() });
    for (block, changes) in [
        (collect(2, "Merci !"), vec![kind]),
        (collect(1, "Merci bien !"), vec![text]),
        (collect(2, "Merci bien !"), vec![kind, text]),
        (BlockKind::Team, vec![kind]),
    ] {
        let mut changed = live.decide(GraphOp::SetBlock { id: b(4), kind: block }).unwrap().0;
        assert_eq!(compare(live.graph(), changed.graph()), changes);
        for (left, change) in (0..changes.len()).rev().zip(changes) {
            let op = undo(live.graph(), changed.graph(), change).unwrap();
            changed = changed.decide(op).unwrap().0;
            assert_eq!(compare(live.graph(), changed.graph()).len(), left, "{change:?} : cet écart seul");
        }
        assert_eq!(changed.graph(), live.graph());
    }
}

/// Ce que la page envoie au serveur demande une deuxième personne, comme une question ; son texte compte dans l'alerte.
#[test]
fn ac_p5_t16_list_block_needs_a_second_person() {
    let languages = [fr()];
    let shown = |draft: &GraphDraft, look: &dyn Fn(&Shown<'_>)| {
        look(&Shown { graph: draft.graph(), languages: &languages, responses: &[], official: &[] });
    };
    let asked = |before: &GraphDraft, after: &GraphDraft| {
        let found = std::cell::Cell::new(false);
        shown(before, &|x| shown(after, &|y| found.set(second_person(x, y).contains(&SecondPerson::Question))));
        found.get()
    };
    let (live, gone) = (draft(collect(1, "Merci !")), draft(BlockKind::Team));
    assert!(asked(&gone, &live) && asked(&live, &draft(collect(2, "Merci !"))));
    assert!(asked(&live, &draft(collect(1, "Merci bien !"))));
    assert!(!asked(&live, &live) && !asked(&live, &gone));
    shown(&live, &|x| {
        shown(&draft(collect(1, "Merci, 3 idées !")), &|y| {
            assert!(risks(Some(x), y, fr()).codes.contains(&Risk::Digits));
        });
    });
}

struct Easy;

impl ChallengeCrypto for Easy {
    fn mac(&self, _: &[u8]) -> [u8; 32] {
        [1; 32]
    }
    fn sha256(&self, _: &[u8]) -> [u8; 32] {
        [0; 32]
    }
}

/// Champ piège, preuve, puis contenu : chacun refuse l'envoi à lui seul.
#[test]
fn ac_p5_t16_submission_admitted_whole() {
    let from = "0123456789abcdef.1.4.0.w";
    let make = || ListSubmission {
        locale: "fr".to_owned(),
        from: from.to_owned(),
        joined: joined("r", &[(2, "Amina")]),
        trap: String::new(),
        challenge: issue([1; 16], Difficulty::default(), Timestamp::EPOCH, &Easy).unwrap(),
        solution: "0".to_owned(),
    };
    let entry = make().admit(&Easy).unwrap();
    assert_eq!((entry.locale(), Some(*entry.trail())), (fr(), Trail::parse(from)));
    assert_eq!((entry.joined(), entry.proof().nonce()), (&joined("r", &[(2, "Amina")]), &[1; 16]));
    let refused = |change: &dyn Fn(&mut ListSubmission)| {
        let mut sent = make();
        change(&mut sent);
        sent.admit(&Easy).err()
    };
    assert_eq!(refused(&|s| s.trap = "x".to_owned()), Some(ListRefusal::Trap));
    assert_eq!(refused(&|s| s.solution = "x".to_owned()), Some(ListRefusal::Proof(ProofError::Invalid)));
    assert_eq!(refused(&|s| s.locale = "?".to_owned()), Some(ListRefusal::Incomplete));
    assert_eq!(refused(&|s| s.from = "1.4.0.w".to_owned()), Some(ListRefusal::Incomplete));
    assert_eq!(refused(&|s| s.joined = joined("p", &[])), Some(ListRefusal::Incomplete));
}

/// Un numéro calculé a la forme d'un UUID version 8 et garde le reste de l'empreinte.
#[test]
fn ac_p5_t16_entry_id_from_a_digest() {
    let id = ListEntryId::from_digest([0xff; 16]).as_uuid();
    assert_eq!(id.to_string(), "ffffffff-ffff-8fff-bfff-ffffffffffff");
    assert_eq!(BotListId::from_uuid(list(3).as_uuid()), Ok(list(3)));
}
