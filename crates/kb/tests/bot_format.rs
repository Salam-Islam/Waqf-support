//! P5-T2 : fichier d'échange du bot (BOT §8) : JSON canonique numéroté par format, relu en bloc ou refusé en bloc,
//! erreurs sans valeur du fichier. Textes inventés.

use domain::bot::{BotError, Label, Line, Message, Outline, ResponseUse, Texts, TopicId, TopicKind, TopicMark, ready};
use domain::response::{AllowedLinks, ResponseText, ResponseTitle, TextKind};
use domain::{Locale, ResponseId, limits};
use kb::bot_format::{CitedResponse, Exchange, FormatError, read, read_for_compare, write};
use proptest::prelude::*;
use std::path::{Path, PathBuf};

#[cfg(test)]
fn lang(code: &str) -> Locale {
    Locale::parse(code).unwrap()
}

#[cfg(test)]
fn rid(n: u8) -> ResponseId {
    ResponseId::parse(&format!("0193b5f0-0000-7000-8000-0000000000{n:02}")).unwrap()
}

#[cfg(test)]
fn id(n: u32) -> TopicId {
    TopicId::new(n).unwrap()
}

#[cfg(test)]
fn label(fr: &str, ar: Option<&str>) -> Texts<Label> {
    let mut all = vec![(lang("fr"), Label::parse(fr).unwrap())];
    all.extend(ar.map(|a| (lang("ar"), Label::parse(a).unwrap())));
    Texts::new(all).unwrap()
}

#[cfg(test)]
fn message(fr: &str) -> Texts<Message> {
    Texts::new(vec![(lang("fr"), Message::parse(fr).unwrap())]).unwrap()
}

#[cfg(test)]
fn allowed() -> AllowedLinks {
    AllowedLinks::parse(&["aide.example.org/articles"]).unwrap()
}

#[cfg(test)]
fn cited(n: u8, official: bool, fr: &str) -> CitedResponse {
    CitedResponse {
        id: rid(n),
        title: ResponseTitle::parse("Réponse").unwrap(),
        official,
        texts: vec![(lang("fr"), ResponseText::parse(fr, TextKind::Common, &allowed()).unwrap())],
    }
}

/// Accueil ; thème 1 (réponse 1, équipe délicate) ; thème 4 (réponse 1 encore, sujet sans réponse).
#[cfg(test)]
fn small() -> Exchange {
    let lines = vec![
        Line::Welcome { message: message("Bonjour.") },
        Line::Theme { id: id(1), label: label("Compte", Some("حساب")), message: message("Quel souci ?") },
        Line::Topic {
            id: id(2),
            label: label("Connexion", None),
            kind: TopicKind::Answer(rid(1)),
            mark: TopicMark::Ordinary,
        },
        Line::Topic { id: id(3), label: label("Gestion", None), kind: TopicKind::Team, mark: TopicMark::Sensitive },
        Line::Theme { id: id(4), label: label("Écran", None), message: message("Lequel ?") },
        Line::Topic {
            id: id(5),
            label: label("Horaires", None),
            kind: TopicKind::Answer(rid(1)),
            mark: TopicMark::CatchAll,
        },
        Line::Topic { id: id(6), label: label("Autre", None), kind: TopicKind::Unanswered, mark: TopicMark::Ordinary },
    ];
    let outline = Outline::from_lines(lines, 7).unwrap();
    let text = "Voir [l'article](https://aide.example.org/articles/connexion).";
    Exchange::new(outline, vec![cited(1, true, text)]).unwrap()
}

#[cfg(test)]
fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// Le fichier canonique de `small()`, modifié par `edit`, puis relu.
#[cfg(test)]
fn read_edited(edit: impl Fn(String) -> String) -> Result<Exchange, FormatError> {
    let file = edit(text(&write(&small()).unwrap()));
    read(file.as_bytes(), &allowed())
}

#[cfg(test)]
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn ac_p5_t2_export_carries_cited_responses() {
    let file = text(&write(&small()).unwrap());
    assert!(file.starts_with("{\n  \"format\": 1,\n"), "{file}");
    assert!(file.ends_with("}\n"));
    for part in [
        "\"id\": \"0193b5f0-0000-7000-8000-000000000001\"",
        "\"official\": true",
        "https://aide.example.org/articles/connexion",
        "\"mark\": \"catch_all\"",
        "\"kind\": \"unanswered\"",
    ] {
        assert!(file.contains(part), "{part}");
    }
    // Une réponse citée deux fois ne figure qu'une fois.
    assert_eq!(file.matches("\"title\"").count(), 1);
    assert!(!file.contains("next_id"));
    let back = read(file.as_bytes(), &allowed()).unwrap();
    assert_eq!(back.outline().lines(), small().outline().lines());
    assert_eq!(back.outline().next_id(), 7);
    assert_eq!(back.responses(), small().responses());
    // Le fichier porte exactement les réponses citées.
    let outline = small().outline().clone();
    assert_eq!(Exchange::new(outline.clone(), vec![]).err(), Some(FormatError::MissingResponse));
    assert_eq!(
        Exchange::new(outline.clone(), vec![cited(1, false, "Oui."), cited(2, false, "Non.")]).err(),
        Some(FormatError::UncitedResponse)
    );
    assert_eq!(
        Exchange::new(outline.clone(), vec![cited(1, false, "Oui."), cited(1, false, "Non.")]).err(),
        Some(FormatError::DuplicateResponse)
    );
    // Textes d'une réponse : triés par langue ; doublon, excès de langues et texte d'email refusés, comme à la lecture.
    let common = |t: &str| ResponseText::parse(t, TextKind::Common, &allowed()).unwrap();
    let mut unsorted = cited(1, false, "Oui.");
    unsorted.texts.push((lang("ar"), common("نعم.")));
    let sorted = Exchange::new(outline.clone(), vec![unsorted.clone()]).unwrap();
    let langs: Vec<Locale> = sorted.responses().iter().flat_map(|r| r.texts.iter().map(|(l, _)| *l)).collect();
    assert_eq!(langs, [lang("ar"), lang("fr")]);
    let mut twice = unsorted;
    twice.texts.push((lang("fr"), common("Non.")));
    assert_eq!(Exchange::new(outline.clone(), vec![twice]).err(), Some(FormatError::Locale));
    let mut many = cited(1, false, "Oui.");
    let codes = (b'a'..=b'z').flat_map(|a| (b'a'..=b'z').map(move |b| format!("{}{}", a as char, b as char)));
    many.texts = codes.take(limits::BOT_LANGUAGES_MAX + 1).map(|c| (lang(&c), common("Oui."))).collect();
    assert_eq!(Exchange::new(outline.clone(), vec![many.clone()]).err(), Some(FormatError::Locale));
    many.texts.pop();
    assert!(Exchange::new(outline.clone(), vec![many]).is_ok());
    let mut email = cited(1, false, "Oui.");
    email.texts =
        vec![(lang("fr"), ResponseText::parse("Salam {{contact.prenom}}", TextKind::Email, &allowed()).unwrap())];
    assert!(matches!(Exchange::new(outline, vec![email]).err(), Some(FormatError::Response(_))));
}

#[test]
fn ac_p5_t2_old_format_still_reads() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let mut golden: Vec<PathBuf> = std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()).collect();
    golden.sort();
    let names: Vec<String> = golden.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
    // Un fichier doré par format, de 1 au dernier format lu (le format 2 est relu par `bot_format_graph.rs`).
    let expected: Vec<String> = (1..=kb::bot_format::GRAPH_FORMAT).map(|n| format!("bot-format-{n}.json")).collect();
    assert_eq!(names, expected);
    for file in golden.into_iter().take(usize::try_from(kb::bot_format::FORMAT).unwrap()) {
        let bytes = std::fs::read(&file).unwrap();
        let exchange = read(&bytes, &AllowedLinks::parse(&[]).unwrap()).unwrap();
        assert_eq!(exchange.outline().themes().len(), 1);
    }
    let current = std::fs::read(path.join(format!("bot-format-{}.json", kb::bot_format::FORMAT))).unwrap();
    assert_eq!(write(&read(&current, &allowed()).unwrap()).unwrap(), current);
}

/// `n` langues de deux lettres autres que le français (`aa`, `ab`…), chacune avec un texte, suivies d'une virgule.
#[cfg(test)]
fn languages(n: usize) -> String {
    let codes = (b'a'..=b'z').flat_map(|a| (b'a'..=b'z').map(move |b| format!("{}{}", a as char, b as char)));
    codes.filter(|c| c != "fr").take(n).map(|c| format!("\"{c}\": \"Oui.\",")).collect()
}

/// Fichiers hostiles : chacun porte la marque `SECRET` dans une clé ou une valeur.
#[cfg(test)]
fn hostile() -> Vec<(&'static str, Result<Exchange, FormatError>)> {
    let big =
        format!("{{\"format\": 1, \"welcome\": {{\"fr\": \"SECRET{}\"}}}}", " ".repeat(limits::BOT_FILE_MAX_BYTES));
    vec![
        ("future", read_edited(|f| f.replacen("\"format\": 1", "\"format\": 2", 1))),
        ("zero", read_edited(|f| f.replacen("\"format\": 1", "\"format\": 0", 1))),
        ("no format", read_edited(|f| f.replacen("\"format\": 1,", "", 1))),
        ("unknown key", read_edited(|f| f.replacen("\"format\": 1,", "\"format\": 1, \"SECRET\": 1,", 1))),
        (
            "nested unknown key",
            read_edited(|f| f.replacen("\"mark\": \"ordinary\"", "\"mark\": \"ordinary\", \"SECRET\": true", 1)),
        ),
        (
            "duplicate key",
            read_edited(|f| f.replacen("\"format\": 1,", "\"format\": 1, \"welcome\": {\"fr\": \"SECRET\"},", 1)),
        ),
        (
            "duplicate language",
            read_edited(|f| f.replacen("\"fr\": \"Bonjour.\"", "\"fr\": \"Bonjour.\", \"fr\": \"SECRET\"", 1)),
        ),
        (
            "unknown language",
            read_edited(|f| f.replacen("\"fr\": \"Bonjour.\"", "\"fr\": \"Bonjour.\", \"SECRET\": \"x\"", 1)),
        ),
        ("bad kind", read_edited(|f| f.replacen("\"kind\": \"team\"", "\"kind\": \"SECRET\"", 1))),
        ("bad mark", read_edited(|f| f.replacen("\"mark\": \"ordinary\"", "\"mark\": \"SECRET\"", 1))),
        (
            "team with response",
            read_edited(|f| {
                f.replacen(
                    "\"kind\": \"team\",",
                    "\"kind\": \"team\", \"response\": \"0193b5f0-0000-7000-8000-000000000001\",",
                    1,
                )
            }),
        ),
        (
            "answer without response",
            read_edited(|f| f.replacen("\"response\": \"0193b5f0-0000-7000-8000-000000000001\",", "", 1)),
        ),
        ("bad response id", read_edited(|f| f.replace("0193b5f0-0000-7000-8000-000000000001", "SECRET"))),
        ("link not allowed", read_edited(|f| f.replacen("aide.example.org", "SECRET.example.net", 1))),
        ("contact in text", read_edited(|f| f.replacen("Bonjour.", "SECRET 0612345678", 1))),
        ("long label", read_edited(|f| f.replacen("\"Connexion\"", &format!("\"SECRET{}\"", "a".repeat(60)), 1))),
        ("duplicate topic id", read_edited(|f| f.replacen("\"id\": 3,", "\"id\": 2,", 1))),
        ("negative id", read_edited(|f| f.replacen("\"id\": 3,", "\"id\": -3,", 1))),
        ("syntax", read_edited(|f| f.replacen("\"format\": 1,", "\"format\": 1, SECRET", 1))),
        ("trailing", read_edited(|f| f + "SECRET")),
        (
            "duplicate response language",
            read_edited(|f| f.replacen("\"texts\": {", "\"texts\": {\"fr\": \"SECRET\",", 1)),
        ),
        (
            "too many response languages",
            read_edited(|f| {
                f.replacen("\"texts\": {", &format!("\"texts\": {{{}", languages(limits::BOT_LANGUAGES_MAX)), 1)
            }),
        ),
        (
            "nested duplicate key",
            read_edited(|f| {
                f.replacen("\"mark\": \"catch_all\"", "\"mark\": \"catch_all\", \"mark\": \"ordinary\"", 1)
            }),
        ),
        ("not utf-8", read(&[b'{', 0xff, b'}'], &allowed())),
        ("too large", read(big.as_bytes(), &allowed())),
    ]
}

#[test]
fn ac_p5_t2_hostile_file_rejected() {
    for (name, result) in hostile() {
        assert!(result.is_err(), "{name}");
    }
    let codes: Vec<(&str, FormatError)> = hostile().into_iter().filter_map(|(n, r)| r.err().map(|e| (n, e))).collect();
    let code = |name: &str| codes.iter().find(|(n, _)| *n == name).map(|(_, e)| e.clone());
    assert_eq!(code("future"), Some(FormatError::FutureFormat));
    assert_eq!(code("zero"), Some(FormatError::UnknownFormat));
    assert_eq!(code("too large"), Some(FormatError::TooLarge));
    assert_eq!(code("team with response"), Some(FormatError::Kind));
    assert_eq!(code("answer without response"), Some(FormatError::Kind));
    assert!(matches!(code("unknown key"), Some(FormatError::Shape { .. })));
    assert!(matches!(code("duplicate key"), Some(FormatError::Shape { .. })));
    assert!(matches!(code("syntax"), Some(FormatError::Syntax { .. })));
    assert!(matches!(code("link not allowed"), Some(FormatError::Response(_))));
    assert!(matches!(code("duplicate topic id"), Some(FormatError::Plan(_))));
    assert_eq!(code("duplicate response language"), Some(FormatError::Locale));
    for name in ["nested unknown key", "nested duplicate key", "bad kind", "bad mark", "negative id", "no format"] {
        assert!(matches!(code(name), Some(FormatError::Shape { .. })), "{name}");
    }
    for name in ["trailing", "not utf-8"] {
        assert!(matches!(code(name), Some(FormatError::Syntax { .. })), "{name}");
    }
    assert_eq!(code("duplicate language"), Some(FormatError::Plan(BotError::Languages)));
    assert_eq!(code("unknown language"), Some(FormatError::Locale));
    assert_eq!(code("bad response id"), Some(FormatError::ResponseId));
    assert!(matches!(code("contact in text"), Some(FormatError::Plan(BotError::Text(_)))));
    assert!(matches!(code("long label"), Some(FormatError::Plan(BotError::Text(_)))));
    assert_eq!(code("too many response languages"), Some(FormatError::Locale));
    // Limites exactes : un fichier de 512 Kio tout juste et une réponse en autant de langues que permis sont lus.
    let mut exact = text(&write(&small()).unwrap());
    exact.push_str(&" ".repeat(limits::BOT_FILE_MAX_BYTES - exact.len()));
    assert!(read(exact.as_bytes(), &allowed()).is_ok());
    let most = read_edited(|f| {
        f.replacen("\"texts\": {", &format!("\"texts\": {{{}", languages(limits::BOT_LANGUAGES_MAX - 1)), 1)
    });
    assert_eq!(most.map(|e| e.responses().first().map(|r| r.texts.len())), Ok(Some(limits::BOT_LANGUAGES_MAX)));
}

#[test]
fn ac_p5_t2_errors_carry_no_value() {
    for (name, result) in hostile() {
        let error = result.err().unwrap();
        for shown in [format!("{error:?}"), error.to_string()] {
            assert!(!shown.contains("SECRET") && !shown.contains("secret"), "{name}: {shown}");
            assert!(!shown.contains("example") && !shown.contains("Bonjour"), "{name}: {shown}");
        }
    }
}

/// Fichiers du dépôt suivis par git, hors dossiers de construction.
#[cfg(test)]
fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            if !["target", ".git", "node_modules", "test-results", "playwright-report"].contains(&name.as_str()) {
                files(&path, out);
            }
        } else {
            out.push(path);
        }
    }
}

#[test]
fn ac_p5_t2_repository_has_only_example() {
    let root = root();
    let mut all = Vec::new();
    files(&root, &mut all);
    let mut bots: Vec<String> = all
        .iter()
        .filter(|p| {
            let name = p.file_name().unwrap().to_string_lossy().to_lowercase();
            let bot_name = name.contains("bot_tree") || name.ends_with(".yaml") && name.contains("bot");
            let bot_json = name.ends_with(".json")
                && std::fs::read_to_string(p).is_ok_and(|t| {
                    t.contains("\"themes\"") && t.contains("\"welcome\"")
                        || t.contains("\"flows\"") && t.contains("\"blocks\"")
                });
            bot_name || bot_json
        })
        .map(|p| p.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/"))
        .collect();
    bots.sort();
    let mut expected = vec!["docs/bot-exemple.json".to_owned()];
    expected
        .extend((1..=kb::bot_format::GRAPH_FORMAT).map(|n| format!("crates/kb/tests/fixtures/bot-format-{n}.json")));
    expected.sort();
    assert_eq!(bots, expected);
}

#[test]
fn ac_p5_t2_example_is_ready() {
    let bytes = std::fs::read(root().join("docs/bot-exemple.json")).unwrap();
    let example = read(&bytes, &AllowedLinks::parse(&[]).unwrap()).unwrap();
    // Canonique : relu puis réécrit à l'identique.
    assert_eq!(write(&example).unwrap(), bytes);
    let uses: Vec<(ResponseId, ResponseUse)> = example
        .responses()
        .iter()
        .map(|r| {
            let lengths = r.texts.iter().map(|(l, t)| (*l, domain::bot::length(&t.authored()))).collect();
            (r.id, if r.official { ResponseUse::Official { lengths } } else { ResponseUse::Usable { lengths } })
        })
        .collect();
    let served = [lang("fr"), lang("ar"), lang("en")];
    let done = ready(example.outline(), &served, &uses);
    assert!(done.is_ok(), "{:?}", domain::bot::check(example.outline(), &served, &uses));
    // Sans aucun conseil, et les trois sortes de sujets seulement (pas de sujet sans réponse).
    assert_eq!(domain::bot::check(example.outline(), &served, &uses), []);
    let topics: Vec<&TopicKind> =
        example.outline().themes().iter().flat_map(domain::bot::Theme::topics).map(|t| &t.kind).collect();
    assert!(topics.iter().any(|k| matches!(k, TopicKind::Answer(_))) && topics.contains(&&TopicKind::Team));
    assert!(!topics.contains(&&TopicKind::Unanswered));
}

/// Un texte tiré parmi des cas difficiles : guillemets, barre oblique inverse, retour à la ligne, arabe vocalisé,
/// emoji, caractères à échapper en JSON (textes du plan en français). Une réponse peut aussi porter un lien ou de
/// l'arabe vocalisé.
#[cfg(test)]
fn any_text() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec!["Salam.", "Dit « oui » puis \"non\".", "Barre \\ oblique", "Deux\nlignes", "Merci 🌙"])
}

/// Un échange tiré au hasard : de 0 à 9 thèmes de 0 à 9 sujets, sortes, marques et textes variés, réponses 1 à 3 en
/// une à trois langues données dans le désordre, prochain identifiant parfois au-delà du plus grand.
#[cfg(test)]
fn any_exchange() -> impl Strategy<Value = Exchange> {
    let mark = prop_oneof![Just(TopicMark::Ordinary), Just(TopicMark::Sensitive), Just(TopicMark::CatchAll)];
    let topic = (0_u8..5, mark, any::<bool>());
    let theme = (any::<bool>(), any_text(), prop::collection::vec(topic, 0..=9));
    let langs = prop::sample::subsequence(vec!["en", "fr", "ar"], 1..=3).prop_shuffle();
    let link = Just("Voir [ici](https://aide.example.org/articles/a).");
    let response = (langs, prop_oneof![any_text(), link, Just("السَّلَامُ عَلَيْكُمْ")], any::<bool>());
    (prop::collection::vec(theme, 0..=9), 1_u32..1000, any_text(), prop::collection::vec(response, 3), 0_u32..5)
        .prop_map(|(themes, gap, welcome, answers, extra)| {
            let mut lines = vec![Line::Welcome { message: message(welcome) }];
            let mut next = 0;
            let mut used = Vec::new();
            for (ar, text, topics) in themes {
                next += gap;
                lines.push(Line::Theme {
                    id: id(next),
                    label: label("Thème", ar.then_some("باب")),
                    message: message(text),
                });
                for (target, mark, ar) in topics {
                    next += 1;
                    let kind = match target {
                        0 => TopicKind::Team,
                        1 => TopicKind::Unanswered,
                        n => {
                            used.push(n - 1);
                            TopicKind::Answer(rid(n - 1))
                        }
                    };
                    lines.push(Line::Topic {
                        id: id(next), label: label("Sujet", ar.then_some("موضوع")), kind, mark
                    });
                }
            }
            used.sort_unstable();
            used.dedup();
            let responses = used
                .into_iter()
                .zip(answers)
                .map(|(n, (langs, text, official))| CitedResponse {
                    id: rid(n),
                    title: ResponseTitle::parse("Réponse").unwrap(),
                    official,
                    texts: langs
                        .into_iter()
                        .map(|l| (lang(l), ResponseText::parse(text, TextKind::Common, &allowed()).unwrap()))
                        .collect(),
                })
                .collect();
            Exchange::new(Outline::from_lines(lines, next + 1 + extra).unwrap(), responses).unwrap()
        })
}

proptest! {
    #[test]
    fn prop_bot_export_roundtrip_bytes(exchange in any_exchange()) {
        let bytes = write(&exchange).unwrap();
        let back = read(&bytes, &allowed()).unwrap();
        prop_assert_eq!(back.responses(), exchange.responses());
        prop_assert_eq!(back.outline().lines(), exchange.outline().lines());
        // Le prochain identifiant relu n'est qu'un plancher, jamais au-delà de celui du plan exporté.
        prop_assert!(back.outline().next_id() <= exchange.outline().next_id());
        prop_assert_eq!(write(&back).unwrap(), bytes);
    }
}

#[test]
fn ac_p5_t3_plan_stored_without_responses() {
    let plan = small().outline().clone();
    let bytes = kb::bot_format::write_plan(&plan).unwrap();
    let back = kb::bot_format::read_plan(&bytes).unwrap();
    assert_eq!(back.lines(), plan.lines());
    assert!(!text(&bytes).contains("\"title\""));
    // Un fichier d'échange complet n'est pas un plan stocké : ses réponses ne sont pas reprises en silence.
    assert_eq!(kb::bot_format::read_plan(&write(&small()).unwrap()).err(), Some(FormatError::UncitedResponse));
    assert!(kb::bot_format::read_plan(b"{}").is_err());
}

/// Retour arrière (P5-T3b4b) : une ancienne version se compare même si un lien est sorti de la liste du jour ; le plan
/// et le texte de chaque réponse sont rendus tels qu'écrits ; un fichier mal formé reste refusé.
#[test]
fn ac_p5_t3_rollback_compares_without_link_list() {
    let file = write(&small()).unwrap();
    let other = AllowedLinks::parse(&["autre.example.org/page"]).unwrap();
    assert!(read(&file, &other).is_err());
    let (outline, responses) = read_for_compare(&file).unwrap();
    assert_eq!(&outline, small().outline());
    let body = "Voir [l'article](https://aide.example.org/articles/connexion).";
    assert_eq!(responses, [(rid(1), vec![("fr".to_owned(), body.to_owned())])]);
    let bad = text(&file).replace("\"0193b5f0-0000-7000-8000-000000000001\"", "\"pas un id\"");
    assert!(read_for_compare(bad.as_bytes()).is_err());
    assert!(read_for_compare(b"{\"format\": 1}").is_err());
}

/// Relecture de sécurité du 17 déc. 2026 (G1) : une seule limite pour écrire et relire. Un bot que `read` refuserait
/// comme trop gros n'est jamais écrit : sans cela il serait mis en ligne puis jugé illisible au chargement.
#[test]
fn ac_p5_t3_write_refuses_what_read_refuses() {
    let codes: Vec<String> = (b'a'..=b'z').take(limits::BOT_LANGUAGES_MAX).map(|c| format!("q{}", c as char)).collect();
    let body = "字".repeat(limits::BOT_ANSWER_MAX_CHARS);
    let big = |n: u8| CitedResponse {
        id: rid(n),
        title: ResponseTitle::parse("Réponse").unwrap(),
        official: false,
        texts: codes
            .iter()
            .map(|c| (lang(c), ResponseText::parse(&body, TextKind::Common, &allowed()).unwrap()))
            .collect(),
    };
    let exchange = |answers: u8| {
        let mut lines = vec![
            Line::Welcome { message: message("Bonjour.") },
            Line::Theme { id: id(1), label: label("Compte", None), message: message("Quel souci ?") },
        ];
        for n in 1..=answers {
            let (kind, mark) = (TopicKind::Answer(rid(n)), TopicMark::Ordinary);
            lines.push(Line::Topic { id: id(u32::from(n) + 1), label: label("Sujet", None), kind, mark });
        }
        Exchange::new(Outline::from_lines(lines, 20).unwrap(), (1..=answers).map(big).collect()).unwrap()
    };
    // Sous la limite : écrit, et relu à l'identique.
    let small = write(&exchange(2)).unwrap();
    assert!(small.len() <= limits::BOT_FILE_MAX_BYTES);
    assert_eq!(write(&read(&small, &allowed()).unwrap()).unwrap(), small);
    // Au-dessus (9 réponses de 1 200 caractères en 26 langues) : refusé à l'écriture, comme à la lecture.
    assert_eq!(write(&exchange(9)).err(), Some(FormatError::TooLarge));
}

/// Poids des textes d'une langue : accueil, boutons, messages, et chaque réponse citée une fois, liens compris.
#[test]
fn ac_p5_t3_text_bytes_counts_one_language() {
    let topic = |n: u32, name: &str, kind: TopicKind| Line::Topic {
        id: id(n),
        label: label(name, None),
        kind,
        mark: TopicMark::Ordinary,
    };
    let lines = vec![
        Line::Welcome { message: message("Été") },
        Line::Theme { id: id(1), label: label("Compte", Some("حساب")), message: message("Quoi ?") },
        topic(2, "Accès", TopicKind::Answer(rid(1))),
        topic(3, "Mot", TopicKind::Answer(rid(1))),
        topic(4, "Autre", TopicKind::Team),
    ];
    let cited = cited(1, false, "Voir [ici](https://aide.example.org/articles).");
    let exchange = Exchange::new(Outline::from_lines(lines, 5).unwrap(), vec![cited]).unwrap();
    let answer = "Voir [ici](lien:1).".len() + "aide.example.org".len() + "/articles".len();
    assert_eq!(exchange.text_bytes(&lang("fr")), 5 + 6 + 6 + 6 + 3 + 5 + answer);
    assert_eq!(exchange.text_bytes(&lang("ar")), "حساب".len());
    assert_eq!(exchange.text_bytes(&lang("en")), 0);
}
