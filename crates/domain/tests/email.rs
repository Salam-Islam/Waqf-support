//! P0-T2a : `EmailAddress` et limites associées.

use domain::{EmailAddress, EmailError, limits};
use proptest::prelude::*;

/// Adresses valides : casse mélangée, séparateurs entre blocs alphanumériques.
fn valid_email() -> impl Strategy<Value = String> {
    let local = "[A-Za-z0-9]{1,8}([._+=-][A-Za-z0-9]{1,8}){0,4}";
    let domain = "[A-Za-z0-9]{1,12}(-[A-Za-z0-9]{1,8}){0,2}(\\.[A-Za-z0-9]{1,12}){0,2}\\.[A-Za-z]{2,10}";
    (local, domain).prop_map(|(l, d)| format!("{l}@{d}"))
}

proptest! {
    #[test]
    fn prop_email_parse_roundtrip(input in valid_email()) {
        let parsed = EmailAddress::parse(&input).map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(parsed.as_str(), input.to_ascii_lowercase());
        prop_assert_eq!(parsed.to_string(), parsed.as_str());
        let again = EmailAddress::parse(parsed.as_str()).map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(again, parsed);
    }

    /// Sur un texte quelconque : jamais de panique ; un succès respecte toutes les bornes et est déjà canonique.
    #[test]
    fn prop_email_parse_total_and_canonical(input in "\\PC{0,300}") {
        if let Ok(email) = EmailAddress::parse(&input) {
            let text = email.as_str();
            prop_assert!(text.is_ascii());
            prop_assert!(text.len() <= limits::EMAIL_MAX_BYTES);
            prop_assert_eq!(text.matches('@').count(), 1);
            prop_assert_eq!(text, text.to_ascii_lowercase());
            prop_assert_eq!(EmailAddress::parse(text), Ok(email.clone()));
        }
    }
}

#[test]
fn ac_p0_t2_rejects_invalid_emails() {
    let long_label = "a".repeat(64);
    let many_labels = vec!["abc"; 80].join(".");
    let cases: Vec<(String, EmailError)> = vec![
        (String::new(), EmailError::Empty),
        ("   ".into(), EmailError::Whitespace),
        (" a@b.fr".into(), EmailError::Whitespace),
        ("a@b.fr ".into(), EmailError::Whitespace),
        ("a b@c.fr".into(), EmailError::Whitespace),
        ("a@b.fr\n".into(), EmailError::ControlCharacter),
        ("a@b.fr\r\nBcc: x@y.fr".into(), EmailError::ControlCharacter),
        ("a\0@b.fr".into(), EmailError::ControlCharacter),
        ("a\t@b.fr".into(), EmailError::ControlCharacter),
        ("plainaddress".into(), EmailError::MissingAt),
        ("@b.fr".into(), EmailError::EmptyLocalPart),
        ("a@".into(), EmailError::EmptyDomain),
        ("a@b@c.fr".into(), EmailError::MultipleAt),
        ("\"a@b\"@c.fr".into(), EmailError::MultipleAt),
        ("\"a b\"@c.fr".into(), EmailError::Whitespace),
        ("\"ab\"@c.fr".into(), EmailError::InvalidLocalPart),
        ("Nom <a@b.fr>".into(), EmailError::Whitespace),
        ("<a@b.fr>".into(), EmailError::InvalidLocalPart),
        ("a(commentaire)@b.fr".into(), EmailError::InvalidLocalPart),
        ("a,b@c.fr".into(), EmailError::InvalidLocalPart),
        ("a;b@c.fr".into(), EmailError::InvalidLocalPart),
        ("a\\b@c.fr".into(), EmailError::InvalidLocalPart),
        (".a@b.fr".into(), EmailError::InvalidLocalPart),
        ("a.@b.fr".into(), EmailError::InvalidLocalPart),
        ("a..b@c.fr".into(), EmailError::InvalidLocalPart),
        ("é@b.fr".into(), EmailError::NotAscii),
        ("مسجد@b.fr".into(), EmailError::NotAscii),
        ("a@bücher.de".into(), EmailError::NotAscii),
        ("a@\u{202e}b.fr".into(), EmailError::NotAscii),
        ("a@b".into(), EmailError::InvalidDomain),
        ("a@b.".into(), EmailError::InvalidDomain),
        ("a@.b.fr".into(), EmailError::InvalidDomain),
        ("a@b..fr".into(), EmailError::InvalidDomain),
        ("a@-b.fr".into(), EmailError::InvalidDomain),
        ("a@b-.fr".into(), EmailError::InvalidDomain),
        ("a@b_c.fr".into(), EmailError::InvalidDomain),
        ("a@b.f".into(), EmailError::InvalidDomain),
        ("a@127.0.0.1".into(), EmailError::InvalidDomain),
        ("a@1.2.3.4".into(), EmailError::InvalidDomain),
        ("a@[127.0.0.1]".into(), EmailError::InvalidDomain),
        ("a@[IPv6:::1]".into(), EmailError::InvalidDomain),
        ("a@localhost".into(), EmailError::InvalidDomain),
        (format!("a@{long_label}.fr"), EmailError::DomainTooLong),
        (format!("a@{many_labels}.fr"), EmailError::TooLong), // la limite totale joue avant celle du domaine
        (format!("{}@b.fr", "a".repeat(65)), EmailError::LocalPartTooLong),
        (format!("{}@{}.fr", "a".repeat(64), "b".repeat(190)), EmailError::TooLong),
        ("a".repeat(5000), EmailError::TooLong),
    ];
    for (input, expected) in cases {
        assert_eq!(
            EmailAddress::parse(&input),
            Err(expected),
            "entrée refusée à tort ou pour la mauvaise raison : {input:?}"
        );
    }
}

#[test]
fn ac_p0_t2_email_accepts_usual_addresses() {
    for (input, canonical) in [
        ("imam@mosquee-paris.fr", "imam@mosquee-paris.fr"),
        ("Prenom.Nom+support@Example.ORG", "prenom.nom+support@example.org"),
        ("o'brien@sub.domain.example.co.uk", "o'brien@sub.domain.example.co.uk"),
        ("support+r.abc123.def456@reply.example.org", "support+r.abc123.def456@reply.example.org"),
        ("a=b@c.fr", "a=b@c.fr"),
        ("a@xn--bcher-kva.de", "a@xn--bcher-kva.de"),
        ("a@b.co", "a@b.co"),
    ] {
        let parsed = EmailAddress::parse(input);
        assert_eq!(parsed.as_ref().map(EmailAddress::as_str), Ok(canonical), "entrée : {input}");
    }
}

#[test]
fn ac_p0_t2_email_length_boundaries() {
    let domain_63 = format!("{}.fr", "b".repeat(63));
    assert!(EmailAddress::parse(&format!("{}@{domain_63}", "a".repeat(64))).is_ok());
    assert_eq!(EmailAddress::parse(&format!("{}@b.fr", "a".repeat(65))), Err(EmailError::LocalPartTooLong));
    assert_eq!(EmailAddress::parse(&format!("a@{}.fr", "b".repeat(64))), Err(EmailError::DomainTooLong));

    // Total exactement à la limite (254 octets) accepté, un octet de plus refusé.
    let label = "c".repeat(63);
    let domain_for = |len: usize| format!("{label}.{label}.{}", "d".repeat(len.saturating_sub(63 + 1 + 63 + 1)));
    let at_limit = format!("{}@{}", "a".repeat(64), domain_for(limits::EMAIL_MAX_BYTES - 65));
    assert_eq!(at_limit.len(), limits::EMAIL_MAX_BYTES);
    assert!(EmailAddress::parse(&at_limit).is_ok());
    let over = format!("{}@{}", "a".repeat(64), domain_for(limits::EMAIL_MAX_BYTES - 64));
    assert_eq!(over.len(), limits::EMAIL_MAX_BYTES + 1);
    assert_eq!(EmailAddress::parse(&over), Err(EmailError::TooLong));
}

#[test]
fn ac_p0_t2_email_errors_and_debug_never_echo_input() {
    let secret = "jean.dupont.secret@exemple-prive.fr";
    let parsed = EmailAddress::parse(secret).expect("adresse valide");
    assert!(!format!("{parsed:?}").contains("dupont"));
    assert!(!format!("{parsed:#?}").contains("exemple-prive"));
    for input in
        ["jean.dupont.secret@@exemple-prive.fr", "jean dupont@exemple-prive.fr", "jean.dupont@exemple_prive.fr"]
    {
        let err = EmailAddress::parse(input).expect_err("adresse invalide");
        for text in [err.to_string(), format!("{err:?}")] {
            assert!(!text.contains("dupont") && !text.contains("exemple"), "erreur qui répète l'entrée : {text}");
        }
    }
}

/// P2-T2b : le texte de débogage dit que l'adresse est masquée, sans jamais la montrer (journaux sans donnée personnelle).
#[test]
fn ac_p2_t2b_debug_masks_the_address() {
    let shown = EmailAddress::parse("nadia@example.net").map(|email| format!("{email:?}"));
    assert_eq!(shown, Ok("EmailAddress(<masquée>)".to_owned()));
}
