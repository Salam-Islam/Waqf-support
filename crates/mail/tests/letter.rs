//! P1-T23c : lecture d'un email mis en page (`mail::letter`). Exemples inventés.

use domain::richtext::{Block, Inline};
use mail::html::{Sanitized, sanitize};
use mail::letter::blocks;
use proptest::prelude::*;

/// Écriture courte : `**gras**`, `[site](adresse)`, `- ` et `1. ` pour les listes, une ligne vide entre deux blocs.
fn written(blocks: &[Block]) -> String {
    let line = |line: &Vec<Inline>| -> String {
        line.iter()
            .map(|part| match part {
                Inline::Text(text) => text.clone(),
                Inline::Bold(text) => format!("**{text}**"),
                Inline::Link(url) => format!("<{url}>"),
                Inline::Named { label, url } => format!("[{label}]({url})"),
            })
            .collect()
    };
    let block = |block: &Block| match block {
        Block::Paragraph(lines) => lines.iter().map(line).collect::<Vec<_>>().join("\n"),
        Block::Bullets(lines) => lines.iter().map(|l| format!("- {}", line(l))).collect::<Vec<_>>().join("\n"),
        Block::Numbered(lines) => {
            lines.iter().enumerate().map(|(at, l)| format!("{}. {}", at + 1, line(l))).collect::<Vec<_>>().join("\n")
        }
    };
    blocks.iter().map(block).collect::<Vec<_>>().join("\n\n")
}

fn read(html: &str) -> String {
    let Sanitized::Clean { html, .. } = sanitize(html) else { return "refusé".to_owned() };
    written(&blocks(html.as_str(), true))
}

#[test]
fn ac_p1_t23_letter_reads_as_titles_lists_and_sites() {
    let suivi = "https://suivi.lettre.example/c";
    assert_eq!(
        read(include_str!("../../../fixtures/mail/letters/fr.html")),
        format!(
            "Le programme de la semaine

Association Exemple [suivi.lettre.example]({suivi}/0)

**Les cours reprennent samedi**

Salam aleykoum,

Voici ce qui vous attend cette semaine. Les places sont **limitées à 20 personnes**, pensez à vous inscrire.

- Cours d'arabe, **samedi 10 h**
- Atelier enfants, dimanche 14 h
- Repas partagé, dimanche soir

Je m'inscris [suivi.lettre.example]({suivi}/1?u=8f2c0b7d6e5a49318f2c0b7d6e5a4931&m=77120&r=aHR0cHM6Ly9leGVtcGxlLm9yZy9pbnNjcmlwdGlvbg)

**Le reçu de votre don**

Montant 20 €

Date 12 déc. 2026

Suivez-nous : Réseau [reseau.example](https://reseau.example/exemple) Vidéos [video.example](https://video.example/exemple)

Se désabonner [suivi.lettre.example]({suivi}/desabonnement?u=8f2c0b7d6e5a4931)"
        )
    );
    assert_eq!(
        read(include_str!("../../../fixtures/mail/letters/ar.html")),
        format!(
            "**برنامج الأسبوع**\n\nالسلام عليكم،\n\nتبدأ الدروس يوم **السبت** بعد صلاة العصر.\n\n1. درس اللغة العربية\n2. ورشة الأطفال\n\n\
             سجّل الآن [suivi.lettre.example]({suivi}/9?u=8f2c0b7d6e5a4931)"
        )
    );
}

/// Un libellé choisi par l'expéditeur n'est jamais cliquable : seul l'est le site où le lien mène vraiment.
#[test]
fn ac_p1_t23_letter_link_shows_where_it_goes() {
    for (html, expected) in [
        (
            "<a href=\"https://piege.example/x\">https://connu.example</a>",
            "https://connu.example [piege.example](https://piege.example/x)",
        ),
        // Un libellé qui n'est que le site n'est pas écrit deux fois.
        (
            "Voir <a href=\"https://connu.example/x\">https://Connu.example/</a>.",
            "Voir [connu.example](https://connu.example/x).",
        ),
        (
            "Voir <a href=\"http://connu.example/\">http://connu.example</a>",
            "Voir [connu.example](http://connu.example/)",
        ),
        // Adresse trompeuse : jamais cliquable, écrite en entier.
        (
            "<a href=\"https://connu.example@piege.example/\">https://connu.example</a> ici",
            "https://connu.example (\u{2066}https://connu.example@piege.example/\u{2069}) ici",
        ),
        ("<a href=\"HTTPS://b.example/l'heure\">Heure</a>", "Heure [b.example](https://b.example/l%27heure)"),
        // Le libellé est l'adresse elle-même, ou une adresse écrite sans balise.
        ("<a href=\"https://b.example/x\">https://b.example/x</a> a", "<https://b.example/x> a"),
        ("Voir (https://b.example/x), merci", "Voir (<https://b.example/x>), merci"),
        // Contrôle bidirectionnel écrit en entité.
        (
            "&#x202E;elpmaxe&#8238; <a href=\"https://b.example\">&#x2066;x</a>",
            "elpmaxe x [b.example](https://b.example)",
        ),
        (
            "<a href=\"https://b.example\"><ul><li>Samedi</li><li>Dimanche</li></ul></a>",
            "Samedi Dimanche [b.example](https://b.example)",
        ),
        ("a <img alt=\"image001.PNG\"> b <img alt=\"Plan.png vu\">", "a b Plan.png vu"),
        (
            "<a href=\"mailto:aide@connu.example?subject=x\">Écrire</a> ou",
            "Écrire (\u{2066}aide@connu.example\u{2069}) ou",
        ),
        ("<a href=\"mailto:aide@connu.example\">aide@connu.example</a>", "aide@connu.example"),
        ("a <a href=\"https://b.example\"> c <b>d</b> </a>e", "a **c d** [b.example](https://b.example) e"),
        ("a<a href=\"https://b.example\">c</a>e", "ac [b.example](https://b.example)e"),
        ("a <a href=\"https://b.example\"></a>e", "a e"),
        (
            "<a href=\"https://b.example\"><h2>Titre</h2><p>suite</p></a>",
            "**Titre suite** [b.example](https://b.example)",
        ),
        (
            "<a href=\"https://b.example\" title=\"x > y\"><img alt=\"a > &quot;b&quot;\"></a>",
            "a > \"b\" [b.example](https://b.example)",
        ),
    ] {
        assert_eq!(read(html), expected, "{html}");
    }
    // Un `>` écrit tel quel entre guillemets ne ferme pas la balise.
    assert_eq!(written(&blocks("<p title=\"x > y\">z</p>", true)), "z");
    let warned = blocks("<a href=\"https://b.example/long\">Ouvrir</a>", false);
    assert_eq!(written(&warned), "Ouvrir \u{2066}b.example\u{2069}");
}

#[test]
fn ac_p1_t23_letter_lines_and_lists() {
    for (html, expected) in [
        ("<div>a</div><div>b</div>", "a\nb"),
        ("a<br>b<br><br>c", "a\nb\n\nc"),
        ("<div>a</div><div><br></div><div>b</div>", "a\n\nb"),
        ("Sal<b>am</b> <i>à</i>\n tous", "Sal**am** à tous"),
        ("<b>a</b> <b>b</b>c", "**a b**c"),
        ("1 &lt; 2 &amp;lt; 3", "1 < 2 &lt; 3"),
        ("<ul><li><p>a</p><p>b</p></li><li></li><li>c</li></ul>d", "- a b\n- c\n\nd"),
        // Une liste coupée garde ses numéros : la suite n'est pas renumérotée depuis 1.
        ("<ol><li>a<ul><li>b</li></ul></li><li>c</li></ol>", "1. a\n\n- b\n\n2. c"),
        ("<ol><li>a</li></ol><ol><li>b</li><li>c</li></ol>", "1. a\n\n1. b\n2. c"),
        (
            "<table><tr><th>Ville</th><th>Heure</th></tr><tr><td>Ici</td><td>10 h</td></tr></table>",
            "**Ville Heure**\n\nIci 10 h",
        ),
        ("<ol><li>a<ol><li>b</li></ol></li><li>c</li></ol>", "1. a\n\n1. b\n\n2. c"),
        ("<p>Fajr <s>5 h 40 </s>6 h 10 <del>x</del>.</p>", "Fajr ~5 h 40~ 6 h 10 ~x~."),
        // Une cellule vide se voit sous des titres de colonnes ; dans une mise en page, elle ne sert qu'à espacer.
        (
            "<table><tr><th>Ville</th><th>Adhan</th><th>Iqama</th></tr><tr><td>Ici</td><td></td><td>6 h</td></tr></table>",
            "**Ville Adhan Iqama**\n\nIci – 6 h",
        ),
        ("<table><tr><td>a</td><td>&nbsp;</td><td>b</td></tr></table>", "a b"),
        ("<table><tr><th>A</th></tr></table><table><tr><td>a</td><td></td><td>b</td></tr></table>", "**A**\n\na b"),
        ("<img alt=\"Logo\"> a", "Logo a"),
        // Une longue adresse compte dans la ligne qu'une cellule continue.
        (
            "<table><tr><td>https://b.example/une-adresse-de-plus-de-quarante</td><td>b</td></tr></table>",
            "<https://b.example/une-adresse-de-plus-de-quarante>\nb",
        ),
        // Deux colonnes de texte ne se lisent pas bout à bout.
        (
            "<table><tr><td>Une première colonne de texte assez longue</td><td>La seconde</td></tr></table>",
            "Une première colonne de texte assez longue\nLa seconde",
        ),
        (
            "<table><tr><td>Une colonne de quarante caractères toute</td><td>b</td></tr></table>",
            "Une colonne de quarante caractères toute b",
        ),
        (
            "<table><tr><td>Une colonne de quarante caractères toutes</td><td>b</td></tr></table>",
            "Une colonne de quarante caractères toutes\nb",
        ),
        // Seule la cellule qui suit celle de plusieurs lignes en commence une : les horaires d'une prière restent ensemble.
        ("<table><tr><td>Fajr<br>الفجر</td><td>5 h 40</td><td>6 h</td></tr></table>", "Fajr\nالفجر\n5 h 40 6 h"),
        ("<table><tr><td>a<br>b<p>c</p>d<br>e</td><td>f</td></tr></table>", "a\nb\n\nc\n\nd\ne\nf"),
        ("<table><tr><td>a<br>b</td><td>c</td></tr><tr><td>d<br>e</td><td>f</td></tr></table>", "a\nb\nc\n\nd\ne\nf"),
        // Un reçu écrit chaque titre au-dessus de sa valeur : la colonne suivante ne se colle pas à la valeur d'avant.
        (
            "<table><tr><td>Montant<br><b>48 €</b></td><td>Date<br><b>28 déc.</b></td></tr></table>",
            "Montant\n**48 €**\nDate\n**28 déc.**",
        ),
        (
            "<table><tr><td>Livre<br>Tome 2</td><td></td></tr><tr><td>Port</td><td>8 €</td></tr></table>",
            "Livre\nTome 2\n\nPort 8 €",
        ),
        ("<p>\u{200B}\u{200C} \u{FEFF}</p>", ""),
    ] {
        assert_eq!(read(html), expected, "{html}");
    }
}

/// Les mots repères (`q12q`) de `text`, dans l'ordre.
fn marks(text: &str) -> Vec<&str> {
    text.split('q').filter(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())).collect()
}

/// Un texte continu est un seul morceau.
#[test]
fn ac_p1_t23_letter_text_is_one_piece() {
    let text = Inline::Text("a b c ".to_owned());
    assert_eq!(
        blocks("a b <i>c</i> <b>d</b>", true),
        [Block::Paragraph(vec![vec![text, Inline::Bold("d".to_owned())]])]
    );
}

proptest! {
    /// Aucun mot n'est perdu, répété ni déplacé, quel que soit l'ordre des balises, et rien ne panique.
    #[test]
    fn ac_p1_t23_letter_loses_no_word(parts in prop::collection::vec(prop::sample::select(vec![
        "<table>", "<tr>", "<td>", "<th>", "</td>", "</tr>", "</table>", "<ul>", "<ol>", "<li>", "</li>", "</ul>", "</ol>", "<p>",
        "</p>", "<b>", "</b>", "<s>", "</s>", "<br>", "<h1>", "</h1>", "<div>", "</div>", "<a href=\"https://s.example/\">", "</a>",
        "MOT", "MOT ", "MOT", " ", "<", "\"",
    ]), 0..40)) {
        let html: String = parts.iter().enumerate().map(|(at, part)| part.replace("MOT", &format!("q{at}q"))).collect();
        let _ = blocks(&html, true);
        let Sanitized::Clean { html: clean, .. } = sanitize(&html) else { return Ok(()) };
        let read = written(&blocks(clean.as_str(), true));
        prop_assert_eq!(marks(&read), marks(clean.as_str()), "{}", clean.as_str());
    }
}
