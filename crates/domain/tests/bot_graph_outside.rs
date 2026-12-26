//! P5-T15e : blocs Lien, Vidéo et « Classer la demande » (F-BOT-15, BOT §17). Textes et adresses inventés.

use domain::bot::graph::joined::Joined;
use domain::bot::graph::risk::{Risk, Shown, risks};
use domain::bot::graph::second_person::{SecondPerson, second_person};
use domain::bot::graph::walk::{At, Origin};
use domain::bot::graph::{
    Block, BlockId, BlockKind, Body, Button, Filed, Filing, Flow, FlowId, FlowKind, Go, Graph, GraphChange, GraphDraft,
    GraphOp, Said, ScreensError, TextOf, compare, screens, undo,
};
use domain::bot::graph_ready::{GraphCode, GraphPlace, Served, check_graph};
use domain::bot::{Label, Message, Texts};
use domain::catalogue::CatalogueCode;
use domain::conversation::Priority;
use domain::response::{AllowedLinks, LinkParts, ResponseError};
use domain::youtube::YouTube;
use domain::{Locale, TagId};

#[cfg(test)]
fn b(n: u32) -> BlockId {
    BlockId::new(n).unwrap()
}

#[cfg(test)]
fn loc(code: &str) -> Locale {
    Locale::parse(code).unwrap()
}

#[cfg(test)]
fn label(t: &str) -> Texts<Label> {
    Texts::new(vec![(loc("fr"), Label::parse(t).unwrap())]).unwrap()
}

#[cfg(test)]
fn say(t: &str) -> Texts<Message> {
    Texts::new(vec![(loc("fr"), Message::parse(t).unwrap())]).unwrap()
}

#[cfg(test)]
fn tag(n: u8) -> TagId {
    TagId::parse(&format!("0193b5f0-0000-7000-8000-0000000000b{n}")).unwrap()
}

#[cfg(test)]
fn link(text: &str, url: &str, next: u32) -> BlockKind {
    BlockKind::Link { text: label(text), to: LinkParts::parse(url).unwrap(), next: Some(b(next)) }
}

#[cfg(test)]
fn video(title: &str, url: &str, next: u32) -> BlockKind {
    BlockKind::Video { title: label(title), video: YouTube::parse(url).unwrap(), next: Some(b(next)) }
}

#[cfg(test)]
fn mark(set: Filing, next: u32) -> BlockKind {
    BlockKind::Mark { set, next: Some(b(next)) }
}

#[cfg(test)]
fn product(code: &str) -> CatalogueCode {
    CatalogueCode::parse(code).unwrap()
}

const PAGE: &str = "https://example.org/aide/heure";
const FILM: &str = "https://youtu.be/dQw4w9_Wg-Q?t=90";

/// Début 1 → Boutons 2 : « Horloge » → lien 3 → vidéo 4 → étiquette 5 → priorité haute 6 → produit 7 → Équipe 8 ;
/// « Autre » → étiquette 9 → étiquette 10 (la même) → étiquette 5.
#[cfg(test)]
fn kinds() -> Vec<BlockKind> {
    let to = |t: &str, next| Button { label: label(t), next: Some(b(next)) };
    vec![
        BlockKind::Start { next: Some(b(2)) },
        BlockKind::Buttons { text: say("Quel souci ?"), buttons: vec![to("Horloge", 3), to("Autre", 9)] },
        link("Régler l'heure", PAGE, 4),
        video("Voir le réglage", FILM, 5),
        mark(Filing::Tag(tag(1)), 6),
        mark(Filing::Priority(Priority::High), 7),
        mark(Filing::Product(product("horloge")), 8),
        BlockKind::Team,
        mark(Filing::Tag(tag(2)), 10),
        mark(Filing::Tag(tag(2)), 5),
    ]
}

#[cfg(test)]
fn draft(kinds: Vec<BlockKind>) -> GraphDraft {
    let blocks = (1..).zip(kinds).map(|(n, kind)| Block { id: b(n), kind }).collect();
    let (id, name) = (FlowId::new(1).unwrap(), Label::parse("Accueil").unwrap());
    GraphDraft::new(Graph::new(vec![Flow { id, name, kind: FlowKind::Default, blocks }]).unwrap(), 0, 11, 2).unwrap()
}

#[cfg(test)]
fn with(n: u32, kind: BlockKind) -> GraphDraft {
    draft(kinds()).decide(GraphOp::SetBlock { id: b(n), kind }).unwrap().0
}

#[cfg(test)]
fn team() -> Origin {
    Origin::Block(At { flow: FlowId::new(1).unwrap(), block: b(8), call: None })
}

/// Un lien et une vidéo se montrent avec l'écran suivant, dans l'ordre ; un classement ne se montre pas.
#[test]
fn ac_p5_t15_link_and_video_shown_before_the_next_screen() {
    let graph = draft(kinds());
    let shown = screens(graph.graph(), FlowId::new(1).unwrap(), &loc("fr"), |_| None).unwrap();
    let [menu, first] = shown.views() else { panic!("deux écrans") };
    assert_eq!(first.body, Body::Team);
    // Rien à montrer après « Autre » : son classement ne se voit pas, le bouton ouvre le formulaire.
    let ways: Vec<Go> = menu.choices.iter().take(2).map(|(_, go)| *go).collect();
    assert_eq!(ways, [Go::Screen(1), Go::Form(team())]);
    let link = Said::Link("Régler l'heure".to_owned(), LinkParts::parse(PAGE).unwrap());
    let film = Said::Video("Voir le réglage".to_owned(), YouTube::parse(FILM).unwrap());
    assert_eq!(first.said, [link, film]);
    // Sans texte dans cette langue, l'écran ne se montre pas.
    for n in [3, 4] {
        let mut kinds = kinds();
        if let Some(BlockKind::Link { text, .. } | BlockKind::Video { title: text, .. }) = kinds.get_mut(n - 1) {
            *text = Texts::new(vec![]).unwrap();
        }
        let missing = screens(draft(kinds).graph(), FlowId::new(1).unwrap(), &loc("fr"), |_| None);
        assert_eq!(missing, Err(ScreensError::Unshowable(b(u32::try_from(n).unwrap()))));
    }
}

/// Le classement vient du seul chemin suivi : chaque étiquette une fois, le dernier produit et la dernière priorité.
#[test]
fn ac_p5_t15_filing_follows_the_replayed_path() {
    let filed = |draft: &GraphDraft, path: &str| {
        Joined::parse(Some(path), std::iter::empty()).check(draft.graph(), team()).filed
    };
    let all = |tags: &[u8]| Filed {
        tags: tags.iter().map(|n| tag(*n)).collect(),
        product: Some(product("horloge")),
        priority: Some(Priority::High),
    };
    assert_eq!(filed(&draft(kinds()), "0"), all(&[1]));
    assert_eq!(filed(&draft(kinds()), "1"), all(&[2, 1]));
    let last = with(9, mark(Filing::Priority(Priority::Low), 5));
    assert_eq!(filed(&last, "1"), all(&[1]));
    // Suite forgée, écran d'où l'on n'a rien traversé, ou chemin non vérifié : rien.
    let sent = Joined::parse(Some("0"), std::iter::empty());
    let wrote = Origin::WriteTeam(At { flow: FlowId::new(1).unwrap(), block: b(2), call: None });
    assert_eq!(filed(&draft(kinds()), "0.0"), Filed::default());
    assert_eq!(sent.check(draft(kinds()).graph(), wrote).filed, Filed::default());
    let early = Joined::parse(Some("w"), std::iter::empty()).check(draft(kinds()).graph(), wrote);
    assert_eq!(early.filed, Filed::default());
    assert_eq!(Joined::parse(None, std::iter::empty()).check(draft(kinds()).graph(), team()).filed, Filed::default());
    assert_eq!(sent.unverified().filed, Filed::default());
    // Le parcours s'ouvre sur le formulaire : aucun bouton touché, et pourtant un chemin. Une suite illisible n'en est pas un.
    let mut direct = kinds();
    direct[0] = BlockKind::Start { next: Some(b(3)) };
    let direct = draft(direct);
    let opened = |path| Joined::parse(path, std::iter::empty()).check(direct.graph(), team()).filed;
    assert_eq!(opened(None), all(&[1]));
    assert_eq!(opened(Some("?")), Filed::default());
}

/// Lien hors de la liste du jour, produit retiré, étiquette archivée, texte manquant : pas prêt.
#[test]
fn ac_p5_t15_ready_checks_links_and_filing() {
    let full = Served {
        locales: vec![loc("fr")],
        responses: vec![],
        pages: vec![],
        tags: vec![tag(1), tag(2)],
        lists: vec![],
        products: vec![product("horloge")],
        links: AllowedLinks::parse(&["example.org/aide"]).unwrap(),
        images: vec![],
        articles: vec![],
    };
    let codes = |served: &Served| -> Vec<(GraphCode, GraphPlace)> {
        check_graph(draft(kinds()).graph(), served).into_iter().map(|f| (f.code, f.place)).collect()
    };
    let at = |n| GraphPlace::Block(b(n));
    assert_eq!(codes(&full), []);
    let other = Served { links: AllowedLinks::parse(&["example.org/aid"]).unwrap(), ..full.clone() };
    assert_eq!(codes(&other), [(GraphCode::LinkNotAllowed, at(3))]);
    assert_eq!(codes(&Served { products: vec![], ..full.clone() }), [(GraphCode::ProductUnavailable, at(7))]);
    assert_eq!(codes(&Served { tags: vec![tag(2)], ..full.clone() }), [(GraphCode::TagUnavailable, at(5))]);
    let arabic = codes(&Served { locales: vec![loc("ar")], ..full });
    for n in [3, 4] {
        assert!(arabic.contains(&(GraphCode::MissingText, at(n))), "{n}");
    }
}

/// Chaque réglage changé se dit, et s'annule seul : l'adresse sans le texte ni la suite.
#[test]
fn ac_p5_t15_new_blocks_compared_and_undone() {
    let live = draft(kinds());
    let block = |n: u32| live.graph().flows()[0].blocks[usize::try_from(n).unwrap() - 1].kind.clone();
    let text = |n| GraphChange::Text { block: b(n), at: TextOf::Block, locale: loc("fr") };
    let cases = [
        (3, link("Régler l'heure", "https://example.org/aide/date", 4), vec![GraphChange::Kind(b(3))]),
        (3, link("Changer l'heure", PAGE, 4), vec![text(3)]),
        (
            3,
            link("Changer l'heure", "https://example.org/x", 8),
            vec![GraphChange::Kind(b(3)), GraphChange::Links(b(3)), text(3)],
        ),
        (4, video("Voir le réglage", "https://youtu.be/dQw4w9_Wg-Q", 5), vec![GraphChange::Kind(b(4))]),
        (4, video("Le film", FILM, 5), vec![text(4)]),
        (
            4,
            video("Le film", "https://youtu.be/aaaaaaaaaaa", 8),
            vec![GraphChange::Kind(b(4)), GraphChange::Links(b(4)), text(4)],
        ),
        (6, mark(Filing::Priority(Priority::Urgent), 7), vec![GraphChange::Kind(b(6))]),
        (7, mark(Filing::Product(product("tableau")), 8), vec![GraphChange::Kind(b(7))]),
        // Une sorte devenue l'autre.
        (3, video("Régler l'heure", FILM, 4), vec![GraphChange::Kind(b(3))]),
        (4, link("Voir le réglage", PAGE, 5), vec![GraphChange::Kind(b(4))]),
    ];
    for (n, kind, changes) in cases {
        let mut changed = with(n, kind);
        assert_eq!(compare(live.graph(), changed.graph()), changes);
        for (left, change) in (0..changes.len()).rev().zip(changes) {
            let op = undo(live.graph(), changed.graph(), change).unwrap();
            changed = changed.decide(op).unwrap().0;
            assert_eq!(compare(live.graph(), changed.graph()).len(), left, "{n} {change:?} : cet écart seul");
        }
        assert_eq!(changed.graph(), live.graph());
    }
    assert_eq!(block(3), link("Régler l'heure", PAGE, 4));
}

/// Une adresse ou un libellé neufs demandent une deuxième personne et se disent dans l'alerte ; en retirer, l'alerte seule.
#[test]
fn ac_p5_t15_new_address_needs_a_second_person() {
    fn shown<'a>(draft: &'a GraphDraft, languages: &'a [Locale]) -> Shown<'a> {
        Shown { graph: draft.graph(), languages, responses: &[], official: &[] }
    }
    let (fr, live) = ([loc("fr")], draft(kinds()));
    let judged = |after: &GraphDraft, languages: &[Locale]| {
        let (old, new) = (shown(&live, languages), shown(after, languages));
        let link = risks(Some(&old), &new, loc("fr")).codes.contains(&Risk::Link);
        (link, second_person(&old, &new).contains(&SecondPerson::Link))
    };
    for after in [
        with(3, link("Régler l'heure", "https://example.org/aide/date", 4)),
        with(3, link("Changer l'heure", PAGE, 4)),
        with(4, video("Voir le réglage", "https://youtu.be/dQw4w9_Wg-Q", 5)),
        with(4, video("Le film", FILM, 5)),
        with(9, link("Autre page", PAGE, 5)),
    ] {
        assert_eq!(judged(&after, &fr), (true, true));
        // Une langue non servie ne se montre pas.
        assert_eq!(judged(&after, &[loc("ar")]), (false, false));
    }
    assert_eq!(judged(&live, &fr), (false, false));
    assert_eq!(judged(&with(3, mark(Filing::Tag(tag(1)), 4)), &fr), (true, false));
    assert_eq!(judged(&with(6, mark(Filing::Priority(Priority::Urgent), 7)), &fr), (false, false));
    // Le libellé compte comme tout texte servi.
    let digits = with(3, link("Régler en 3 pas", PAGE, 4));
    let found = risks(Some(&shown(&live, &fr)), &shown(&digits, &fr), loc("fr"));
    assert!(found.codes.contains(&Risk::Digits) && found.languages.contains(&loc("fr")));
}

/// Un hôte exact et un chemin sans détour ; la liste coupe sur un `/`.
#[test]
fn ac_p5_t15_link_address_is_plain_and_listed() {
    let read = |url| LinkParts::parse(url).map(|link| link.url());
    assert_eq!(read("https://Example.org"), Ok("https://example.org/".to_owned()));
    assert_eq!(read(PAGE), Ok(PAGE.to_owned()));
    for bad in [
        "http://example.org/",
        "example.org/",
        "javascript:alert(1)",
        "https://",
        "https://localhost/",
        "https://example.org:8443/",
        "https://moi@example.org/",
        "https://example.org/a?b=c",
        "https://example.org/a#b",
        "https://example.org/../a",
        "https://example.org//a",
        "https://example.org/\"onclick",
        "https://exemple.org/é",
    ] {
        assert_eq!(read(bad), Err(ResponseError::LinkNotAllowed), "{bad}");
    }
    let list = AllowedLinks::parse(&["example.org/aide", "example.net/"]).unwrap();
    let admits = |url| list.admits(&LinkParts::parse(url).unwrap());
    for good in
        ["https://example.org/aide", "https://example.org/aide/a", "https://example.net/", "https://example.net/x"]
    {
        assert!(admits(good), "{good}");
    }
    for bad in
        ["https://example.org/", "https://example.org/aides", "https://www.example.org/aide", "https://example.com/"]
    {
        assert!(!admits(bad), "{bad}");
    }
}

/// Une seule écriture par vidéo : ni liste, ni suivi ; le début se lit et se borne.
#[test]
fn ac_p5_t15_youtube_address_has_one_spelling() {
    let read = |url: &str| YouTube::parse(url).map(|v| (v.url(), v.clock()));
    let watch = |at: &str| format!("https://www.youtube.com/watch?v=dQw4w9_Wg-Q{at}");
    for (url, at, clock) in [
        ("https://youtu.be/dQw4w9_Wg-Q", "", None),
        ("https://youtu.be/dQw4w9_Wg-Q?si=suivi&t=65", "&t=65s", Some("1:05")),
        ("https://www.youtube.com/watch?list=x&v=dQw4w9_Wg-Q&start=5", "&t=5s", Some("0:05")),
        ("https://m.youtube.com/watch?v=dQw4w9_Wg-Q&t=1h2m3s", "&t=3723s", Some("1:02:03")),
        ("https://youtube.com/watch?v=dQw4w9_Wg-Q&t=60m", "&t=3600s", Some("1:00:00")),
        ("https://youtu.be/dQw4w9_Wg-Q?t=24h", "&t=86400s", Some("24:00:00")),
        ("https://youtu.be/dQw4w9_Wg-Q?t=0", "", None),
        ("https://youtu.be/dQw4w9_Wg-Q?t=86401", "", None),
        ("https://youtu.be/dQw4w9_Wg-Q?t=vite", "", None),
        ("https://youtu.be/dQw4w9_Wg-Q?t=4294967295m", "", None),
        ("https://youtu.be/dQw4w9_Wg-Q?t=71582788m99s", "", None),
    ] {
        assert_eq!(read(url), Some((watch(at), clock.map(str::to_owned))), "{url}");
        assert_eq!(read(&watch(at)), read(url), "relue telle quelle");
    }
    for bad in [
        "http://youtu.be/dQw4w9_Wg-Q",
        "https://youtu.be/court",
        "https://youtu.be/dQw4w9.Wg-Q",
        "https://youtu.be/dQw4w9_Wg-Q12",
        "https://www.youtube.com/@chaine",
        "https://www.youtube.com/watch?list=x",
        "https://youtube.com.example.org/watch?v=dQw4w9_Wg-Q",
        "https://example.org/watch?v=dQw4w9_Wg-Q",
    ] {
        assert_eq!(read(bad), None, "{bad}");
    }
}
