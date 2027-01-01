//! Rendu sûr d'un article (P4-T1d).

use std::error::Error;
use std::fmt::Write as _;

use domain::ArticleImageId;
use domain::article::ArticleBody;
use domain::article_image::{self, address, cited};
use domain::limits;
use domain::locale::Locale;
use kb::article_html::{ArticleHtml, Dropped, RenderError, clean, render};
use proptest::prelude::*;

type TestResult = Result<(), Box<dyn Error>>;

fn html(markdown: &str, locale: &str) -> Result<Result<ArticleHtml, RenderError>, Box<dyn Error>> {
    Ok(render(&ArticleBody::parse(markdown)?, Locale::parse(locale)?).map(|rendered| rendered.html))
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
        fr("# Régler l'**heure** !\n\n## Fin")?,
        "<h2 id=\"s-régler-l-heure\">Régler l'<strong>heure</strong> !</h2>\n<h3 id=\"s-fin\">Fin</h3>"
    );
    let levels: String = (1..=6).map(|n| format!("{} t{n}\n\n", "#".repeat(n))).collect();
    let out = fr(&levels)?;
    for (n, level) in [(1, 2), (2, 3), (3, 4), (4, 5), (5, 6), (6, 6)] {
        assert!(out.contains(&format!("<h{level} id=\"s-t{n}\">t{n}</h{level}>")), "{out}");
    }
    // Jamais de niveau sauté, quel que soit le premier titre écrit ; deux titres frères gardent le même niveau.
    for (written, shown) in [
        (&[2, 3, 2][..], &[2, 3, 2][..]),
        (&[4], &[2]),
        (&[1, 3, 3, 2, 3], &[2, 3, 3, 3, 4]),
        (&[3, 3, 1, 2], &[2, 2, 2, 3]),
        (&[1, 6, 4], &[2, 3, 3]),
    ] {
        let out = fr(&written.iter().map(|n| format!("{} t\n\n", "#".repeat(*n))).collect::<String>())?;
        let levels: Vec<usize> = out.split("<h").skip(1).filter_map(|h| h.get(..1)?.parse().ok()).collect();
        assert_eq!(levels, shown, "{written:?} : {out}");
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

const IMAGE: &str = "/media/0190a8f0-0000-7000-8000-00000000000a";

fn image(alt: &str) -> String {
    format!("<img src=\"{IMAGE}\" alt=\"{alt}\" loading=\"lazy\">")
}

/// P4-T1e : une image envoyée s'affiche avec son texte de remplacement ; aucune mise en forme n'y entre.
#[test]
fn ac_p4_t1e_uploaded_image_shown() -> TestResult {
    assert_eq!(
        fr(&format!("a ![Écran *réglé* `x`\nici]({IMAGE} \"titre\") b"))?,
        format!("<p>a {} b</p>", image("Écran réglé x\nici"))
    );
    assert_eq!(
        fr(&format!("![a \"<b>\" &amp; c]({IMAGE})"))?,
        format!("<p>{}</p>", image("a &quot;&lt;b&gt;&quot; &amp; c"))
    );
    assert_eq!(
        fr(&format!("[![a]({IMAGE})](/fr/aide)"))?,
        format!("<p><a href=\"/fr/aide\" {REL}>{}</a></p>", image("a"))
    );
    assert_eq!(
        fr(&format!("# Le ![logo][i] ici\n\n[i]: {IMAGE}"))?,
        format!("<h2 id=\"s-le-logo-ici\">Le {} ici</h2>", image("logo"))
    );
    // Une image dans le texte d'une autre ne donne que son texte.
    assert_eq!(fr(&format!("![a ![b](/x.png) c]({IMAGE}) *d*"))?, format!("<p>{} <em>d</em></p>", image("a b c")));
    assert_eq!(fr(&format!("![a ![b]({IMAGE}) c](/x.png)"))?, "<p>a b c</p>");
    Ok(())
}

/// P4-T1e : ce qui n'est pas montré comme écrit est dit à l'auteur, dans l'ordre et sans dépasser la borne.
#[test]
fn ac_p4_t1e_dropped_links_and_images_reported() -> TestResult {
    let id = ArticleImageId::parse("0190a8f0-0000-7000-8000-00000000000a")?;
    let dropped = |text: &str| -> Result<_, Box<dyn Error>> {
        Ok(render(&ArticleBody::parse(text)?, Locale::parse("fr")?)?.dropped)
    };
    let (link, other) = (|t: &str| Dropped::Link(t.into()), |t: &str| Dropped::ImageAddress(t.into()));
    assert_eq!(dropped(&format!("[a](/b) <https://a.org> ![c]({IMAGE}) # *d*"))?, []);
    assert_eq!(
        dropped(&format!(
            "[un *lien*](http://a.org) hors [b](/c) ![suivi](https://a.org/x.png) ![]({IMAGE})\n\n[![d](/e.png)](javascript:x) f <ftp://g>"
        ))?,
        [link("un lien"), other("suivi"), Dropped::ImageText(id), other("d"), link("d"), link("ftp://g")]
    );
    for empty in ["", " ", "!", "&#8204;", "&#8238;"] {
        let text = format!("a ![{empty}]({IMAGE})");
        assert_eq!(dropped(&text)?, [Dropped::ImageText(id)], "{text}");
        assert!(!fr(&text)?.contains("<img"), "{text}");
    }
    // Une adresse que le texte source n'écrit pas telle quelle n'est pas vérifiée à la publication : refusée.
    let encoded = format!("&#47;{}", &IMAGE[1..]);
    let upper = IMAGE.replace("a8f0", "A8F0");
    for wrong in [&encoded, &upper, &format!("{IMAGE}?a"), &format!("https://a.org{IMAGE}"), &format!("/{IMAGE}")] {
        assert_eq!(dropped(&format!("![a]({wrong})"))?, [other("a")], "{wrong}");
        assert_eq!(fr(&format!("![a]({wrong})"))?, "<p>a</p>", "{wrong}");
    }
    // Au-delà de la liste, l'auteur sait qu'il y en a d'autres.
    for (count, more) in [(limits::ARTICLE_DROPPED_MAX, false), (limits::ARTICLE_DROPPED_MAX + 1, true)] {
        let body = ArticleBody::parse(&"[a](x) ".repeat(count))?;
        let rendered = render(&body, Locale::parse("fr")?)?;
        assert_eq!((rendered.dropped.len(), rendered.more_dropped), (limits::ARTICLE_DROPPED_MAX, more));
    }
    let kinds = [link("secret"), other("secret"), Dropped::ImageText(id)];
    assert_eq!(format!("{kinds:?}"), "[Link, ImageAddress, ImageText]");
    Ok(())
}

#[test]
fn ac_p4_t1e_too_many_images_refused() -> TestResult {
    let text = |count: usize| -> String {
        (1..=count).map(|n| format!("![a](/media/0190a8f0-0000-7000-8000-{n:012x})\n")).collect()
    };
    let page = fr(&text(limits::ARTICLE_IMAGES_MAX))?;
    assert_eq!(page.matches("<img ").count(), limits::ARTICLE_IMAGES_MAX);
    assert_eq!(html(&text(limits::ARTICLE_IMAGES_MAX + 1), "fr")?, Err(RenderError::TooManyImages));
    Ok(())
}

/// P4-T1e : la seconde barrière n'admet une image qu'à son adresse exacte ; toute autre part entière.
#[test]
fn ac_p4_t1e_second_barrier_keeps_only_uploaded_images() {
    let fine = image("a &lt;img src=&quot;x&quot;&gt;");
    assert_eq!(clean(&fine).as_deref(), Ok(fine.as_str()));
    for (attack, want) in [
        (format!("a<img alt=b src=https://a.org/x.png>c<img src=x>d{}", image("e")), format!("acd{}", image("e"))),
        (format!("<img src=\"{IMAGE}\" loading=eager srcset=x onload=x>"), format!("<img src=\"{IMAGE}\">")),
        (format!("<img alt=' src=\"{IMAGE}\"'>"), String::new()),
        ("<image src=x><p>&lt;img a</p>".to_owned(), "<p>&lt;img a</p>".to_owned()),
    ] {
        assert_eq!(clean(&attack), Ok(want), "{attack}");
    }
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
    const VOID: [&str; 3] = ["br", "hr", "img"];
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
            "img" => &["src", "alt", "loading"],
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
            if attribute == "src" && article_image::parse_address(value).is_none() {
                return Err(format!("image {value}"));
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
    let Ok(rendered) = render(&body, locale) else { return Ok(()) };
    let page = rendered.html;
    // La publication ne vérifie que les images de `cited` : aucune autre ne doit pouvoir s'afficher.
    let known: Vec<String> = cited(&body).unwrap_or_default().into_iter().map(address).collect();
    for shown in page.as_str().split("<img src=\"").skip(1) {
        prop_assert!(known.iter().any(|a| shown.starts_with(&format!("{a}\""))), "{shown} : {markdown}");
    }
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
        "![\"><script>x</script>](/media/0190a8f0-0000-7000-8000-00000000000a)",
        "![a\" onerror=x](/media/0190a8f0-0000-7000-8000-00000000000a \"\\\"onerror=x\")",
        "![a](/media/0190a8f0-0000-7000-8000-00000000000a\"onerror=x)",
        "<img src=/media/0190a8f0-0000-7000-8000-00000000000a onerror=x>",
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
                "&#8238;", "&#0;", "&lt;", "&quot;", "&#10;", "&nbsp;", "[a]: ", "صلاة", "é",
                "![a](/media/0190a8f0-0000-7000-8000-00000000000a)", "![a](&#47;media/0190a8f0-0000-7000-8000-00000000000b)", "![a](\\/media/0190a8f0-0000-7000-8000-00000000000a)",
                "/media/0190a8f0-0000-7000-8000-00000000000a", "0190a8f0-0000-7000-8000-00000000000b", "/media/", "![a][a]",
                "\u{200C}", "---\n", "<https://a.org>",
            ]).prop_map(str::to_owned),
            1 => "\\PC{0,6}",
        ], 0..60),
        rtl in any::<bool>(),
    ) {
        check(&parts.concat(), if rtl { "ar" } else { "fr" })?;
    }
}

/// P2-T3b, trouvé par le fuzzing : une adresse que la seconde barrière ne sait pas lire donnait un lien sans adresse, sans
/// le dire à l'auteur. C'est un lien refusé comme un autre.
#[test]
fn ac_p2_t3_link_the_cleaner_refuses_is_reported() -> TestResult {
    for url in ["https://y.0", "https://999.999.999.999/a", "https://example.org:99999", "https://xn--a.org"] {
        for markdown in [format!("[ici]({url})"), format!("<{url}>")] {
            let rendered = render(&ArticleBody::parse(&markdown)?, Locale::parse("fr")?)?;
            let page = rendered.html.as_str();
            assert!(!page.contains("<a"), "{markdown} : {page}");
            let label = if markdown.starts_with('<') { url } else { "ici" };
            assert!(page.contains(label), "{markdown} : {page}");
            assert_eq!(rendered.dropped, [Dropped::Link(label.to_owned())], "{markdown}");
        }
    }
    Ok(())
}

#[test]
fn ac_p1_t22_phone_number_isolated_in_an_article() {
    let body = ArticleBody::parse("اتصل على +33 6 12 34 56 78 أو `0612345678`").unwrap();
    let html = render(&body, Locale::parse("ar").unwrap()).unwrap().html;
    let html = html.as_str();
    assert!(html.contains("<span dir=\"ltr\">+33 6 12 34 56 78</span>"), "{html}");
    assert!(html.contains("<code dir=\"ltr\"><span dir=\"ltr\">0612345678</span></code>"), "{html}");
}
