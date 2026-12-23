//! Rendu sûr d'un article (P4-T1d).

use std::error::Error;
use std::fmt::Write as _;

use domain::article::ArticleBody;
use domain::limits;
use domain::locale::Locale;
use kb::article_html::{ArticleHtml, RenderError, clean, render};
use proptest::prelude::*;

type TestResult = Result<(), Box<dyn Error>>;

fn html(markdown: &str, locale: &str) -> Result<Result<ArticleHtml, RenderError>, Box<dyn Error>> {
    Ok(render(&ArticleBody::parse(markdown)?, Locale::parse(locale)?))
}

/// Le HTML d'un article français, sans la boîte qui l'entoure.
fn fr(markdown: &str) -> Result<String, Box<dyn Error>> {
    let page = html(markdown, "fr")??;
    let inner = page.as_str().strip_prefix("<div lang=\"fr\" dir=\"ltr\">").and_then(|h| h.strip_suffix("</div>"));
    Ok(inner.ok_or("boîte absente")?.trim_end().to_owned())
}

const REL: &str = "rel=\"noopener noreferrer\"";

#[test]
fn ac_p4_t1d_text_formatting() -> TestResult {
    assert_eq!(
        fr("Un *mot* et **deux**  \nligne\nsuite `a<b`")?,
        "<p>Un <em>mot</em> et <strong>deux</strong><br>ligne\nsuite <code dir=\"ltr\">a&lt;b</code></p>"
    );
    assert_eq!(fr("- un\n- deux\n  - trois")?, "<ul>\n<li>un</li>\n<li>deux<ul>\n<li>trois</li>\n</ul>\n</li>\n</ul>");
    assert_eq!(fr("3. trois\n4. quatre")?, "<ol start=\"3\">\n<li>trois</li>\n<li>quatre</li>\n</ol>");
    assert_eq!(fr("1. un\n\n   suite")?, "<ol>\n<li><p>un</p>\n<p>suite</p>\n</li>\n</ol>");
    assert_eq!(
        fr("> cité\n\n---\n\n```js\nlet a = '<b>';\n```")?,
        "<blockquote>\n<p>cité</p>\n</blockquote>\n<hr>\n<pre dir=\"ltr\"><code>let a = '&lt;b&gt;';\n</code></pre>"
    );
    Ok(())
}

/// Le h1 est le titre de la page. Une ancre vient du texte : ajouter un autre titre avant ne la change pas.
#[test]
fn ac_p4_t1d_headings_shifted_with_stable_anchors() -> TestResult {
    assert_eq!(
        fr("# Régler l'**heure** !\n\n###### Fin")?,
        "<h2 id=\"s-régler-l-heure\">Régler l'<strong>heure</strong> !</h2>\n<h6 id=\"s-fin\">Fin</h6>"
    );
    let levels: String = (1..=6).map(|n| format!("{} t{n}\n\n", "#".repeat(n))).collect();
    let out = fr(&levels)?;
    for (n, level) in [(1, 2), (2, 3), (3, 4), (4, 5), (5, 6), (6, 6)] {
        assert!(out.contains(&format!("<h{level} id=\"s-t{n}\">t{n}</h{level}>")), "{out}");
    }
    // Deux titres pareils, un titre qui a déjà la forme numérotée, un titre sans lettre.
    let out = fr("# A\n\n# A 2\n\n# A\n\n# !\n\n# A")?;
    for id in ["s-a", "s-a-2", "s-a-3", "s-section", "s-a-4"] {
        assert_eq!(out.matches(&format!("id=\"{id}\"")).count(), 1, "{id} : {out}");
    }
    assert!(html("# إعدادات الصلاة", "ar")??.as_str().contains("id=\"s-إعدادات-الصلاة\""));
    let long = fr(&format!("# {}", "a".repeat(limits::ARTICLE_ANCHOR_MAX_CHARS + 1)))?;
    assert!(long.contains(&format!("id=\"s-{}\"", "a".repeat(limits::ARTICLE_ANCHOR_MAX_CHARS))), "{long}");
    Ok(())
}

#[test]
fn ac_p4_t1d_only_safe_links() -> TestResult {
    let longest = format!("https://a.org/{}", "a".repeat(limits::RICH_LINK_MAX_CHARS - "https://a.org/".len()));
    let longest_path = format!("/{}", "a".repeat(limits::RICH_LINK_MAX_CHARS - 1));
    for url in [
        "https://exemple.org/aide?a=1",
        "https://exemple.org/fin.",
        "https://exemple.org/quoi?",
        "mailto:aide@exemple.org",
        "/fr/aide/horaires",
        "/",
        "#s-régler-l-heure",
        &longest,
        &longest_path,
    ] {
        assert_eq!(fr(&format!("[ici]({url} \"titre\")"))?, format!("<p><a href=\"{url}\" {REL}>ici</a></p>"));
    }
    let tail = "a".repeat(limits::RICH_LINK_MAX_CHARS);
    for url in [
        "http://exemple.org",
        "javascript:alert(1)",
        "JaVaScRiPt:alert(1)",
        "java&#9;script:alert(1)",
        "data:text/html,x",
        "vbscript:x",
        "file:///etc/passwd",
        "//ailleurs.org",
        "/\\ailleurs.org",
        "/&#9;/ailleurs.org",
        "\\\\ailleurs.org",
        "aide/page",
        "?a=1",
        "https://connu.org@ailleurs.org",
        "https://exempIе.org",
        "https://",
        "mailto:",
        "mailto:a@b.org?bcc=c@d.org",
        "mailto:a?bcc=c@d.org",
        "mailto:a%0Ab@d.org",
        "mailto:a&b@d.org",
        "tel:+33100000000",
        "#",
        "#a b",
        "#a/b",
        "/é",
        "&#x202E;https://a.org",
        "https&colon;//a.org&#x202E;",
        &format!("https://a.org/{tail}"),
        &format!("/{tail}"),
        &format!("#{tail}"),
    ] {
        assert_eq!(fr(&format!("[ici](<{url}>)"))?, "<p>ici</p>", "{url}");
    }
    assert_eq!(
        fr("<https://exemple.org> <aide@exemple.org>")?,
        format!(
            "<p><a href=\"https://exemple.org\" dir=\"ltr\" {REL}>https://exemple.org</a> \
         <a href=\"mailto:aide@exemple.org\" dir=\"ltr\" {REL}>aide@exemple.org</a></p>"
        )
    );
    Ok(())
}

/// Rien n'est demandé à YouTube tant que le lecteur ne suit pas le lien ; le minutage se lit avant de cliquer.
#[test]
fn ac_p4_t1d_youtube_is_a_plain_link_with_start_time() -> TestResult {
    const WATCH: &str = "https://www.youtube.com/watch?v=dQw4w9_Wg-Q";
    let link = |href: &str| format!("<a class=\"video\" href=\"{href}\" {REL}>Voir</a>");
    for (url, at, shown) in [
        ("https://www.youtube.com/watch?v=dQw4w9_Wg-Q&t=90s", 90, "1:30"),
        ("https://youtube.com/watch?list=x&v=dQw4w9_Wg-Q&start=5", 5, "0:05"),
        ("https://m.youtube.com/watch?v=dQw4w9_Wg-Q&t=1h2m3s", 3_723, "1:02:03"),
        ("https://youtu.be/dQw4w9_Wg-Q?si=suivi&t=3600", 3_600, "1:00:00"),
        ("https://youtu.be/dQw4w9_Wg-Q?t=2m", 120, "2:00"),
        ("https://youtu.be/dQw4w9_Wg-Q?t=24h", 86_400, "24:00:00"),
    ] {
        let want = format!(
            "<p>{} <span class=\"video-start\" dir=\"ltr\">({shown})</span></p>",
            link(&format!("{WATCH}&amp;t={at}s"))
        );
        assert_eq!(fr(&format!("[Voir]({url})"))?, want, "{url}");
    }
    for url in [
        "https://youtu.be/dQw4w9_Wg-Q",
        "https://youtu.be/dQw4w9_Wg-Q?t=0",
        "https://youtu.be/dQw4w9_Wg-Q?t=vite",
        "https://youtu.be/dQw4w9_Wg-Q?t=86401",
        "https://youtu.be/dQw4w9_Wg-Q?t=99999999h",
        "https://youtu.be/dQw4w9_Wg-Q?t=4294967295m",
        "https://youtu.be/dQw4w9_Wg-Q?t=71582788m99s",
    ] {
        assert_eq!(fr(&format!("[Voir]({url})"))?, format!("<p>{}</p>", link(WATCH)), "{url}");
    }
    // Une autre page, un identifiant faux ou un autre site : un lien ordinaire, inchangé.
    for url in [
        "https://www.youtube.com/@chaine",
        "https://youtu.be/court",
        "https://youtu.be/dQw4w9.Wg-Q",
        "https://youtube.com.ailleurs.org/watch?v=dQw4w9_Wg-Q",
    ] {
        assert_eq!(fr(&format!("[Voir]({url})"))?, format!("<p><a href=\"{url}\" {REL}>Voir</a></p>"));
    }
    Ok(())
}

#[test]
fn ac_p4_t1d_no_image_loaded() -> TestResult {
    assert_eq!(fr("![Écran [*réglages*](https://x.org)](https://ailleurs.org/suivi.png)")?, "<p>Écran réglages</p>");
    assert_eq!(fr("![a](/i.png) *b*")?, "<p>a <em>b</em></p>", "la mise en forme revient après l'image");
    assert_eq!(fr("[![a *b* `c`\nd](/i.png)](/fr/aide)")?, format!("<p><a href=\"/fr/aide\" {REL}>a b c\nd</a></p>"));
    Ok(())
}

#[test]
fn ac_p4_t1d_raw_html_shown_as_text() -> TestResult {
    assert_eq!(fr("a <b onclick=\"x()\">b</b>")?, "<p>a &lt;b onclick=\"x()\"&gt;b&lt;/b&gt;</p>");
    assert_eq!(fr("<script>\nalert(1)\n</script>")?, "<p>&lt;script&gt;\nalert(1)\n&lt;/script&gt;</p>");
    assert_eq!(fr("&lt;img src=x&gt; &amp;amp;")?, "<p>&lt;img src=x&gt; &amp;amp;</p>");
    Ok(())
}

#[test]
fn ac_p4_t1d_direction_follows_language() -> TestResult {
    let page = html("افتح `app.exe`", "ar")??;
    assert_eq!(page.as_str(), "<div lang=\"ar\" dir=\"rtl\"><p>افتح <code dir=\"ltr\">app.exe</code></p>\n</div>");
    // Signes de direction forcée, contrôles et invisibles écrits en entités : retirés. Les liants du persan restent.
    assert_eq!(fr("a&#8238;b&#x2066;c&#8203;d&#7;e&#8204;f")?, "<p>abcde\u{200C}f</p>");
    assert_eq!(fr("`a` ```&#8238;```")?, "<p><code dir=\"ltr\">a</code> <code dir=\"ltr\">&amp;#8238;</code></p>");
    Ok(())
}

#[test]
fn ac_p4_t1d_depth_and_size_bounded() -> TestResult {
    assert_eq!((limits::ARTICLE_HTML_MAX_DEPTH, limits::ARTICLE_HTML_MAX_BYTES), (32, 262_144));
    // Le paragraphe compte aussi.
    let nested = |n: usize| format!("{}a", "> ".repeat(n));
    assert_eq!(fr(&nested(31))?.matches("<blockquote>").count(), 31);
    assert_eq!(html(&nested(32), "fr")?, Err(RenderError::TooDeep));
    // Rien ne reste ouvert d'un bloc au suivant.
    assert!(fr(&"> - *a*\n\n".repeat(100)).is_ok());

    // Trop de marques sur une ligne : refusé avant la lecture, même quand elles ne feraient qu'un trait.
    assert_eq!(fr(&"* ".repeat(32))?, "<hr>");
    for mark in ["* ", "- ", "+ ", "> ", ">", "1. ", "12) ", "-\t", "> - 3. "] {
        assert_eq!(html(&format!("a\n\n  {}", mark.repeat(33)), "fr")?, Err(RenderError::TooDeep), "{mark}");
    }
    // Seul le comptage refuse ici : dans un bloc de code, le lecteur n'ouvre rien.
    assert!(html(&format!("```\n{}\n```", "1. ".repeat(32)), "fr")?.is_ok());
    assert_eq!(html(&format!("```\n{}\n```", "1. ".repeat(33)), "fr")?, Err(RenderError::TooDeep));
    for text in ["-".repeat(99), "*".repeat(99), "1.".repeat(99), "1 ".repeat(99), format!("a {}", "> ".repeat(99))] {
        assert!(fr(&text).is_ok(), "{text}");
    }

    let size =
        |links: usize, letters: usize| html(&format!("{}{}", "[a](/b)".repeat(links), "a".repeat(letters)), "fr");
    let frame = size(0, 1)??.as_str().len() - 1;
    let link = size(1, 0)??.as_str().len() - frame;
    let (links, letters) =
        ((limits::ARTICLE_HTML_MAX_BYTES - frame) / link, (limits::ARTICLE_HTML_MAX_BYTES - frame) % link);
    let full = size(links, letters)??;
    assert_eq!(full.as_str().len(), limits::ARTICLE_HTML_MAX_BYTES);
    assert_eq!(clean(full.as_str()).as_deref(), Ok(full.as_str()));
    let hidden = format!("<script>{}</script>", "a".repeat(limits::ARTICLE_HTML_MAX_BYTES));
    assert_eq!(clean(&hidden), Err(RenderError::TooLarge), "refusé avant d'être lu, même s'il n'en resterait rien");
    assert_eq!(size(links, letters + 1)?, Err(RenderError::TooLarge));
    let page = html("secret", "fr")??;
    assert_eq!(format!("{page:?}"), format!("ArticleHtml({} octets)", page.as_str().len()));
    Ok(())
}

/// Les pires textes connus pour un lecteur Markdown, à la taille maximale. Borne large (machine chargée, code non
/// optimisé) : un coût au carré y prendrait des minutes.
#[test]
fn ac_p4_t1d_hostile_text_stays_cheap() -> TestResult {
    let max = limits::ARTICLE_BODY_MAX_BYTES;
    let mut many = String::new();
    for n in 0..5_000 {
        writeln!(many, "[a{n}]: /b")?;
    }
    let mut texts: Vec<String> = [
        "[",
        "![",
        "[a](",
        "*a **a ",
        "*a_ ",
        "`a``",
        "> ",
        "- ",
        "1. ",
        "<",
        "<!--",
        "<a ",
        "a\\",
        "# a\n\n",
        "#\n",
        "[]()",
        "_*",
        "](",
        "[a][",
        "a\n",
        "[a](/b)",
        "<?",
        "<![CDATA[",
        "* * *\n",
        "~~~\n",
        "\t",
        "- a\n",
        ">\n",
        "\"",
        "&#8238;",
    ]
    .iter()
    .map(|unit| format!("a\n\n{}", unit.repeat(max / unit.len() - 3)))
    .collect();
    let half = max / 2;
    texts.extend([
        many,
        // Une esperluette coûte cher à `ammonia` sans optimisation seulement (0,1 s pour 64 Kio une fois optimisé).
        "&".repeat(max / 8),
        format!("{}a\n{}", "- ".repeat(32), "a\n".repeat(half - 40)),
        format!("{}a{}", "*".repeat(half - 9), "*".repeat(half - 9)),
        format!("{}a{}", "[".repeat(half - 9), "]".repeat(half - 9)),
        format!("{}a\n{}b", "- ".repeat(half / 2), "\n".repeat(half - 9)),
        format!("{}a\n{}b", "> ".repeat(half / 2), "a\n".repeat(half / 2 - 9)),
        format!("[a]: /{}\n\n{}", "b".repeat(half / 2), "[a]".repeat(half / 3 - 9)),
        (0..250).map(|n| format!("{}- a\n", "  ".repeat(n))).collect(),
        (1..350).map(|n| format!("{}a", "`".repeat(n))).collect(),
    ]);
    for text in texts {
        let start = std::time::Instant::now();
        let _ = html(&text, "ar")?;
        let took = start.elapsed();
        assert!(took.as_secs() < 20, "{took:?} : {:?}", text.chars().take(20).collect::<String>());
    }
    Ok(())
}

/// `ammonia` seul arrête aussi ce que la première barrière n'écrit jamais.
#[test]
fn ac_p4_t1d_second_barrier_stands_alone() {
    for (attack, want) in [
        ("<script>alert(1)</script>a", "a"),
        ("<style>*{}</style><svg><script>x</script></svg>a", "a"),
        ("<img src=x onerror=alert(1)><iframe src=\"https://www.youtube.com/embed/x\"></iframe>", ""),
        ("<p onclick=x style=\"position:fixed\" class=menu>a</p>", "<p>a</p>"),
        ("<a href=\"javascript:x\">a</a>", "<a rel=\"noopener noreferrer\">a</a>"),
        ("<a href=\"//ailleurs.org\" target=_blank>a</a>", "<a rel=\"noopener noreferrer\">a</a>"),
        (
            "<a href=\"http://a.org\" class=\"video autre\">a</a>",
            "<a class=\"video\" rel=\"noopener noreferrer\">a</a>",
        ),
        ("<h2 id=main>a</h2><h2 id=s-a>a</h2>", "<h2>a</h2><h2 id=\"s-a\">a</h2>"),
        ("<h1>a</h1><form action=/x><input name=a><button>b</button></form><!-- c -->", "ab"),
    ] {
        assert_eq!(clean(attack).as_deref(), Ok(want), "{attack}");
    }
}

/// Chaque balise écrite est une balise de la liste, avec les attributs prévus et rien d'autre, bien fermée.
fn check_tags(page: &str) -> Result<(), String> {
    const VOID: [&str; 2] = ["br", "hr"];
    let mut open: Vec<&str> = Vec::new();
    let mut parts = page.split('<');
    if parts.next() != Some("") {
        return Err("texte avant la boîte".into());
    }
    for part in parts {
        let (tag, text) = part.split_once('>').ok_or("balise ouverte")?;
        if text.contains('>') {
            return Err(format!("« > » nu : {text}"));
        }
        if let Some(name) = tag.strip_prefix('/') {
            if open.pop() != Some(name) {
                return Err(format!("</{name}> mal placée"));
            }
            continue;
        }
        let (name, rest) = tag.split_once(' ').unwrap_or((tag, ""));
        let allowed: &[&str] = match name {
            "a" => &["href", "dir", "rel", "class"],
            "div" => &["lang", "dir"],
            "h2" | "h3" | "h4" | "h5" | "h6" => &["id"],
            "ol" => &["start"],
            "code" | "pre" => &["dir"],
            "span" => &["class", "dir"],
            "p" | "ul" | "li" | "blockquote" | "br" | "hr" | "em" | "strong" => &[],
            _ => return Err(format!("balise <{name}>")),
        };
        let mut pieces = rest.split('"');
        while let Some(attribute) = pieces.next().map(str::trim).filter(|a| !a.is_empty()) {
            let attribute = attribute.strip_suffix('=').ok_or("attribut sans valeur")?;
            let value = pieces.next().ok_or("valeur ouverte")?;
            if !allowed.contains(&attribute) {
                return Err(format!("attribut {attribute} de <{name}>"));
            }
            let safe = |v: &str| {
                v.starts_with("https://")
                    || v.starts_with("mailto:")
                    || v.starts_with('#')
                    || (v.starts_with('/') && !v.starts_with("//"))
            };
            if attribute == "href" && (!safe(value) || value.contains(['\\', '\t', '\n', ' '])) {
                return Err(format!("lien {value}"));
            }
        }
        if !VOID.contains(&name) {
            open.push(name);
        }
    }
    if open.is_empty() { Ok(()) } else { Err(format!("jamais fermées : {open:?}")) }
}

fn check(markdown: &str, locale: &str) -> Result<(), TestCaseError> {
    let Ok(body) = ArticleBody::parse(markdown) else { return Ok(()) };
    let locale = Locale::parse(locale).map_err(|e| TestCaseError::fail(e.to_string()))?;
    let Ok(page) = render(&body, locale) else { return Ok(()) };
    check_tags(page.as_str()).map_err(|e| TestCaseError::fail(format!("{e}\n{}", page.as_str())))?;
    prop_assert_eq!(clean(page.as_str()), Ok(page.as_str().to_owned()), "nettoyé de nouveau, il ne change pas");
    let hidden = |c: char| matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200B}' | '\0'..='\u{8}');
    prop_assert!(!page.as_str().contains(hidden));
    Ok(())
}

#[test]
fn ac_p4_t1d_attack_corpus_is_harmless() -> TestResult {
    for attack in [
        "[a](javascript:alert(1))",
        "[a](<java\nscript:alert(1)>)",
        "[a](data:text/html;base64,PHNjcmlwdD4=)",
        "<javascript:alert(1)>",
        "[a]: javascript:alert(1)\n\n[a]",
        "![a](javascript:alert(1))",
        "![a](x \"\\\" onerror=alert(1)\")",
        "[a](https://a.org/\"onclick=x)",
        "[a](https://a.org \"\\\"><script>x</script>\")",
        "```\"><script>x</script>\na\n```",
        "<img src=x onerror=alert(1)>",
        "<svg><script>x</script></svg>",
        "<math><mtext><table><mglyph><style><img src=x onerror=x>",
        "<!--><script>x</script>-->",
        "<details open ontoggle=x>",
        "# <a id=\"main\">\n",
        "# \" onclick=x\n",
        "`</code><script>x</script>`",
        "</div></div><script>x</script>",
        "[![a](https://x.org/a.png)](javascript:x)",
        "&lt;script&gt;x&lt;/script&gt;",
        "&#60;script&#62;",
        "\\<script>",
        "<a href=\"javascript&colon;x\">a</a>",
        "[a](https://a.org/<b>)",
        "[<b>](https://a.org)",
        "<https://a.org/\"onmouseover=\"x>",
        "[a](//ailleurs.org)",
        "<iframe srcdoc=x>\n",
        "[a](https://www.youtube.com/watch?v=\"><script>)",
        "[a](https://youtu.be/dQw4w9_Wg-Q?t=\"><b>)",
        "<style>@import 'x';</style>",
        "<base href=//x>",
        "<xmp><p title=\"</xmp><img src=x onerror=x>\">",
    ] {
        assert!(html(attack, "fr")?.is_ok(), "{attack}");
        check(attack, "fr").map_err(|e| format!("{attack} : {e}"))?;
    }
    Ok(())
}

proptest! {
    #[test]
    fn ac_p4_t1d_prop_output_always_in_whitelist(
        parts in prop::collection::vec(prop_oneof![
            4 => prop::sample::select(vec![
                "[", "]", "(", ")", "](", "![", "*", "**", "_", "`", "```\n", "# ", "> ", "- ", "1. ", "\n", "\n\n", "    ", "\t", "<", ">", "\"", "'", "&", "\\", "=", "  \n",
                "<script>", "</script>", "<a href=\"", "<!--", "-->", "<svg>", "</div>", "<p>", "onclick=x", "javascript:", "https://a.org", "https://youtu.be/dQw4w9_Wg-Q?t=9", "mailto:a@b.org", "//b.org", "/fr", "#a",
                "&#8238;", "&#0;", "&lt;", "&quot;", "&#10;", "&nbsp;", "[a]: ", "صلاة", "é", "\u{200C}", "---\n", "<https://a.org>",
            ]).prop_map(str::to_owned),
            1 => "\\PC{0,6}",
        ], 0..60),
        rtl in any::<bool>(),
    ) {
        check(&parts.concat(), if rtl { "ar" } else { "fr" })?;
    }
}
