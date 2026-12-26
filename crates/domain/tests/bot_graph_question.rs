//! P5-T15b : bloc Question du bot (F-BOT-14, BOT §17, ADR 0027), sans écran : types de réponse et leurs bornes, nom unique,
//! cinq questions au plus sur un chemin, chacune une fois, réponse citée seulement après sa question. Textes inventés.

use domain::bot::graph::walk::{Tap, offers, start, step};
use domain::bot::graph::{
    AnswerError, AnswerKind, AnswerName, Block, BlockId, BlockKind, Button, Flow, FlowId, FlowKind, Graph, GraphChange,
    GraphDraft, GraphError, GraphOp, GraphOpError, ScreensError, Skip, compare, screens, undo,
};
use domain::bot::graph_ready::{GraphCode, GraphPlace, Served, check_graph};
use domain::bot::{BotError, Label, Level, Message, Piece, Texts};
use domain::response::ResponseError;
use domain::{Locale, ResponseId, limits};
use proptest::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
fn l(code: &str) -> Locale {
    Locale::parse(code).unwrap()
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
fn text(t: &str) -> Texts<Message> {
    Texts::new(vec![(l("fr"), Message::parse(t).unwrap())]).unwrap()
}

#[cfg(test)]
fn word(t: &str) -> Texts<Label> {
    Texts::new(vec![(l("fr"), Label::parse(t).unwrap())]).unwrap()
}

/// Question nommée « Réponse n », qu'on peut passer, les deux sorties vers `next`.
#[cfg(test)]
fn ask(n: u32, next: u32) -> (u32, BlockKind) {
    let kind = BlockKind::Question {
        name: AnswerName::parse(&format!("Réponse {n}")).unwrap(),
        answer: AnswerKind::ShortText,
        text: text("Laquelle ?"),
        fallback: Texts::new(vec![]).unwrap(),
        received: Some(b(next)),
        skipped: Skip::To(Some(b(next))),
    };
    (n, kind)
}

#[cfg(test)]
fn say(n: u32, t: &str, next: u32) -> (u32, BlockKind) {
    (n, BlockKind::Message { text: text(t), next: Some(b(next)) })
}

#[cfg(test)]
fn go(n: u32, next: u32) -> (u32, BlockKind) {
    (n, BlockKind::Start { next: Some(b(next)) })
}

#[cfg(test)]
fn choose(n: u32, t: &str, to: [u32; 2]) -> (u32, BlockKind) {
    let buttons = to.map(|next| Button { label: word("Choix"), next: Some(b(next)) }).to_vec();
    (n, BlockKind::Buttons { text: text(t), buttons })
}

#[cfg(test)]
fn call(n: u32, sub: u32, exits: &[u32]) -> (u32, BlockKind) {
    (n, BlockKind::GoTo { flow: f(sub), exits: exits.iter().map(|e| Some(b(*e))).collect() })
}

#[cfg(test)]
fn flow(id: u32, kind: FlowKind, blocks: Vec<(u32, BlockKind)>) -> Flow {
    let blocks = blocks.into_iter().map(|(n, kind)| Block { id: b(n), kind }).collect();
    Flow { id: f(id), name: Label::parse("Parcours").unwrap(), kind, blocks }
}

#[cfg(test)]
fn sub(exits: usize) -> FlowKind {
    FlowKind::Sub { exits: vec![Label::parse("Fini").unwrap(); exits] }
}

#[cfg(test)]
fn alone(blocks: Vec<(u32, BlockKind)>) -> Result<Graph, GraphError> {
    Graph::new(vec![flow(1, FlowKind::Default, blocks)])
}

#[cfg(test)]
fn served(locales: &[&str]) -> Served {
    let locales = locales.iter().map(|c| l(c)).collect();
    Served { locales, responses: vec![], pages: vec![], tags: vec![] }
}

/// Erreurs du graphe servi en français.
#[cfg(test)]
fn errors(graph: &Graph) -> Vec<(GraphCode, GraphPlace)> {
    let found = check_graph(graph, &served(&["fr"]));
    found.into_iter().filter(|x| x.level == Level::Error).map(|x| (x.code, x.place)).collect()
}

#[test]
fn ac_p5_t15_question_limits() {
    let ok = |kind: AnswerKind, input: &str| kind.read(input).map(|a| a.as_str().to_owned());
    // Texte court : une ligne, 120 caractères ; texte long : 1 000, retours à la ligne gardés. Blancs du bord ôtés.
    for (kind, max) in [
        (AnswerKind::ShortText, limits::BOT_SHORT_ANSWER_MAX_CHARS),
        (AnswerKind::LongText, limits::BOT_LONG_ANSWER_MAX_CHARS),
    ] {
        assert_eq!(ok(kind, &"é".repeat(max)), Ok("é".repeat(max)));
        assert_eq!(ok(kind, &"é".repeat(max + 1)), Err(AnswerError::TooLong));
        assert_eq!(ok(kind, "  Amina \n"), Ok("Amina".to_owned()));
        for empty in ["", " \n ", "\u{200B}"] {
            assert_eq!(ok(kind, empty), Err(AnswerError::Empty));
        }
    }
    assert_eq!((limits::BOT_SHORT_ANSWER_MAX_CHARS, limits::BOT_LONG_ANSWER_MAX_CHARS), (120, 1_000));
    assert_eq!(ok(AnswerKind::ShortText, "Un\nDeux"), Err(AnswerError::Malformed));
    assert_eq!(ok(AnswerKind::ShortText, "Un\tDeux"), Err(AnswerError::Malformed));
    assert_eq!(ok(AnswerKind::LongText, "Un\r\nDeux"), Ok("Un\nDeux".to_owned()));
    // Le balisage reste du texte ; un contrôle de direction est retiré.
    assert_eq!(ok(AnswerKind::ShortText, "<b>a</b>\u{202E}"), Ok("<b>a</b>".to_owned()));
    // Nombre et identifiant : dix chiffres de toute écriture, gardés en chiffres ordinaires.
    for kind in [AnswerKind::Number, AnswerKind::Identifier] {
        assert_eq!(ok(kind, " 0123456789 "), Ok("0123456789".to_owned()));
        for same in ["٠١٢٣٤٥٦٧٨٩", "۰۱۲۳۴۵۶۷۸۹", "০১২৩৪৫৬৭৮৯", "０１２３４５６７８９", "𞥐𞥑𞥒𞥓𞥔𞥕𞥖𞥗𞥘𞥙"]
        {
            assert_eq!(ok(kind, same), Ok("0123456789".to_owned()), "{same}");
        }
        assert_eq!(ok(kind, "01234567890"), Err(AnswerError::TooLong));
        assert_eq!(ok(kind, " "), Err(AnswerError::Empty));
        for bad in ["12a", "-1", "1 2", "1.5", "½", "²", "٠١:"] {
            assert_eq!(ok(kind, bad), Err(AnswerError::Malformed), "{bad}");
        }
    }
    // Date du calendrier, telle que l'envoie un champ de date.
    assert_eq!(ok(AnswerKind::Date, "2028-02-29"), Ok("2028-02-29".to_owned()));
    for old in ["1955-03-12", "1969-12-31", "2000-02-29", "2026-12-31", "2027-04-30"] {
        assert_eq!(ok(AnswerKind::Date, old), Ok(old.to_owned()));
    }
    for bad in
        ["1900-02-29", "2027-04-31", "2027-06-31", "2027-09-31", "2027-11-31", "2027-01-32", "2027-00-10", "2027-01-00"]
    {
        assert_eq!(ok(AnswerKind::Date, bad), Err(AnswerError::Malformed), "{bad}");
    }
    for bad in ["2027-02-29", "2027-13-01", "27-1-1", "01/02/2027", "2027-01-01T00", "+027-01-01"] {
        assert_eq!(ok(AnswerKind::Date, bad), Err(AnswerError::Malformed), "{bad}");
    }
    assert_eq!(ok(AnswerKind::Date, ""), Err(AnswerError::Empty));
    // Une marque de direction invisible, copiée avec la valeur, ne compte pas.
    assert_eq!(ok(AnswerKind::Number, "\u{200F}123\u{200E}"), Ok("123".to_owned()));
    assert_eq!(ok(AnswerKind::Identifier, "\u{61C} 0123456789"), Ok("0123456789".to_owned()));
    assert_eq!(ok(AnswerKind::Date, "\u{200E}2027-01-02"), Ok("2027-01-02".to_owned()));
    assert_eq!(ok(AnswerKind::Number, "\u{200F} \u{200E}"), Err(AnswerError::Empty));
    // Email : la règle du formulaire, écrit comme les autres adresses de l'outil.
    assert_eq!(ok(AnswerKind::Email, "\u{200F}A@Example.ORG"), Ok("a@example.org".to_owned()));
    assert_eq!(ok(AnswerKind::Email, " a@example.org "), Ok("a@example.org".to_owned()));
    assert_eq!(ok(AnswerKind::Email, "a@"), Err(AnswerError::Malformed));
    assert_eq!(ok(AnswerKind::Email, ""), Err(AnswerError::Empty));
    // Une réponse du visiteur ne s'écrit jamais dans un journal.
    assert_eq!(format!("{:?}", AnswerKind::ShortText.read("Amina").unwrap()), "Answer(<masqué>)");
}

#[test]
fn ac_p5_t15_answer_name_limits() {
    let max = limits::BOT_ANSWER_NAME_MAX_CHARS;
    assert_eq!(max, 30);
    assert_eq!(AnswerName::parse(&"é".repeat(max)).unwrap().as_str(), "é".repeat(max));
    assert_eq!(AnswerName::parse(&"é".repeat(max + 1)), Err(BotError::Text(ResponseError::TooLong)));
    assert_eq!(AnswerName::parse("  Prénom ").unwrap().as_str(), "Prénom");
    assert_eq!(AnswerName::parse("  "), Err(BotError::Text(ResponseError::Empty)));
    assert_eq!(AnswerName::parse("Un\nnom"), Err(BotError::NotOneLine));
    assert_eq!(AnswerName::parse("Nom\u{202E}"), Err(BotError::Text(ResponseError::ForbiddenChar)));
    // Unique dans tout le bot, sans tenir compte des majuscules ; le bloc en trop est nommé.
    let named = |n: u32, name: &str| {
        let (n, mut kind) = ask(n, 4);
        if let BlockKind::Question { name: own, .. } = &mut kind {
            *own = AnswerName::parse(name).unwrap();
        }
        (n, kind)
    };
    let two = |a: &str, z: &str| {
        let main = vec![go(1, 2), choose(2, "Quoi ?", [3, 5]), named(3, a), (4, BlockKind::Team), named(5, z)];
        alone(main).map(|_| ())
    };
    assert_eq!(two("Prénom", "Nom"), Ok(()));
    assert_eq!(two("Prénom", "PRÉNOM"), Err(GraphError::AnswerName(b(5))));
}

/// Cinq questions sur un chemin, pas six, sous-parcours dépliés ; deux branches ne s'additionnent pas.
#[test]
fn ac_p5_t15_five_questions_on_a_path() {
    let row = |count: u32| {
        let mut blocks = vec![go(1, 2)];
        blocks.extend((2..2 + count).map(|n| ask(n, n + 1)));
        blocks.push((2 + count, BlockKind::Team));
        blocks
    };
    assert_eq!(limits::BOT_PATH_QUESTIONS_MAX, 5);
    assert_eq!(alone(row(5)).unwrap().depth(f(1)).unwrap().questions, 5);
    assert_eq!(alone(row(6)), Err(GraphError::TooManyQuestions(f(1))));
    // Trois avant un sous-parcours qui en pose deux ou trois.
    let with = |inner: u32| {
        let main = vec![go(1, 2), ask(2, 3), ask(3, 4), ask(4, 5), call(5, 2, &[6]), (6, BlockKind::Team)];
        let mut below = vec![go(20, 21)];
        below.extend((21..21 + inner).map(|n| ask(n, n + 1)));
        below.push((21 + inner, BlockKind::SubEnd { exit: 0 }));
        Graph::new(vec![flow(1, FlowKind::Default, main), flow(2, sub(1), below)]).map(|_| ())
    };
    assert_eq!(with(2), Ok(()));
    assert_eq!(with(3), Err(GraphError::TooManyQuestions(f(1))));
    let branches = vec![
        go(1, 2),
        choose(2, "Quoi ?", [3, 6]),
        ask(3, 4),
        ask(4, 5),
        ask(5, 9),
        ask(6, 7),
        ask(7, 8),
        ask(8, 9),
        (9, BlockKind::Team),
    ];
    assert_eq!(alone(branches).unwrap().depth(f(1)).unwrap().questions, 3);
}

/// Un sous-parcours qui pose une question ne se suit pas deux fois sur un chemin ; sur deux branches, ou par une sortie
/// prise avant la question, si.
#[test]
fn ac_p5_t15_question_once_per_path() {
    let end = |n, exit| (n, BlockKind::SubEnd { exit });
    let below =
        || flow(2, sub(2), vec![go(20, 21), choose(21, "Quoi ?", [22, 24]), ask(22, 23), end(23, 0), end(24, 1)]);
    let build = |main: Vec<(u32, BlockKind)>, below: Flow| {
        Graph::new(vec![flow(1, FlowKind::Default, main), below]).map(|_| ())
    };
    let team = |n| (n, BlockKind::Team);
    let chain = |first: &[u32]| vec![go(1, 2), call(2, 2, first), call(3, 2, &[4, 4]), team(4)];
    assert_eq!(build(chain(&[3, 4]), below()), Err(GraphError::QuestionTwice(b(3))));
    // La sortie 1 se prend sans passer par la question.
    assert_eq!(build(chain(&[4, 3]), below()), Ok(()));
    let split = vec![go(1, 5), choose(5, "Quoi ?", [2, 3]), call(2, 2, &[4, 4]), call(3, 2, &[4, 4]), team(4)];
    assert_eq!(build(split, below()), Ok(()));
    // Sans question, deux fois de suite est permis.
    let quiet = flow(2, sub(2), vec![go(20, 21), choose(21, "Quoi ?", [23, 24]), end(23, 0), end(24, 1)]);
    assert_eq!(build(chain(&[3, 4]), quiet), Ok(()));
    // Une question que rien n'atteint dans le sous-parcours ne compte pas.
    let hidden = flow(2, sub(2), vec![go(20, 21), choose(21, "Quoi ?", [23, 24]), end(23, 0), end(24, 1), ask(22, 23)]);
    assert_eq!(build(chain(&[3, 4]), hidden), Ok(()));
}

#[test]
fn ac_p5_t15_answer_cited_by_number() {
    let pieces = |t: &str| Message::parse(t).map(|m| m.pieces());
    let said = |t: &str| Piece::Text(t.to_owned());
    assert_eq!(
        pieces("Merci {{12}}, à {{3}}"),
        Ok(vec![said("Merci "), Piece::Answer(b(12)), said(", à "), Piece::Answer(b(3))])
    );
    assert_eq!(pieces("{{1}}{{2}} !"), Ok(vec![Piece::Answer(b(1)), Piece::Answer(b(2)), said(" !")]));
    assert_eq!(pieces("Un { seul } et }}"), Ok(vec![said("Un { seul } et }}")]));
    for bad in [
        "a {{",
        "a {{}}",
        "a {{0}}",
        "a {{01}}",
        "a {{+1}}",
        "a {{ 1 }}",
        "a {{Nom}}",
        "a {{{1}}}",
        "a {{4294967296}}",
        "a {{1}} {{x}}",
    ] {
        assert_eq!(pieces(bad), Err(BotError::Reference), "{bad}");
    }
    // Sans la réponse, il doit rester quelque chose à lire.
    assert_eq!(pieces(" {{1}} {{2}}"), Err(BotError::Text(ResponseError::Empty)));
    // Un grand numéro de question n'est pas pris pour un téléphone ; un numéro coupé par une réponse reste refusé.
    assert!(pieces("Merci {{4294967295}}").is_ok());
    assert_eq!(pieces("Au 06 12 34{{1}} 56 78"), Err(BotError::Text(ResponseError::Number)));
    assert_eq!(pieces("Sur exemple{{1}}.com"), Err(BotError::Text(ResponseError::WebAddress)));
    assert_eq!(pieces("Sur exemple.com{{1}}9"), Err(BotError::Text(ResponseError::WebAddress)));
    // Un bouton ou un mot de remplacement ne cite rien.
    assert_eq!(Label::parse("{{1}} a"), Err(BotError::Reference));
    assert!(Label::parse("{a} }}").is_ok());
}

/// Une réponse citée doit pouvoir avoir été demandée avant, sur au moins un chemin, sous-parcours compris.
#[test]
fn ac_p5_t15_answer_used_before_asked_not_ready() {
    let team = |n| (n, BlockKind::Team);
    let wrong = |n| (GraphCode::AnswerNotAsked, GraphPlace::Block(b(n)));
    let main = |blocks| errors(&alone(blocks).unwrap());
    assert_eq!(main(vec![go(1, 2), ask(2, 3), say(3, "Merci {{2}}", 4), team(4)]), []);
    assert_eq!(main(vec![go(1, 3), say(3, "Merci {{2}}", 2), ask(2, 4), team(4)]), [wrong(3)]);
    // Question retirée, ou numéro d'un autre bloc ; un seul constat par bloc.
    assert_eq!(main(vec![go(1, 3), say(3, "{{9}} et {{1}} et {{8}}", 4), team(4)]), [wrong(3)]);
    // L'autre branche y mène aussi : le mot de remplacement s'y affiche.
    let joined = vec![go(1, 5), choose(5, "Quoi ?", [2, 3]), ask(2, 3), choose(3, "Bien, {{2}} ?", [4, 4]), team(4)];
    assert_eq!(main(joined), []);
    // Une question ne se cite pas elle-même, mais cite une question d'avant.
    let prompt = |t: &str| {
        let (n, mut kind) = ask(3, 4);
        if let BlockKind::Question { text: own, .. } = &mut kind {
            *own = text(t);
        }
        (n, kind)
    };
    assert_eq!(main(vec![go(1, 2), ask(2, 3), prompt("Et {{2}} ?"), team(4)]), []);
    assert_eq!(main(vec![go(1, 2), ask(2, 3), prompt("Et {{3}} ?"), team(4)]), [wrong(3)]);

    // Sous-parcours : demandé avant l'appel et cité dedans ; demandé dedans et cité après, par la sortie qui suit la
    // question seulement.
    let end = |n, exit| (n, BlockKind::SubEnd { exit });
    let two =
        |main, below| errors(&Graph::new(vec![flow(1, FlowKind::Default, main), flow(2, sub(2), below)]).unwrap());
    let quoting = |cited: &str| vec![go(20, 21), choose(21, cited, [22, 23]), end(22, 0), end(23, 1)];
    assert_eq!(two(vec![go(1, 2), ask(2, 3), call(3, 2, &[4, 4]), team(4)], quoting("Bien, {{2}} ?")), []);
    assert_eq!(two(vec![go(1, 3), call(3, 2, &[2, 2]), ask(2, 4), team(4)], quoting("Bien, {{2}} ?")), [wrong(21)]);
    let asking = || vec![go(20, 21), choose(21, "Quoi ?", [24, 23]), ask(24, 22), end(22, 0), end(23, 1)];
    let after = |exits| vec![go(1, 3), call(3, 2, exits), say(5, "Merci {{24}}", 4), say(6, "Bien.", 4), team(4)];
    assert_eq!(two(after(&[5, 6]), asking()), []);
    assert_eq!(two(after(&[6, 5]), asking()), [wrong(5)]);
}

/// Deux moitiés de coordonnées, acceptées chacune seule, ne se rejoignent pas chez le visiteur qui passe la question.
#[test]
fn ac_p5_t15_fallback_never_completes_contact_details() {
    let found = |said: &str, fallback: &str| {
        let (_, mut kind) = ask(2, 3);
        if let BlockKind::Question { fallback: own, .. } = &mut kind {
            *own = word(fallback);
        }
        errors(&alone(vec![go(1, 2), (2, kind), say(3, said, 4), (4, BlockKind::Team)]).unwrap())
    };
    let hidden = [(GraphCode::HiddenContact, GraphPlace::Block(b(3)))];
    assert_eq!(found("Appelez le 06 12 {{2}}", "56 78 90"), hidden);
    assert_eq!(found("Voir exemple{{2}}", ".com"), hidden);
    assert_eq!(found("Bonjour {{2}}, bienvenue", "cher fidèle"), []);
}

/// Un numéro cité mais absent est réservé : une question ajoutée plus tard ne le reprend pas.
#[test]
fn ac_p5_t15_cited_number_never_reused() {
    let blocks = |cited: &str| alone(vec![go(1, 2), say(2, cited, 3), (3, BlockKind::Team)]).unwrap();
    assert_eq!(GraphDraft::new(blocks("Merci {{4}}"), 0, 4, 2), Err(GraphOpError::Fresh));
    let draft = GraphDraft::new(blocks("Merci {{4}}"), 0, 5, 2).unwrap();
    let (_, kind) = say(2, "Merci {{5}}", 3);
    assert_eq!(draft.decide(GraphOp::SetBlock { id: b(2), kind }), Err(GraphOpError::Fresh));
}

#[test]
fn ac_p5_t15_question_ready_texts() {
    let question = |fallback: Texts<Label>, skipped| {
        let (n, mut kind) = ask(2, 3);
        if let BlockKind::Question { fallback: own, skipped: exit, .. } = &mut kind {
            (*own, *exit) = (fallback, skipped);
        }
        alone(vec![go(1, 2), (n, kind), (3, BlockKind::Team)]).unwrap()
    };
    let seen = |graph: &Graph, locales: &[&str]| -> Vec<_> {
        let found = check_graph(graph, &served(locales));
        found.into_iter().map(|x| (x.level, x.code, x.place, x.locale)).collect()
    };
    let at = GraphPlace::Block(b(2));
    let none = || Texts::new(vec![]).unwrap();
    let to = Skip::To(Some(b(3)));
    // Intitulé absent dans une langue servie : erreur ; mot de remplacement vide partout : permis.
    assert_eq!(seen(&question(none(), to), &["fr"]), []);
    assert_eq!(seen(&question(none(), to), &["fr", "ar"]), [(Level::Error, GraphCode::MissingText, at, Some(l("ar")))]);
    // Écrit dans une langue, oublié dans l'autre : conseil.
    assert_eq!(
        seen(&question(word("ami"), to), &["fr", "ar"]),
        [
            (Level::Error, GraphCode::MissingText, at, Some(l("ar"))),
            (Level::Advice, GraphCode::MissingFallback, at, Some(l("ar"))),
        ]
    );
    // « Passer » sans suite : à relier ; interdit de passer : rien à relier.
    assert_eq!(seen(&question(none(), Skip::To(None)), &["fr"]), [(Level::Error, GraphCode::Unlinked, at, None)]);
    assert_eq!(seen(&question(none(), Skip::Never), &["fr"]), []);
}

#[test]
fn ac_p5_t15_question_walk() {
    let (n, mut kind) = ask(2, 3);
    if let BlockKind::Question { skipped, .. } = &mut kind {
        *skipped = Skip::To(Some(b(4)));
    }
    let blocks = |kind| vec![go(1, 2), (n, kind), say(3, "Merci.", 4), (4, BlockKind::Team)];
    let graph = alone(blocks(kind.clone())).unwrap();
    let screen = start(&graph, f(1)).unwrap().screen;
    let passed = |graph: &Graph, tap| step(graph, f(1), screen, tap).map(|a| a.passed);
    assert_eq!(passed(&graph, Tap::Received), Some(vec![b(3)]));
    assert_eq!(passed(&graph, Tap::Skipped), Some(vec![]));
    if let BlockKind::Question { skipped, .. } = &mut kind {
        *skipped = Skip::Never;
    }
    let strict = alone(blocks(kind)).unwrap();
    assert_eq!(passed(&strict, Tap::Skipped), None);
    // Obligatoire ou non, l'équipe reste joignable.
    assert!(offers(&strict, f(1), screen, Tap::WriteTeam) && offers(&strict, f(1), screen, Tap::Received));
    // La page ne sait pas encore poser une question ni insérer une réponse (P5-T15c) : rien n'est montré à moitié.
    let shown = |graph: &Graph| screens(graph, f(1), &l("fr"), |_: ResponseId| None).err();
    assert_eq!(shown(&strict), Some(ScreensError::Unshowable(b(2))));
    let citing = alone(vec![go(1, 3), say(3, "Merci {{2}}", 4), (4, BlockKind::Team)]).unwrap();
    assert_eq!(shown(&citing), Some(ScreensError::Unshowable(b(3))));
    let citing = alone(vec![go(1, 3), choose(3, "Bien, {{2}} ?", [4, 4]), (4, BlockKind::Team)]).unwrap();
    assert_eq!(shown(&citing), Some(ScreensError::Unshowable(b(3))));
}

/// Nom, type et mot de remplacement forment un seul écart ; l'annuler garde l'intitulé et les suites d'aujourd'hui.
#[test]
fn ac_p5_t15_question_settings_undone_alone() {
    let live = alone(vec![go(1, 2), ask(2, 3), (3, BlockKind::Team)]).unwrap();
    let changed = |edit: fn(&mut BlockKind)| {
        let (_, mut kind) = ask(2, 3);
        edit(&mut kind);
        alone(vec![go(1, 2), (2, kind), (3, BlockKind::Team)]).unwrap()
    };
    let edits: [fn(&mut BlockKind); 3] = [
        |k| {
            if let BlockKind::Question { name, .. } = k {
                *name = AnswerName::parse("Prénom").unwrap();
            }
        },
        |k| {
            if let BlockKind::Question { answer, .. } = k {
                *answer = AnswerKind::Email;
            }
        },
        |k| {
            if let BlockKind::Question { fallback, .. } = k {
                *fallback = word("ami");
            }
        },
    ];
    for edit in edits {
        assert_eq!(compare(&live, &changed(edit)), [GraphChange::Kind(b(2))]);
    }
    let draft = changed(|k| {
        if let BlockKind::Question { name, answer, text: own, fallback, .. } = k {
            *name = AnswerName::parse("Prénom").unwrap();
            (*answer, *own, *fallback) = (AnswerKind::Email, text("Votre prénom ?"), word("ami"));
        }
    });
    let found = compare(&live, &draft);
    assert_eq!(found.len(), 2);
    let undone = |draft: &Graph, change| {
        let op = undo(&live, draft, change).unwrap();
        GraphDraft::new(draft.clone(), 0, 9, 9).unwrap().decide(op).unwrap().0.graph().clone()
    };
    let half = undone(&draft, GraphChange::Kind(b(2)));
    assert_eq!(compare(&live, &half), found[1..]);
    assert_eq!(undone(&half, found[1]), live);
    // « On peut passer » retiré : lui seul revient, l'intitulé et le nom écrits depuis restent.
    let strict = changed(|k| {
        if let BlockKind::Question { skipped, .. } = k {
            *skipped = Skip::Never;
        }
    });
    assert_eq!(compare(&live, &strict), [GraphChange::Links(b(2))]);
    assert_eq!(undone(&strict, GraphChange::Links(b(2))), live);
    let both = changed(|k| {
        if let BlockKind::Question { name, text: own, skipped, .. } = k {
            (*name, *own, *skipped) = (AnswerName::parse("Prénom").unwrap(), text("Votre prénom ?"), Skip::Never);
        }
    });
    let kept = undone(&both, GraphChange::Links(b(2)));
    let left: Vec<GraphChange> = compare(&live, &both).into_iter().filter(|c| *c != GraphChange::Links(b(2))).collect();
    assert_eq!(left.len(), 2);
    assert_eq!(compare(&live, &kept), left);
}

/// Les gestes gardent les règles : une question insérée garde la suite, un nom repris est refusé sans effet.
#[test]
fn ac_p5_t15_question_gestures() {
    let graph = alone(vec![go(1, 2), (2, BlockKind::Team)]).unwrap();
    let draft = GraphDraft::new(graph, 0, 3, 2).unwrap();
    let free = |n| {
        let (_, mut kind) = ask(n, 2);
        if let BlockKind::Question { received, skipped, .. } = &mut kind {
            (*received, *skipped) = (None, Skip::To(None));
        }
        kind
    };
    let insert = |kind| GraphOp::InsertBlock { from: b(1), exit: 0, kind };
    let (after, inverse) = draft.decide(insert(free(3))).unwrap();
    let block = after.graph().flows()[0].blocks.last().unwrap();
    assert_eq!(block.kind.exits(), [Some(b(2)), None]);
    let (skip, _) = after.decide(GraphOp::Link { from: b(3), exit: 1, to: Some(b(2)) }).unwrap();
    assert_eq!(skip.graph().flows()[0].blocks.last().unwrap().kind.exits(), [Some(b(2)), Some(b(2))]);
    assert_eq!(after.decide(insert(free(3))), Err(GraphOpError::Graph(GraphError::AnswerName(b(4)))));
    assert_eq!(after.decide(inverse).unwrap().0.graph(), draft.graph());
}

/// Un parcours (1 à 7) qui appelle peut-être un sous-parcours à deux sorties (20 à 25), liens vers l'avant seulement : jamais
/// de boucle. Le dernier bloc de chacun le finit.
#[cfg(test)]
fn any_flows() -> impl Strategy<Value = Vec<Flow>> {
    let picks = |n| proptest::collection::vec((0usize..4, 1u32..4, 1u32..4), n);
    (picks(5), picks(4)).prop_map(|(main, below)| {
        let kinds = |first: u32, last: u32, picks: Vec<(usize, u32, u32)>, in_sub: bool| {
            let mut blocks = vec![go(first, first + 1)];
            for (n, (sort, x, y)) in (first + 1..).zip(picks) {
                let (x, y) = ((n + x).min(last), (n + y).min(last));
                let (_, mut kind) = match sort {
                    0 => say(n, "Suite.", x),
                    1 => ask(n, x),
                    2 if in_sub && x == last => (n, BlockKind::SubEnd { exit: 1 }),
                    2 if !in_sub => call(n, 2, &[x, y]),
                    _ => choose(n, "Quoi ?", [x, y]),
                };
                if let BlockKind::Question { skipped, .. } = &mut kind {
                    *skipped = if x == y { Skip::Never } else { Skip::To(Some(b(y))) };
                }
                blocks.push((n, kind));
            }
            blocks
        };
        let mut main = kinds(1, 7, main, false);
        main.push((7, BlockKind::Team));
        let mut below = kinds(20, 25, below, true);
        below.push((25, BlockKind::SubEnd { exit: 0 }));
        vec![flow(1, FlowKind::Default, main), flow(2, sub(2), below)]
    })
}

/// Tous les chemins, un par un : questions déjà posées à chaque bloc, et vrai si l'une se pose deux fois.
#[cfg(test)]
fn follow(
    flows: &[Flow],
    at: (BlockId, Option<BlockId>),
    asked: &[BlockId],
    seen: &mut BTreeMap<BlockId, BTreeSet<BlockId>>,
) -> bool {
    let find = |id| flows.iter().flat_map(|f| &f.blocks).find(|x| x.id == id).unwrap();
    let (id, call) = at;
    let (kind, mut asked) = (&find(id).kind, asked.to_vec());
    seen.entry(id).or_default().extend(&asked);
    let mut twice = false;
    if kind.asks() {
        twice = asked.contains(&id);
        asked.push(id);
    }
    let next: Vec<_> = match kind {
        BlockKind::GoTo { .. } => vec![(b(20), Some(id))],
        BlockKind::SubEnd { exit } => {
            find(call.unwrap()).kind.exits()[*exit].map(|to| (to, None)).into_iter().collect()
        }
        _ => kind.exits().into_iter().flatten().map(|to| (to, call)).collect(),
    };
    next.into_iter().fold(twice, |twice, at| follow(flows, at, &asked, seen) || twice)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_000))]
    /// Le calcul en une traversée dit la même chose que tous les chemins suivis un par un : question posée deux fois
    /// refusée, et citation permise si et seulement si un chemin pose la question avant.
    #[test]
    fn ac_p5_t15_asked_before_agrees_with_every_path(flows in any_flows()) {
        let mut seen = BTreeMap::new();
        let twice = follow(&flows, (b(1), None), &[], &mut seen);
        let graph = match Graph::new(flows.clone()) {
            Err(GraphError::TooManyQuestions(_) | GraphError::TooManyScreens(_)) => return Ok(()),
            Err(error) => {
                prop_assert!(twice && matches!(error, GraphError::QuestionTwice(_)), "{error:?}");
                return Ok(());
            }
            Ok(graph) => graph,
        };
        prop_assert!(!twice);
        let questions = || graph.flows().iter().flat_map(|f| &f.blocks).filter(|x| x.kind.asks()).map(|x| x.id);
        for asked in questions() {
            let mut citing = flows.clone();
            for block in citing.iter_mut().flat_map(|f| &mut f.blocks) {
                if let BlockKind::Message { text: own, .. } | BlockKind::Buttons { text: own, .. } = &mut block.kind {
                    *own = text(&format!("Suite {{{{{}}}}}", asked.get()));
                }
            }
            let wrong: Vec<BlockId> = errors(&Graph::new(citing.clone()).unwrap())
                .into_iter()
                .filter_map(|(code, place)| match place {
                    GraphPlace::Block(id) if code == GraphCode::AnswerNotAsked => Some(id),
                    _ => None,
                })
                // Un sous-parcours que rien n'appelle n'est sur aucun chemin.
                .filter(|id| seen.contains_key(id))
                .collect();
            let cites = |x: &&Block| !x.kind.cited().is_empty();
            let expected: Vec<BlockId> = citing
                .iter()
                .flat_map(|f| &f.blocks)
                .filter(cites)
                .filter(|x| seen.get(&x.id).is_some_and(|before| !before.contains(&asked)))
                .map(|x| x.id)
                .collect();
            prop_assert_eq!(wrong, expected);
        }
    }
}
