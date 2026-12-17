//! P5-T1e4c : conversion d'un plan indenté (format 1) en graphe (ADR 0019, AC-BOT-14) : un parcours par défaut, les
//! mêmes boutons et les mêmes buts, les mêmes textes ; un plan prêt donne un graphe prêt. Textes inventés.

use domain::bot::graph::walk::{Screen, Tap, start, step};
use domain::bot::graph::{BlockId, BlockKind, ButtonMark, ConvertError, FlowKind, Graph, from_outline};
use domain::bot::graph_ready::{GraphCode, Served, check_graph};
use domain::bot::{Label, Level, Line, Message, Outline, ResponseUse, Texts, TopicId, TopicKind, TopicMark, ready};
use domain::{Locale, ResponseId};
use proptest::prelude::*;

#[cfg(test)]
fn fr() -> Locale {
    Locale::parse("fr").unwrap()
}

#[cfg(test)]
fn ar() -> Locale {
    Locale::parse("ar").unwrap()
}

#[cfg(test)]
fn labels(t: &str) -> Texts<Label> {
    Texts::new(vec![(fr(), Label::parse(t).unwrap()), (ar(), Label::parse("زر").unwrap())]).unwrap()
}

#[cfg(test)]
fn messages(t: &str) -> Texts<Message> {
    Texts::new(vec![(fr(), Message::parse(t).unwrap()), (ar(), Message::parse("مرحبا").unwrap())]).unwrap()
}

#[cfg(test)]
fn rid(n: u32) -> ResponseId {
    ResponseId::parse(&format!("0193b5f0-0000-7000-8000-{n:012}")).unwrap()
}

/// Sujet : réponse, équipe ou sans réponse ; libellé en français seulement si `fr_only`.
#[derive(Debug, Clone, Copy)]
enum Kind {
    Answer,
    Team,
    Unanswered,
}

#[cfg(test)]
fn topics_plan(shape: &[Vec<(Kind, bool)>], mark: TopicMark) -> Outline {
    let mut lines = vec![Line::Welcome { message: messages("Bienvenue.") }];
    let mut n = 1;
    for topics in shape {
        lines.push(Line::Theme {
            id: TopicId::new(n).unwrap(),
            label: labels(&format!("Thème {n}")),
            message: messages("Choisissez."),
        });
        n += 1;
        for (kind, fr_only) in topics {
            let kind = match kind {
                Kind::Answer => TopicKind::Answer(rid(n)),
                Kind::Team => TopicKind::Team,
                Kind::Unanswered => TopicKind::Unanswered,
            };
            let label = if *fr_only {
                Texts::new(vec![(fr(), Label::parse("Sujet").unwrap())]).unwrap()
            } else {
                labels("Sujet")
            };
            lines.push(Line::Topic { id: TopicId::new(n).unwrap(), label, kind, mark });
            n += 1;
        }
    }
    Outline::from_lines(lines, n + 5).unwrap()
}

/// Plan de `shape.len()` thèmes ; le thème `i` a `shape[i]` sujets, réponse (vrai) ou équipe (faux).
#[cfg(test)]
fn outline(shape: &[Vec<bool>]) -> Outline {
    let mut lines = vec![Line::Welcome { message: messages("Bienvenue.") }];
    let mut n = 1;
    for topics in shape {
        lines.push(Line::Theme {
            id: TopicId::new(n).unwrap(),
            label: labels(&format!("Thème {n}")),
            message: messages("Choisissez."),
        });
        n += 1;
        for answer in topics {
            let kind = if *answer { TopicKind::Answer(rid(n)) } else { TopicKind::Team };
            lines.push(Line::Topic {
                id: TopicId::new(n).unwrap(),
                label: labels(&format!("Sujet {n}")),
                kind,
                mark: TopicMark::Ordinary,
            });
            n += 1;
        }
    }
    Outline::from_lines(lines, n).unwrap()
}

#[cfg(test)]
fn responses(outline: &Outline) -> Vec<(ResponseId, ResponseUse)> {
    let lengths = vec![(fr(), 40), (ar(), 40)];
    outline
        .themes()
        .iter()
        .flat_map(domain::bot::Theme::topics)
        .filter_map(|t| match &t.kind {
            TopicKind::Answer(id) => Some((*id, ResponseUse::Usable { lengths: lengths.clone() })),
            _ => None,
        })
        .collect()
}

/// Même marche dans le plan et dans le graphe : accueil → thème `i` → sujet `j` mène à la même réponse ou à l'équipe,
/// et chaque écran porte les textes du plan.
#[cfg(test)]
fn same_walk(outline: &Outline, graph: &Graph) {
    let root = graph.flows().first().unwrap().id;
    let block = |id: BlockId| graph.flows().iter().flat_map(|f| &f.blocks).find(|b| b.id == id).unwrap().kind.clone();
    let first = start(graph, root).unwrap();
    let several = outline.themes().len() > 1;
    for (i, theme) in outline.themes().iter().enumerate() {
        let theme_screen = if several {
            let Screen::Block(at) = first.screen else { panic!("accueil") };
            let BlockKind::Buttons { text, buttons } = block(at.block) else { panic!("accueil") };
            assert_eq!(&text, outline.welcome());
            assert_eq!(buttons.get(i).map(|b| &b.label), Some(&theme.label));
            step(graph, root, first.screen, Tap::Choice(i)).unwrap()
        } else {
            first.clone()
        };
        let Screen::Block(at) = theme_screen.screen else { panic!("thème") };
        let BlockKind::Buttons { text, buttons } = block(at.block) else { panic!("thème") };
        assert_eq!(&text, &theme.message);
        assert_eq!(buttons.len(), theme.topics().len());
        for (j, topic) in theme.topics().iter().enumerate() {
            assert_eq!(buttons.get(j).map(|b| &b.label), Some(&topic.label));
            let arrival = step(graph, root, theme_screen.screen, Tap::Choice(j)).unwrap();
            match (&topic.kind, arrival.screen) {
                (TopicKind::Answer(id), Screen::Block(at)) => assert_eq!(block(at.block), BlockKind::Answer(*id)),
                (TopicKind::Team | TopicKind::Unanswered, Screen::Team(_)) => {}
                other => panic!("{other:?}"),
            }
        }
    }
}

#[test]
fn ac_p5_t1_graph_convert_keeps_walks_and_texts() {
    let plan = outline(&[vec![true, false], vec![true, true, true]]);
    let graph = from_outline(&plan, Label::parse("Parcours").unwrap()).unwrap().graph().clone();
    assert_eq!(graph.flows().len(), 1);
    assert_eq!(graph.flows().first().map(|f| &f.kind), Some(&FlowKind::Default));
    same_walk(&plan, &graph);
    // Un bloc garde le numéro de sa ligne (plus 2 : Début et accueil) : les chiffres par sujet se suivent.
    let ids: Vec<u32> = graph.flows().first().unwrap().blocks.iter().map(|b| b.id.get()).collect();
    assert_eq!(ids, [1, 2, 3, 4, 5, 6, 7, 8, 9]);
    // Le prochain bloc suit le prochain numéro du plan (un sujet retiré n'est jamais rendu).
    let wide = topics_plan(
        &[vec![(Kind::Answer, false), (Kind::Team, false)], vec![(Kind::Team, false), (Kind::Team, false)]],
        TopicMark::Ordinary,
    );
    let draft = from_outline(&wide, Label::parse("Parcours").unwrap()).unwrap();
    assert_eq!((draft.next_block(), draft.next_flow(), draft.revision()), (wide.next_id() + 2, 2, 0));
}

#[test]
fn ac_p5_t1_graph_convert_ready_stays_ready() {
    let plan = outline(&[vec![true, false], vec![true, true]]);
    let served = vec![fr(), ar()];
    let answers = responses(&plan);
    assert!(ready(&plan, &served, &answers).is_ok());
    let graph = from_outline(&plan, Label::parse("Parcours").unwrap()).unwrap().graph().clone();
    let s =
        Served { locales: served.clone(), responses: answers.clone(), prompts: vec![], pages: vec![], tags: vec![] };
    assert_eq!(check_graph(&graph, &s), []);
    // Une réponse archivée reste une erreur des deux côtés.
    let mut broken = answers;
    if let Some((_, state)) = broken.first_mut() {
        *state = ResponseUse::Archived;
    }
    assert!(ready(&plan, &served, &broken).is_err());
    let s = Served { responses: broken, ..s };
    let codes: Vec<GraphCode> =
        check_graph(&graph, &s).into_iter().filter(|f| f.level == Level::Error).map(|f| f.code).collect();
    assert_eq!(codes, [GraphCode::ResponseArchived]);
}

#[test]
fn ac_p5_t1_graph_convert_refusals() {
    // Thème sans sujet ou à un sujet : aucun bloc Boutons possible (2 au moins) ; numéro qui déborde.
    let lone = Outline::from_lines(
        vec![
            Line::Welcome { message: messages("Bienvenue.") },
            Line::Theme { id: TopicId::new(1).unwrap(), label: labels("Thème"), message: messages("Choisissez.") },
            Line::Topic {
                id: TopicId::new(2).unwrap(),
                label: labels("Sujet"),
                kind: TopicKind::Team,
                mark: TopicMark::Ordinary,
            },
        ],
        3,
    )
    .unwrap();
    assert!(matches!(from_outline(&lone, Label::parse("P").unwrap()), Err(ConvertError::SingleTheme)));
    let short =
        topics_plan(&[vec![(Kind::Team, false)], vec![(Kind::Team, false), (Kind::Team, false)]], TopicMark::Ordinary);
    assert!(matches!(from_outline(&short, Label::parse("P").unwrap()), Err(ConvertError::Graph(_))));
    // Un seul thème, ou un sujet délicat : refus plutôt qu'une perte (libellé du thème, F-SENSITIVE-3).
    let single = outline(&[vec![true, false]]);
    assert_eq!(from_outline(&single, Label::parse("P").unwrap()).map(|_| ()), Err(ConvertError::SingleTheme));
    let two = vec![(Kind::Team, false), (Kind::Team, false)];
    // Un sujet délicat devient un bouton délicat.
    let sensitive = topics_plan(&[two.clone(), two.clone()], TopicMark::Sensitive);
    let draft = from_outline(&sensitive, Label::parse("P").unwrap()).unwrap();
    let marks: Vec<ButtonMark> = draft
        .graph()
        .flows()
        .iter()
        .flat_map(|f| &f.blocks)
        .filter_map(|b| match &b.kind {
            BlockKind::Buttons { buttons, .. } if b.id.get() > 2 => {
                Some(buttons.iter().map(|x| x.mark).collect::<Vec<_>>())
            }
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(marks, [ButtonMark::Sensitive; 4]);
    let catch_all = topics_plan(&[two.clone(), two], TopicMark::CatchAll);
    assert!(from_outline(&catch_all, Label::parse("P").unwrap()).is_ok());
    let empty = Outline::from_lines(vec![Line::Welcome { message: messages("Bienvenue.") }], 1).unwrap();
    assert_eq!(from_outline(&empty, Label::parse("P").unwrap()).map(|_| ()), Err(ConvertError::Empty));
    let far = Outline::from_lines(
        vec![
            Line::Welcome { message: messages("Bienvenue.") },
            Line::Theme {
                id: TopicId::new(u32::MAX - 2).unwrap(),
                label: labels("Thème"),
                message: messages("Choisissez."),
            },
            Line::Topic {
                id: TopicId::new(u32::MAX - 1).unwrap(),
                label: labels("A"),
                kind: TopicKind::Team,
                mark: TopicMark::Ordinary,
            },
            Line::Topic {
                id: TopicId::new(5).unwrap(),
                label: labels("B"),
                kind: TopicKind::Team,
                mark: TopicMark::Ordinary,
            },
            Line::Theme { id: TopicId::new(6).unwrap(), label: labels("Autre"), message: messages("Choisissez.") },
            Line::Topic {
                id: TopicId::new(7).unwrap(),
                label: labels("C"),
                kind: TopicKind::Team,
                mark: TopicMark::Ordinary,
            },
            Line::Topic {
                id: TopicId::new(8).unwrap(),
                label: labels("D"),
                kind: TopicKind::Team,
                mark: TopicMark::Ordinary,
            },
        ],
        u32::MAX,
    )
    .unwrap();
    assert_eq!(from_outline(&far, Label::parse("P").unwrap()).map(|_| ()), Err(ConvertError::Id));
}

#[cfg(test)]
fn any_topic() -> impl Strategy<Value = (Kind, bool)> {
    (
        prop_oneof![4 => Just(Kind::Answer), 4 => Just(Kind::Team), 1 => Just(Kind::Unanswered)],
        proptest::bool::weighted(0.1),
    )
}

proptest! {
    /// Pour tout plan de 2 à 9 thèmes de 2 à 9 sujets : conversion sans perte de marche ni de texte, et le graphe a
    /// une erreur « prêt » si et seulement si le plan en a une (sujet sans réponse, libellé manquant en arabe).
    #[test]
    fn ac_p5_t1_graph_convert_any_outline(
        shape in proptest::collection::vec(proptest::collection::vec(any_topic(), 2..=9), 2..=9),
        mark in prop_oneof![Just(TopicMark::Ordinary), Just(TopicMark::Sensitive), Just(TopicMark::CatchAll)],
    ) {
        let plan = topics_plan(&shape, mark);
        let graph = from_outline(&plan, Label::parse("Parcours").unwrap()).unwrap().graph().clone();
        same_walk(&plan, &graph);
        let served = vec![fr(), ar()];
        let answers = responses(&plan);
        let s = Served { locales: served.clone(), responses: answers.clone(), prompts: vec![], pages: vec![], tags: vec![] };
        let graph_errors = check_graph(&graph, &s).iter().any(|f| f.level == Level::Error);
        prop_assert_eq!(graph_errors, ready(&plan, &served, &answers).is_err());
    }
}

/// Usage d'une réponse tiré au hasard : ordinaire, officielle ou refusée par son propre constat.
#[cfg(test)]
fn any_use() -> impl Strategy<Value = ResponseUse> {
    let lengths = vec![(fr(), 40), (ar(), 40)];
    prop_oneof![
        Just(ResponseUse::Usable { lengths: lengths.clone() }),
        Just(ResponseUse::Official { lengths }),
        Just(ResponseUse::Archived),
    ]
}

proptest! {
    /// F-SENSITIVE-3 : marque tirée par sujet, réponse ordinaire, officielle ou archivée tirée par sujet ; le graphe a
    /// une erreur « prêt » si et seulement si le plan en a une, et l'erreur de marque tombe sur les mêmes thèmes.
    #[test]
    fn ac_p5_t1_graph_convert_sensitive_mix(
        shape in proptest::collection::vec(
            proptest::collection::vec((any::<bool>(), proptest::bool::weighted(0.3), any_use()), 2..=9),
            2..=5,
        ),
    ) {
        let mut lines = vec![Line::Welcome { message: messages("Bienvenue.") }];
        let mut answers = Vec::new();
        let mut n = 1;
        for topics in &shape {
            lines.push(Line::Theme {
                id: TopicId::new(n).unwrap(),
                label: labels("Thème"),
                message: messages("Choisissez."),
            });
            n += 1;
            for (answer, sensitive, usage) in topics {
                let kind = if *answer { TopicKind::Answer(rid(n)) } else { TopicKind::Team };
                if *answer {
                    answers.push((rid(n), usage.clone()));
                }
                let mark = if *sensitive { TopicMark::Sensitive } else { TopicMark::Ordinary };
                lines.push(Line::Topic { id: TopicId::new(n).unwrap(), label: labels("Sujet"), kind, mark });
                n += 1;
            }
        }
        let plan = Outline::from_lines(lines, n).unwrap();
        let graph = from_outline(&plan, Label::parse("Parcours").unwrap()).unwrap().graph().clone();
        same_walk(&plan, &graph);
        let served = vec![fr(), ar()];
        let s = Served { locales: served.clone(), responses: answers.clone(), prompts: vec![], pages: vec![], tags: vec![] };
        let findings = check_graph(&graph, &s);
        let graph_errors = findings.iter().any(|f| f.level == Level::Error);
        prop_assert_eq!(graph_errors, ready(&plan, &served, &answers).is_err());
        let flagged = findings.iter().filter(|f| f.code == GraphCode::SensitiveNotOfficial).count();
        let expected = shape
            .iter()
            .filter(|t| t.iter().any(|(a, s, u)| *a && *s && matches!(u, ResponseUse::Usable { .. })))
            .count();
        prop_assert_eq!(flagged, expected);
    }
}
