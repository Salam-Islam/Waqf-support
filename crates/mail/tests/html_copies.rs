//! Audit du 22 déc. 2026 (E2) : `mail::html_copies` majore ce que l'analyse HTML5 recopie. Le majorant est comparé à
//! l'analyseur réel (`ammonia`, donc html5ever), qui dit combien d'éléments de mise en forme sortent vraiment.

use std::collections::{HashMap, HashSet};

use ammonia::Builder;
use domain::limits;
use mail::html::{Sanitized, sanitize};
use mail::html_copies::{Cost, cost};
use proptest::prelude::*;

const FORMATTING: [&str; 14] =
    ["a", "nobr", "b", "big", "code", "em", "font", "i", "s", "small", "strike", "strong", "tt", "u"];

fn copied_bytes(html: &str) -> usize {
    cost(html).copied_bytes
}

/// Éléments recopiés par l'analyse réelle. Chaque balise de mise en forme de `html` porte une classe `kN`, sans
/// guillemets : la sortie l'écrit `class="kN"` une fois par élément ; ce qui dépasse les balises écrites est recopié.
fn real_copies(html: &str) -> usize {
    let out = Builder::empty()
        .tags(FORMATTING.into_iter().collect())
        .generic_attributes(HashSet::from(["class"]))
        .link_rel(None)
        .clean(html)
        .to_string();
    let count = |text: &str, before: &str| {
        let mut seen: HashMap<usize, usize> = HashMap::new();
        for part in text.split(before).skip(1) {
            let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
            *seen.entry(digits.parse().unwrap_or(0)).or_default() += 1;
        }
        seen
    };
    let written = count(html, " class=k");
    count(&out, " class=\"k").iter().map(|(k, n)| n.saturating_sub(written.get(k).copied().unwrap_or(0))).sum()
}

/// Le majorant couvre les éléments réellement recopiés, à 384 octets au moins chacun.
fn covered(html: &str) -> Result<(), String> {
    let (real, bound) = (real_copies(html), copied_bytes(html));
    if real.saturating_mul(384) <= bound { Ok(()) } else { Err(format!("{real} copies, majorant {bound} : {html}")) }
}

/// Une fermeture qui n'en est pas une ne fait pas baisser le compte : ces formes donnent toutes `n²` éléments et
/// passaient sous une borne « ouvertes moins fermées ».
#[test]
fn ac_p1_t6_fake_closing_tags_do_not_hide_copies() {
    let blocks = "<div>".repeat(9);
    let shapes: [(&str, String); 14] = [
        ("rien", String::new()),
        ("commentaire", "<!-- </b> -->".into()),
        ("fin de commentaire", "<!-- --!> <!-- </b> -->".into()),
        ("attribut", "<br title='</b>'>".into()),
        ("attribut sans guillemet", "<br title=x\"></b \"y>".replace("x\">", "\">")),
        ("script", "<script></b></script>".into()),
        ("style", "<style></b></style x>".into()),
        ("titre", "<title></b></title>".into()),
        ("cellule", "<table><tr><td></b></td></tr></table>".into()),
        ("légende", "<table><caption></b></caption></table>".into()),
        ("objet", "<object></b></object>".into()),
        ("neuf blocs", format!("{blocks}</b>")),
        ("autre nom", "</big></bb></b\u{1}>".into()),
        ("svg", "<svg><title></b></title></svg>".into()),
    ];
    for (name, between) in shapes {
        let html = |n: usize| {
            let opened: String = (0..n).map(|i| format!("<b class=k{i}>{between}")).collect();
            // Selon la forme, c'est le premier paragraphe ou un bloc refermé qui laisse les balises ouvertes derrière lui.
            let blocks = "</div>".repeat(opened.matches("<div>").count() + 1);
            let shapes = [format!("<p>{opened}"), format!("<div>{opened}{blocks}")];
            shapes.map(|opened| format!("{opened}{}", "<p>y".repeat(n)))
        };
        let [first, second] = html(40);
        let (small, chosen) = if real_copies(&first) > real_copies(&second) { (first, 0) } else { (second, 1) };
        assert!(real_copies(&small) > 40 * 20, "{name} : {} copies seulement", real_copies(&small));
        assert_eq!(covered(&small), Ok(()), "{name}");
        let large = html(900);
        assert!(large.get(chosen).is_some_and(|html| sanitize(html) == Sanitized::TooLarge), "{name}");
    }
}

/// Des fermetures régulières en apparence, qui agissent sur une balise plus ancienne du même nom et la recopient.
#[test]
fn ac_p1_t6_displaced_closing_tags_are_counted() {
    let left_open = "<p><b class=k0><i class=k1><u class=k2><div>";
    for repeated in [
        // De quatre balises identiques, la plus ancienne est oubliée ; le bloc la ferme avant sa balise fermante.
        "<p><b class=k9><b class=k9><b class=k9><b class=k9></b></b></b><div></div></b></p>",
        // Un tableau dans un tableau ferme celui qui l'entoure, et la cellule avec lui.
        "<table><tr><td><b class=k9><table><table></table></table></b></td></tr></table>",
        "<table><tr><td><p><b class=k9><td></td></b>",
        "<table><b class=k9><tr></tr>x<p></p></b></table>",
        "<a class=k9><p>x</a></p>",
        "<nobr class=k9><div>x<nobr class=k8>y</nobr></div>",
    ] {
        for times in 1..12 {
            let html = format!("{left_open}{}", repeated.repeat(times));
            assert_eq!(covered(&html), Ok(()));
        }
    }
}

/// Valeurs exactes sur de petits documents. Une copie de `<b>`, `<i>` ou `<a>` coûte 384 octets, sa longueur jusqu'au
/// `>` (2), et 5 pour ce `>` ; un attribut 64 de plus.
#[test]
fn ac_p1_t6_exact_cost_of_small_documents() {
    let one = 384 + 2 + 5;
    for (html, copies) in [
        // Rien n'est recopié sans texte ni balise après ; un texte ou un commentaire recopie ce qui est ouvert.
        ("<b>", 0),
        ("<b>x", 1),
        ("<b></b>x", 0),
        ("<b><!--x-->", 1),
        ("<b><!--x-->y", 2),
        ("<b></>", 1),
        ("<b><![x]>", 1),
        ("<b><b>x", 1 + 2),
        // Une fermeture sans effet ne change rien ; croisée (huit tours), elle laisse tout ouvert.
        ("<b></img></b>x", 0),
        ("<b><i></b></i>x", 1 + 8 * 2 + 8 * 2 + 2),
        // Un second `<a>` ferme de force le premier : neuf tours, et la fermeture du premier n'est plus certaine.
        ("<i><a></a>x", 1 + 1),
        ("<a><a>", 1 + 9),
        ("<a><a></a></a>x", 1 + 9 + 8 + 1),
        // Le premier `<a>` est déjà déplacé : le second ne déséquilibre pas le `<b>` qui l'entoure, seulement douteux.
        ("<a><i></a><b><a></a></b>x", 1 + 8 * 2 + 2 + 3 + 9 * 3 + 8 * 3 + 2),
        // Contenu brut : une balise à l'intérieur n'en est pas une.
        ("<b><style><style></style>x", 1 + 1),
        ("<b><script><i></script>x", 1 + 1),
    ] {
        assert_eq!(copied_bytes(html), copies * one, "{html}");
    }
}

/// Attributs comptés comme l'analyse les lit, et leur coût dans une copie.
#[test]
fn ac_p1_t6_exact_attributes() {
    for (html, attributes, escaped) in [
        ("<b a b>", 2, 1),
        ("<b a/c>", 2, 1),
        ("<b a =x y>", 2, 1),
        ("<b a= \"x y\">", 1, 3),
        ("<b a=xy\"z w\">", 2, 3),
        ("<b a=x c>", 2, 1),
        ("<b a='&<'>", 1, 3),
    ] {
        let copied_bytes = 384 + 64 * attributes + html.len() - 1 + 5 * escaped;
        assert_eq!(cost(&format!("{html}x")), Cost { copied_bytes, attributes }, "{html}");
    }
}

/// Quand on ne sait plus où commencent les balises, chaque `<` est compté comme la mise en forme la plus chère.
#[test]
fn ac_p1_t6_exact_cost_when_giving_up() {
    // `<![x a`, sept caractères avec l'espace finale : une balise, deux attributs possibles.
    assert_eq!(copied_bytes("<svg><![x a "), (384 + 2 * 64 + 7 * 6) * 12);
    assert_eq!(copied_bytes("<svg><![<a "), (2 * 384 + 64 + 6 * 6) * 23);
    for (spaces, attributes) in [(1, 0), (8_192, 0), (8_193, 8_193)] {
        assert_eq!(cost(&format!("<svg><![{}", " ".repeat(spaces))).attributes, attributes, "{spaces}");
    }
}

/// Le majorant lit le HTML une seule fois : ni commentaires, ni balises mal fermées, ni contenus bruts ne le ralentissent.
#[test]
fn ac_p1_t6_copies_counted_in_linear_time() {
    for piece in
        ["<!-- --!>", "<!-- -->", "<style></style>", "<b x='", "<script></script>", "<table><b>", "</b>", "<a><i>"]
    {
        let html = piece.repeat(limits::EMAIL_HTML_MAX_KIB * 1024 / piece.len());
        let started = std::time::Instant::now();
        let _ = copied_bytes(&html);
        assert!(started.elapsed().as_secs() < 5, "{piece} : {:?}", started.elapsed());
    }
}

/// Un email ordinaire garde sa mise en forme : infolettre en tableaux imbriqués, long fil cité, texte de traitement de
/// texte, balises oubliées çà et là. Aux tailles les plus grandes admises, ou presque.
#[test]
fn ac_p1_t6_real_layouts_stay_accepted() {
    let style =
        "font-family:Arial,Helvetica,sans-serif;font-size:14px;line-height:20px;color:#1a1a1a;text-decoration:none";
    let button = format!(
        "<table role=\"presentation\" width=\"100%\"><tr><td align=\"center\" style=\"{style}\"><a href=\"https://news.example.org/c?u=0123456789abcdef0123456789abcdef&amp;id=42\" target=\"_blank\" style=\"{style}\">\
         <table><tbody><tr><td><img src=\"https://news.example.org/i.png\" alt=\"\"><br><b>Lire la suite</b></td></tr></tbody></table></a></td></tr></table>\n"
    );
    let newsletter = format!(
        "<!doctype html><html><head><title>Lettre</title><style>a{{color:red}}</style></head><body><!--[if mso]><table><tr><td><![endif]-->\
         <a name=\"haut\"><table><tr><td>{}</td></tr></table></body></html>",
        button.repeat(640)
    );
    let reply = format!(
        "<div class=\"gmail_quote\"><div dir=\"ltr\">Le 3 d&eacute;c., Nadia a &eacute;crit&nbsp;:<br></div>\
         <blockquote style=\"margin:0 0 0 .8ex\"><div><font face=\"Arial\" size=\"2\"><span style=\"{style}\">Salam,<div><br></div>\
         <div>L'&eacute;cran <b>est <i>noir</i></b> depuis <u>hier</u>.</div><p>Merci</p></span></font></div>"
    );
    let thread = format!("{}{}", reply.repeat(380), "</blockquote></div>".repeat(380));
    let word = "<p class=\"MsoNormal\"><b><span lang=\"FR\" style=\"font-size:11.0pt\">Objet&nbsp;: <o:p></o:p></span></b></p>\n\
                <ul><li><a href=\"https://example.org\"><span style='color:blue'>lien</span></a><o:p></o:p></li></ul>\n"
        .repeat(1_050);
    // `<font>` jamais fermé : fréquent dans les vieux logiciels.
    let careless =
        format!("<font face=\"Verdana\" size=\"2\">{}", "<p>Salam<br>La <b>mosqu&eacute;e</b><p>Merci".repeat(2_500));
    for (name, html) in [("infolettre", newsletter), ("fil", thread), ("Word", word), ("oublis", careless)] {
        assert_eq!(covered(&html).map_err(|_| name), Ok(()));
        let share = copied_bytes(&html) / 1024 * 100 / limits::EMAIL_HTML_MAX_COPIED_KIB;
        eprintln!("{name} : {} Kio, {} balises, {share} % de la borne", html.len() / 1024, html.matches('<').count());
        assert!(share < 20 && html.matches('<').count() > 9_000, "{name} : {share} %");
        assert!(matches!(sanitize(&html), Sanitized::Clean { .. }), "{name}");
    }
    // Balises oubliées dans un bloc qui se ferme, ou fermées d'office par la suivante : rien ne s'imbrique vraiment.
    let row = "<tr><td><div><font face=a>texte</div></td></tr>";
    for (name, html) in [
        ("span dans un bloc", "<div><span>x</div>".repeat(3_100)),
        ("définitions", format!("<dl>{}", "<dt>a<dd>b".repeat(1_600))),
        ("paragraphes", "<p><span>Salam<br>".repeat(3_100)),
        ("liens d'une liste", format!("<ul>{}", "<li><a href=https://example.org>lien".repeat(3_100))),
        ("lignes de tableau", format!("<table>{}</table>", row.repeat(1_600))),
        ("lignes sans fermeture", format!("<table>{}", "<tr><td><div>a<th><span>b".repeat(1_600))),
        ("titres", "<h2><span>Titre</h2><ul><li><span>x</ul>".repeat(1_600)),
    ] {
        assert!(matches!(sanitize(&html), Sanitized::Clean { .. }), "{name}");
    }
}

/// Un morceau de HTML hostile ; `K` y est remplacé par un numéro unique.
fn piece() -> impl Strategy<Value = String> {
    let element = prop::sample::select(vec![
        "p",
        "div",
        "li",
        "ul",
        "dd",
        "h1",
        "h2",
        "span",
        "o:p",
        "form",
        "button",
        "option",
        "ruby",
        "rt",
        "pre",
        "center",
        "table",
        "table",
        "tbody",
        "tr",
        "tr",
        "td",
        "td",
        "th",
        "caption",
        "colgroup",
        "address",
        "blockquote",
    ]);
    let rare = prop::sample::select(vec![
        "<br>",
        "<hr>",
        "<img src=x>",
        "<input>",
        "<col>",
        "</br>",
        "</hr>",
        "<body>",
        "</body>",
        "</html>",
        "<head>",
        "</p>",
        "<!-- </b> -->",
        "<!-->",
        "<!--->",
        "<!--",
        "-->",
        "--!>",
        "<!x </b>>",
        "<?</b>>",
        "</ </b>>",
        "<",
        ">",
        "\"",
        "'",
        "<br title='</b>'>",
        "<br title=\"></a>\">",
        "<br =\"</b>\">",
        "<b\u{1}>",
        "<style></b></style>",
        "<script><!--</script>",
        "<script><!--<script></b></script>",
        "<title></b></title >",
        "<textarea></a>",
        "</textarea>",
        "<noscript>",
        "</noscript>",
        "<object>",
        "</object>",
        "<marquee>",
        "</marquee>",
        "<template>",
        "</template>",
        "<select>",
        "</select>",
        "<svg>",
        "</svg>",
        "<svg><title>",
        "<math><mi>",
        "</math>",
        "<![CDATA[",
        "]]>",
        "<xmp>",
        "</xmp>",
        "<plaintext>",
        "x",
        "x",
        "x",
        " ",
        "\0",
    ]);
    let formatting = || prop::sample::select(vec!["a", "a", "b", "b", "b", "i", "font", "nobr", "u"]);
    prop_oneof![
        5 => element.clone().prop_map(|e| format!("<{e}>")),
        5 => element.prop_map(|e| format!("</{e}>")),
        6 => formatting().prop_map(|f| format!("<{f} class=kK>")),
        1 => formatting().prop_map(|f| format!("<{f} title='>' class=kK/>")),
        2 => formatting().prop_map(|f| format!("<{f} class=k0>")),
        5 => formatting().prop_map(|f| format!("</{f}>")),
        3 => rare.prop_map(str::to_owned),
        3 => Just("x".to_owned()),
    ]
}

/// Des arbres surtout équilibrés (c'est là que le compte baisse), avec quelques morceaux quelconques au milieu.
fn tree() -> impl Strategy<Value = String> {
    let names = vec![
        "a", "b", "b", "i", "font", "nobr", "p", "div", "li", "span", "table", "table", "tbody", "tr", "tr", "td",
        "td", "caption", "colgroup", "form", "button", "h1", "dd", "option",
    ];
    let leaf = prop_oneof![4 => Just("x".to_owned()), 3 => piece(), 1 => Just("<br>".to_owned())];
    leaf.prop_recursive(6, 40, 5, move |inner| {
        (prop::sample::select(names.clone()), any::<bool>(), prop::collection::vec(inner, 0..5)).prop_map(
            |(e, same, inside)| format!("<{e} class={}>{}</{e}>", if same { "k0" } else { "kK" }, inside.concat()),
        )
    })
}

/// Des morceaux au hasard, avec un numéro unique par balise.
fn document() -> impl Strategy<Value = String> {
    let parts = prop::collection::vec(prop_oneof![2 => piece(), 3 => tree()], 0..14);
    (parts, 0_usize..12, any::<bool>()).prop_map(|(parts, paragraphs, first)| {
        let mut html = String::from(if first { "<p>" } else { "" });
        for (n, part) in parts.concat().split("kK").enumerate() {
            if n > 0 {
                html.push_str(&format!("k{n}"));
            }
            html.push_str(part);
        }
        html + &"<p>y".repeat(paragraphs)
    })
}

proptest! {
    #![proptest_config(ProptestConfig { max_shrink_iters: 20_000, ..ProptestConfig::default() })]

    /// Jamais moins que l'analyse réelle, quel que soit le HTML. Second contrôle, plus fin : un paragraphe de plus à la
    /// fin recopie exactement ce qui est encore ouvert ; le majorant le compte deux fois (la balise, puis son texte).
    #[test]
    fn prop_p1_t6_copies_never_underestimated(html in document()) {
        prop_assert_eq!(covered(&html), Ok(()));
        let [before, after] = [3, 4].map(|n| format!("{html}{}", "<p>y".repeat(n)));
        let still_open = real_copies(&after).saturating_sub(real_copies(&before));
        let counted = copied_bytes(&after).saturating_sub(copied_bytes(&before));
        prop_assert!(still_open * 384 * 2 <= counted, "{} ouvertes, {} comptés : {}", still_open, counted, html);
    }

    /// Ce que `sanitize` accepte, il l'accepte encore à l'affichage, sans rien y changer.
    #[test]
    fn prop_p1_t6_clean_html_is_stable(html in document(), times in 1_usize..40) {
        if let Sanitized::Clean { html: once, .. } = sanitize(&html.repeat(times)) {
            let again = sanitize(once.as_str());
            prop_assert!(matches!(&again, Sanitized::Clean { html, .. } if *html == once), "{}", html);
        }
    }
}
