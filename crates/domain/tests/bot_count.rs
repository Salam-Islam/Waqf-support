//! P5-T8a (F-BOT-10, BOT §11) : événements anonymes que la page du bot envoie, et ce qu'un bloc peut compter.

use domain::bot::count::{Batch, Event, Subjects};
use domain::bot::graph::{Block, BlockId, BlockKind, Button, Channel, Flow, FlowId, FlowKind, Graph};
use domain::bot::{Label, Message, Texts};
use domain::{BotListId, ResponseId, limits};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const MARK: &str = "00000000000000ff";

fn read(events: &[&str]) -> Option<Vec<(u32, Event)>> {
    let events: Vec<String> = events.iter().map(|e| (*e).to_owned()).collect();
    let batch = Batch::read(MARK, "fr", "site", &events)?;
    Some(batch.events().iter().map(|(block, event)| (block.get(), *event)).collect())
}

#[test]
fn ac_p5_t8_bad_event_ignored_others_kept() {
    let sent = [
        "3.solved",
        "3.shown",
        "3.shown",
        "3.clicked",
        "0.shown",
        "3",
        "3.shown.1",
        "03.shown",
        "+3.shown",
        "",
        "<b>.shown",
    ];
    assert_eq!(read(&sent), Some(vec![(3, Event::Shown), (3, Event::Solved)]), "liste fermée, une fois chacun");
    assert_eq!(read(&[]), Some(vec![]));
}

#[test]
fn ac_p5_t8_event_codes() {
    let codes = ["shown", "next", "solved", "team", "listed"];
    assert_eq!(Event::ALL.map(Event::code), codes);
    assert_eq!(codes.map(Event::parse), Event::ALL.map(Some));
    assert_eq!(Event::parse("Shown"), None);
}

#[test]
fn ac_p5_t8_batch_is_bounded() {
    let events: Vec<String> = (1..=limits::BOT_EVENTS_MAX + 1).map(|n| format!("{n}.shown")).collect();
    let read = |n: usize| Batch::read(MARK, "fr", "app", events.get(..n)?).map(|batch| batch.events().len());
    assert_eq!(read(limits::BOT_EVENTS_MAX), Some(limits::BOT_EVENTS_MAX));
    assert_eq!(read(limits::BOT_EVENTS_MAX + 1), None);
}

#[test]
fn ac_p5_t8_batch_says_where_it_comes_from() {
    let read = |version, lang, channel| Batch::read(version, lang, channel, &[]);
    let batch = read(MARK, "ar", "app");
    let said = batch.as_ref().map(|b| (b.version().as_bytes().to_vec(), b.locale().as_str().to_owned(), b.channel()));
    assert_eq!(said, Some((vec![0, 0, 0, 0, 0, 0, 0, 0xff], "ar".to_owned(), Channel::App)));
    for (version, lang, channel) in [
        ("ff", "fr", "site"),
        ("+0000000000000ff", "fr", "site"),
        ("00000000000000FF", "fr", "site"),
        (MARK, "<fr>", "site"),
        (MARK, "fr", "mail"),
    ] {
        assert_eq!(read(version, lang, channel), None, "{version} {lang} {channel}");
    }
}

/// Un événement que l'écran de ce bloc ne peut pas produire ne se compte pas.
#[test]
fn ac_p5_t8_event_must_fit_its_block() -> R {
    let fr = domain::Locale::parse("fr")?;
    let to = |n| BlockId::new(n).map(Some);
    let say = |text| R::Ok(Texts::new(vec![(fr, Message::parse(text)?)])?);
    let button = |next| R::Ok(Button { label: Texts::new(vec![(fr, Label::parse("A")?)])?, next: to(next)? });
    let kinds = vec![
        BlockKind::Start { next: to(2)? },
        BlockKind::Message { text: say("Bonjour")?, next: to(3)? },
        BlockKind::Buttons { text: say("Quoi ?")?, buttons: vec![button(4)?, button(5)?, button(6)?] },
        BlockKind::Answer(ResponseId::parse("0193b5f0-0000-7000-8000-0000000000b1")?),
        BlockKind::List { list: BotListId::parse("0193b5f0-0000-7000-8000-0000000000d1")?, thanks: say("Merci")? },
        BlockKind::Team,
    ];
    let blocks = (1..).zip(kinds).map(|(n, kind)| Ok(Block { id: BlockId::new(n)?, kind })).collect::<R<_>>()?;
    let flow = Flow { id: FlowId::new(1)?, name: Label::parse("Accueil")?, kind: FlowKind::Default, blocks };
    let graph = Graph::new(vec![flow])?;
    let subjects = Subjects::of(&graph);
    let all = |block| -> Vec<&str> {
        let Ok(block) = BlockId::new(block) else { return Vec::new() };
        Event::ALL.into_iter().filter(|event| subjects.counts(block, *event)).map(Event::code).collect()
    };
    assert_eq!(all(1), Vec::<&str>::new(), "Début : aucun écran");
    assert_eq!(all(2), Vec::<&str>::new(), "Message : traversé");
    assert_eq!(all(3), ["shown", "next", "team"]);
    assert_eq!(all(4), ["shown", "next", "solved", "team"]);
    assert_eq!(all(5), ["shown", "next", "team", "listed"]);
    assert_eq!(all(6), ["shown", "next", "team"]);
    assert_eq!(all(7), Vec::<&str>::new(), "bloc inconnu");
    Ok(())
}
