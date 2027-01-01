//! P6-T3c : résumé d'un échange par l'IA. Modèle scripté, données inventées.

use ai::budget::{DailyBudget, Ledger, Usage};
use ai::llm::ChatReply;
use ai::personal::Known;
use ai::profile::Profile;
use ai::recap::{Recap, recap};
use ai::scripted::ScriptedLlm;
use ai::translate::{NoText, Unfaithful};
use domain::ai_run::{Turn, Voice};
use domain::{Locale, Timestamp, limits};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Le résumé en français si le modèle répond `reply`, et ce qu'il a lu.
async fn tried(turns: &[(Voice, &str)], older: bool, reply: &str) -> R<(Result<Recap, NoText>, String)> {
    let model = ScriptedLlm::new(vec![Ok(ChatReply { text: reply.to_owned(), input_tokens: 10, output_tokens: 5 })]);
    let now = Timestamp::from_unix_micros(1_796_121_600_000_000)?;
    let budget = DailyBudget { calls: 9, input_tokens: 1_000_000, output_tokens: 1_000_000 };
    let ledger = Ledger::new(budget, now, Usage::default());
    let turns: Vec<_> =
        turns.iter().map(|(voice, text)| Turn { voice: *voice, text: (*text).to_owned(), cut: false }).collect();
    let known = [Known::Name("Nadia")];
    let exchange = (turns.as_slice(), older, Locale::parse("fr")?);
    let done = recap(&model, &ledger, now, &Profile::local(), exchange, &known).await;
    let read = model.requests().iter().map(|r| format!("{r:?}\n{}", r.data())).collect();
    Ok((done, read))
}

const EXCHANGE: [(Voice, &str); 3] = [
    (Voice::Contact, "Bonjour, ici Nadia, nadia@example.net : écran noir depuis 18h30."),
    (Voice::Team, "Débranchez-le 5 minutes."),
    (Voice::Contact, "Toujours noir."),
];

/// Masqué avant l'appel, noms rendus à l'agent ; qui parle est dit au modèle.
#[tokio::test]
async fn ac_p6_t3_summary_masks_then_restores() -> R {
    let (done, read) =
        tried(&EXCHANGE, false, "- [PERSONNE_1] a un écran noir depuis 18:30.\n- Débranché 5 minutes, sans effet.")
            .await?;
    assert!(!read.contains("Nadia") && !read.contains("nadia@"), "{read}");
    assert!(read.contains("Contact :\n") && read.contains("Équipe :\n  Débranchez-le"));
    let done = done?;
    assert_eq!(done.body, "- Nadia a un écran noir depuis 18:30.\n- Débranché 5 minutes, sans effet.");
    assert_eq!((done.cut, done.numbers_differ), (false, false));
    Ok(())
}

/// Un nombre que l'échange n'a pas est signalé ; un nombre laissé de côté est normal dans un résumé.
#[tokio::test]
async fn ac_p6_t3_summary_flags_an_invented_number() -> R {
    let (done, _) = tried(&EXCHANGE, true, "- L'écran est noir depuis 19h30.").await?;
    let done = done?;
    assert_eq!((done.cut, done.numbers_differ), (true, true), "et le début n'a pas été lu");
    let (done, _) = tried(&EXCHANGE, false, "- L'écran est toujours noir.").await?;
    assert!(!done?.numbers_differ);
    Ok(())
}

/// Ni vide, ni trop long, ni repère ou adresse inventés, ni autre langue.
#[tokio::test]
async fn ac_p6_t3_unfit_summary_is_refused() -> R {
    let long = "L'écran est noir. ".repeat(limits::AI_RECAP_MAX_CHARS / 10);
    for (reply, why) in [
        (" ", Unfaithful::Length),
        (long.as_str(), Unfaithful::Length),
        ("- [PERSONNE_2] a un écran noir.", Unfaithful::Tag),
        ("- Écrire à aide@example.com pour l'écran.", Unfaithful::Address),
        ("- الشاشة سوداء منذ أمس ولم يتغير شيء.", Unfaithful::Language),
    ] {
        assert_eq!(tried(&EXCHANGE, false, reply).await?.0.err(), Some(NoText::Refused(why)), "{why}");
    }
    // La taille exacte passe, un caractère de plus non.
    let mut full: String = "L'écran est noir. ".chars().cycle().take(limits::AI_RECAP_MAX_CHARS - 1).collect();
    full.push('.');
    assert_eq!(tried(&EXCHANGE, false, &full).await?.0?.body, full);
    full.push('.');
    assert_eq!(tried(&EXCHANGE, false, &full).await?.0.err(), Some(NoText::Refused(Unfaithful::Length)));
    Ok(())
}

/// Un échange énorme : la fin est lue, et l'agent sait que le début ne l'est pas.
#[tokio::test]
async fn ac_p6_t3_long_exchange_keeps_its_end() -> R {
    let (old, recent) = ("vieux message ".repeat(140), "autre message ".repeat(140));
    let mut turns = vec![(Voice::Contact, old.as_str())];
    turns.extend([(Voice::Contact, recent.as_str()); 4]);
    turns.push((Voice::Contact, "La fin compte."));
    let (done, read) = tried(&turns, false, "- La fin de l'échange compte.").await?;
    assert!(read.contains("La fin compte.") && !read.contains("vieux message"));
    assert!(done?.cut);
    Ok(())
}
