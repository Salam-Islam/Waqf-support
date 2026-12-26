//! P5-T15f : bloc Image (F-BOT-15, BOT §17). Textes et images inventés.

use domain::bot::graph::risk::{Risk, Shown, risks};
use domain::bot::graph::second_person::{SecondPerson, second_person};
use domain::bot::graph::{
    Block, BlockId, BlockKind, Body, Button, Flow, FlowId, FlowKind, Graph, GraphChange, GraphDraft, GraphOp, Said,
    ScreensError, TextOf, compare, screens, undo,
};
use domain::bot::graph_ready::{GraphCode, GraphPlace, Served, check_graph};
use domain::bot::{BotError, Description, Label, Message, Texts};
use domain::response::{AllowedLinks, ResponseError};
use domain::{ArticleImageId, Locale, limits};

#[cfg(test)]
fn b(n: u32) -> BlockId {
    BlockId::new(n).unwrap()
}

#[cfg(test)]
fn loc(code: &str) -> Locale {
    Locale::parse(code).unwrap()
}

#[cfg(test)]
fn picture(n: u8) -> ArticleImageId {
    ArticleImageId::parse(&format!("0193b5f0-0000-7000-8000-0000000000c{n}")).unwrap()
}

#[cfg(test)]
fn image(n: u8, text: &str, next: u32) -> BlockKind {
    let text = Texts::new(vec![(loc("fr"), Description::parse(text).unwrap())]).unwrap();
    BlockKind::Image { image: picture(n), text, next: Some(b(next)) }
}

/// Début 1 → Message 2 → image 3 → Boutons 4 : « Oui » → image 5 → Équipe 7 ; « Non » → Équipe 7. Image 6, comme 5, hors
/// du chemin de « Non ».
#[cfg(test)]
fn draft(third: BlockKind) -> GraphDraft {
    let say = |t: &str| Texts::new(vec![(loc("fr"), Message::parse(t).unwrap())]).unwrap();
    let to = |t: &str, next| {
        let label = Texts::new(vec![(loc("fr"), Label::parse(t).unwrap())]).unwrap();
        Button { label, next: Some(b(next)) }
    };
    let kinds = vec![
        BlockKind::Start { next: Some(b(2)) },
        BlockKind::Message { text: say("Regardez l'écran."), next: Some(b(3)) },
        third,
        BlockKind::Buttons { text: say("Le voyez-vous ?"), buttons: vec![to("Oui", 5), to("Non", 7)] },
        image(2, "Menu Réglages ouvert", 6),
        image(1, "Le même écran", 7),
        BlockKind::Team,
    ];
    let blocks = (1..).zip(kinds).map(|(n, kind)| Block { id: b(n), kind }).collect();
    let (id, name) = (FlowId::new(1).unwrap(), Label::parse("Accueil").unwrap());
    GraphDraft::new(Graph::new(vec![Flow { id, name, kind: FlowKind::Default, blocks }]).unwrap(), 0, 8, 2).unwrap()
}

#[cfg(test)]
fn live() -> GraphDraft {
    draft(image(1, "Écran d'accueil", 4))
}

/// L'image se montre avec l'écran suivant, à sa place parmi les messages ; sans description dans cette langue, rien.
#[test]
fn ac_p5_t15_image_shown_before_the_next_screen() {
    let graph = live();
    let root = FlowId::new(1).unwrap();
    let shown = screens(graph.graph(), root, &loc("fr"), |_| None).unwrap();
    let said: Vec<&[Said]> = shown.views().iter().map(|v| v.said.as_slice()).collect();
    let [first, team] = said.as_slice() else { panic!("deux écrans") };
    assert!(
        matches!(first, [Said::Text(_), Said::Image(id, text)] if (*id, text.as_str()) == (picture(1), "Écran d'accueil"))
    );
    let seen = |n, text: &str| Said::Image(picture(n), text.to_owned());
    assert_eq!(*team, [seen(2, "Menu Réglages ouvert"), seen(1, "Le même écran")]);
    assert_eq!(shown.views()[1].body, Body::Team);
    let mute = BlockKind::Image { image: picture(1), text: Texts::new(vec![]).unwrap(), next: Some(b(4)) };
    let missing = screens(draft(mute).graph(), root, &loc("fr"), |_| None);
    assert_eq!(missing, Err(ScreensError::Unshowable(b(3))));
    // Une image citée deux fois est la même image.
    assert_eq!(graph.graph().images().into_iter().collect::<Vec<_>>(), [picture(1), picture(2)]);
}

/// Quatre images avec un même écran, pas cinq : elles partent toutes à la fois.
#[test]
fn ac_p5_t15_image_count_per_screen_is_bounded() {
    let shown = |count: u32| {
        let kinds = std::iter::once(BlockKind::Start { next: Some(b(2)) })
            .chain((0..count).map(|n| image(1, "Écran", n + 3)))
            .chain([BlockKind::Team]);
        let blocks = (1..).zip(kinds).map(|(n, kind)| Block { id: b(n), kind }).collect();
        let (id, name) = (FlowId::new(1).unwrap(), Label::parse("Accueil").unwrap());
        let graph = Graph::new(vec![Flow { id, name, kind: FlowKind::Default, blocks }]).unwrap();
        screens(&graph, id, &loc("fr"), |_| None).map(|s| s.views().len())
    };
    assert_eq!(shown(4), Ok(1));
    assert_eq!(shown(5), Err(ScreensError::TooLarge));
}

/// La description : une ligne, 300 caractères au plus, ni citation ni coordonnées.
#[test]
fn ac_p5_t15_image_description_is_one_plain_line() {
    let max = limits::ARTICLE_IMAGE_TEXT_MAX_CHARS;
    assert_eq!(Description::parse(&"é".repeat(max)).map(|d| d.as_str().chars().count()), Ok(max));
    for (text, error) in [
        ("é".repeat(max + 1), BotError::Text(ResponseError::TooLong)),
        (" ".to_owned(), BotError::Text(ResponseError::Empty)),
        ("Un\nDeux".to_owned(), BotError::NotOneLine),
        ("Bonjour {{12}}".to_owned(), BotError::Reference),
    ] {
        assert_eq!(Description::parse(&text), Err(error), "{text}");
    }
    assert!(matches!(Description::parse("Écrire à aide@example.org"), Err(BotError::Text(_))));
}

/// Copie absente ou pas prête, description absente d'une langue servie : pas prêt.
#[test]
fn ac_p5_t15_ready_checks_images() {
    let full = Served {
        locales: vec![loc("fr")],
        responses: vec![],
        pages: vec![],
        tags: vec![],
        lists: vec![],
        products: vec![],
        links: AllowedLinks::default(),
        images: vec![picture(1), picture(2)],
        articles: vec![],
    };
    let codes = |served: &Served| -> Vec<(GraphCode, GraphPlace)> {
        check_graph(live().graph(), served).into_iter().map(|f| (f.code, f.place)).collect()
    };
    let at = |n| GraphPlace::Block(b(n));
    assert_eq!(codes(&full), []);
    let one = Served { images: vec![picture(2)], ..full.clone() };
    assert_eq!(codes(&one), [(GraphCode::ImageUnavailable, at(3)), (GraphCode::ImageUnavailable, at(6))]);
    let arabic = codes(&Served { locales: vec![loc("ar")], ..full });
    for n in [3, 5, 6] {
        assert!(arabic.contains(&(GraphCode::MissingText, at(n))), "{n}");
    }
}

/// L'image et sa description se disent à part, et s'annulent chacune seule.
#[test]
fn ac_p5_t15_image_compared_and_undone() {
    let live = live();
    let text = GraphChange::Text { block: b(3), at: TextOf::Block, locale: loc("fr") };
    let (kind, links) = (GraphChange::Kind(b(3)), GraphChange::Links(b(3)));
    for (block, changes) in [
        (image(2, "Écran d'accueil", 4), vec![kind]),
        (image(1, "Écran éteint", 4), vec![text]),
        (image(1, "Écran d'accueil", 7), vec![links]),
        (image(2, "Écran éteint", 7), vec![kind, links, text]),
        (BlockKind::Team, vec![kind, links]),
    ] {
        let mut changed = live.decide(GraphOp::SetBlock { id: b(3), kind: block.clone() }).unwrap().0;
        assert_eq!(compare(live.graph(), changed.graph()), changes);
        if block == BlockKind::Team {
            // Une autre sorte reprend tout le bloc.
            let op = undo(live.graph(), changed.graph(), kind).unwrap();
            assert_eq!(changed.decide(op).unwrap().0.graph(), live.graph());
            continue;
        }
        for (left, change) in (0..changes.len()).rev().zip(changes) {
            let op = undo(live.graph(), changed.graph(), change).unwrap();
            changed = changed.decide(op).unwrap().0;
            assert_eq!(compare(live.graph(), changed.graph()).len(), left, "{change:?} : cet écart seul");
        }
        assert_eq!(changed.graph(), live.graph());
    }
}

/// Une image neuve, remplacée ou décrite autrement demande une deuxième personne ; en retirer une, ou la laisser, non.
#[test]
fn ac_p5_t15_new_image_needs_a_second_person() {
    fn shown<'a>(draft: &'a GraphDraft, languages: &'a [Locale]) -> Shown<'a> {
        Shown { graph: draft.graph(), languages, responses: &[], official: &[] }
    }
    let (fr, ar, live) = ([loc("fr")], [loc("ar")], live());
    let asked = |before: &GraphDraft, after: &GraphDraft, languages: &[Locale]| {
        second_person(&shown(before, languages), &shown(after, languages)).contains(&SecondPerson::Image)
    };
    let gone = draft(BlockKind::Message {
        text: Texts::new(vec![(loc("fr"), Message::parse("Sans image").unwrap())]).unwrap(),
        next: Some(b(4)),
    });
    for after in [draft(image(2, "Écran d'accueil", 4)), draft(image(1, "Écran éteint", 4))] {
        assert!(asked(&live, &after, &fr));
        assert!(!asked(&live, &after, &ar), "langue non servie");
    }
    assert!(asked(&gone, &live, &fr));
    assert!(!asked(&live, &gone, &fr));
    assert!(!asked(&live, &live, &fr));
    assert_eq!(SecondPerson::Image.as_str(), "image");
    // La description compte comme tout texte servi dans l'alerte aux administrateurs.
    let digits = draft(image(1, "Écran 3", 4));
    let found = risks(Some(&shown(&live, &fr)), &shown(&digits, &fr), loc("fr"));
    assert!(found.codes.contains(&Risk::Digits) && found.languages.contains(&loc("fr")));
}
