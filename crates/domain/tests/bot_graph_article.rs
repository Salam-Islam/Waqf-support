//! P5-T15g : bloc Article (F-BOT-15, BOT §17). Textes et articles inventés.

use domain::bot::graph::risk::Shown;
use domain::bot::graph::second_person::second_person;
use domain::bot::graph::{
    Block, BlockId, BlockKind, Body, Flow, FlowId, FlowKind, Graph, GraphChange, GraphDraft, GraphOp, Said, compare,
    screens, undo,
};
use domain::bot::graph_ready::{GraphCode, GraphPlace, Served, check_graph};
use domain::bot::{Label, Message, Texts};
use domain::response::AllowedLinks;
use domain::{ArticleId, Locale, limits};

#[cfg(test)]
fn b(n: u32) -> BlockId {
    BlockId::new(n).unwrap()
}

#[cfg(test)]
fn loc(code: &str) -> Locale {
    Locale::parse(code).unwrap()
}

#[cfg(test)]
fn page(n: u8) -> ArticleId {
    ArticleId::parse(&format!("0193b5f0-0000-7000-8000-0000000000a{n}")).unwrap()
}

#[cfg(test)]
fn article(n: u8, next: u32) -> BlockKind {
    BlockKind::Article { article: page(n), next: Some(b(next)) }
}

/// Début 1 → Message 2 → ce bloc 3 → article 4 → Équipe 5.
#[cfg(test)]
fn draft(third: BlockKind) -> GraphDraft {
    let text = Texts::new(vec![(loc("fr"), Message::parse("À lire :").unwrap())]).unwrap();
    let kinds = vec![
        BlockKind::Start { next: Some(b(2)) },
        BlockKind::Message { text, next: Some(b(3)) },
        third,
        article(2, 5),
        BlockKind::Team,
    ];
    let blocks = (1..).zip(kinds).map(|(n, kind)| Block { id: b(n), kind }).collect();
    let (id, name) = (FlowId::new(1).unwrap(), Label::parse("Accueil").unwrap());
    GraphDraft::new(Graph::new(vec![Flow { id, name, kind: FlowKind::Default, blocks }]).unwrap(), 0, 6, 2).unwrap()
}

/// L'article se montre avec l'écran suivant, à sa place, par le numéro de son original : aucun texte à écrire dans le bot. Il pèse
/// sa plus grande carte, dans toute langue.
#[test]
fn ac_p5_t15_article_shown_before_the_next_screen() {
    let (live, root) = (draft(article(1, 4)), FlowId::new(1).unwrap());
    let shown = screens(live.graph(), root, &loc("fr"), |_| None).unwrap();
    let [team] = shown.views() else { panic!("un écran") };
    assert!(
        matches!(team.said.as_slice(), [Said::Text(_), Said::Article(a), Said::Article(b)] if (*a, *b) == (page(1), page(2)))
    );
    assert_eq!(team.body, Body::Team);
    let say = |text: &str| BlockKind::Message {
        text: Texts::new(vec![(loc("fr"), Message::parse(text).unwrap())]).unwrap(),
        next: Some(b(4)),
    };
    let plain = screens(draft(say("a")).graph(), root, &loc("fr"), |_| None).unwrap();
    let card = 128
        + 2 * limits::ARTICLE_SLUG_MAX_BYTES
        + 5 * (limits::ARTICLE_TITLE_MAX_CHARS + limits::HELP_DESCRIPTION_MAX_CHARS);
    assert_eq!(shown.weight() - (plain.weight() - 17), card);
}

/// Sans page publiée dans chaque langue servie, le bloc est à reprendre, et le constat nomme la langue.
#[test]
fn ac_p5_t15_ready_checks_articles() {
    let served = |locales: &[&str], articles: Vec<(ArticleId, Locale)>| Served {
        locales: locales.iter().map(|code| loc(code)).collect(),
        responses: vec![],
        pages: vec![],
        tags: vec![],
        lists: vec![],
        products: vec![],
        links: AllowedLinks::default(),
        images: vec![],
        articles,
    };
    let codes = |served: &Served| -> Vec<(GraphCode, GraphPlace, Option<Locale>)> {
        let found = check_graph(draft(article(1, 4)).graph(), served);
        found.into_iter().map(|f| (f.code, f.place, f.locale)).filter(|f| f.0 != GraphCode::MissingText).collect()
    };
    let at = |n, code| (GraphCode::ArticleUnavailable, GraphPlace::Block(b(n)), Some(loc(code)));
    let french = vec![(page(1), loc("fr")), (page(2), loc("fr"))];
    assert_eq!(codes(&served(&["fr"], french.clone())), []);
    assert_eq!(codes(&served(&["fr"], vec![(page(2), loc("fr"))])), [at(3, "fr")]);
    let mixed = [french, vec![(page(1), loc("ar"))]].concat();
    assert_eq!(codes(&served(&["ar", "fr"], mixed)), [at(4, "ar")]);
}

/// Un autre article est un autre réglage du bloc, annulé seul ; ses suites aussi.
#[test]
fn ac_p5_t15_article_compared_and_undone() {
    let live = draft(article(1, 4));
    let (kind, links) = (GraphChange::Kind(b(3)), GraphChange::Links(b(3)));
    for (block, changes) in [
        (article(3, 4), vec![kind]),
        (article(1, 5), vec![links]),
        (article(3, 5), vec![kind, links]),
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

/// Un article a déjà son droit de publier (D14) : le montrer dans le bot ne demande pas une deuxième personne.
#[test]
fn ac_p5_t15_article_needs_no_second_person() {
    let fr = [loc("fr")];
    let (live, other) = (draft(article(1, 4)), draft(article(3, 4)));
    let [before, after] =
        [&live, &other].map(|d| Shown { graph: d.graph(), languages: &fr, responses: &[], official: &[] });
    assert!(second_person(&before, &after).is_empty());
}
