//! Audit du 22 déc. 2026 (E10, T5) : le texte d'un email en HTML seul, tiré du HTML nettoyé. Données inventées.

use domain::limits;
use domain::quote::{NewText, new_text};
use mail::html::{Sanitized, sanitize};
use mail::html_text::{text, text_of_refused};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn read(html: &str) -> Result<String, Box<dyn std::error::Error>> {
    match sanitize(html) {
        Sanitized::Clean { html, .. } => Ok(text(&html)),
        Sanitized::TooLarge => Err("HTML refusé".into()),
    }
}

/// Un bloc par ligne, entités lues, rien d'un script ni d'un style ; un `<` écrit dans le texte n'est pas une balise.
#[test]
fn ac_p1_t6_html_text_reads_blocks_and_entities() -> TestResult {
    let html = "<style>a{}</style><h1>Salam</h1><p>Fajr &lt;blockquote&gt; &amp; Isha<br>à 6 h</p><script>x</script><p>مسجد</p>";
    assert_eq!(read(html)?, "Salam\nFajr <blockquote> & Isha\nà 6 h\nمسجد");
    assert_eq!(read("<img src='https://t.example/p.gif'><p> </p>")?, "");
    Ok(())
}

/// Le message cité porte `> `, imbriqué ou non, une seule fois ; ce qui le suit redevient du texte de la personne.
#[test]
fn ac_p1_t6_html_text_marks_quotes() -> TestResult {
    let html = "<p>Avant</p><blockquote style=\"margin:0\"><p>un</p><p>deux</p><blockquote>trois</blockquote>quatre</blockquote>\
                <p>Après</p>";
    let got = read(html)?;
    assert_eq!(got, "Avant\n> un\n> deux\n> trois\n> quatre\nAprès");
    assert_eq!(new_text(&got), NewText::Whole, "une réponse sous la citation garde tout");
    let top = read("<p>Merci</p><blockquote>Bonjour</blockquote>")?;
    assert_eq!(new_text(&top), NewText::Trimmed("Merci".to_owned()));
    // Tout est cité : le message n'est jamais vide.
    assert_eq!(new_text(&read("<blockquote>Bonjour</blockquote>")?), NewText::Whole);
    // Une citation jamais fermée par l'expéditeur l'est par le nettoyage.
    assert_eq!(read("<p>Merci</p><blockquote>un<p>deux")?, "Merci\n> un\n> deux");
    Ok(())
}

/// Borné comme une partie texte, et rapide sur des citations imbriquées ou en suite, jusqu'aux bornes du nettoyage.
#[test]
fn ac_p1_t6_html_text_is_bounded_and_fast() -> TestResult {
    let long = format!("<p>{}</p>", "é".repeat(limits::PARSED_MAX_BODY_CHARS + 10));
    if let Sanitized::Clean { html, .. } = sanitize(&long) {
        assert_eq!(text(&html).chars().count(), limits::PARSED_MAX_BODY_CHARS);
    }
    let many = "<blockquote>a</blockquote>".repeat(limits::EMAIL_HTML_MAX_TAGS / 2 - 1);
    let Sanitized::Clean { html, .. } = sanitize(&many) else { return Err("refusé".into()) };
    let start = std::time::Instant::now();
    assert_eq!(text(&html).lines().count(), limits::EMAIL_HTML_MAX_TAGS / 2 - 1);
    assert!(start.elapsed() < std::time::Duration::from_secs(1), "{:?}", start.elapsed());
    Ok(())
}

/// Un HTML que le nettoyage refuse donne quand même son texte : sans balise, sans script ni style, borné.
#[test]
fn ac_p1_t6_html_text_of_refused_html() {
    let html = "<style>a{}</style><script>alert(1)</script><p>Salam &amp; merci\0</p><p>L'écran est noir";
    assert_eq!(text_of_refused(html), "Salam & merci\nL'écran est noir");
    let long = "a".repeat(limits::PARSED_MAX_BODY_CHARS + 1);
    assert_eq!(text_of_refused(&long).chars().count(), limits::PARSED_MAX_BODY_CHARS);
}
