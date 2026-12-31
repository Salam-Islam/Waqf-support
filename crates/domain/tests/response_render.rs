//! P1-T12d1 : rendu d'une réponse au moment de l'insérer (variables remplacées par des valeurs nettoyées, liens
//! reconstruits) et choix de la langue avec repli (SPEC F-MACRO-2, F-MACRO-3, AC-MACRO-1).

use domain::response::{
    AllowedLinks, LanguageChoice, Rendered, ResponseError, ResponseText, TextKind, Values, choose_language, render,
};
use domain::richtext::{Block, Inline, authored_blocks};
use domain::{ConversationNumber, ConversationPrefix, Locale};
use proptest::prelude::*;

fn allowed() -> AllowedLinks {
    AllowedLinks::parse(&["example.org/aide", "videos.example.net/"]).unwrap_or_default()
}

fn email(text: &str) -> Result<ResponseText, ResponseError> {
    ResponseText::parse(text, TextKind::Email, &allowed())
}

#[cfg(test)]
fn number(n: u64) -> ConversationNumber {
    ConversationNumber::new(n).unwrap()
}

#[cfg(test)]
fn prefix() -> ConversationPrefix {
    ConversationPrefix::parse("WS").unwrap()
}

fn values(first_name: Option<&str>) -> Values {
    Values::new(first_name, Some("Amina"), &number(42), &prefix())
}

#[cfg(test)]
fn shown(rendered: Result<Rendered, ResponseError>) -> String {
    rendered.unwrap().text
}

#[test]
fn ac_p1_t12_known_variables_rendered() {
    let text = email("Bonjour {{contact.prenom}},\n**{{agent.prenom}}** ({{conversation.numero}})").unwrap();
    assert_eq!(shown(render(&text, &values(Some("Yusuf")))), "Bonjour Yusuf,\n**Amina** (WS-42)");
    assert_eq!(shown(render(&text, &values(None))), "Bonjour ,\n**Amina** (WS-42)");
    let no_agent = render(&text, &Values::new(Some("Yusuf"), None, &number(42), &prefix())).unwrap();
    assert_eq!(no_agent, Rendered { text: "Bonjour Yusuf,\n**** (WS-42)".to_owned(), empty: vec!["agent.prenom"] });
    let none = render(&text, &Values::new(Some("12 [ ]"), None, &number(42), &prefix())).unwrap();
    assert_eq!(none.empty, ["contact.prenom", "agent.prenom"], "valeurs vidées par le nettoyage : signalées");
    assert_eq!(render(&text, &values(Some("Yusuf"))).unwrap().empty, Vec::<&str>::new());
}

#[test]
fn ac_p1_t12_render_rebuilds_links() {
    let common = ResponseText::parse(
        "Lisez [la page](https://example.org/aide/compte) puis [la vidéo](https://videos.example.net/v/12).",
        TextKind::Common,
        &allowed(),
    )
    .unwrap();
    assert_eq!(
        shown(render(&common, &values(None))),
        "Lisez [la page](https://example.org/aide/compte) puis [la vidéo](https://videos.example.net/v/12)."
    );
}

#[test]
fn ac_p1_t12_values_cannot_inject_markup() {
    let text = email("Bonjour {{contact.prenom}}").unwrap();
    let hostile = "[clic](https://evil.example/x) **a** {{agent.prenom}}\u{202E}\u{7} 0612345678 a@b.example";
    let out = shown(render(&text, &values(Some(hostile))));
    assert!(!out.contains(['[', ']', '*', '{', '}', '\u{202E}', '\u{7}', '@', '0', '1', ':', '/']), "{out}");
    let named = authored_blocks(&out).into_iter().any(|block| match block {
        Block::Paragraph(lines) | Block::Bullets(lines) | Block::Numbered(lines) => {
            lines.iter().flatten().any(|part| matches!(part, Inline::Named { .. }))
        }
    });
    assert!(!named);
    // Noms d'ailleurs gardés, signes diacritiques bornés, longueur bornée.
    assert_eq!(shown(render(&text, &values(Some("  Zoë-Anne O'Neil ")))), "Bonjour Zoë-Anne O'Neil");
    assert_eq!(shown(render(&text, &values(Some("عائشة")))), "Bonjour عائشة");
    let marks = format!("e{}", "\u{301}".repeat(9));
    assert_eq!(shown(render(&text, &values(Some(&marks)))), format!("Bonjour e{}", "\u{301}".repeat(4)));
    let long = "a".repeat(200);
    assert_eq!(shown(render(&text, &values(Some(&long)))).chars().count(), "Bonjour ".len() + 60);
    // Le numéro vient de la demande, jamais d'une saisie ; ses chiffres ne comptent pas comme un numéro de téléphone.
    let ticket = email("Demande {{conversation.numero}}.").unwrap();
    assert_eq!(
        shown(render(&ticket, &Values::new(None, None, &number(12_345_678), &prefix()))),
        "Demande WS-12345678."
    );
    // Ni chiffres romains, ni tiret ou apostrophe de bord (une ligne qui commencerait par « - » deviendrait une liste).
    assert_eq!(shown(render(&text, &values(Some("ⅠⅡⅢ〇 Ali")))), "Bonjour Ali");
    let line = email("{{contact.prenom}} merci").unwrap();
    assert_eq!(shown(render(&line, &values(Some("- Ali '")))), "Ali merci");
    assert_eq!(shown(render(&text, &values(Some("\u{301}\u{301}Ali")))), "Bonjour Ali");
}

/// Collé au texte de la réponse, un prénom pourrait former une adresse ou des signes en trop : le texte rendu est
/// relu, et le prénom du contact retiré (et signalé) s'il le faut.
#[test]
fn ac_p1_t12_render_rechecks_whole_text() {
    let dotted = email("Merci.{{contact.prenom}}").unwrap();
    let out = render(&dotted, &values(Some("ru"))).unwrap();
    assert_eq!(out, Rendered { text: "Merci.".to_owned(), empty: vec!["contact.prenom"] });
    assert_eq!(
        render(&dotted, &values(Some("Ali Ben"))).unwrap().empty,
        ["contact.prenom"],
        "« Merci.Ali » ressemble à une adresse"
    );
    let spaced = email("Merci {{contact.prenom}}.").unwrap();
    assert_eq!(shown(render(&spaced, &values(Some("Ali Ben")))), "Merci Ali Ben.");
    let marked = email(&format!("e{}{{{{contact.prenom}}}}", "\u{301}".repeat(4))).unwrap();
    let out = render(&marked, &values(Some("\u{301}a"))).unwrap();
    assert_eq!(out.text, format!("e{}a", "\u{301}".repeat(4)));
    let at = email("Bonjour {{contact.prenom}}").unwrap();
    assert_eq!(shown(render(&at, &values(Some("Ali")))), "Bonjour Ali");
}

#[test]
fn ac_p1_t12_language_choice_with_fallback() {
    let l = |s: &str| Locale::parse(s).unwrap();
    let all = [l("fr"), l("ar"), l("en")];
    let fr = l("fr");
    assert_eq!(choose_language(&all, &fr, Some(&l("ar")), &l("en")), LanguageChoice::Exact(l("ar")));
    assert_eq!(choose_language(&all, &fr, Some(&l("fr")), &l("en")), LanguageChoice::Exact(l("fr")));
    assert_eq!(choose_language(&all, &fr, Some(&l("de")), &l("en")), LanguageChoice::Fallback(l("en")));
    assert_eq!(choose_language(&all, &fr, None, &l("en")), LanguageChoice::Fallback(l("en")));
    assert_eq!(choose_language(&[l("ar"), l("fr")], &fr, Some(&l("de")), &l("en")), LanguageChoice::Fallback(l("fr")));
    assert_eq!(choose_language(&[l("ar")], &fr, Some(&l("de")), &l("en")), LanguageChoice::Missing);
    assert_eq!(choose_language(&[], &fr, Some(&l("fr")), &l("en")), LanguageChoice::Missing);
}

/// ADR 0022 : le dernier repli est la langue d'origine de la réponse, plus forcément le français.
#[test]
fn ac_p1_t21_fallback_goes_to_response_origin() {
    let l = |s: &str| Locale::parse(s).unwrap();
    let (ar, de, en, fr) = (l("ar"), l("de"), l("en"), l("fr"));
    // Original en arabe, traduit en français : un contact allemand reçoit l'arabe, pas le français.
    assert_eq!(choose_language(&[ar, fr], &ar, Some(&de), &l("en")), LanguageChoice::Fallback(ar));
    assert_eq!(choose_language(&[ar, fr], &ar, None, &l("en")), LanguageChoice::Fallback(ar));
    // L'anglais passe toujours avant l'original ; la langue du contact avant tout.
    assert_eq!(choose_language(&[ar, en], &ar, Some(&de), &l("en")), LanguageChoice::Fallback(en));
    assert_eq!(choose_language(&[ar, fr], &ar, Some(&fr), &l("en")), LanguageChoice::Exact(fr));
    // Original absent des langues écrites (ligne abîmée) : rien à insérer d'office.
    assert_eq!(choose_language(&[fr], &ar, Some(&de), &l("en")), LanguageChoice::Missing);
}

/// F-MACRO-3 : quand la langue de la demande est inconnue, la langue réglée par l'organisation passe avant l'anglais ;
/// une langue connue mais absente de la réponse suit toujours l'anglais puis l'original.
#[test]
fn ac_p1_t22_unknown_language_follows_the_setting() {
    let l = |s: &str| Locale::parse(s).unwrap();
    let (ar, de, en, fr) = (l("ar"), l("de"), l("en"), l("fr"));
    let all = [fr, ar, en];
    assert_eq!(choose_language(&all, &fr, None, &ar), LanguageChoice::Fallback(ar));
    assert_eq!(choose_language(&all, &fr, Some(&de), &ar), LanguageChoice::Fallback(en));
    assert_eq!(choose_language(&all, &fr, Some(&fr), &ar), LanguageChoice::Exact(fr));
    // La réponse n'a pas la langue réglée : anglais, puis original.
    assert_eq!(choose_language(&all, &fr, None, &de), LanguageChoice::Fallback(en));
    assert_eq!(choose_language(&[ar], &ar, None, &de), LanguageChoice::Fallback(ar));
    assert_eq!(choose_language(&[fr], &ar, None, &de), LanguageChoice::Missing);
}

fn piece() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("Bonjour ".to_owned()),
        Just("{{contact.prenom}}".to_owned()),
        Just("{{agent.prenom}}".to_owned()),
        Just("{{conversation.numero}}".to_owned()),
        Just("{".to_owned()),
        Just("}".to_owned()),
        Just("}}".to_owned()),
        Just("**gras**".to_owned()),
        Just("[aide](https://example.org/aide/a)".to_owned()),
        Just("\n".to_owned()),
        Just("مرحبا ".to_owned()),
        "[a-z {}]{0,6}",
    ]
}

proptest! {
    /// AC-MACRO-1 : le rendu d'une macro valide ne contient jamais `{{`, quelles que soient les valeurs insérées.
    #[test]
    fn prop_macro_render_no_placeholders(
        pieces in proptest::collection::vec(piece(), 1..12),
        first in proptest::option::of("[{}\\[\\]*:/@.\\-'0-9 a-zA-Zé\u{301}]{0,12}"),
        n in 1_u64..100_000_000,
    ) {
        let typed: String = pieces.concat();
        if let Ok(text) = email(&typed) {
            let out = render(&text, &Values::new(first.as_deref(), Some("Amina"), &self::number(n), &prefix()));
            prop_assert!(out.is_ok());
            let out = out.map_or_else(|_| String::new(), |r| r.text);
            prop_assert!(!out.contains("{{"), "{out}");
            prop_assert!(!out.contains("lien:"), "{out}");
        }
    }
}

/// Un texte enregistré avant la règle porte déjà `**exemple**.com` : le prénom n'y est pour rien, il reste. Celui qui forme
/// à lui seul une adresse est retiré.
#[test]
fn ac_p1_t12_first_name_kept_when_the_text_was_already_unsound() {
    let text = email("Bonjour {{contact.prenom}}, voir **exemple**.com").unwrap();
    let rendered = render(&text, &values(Some("Yusuf"))).unwrap();
    assert_eq!((rendered.text.as_str(), rendered.empty), ("Bonjour Yusuf, voir **exemple**.com", vec![]));
}

/// Audit du 22 déc. 2026 (T7) : un prénom mis en gras et collé à une extension s'afficherait comme une adresse web ; il est
/// retiré et signalé vide, comme sans le gras.
#[test]
fn ac_p1_t12_bold_first_name_cannot_build_an_address() {
    for template in ["Voir **{{contact.prenom}}**.com", "Voir {{contact.prenom}}.com"] {
        let text = ResponseText::parse(template, TextKind::Email, &AllowedLinks::default()).unwrap();
        let rendered = render(&text, &values(Some("Exemple"))).unwrap();
        assert!(!rendered.text.contains("Exemple"), "{}", rendered.text);
        assert_eq!(rendered.empty, ["contact.prenom"]);
    }
}

/// P1-T22q : `dir="auto"` ne lit pas un lien isolé ; un bloc fait de seuls liens suit donc le sens de la page.
#[test]
fn ac_p1_t22_links_alone_have_no_direction() {
    let read = |text: &str, linked| match authored_blocks(text).as_slice() {
        [Block::Paragraph(lines) | Block::Bullets(lines) | Block::Numbered(lines)] => {
            Some(domain::richtext::has_direction(lines, linked))
        }
        _ => None,
    };
    for (text, linked, directed) in [
        ("https://example.org/a", true, false),
        ("- https://example.org/a\n- [الدليل](https://example.org/b)", true, false),
        ("[الدليل](https://example.org/b)", false, true),
        ("https://example.org/a", false, false),
        ("1) https://example.org/a : 12", true, false),
        ("- https://example.org/a\n- ثم", true, true),
        ("**ثم** https://example.org/a", true, true),
    ] {
        assert_eq!(read(text, linked), Some(directed), "{text} {linked}");
    }
}
