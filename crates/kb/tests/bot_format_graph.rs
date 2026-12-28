//! P5-T2 et P5-T15b (formats 2 et 3, ADR 0019 et 0027) : lecture du fichier d'échange du graphe du bot, relu en bloc ou refusé en bloc, erreurs
//! sans valeur du fichier ; le format 1 se lit aussi, converti en graphe. Textes inventés.

use domain::bot::graph::Filing;
use domain::bot::graph::{
    AnswerKind, AnswerName, Block, BlockId, BlockKind, Button, Channel, ConvertError, Flow, FlowId, FlowKind, Graph,
    GraphDraft, GraphError, GraphOp, ScreensError, Skip, from_outline,
};
use domain::bot::graph_ready::{Served, check_graph};
use domain::bot::{BotError, Description, Label, Message, ResponseUse, Texts};
use domain::catalogue::CatalogueCode;
use domain::conversation::Priority;
use domain::response::{AllowedLinks, ResponseText, ResponseTitle, TextKind};
use domain::response::{LinkParts, ResponseError};
use domain::youtube::YouTube;
use domain::{ArticleId, ArticleImageId, BotListId, Locale, ResponseId, TagId};
use kb::bot_format::{
    CitedResponse, FormatError, GRAPH_FORMAT, GraphExchange, OLD_GRAPH_FORMAT, graph_format, read, read_answers,
    read_graph, read_graph_draft, read_graph_file, read_graph_for_compare, read_graph_plan, write_graph,
    write_graph_plan,
};
use std::path::Path;

#[cfg(test)]
fn fixture(n: u32) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/bot-format-{n}.json"));
    std::fs::read_to_string(path).unwrap()
}

#[cfg(test)]
fn allowed() -> AllowedLinks {
    AllowedLinks::parse(&["aide.example.org/articles"]).unwrap()
}

#[cfg(test)]
fn name() -> Label {
    Label::parse("Parcours").unwrap()
}

#[cfg(test)]
fn edited(edit: impl Fn(String) -> String) -> Result<kb::bot_format::GraphExchange, FormatError> {
    let text = edit(fixture(3));
    read_graph(text.as_bytes(), &allowed(), &name())
}

#[cfg(test)]
fn b(n: u32) -> BlockId {
    BlockId::new(n).unwrap()
}

#[test]
fn ac_p5_t2_graph_file_read() {
    assert_eq!(GRAPH_FORMAT, 3);
    let exchange = read_graph(fixture(3).as_bytes(), &allowed(), &name()).unwrap();
    let draft = exchange.draft();
    assert_eq!((draft.revision(), draft.next_block(), draft.next_flow()), (0, 23, 4));
    let flows = draft.graph().flows();
    assert_eq!(flows.len(), 3);
    let main = flows.first().unwrap();
    let FlowKind::Main(trigger) = &main.kind else { panic!("parcours à déclencheur") };
    assert_eq!(trigger.channels, [Channel::Site]);
    assert_eq!(trigger.paths.iter().map(|p| p.as_str()).collect::<Vec<_>>(), ["/aide"]);
    assert_eq!(main.name.as_str(), "Aide en ligne");
    let BlockKind::Buttons { buttons, .. } = &main.blocks.get(1).unwrap().kind else { panic!("boutons") };
    assert_eq!(buttons.iter().map(|x| x.next).collect::<Vec<_>>(), [Some(b(3)), Some(b(4))]);
    assert!(matches!(&main.blocks.get(3).unwrap().kind, BlockKind::GoTo { exits, .. } if exits == &[Some(b(5))]));
    let default = flows.get(1).unwrap();
    assert_eq!(default.kind, FlowKind::Default);
    let kinds: Vec<&str> = default
        .blocks
        .iter()
        .map(|x| match &x.kind {
            BlockKind::Start { .. } => "start",
            BlockKind::Message { text, .. } if text.entries().len() == 2 => "message",
            BlockKind::Mark { .. } => "mark",
            BlockKind::Question { name, answer, text, fallback, received, skipped }
                if name.as_str() == "Numéro"
                    && *answer == AnswerKind::Identifier
                    && (text.entries().len(), fallback.entries().len()) == (2, 1)
                    && (*received, *skipped) == (Some(b(14)), Skip::To(None)) =>
            {
                "question"
            }
            BlockKind::Team => "team",
            _ => "?",
        })
        .collect();
    assert_eq!(kinds, ["start", "message", "mark", "question", "team"]);
    let sub = flows.get(2).unwrap();
    assert!(matches!(&sub.kind, FlowKind::Sub { exits } if exits.len() == 1));
    assert!(matches!(sub.blocks.last().unwrap().kind, BlockKind::SubEnd { exit: 0 }));
    let ids: Vec<ResponseId> = exchange.responses().iter().map(|r| r.id).collect();
    assert_eq!(ids, [ResponseId::parse("0193b5f0-0000-7000-8000-000000000001").unwrap()]);
}

#[test]
fn ac_p5_t2_graph_reads_format_1() {
    let example =
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bot-outline-1.json")).unwrap();
    let none = AllowedLinks::parse(&[]).unwrap();
    let exchange = read_graph(&example, &none, &name()).unwrap();
    let plan = read(&example, &none).unwrap();
    let converted = from_outline(plan.outline(), name()).unwrap();
    assert_eq!(exchange.draft(), &converted);
    assert_eq!(exchange.responses(), plan.responses());
    // Ce que la conversion refuse est refusé à la lecture, sans rien perdre.
    let single = read_graph(fixture(1).as_bytes(), &allowed(), &name());
    assert_eq!(single.map(|_| ()), Err(FormatError::Convert(ConvertError::SingleTheme)));
}

/// Un fichier au format 2 se lit encore : l'identifiant demandé devient une question sans intitulé, qui garde ses suites ;
/// réécrit, il passe au format 3.
#[test]
fn ac_p5_t15_old_identifier_becomes_a_question() {
    let old = fixture(2);
    assert_eq!((graph_format(old.as_bytes()), OLD_GRAPH_FORMAT), (Some(2), 2));
    assert_eq!(graph_format(b"{}"), None);
    let exchange = read_graph(old.as_bytes(), &allowed(), &name()).unwrap();
    assert_eq!(read_graph_file(old.as_bytes(), &allowed()).as_ref(), Ok(&exchange));
    let block = exchange.draft().graph().flows()[1].blocks[3].clone();
    let expected = BlockKind::Question {
        name: AnswerName::parse("Réponse 13").unwrap(),
        answer: AnswerKind::Identifier,
        text: Texts::new(vec![]).unwrap(),
        fallback: Texts::new(vec![]).unwrap(),
        received: Some(b(14)),
        skipped: Skip::To(None),
    };
    assert_eq!(block, Block { id: b(13), kind: expected });
    let written = write_graph(&exchange).unwrap();
    assert_eq!(graph_format(&written), Some(GRAPH_FORMAT));
    assert_eq!(read_graph(&written, &allowed(), &name()).unwrap(), exchange);
    // Code du format 2 : 1 à 32 lettres sans accent ou « _ ».
    let coded =
        |code: &str| read_graph(old.replace("\"numero\"", &format!("\"{code}\"")).as_bytes(), &allowed(), &name());
    for good in ["a_b", &"a".repeat(32)] {
        assert!(coded(good).is_ok(), "{good}");
    }
    for bad in ["", "Numero", "a1", &"a".repeat(33)] {
        assert_eq!(coded(bad).map(|_| ()), Err(FormatError::Graph(GraphError::Invalid)), "{bad}");
    }
}

/// Chaque type s'écrit sous son nom ; « on ne peut pas passer » s'écrit en taisant la sortie.
#[test]
fn ac_p5_t15_question_written() {
    let types = ["short_text", "long_text", "number", "date", "email", "identifier"];
    for (kind, code) in ANSWERS.into_iter().zip(types) {
        let question = BlockKind::Question {
            name: AnswerName::parse("Nom").unwrap(),
            answer: kind,
            text: Texts::new(vec![(Locale::parse("fr").unwrap(), Message::parse("Bien, {{7}} ?").unwrap())]).unwrap(),
            fallback: Texts::new(vec![]).unwrap(),
            received: None,
            skipped: Skip::Never,
        };
        let graph = lone(vec![question]);
        let written = write_graph_plan(&graph).unwrap();
        assert_eq!(read_graph_plan(&written).as_ref(), Ok(&graph));
        let text = String::from_utf8(written).unwrap();
        assert!(text.contains(&format!("\"answer\": \"{code}\"")) && text.contains("Bien, {{7}} ?"), "{text}");
        assert!(text.contains("\"received\": null\n") && !text.contains("skipped"), "{text}");
    }
}

/// Plus de codes de langue que permis, tous distincts.
#[cfg(test)]
fn many_locales() -> String {
    let codes: Vec<String> =
        (b'a'..=b'z').flat_map(|x| (b'a'..=b'z').map(move |y| format!("\"{}{}\"", x as char, y as char))).collect();
    codes.into_iter().take(domain::limits::BOT_LANGUAGES_MAX + 1).collect::<Vec<_>>().join(", ")
}

#[test]
fn ac_p5_t2_graph_limits_exact() {
    // Un fichier de 512 Kio tout juste est lu ; un octet de plus est refusé.
    let mut exact = fixture(3);
    exact.push_str(&" ".repeat(domain::limits::BOT_FILE_MAX_BYTES - exact.len()));
    assert!(read_graph(exact.as_bytes(), &allowed(), &name()).is_ok());
    exact.push(' ');
    assert_eq!(read_graph(exact.as_bytes(), &allowed(), &name()).map(|_| ()), Err(FormatError::TooLarge));
    // Format 0 inconnu, format 3 lu (le format futur est refusé plus haut).
    assert_eq!(
        edited(|f| f.replacen("\"format\": 3", "\"format\": 0", 1)).map(|_| ()),
        Err(FormatError::UnknownFormat)
    );
}

#[test]
fn ac_p5_t2_graph_counters_cover_called_flows() {
    // Un « Aller à » vers un sous-parcours absent (constat « prêt ») réserve son identifiant : un nouveau parcours ne
    // le reprend jamais.
    let read = edited(|f| f.replacen("\"flow\": 3,", "\"flow\": 9,", 1)).unwrap();
    assert_eq!(read.draft().next_flow(), 10);
}

/// Une question citée mais absente du fichier réserve son numéro : une question ajoutée plus tard ne le reprend pas.
#[test]
fn ac_p5_t15_cited_question_number_reserved() {
    let empty = edited(|f| f.to_owned()).unwrap().draft().next_block();
    let file = |n: u32| edited(|f| f.replacen("Bonjour.", &format!("Bonjour {{{{{n}}}}}."), 1));
    assert_eq!(file(empty + 5).unwrap().draft().next_block(), empty + 6);
    assert_eq!(file(u32::MAX), Err(FormatError::Ids));
}

#[cfg(test)]
fn hostile() -> Vec<(&'static str, Result<kb::bot_format::GraphExchange, FormatError>)> {
    let big = format!("{{\"format\": 3, \"x\": \"{}\"}}", "a".repeat(domain::limits::BOT_FILE_MAX_BYTES));
    vec![
        ("future", edited(|f| f.replacen("\"format\": 3", "\"format\": 4", 1))),
        ("unknown key", edited(|f| f.replacen("\"type\": \"team\"", "\"type\": \"team\", \"secret\": 1", 1))),
        ("duplicate key", edited(|f| f.replacen("\"type\": \"team\"", "\"type\": \"team\", \"id\": 9", 1))),
        ("unknown type", edited(|f| f.replacen("\"type\": \"team\"", "\"type\": \"secret\"", 1))),
        ("bad channel", edited(|f| f.replacen("[\"site\"]", "[\"secret\"]", 1))),
        // Plus de marque « délicat » dans le graphe (choix du propriétaire, 17 déc. 2026) : le champ est inconnu.
        ("button mark", edited(|f| f.replacen("\"next\": 3 }", "\"next\": 3, \"mark\": \"sensitive\" }", 1))),
        (
            "trigger on default",
            edited(|f| {
                f.replacen(
                    "\"kind\": \"default\",",
                    "\"kind\": \"default\", \"trigger\": {\"channels\": [], \"paths\": [], \"locales\": []},",
                    1,
                )
            }),
        ),
        ("main without trigger", edited(|f| f.replacen("\"kind\": \"default\",", "\"kind\": \"main\",", 1))),
        (
            "exits on main",
            edited(|f| f.replacen("\"kind\": \"main\",", "\"kind\": \"main\", \"exits\": [\"Fini\"],", 1)),
        ),
        ("cycle", edited(|f| f.replacen("\"received\": 14", "\"received\": 11", 1))),
        ("missing response", edited(|f| f.replacen("000000000001\" }", "000000000002\" }", 1))),
        ("bad path", edited(|f| f.replacen("\"/aide\"", "\"/../secret\"", 1))),
        ("bad prompt", read_graph(fixture(2).replace("\"numero\"", "\"Secret\"").as_bytes(), &allowed(), &name())),
        ("old block", edited(|f| f.replacen("\"team\"", "\"ask_id\", \"prompt\": \"secret\"", 1))),
        ("new block in old file", edited(|f| f.replacen("\"format\": 3", "\"format\": 2", 1))),
        ("bad answer type", edited(|f| f.replacen("\"identifier\"", "\"secret\"", 1))),
        ("bad answer name", edited(|f| f.replacen("\"Numéro\"", "\"un\\nsecret\"", 1))),
        ("no fallback", edited(|f| f.replacen("\"fallback\": { \"fr\": \"inconnu\" },", "", 1))),
        ("bad citation", edited(|f| f.replacen("Bonjour.", "Bonjour {{secret}}.", 1))),
        ("bad tag", edited(|f| f.replacen("0000000000b1", "secret", 1))),
        ("bad locale", edited(|f| f.replacen("[\"fr\"]", "[\"secret\"]", 1))),
        ("contact in text", edited(|f| f.replacen("Bonjour.", "Écrivez à secret@example.org", 1))),
        ("link not allowed", edited(|f| f.replacen("de l'application.", "https://secret.example/x", 1))),
        ("too large", read_graph(big.as_bytes(), &allowed(), &name())),
        ("null foreign field", edited(|f| f.replacen("\"type\": \"team\"", "\"type\": \"team\", \"next\": null", 1))),
        (
            "null trigger on default",
            edited(|f| f.replacen("\"kind\": \"default\",", "\"kind\": \"default\", \"trigger\": null,", 1)),
        ),
        ("null text", edited(|f| f.replacen("\"text\": { \"fr\": \"Ouvrez les réglages.\" }", "\"text\": null", 1))),
        ("message without text", edited(|f| f.replacen("\"text\": { \"fr\": \"Ouvrez les réglages.\" }, ", "", 1))),
        ("zero block id", edited(|f| f.replacen("{ \"id\": 3, ", "{ \"id\": 0, ", 1))),
        ("uppercase tag", edited(|f| f.replacen("0000000000b1", "0000000000B1", 1))),
        ("uppercase response id", edited(|f| f.replace("000000000001", "00000000000A"))),
        ("duplicate trigger locale", edited(|f| f.replacen("[\"fr\"]", "[\"fr\", \"fr\"]", 1))),
        ("too many trigger locales", edited(|f| f.replacen("[\"fr\"]", &format!("[{}]", many_locales()), 1))),
        (
            "one button",
            edited(|f| {
                f.replacen(",\n            { \"label\": { \"fr\": \"Utiliser l'application\" }, \"next\": 4 }", "", 1)
            }),
        ),
        ("exit out of bounds", edited(|f| f.replacen("\"exit\": 0", "\"exit\": 1", 1))),
        (
            "largest id",
            edited(|f| {
                f.replacen("{ \"id\": 22, ", "{ \"id\": 4294967295, ", 1).replacen(
                    "\"next\": 22",
                    "\"next\": 4294967295",
                    1,
                )
            }),
        ),
        (
            "uncited response",
            edited(|f| {
                f.replacen(
                    "\"type\": \"answer\", \"response\": \"0193b5f0-0000-7000-8000-000000000001\"",
                    "\"type\": \"team\"",
                    1,
                )
            }),
        ),
        ("deep nesting", edited(|f| f.replacen("\"responses\": [", &format!("\"responses\": {}", "[".repeat(200)), 1))),
    ]
}

#[test]
fn ac_p5_t2_graph_hostile_file_rejected() {
    let codes: Vec<(&str, Result<_, FormatError>)> = hostile().into_iter().map(|(n, r)| (n, r.map(|_| ()))).collect();
    let code = |name: &str| codes.iter().find(|(n, _)| *n == name).map(|(_, e)| e.clone()).unwrap();
    assert_eq!(code("future"), Err(FormatError::FutureFormat));
    assert_eq!(code("too large"), Err(FormatError::TooLarge));
    for name in ["unknown key", "duplicate key", "unknown type", "bad channel", "button mark", "bad answer type"] {
        assert!(matches!(code(name), Err(FormatError::Shape { .. })), "{name}");
    }
    for name in [
        "trigger on default",
        "main without trigger",
        "exits on main",
        "null foreign field",
        "null trigger on default",
        "null text",
        "message without text",
        "old block",
        "new block in old file",
        "no fallback",
    ] {
        assert_eq!(code(name), Err(FormatError::Fields), "{name}");
    }
    assert_eq!(code("zero block id"), Err(FormatError::Graph(GraphError::Invalid)));
    assert_eq!(code("uppercase tag"), Err(FormatError::Tag));
    assert_eq!(code("uppercase response id"), Err(FormatError::ResponseId));
    for name in ["duplicate trigger locale", "too many trigger locales"] {
        assert!(matches!(code(name), Err(FormatError::Graph(GraphError::Trigger(_)))), "{name}");
    }
    assert!(matches!(code("one button"), Err(FormatError::Graph(GraphError::Buttons(_)))));
    assert!(matches!(code("exit out of bounds"), Err(FormatError::Graph(GraphError::Exits(_)))));
    assert_eq!(code("largest id"), Err(FormatError::Ids));
    assert_eq!(code("uncited response"), Err(FormatError::UncitedResponse));
    assert!(matches!(code("deep nesting"), Err(FormatError::Shape { .. } | FormatError::Syntax { .. })));
    assert!(matches!(code("cycle"), Err(FormatError::Graph(GraphError::Cycle(_)))));
    assert_eq!(code("missing response"), Err(FormatError::MissingResponse));
    for name in ["bad path", "bad prompt"] {
        assert_eq!(code(name), Err(FormatError::Graph(GraphError::Invalid)), "{name}");
    }
    assert_eq!(code("bad tag"), Err(FormatError::Tag));
    assert_eq!(code("bad locale"), Err(FormatError::Locale));
    assert_eq!(code("bad answer name"), Err(FormatError::Plan(BotError::NotOneLine)));
    assert_eq!(code("bad citation"), Err(FormatError::Plan(BotError::Reference)));
    assert!(matches!(code("contact in text"), Err(FormatError::Plan(_))));
    assert!(matches!(code("link not allowed"), Err(FormatError::Response(_))));
}

#[test]
fn ac_p5_t2_graph_errors_carry_no_value() {
    for (name, result) in hostile() {
        let error = result.err().unwrap();
        let shown = error.to_string();
        assert!(!shown.to_lowercase().contains("secret") && !shown.contains("aide"), "{name}: {shown}");
        // Hors ligne et colonne du JSON, aucun nombre : ni identifiant de bloc ni de parcours.
        if !matches!(error, FormatError::Shape { .. } | FormatError::Syntax { .. }) {
            assert!(!shown.chars().any(|c| c.is_ascii_digit()), "{name}: {shown}");
        }
    }
}

#[test]
fn ac_p5_t2_graph_written_canonical() {
    // Écrit puis relu : même contenu, mêmes octets à la réécriture ; seuls les champs de chaque sorte, sorties sans
    // suite écrites `null`.
    let exchange = read_graph(fixture(3).as_bytes(), &allowed(), &name()).unwrap();
    let written = write_graph(&exchange).unwrap();
    let again = read_graph(&written, &allowed(), &name()).unwrap();
    assert_eq!(again, exchange);
    assert_eq!(write_graph(&again).unwrap(), written);
    let text = String::from_utf8(written).unwrap();
    assert!(text.starts_with("{\n  \"format\": 3,\n  \"flows\": [\n") && text.ends_with("}\n"));
    assert!(text.contains("\"type\": \"team\"\n        }"));
    assert!(text.contains("\"received\": 14,\n          \"skipped\": null\n"));
    // Un graphe et des réponses qui ne correspondent pas sont refusés, comme à la lecture.
    let mut extra = exchange.responses().to_vec();
    extra.extend(exchange.responses().iter().cloned());
    assert_eq!(GraphExchange::new(exchange.draft().clone(), extra).map(|_| ()), Err(FormatError::DuplicateResponse));
    assert_eq!(GraphExchange::new(exchange.draft().clone(), vec![]).map(|_| ()), Err(FormatError::MissingResponse));
}

/// Un bloc posé après le Début de l'unique parcours, dans un fichier au format `format`.
#[cfg(test)]
fn one_block(format: u32, fields: &str) -> Result<GraphExchange, FormatError> {
    let file = format!(
        r#"{{"format":{format},"flows":[{{"id":1,"name":"A","kind":"default","blocks":[{{"id":1,"type":"start","next":2}},
            {{"id":2,{fields},"next":3}},{{"id":3,"type":"team"}}]}}],"responses":[]}}"#
    );
    read_graph(file.as_bytes(), &allowed(), &name())
}

/// P5-T15e : chaque bloc neuf se lit et se réécrit à l'identique ; une adresse n'a qu'une écriture, « Classer » qu'une valeur.
#[test]
fn ac_p5_t15_links_videos_and_filing_in_the_file() {
    let kind = |fields: &str| {
        let exchange = one_block(3, fields)?;
        let written = write_graph(&exchange)?;
        assert_eq!(read_graph(&written, &allowed(), &name())?, exchange, "{fields}");
        assert_eq!(read_graph_plan(&write_graph_plan(exchange.draft().graph())?)?, *exchange.draft().graph());
        Ok::<_, FormatError>(exchange.draft().graph().flows()[0].blocks[1].kind.clone())
    };
    let (text, next) =
        (Texts::new(vec![(Locale::parse("fr").unwrap(), Label::parse("Voir").unwrap())]).unwrap(), Some(b(3)));
    let to = LinkParts::parse("https://aide.example.org/articles/a").unwrap();
    let video = YouTube::parse("https://youtu.be/dQw4w9_Wg-Q?t=90").unwrap();
    let link = r#""type":"link","text":{"fr":"Voir"},"url":"https://aide.example.org/articles/a""#;
    let film = r#""type":"video","text":{"fr":"Voir"},"url":"https://www.youtube.com/watch?v=dQw4w9_Wg-Q&t=90s""#;
    assert_eq!(kind(link), Ok(BlockKind::Link { text: text.clone(), to, next }));
    assert_eq!(kind(film), Ok(BlockKind::Video { title: text, video, next }));
    let set = |set| Ok(BlockKind::Mark { set, next });
    assert_eq!(
        kind(r#""type":"mark","product":"horloge""#),
        set(Filing::Product(CatalogueCode::parse("horloge").unwrap()))
    );
    assert_eq!(kind(r#""type":"mark","priority":"high""#), set(Filing::Priority(Priority::High)));
    for (fields, error) in [
        (r#""type":"mark""#, FormatError::Fields),
        (r#""type":"mark","tag":null"#, FormatError::Fields),
        (r#""type":"mark","product":null"#, FormatError::Fields),
        (r#""type":"mark","priority":null"#, FormatError::Fields),
        (r#""type":"mark","product":"horloge","priority":"high""#, FormatError::Fields),
        (r#""type":"mark","product":"Horloge !""#, FormatError::Filing),
        (r#""type":"mark","priority":"haute""#, FormatError::Filing),
        (r#""type":"link","text":{"fr":"Voir"}"#, FormatError::Fields),
        (r#""type":"message","text":{"fr":"Voir"},"url":"https://aide.example.org/articles/a""#, FormatError::Fields),
        (r#""type":"link","text":{"fr":"Voir"},"url":"https://AIDE.example.org/articles/a""#, FormatError::Address),
        (r#""type":"link","text":{"fr":"Voir"},"url":"javascript:alert(1)""#, FormatError::Address),
        (r#""type":"video","text":{"fr":"Voir"},"url":"https://youtu.be/dQw4w9_Wg-Q""#, FormatError::Address),
        (
            r#""type":"video","text":{"fr":"Voir"},"url":"https://example.org/watch?v=dQw4w9_Wg-Q""#,
            FormatError::Address,
        ),
    ] {
        assert_eq!(one_block(3, fields).map(|_| ()), Err(error), "{fields}");
    }
    // Le format 2 ne connaît que l'étiquette.
    for fields in [link, film, r#""type":"mark","product":"horloge""#, r#""type":"mark","priority":"high""#] {
        assert_eq!(one_block(2, fields).map(|_| ()), Err(FormatError::Fields), "{fields}");
    }
    assert!(one_block(2, r#""type":"mark","tag":"0193b5f0-0000-7000-8000-0000000000b1""#).is_ok());
}

/// P5-T15f : le fichier porte le numéro de l'image, écrit d'une seule façon, et sa description ; jamais au format 2.
#[test]
fn ac_p5_t15_image_in_the_file() {
    let good = r#""type":"image","text":{"fr":"Écran noir"},"image":"0193b5f0-0000-7000-8000-0000000000c1""#;
    let exchange = one_block(3, good).unwrap();
    let image = ArticleImageId::parse("0193b5f0-0000-7000-8000-0000000000c1").unwrap();
    let text = Texts::new(vec![(Locale::parse("fr").unwrap(), Description::parse("Écran noir").unwrap())]).unwrap();
    assert_eq!(exchange.draft().graph().flows()[0].blocks[1].kind, BlockKind::Image { image, text, next: Some(b(3)) });
    assert_eq!(read_graph(&write_graph(&exchange).unwrap(), &allowed(), &name()).unwrap(), exchange);
    for (fields, error) in [
        (r#""type":"image","text":{"fr":"Écran"}"#, FormatError::Fields),
        (r#""type":"image","image":"0193b5f0-0000-7000-8000-0000000000c1""#, FormatError::Fields),
        (r#""type":"image","text":{"fr":"Écran"},"image":"0193B5F0-0000-7000-8000-0000000000C1""#, FormatError::Image),
        (r#""type":"image","text":{"fr":"Écran"},"image":"https://example.org/a.png""#, FormatError::Image),
        (r#""type":"image","text":{"fr":"Écran"},"image":null"#, FormatError::Fields),
        (r#""type":"image","text":{"fr":"Écran"},"url":"https://example.org/a.png""#, FormatError::Fields),
        (r#""type":"message","text":{"fr":"A"},"image":"0193b5f0-0000-7000-8000-0000000000c1""#, FormatError::Fields),
    ] {
        assert_eq!(one_block(3, fields).map(|_| ()), Err(error), "{fields}");
    }
    assert_eq!(one_block(2, good).map(|_| ()), Err(FormatError::Fields));
}

/// P5-T15g : le fichier porte le numéro de l'original, écrit d'une seule façon, et aucun texte ; jamais au format 2.
#[test]
fn ac_p5_t15_article_in_the_file() {
    let good = r#""type":"article","article":"0193b5f0-0000-7000-8000-0000000000a1""#;
    let exchange = one_block(3, good).unwrap();
    let article = ArticleId::parse("0193b5f0-0000-7000-8000-0000000000a1").unwrap();
    assert_eq!(exchange.draft().graph().flows()[0].blocks[1].kind, BlockKind::Article { article, next: Some(b(3)) });
    assert_eq!(read_graph(&write_graph(&exchange).unwrap(), &allowed(), &name()).unwrap(), exchange);
    for (fields, error) in [
        (r#""type":"article""#, FormatError::Fields),
        (r#""type":"article","article":null"#, FormatError::Fields),
        (r#""type":"article","article":"0193B5F0-0000-7000-8000-0000000000A1""#, FormatError::Article),
        (r#""type":"article","article":"/fr/ecran/veille""#, FormatError::Article),
        (
            r#""type":"article","article":"0193b5f0-0000-7000-8000-0000000000a1","text":{"fr":"Titre"}"#,
            FormatError::Fields,
        ),
        (r#""type":"message","text":{"fr":"A"},"article":"0193b5f0-0000-7000-8000-0000000000a1""#, FormatError::Fields),
    ] {
        assert_eq!(one_block(3, fields).map(|_| ()), Err(error), "{fields}");
    }
    assert_eq!(one_block(2, good).map(|_| ()), Err(FormatError::Fields));
}

/// P5-T16b : un bloc Liste nomme sa liste par son numéro, et porte son remerciement ; rien d'autre.
#[test]
fn ac_p5_t16_list_in_the_file() {
    let good = r#""type":"list","text":{"fr":"Merci !"},"list":"0193b5f0-0000-7000-8000-0000000000d1""#;
    let last = |format: u32, fields: &str| {
        let file = format!(
            r#"{{"format":{format},"flows":[{{"id":1,"name":"A","kind":"default","blocks":[{{"id":1,"type":"start","next":2}},
            {{"id":2,{fields}}}]}}],"responses":[]}}"#
        );
        read_graph(file.as_bytes(), &allowed(), &name())
    };
    let exchange = last(3, good).unwrap();
    let list = BotListId::parse("0193b5f0-0000-7000-8000-0000000000d1").unwrap();
    let thanks = Texts::new(vec![(Locale::parse("fr").unwrap(), Message::parse("Merci !").unwrap())]).unwrap();
    assert_eq!(exchange.draft().graph().flows()[0].blocks[1].kind, BlockKind::List { list, thanks });
    assert_eq!(read_graph(&write_graph(&exchange).unwrap(), &allowed(), &name()).unwrap(), exchange);
    assert_eq!(last(2, good).map(|_| ()), Err(FormatError::Fields), "inconnu du format 2");
    assert_eq!(one_block(3, good).map(|_| ()), Err(FormatError::Fields), "un bloc Liste finit le chemin");
    for (fields, error) in [
        (r#""type":"list","text":{"fr":"Merci !"}"#, FormatError::Fields),
        (r#""type":"list","list":"0193b5f0-0000-7000-8000-0000000000d1""#, FormatError::Fields),
        (r#""type":"list","text":{"fr":"Merci !"},"list":null"#, FormatError::Fields),
        (r#""type":"list","text":{"fr":"Merci !"},"list":"0193B5F0-0000-7000-8000-0000000000D1""#, FormatError::List),
        (r#""type":"list","text":{"fr":"Merci !"},"list":"Idées""#, FormatError::List),
        (r#""type":"message","text":{"fr":"A"},"list":"0193b5f0-0000-7000-8000-0000000000d1""#, FormatError::Fields),
    ] {
        assert_eq!(last(3, fields).map(|_| ()), Err(error), "{fields}");
    }
}

/// Un lien sorti de la liste refuse le fichier et la version en ligne, comme celui d'une réponse ; les changements en attente
/// se relisent, pour le corriger.
#[test]
fn ac_p5_t15_link_block_follows_the_list_of_the_day() {
    let exchange =
        one_block(3, r#""type":"link","text":{"fr":"Voir"},"url":"https://aide.example.org/articles/a""#).unwrap();
    let (written, plan) = (write_graph(&exchange).unwrap(), write_graph_plan(exchange.draft().graph()).unwrap());
    let refused = Err(FormatError::Response(ResponseError::LinkNotAllowed));
    let other = AllowedLinks::parse(&["aide.example.org/autre"]).unwrap();
    assert_eq!(read_graph(&written, &other, &name()).map(|_| ()), refused);
    assert_eq!(read_graph_file(&written, &other).map(|_| ()), refused);
    assert!(read_graph_file(&written, &allowed()).is_ok() && read_graph_plan(&plan).is_ok());
}

const ANSWERS: [AnswerKind; 6] = [
    AnswerKind::ShortText,
    AnswerKind::LongText,
    AnswerKind::Number,
    AnswerKind::Date,
    AnswerKind::Email,
    AnswerKind::Identifier,
];

#[cfg(test)]
fn any_op() -> impl proptest::strategy::Strategy<Value = GraphOp> {
    use proptest::prelude::*;
    let id = || prop_oneof![1u32..6, 10u32..15, 20u32..23, 100u32..106];
    let text = || Texts::new(vec![(Locale::parse("fr").unwrap(), Message::parse("Suite ?").unwrap())]).unwrap();
    let label = || Texts::new(vec![(Locale::parse("ar").unwrap(), Label::parse("نعم").unwrap())]).unwrap();
    let kind = (0usize..13, proptest::option::of(id()), proptest::option::of(id()), any::<bool>()).prop_map(
        move |(k, x, y, swap)| {
            let button = |next: Option<u32>| Button { label: label(), next: next.map(b) };
            let (x, y) = if swap { (y, x) } else { (x, y) };
            match k {
                0 => BlockKind::Message { text: text(), next: x.map(b) },
                1 => BlockKind::Team,
                2 => BlockKind::Buttons { text: text(), buttons: vec![button(x), button(y)] },
                3 => BlockKind::Answer(ResponseId::parse("0193b5f0-0000-7000-8000-000000000001").unwrap()),
                4 => BlockKind::GoTo { flow: FlowId::new(3).unwrap(), exits: vec![x.map(b)] },
                5 => {
                    let set = match y {
                        None => Filing::Tag(TagId::parse("0193b5f0-0000-7000-8000-0000000000b1").unwrap()),
                        Some(1) => Filing::Product(CatalogueCode::parse("horloge").unwrap()),
                        Some(_) => Filing::Priority(if swap { Priority::High } else { Priority::Low }),
                    };
                    BlockKind::Mark { set, next: x.map(b) }
                }
                7 => BlockKind::Link {
                    text: label(),
                    to: LinkParts::parse("https://aide.example.org/articles/a").unwrap(),
                    next: x.map(b),
                },
                8 => {
                    let url = if swap { "https://youtu.be/dQw4w9_Wg-Q" } else { "https://youtu.be/dQw4w9_Wg-Q?t=90" };
                    BlockKind::Video { title: label(), video: YouTube::parse(url).unwrap(), next: x.map(b) }
                }
                6 => BlockKind::SubEnd { exit: 0 },
                9 => {
                    let image = format!("0193b5f0-0000-7000-8000-0000000000c{}", y.unwrap_or(0) % 10);
                    BlockKind::Image {
                        image: ArticleImageId::parse(&image).unwrap(),
                        text: Texts::new(vec![(Locale::parse("ar").unwrap(), Description::parse("شاشة").unwrap())])
                            .unwrap(),
                        next: x.map(b),
                    }
                }
                10 => {
                    let article = format!("0193b5f0-0000-7000-8000-0000000000a{}", y.unwrap_or(0) % 10);
                    BlockKind::Article { article: ArticleId::parse(&article).unwrap(), next: x.map(b) }
                }
                11 => {
                    let list = format!("0193b5f0-0000-7000-8000-0000000000d{}", y.unwrap_or(0) % 10);
                    BlockKind::List { list: BotListId::parse(&list).unwrap(), thanks: text() }
                }
                _ => BlockKind::Question {
                    name: AnswerName::parse(&format!("Réponse {x:?}")).unwrap(),
                    answer: ANSWERS[usize::try_from(y.unwrap_or(0)).unwrap() % ANSWERS.len()],
                    text: text(),
                    fallback: if swap { label() } else { Texts::new(vec![]).unwrap() },
                    received: x.map(b),
                    skipped: if swap { Skip::Never } else { Skip::To(y.map(b)) },
                },
            }
        },
    );
    prop_oneof![
        (prop_oneof![Just(1u32), Just(2), Just(3)], kind.clone())
            .prop_map(|(fl, kind)| GraphOp::NewBlock { flow: FlowId::new(fl).unwrap(), kind }),
        (id(), kind).prop_map(|(n, kind)| GraphOp::SetBlock { id: b(n), kind }),
        (id(), 0usize..3, proptest::option::of(id())).prop_map(|(n, e, t)| GraphOp::Link {
            from: b(n),
            exit: e,
            to: t.map(b)
        }),
        id().prop_map(|n| GraphOp::RemoveBlock { id: b(n) }),
    ]
}

proptest::proptest! {
    /// Pour tout graphe obtenu par des gestes depuis le fichier doré : écrit puis relu, même graphe ; réécrit, mêmes
    /// octets.
    #[test]
    fn prop_bot_graph_file_roundtrip(ops in proptest::collection::vec(any_op(), 0..30)) {
        let golden = read_graph(fixture(3).as_bytes(), &allowed(), &name()).unwrap();
        let mut draft = golden.draft().clone();
        for op in ops {
            if let Ok((next, _)) = draft.decide(op) {
                draft = next;
            }
        }
        let cites = draft.graph().flows().iter().flat_map(|f| &f.blocks).any(|x| matches!(x.kind, BlockKind::Answer(_)));
        let responses = if cites { golden.responses().to_vec() } else { vec![] };
        let exchange = GraphExchange::new(draft, responses).unwrap();
        let written = write_graph(&exchange).unwrap();
        let again = read_graph(&written, &allowed(), &name()).unwrap();
        proptest::prop_assert_eq!(again.draft().graph(), exchange.draft().graph());
        proptest::prop_assert_eq!(again.responses(), exchange.responses());
        proptest::prop_assert_eq!(write_graph(&again).unwrap(), written);
    }
}

#[test]
fn ac_p5_t3_graph_plan_stored_without_responses() {
    let exchange = read_graph(fixture(3).as_bytes(), &allowed(), &name()).unwrap();
    let plan = write_graph_plan(exchange.draft().graph()).unwrap();
    assert_eq!(&read_graph_plan(&plan).unwrap(), exchange.draft().graph());
    assert!(!String::from_utf8(plan).unwrap().contains("\"title\""));
    // Un fichier complet n'est pas un plan stocké, et le stockage ne lit pas le format 1.
    assert_eq!(read_graph_plan(fixture(3).as_bytes()), Err(FormatError::UncitedResponse));
    assert_eq!(read_graph_plan(fixture(1).as_bytes()), Err(FormatError::UnknownFormat));
    assert_eq!(read_graph_file(fixture(1).as_bytes(), &allowed()), Err(FormatError::UnknownFormat));
    assert_eq!(read_graph_file(fixture(3).as_bytes(), &allowed()).as_ref(), Ok(&exchange));
}

/// Retour arrière : une ancienne version se compare même si un lien est sorti de la liste du jour ; graphe et textes
/// rendus tels qu'écrits ; un fichier mal formé reste refusé.
#[test]
fn ac_p5_t3_rollback_compares_without_link_list() {
    let id = ResponseId::parse("0193b5f0-0000-7000-8000-000000000001").unwrap();
    let body = "Voir [l'article](https://aide.example.org/articles/connexion).";
    let text = ResponseText::parse(body, TextKind::Common, &allowed()).unwrap();
    let texts = vec![(Locale::parse("fr").unwrap(), text)];
    let answer = CitedResponse { id, title: ResponseTitle::parse("Titre").unwrap(), official: true, texts };
    let draft = GraphDraft::new(lone(vec![BlockKind::Answer(id)]), 0, 9, 2).unwrap();
    let exchange = GraphExchange::new(draft, vec![answer]).unwrap();
    let file = write_graph(&exchange).unwrap();
    let other = AllowedLinks::parse(&["autre.example.org/page"]).unwrap();
    assert!(read_graph_file(&file, &other).is_err());
    let (graph, responses, official) = read_graph_for_compare(&file).unwrap();
    assert_eq!(&graph, exchange.draft().graph());
    assert_eq!(official, [id]);
    assert_eq!(responses, [(id, vec![("fr".to_owned(), body.to_owned())])]);
    assert!(read_graph_for_compare(b"{\"format\": 3}").is_err());
}

/// Une version dont on n'enlève ou ne remplace qu'un élément : seuls les liens de ce qui reste sont relus avec la liste du jour.
#[test]
fn ac_p5_t6_only_what_stays_follows_the_link_list() {
    let id = |n: u32| ResponseId::parse(&format!("0193b5f0-0000-7000-8000-{n:012}")).unwrap();
    let answer = |n, host| {
        let list = AllowedLinks::parse(&[&format!("{host}/page")]).unwrap();
        let text = ResponseText::parse(&format!("Voir [là](https://{host}/page)."), TextKind::Common, &list).unwrap();
        let texts = vec![(Locale::parse("fr").unwrap(), text)];
        CitedResponse { id: id(n), title: ResponseTitle::parse("Titre").unwrap(), official: false, texts }
    };
    let (old, good) = (answer(1, "ancien.example.org"), answer(2, "aide.example.org"));
    let both = lone(vec![BlockKind::Answer(id(1)), BlockKind::Answer(id(2))]);
    let draft = GraphDraft::new(both.clone(), 0, 9, 2).unwrap();
    let file = write_graph(&GraphExchange::new(draft, vec![old, good.clone()]).unwrap()).unwrap();
    let today = AllowedLinks::parse(&["aide.example.org/page"]).unwrap();
    let refused = Err(FormatError::Response(ResponseError::LinkNotAllowed));

    assert_eq!(read_graph_draft(&file).unwrap().graph(), &both);
    assert_eq!(read_answers(&file, &both, &[], &today), refused);
    assert_eq!(read_answers(&file, &both, &[id(1)], &today).unwrap(), std::slice::from_ref(&good));
    assert_eq!(read_answers(&file, &lone(vec![BlockKind::Answer(id(2))]), &[], &today).unwrap(), [good]);
    // Une réponse citée que le fichier n'a pas ; un bloc Lien gardé.
    assert!(read_answers(&file, &lone(vec![BlockKind::Answer(id(3))]), &[], &today).is_err());
    let url = r#""type":"link","text":{"fr":"Voir"},"url":"https://aide.example.org/articles/a""#;
    let link = one_block(3, url).unwrap();
    assert_eq!(read_answers(&file, link.draft().graph(), &[], &today), refused);
    assert_eq!(read_answers(&file, link.draft().graph(), &[], &allowed()).unwrap(), []);
}

#[cfg(test)]
fn lone(extra: Vec<BlockKind>) -> Graph {
    let mut kinds = vec![BlockKind::Start { next: None }];
    kinds.extend(extra);
    let blocks = (1..).zip(kinds).map(|(n, kind)| Block { id: b(n), kind }).collect();
    Graph::new(vec![Flow { id: FlowId::new(1).unwrap(), name: name(), kind: FlowKind::Default, blocks }]).unwrap()
}

/// Une seule limite pour écrire et relire (relecture de sécurité du 17 déc. 2026, G1) : ce que la lecture refuserait
/// comme trop gros n'est jamais écrit.
#[test]
fn ac_p5_t3_write_refuses_what_read_refuses() {
    let body = "字".repeat(domain::limits::BOT_ANSWER_MAX_CHARS);
    let rid = |n: u32| ResponseId::parse(&format!("0193b5f0-0000-7000-8000-{n:012}")).unwrap();
    let exchange = |answers: u32| {
        let graph = lone((1..=answers).map(|n| BlockKind::Answer(rid(n))).collect());
        let responses = (1..=answers).map(|n| CitedResponse {
            id: rid(n),
            title: ResponseTitle::parse("Réponse").unwrap(),
            official: false,
            texts: (b'a'..=b'z')
                .map(|c| Locale::parse(&format!("q{}", c as char)).unwrap())
                .map(|l| (l, ResponseText::parse(&body, TextKind::Common, &allowed()).unwrap()))
                .collect(),
        });
        GraphExchange::new(GraphDraft::new(graph, 0, 200, 2).unwrap(), responses.collect()).unwrap()
    };
    let small = write_graph(&exchange(40)).unwrap();
    assert_eq!(write_graph(&read_graph_file(&small, &allowed()).unwrap()).unwrap(), small);
    // 60 réponses de 1 200 caractères en 26 langues : plus de 4 Mio.
    assert_eq!(write_graph(&exchange(60)), Err(FormatError::TooLarge));
}

/// Les écrans d'une langue prennent le texte de chaque réponse dans cette langue, et refusent une langue absente.
#[test]
fn ac_p5_t4_screens_use_the_cited_texts() {
    let fr = Locale::parse("fr").unwrap();
    let en = Locale::parse("en").unwrap();
    let ids = ["0193b5f0-0000-7000-8000-000000000001", "0193b5f0-0000-7000-8000-000000000002"];
    let [one, two] = ids.map(|id| ResponseId::parse(id).unwrap());
    let tap = |t: &str, next: u32| Button {
        label: Texts::new([fr, en].map(|l| (l, Label::parse(t).unwrap())).to_vec()).unwrap(),
        next: Some(BlockId::new(next).unwrap()),
    };
    let ask = Texts::new([fr, en].map(|l| (l, Message::parse("?").unwrap())).to_vec()).unwrap();
    let blocks = [
        BlockKind::Start { next: Some(BlockId::new(2).unwrap()) },
        BlockKind::Buttons { text: ask, buttons: vec![tap("A", 3), tap("B", 4)] },
        BlockKind::Answer(one),
        BlockKind::Answer(two),
    ];
    let blocks = (1..).zip(blocks).map(|(id, kind)| Block { id: BlockId::new(id).unwrap(), kind }).collect();
    let flow = FlowId::new(1).unwrap();
    let main = Flow { id: flow, name: Label::parse("P").unwrap(), kind: FlowKind::Default, blocks };
    let say = |t: &str| ResponseText::parse(t, TextKind::Common, &allowed()).unwrap();
    let cited =
        |id, texts| CitedResponse { id, title: ResponseTitle::parse("Titre interne").unwrap(), official: false, texts };
    let responses = vec![cited(two, vec![(fr, say("Deux"))]), cited(one, vec![(en, say("One")), (fr, say("Un"))])];
    let graph = Graph::new(vec![main]).unwrap();
    let exchange = GraphExchange::new(GraphDraft::new(graph, 0, 9, 2).unwrap(), responses).unwrap();
    let screens = exchange.screens(flow, &fr).unwrap();
    let said = format!("{:?}", screens.views());
    assert!(said.contains("Un") && said.contains("Deux"), "{said}");
    assert!(!said.contains("One") && !said.contains("Titre interne"), "{said}");
    let four = ScreensError::Unshowable(BlockId::new(4).unwrap());
    assert_eq!(exchange.screens(flow, &en), Err(four));
}

/// Le bot d'exemple, seul servi par le site d'essai : écriture canonique, prêt dans ses trois langues, et de quoi essayer
/// une question.
#[test]
fn ac_p5_t15_example_is_ready() {
    let bytes = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/bot-exemple.json")).unwrap();
    let example = read_graph_file(&bytes, &AllowedLinks::parse(&[]).unwrap()).unwrap();
    assert_eq!(String::from_utf8(write_graph(&example).unwrap()).unwrap(), String::from_utf8(bytes).unwrap());
    let lengths = |r: &CitedResponse| r.texts.iter().map(|(l, t)| (*l, domain::bot::length(&t.authored()))).collect();
    let used = |r: &CitedResponse| {
        let lengths = lengths(r);
        (r.id, if r.official { ResponseUse::Official { lengths } } else { ResponseUse::Usable { lengths } })
    };
    let locales: Vec<Locale> = ["fr", "ar", "en"].iter().map(|l| Locale::parse(l).unwrap()).collect();
    let state = Served {
        locales,
        responses: example.responses().iter().map(used).collect(),
        pages: vec![],
        tags: vec![],
        lists: vec![],
        products: vec![],
        links: AllowedLinks::default(),
        images: vec![],
        articles: vec![],
    };
    let graph = example.draft().graph();
    assert_eq!(check_graph(graph, &state), []);
    let asks = graph.flows()[0].blocks.iter().filter(|b| matches!(b.kind, BlockKind::Question { .. })).count();
    assert_eq!(asks, 4);
}
