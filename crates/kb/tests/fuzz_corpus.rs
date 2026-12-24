//! P2-T3b : la propriété de la cible `article_html` (`fuzz/src/article.rs`), à chaque PR en Rust stable : le corpus rejoué,
//! puis des articles composés au hasard.

use std::error::Error;
use std::fs;
use std::path::Path;

use domain::article::ArticleBody;
use domain::locale::Locale;
use kb::article_html::render;
use proptest::prelude::*;

#[path = "../../../fuzz/src/article.rs"]
mod property;

type R = Result<(), Box<dyn Error>>;

#[test]
fn ac_p2_t3_article_html_corpus_replayed() -> R {
    let mut replayed = 0;
    for entry in fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/article_html"))? {
        let path = entry?.path();
        println!("{}", path.display());
        let data = fs::read(&path)?;
        // Une entrée refusée ne vérifierait rien.
        render(&ArticleBody::parse(std::str::from_utf8(&data)?)?, Locale::parse("fr")?)?;
        property::article_html(&data);
        replayed += 1;
    }
    assert!(replayed >= 5, "{replayed} fichiers seulement");
    Ok(())
}

/// Le contrôle lui-même refuse ce qui ne doit pas sortir : il ne doit pas se laisser tromper.
#[test]
fn ac_p2_t3_article_html_check_refuses_what_must_not_leave() {
    const IMAGE: &str = "/media/0190a8f0-0000-7000-8000-000000000001";
    let refused = |inner: &str| {
        let page = format!("<div lang=\"fr\" dir=\"ltr\">{inner}</div>");
        std::panic::catch_unwind(|| property::inert(&page, IMAGE, "fr", "ltr")).is_err()
    };
    let link = |href: &str| format!("<a href=\"{href}\" rel=\"noopener noreferrer\">x</a>");
    let image = |src: &str, alt: &str| format!("<img src=\"{src}\" alt=\"{alt}\" loading=\"lazy\">");
    let video = |href: &str| format!("<a class=\"video\" href=\"{href}\" rel=\"noopener noreferrer\">x</a>");
    for href in [
        "javascript:alert(1)",
        "http://example.org",
        "//example.org",
        "https://a@example.org",
        "https://exa\u{200B}mple.org",
        "https://example.org/a b",
        "mailto:a@example.org?bcc=b@example.org",
        "data:text/html,x",
        "#a\"b",
        "/a'b",
        "chemin",
    ] {
        assert!(refused(&link(href)), "lien accepté à tort : {href}");
    }
    for href in ["https://example.org:8/a?b=1&amp;c=2", "mailto:o'brien@example.org", "/fr/aide", "#s-fin"] {
        assert!(!refused(&link(href)), "lien refusé à tort : {href}");
    }
    let youtube = "https://www.youtube.com/watch?v=abcdefghijk";
    assert!(!refused(&video(&format!("{youtube}&amp;t=90s"))));
    for href in ["https://example.org", "https://www.youtube.com/watch?v=abc", &format!("{youtube}&amp;list=x")] {
        assert!(refused(&video(href)), "vidéo acceptée à tort : {href}");
    }
    assert!(!refused(&image(IMAGE, "porte")));
    let other = "/media/0190a8f0-0000-7000-8000-000000000009";
    for html in [image("https://example.org/a.png", "a"), image(other, "a"), image(IMAGE, " ")] {
        assert!(refused(&html), "image acceptée à tort : {html}");
    }
    for html in [
        "<script>x</script>",
        "<p onclick=\"x\">x</p>",
        "<p style=\"color:red\">x</p>",
        "<a href=\"/a\">x</a>",
        "<p>x</em>",
        "<p>x",
        "<p>a > b</p>",
        "<h2>x</h2>",
        "<h2 id=\"main\">x</h2>",
        "<h2 id=\"s-a\">x</h2><h3 id=\"s-a\">y</h3>",
        "<div lang=\"fr\" dir=\"ltr\"></div>",
        "<p dir=\"ltr\">x</p>",
        "<span class=\"autre\">x</span>",
        "<!-- x -->",
        "<p>\u{202E}x</p>",
    ] {
        assert!(refused(html), "accepté à tort : {html}");
    }
}

/// Des morceaux de Markdown hostiles, mis bout à bout : le hasard pur n'écrirait presque jamais un lien ou une image.
fn article() -> impl Strategy<Value = String> {
    let pieces = prop::sample::select(vec![
        "[",
        "]",
        "(",
        ")",
        "<",
        ">",
        "!",
        "\"",
        "'",
        "\\",
        "`",
        "```",
        "*",
        "**",
        "_",
        "#",
        "## ",
        "- ",
        "1. ",
        "7. ",
        "> ",
        "\n",
        "\n\n",
        " ",
        "  \n",
        "=",
        "&",
        "&amp;",
        "&#x3C;",
        "&#34;",
        "&#8238;",
        "%22",
        "?",
        "/",
        "//",
        ":",
        "@",
        "|",
        "---",
        "a",
        "é",
        "مسجد",
        "İ",
        "\t",
        "\u{200F}",
        "https://",
        "http://",
        "javascript:",
        "data:",
        "mailto:",
        "example.org",
        "a@example.org",
        "youtu.be/",
        "www.youtube.com/watch?v=",
        "abcdefghijk",
        "t=1h2m",
        "![porte](/media/0190a8f0-0000-7000-8000-000000000001)",
        "/media/0190a8f0-0000-7000-8000-000000000001",
        "<script>",
        "</div>",
        "<img src=x onerror=y>",
        " onclick=",
        "#s-a",
    ]);
    prop_oneof![
        4 => prop::collection::vec(pieces, 0..60).prop_map(|p| p.concat()),
        1 => ("\\[x\\]\\(", ".{0,40}").prop_map(|(open, url)| format!("{open}{url})")),
        1 => any::<String>(),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(20_000))]

    #[test]
    fn ac_p2_t3_prop_article_html_only_permitted_output(markdown in article()) {
        property::article_html(markdown.as_bytes());
    }
}
