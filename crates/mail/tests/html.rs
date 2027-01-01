//! P1-T6b : nettoyage du HTML reçu (EMAIL §6, plan P1-T6 D2 et D4), sur le corpus piégé `fixtures/mail/html/`.

use std::error::Error;
use std::path::Path;

use mail::html::{Sanitized, sanitize};
use proptest::prelude::*;

type R<T> = Result<T, Box<dyn Error>>;

fn clean(html: &str) -> R<(String, u32, u32)> {
    match sanitize(html) {
        Sanitized::Clean { html, remote_images, inline_images } => {
            Ok((html.as_str().to_owned(), remote_images, inline_images))
        }
        Sanitized::TooLarge => Err("trop grand".into()),
    }
}

/// Ce qu'aucune sortie ne doit contenir, quel que soit l'email.
fn assert_inert(out: &str, name: &str) {
    let lower = out.to_lowercase();
    for bad in [
        "<script",
        "<style",
        "<form",
        "<input",
        "<button",
        "<meta",
        "<base",
        "<link",
        "<iframe",
        "<frame",
        "<object",
        "<embed",
        "<svg",
        "<math",
        "<template",
        "<noscript",
        "<audio",
        "<video",
        "<select",
        "<textarea",
        "javascript:",
        "vbscript:",
        "data:",
        "url(",
        "@import",
        "position",
        "z-index",
        "transform",
        "display",
        "srcset",
        "background=",
        "class=",
        "id=",
        "http://",
        "src=\"https:",
        "src=\"cid:",
        "href=\"/",
        "\u{202e}",
        "<o:p",
        "unicode-bidi",
        "<bdo",
    ] {
        assert!(!lower.contains(bad), "{name} : « {bad} » dans {out}");
    }
    // Noms d'attributs `on…` dans les balises seulement : ni le texte échappé (`&lt;img onerror=…`) ni une valeur
    // entre guillemets ne s'exécutent.
    let names = lower.split('<').skip(1).filter_map(|t| t.split('>').next()).map(|t| {
        let mut quoted = false;
        t.chars()
            .filter(|&c| {
                let outside = !quoted && c != '"';
                quoted ^= c == '"';
                outside
            })
            .collect::<String>()
    });
    let mut names =
        names.collect::<Vec<_>>().join(" ").split([' ', '\t', '\n', '/']).map(str::to_owned).collect::<Vec<_>>();
    names.retain(|w| w.starts_with("on") && w.contains('='));
    assert!(names.is_empty(), "{name} : on…= dans {out}");
}

#[test]
fn ac_p1_t6_sanitize_trap_corpus() -> R<()> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/mail/html");
    let mut names: Vec<_> = std::fs::read_dir(&dir)?
        .filter_map(|e| {
            let name = e.ok()?.file_name().into_string().ok()?;
            (!name.ends_with(".clean.html")).then(|| name.strip_suffix(".html").map(str::to_owned)).flatten()
        })
        .collect();
    names.sort();
    assert_eq!(names.len(), 15, "corpus complet");
    for name in names {
        let (out, _, _) = clean(&std::fs::read_to_string(dir.join(format!("{name}.html")))?)?;
        assert_inert(&out, &name);
        let expected = std::fs::read_to_string(dir.join(format!("{name}.clean.html")))?;
        assert_eq!(out.trim_end_matches('\n'), expected.trim_end_matches('\n'), "{name}");
    }
    Ok(())
}

#[test]
fn ac_p1_t6_no_remote_image_survives() -> R<()> {
    let (out, remote, inline) = clean(
        "<img src=\"https://track.example/p.gif\" width=\"1\"><img src=\"http://track.example/q.gif\">\
         <img src=\"cid:logo@example.org\" alt=\"logo\"><p>texte</p>",
    )?;
    assert_eq!((remote, inline), (2, 1), "{out}");
    assert!(!out.contains("track.example") && !out.contains("cid:"), "{out}");
    assert!(out.contains("<p>texte</p>"), "{out}");
    Ok(())
}

#[test]
fn ac_p1_t6_links_noopener_noreferrer() -> R<()> {
    let (out, _, _) = clean(
        "<a href=\"https://example.org/aide\" target=\"_top\" rel=\"opener\" title=\"https://banque.example\">aide</a>\
         <a href=\"mailto:support@example.org\">m</a><a href=\"ftp://example.org/f\">f</a><a href=\"data:text/html,x\">d</a>",
    )?;
    assert_eq!(
        out,
        "<a href=\"https://example.org/aide\" target=\"_blank\" rel=\"noopener noreferrer\">aide</a>\
         <a href=\"mailto:support@example.org\" target=\"_blank\" rel=\"noopener noreferrer\">m</a>\
         <a target=\"_blank\" rel=\"noopener noreferrer\">f</a><a target=\"_blank\" rel=\"noopener noreferrer\">d</a>"
    );
    Ok(())
}

#[test]
fn ac_p1_t6_html_bounds_fall_back_to_text() {
    let max = domain::limits::EMAIL_HTML_MAX_KIB * 1024;
    assert!(matches!(sanitize(&"a".repeat(max)), Sanitized::Clean { .. }));
    assert_eq!(sanitize(&"a".repeat(max + 1)), Sanitized::TooLarge);
    let tags = domain::limits::EMAIL_HTML_MAX_TAGS;
    assert!(matches!(sanitize(&"<br>".repeat(tags)), Sanitized::Clean { .. }));
    assert_eq!(sanitize(&"<br>".repeat(tags + 1)), Sanitized::TooLarge);
}

/// Audit du 22 déc. 2026 (E2) : 900 balises de mise en forme laissées ouvertes, puis 900 paragraphes. La norme HTML5
/// recopie les 900 balises dans chaque paragraphe : moins de 12 Kio de HTML, 810 000 éléments. Le texte s'affiche.
#[test]
fn ac_p1_t6_copied_formatting_falls_back_to_text() {
    let opened: String = (0..900).map(|i| format!("<b a{i}>")).collect();
    let hostile = format!("<p>{opened}{}", "<p>y".repeat(900));
    assert!(hostile.len() < 12 * 1024, "{}", hostile.len());
    assert!(sanitize(&hostile) == Sanitized::TooLarge);
}

/// Une seule balise ouverte suffit si elle est longue, ou si elle a beaucoup d'attributs.
#[test]
fn ac_p1_t6_copied_long_attribute_falls_back_to_text() {
    let paragraphs = "<p>y".repeat(2_500);
    let attributes: String = (0..9_000).map(|i| format!(" a{i}")).collect();
    for tag in [format!("<b title=\"{}\">", "x".repeat(40_000)), format!("<b{attributes}>")] {
        assert!(sanitize(&format!("<p>{tag}{paragraphs}")) == Sanitized::TooLarge);
    }
}

/// Un nettoyage peut allonger le HTML (`>` devient `&gt;`) : la sortie tient dans la même limite que l'entrée, sinon
/// elle serait refusée à l'affichage, où elle est nettoyée de nouveau.
#[test]
fn ac_p1_t6_clean_html_stays_within_the_limit() {
    let swollen = ">".repeat(domain::limits::EMAIL_HTML_MAX_KIB * 1024 / 4 + 1);
    assert!(sanitize(&swollen) == Sanitized::TooLarge);
}

/// Tout HTML accepté l'est encore à l'affichage, où il est nettoyé de nouveau, et n'y change plus : sinon l'agent verrait
/// un cadre vide à la place du message. Le nettoyage peut multiplier les balises (`<p>x` devient `<p>x</p>`).
#[test]
fn ac_p1_t6_accepted_html_is_accepted_again() {
    let opened: String = (0..300).map(|n| format!("<b a{n}>")).collect();
    // Balises retirées par le nettoyage : ce qu'elles séparaient se relit autrement, plusieurs fois de suite.
    let buttons: String = (0..40).map(|n| format!("<p><b title={n}><button>")).collect();
    for html in [
        "<p>Salam".repeat(15_000),
        format!("<p>{opened}{}", "<p>y".repeat(30)),
        format!("{buttons}x"),
        "<p>Salam".repeat(9_000),
    ] {
        if let Sanitized::Clean { html: once, .. } = sanitize(&html) {
            let again = sanitize(once.as_str());
            assert!(
                matches!(&again, Sanitized::Clean { html, .. } if *html == once),
                "{}",
                html.get(..40).unwrap_or("")
            );
        }
    }
    assert!(matches!(sanitize(&"<p>Salam".repeat(9_000)), Sanitized::Clean { .. }));
}

/// Une balise à très nombreux attributs, ou une imbrication très profonde, coûte un temps au carré : texte seul.
#[test]
fn ac_p1_t6_attributes_and_depth_bounded() {
    let max = domain::limits::EMAIL_HTML_MAX_ATTRIBUTES;
    let attributes = |n: usize| (0..n).map(|i| format!(" a{i}")).collect::<String>();
    for (before, after) in [("<div", ">x"), ("<br", ">x"), ("</p", ">x"), ("<div", ""), ("<style></style", ">x")] {
        assert!(
            matches!(sanitize(&format!("{before}{}{after}", attributes(max))), Sanitized::Clean { .. }),
            "{before}"
        );
        assert!(sanitize(&format!("{before}{}{after}", attributes(max + 1))) == Sanitized::TooLarge, "{before}{after}");
    }
    let hidden = format!("<svg><style></style><p {}>", "一 ".repeat(77_000));
    assert!(sanitize(&hidden) == Sanitized::TooLarge);
    let depth = domain::limits::EMAIL_HTML_MAX_DEPTH;
    for (name, piece) in [
        ("blocs", "<div>"),
        ("fausse fermeture", "<div><i></div>"),
        ("fermeture en commentaire", "<div><!-- </div> -->"),
        ("cellules", "<table><tr><td>"),
        ("fermeture hors du tableau", "<div><table></div>"),
        ("liste de définitions", "<li><dd>"),
        ("élément laissé ouvert par une liste", "<span><ul></span>"),
        ("dessin", "<svg><td></td>"),
        ("dans un dessin", "<svg><p></svg><p><li></li>"),
    ] {
        assert!(sanitize(&piece.repeat(depth + 1)) == Sanitized::TooLarge, "{name}");
    }
    // Fermetures facultatives : elles n'imbriquent rien.
    for piece in ["<p>x", "<li>x", "<p>x<br>"] {
        assert!(matches!(sanitize(&piece.repeat(depth + 1)), Sanitized::Clean { .. }), "{piece}");
    }
    let rows = format!("<table>{}", "<tr><td>x<td>y".repeat(depth));
    assert!(matches!(sanitize(&rows), Sanitized::Clean { .. }));
}

#[test]
fn ac_p1_t6_deep_nesting_no_stack_overflow() -> R<()> {
    let depth = domain::limits::EMAIL_HTML_MAX_DEPTH;
    let deep = format!("{}x{}", "<table><tr><td><li><p>".repeat(depth / 9), "</table>".repeat(depth / 9));
    // Pile de 2 Mio, celle d'un thread de travail de tokio.
    let ok = std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || matches!(sanitize(&deep), Sanitized::Clean { .. }))?
        .join()
        .map_err(|_| "panique")?;
    assert!(ok);
    assert_eq!(sanitize(&"<div>".repeat(100_000)), Sanitized::TooLarge);
    Ok(())
}

proptest! {
    #[test]
    fn prop_sanitize_idempotent_and_inert(parts in proptest::collection::vec(prop_oneof![
        Just("<script>alert(1)</script>"), Just("<img src=x onerror=alert(1)>"), Just("<a href=\"javascript:x\">a</a>"),
        Just("<p style=\"position:fixed;color:red\">p</p>"), Just("<a href=\"https://example.org\">l</a>"),
        Just("<svg><g onload=x></g></svg>"), Just("<b>"), Just("</b>"), Just("<"), Just(">"), Just("\""), Just("texte é ع"),
        Just("<noscript><p title=\"</noscript><img src=x onerror=y>\">"), Just("<!--"), Just("-->"), Just("<math><style>"),
    ], 0..16)) {
        let html: String = parts.concat();
        let (once, _, _) = clean(&html).map_err(|e| TestCaseError::fail(e.to_string()))?;
        assert_inert(&once, &html);
        let (twice, _, _) = clean(&once).map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(once, twice);
    }
}

/// Audit du 22 déc. 2026 (07, E11) : la couleur de fond des tableaux est gardée comme celle du texte ; un texte blanc sur
/// une cellule foncée devenait blanc sur fond clair. `background` (une image à charger) reste retiré.
#[test]
fn ac_p1_t6_table_background_colour_kept() {
    for (tag, html) in [
        (
            "table",
            "<table bgcolor=\"#003366\" background=\"https://example.net/x.png\"><tbody><tr><td>a</td></tr></tbody></table>",
        ),
        (
            "tr",
            "<table><tbody><tr bgcolor=\"#003366\" background=\"https://example.net/x.png\"><td>a</td></tr></tbody></table>",
        ),
        (
            "td",
            "<table><tbody><tr><td bgcolor=\"#003366\" background=\"https://example.net/x.png\">a</td></tr></tbody></table>",
        ),
        (
            "th",
            "<table><tbody><tr><th bgcolor=\"#003366\" background=\"https://example.net/x.png\">a</th></tr></tbody></table>",
        ),
    ] {
        let Sanitized::Clean { html: clean, .. } = sanitize(html) else { panic!("{tag} : trop grand") };
        assert!(clean.as_str().contains(&format!("<{tag} bgcolor=\"#003366\">")), "{}", clean.as_str());
        assert!(!clean.as_str().contains("example.net"), "{}", clean.as_str());
    }
}

/// Relecture : `bgcolor` n'est gardé que pour une couleur `#hex` ou un nom en lettres.
#[test]
fn ac_p1_t6_background_colour_value_checked() {
    let cell = |value: &str| {
        let html = format!("<table><tbody><tr><td bgcolor=\"{value}\">a</td></tr></tbody></table>");
        let Sanitized::Clean { html, .. } = sanitize(&html) else { panic!("trop grand") };
        html.as_str().contains("bgcolor")
    };
    for kept in ["#fff", "#003366", "navy", "LightGoldenrodYellow", " #ABC "] {
        assert!(cell(kept), "{kept}");
    }
    for refused in
        ["", "#", "#ggg", "#0033667788", "url(https://example.net/x)", "red;color:red", "003366", "expression(1)", "é"]
    {
        assert!(!cell(refused), "{refused}");
    }
    assert!(!cell(&"a".repeat(21)));
}

/// Un contrôle bidirectionnel écrit en entité n'existe qu'après l'analyse : retiré aussi (relecture de P1-T23c).
#[test]
fn ac_p1_t23_bidi_controls_written_as_entities_are_removed() {
    let Sanitized::Clean { html, .. } = sanitize("<p title=\"&#x202E;t\">&#x202E;a&#8294;b&amp;#x202E;c</p>") else {
        panic!("refusé")
    };
    assert_eq!(html.as_str(), "<p title=\"t\">ab&amp;#x202E;c</p>");
}

/// RUSTSEC-2026-0756 : un style aux parenthèses très imbriquées faisait paniquer le nettoyage. Il perd son style, le texte reste.
#[test]
fn ac_p1_t6_deeply_nested_style_does_not_panic() -> R<()> {
    for depth in [100, 2_000] {
        for open in ["(", "calc("] {
            let style = format!("color:red;width:{}1{}", open.repeat(depth), ")".repeat(depth));
            let (html, ..) = clean(&format!(r#"<p style="{style}">Bonjour</p>"#))?;
            assert!(html.contains("Bonjour") && !html.contains("calc"), "{open} {depth} : {html}");
        }
    }
    Ok(())
}

/// Une couleur transparente ne coupe pas le style : sans son fond, un texte blanc serait illisible.
#[test]
fn ac_p1_t6_transparent_colours_kept() -> R<()> {
    for (style, kept) in [
        (
            "color:#fff;background-color:RGBA(0, 0, 0, .5);margin:0",
            "color:#fff;background-color:rgb(0, 0, 0, 0.5);margin:0",
        ),
        ("color:hsla(1, 2%, 3%, 1);padding:0", "color:hsl(1, 2%, 3%, 1);padding:0"),
        ("color:rgb(1, 2, 3);padding:0", "color:rgb(1, 2, 3);padding:0"),
    ] {
        let (html, ..) = clean(&format!(r#"<p style="{style}">Bonjour</p>"#))?;
        assert_eq!(html, format!(r#"<p style="{kept}">Bonjour</p>"#));
    }
    Ok(())
}
