//! P1-T12a : texte d'une réponse de la bibliothèque (règles « bien formé » de BOT §4), variables fermées, rendu,
//! choix de la langue.

use domain::ResponseId;
use domain::response::{
    AllowedLinks, LinksError, ResponseError, ResponseScope, ResponseText, ResponseTitle, TextKind, Translation,
};
use proptest::prelude::*;

fn allowed() -> AllowedLinks {
    AllowedLinks::parse(&["example.org/aide", "videos.example.net/"]).unwrap_or_default()
}

fn email(text: &str) -> Result<ResponseText, ResponseError> {
    ResponseText::parse(text, TextKind::Email, &allowed())
}

fn common(text: &str) -> Result<ResponseText, ResponseError> {
    ResponseText::parse(text, TextKind::Common, &allowed())
}

#[test]
fn ac_p1_t12_unknown_variable_rejected_on_save() {
    for text in [
        "Bonjour {{contact.nom}}",
        "Bonjour {{ contact.prenom }}",
        "Voir {{article:horaires}}",
        "Bonjour {{contact.prenom",
        "Bonjour {{",
        "{{{contact.prenom}}",
        "{{}}",
    ] {
        assert_eq!(email(text).unwrap_err(), ResponseError::UnknownVariable, "{text}");
    }
    assert!(email("Bonjour {{contact.prenom}}, {{agent.prenom}} ({{conversation.numero}})").is_ok());
    assert!(email("Accolade seule { et fermeture }} acceptées").is_ok());
}

#[test]
fn ac_p1_t12_variables_only_in_email_text() {
    assert_eq!(common("Bonjour {{contact.prenom}}").unwrap_err(), ResponseError::VariableNotAllowed);
    assert_eq!(common("Bonjour {{contact.nom}}").unwrap_err(), ResponseError::UnknownVariable);
    assert!(common("Bonjour, voici la marche à suivre.").is_ok());
}

#[test]
fn ac_p1_t12_links_stored_in_parts() {
    let text = common(
        "Lisez [la page d'aide](https://example.org/aide/compte) puis [la vidéo](https://videos.example.net/v/12).",
    )
    .unwrap();
    let parts: Vec<(&str, &str)> = text.links().iter().map(|link| (link.host(), link.path())).collect();
    assert_eq!(parts, [("example.org", "/aide/compte"), ("videos.example.net", "/v/12")]);
    assert_eq!(text.template(), "Lisez [la page d'aide](lien:1) puis [la vidéo](lien:2).");
    assert_eq!(
        text.authored(),
        "Lisez [la page d'aide](https://example.org/aide/compte) puis [la vidéo](https://videos.example.net/v/12)."
    );
    assert!(common("[Aide](https://EXAMPLE.org/aide)").is_ok());
    assert!(common("[Aide](https://example.org/aide/)").is_ok());
}

#[test]
fn ac_p1_t12_link_outside_list_rejected() {
    for url in [
        "https://example.com/aide",
        "http://example.org/aide",
        "https://example.org:8443/aide",
        "https://example.org/aide?x=1",
        "https://example.org/aide#haut",
        "https://example.org/aidex",
        "https://example.org/autre",
        "https://example.org/aide/../admin",
        "https://example.org/aide/%2e%2e",
        "https://sous.example.org/aide",
        "https://example.org.evil.example/aide",
    ] {
        assert_eq!(common(&format!("Voir [l'aide]({url})")).unwrap_err(), ResponseError::LinkNotAllowed, "{url}");
    }
    // Un identifiant devant l'hôte empêche de lire un lien : l'arobase est refusée comme adresse email.
    assert!(common("Voir [l'aide](https://user@example.org/aide)").is_err());
}

#[test]
fn ac_p1_t12_too_many_links_rejected() {
    let link = "[aide](https://example.org/aide) ";
    assert!(common(&link.repeat(10)).is_ok());
    assert_eq!(common(&link.repeat(11)).unwrap_err(), ResponseError::TooManyLinks);
    assert!(email(&link.repeat(3)).is_ok());
    assert_eq!(email(&link.repeat(4)).unwrap_err(), ResponseError::TooManyLinks);
}

#[test]
fn ac_p1_t12_forged_link_marker_rejected() {
    assert_eq!(common("Voir [aide](lien:1)").unwrap_err(), ResponseError::Malformed);
}

#[test]
fn ac_p1_t12_contact_details_rejected() {
    for text in ["Voir https://example.org/aide", "Voir www.exemple.com", "Voir exemple.com/page", "Site : exemple.fr."]
    {
        assert_eq!(common(text).unwrap_err(), ResponseError::WebAddress, "{text}");
    }
    for text in ["Écrire à a@b.fr", "Écrire à a\u{FF20}b.fr", "Écrire à contact @ exemple"] {
        assert_eq!(common(text).unwrap_err(), ResponseError::EmailAddress, "{text}");
    }
    for text in ["0612345678", "06 12 34 56 78", "06.12.34.56.78", "٠٦١٢٣٤٥٦٧٨", "۰۶ ۱۲ ۳۴ ۵۶ ۷۸", "\u{FF10}612345678"]
    {
        assert_eq!(common(text).unwrap_err(), ResponseError::Number, "{text}");
    }
    for text in
        ["Code 123456", "Il est 13 h 45 le 15 décembre.", "Version 3.2", "Sourate 2, verset 255", "1. un\n2. deux"]
    {
        assert!(common(text).is_ok(), "{text}");
    }
}

#[test]
fn ac_p1_t12_invisible_and_control_chars_rejected() {
    for c in [
        '\u{200B}',
        '\u{200C}',
        '\u{200F}',
        '\u{202E}',
        '\u{2066}',
        '\u{FEFF}',
        '\u{7}',
        '\u{AD}',
        '\u{2028}',
        '\u{E000}',
        '\u{E0041}',
    ] {
        assert_eq!(common(&format!("Bon{c}jour")).unwrap_err(), ResponseError::ForbiddenChar, "{:04X}", c as u32);
    }
    assert!(common("Ligne 1\nLigne 2\tsuite\r\nLigne 3").is_ok());
    assert!(common("السلام عليكم، كيف حالك؟").is_ok());
}

/// Audit du 22 déc. 2026 (T10) : ❤️ ou ⚠️ tapés au clavier portent un sélecteur de présentation (U+FE0F), admis juste après
/// un symbole. Partout ailleurs il est invisible, donc refusé, comme les autres sélecteurs et le liant U+200D.
#[test]
fn ac_p1_t12_emoji_with_presentation_selector_accepted() {
    for text in [
        "Merci \u{2764}\u{FE0F}",
        "\u{26A0}\u{FE0F} Attention",
        "\u{27A1}\u{FE0F}",
        "\u{2B05}\u{FE0F}",
        "\u{1F6E0}\u{FE0F}",
    ] {
        assert!(common(text).is_ok(), "{text:?}");
        assert!(ResponseTitle::parse(text).is_ok(), "{text:?}");
    }
    for text in [
        "\u{FE0F}Bonjour",
        "Bon\u{FE0F}jour",
        "1\u{FE0F}",
        "exemple\u{FE0F}.com",
        "\u{2764}\u{FE0F}\u{FE0F}",
        "\u{2764}\u{FE0E}",
        "\u{1F468}\u{200D}\u{1F469}",
        "\u{2764}\n\u{FE0F}",
    ] {
        assert_eq!(common(text).unwrap_err(), ResponseError::ForbiddenChar, "{text:?}");
        assert_eq!(ResponseTitle::parse(text).unwrap_err(), ResponseError::Title, "{text:?}");
    }
    // Un émoji ne sert pas de cachette à un numéro ni à une adresse.
    assert_eq!(common("06\u{27A1}\u{FE0F}12\u{27A1}\u{FE0F}34\u{27A1}\u{FE0F}56").unwrap_err(), ResponseError::Number);
    assert_eq!(common("\u{27A1}\u{FE0F}exemple.com").unwrap_err(), ResponseError::WebAddress);
}

/// Audit du 22 déc. 2026 (T7) : le gras ou un libellé collé à la suite ne cache pas une adresse web à la saisie. Un texte
/// déjà enregistré se relit toujours : la règle ne vaut que pour ce qu'une personne écrit.
#[test]
fn ac_p1_t12_bold_does_not_hide_a_web_address() {
    let input = |text: &str| ResponseText::parse_input(text, TextKind::Common, &allowed());
    for text in [
        "Voir **exemple**.com",
        "Voir exemple.**com**",
        "Voir exem**ple**.com",
        "[exemple](https://example.org/aide).com",
    ] {
        assert_eq!(input(text).unwrap_err(), ResponseError::WebAddress, "{text}");
    }
    let hidden = "Voir **{{contact.prenom}}exemple**.com";
    assert_eq!(ResponseText::parse_input(hidden, TextKind::Email, &allowed()).unwrap_err(), ResponseError::WebAddress);
    for text in [
        "**Attention** : redémarrez.",
        "Étape **1**. Ouvrez l'écran.",
        "**Fin**. Merci",
        "Lisez **ceci**, puis [l'aide](https://example.org/aide).",
    ] {
        assert!(input(text).is_ok(), "{text}");
    }
    assert!(ResponseText::from_stored("Voir **exemple**.com", &[], TextKind::Common).is_ok());
}

#[test]
fn ac_p1_t12_combining_marks_bounded() {
    assert!(common("بَُِّ").is_ok());
    assert_eq!(common("بَُِّْ").unwrap_err(), ResponseError::TooManyMarks);
    assert_eq!(common("e\u{301}\u{301}\u{301}\u{301}\u{301}").unwrap_err(), ResponseError::TooManyMarks);
}

#[test]
fn ac_p1_t12_length_bounds() {
    assert!(common(&"a".repeat(1200)).is_ok());
    assert_eq!(common(&"a".repeat(1201)).unwrap_err(), ResponseError::TooLong);
    assert!(email(&"a".repeat(5000)).is_ok());
    assert_eq!(email(&"a".repeat(5001)).unwrap_err(), ResponseError::TooLong);
    assert_eq!(common(" \n\t ").unwrap_err(), ResponseError::Empty);
}

#[test]
fn ac_p1_t12_allowed_links_parse() {
    for entry in [
        "example.org",
        "https://example.org/",
        "example.org/a?b",
        "Example.org/",
        "example.org/../x",
        "-x.org/",
        "localhost/",
        "example.org:80/",
    ] {
        assert!(AllowedLinks::parse(&[entry]).is_err(), "{entry}");
    }
    assert!(AllowedLinks::parse(&["example.org/", "a-b.example.org/aide_1/x.y"]).is_ok());
    assert!(AllowedLinks::parse(&[]).is_ok());
}

/// Relecture de T12a : une variable vide ou blanche ne doit jamais compléter un lien, une adresse ou un numéro.
#[test]
fn ac_p1_t12_variables_cannot_build_links_or_details() {
    for template in [
        "Voir [le guide](https:{{contact.prenom}}//evil.example:443/x)",
        "Voir [le guide](https:{{contact.prenom}}//intranet/x)",
        "Appeler le 061234{{contact.prenom}}5678",
        "Écrire à www{{contact.prenom}}.evil.example",
    ] {
        assert!(email(template).is_err(), "{template}");
    }
}

#[test]
fn ac_p1_t12_disguised_details_rejected() {
    for text in [
        "Voir exemple.com?x=1",
        "exemple.com#x",
        "Voir exemple.com:8080/x",
        "Voir site:exemple.com",
        "a,exemple.com",
        "exemple.рф",
    ] {
        assert_eq!(common(text).unwrap_err(), ResponseError::WebAddress, "{text}");
    }
    for text in [
        "06,12,34,56,78",
        "06\u{2013}12\u{2013}34\u{2013}56\u{2013}78",
        "06\u{2009}12\u{2009}34\u{2009}56\u{2009}78",
        "06_12_34_56_78",
        "+33·6·12·34·56·78",
    ] {
        assert_eq!(common(text).unwrap_err(), ResponseError::Number, "{text}");
    }
    for c in ['\u{600}', '\u{605}', '\u{FFFC}', '\u{2800}', '\u{1BCA0}', '\u{1D173}'] {
        assert_eq!(common(&format!("Bon{c}jour")).unwrap_err(), ResponseError::ForbiddenChar, "{:04X}", c as u32);
    }
    let thai = format!("e{}", "\u{E49}".repeat(5));
    let mixed = format!("e{}\u{E49}{}", "\u{301}".repeat(4), "\u{301}".repeat(4));
    for text in [thai, mixed] {
        assert_eq!(common(&text).unwrap_err(), ResponseError::TooManyMarks);
    }
    // Le repère d'un lien ne compte pas comme un chiffre.
    assert!(common("Voir [aide](https://example.org/aide) 123456").is_ok());
}

/// Test de mutation de T12a : bornes et replis que les autres tests ne touchaient pas.
#[test]
fn ac_p1_t12_rules_edges() {
    let entries: Vec<String> = (0..51).map(|n| format!("site{n}.example.org/")).collect();
    let entries: Vec<&str> = entries.iter().map(String::as_str).collect();
    assert!(AllowedLinks::parse(entries.get(..50).unwrap_or_default()).is_ok());
    assert_eq!(AllowedLinks::parse(&entries), Err(ResponseError::AllowedLink));
    for c in ['\u{FFFE}', '\u{1FFFE}', '\u{1FFFF}'] {
        assert_eq!(common(&format!("Bon{c}jour")).unwrap_err(), ResponseError::ForbiddenChar, "{:04X}", c as u32);
    }
    for dot in ['\u{2024}', '\u{3002}', '\u{FE12}', '\u{FE52}', '\u{FF61}'] {
        assert_eq!(common(&format!("Voir exemple{dot}com")).unwrap_err(), ResponseError::WebAddress);
    }
    assert_eq!(common("Écrire à a\u{FE6B}b").unwrap_err(), ResponseError::EmailAddress);
    // Une lettre ou un retour à la ligne coupe une suite de chiffres.
    assert!(common("Code 1234 et 5678").is_ok());
    assert!(common("1234\n5678").is_ok());
}

#[test]
fn ac_p1_t12_stored_text_round_trip() {
    let typed = "Bonjour {{contact.prenom}}, voir [l'aide](https://example.org/aide/x_y-1.html).";
    let text = email(typed).unwrap();
    let links: Vec<(String, String)> =
        text.links().iter().map(|link| (link.host().to_owned(), link.path().to_owned())).collect();
    let back = ResponseText::from_stored(text.template(), &links, TextKind::Email).unwrap();
    assert_eq!(back, text);
    assert_eq!(back.authored(), typed);
    // Enregistrés avant le gras au milieu d'un mot (P1-T22p) : des étoiles collées à une lettre, autour d'un lien ou non.
    let link = [("example.org".to_owned(), "/aide".to_owned())];
    for old in
        ["ال**[دليل](lien:1)**", "Voir l**[aide](lien:1)** ici", "a**voir [aide](lien:1)**", "a** b**[c](lien:1)**"]
    {
        let back = ResponseText::from_stored(old, &link, TextKind::Common).unwrap();
        assert_eq!((back.template(), back.links().len()), (old, 1), "{old}");
    }
    assert_eq!(ResponseText::from_stored("mot**gras**", &[], TextKind::Common).unwrap().template(), "mot**gras**");
    // Un lien stocké qui n'a pas la forme admise, ou un repère sans lien, ne se recharge pas.
    let bad = [("example.org".to_owned(), "/aide?x=1".to_owned())];
    assert!(ResponseText::from_stored("[a](lien:1)", &bad, TextKind::Common).is_err());
    assert!(ResponseText::from_stored("[a](lien:2)", &links, TextKind::Common).is_err());
    assert!(ResponseText::from_stored("sans lien", &links, TextKind::Common).is_err());
}

#[test]
fn ac_p1_t12_title_bounds() {
    assert_eq!(ResponseTitle::parse("  Changer l'heure  ").unwrap().as_str(), "Changer l'heure");
    assert!(ResponseTitle::parse(&"a".repeat(80)).is_ok());
    assert!(ResponseTitle::parse(&"a".repeat(81)).is_err());
    assert!(ResponseTitle::parse("  ").is_err());
    assert!(ResponseTitle::parse("a\u{202E}b").is_err());
    assert!(ResponseTitle::parse("a\nb").is_err());
    assert!(ResponseTitle::parse("a\tb").is_err());
}

#[test]
fn ac_p1_t12_translation_kinds() {
    let c = common("Texte commun").unwrap();
    let e = email("Bonjour {{contact.prenom}}").unwrap();
    assert!(Translation::new(c.clone(), Some(e.clone())).is_ok());
    let both = Translation::new(c.clone(), Some(e.clone())).unwrap();
    assert_eq!((both.common(), both.email()), (&c, Some(&e)));
    let id = ResponseId::parse("0193d2a8-1b2c-7d4e-8f00-123456789abc").unwrap();
    assert_eq!(id.as_uuid().to_string(), "0193d2a8-1b2c-7d4e-8f00-123456789abc");
    assert!(Translation::new(c.clone(), None).is_ok());
    assert_eq!(Translation::new(e.clone(), None), Err(ResponseError::Malformed));
    assert_eq!(Translation::new(c.clone(), Some(c)), Err(ResponseError::Malformed));
    assert_eq!(ResponseScope::parse("public"), Ok(ResponseScope::Public));
    assert_eq!(ResponseScope::parse(ResponseScope::Agents.as_str()), Ok(ResponseScope::Agents));
    assert!(ResponseScope::parse("Public").is_err());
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
    /// Un texte accepté se relit à l'identique depuis sa forme écrite (liens reconstruits).
    #[test]
    fn prop_response_text_authored_round_trip(pieces in proptest::collection::vec(piece(), 1..12)) {
        let typed: String = pieces.concat();
        if let Ok(text) = email(&typed) {
            prop_assert_eq!(email(&text.authored()), Ok(text.clone()));
            let links: Vec<(String, String)> =
                text.links().iter().map(|link| (link.host().to_owned(), link.path().to_owned())).collect();
            prop_assert_eq!(ResponseText::from_stored(text.template(), &links, TextKind::Email), Ok(text));
        }
    }
}

/// Repli des signes qui imitent `:` et `/` (rapport, barre de fraction, barre de division) : une adresse web écrite avec eux
/// reste repérée, ici comme dans le masquage de l'IA (P6-T1).
#[test]
fn ac_p6_t1_fold_colon_and_slash_lookalikes() {
    use domain::response::fold;
    assert_eq!(['\u{2236}', '\u{2044}', '\u{2215}'].map(fold), [':', '/', '/']);
}

/// Audit du 22 déc. 2026 (A3) : une extension internationale (`xn--…`) est une adresse web, sans `https://` devant.
#[test]
fn ac_p6_t1_international_domain_is_a_web_address() {
    use domain::response::web_like;
    for address in ["exemple.xn--p1ai", "exemple.xn--p1ai/reset?token=abc", "EXEMPLE.XN--80AO21A"] {
        assert!(web_like(address), "{address}");
    }
    for word in ["xn--p1ai", "exemple.xn--", "6.12"] {
        assert!(!web_like(word), "{word}");
    }
}

/// Les pages qu'un déclencheur du bot peut viser : chaque début une fois, « / » pour un site entier.
#[test]
fn ac_p5_t12_allowed_links_give_trigger_pages() {
    let pages = |entries: &[&str]| {
        let pages = AllowedLinks::parse(entries).unwrap().pages();
        pages.iter().map(|page| page.as_str().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(pages(&["example.org/aide", "example.net/", "example.com/aide"]), ["/aide", "/"]);
    assert_eq!(pages(&[]), [""; 0]);
}

/// Une liste tapée à l'écran : formes admises, répétitions, puis la ligne refusée ou le trop-plein.
#[test]
fn ac_p2_t37_typed_links_are_read_or_the_line_is_named() {
    let typed = " https://Example.org/aide/ \n\nexample.org/aide\r\nvideos.example.net\nexample.org/Aide\n";
    let list = AllowedLinks::typed(typed).unwrap();
    assert_eq!(list.entries(), ["example.org/Aide", "example.org/aide", "videos.example.net/"]);
    let again: Vec<String> = list.entries();
    let again: Vec<&str> = again.iter().map(String::as_str).collect();
    assert_eq!(AllowedLinks::parse(&again).unwrap().entries(), again);
    assert_eq!(AllowedLinks::typed(" \n"), Ok(AllowedLinks::default()));
    for bad in [
        "http://example.org/",
        "example",
        "example.org/a?b=1",
        "example.org:8443/",
        "example.org/../x",
        "*.example.org/",
    ] {
        let refused = AllowedLinks::typed(&format!("example.net/\n{bad}"));
        assert_eq!(refused, Err(LinksError::Entry(bad.to_owned())), "{bad}");
    }
    let many = |n: usize| (0..n).map(|i| format!("s{i}.example.org")).collect::<Vec<_>>().join("\n");
    assert_eq!(AllowedLinks::typed(&many(50)).unwrap().entries().len(), 50);
    assert_eq!(AllowedLinks::typed(&(many(50) + "s0.example.org")).unwrap().entries().len(), 50);
    assert_eq!(AllowedLinks::typed(&many(51)), Err(LinksError::TooMany));
}
