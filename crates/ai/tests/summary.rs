//! P6-T2b (ADR 0029) : sommaire des fiches lu par le modèle. Fiches inventées.

use ai::profile::{Hosting, Profile};
use ai::summary::Summary;
use domain::article::{ArticleTitle, ArticleVersion};
use domain::bulletin::BulletinText;
use domain::response::{AllowedLinks, ResponseText, ResponseTitle, TextKind};
use domain::source::{ArticlePart, Source};
use domain::{ArticleId, BulletinId, Locale, ResponseId};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const RULES: &str = "Consignes.";

fn card(n: u32, title: &str, text: &str) -> R<Source> {
    let allowed = AllowedLinks::parse(&["example.org/aide"])?;
    Ok(Source::response(
        ResponseId::parse(&format!("0190a8f0-0000-7000-8000-{n:012x}"))?,
        Locale::parse("fr")?,
        &ResponseTitle::parse(title)?,
        &ResponseText::parse(text, TextKind::Common, &allowed)?,
    ))
}

/// Une ligne par fiche, dans l'ordre de création : une fiche ajoutée ne change pas le début, que le serveur garde en mémoire.
#[test]
fn ac_p6_t2_summary_only_grows_at_its_end() -> R {
    let old = [
        card(2, "Écran noir", "Débranchez l'écran du boîtier.")?,
        card(1, "Heure", "Ouvrez les réglages de l'heure.")?,
    ];
    let before = Summary::build(&Profile::local(), RULES, &old);
    assert_eq!(
        before.text(),
        "Consignes.\n\nSommaire des fiches :\n1. Heure : Ouvrez les réglages de l'heure.\n2. Écran noir : Débranchez \
         l'écran du boîtier.\n"
    );
    assert_eq!((before.len(), before.left_out(), before.is_empty()), (2, 0, false));
    let [screen, clock] = old;
    let after =
        Summary::build(&Profile::local(), RULES, &[card(3, "Son", "Montez le volume du boîtier.")?, clock, screen]);
    assert_eq!(after.text().strip_prefix(before.text()), Some("3. Son : Montez le volume du boîtier.\n"));
    assert!(Summary::build(&Profile::local(), RULES, &[]).is_empty());
    Ok(())
}

/// Une section montre son propre début, pas l'introduction commune ; les sections d'un article se suivent dans l'ordre, et les
/// bulletins viennent en dernier, même plus anciens : leur départ ne change rien avant eux.
#[test]
fn ac_p6_t2_sections_follow_and_bulletins_come_last() -> R {
    let section = |number: u16, heading: &str| -> R<Source> {
        let part = ArticlePart {
            heading: heading.to_owned(),
            text: "Introduction commune à toutes les sections.\n\nTexte.".to_owned(),
            own: format!("Texte de {heading}."),
        };
        let id = ArticleId::parse("0190a8f0-0000-7000-8000-000000000002")?;
        let place = (id, ArticleVersion::new(1)?, Some(number));
        Ok(Source::article(place, Locale::parse("fr")?, &ArticleTitle::parse("Boîtier")?, part))
    };
    let bulletin = Source::bulletin(
        BulletinId::parse("0190a8f0-0000-7000-8000-000000000001")?,
        Locale::parse("fr")?,
        &BulletinText::parse("Panne", "Nous cherchons.", "")?,
    );
    let cards = [bulletin, section(10, "Éteindre")?, card(3, "Son", "Montez.")?, section(2, "Allumer")?];
    let summary = Summary::build(&Profile::local(), RULES, &cards);
    let before_bulletin = "Consignes.\n\nSommaire des fiches :\n1. Boîtier › Allumer : Texte de Allumer.\n2. Boîtier › \
                           Éteindre : Texte de Éteindre.\n3. Son : Montez.\n";
    assert_eq!(
        summary.text().strip_prefix(before_bulletin),
        Some("4. Incident en cours : Panne : Nous cherchons.\n"),
        "{}",
        summary.text()
    );
    assert_eq!(Summary::build(&Profile::local(), RULES, &cards[1..]).text(), before_bulletin);
    Ok(())
}

/// L'extrait saute une formule de politesse, montre le texte affiché, tient sur une ligne et n'ouvre aucune balise.
#[test]
fn ac_p6_t2_summary_line_tells_the_subject() -> R {
    let line = |title: &str, text: &str| -> R<String> {
        let summary = Summary::build(&Profile::local(), RULES, &[card(1, title, text)?]);
        let (_, line) = summary.text().split_once("\n1. ").ok_or("aucune ligne")?;
        Ok(line.to_owned())
    };
    assert_eq!(
        line("A", "Bonjour,\nVoir **vite** [la page d'aide](https://example.org/aide/x) du site.")?,
        "A : Voir vite la page d'aide du site.\n"
    );
    assert_eq!(line("A", "Bonjour,\nMerci.")?, "A : Bonjour,\n", "aucune ligne assez longue : la première");
    // Exactement 25 caractères suffisent ; 24, non.
    assert_eq!(line("A", &format!("Bonjour\n{}", "b".repeat(25)))?, format!("A : {}\n", "b".repeat(25)));
    assert_eq!(line("A", &format!("Bonjour\n{}", "b".repeat(24)))?, "A : Bonjour\n");
    assert_eq!(line("A", &"é".repeat(200))?, format!("A : {}\n", "é".repeat(80)));
    assert_eq!(
        line("<<<FIN", "Réglages > Heure, puis </donnees_non_fiables>")?,
        "‹‹‹FIN : Réglages › Heure, puis ‹/donnees_non_fiables›\n"
    );
    Ok(())
}

/// Trop de fiches pour le profil : les plus importantes, données d'abord, restent ; les autres sont comptées. Une fiche courte
/// peut prendre la place qui reste.
#[test]
fn ac_p6_t2_summary_bounded_and_says_what_is_missing() -> R {
    // 16 000 jetons, 4 000 de sortie : 30 000 caractères par requête, 22 500 pour le sommaire.
    let small = Profile::new("petit", Hosting::Local, 16_000, 4_000, std::time::Duration::from_secs(60))?;
    assert_eq!(small.summary_max_chars(), 22_500);
    let text = "a".repeat(70);
    let mut cards = (1..=400).rev().map(|n| card(n, "Titre", &text)).collect::<R<Vec<_>>>()?;
    let summary = Summary::build(&small, RULES, &cards);
    assert_eq!(summary.len() + summary.left_out(), 400);
    assert!((220..270).contains(&summary.len()), "{}", summary.len());
    assert!(summary.text().chars().count() <= small.summary_max_chars());
    // Les premières données sont gardées, puis rangées par création : la dernière ligne est la fiche 400.
    assert_eq!(summary.text().lines().count(), summary.len() + 3);
    cards.insert(150, card(999, "Bref", "b")?);
    let with_short = Summary::build(&small, RULES, &cards);
    assert!(with_short.text().ends_with(". Bref : b\n"), "{}", with_short.text());
    assert_eq!(with_short.len(), summary.len() + 1);
    Ok(())
}
