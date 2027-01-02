//! P6-T3 : traduction d'un texte pour un agent, avec un faux modèle. Textes inventés, domaines `example.*`.

use ai::budget::{DailyBudget, Ledger, Usage};
use ai::llm::{ChatReply, LlmError};
use ai::personal::Known;
use ai::profile::Profile;
use ai::scripted::ScriptedLlm;
use ai::translate::{Extent, NoText, Translated, Unfaithful, translate, worst};
use domain::{Locale, Timestamp, limits};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ARABIC: &str = "السلام عليكم، اسمي ياسين، الشاشة سوداء منذ الساعة 18:30، راسلوني على yacine@example.net";

/// La traduction de `text` vers le français si le modèle répond `reply`, et ce qu'il a lu.
async fn tried(text: &str, reply: &str) -> R<(Result<Translated, NoText>, String)> {
    asked(Extent::Start, text, reply).await
}

async fn asked(extent: Extent, text: &str, reply: &str) -> R<(Result<Translated, NoText>, String)> {
    let model = ScriptedLlm::new(vec![Ok(ChatReply { text: reply.to_owned(), input_tokens: 10, output_tokens: 5 })]);
    let now = Timestamp::from_unix_micros(1_796_121_600_000_000)?;
    let budget = DailyBudget { calls: 9, input_tokens: 1_000_000, output_tokens: 1_000_000 };
    let ledger = Ledger::new(budget, now, Usage::default());
    let known = [Known::Name("ياسين")];
    let done = translate(&model, &ledger, now, &Profile::local(), (extent, text, Locale::parse("fr")?), &known).await;
    let read = model.requests().iter().map(|r| format!("{r:?}\n{}", r.data())).collect();
    Ok((done, read))
}

/// Un texte de `chars` caractères tout juste, fait de `piece`.
fn written(piece: &str, chars: usize) -> String {
    piece.chars().cycle().take(chars - 1).chain(['!']).collect()
}

/// Une traduction garde la longueur admise tout juste ; un caractère de plus, et elle est refusée.
#[tokio::test]
async fn ac_p6_t3_longest_translation_is_exact() -> R {
    let source = written("الشاشة سوداء يا إخوتي ", 50);
    let longest = 50 * limits::AI_TRANSLATION_GROWTH + limits::AI_TRANSLATION_SPARE_CHARS;
    assert!(tried(&source, &written("L'écran est noir. ", longest)).await?.0.is_ok());
    let over = tried(&source, &written("L'écran est noir. ", longest + 1)).await?.0.err();
    assert_eq!(over, Some(Unfaithful::Length.into()));
    Ok(())
}

/// Le modèle ne lit ni nom ni adresse ; l'agent les retrouve dans la traduction.
#[tokio::test]
async fn ac_p6_t3_translation_masks_then_restores() -> R {
    let reply = "Salam alaykoum, je m'appelle [PERSONNE_1], l'écran est noir depuis 18:30, écrivez-moi à [EMAIL_1].";
    let (done, read) = tried(ARABIC, reply).await?;
    let done = done?;
    assert_eq!(
        done.body,
        "Salam alaykoum, je m'appelle ياسين, l'écran est noir depuis 18:30, écrivez-moi à yacine@example.net."
    );
    assert_eq!((done.cut, done.numbers_differ), (false, false));
    assert!(read.contains("الشاشة سوداء"), "{read}");
    assert!(!read.contains("ياسين") && !read.contains("yacine"), "{read}");
    Ok(())
}

/// Une heure changée se voit ; écrite en chiffres arabes, c'est la même.
#[tokio::test]
async fn ac_p6_t3_changed_number_is_flagged() -> R {
    for (text, reply, differ) in [
        ("الشاشة سوداء منذ الساعة ١٨:٣٠ يا إخوتي", "L'écran est noir depuis 18:30, mes frères.", false),
        ("الشاشة سوداء منذ الساعة ١٨:٣٠ يا إخوتي", "L'écran est noir depuis 19:30, mes frères.", true),
        ("الشاشة سوداء منذ الساعة ١٨:٣٠ يا إخوتي", "L'écran est noir depuis hier soir, mes frères.", true),
        ("الشاشة سوداء من ١٨:٣٠ إلى ١٩:٤٥ يا إخوتي", "L'écran est noir de 18h30 à 19.45, mes frères.", false),
        ("الشاشة سوداء من ١٨:٣٠ إلى ١٩:٤٥ يا إخوتي", "L'écran est noir de 18:45 à 19:30, mes frères.", true),
        ("الشاشة سوداء منذ الساعة 18:00 يا إخوتي", "L'écran est noir depuis 18h, mes frères.", false),
        ("هاتفي 0612345678 والشاشة سوداء يا إخوتي", "Mon téléphone est [TEL_1], l'écran est noir, [TEL_1].", true),
        ("الشاشة سوداء منذ أمس يا إخوتي", "L'écran est noir depuis 2 jours, mes frères.", true),
        // Deux nombres qu'une espace ou deux signes séparent ne font pas une heure.
        ("الشاشة 12 34 سوداء يا إخوتي", "L'écran 12:34 est noir, mes frères.", true),
        ("الشاشة 12..34 سوداء يا إخوتي", "L'écran 12:34 est noir, mes frères.", true),
    ] {
        assert_eq!(tried(text, reply).await?.0?.numbers_differ, differ, "{reply}");
    }
    Ok(())
}

/// Ce qui n'est pas la traduction demandée ne se montre pas.
#[tokio::test]
async fn ac_p6_t3_unfaithful_text_is_refused() -> R {
    let known = "je m'appelle [PERSONNE_1], l'écran est noir, écrivez-moi à [EMAIL_1]";
    let long = "l'écran est noir ".repeat(40);
    for (reply, why) in [
        ("  ".to_owned(), Unfaithful::Length),
        (format!("{known} {long}"), Unfaithful::Length),
        ("je m'appelle [PERSONNE_1], l'écran est noir".to_owned(), Unfaithful::Tag),
        (format!("{known} ou à [EMAIL_2]"), Unfaithful::Tag),
        (format!("{known} https://example.org"), Unfaithful::Address),
        (format!("{known} (WWW.example.org)"), Unfaithful::Address),
        (format!("{known} aide-exemple.org."), Unfaithful::Address),
        (format!("{known} contact@example.org"), Unfaithful::Address),
        ("меня зовут [PERSONNE_1], экран чёрный, напишите мне на [EMAIL_1]".to_owned(), Unfaithful::Language),
        (
            "my name is [PERSONNE_1], the screen has been black since yesterday, please write to me at [EMAIL_1]"
                .to_owned(),
            Unfaithful::Language,
        ),
    ] {
        let (done, _) = tried(ARABIC, &reply).await?;
        assert_eq!(done.err(), Some(NoText::Refused(why)), "{reply}");
    }
    Ok(())
}

/// Un modèle qui recopie au lieu de traduire ne passe pas pour une traduction, même dans une langue que nous ne reconnaissons pas.
#[tokio::test]
async fn ac_p6_t3_copied_text_is_no_translation() -> R {
    for text in [
        "السلام علیکم، میری اسکرین کل سے کالی ہے، کیا کروں؟",
        "Экран чёрный со вчерашнего дня, что мне делать?",
        "Zdravo, kako si danas",
    ] {
        assert_eq!(tried(text, text).await?.0.err(), Some(NoText::Refused(Unfaithful::Language)), "{text}");
    }
    Ok(())
}

/// Un texte plus long que ce que la traduction peut rendre est coupé, et le dit ; un texte vide ne coûte rien.
#[tokio::test]
async fn ac_p6_t3_long_text_is_cut_and_says_so() -> R {
    let long = "الشاشة سوداء منذ أمس. ".repeat(400);
    let (done, read) = tried(&long, &"L'écran est noir depuis hier. ".repeat(100)).await?;
    assert!(done?.cut);
    assert!(read.len() < long.len());
    let (done, read) = tried("   ", "rien").await?;
    assert!(matches!(done, Err(NoText::Context(_))), "texte vide");
    assert_eq!(read, "");
    Ok(())
}

/// Un message de plusieurs paragraphes passe en entier : une question de brouillon s'arrête bien avant.
#[tokio::test]
async fn ac_p6_t3_ordinary_text_is_whole() -> R {
    let text = "الشاشة سوداء منذ أمس. ".repeat(60);
    let (done, _) = tried(&text, &"L'écran est noir depuis hier. ".repeat(60)).await?;
    assert!(!done?.cut);
    Ok(())
}

/// Au pire un appel, dans les bornes du profil ; une panne du modèle se dit.
#[tokio::test]
async fn ac_p6_t3_one_call_at_worst() -> R {
    let profile = Profile::local();
    let bound = worst(&profile);
    assert_eq!(bound.calls, 1);
    assert_eq!((bound.input_tokens, bound.output_tokens), (profile.context_tokens(), profile.output_tokens()));
    let model = ScriptedLlm::new(vec![Err(LlmError::Timeout)]);
    let now = Timestamp::from_unix_micros(1_796_121_600_000_000)?;
    let budget = DailyBudget { calls: 9, input_tokens: 1_000_000, output_tokens: 1_000_000 };
    let ledger = Ledger::new(budget, now, Usage::default());
    let failed = translate(&model, &ledger, now, &profile, (Extent::Start, ARABIC, Locale::parse("fr")?), &[]).await;
    assert_eq!(failed.err(), Some(NoText::Model(LlmError::Timeout)));
    assert_eq!(model.requests().len(), 1);
    Ok(())
}

/// La réponse d'un agent se traduit en entier ou pas du tout : la fin d'une consigne ne se perd pas en route.
#[tokio::test]
async fn ac_p6_t3_reply_is_whole_or_nothing() -> R {
    let short = "الشاشة سوداء منذ أمس. ".repeat(20);
    let french = "L'écran est noir depuis hier. ".repeat(20);
    assert!(asked(Extent::Whole, &short, &french).await?.0.is_ok());
    let long = "الشاشة سوداء منذ أمس. ".repeat(400);
    let (done, read) = asked(Extent::Whole, &long, &french).await?;
    assert_eq!(done.err(), Some(NoText::TooLong));
    assert_eq!(read, "", "aucun appel");
    Ok(())
}

/// Rien de visible n'y manque : ligne, lien nommé, grande partie du texte. L'agent ne lit pas cette langue.
#[tokio::test]
async fn ac_p6_t3_reply_with_a_missing_part_is_refused() -> R {
    let steps = "- أغلق الشاشة\n- افتح الشاشة";
    assert!(asked(Extent::Whole, steps, "- Éteignez l'écran\n- Rallumez l'écran").await?.0.is_ok());
    let link = "اقرأ [دليل الشاشة](https://exemple.org/guide) أولا";
    let (done, read) = asked(Extent::Whole, link, "Lisez d'abord [le guide de l'écran]([URL_1])").await?;
    assert_eq!(done?.body, "Lisez d'abord [le guide de l'écran](https://exemple.org/guide)");
    assert!(read.contains("[دليل الشاشة]([URL_1])"), "le libellé se traduit : {read}");
    let long = "الشاشة سوداء منذ أمس. ".repeat(20);
    for (text, reply) in [
        (steps, "Éteignez l'écran puis rallumez-le"),
        (link, "Lisez d'abord le guide de l'écran [URL_1]"),
        (long.as_str(), "L'écran est noir depuis hier."),
    ] {
        assert_eq!(asked(Extent::Whole, text, reply).await?.0.err(), Some(NoText::Refused(Unfaithful::Shape)));
        assert!(tried(text, reply).await?.0.is_ok(), "un message reçu garde son original à côté");
    }
    Ok(())
}

/// Une réponse très raccourcie est refusée au-delà de `AI_TRANSLATION_SPARE_CHARS` caractères, pas à cette taille.
#[tokio::test]
async fn ac_p6_t3_shortest_reply_is_exact() -> R {
    let source = |chars| written("الشاشة سوداء يا إخوتي ", chars);
    assert!(asked(Extent::Whole, &source(limits::AI_TRANSLATION_SPARE_CHARS), "Écran noir.").await?.0.is_ok());
    // Un sixième tout juste.
    let sixth = "L'écran est noir.";
    let from = sixth.chars().count() * limits::AI_TRANSLATION_SHRINK;
    assert!(from > limits::AI_TRANSLATION_SPARE_CHARS && asked(Extent::Whole, &source(from), sixth).await?.0.is_ok());
    let refused = asked(Extent::Whole, &source(limits::AI_TRANSLATION_SPARE_CHARS + 1), "Écran noir.").await?.0.err();
    assert_eq!(refused, Some(NoText::Refused(Unfaithful::Shape)));
    Ok(())
}

/// Un mot pris pour un secret revient tel que l'agent l'a écrit : `[SECRET_1]` ne part jamais. Celui d'un message reçu reste masqué.
#[tokio::test]
async fn ac_p6_t3_reply_never_leaves_a_secret_tag() -> R {
    let text = "Mot de passe : azerty42 puis validez";
    let (done, read) = asked(Extent::Whole, text, "Le code est [SECRET_1] et il faut valider").await?;
    assert!(!read.contains("azerty42"), "{read}");
    assert_eq!(done?.body, "Le code est azerty42 et il faut valider");
    let (done, _) = tried(text, "Le code est [SECRET_1] et il faut valider").await?;
    assert_eq!(done?.body, "Le code est [SECRET_1] et il faut valider");
    Ok(())
}

/// P6-T13 : un vrai petit modèle recopiait un texte à traduire vers « tr » ; la langue se nomme. Sans nom connu, son code.
#[tokio::test]
async fn ac_p6_t13_translation_names_the_language() -> R {
    for (lang, named) in [
        ("ar", "arabe (ar)."),
        ("bn", "bengali (bn)."),
        ("bs", "bosnien (bs)."),
        ("de", "allemand (de)."),
        ("en", "anglais (en)."),
        ("es", "espagnol (es)."),
        ("fa", "persan (fa)."),
        ("id", "indonésien (id)."),
        ("it", "italien (it)."),
        ("nl", "néerlandais (nl)."),
        ("pt", "portugais (pt)."),
        ("ru", "russe (ru)."),
        ("sq", "albanais (sq)."),
        ("tr", "turc (tr)."),
        ("ur", "ourdou (ur)."),
        ("so", ": so."),
    ] {
        let model = ScriptedLlm::new(vec![Err(LlmError::Timeout)]);
        let now = Timestamp::from_unix_micros(1_796_121_600_000_000)?;
        let ledger =
            Ledger::new(DailyBudget { calls: 9, input_tokens: 100_000, output_tokens: 9_000 }, now, Usage::default());
        let wanted = (Extent::Whole, "Bonjour, merci.", Locale::parse(lang)?);
        assert!(translate(&model, &ledger, now, &Profile::local(), wanted, &[]).await.is_err());
        assert!(model.requests().iter().all(|sent| sent.text().contains(named)), "{lang}");
        assert_eq!(model.requests().len(), 1);
    }
    Ok(())
}
