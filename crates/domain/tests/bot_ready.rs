//! P5-T1b : vérification « prêt » du plan du bot (BOT §4) : erreurs qui bloquent la mise en ligne et conseils, en
//! codes et identifiants, dans l'ordre du plan. Textes inventés.

use domain::Locale;
use domain::ResponseId;
use domain::bot::{
    Code, Finding, Label, Level, Line, Message, Outline, Place, ResponseUse, Texts, TopicId, TopicKind, TopicMark,
    check, ready,
};
use domain::limits;
use proptest::prelude::*;

#[cfg(test)]
fn lang(code: &str) -> Locale {
    Locale::parse(code).unwrap()
}

#[cfg(test)]
fn labels(fr: &str, ar: Option<&str>) -> Texts<Label> {
    let mut all = vec![(lang("fr"), Label::parse(fr).unwrap())];
    all.extend(ar.map(|a| (lang("ar"), Label::parse(a).unwrap())));
    Texts::new(all).unwrap()
}

#[cfg(test)]
fn messages(fr: &str, ar: Option<&str>) -> Texts<Message> {
    let mut all = vec![(lang("fr"), Message::parse(fr).unwrap())];
    all.extend(ar.map(|a| (lang("ar"), Message::parse(a).unwrap())));
    Texts::new(all).unwrap()
}

#[cfg(test)]
fn id(n: u32) -> TopicId {
    TopicId::new(n).unwrap()
}

#[cfg(test)]
fn rid(n: u8) -> ResponseId {
    ResponseId::parse(&format!("0193b5f0-0000-7000-8000-0000000000{n:02}")).unwrap()
}

#[cfg(test)]
fn welcome() -> Line {
    Line::Welcome { message: messages("Bonjour.", Some("أهلا")) }
}

#[cfg(test)]
fn theme(n: u32) -> Line {
    Line::Theme {
        id: id(n),
        label: labels("Compte", Some("حساب")),
        message: messages("Quel souci ?", Some("ما المشكلة؟")),
    }
}

#[cfg(test)]
fn topic(n: u32, kind: TopicKind) -> Line {
    Line::Topic { id: id(n), label: labels("Sujet", Some("موضوع")), kind, mark: TopicMark::Ordinary }
}

#[cfg(test)]
/// Réponse publique écrite en français et en arabe, de longueur `len`.
fn usable(len: usize) -> ResponseUse {
    ResponseUse::Usable { lengths: vec![(lang("fr"), len), (lang("ar"), len)] }
}

#[cfg(test)]
/// Plan prêt : un thème de deux sujets (une réponse, l'équipe), servi en français et en arabe.
fn good() -> (Vec<Line>, Vec<(ResponseId, ResponseUse)>) {
    (
        vec![welcome(), theme(1), topic(2, TopicKind::Answer(rid(1))), topic(3, TopicKind::Team)],
        vec![(rid(1), usable(100))],
    )
}

#[cfg(test)]
fn served() -> Vec<Locale> {
    vec![lang("fr"), lang("ar")]
}

#[cfg(test)]
fn errors(findings: &[Finding]) -> Vec<(Code, Place, Option<Locale>)> {
    findings.iter().filter(|f| f.level == Level::Error).map(|f| (f.code, f.place, f.locale)).collect()
}

#[cfg(test)]
fn advice(findings: &[Finding]) -> Vec<(Code, Place)> {
    findings.iter().filter(|f| f.level == Level::Advice).map(|f| (f.code, f.place)).collect()
}

#[cfg(test)]
fn none() -> Vec<Finding> {
    Vec::new()
}

#[cfg(test)]
fn outline(lines: Vec<Line>) -> Outline {
    Outline::from_lines(lines, 100).unwrap()
}

#[test]
fn ac_p5_t1_ready_needs_no_error() {
    let (lines, responses) = good();
    let plan = outline(lines);
    assert_eq!(check(&plan, &served(), &responses), none());
    let done = ready(&plan, &served(), &responses).unwrap();
    assert_eq!(done.outline(), &plan);
    assert_eq!(done.served(), [lang("ar"), lang("fr")]);
    // Un seul défaut suffit à refuser : la liste des constats est rendue.
    let (mut lines, _) = good();
    lines.truncate(3);
    assert_eq!(
        ready(&outline(lines), &served(), &responses).err().map(|f| errors(&f)),
        Some(vec![(Code::TooFewTopics, Place::Line(id(1)), None)])
    );
    // Aucun plan, aucune langue : pas prêt.
    assert_eq!(errors(&check(&plan, &[], &responses)), [(Code::NoLanguage, Place::Welcome, None)]);
    assert_eq!(errors(&check(&outline(vec![welcome()]), &served(), &[])), [(Code::NoTheme, Place::Welcome, None)]);
}

#[test]
fn ac_p5_t1_theme_size_rules() {
    let with = |n: u32| {
        let mut lines = vec![welcome(), theme(1)];
        lines.extend((0..n).map(|k| topic(10 + k, TopicKind::Team)));
        check(&outline(lines), &served(), &[])
    };
    assert_eq!(errors(&with(0)), [(Code::TooFewTopics, Place::Line(id(1)), None)]);
    assert_eq!(errors(&with(1)), [(Code::TooFewTopics, Place::Line(id(1)), None)]);
    assert_eq!(with(2), none());
    assert_eq!(with(7), none());
    assert_eq!(advice(&with(8)), [(Code::ManyTopics, Place::Line(id(1)))]);
    assert_eq!(advice(&with(9)), [(Code::ManyTopics, Place::Line(id(1)))]);
    assert_eq!(errors(&with(9)), []);
    assert_eq!((limits::BOT_TOPICS_PER_THEME_MIN, limits::BOT_TOPICS_PER_THEME_ADVICE), (2, 7));
}

#[test]
fn ac_p5_t1_unusable_response_not_ready() {
    let cases = [
        (None, Code::ResponseMissing),
        (Some(ResponseUse::Archived), Code::ResponseArchived),
        (Some(ResponseUse::AgentsOnly), Code::ResponseAgentsOnly),
        (Some(ResponseUse::EmailVariables), Code::ResponseEmailVariables),
        (Some(ResponseUse::LinkRefused), Code::ResponseLinkRefused),
    ];
    for (state, code) in cases {
        let (lines, _) = good();
        let responses: Vec<(ResponseId, ResponseUse)> = state.into_iter().map(|s| (rid(1), s)).collect();
        assert_eq!(errors(&check(&outline(lines), &served(), &responses)), [(code, Place::Line(id(2)), None)]);
    }
    let lines = vec![welcome(), theme(1), topic(2, TopicKind::Unanswered), topic(3, TopicKind::Team)];
    assert_eq!(errors(&check(&outline(lines), &served(), &[])), [(Code::NoResponse, Place::Line(id(2)), None)]);
    // Une réponse longue est un conseil, pas une erreur.
    let (lines, _) = good();
    let long =
        ResponseUse::Usable { lengths: vec![(lang("fr"), limits::BOT_ANSWER_ADVICE_CHARS + 1), (lang("ar"), 100)] };
    let found = check(&outline(lines), &served(), &[(rid(1), long)]);
    assert_eq!(advice(&found), [(Code::LongAnswer, Place::Line(id(2)))]);
    assert_eq!(found.first().and_then(|f| f.locale), Some(lang("fr")));
    assert_eq!(errors(&found), []);
    let (lines, _) = good();
    assert_eq!(check(&outline(lines), &served(), &[(rid(1), usable(limits::BOT_ANSWER_ADVICE_CHARS))]), none());
}

#[test]
fn ac_p5_t1_missing_served_language_not_ready() {
    let lines = vec![
        Line::Welcome { message: messages("Bonjour.", None) },
        Line::Theme {
            id: id(1),
            label: labels("Compte", None),
            message: messages("Quel souci ?", Some("ما المشكلة؟")),
        },
        topic(2, TopicKind::Answer(rid(1))),
        Line::Topic { id: id(3), label: labels("Équipe", None), kind: TopicKind::Team, mark: TopicMark::Ordinary },
    ];
    let responses = vec![(rid(1), ResponseUse::Usable { lengths: vec![(lang("fr"), 50)] })];
    let ar = Some(lang("ar"));
    assert_eq!(
        errors(&check(&outline(lines.clone()), &served(), &responses)),
        [
            (Code::MissingMessage, Place::Welcome, ar),
            (Code::MissingLabel, Place::Line(id(1)), ar),
            (Code::MissingAnswerText, Place::Line(id(2)), ar),
            (Code::MissingLabel, Place::Line(id(3)), ar),
        ]
    );
    // Le message d'un thème seul manque : l'écran sait lequel des deux textes compléter.
    let message_only = vec![
        welcome(),
        Line::Theme { id: id(1), label: labels("Compte", Some("حساب")), message: messages("Quel souci ?", None) },
        topic(2, TopicKind::Team),
        topic(3, TopicKind::Team),
    ];
    assert_eq!(
        errors(&check(&outline(message_only), &served(), &[])),
        [(Code::MissingMessage, Place::Line(id(1)), ar)]
    );
    // Servi en français seulement, le même plan est prêt.
    assert_eq!(check(&outline(lines), &[lang("fr")], &responses), none());
}

#[test]
fn ac_p5_t1_sensitive_only_official_procedure() {
    let sensitive =
        |kind| Line::Topic { id: id(2), label: labels("Délicat", Some("حساس")), kind, mark: TopicMark::Sensitive };
    let official = ResponseUse::Official { lengths: vec![(lang("fr"), 80), (lang("ar"), 80)] };
    let plan = |kind| outline(vec![welcome(), theme(1), sensitive(kind), topic(3, TopicKind::Team)]);
    assert_eq!(
        errors(&check(&plan(TopicKind::Answer(rid(1))), &served(), &[(rid(1), usable(80))])),
        [(Code::SensitiveNotOfficial, Place::Line(id(2)), None)]
    );
    assert_eq!(check(&plan(TopicKind::Answer(rid(1))), &served(), &[(rid(1), official)]), none());
    assert_eq!(check(&plan(TopicKind::Team), &served(), &[]), none());
    assert_eq!(
        errors(&check(&plan(TopicKind::Unanswered), &served(), &[])),
        [(Code::NoResponse, Place::Line(id(2)), None)]
    );
    // Seule la marque « demande délicate » exige une procédure officielle.
    let catch_all = Line::Topic {
        id: id(2),
        label: labels("Autre", Some("آخر")),
        kind: TopicKind::Answer(rid(1)),
        mark: TopicMark::CatchAll,
    };
    let lines = vec![welcome(), theme(1), topic(3, TopicKind::Team), catch_all];
    assert_eq!(check(&outline(lines), &served(), &[(rid(1), usable(80))]), none());
}

#[test]
fn ac_p5_t1_findings_complete_and_ordered() {
    let long = "a".repeat(limits::BOT_LABEL_ADVICE_CHARS + 1);
    let lines = vec![
        Line::Welcome { message: messages("Bonjour.", None) },
        Line::Theme { id: id(1), label: labels(&long, Some("حساب")), message: messages("?", Some("؟")) },
        Line::Topic {
            id: id(2),
            label: labels("Autre", Some("آخر")),
            kind: TopicKind::Team,
            mark: TopicMark::CatchAll,
        },
        topic(3, TopicKind::Unanswered),
        theme(4),
        topic(5, TopicKind::Answer(rid(9))),
    ];
    let found = check(&outline(lines), &served(), &[]);
    let all: Vec<(Level, Code, Place)> = found.iter().map(|f| (f.level, f.code, f.place)).collect();
    assert_eq!(
        all,
        [
            (Level::Error, Code::MissingMessage, Place::Welcome),
            (Level::Advice, Code::LongLabel, Place::Line(id(1))),
            (Level::Advice, Code::CatchAllNotLast, Place::Line(id(2))),
            (Level::Error, Code::NoResponse, Place::Line(id(3))),
            (Level::Error, Code::TooFewTopics, Place::Line(id(4))),
            (Level::Error, Code::ResponseMissing, Place::Line(id(5))),
        ]
    );
    assert_eq!(found.first().and_then(|f| f.locale), Some(lang("ar")));
    assert_eq!(found.get(1).and_then(|f| f.locale), Some(lang("fr")));
    // Un bouton long dans une langue non servie n'est pas signalé.
    let lines = vec![
        welcome(),
        Line::Theme { id: id(1), label: labels("Compte", Some(&long)), message: messages("?", Some("؟")) },
        topic(2, TopicKind::Team),
        topic(3, TopicKind::Team),
    ];
    assert_eq!(advice(&check(&outline(lines.clone()), &[lang("fr")], &[])), []);
    assert_eq!(advice(&check(&outline(lines), &served(), &[])), [(Code::LongLabel, Place::Line(id(1)))]);
    // Limites exactes : bouton de 40 caractères et « pour tout le reste » en dernier, sans conseil.
    let edge = "a".repeat(limits::BOT_LABEL_ADVICE_CHARS);
    let lines = vec![
        welcome(),
        Line::Theme { id: id(1), label: labels(&edge, Some("حساب")), message: messages("?", Some("؟")) },
        topic(2, TopicKind::Team),
        Line::Topic {
            id: id(3),
            label: labels("Autre", Some("آخر")),
            kind: TopicKind::Team,
            mark: TopicMark::CatchAll,
        },
    ];
    assert_eq!(check(&outline(lines), &served(), &[]), none());
}

#[test]
fn ac_p5_t1_findings_carry_no_text() {
    let secret = "Texte du bot qui ne doit pas sortir";
    let lines = vec![
        Line::Welcome { message: messages(secret, None) },
        Line::Theme { id: id(1), label: labels(secret, None), message: messages(secret, None) },
        topic(2, TopicKind::Unanswered),
    ];
    let found = check(&outline(lines), &served(), &[]);
    assert!(found.len() >= 3, "{found:?}");
    let shown = format!("{found:?}");
    assert!(!shown.contains("Texte"), "{shown}");
}

/// Un plan tiré au hasard : de 0 à 9 thèmes de 0 à 9 sujets, textes en français et parfois en arabe, sortes et marques
/// variées, réponses 1 à 6 dans un état tiré (absentes parfois).
#[cfg(test)]
fn any_plan() -> impl Strategy<Value = (Outline, Vec<(ResponseId, ResponseUse)>)> {
    let kind = prop_oneof![
        Just(TopicKind::Team),
        Just(TopicKind::Unanswered),
        (1_u8..7).prop_map(|n| TopicKind::Answer(rid(n)))
    ];
    let mark = prop_oneof![Just(TopicMark::Ordinary), Just(TopicMark::Sensitive), Just(TopicMark::CatchAll)];
    let topic = (kind, mark, any::<bool>());
    let theme = (any::<bool>(), prop::collection::vec(topic, 0..=9));
    let state = prop_oneof![
        Just(None),
        Just(Some(ResponseUse::Archived)),
        Just(Some(ResponseUse::AgentsOnly)),
        Just(Some(ResponseUse::EmailVariables)),
        (0_usize..1200).prop_map(|n| Some(ResponseUse::Usable { lengths: vec![(lang("fr"), n), (lang("ar"), n)] })),
        (0_usize..1200).prop_map(|n| Some(ResponseUse::Official { lengths: vec![(lang("fr"), n)] })),
    ];
    (prop::collection::vec(theme, 0..=9), prop::collection::vec(state, 6)).prop_map(|(themes, states)| {
        let ar = |on: bool, text: &'static str| if on { Some(text) } else { None };
        let mut lines = vec![Line::Welcome { message: messages("Bonjour.", ar(true, "أهلا")) }];
        let mut next = 0;
        for (theme_ar, topics) in themes {
            next += 1;
            lines.push(Line::Theme {
                id: id(next),
                label: labels("Thème", ar(theme_ar, "باب")),
                message: messages("?", Some("؟")),
            });
            for (kind, mark, topic_ar) in topics {
                next += 1;
                lines
                    .push(Line::Topic { id: id(next), label: labels("Sujet", ar(topic_ar, "موضوع")), kind, mark });
            }
        }
        let responses = states.into_iter().zip(1_u8..).filter_map(|(s, n)| s.map(|s| (rid(n), s))).collect();
        (outline(lines), responses)
    })
}

/// Rang de chaque constat dans le plan : 0 pour l'accueil, puis l'ordre des lignes.
#[cfg(test)]
fn rank(plan: &Outline, place: Place) -> usize {
    let ids: Vec<Place> = plan
        .lines()
        .iter()
        .map(|l| match l {
            Line::Welcome { .. } => Place::Welcome,
            Line::Theme { id, .. } | Line::Topic { id, .. } => Place::Line(*id),
        })
        .collect();
    ids.iter().position(|p| *p == place).unwrap()
}

proptest! {
    #[test]
    fn prop_bot_ready_iff_no_error((plan, responses) in any_plan(), fr_only in any::<bool>()) {
        let served = if fr_only { vec![lang("fr")] } else { vec![lang("ar"), lang("fr")] };
        let found = check(&plan, &served, &responses);
        let blocked = found.iter().any(|f| f.level == Level::Error);
        match ready(&plan, &served, &responses) {
            Ok(done) => {
                prop_assert!(!blocked);
                prop_assert_eq!(done.outline(), &plan);
                prop_assert_eq!(done.served(), &served[..]);
            }
            Err(all) => {
                prop_assert!(blocked);
                prop_assert_eq!(&all, &found);
            }
        }
        // Dans l'ordre du plan ; une langue seulement pour un texte manquant ou trop long, et toujours servie si manquante.
        let ranks: Vec<usize> = found.iter().map(|f| rank(&plan, f.place)).collect();
        prop_assert!(ranks.windows(2).all(|w| w.first() <= w.get(1)));
        for f in &found {
            let with_locale = matches!(
                f.code,
                Code::MissingLabel | Code::MissingMessage | Code::MissingAnswerText | Code::LongLabel | Code::LongAnswer
            );
            prop_assert_eq!(f.locale.is_some(), with_locale);
            prop_assert!(f.locale.is_none_or(|l| served.contains(&l)));
        }
        // Chaque sujet sans réponse utilisable bloque.
        for topic in plan.themes().iter().flat_map(domain::bot::Theme::topics) {
            let usable = match &topic.kind {
                TopicKind::Team => true,
                TopicKind::Unanswered => false,
                TopicKind::Answer(r) => responses.iter().any(|(x, u)| x == r && matches!(u, ResponseUse::Usable { .. } | ResponseUse::Official { .. })),
            };
            if !usable {
                prop_assert!(found.iter().any(|f| f.level == Level::Error && f.place == Place::Line(topic.id)));
            }
        }
    }
}

/// Un plan prêt tiré au hasard : de 1 à 9 thèmes de 2 à 9 sujets, tous les textes en français et en arabe ; un sujet
/// mène à l'équipe, à une réponse publique ou à une procédure officielle (seule permise à un sujet délicat).
#[cfg(test)]
fn any_ready_plan() -> impl Strategy<Value = (Outline, Vec<(ResponseId, ResponseUse)>)> {
    let topic = (0_u8..3, prop_oneof![Just(TopicMark::Ordinary), Just(TopicMark::Sensitive)]);
    let topics = prop::collection::vec(topic, 2..=9);
    (prop::collection::vec(topics, 1..=9), 0_usize..1200).prop_map(|(themes, len)| {
        let mut lines = vec![welcome()];
        let mut next = 0;
        for topics in themes {
            next += 1;
            lines.push(theme(next));
            for (target, mark) in topics {
                next += 1;
                let kind = match (target, mark) {
                    (0, _) => TopicKind::Team,
                    (1, TopicMark::Ordinary) => TopicKind::Answer(rid(1)),
                    _ => TopicKind::Answer(rid(2)),
                };
                lines.push(Line::Topic { id: id(next), label: labels("Sujet", Some("موضوع")), kind, mark });
            }
        }
        let official = ResponseUse::Official { lengths: vec![(lang("fr"), len), (lang("ar"), len)] };
        (outline(lines), vec![(rid(1), usable(len)), (rid(2), official)])
    })
}

proptest! {
    #[test]
    fn prop_bot_ready_plan_accepted((plan, responses) in any_ready_plan(), twice in any::<bool>()) {
        // Langues servies dans le désordre, parfois en double : triées et uniques dans le résultat.
        let mut served = vec![lang("fr"), lang("ar")];
        if twice {
            served.push(lang("fr"));
        }
        let done = ready(&plan, &served, &responses);
        prop_assert_eq!(done.as_ref().map(|d| d.served().to_vec()), Ok(vec![lang("ar"), lang("fr")]));
        // Retirer l'arabe d'une réponse citée bloque.
        let fr_only: Vec<(ResponseId, ResponseUse)> =
            responses.iter().map(|(r, _)| (*r, ResponseUse::Official { lengths: vec![(lang("fr"), 10)] })).collect();
        let cited = plan.themes().iter().flat_map(domain::bot::Theme::topics).any(|t| matches!(t.kind, TopicKind::Answer(_)));
        prop_assert_eq!(ready(&plan, &served, &fr_only).is_err(), cited);
    }
}
