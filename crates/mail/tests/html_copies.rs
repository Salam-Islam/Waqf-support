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

/// Profondeur de l'arbre réellement construit, balises que l'application retire comprises.
fn real_depth(html: &str) -> usize {
    let elements = [
        "a",
        "address",
        "b",
        "big",
        "blockquote",
        "button",
        "caption",
        "center",
        "code",
        "dd",
        "div",
        "em",
        "font",
        "form",
        "h1",
        "h2",
        "i",
        "li",
        "marquee",
        "math",
        "mi",
        "nobr",
        "o:p",
        "object",
        "option",
        "rb",
        "rp",
        "rtc",
        "dialog",
        "p",
        "pre",
        "rt",
        "ruby",
        "s",
        "small",
        "span",
        "strike",
        "strong",
        "svg",
        "table",
        "tbody",
        "td",
        "th",
        "tr",
        "tt",
        "u",
        "ul",
    ];
    let out = Builder::empty().tags(HashSet::from(elements)).link_rel(None).clean(html).to_string();
    let (mut depth, mut deepest) = (0_usize, 0);
    for tag in out.split('<').skip(1) {
        depth = if tag.starts_with('/') { depth.saturating_sub(1) } else { depth + 1 };
        deepest = deepest.max(depth);
    }
    deepest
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
        ("<a><a></a></a>x", 1 + 9),
        // Le premier `<a>`, déplacé, est fermé quand même : seul le `<i>` reste.
        ("<a><i></a><b><a></a></b>x", 1 + 8 * 2 + 1 + 2 + 1),
        // Lu d'un coup : ce qui était ouvert n'entre que dans une liste de choix, ce qui s'ouvre dedans n'en sort pas.
        ("<b><object>x</object>", 1),
        ("<b><object>x</object>y", 2),
        ("<object><i>x</object>y", 1),
        ("<b><select><option>x</select>", 6),
        ("<b><svg><g><g>x</g></g></svg>", 1),
        ("<b><svg/>x", 2),
        ("<b><object><!--x--></object>", 1),
        ("<b><i><object></b></object>", 3),
        ("<svg><title>x</title></svg><b>x", 1),
        ("<b><object></i><i>x</object>", 2),
        ("<b><object><table></table></object>", 2),
        ("<b><svg><p></p></svg>", 2),
        ("<b><svg><span></span></svg>", 2),
        // Le `<b>` fermé entre deux `<a>` n'empêche pas de fermer le premier.
        ("<a><b></b><a>x", 1 + 1 + 9 + 1),
        // Sinon tout reste compté : la balise, puis chaque morceau.
        ("<b><svg><desc>x</desc></svg>", 3),
        // Contenu brut : une balise à l'intérieur n'en est pas une.
        ("<b><style><style></style>x", 1 + 1),
        ("<b><script><i></script>x", 1 + 1),
    ] {
        assert_eq!(copied_bytes(html), copies * one, "{html}");
    }
    // `<nobr>` ferme aussi le précédent, mais sans certitude : il reste compté, et ce qui l'entoure n'est plus équilibré.
    assert_eq!(copied_bytes("<nobr><nobr></nobr></nobr>x"), (1 + 9 + 8 + 1) * (one + 3));
    let displaced = 1 + 8 * 2 + 2 + 3 + 9 * 3 + 8 * 3 + 2;
    assert_eq!(
        copied_bytes("<nobr><i></nobr><b><nobr></nobr></b>x"),
        displaced * one + 3 * (1 + 8 + 1 + 1 + 9 + 8 + 1)
    );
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
        assert_eq!(cost(&format!("{html}x")), Cost { copied_bytes, depth: 3, attributes }, "{html}");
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

/// Profondeur exacte de petits documents : les éléments ouverts, trois de plus par tableau, un par balise de mise en forme
/// qui peut être rouverte, et un pour le `<p>` d'un `</p>` seul.
#[test]
fn ac_p1_t6_exact_depth_of_small_documents() {
    for (html, depth) in [
        ("x", 1),
        ("<div></div><div>", 2),
        ("<div><div>", 3),
        ("<div><span></div><div>", 3),
        ("<p><span><p>", 3),
        ("<p><div>", 2),
        ("<p><button><p>", 4),
        ("<p><table><td><p>", 7),
        ("<p><hr><p>", 2),
        ("<li><div><li>", 3),
        ("<li><ul><li>", 4),
        ("<li><dd><li>", 4),
        ("<ul><li></ul><li>", 3),
        ("<li><ul></li><li>", 4),
        ("<dl><dt><dl></dt>", 4),
        ("<h1><h2>", 2),
        ("<h1><b>x<h2>", 5),
        ("<h1><div></h2><h1>", 3),
        ("<h1><span><h2></h2></h1><h1>", 4),
        ("<button><span><button>", 3),
        ("<table><td><button><table><td><button>", 13),
        ("<form><form>", 2),
        ("<form></form><form>", 2),
        ("<form><p></form><form>", 3),
        ("<form><div></form></div><div>", 4),
        ("<div><form></div><form></form><form>", 3),
        ("<table><form><td>", 6),
        ("<form><table><td></form></td></table><form>", 7),
        ("<b><form>x</form><div>", 5),
        ("<table>", 5),
        ("<table><tr><td></table><div>", 6),
        ("<table><td><td>", 6),
        ("<table><tr><td><div><tr>", 7),
        ("<table><tr><div></tr>", 7),
        ("<table><div></tr><div>", 7),
        ("<table><tbody></tbody><tr>", 6),
        ("<table><td></td></table><table>", 6),
        ("<table><table>", 9),
        ("<table><td><table>", 10),
        ("<td>", 1),
        ("<table><td><div></td><td>", 7),
        ("<table><caption><div></caption><td>", 7),
        ("</tr><div>", 2),
        ("<table><td></tbody></table><div></div><div>", 7),
        ("<ruby><rt>a<rp>b<rt>", 3),
        ("<rt><rt>", 3),
        ("<ruby><p><rt></p><rt>", 5),
        ("<ruby><rt></rt></ruby><ruby><rt>", 3),
        ("<ruby><span></span><rt><rt>", 3),
        ("<a><ruby><a></a><rt><rt><rt>", 6),
        ("<rtc><div></div><div></div>", 3),
        ("<dialog><p><p>", 3),
        ("<p><dialog><p><dialog><p>", 6),
        ("<table><col><div></div><div></div>", 6),
        ("<b></b><b>", 3),
        ("<p><b>x<p><b>x", 5),
        ("<p><b><p><b><p><b><p><b><p><b>", 7),
        ("<table><td><b><b><td><b>", 10),
        ("<b><b><b><b><b>", 11),
        ("<svg><td><td>", 4),
        ("<object><b><b><b><b><b>", 12),
        ("<applet><table><td>", 7),
        ("<svg></svg>", 4),
        ("<div><svg><g/></svg>", 6),
        ("<object><div></object><div>", 4),
        ("<select><option></select>", 4),
        ("<svg><![x", 3),
        ("<p><xmp></xmp><p>", 2),
        ("<p><b><xmp></xmp>", 4),
        ("</p>", 1),
        ("<a><span></b></span><ruby><rt><rt>", 6),
        ("<span><ruby></span><rt><rt>", 5),
        ("<form><div></div></form><div><div>", 3),
        ("<form><div></form><div><div>", 5),
        ("<p><b></p><h1>x<h2><h3>", 5),
        ("<h1><col><h2><h3>", 4),
        ("<table><td><form></form><form>", 7),
        ("<table><form><table><td><form><form>", 13),
        ("<li><div></li><div><div>", 3),
    ] {
        assert_eq!(cost(html).depth, depth, "{html}");
    }
    // Répétés vingt fois : ce qui se ferme ne s'accumule pas, ce qui suit une balise d'effet incertain peut rester.
    for (before, piece, depth) in [
        ("", "<table><td><table></table></table>", 10),
        ("", "<table></tr></table>", 5),
        ("<table><form>", "<div></div>", 7),
        ("<table>", "<td><b></td>", 8),
        ("<table><tr><td></tr></table>", "<div>", 21),
        ("<table><td><div></td>", "<div>", 25),
        ("<dialog>", "<div><li></li></div>", 23),
    ] {
        let html = format!("{before}{}", piece.repeat(20));
        assert_eq!(cost(&html).depth, depth, "{before}{piece}");
    }
    // Le `</font>` a pu fermer le premier titre à travers `<a>` : il ne sert plus de repère.
    let crossed = "<h1><font><p><b></p><a></font><h1></h1>x</h1>";
    assert_eq!(cost(&crossed.repeat(20)).depth, 122);
    // Une mise en forme oubliée ne reste ouverte que si un texte l'a rouverte hors du paragraphe ; un commentaire, non.
    for (piece, depth) in [("<p><b></p><!--x-->", 7), ("<p><b></p></>", 7), ("<p><b></p>< ", 23), ("<p><b></p>x", 23)] {
        assert_eq!(cost(&piece.repeat(20)).depth, depth, "{piece}");
    }
}

/// La lecture s'arrête dès qu'une limite est dépassée, pas avant.
#[test]
fn ac_p1_t6_cost_stops_past_the_limits() {
    assert_eq!(cost(&"<div>".repeat(10_000)).depth, limits::EMAIL_HTML_MAX_DEPTH + 1);
    // Une copie de cette balise coûte 1 024 octets : la limite est atteinte juste, puis dépassée par le `<br>` suivant.
    let tag = format!("<b {}>", "c".repeat(568));
    assert_eq!(copied_bytes(&format!("{tag}x")), 1024);
    let limit = limits::EMAIL_HTML_MAX_COPIED_KIB * 1024;
    assert_eq!(copied_bytes(&format!("{tag}{}", "<br>".repeat(limit / 1024 + 50))), limit + 1024);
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
    let mut refused = Vec::new();
    let numbered =
        |piece: &str, times: usize| -> String { (0..times).map(|i| piece.replace('#', &i.to_string())).collect() };
    let opaque = |before: &str| format!("{before}{}", numbered("<p><b>Titre #</b> texte</p>", 2_000));
    for (name, html) in [
        ("après svg", opaque("<svg width=10><path d=\"M0 0\"/><g><title>x</title></g></svg>")),
        ("après math", opaque("<math><mi>x</mi><mo>=</mo></math>")),
        ("après svg vide", opaque("<svg/>")),
        ("après object", opaque("<object><param><p><b>x</object>")),
        ("après applet", opaque("<applet>x</applet>")),
        ("après marquee", opaque("<marquee><font color=red><b>x</b></font></marquee>")),
        ("après template", opaque("<template><div>x</div></template>")),
        ("après select", opaque("<select><option>a<option>b</option></select>")),
        ("objets", format!("{}{}", "<div><object><p>x</object></div>".repeat(40), "<p>t</p>".repeat(3_000))),
        ("dessins", "<p><b>a</b><svg><path/><g></g></svg></p>".repeat(1_500)),
        (
            "liens croisés",
            numbered("<p><a href=\"https://example.org/page/#\"><font color=\"blue\">lien #</a></font></p>", 1_000),
        ),
        ("liens jamais fermés", numbered("<li><a href=\"https://example.org/page/#\">lien #", 1_000)),
        (
            "liens après svg",
            format!("<svg></svg>{}", numbered("<p><a href=\"https://example.org/page/#\">lien #</a></p>", 1_000)),
        ),
        ("span dans un bloc", "<div><span>x</div>".repeat(3_100)),
        ("définitions", format!("<dl>{}", "<dt>a<dd>b".repeat(1_600))),
        ("paragraphes", "<p><span>Salam<br>".repeat(3_100)),
        ("liens d'une liste", format!("<ul>{}", "<li><a href=https://example.org>lien".repeat(3_100))),
        ("lignes de tableau", format!("<table>{}</table>", row.repeat(1_600))),
        ("lignes sans fermeture", format!("<table>{}", "<tr><td><div>a<th><span>b".repeat(1_600))),
        ("titres", "<h2><span>Titre</h2><ul><li><span>x</ul>".repeat(1_600)),
        // Mille fois : au-delà, les trois copies permises par la norme dépassent `EMAIL_HTML_MAX_TAGS` à la sortie.
        ("police oubliée", "<p><font face=Arial>Salam<br>".repeat(1_000)),
        ("gras oublié", "<p><b>a</p>".repeat(1_000)),
        ("gras oublié dans un bloc", "<div><b>Nom :</div>".repeat(1_000)),
        ("gras oublié dans une liste", format!("<ul>{}", "<li><b>item".repeat(1_000))),
        ("fermetures croisées", "<p><a href=x>l<b>g</a>h</b>".repeat(500)),
        ("boutons", "<div><button>ok</button></div>".repeat(3_100)),
        ("formulaires", "<div><form><input></form></div>".repeat(3_100)),
        ("formulaires jamais fermés", "<div><form><p>x</div>".repeat(3_100)),
        ("titres jamais fermés", "<h2>Titre<p>texte".repeat(3_100)),
        ("ruby", "<ruby>漢<rt>kan</rt></ruby>".repeat(3_100)),
        ("ruby sans fermeture", "<p><ruby>漢<rp>(<rt>kan<rp>)</ruby>".repeat(3_100)),
    ] {
        if cost(&html).depth >= 50 || !matches!(sanitize(&html), Sanitized::Clean { .. }) {
            refused.push(format!("{name} : {:?}", cost(&html)));
        }
    }
    assert!(refused.is_empty(), "{refused:#?}");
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
        "rb",
        "rp",
        "rtc",
        "dialog",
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
        "<svg/>",
        "<svg><path/><g>x</g></svg>",
        "<svg><title>x</title></svg>",
        "<svg></p></svg>",
        "<svg></br></svg>",
        "<svg><p></svg>",
        "<svg><g></svg>",
        "<svg a=b/>x</svg>",
        "<math><mi>x</mi></math>",
        "<object><p>x</object>",
        "<object><b class=kK>x</object>",
        "<object></b></object>",
        "<object></form><p></object>",
        "<object><tr></object>",
        "<template><p>x</template>",
        "<template><i class=kK></template>",
        "<select><option>x<option>y</select>",
        "<select><b class=kK></select>",
        "<a class=kK><font class=kK>x</a></font>",
        "<a class=kK><b class=kK><p>x</a>x</b></p>",
        "<a class=kK><div><div><div><div><div><div><div>x</a>",
        "<a class=kK><div><div><div><div><div><div><div><div>x</a>",
        "<li><a class=kK>x",
        "<td><a class=kK>x",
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
        "td", "caption", "colgroup", "object", "svg", "template", "select", "marquee", "math", "path", "mi", "a",
        "form", "button", "h1", "dd", "option", "ruby", "rt", "rp",
    ];
    let leaf = prop_oneof![4 => Just("x".to_owned()), 3 => piece(), 1 => Just("<br>".to_owned())];
    leaf.prop_recursive(6, 40, 5, move |inner| {
        (prop::sample::select(names.clone()), any::<bool>(), prop::collection::vec(inner, 0..5)).prop_map(
            |(e, same, inside)| format!("<{e} class={}>{}</{e}>", if same { "k0" } else { "kK" }, inside.concat()),
        )
    })
}

/// Liens croisés et éléments à contenu simple, sans rien qui rende toute la suite incertaine.
fn links() -> impl Strategy<Value = String> {
    let pieces = [
        "<a class=kK>",
        "<a class=kK>",
        "<a class=k0>",
        "</a>",
        "</a>",
        "<b class=kK>",
        "<b class=k0>",
        "</b>",
        "<font class=kK>",
        "</font>",
        "<nobr class=kK>",
        "</nobr>",
        "<p>",
        "</p>",
        "<div>",
        "<div><div><div>",
        "</div>",
        "<li>",
        "<h1>",
        "</h1>",
        "<form>",
        "</form>",
        "<button>",
        "<table>",
        "<tr>",
        "<td>",
        "</td>",
        "</tr>",
        "</table>",
        "x",
        "x",
        "x",
        "<object><p>x<b class=kK><li>y</object>",
        "<object><a class=kK>x</b></p></object>",
        "<marquee><font class=kK>x</marquee>",
        "<template></b><p>x</template>",
        "<select><option>x<optgroup><option>y</select>",
        "<select><option>x<option>y</option>z</select>",
        "<svg><path/><g><a>x</a></g></svg>",
        "<svg><title>x</title></svg>",
        "<math><mi>x</mi><mrow></mrow></math>",
        "<svg/>",
    ];
    prop::collection::vec(prop::sample::select(pieces.to_vec()), 1..16).prop_map(|pieces| pieces.concat())
}

/// Des morceaux au hasard, avec un numéro unique par balise.
fn document() -> impl Strategy<Value = String> {
    let any_parts = prop::collection::vec(prop_oneof![2 => piece(), 3 => tree()], 0..14);
    let parts = prop_oneof![2 => any_parts, 1 => links().prop_map(|part| vec![part])];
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

    /// La profondeur annoncée ne manque aucun élément, même répétée vingt fois (un oubli par répétition se verrait).
    /// Sans tolérance : les `<tbody>`, `<tr>` et `<td>` que l'analyse ajoute sont comptés d'avance, trois par tableau.
    #[test]
    fn prop_p1_t6_depth_never_underestimated(html in document()) {
        let html = html.repeat(20);
        let (real, counted) = (real_depth(&html), cost(&html).depth);
        prop_assert!(real <= counted, "{} imbriqués, {} comptés : {}", real, counted, html);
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
