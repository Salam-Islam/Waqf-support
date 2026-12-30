//! P0-T2b et P0-T2d : identifiants typés, numéro de conversation `<préfixe>-n` et préfixe configurable (ADR 0014).

use domain::{
    AgentId, BotOpId, CatalogueItemId, ContactId, ConversationId, ConversationNumber, ConversationNumberError,
    ConversationPrefix, ConversationPrefixError, IdError, RuleId, TeamId, limits,
};
use proptest::prelude::*;
use uuid::Uuid;

const SAMPLE: &str = "0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b";

/// Préfixes valides quelconques : 1 à 5 lettres majuscules ASCII.
fn any_prefix() -> impl Strategy<Value = ConversationPrefix> {
    "[A-Z]{1,5}".prop_filter_map("préfixe valide", |p| ConversationPrefix::parse(&p).ok())
}

#[test]
fn ac_p0_t2_ids_roundtrip_in_lowercase() {
    let upper = SAMPLE.to_ascii_uppercase();
    for input in [SAMPLE, upper.as_str()] {
        assert_eq!(ConversationId::parse(input).map(|i| i.to_string()), Ok(SAMPLE.to_string()));
        assert_eq!(AgentId::parse(input).map(|i| i.to_string()), Ok(SAMPLE.to_string()));
        assert_eq!(ContactId::parse(input).map(|i| i.to_string()), Ok(SAMPLE.to_string()));
    }
    let uuid = Uuid::parse_str(SAMPLE).expect("uuid de test");
    assert_eq!(ConversationId::from_uuid(uuid).map(|i| i.as_uuid()), Ok(uuid));
    assert_eq!(AgentId::from_uuid(uuid).map(|i| i.as_uuid()), Ok(uuid));
    assert_eq!(ContactId::from_uuid(uuid).map(|i| i.as_uuid()), Ok(uuid));
}

/// La taille d'un événement est celle d'avant les règles : plus gros, les preuves Kani dépassent la mémoire de la CI.
#[test]
fn ac_p1_t13e_rule_and_team_ids_roundtrip_and_stay_small() {
    let uuid = Uuid::parse_str(SAMPLE).expect("uuid de test");
    assert_eq!(RuleId::parse(SAMPLE).map(|i| i.as_uuid()), Ok(uuid));
    assert_eq!(TeamId::parse(SAMPLE).map(|i| i.as_uuid()), Ok(uuid));
    assert_eq!(RuleId::parse("00000000-0000-0000-0000-000000000000"), Err(IdError::Nil));
    assert_eq!(CatalogueItemId::parse("00000000-0000-0000-0000-000000000000"), Err(IdError::Nil));
    assert_eq!((size_of::<Option<RuleId>>(), size_of::<Option<CatalogueItemId>>()), (16, 16));
    assert_eq!(size_of::<domain::decide::Event>(), 48);
}

#[test]
fn ac_p5_t3_operation_id_roundtrip() {
    let uuid = Uuid::parse_str(SAMPLE).expect("uuid de test");
    assert_eq!(BotOpId::parse(SAMPLE).map(|i| i.as_uuid()), Ok(uuid));
    assert_eq!(BotOpId::parse(&SAMPLE.to_ascii_uppercase()).map(|i| i.as_uuid()), Ok(uuid));
    assert!(BotOpId::parse("00000000-0000-0000-0000-000000000000").is_err());
    assert!(BotOpId::parse("pas-un-uuid").is_err());
}

#[test]
fn ac_p0_t2_ids_reject_nil_and_non_canonical_forms() {
    assert_eq!(ConversationId::from_uuid(Uuid::nil()), Err(IdError::Nil));
    assert_eq!(AgentId::from_uuid(Uuid::nil()), Err(IdError::Nil));
    assert_eq!(ContactId::from_uuid(Uuid::nil()), Err(IdError::Nil));
    assert_eq!(ConversationId::parse("00000000-0000-0000-0000-000000000000"), Err(IdError::Nil));

    let simple = SAMPLE.replace('-', "");
    let braces = format!("{{{SAMPLE}}}");
    let urn = format!("urn:uuid:{SAMPLE}");
    let invalid: Vec<String> = vec![
        simple,
        braces,
        urn,
        String::new(),
        format!(" {SAMPLE}"),
        format!("{SAMPLE} "),
        format!("{SAMPLE}\n"),
        SAMPLE.replace('-', "_"),
        SAMPLE.replace('a', "g"),
        SAMPLE[1..].to_string(),
        format!("{SAMPLE}0"),
        "0190a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5\u{e9}".to_string(),
        "٠١٩٠a1b2-c3d4-7e5f-8a9b-0c1d2e3f4a5b".to_string(),
    ];
    for input in invalid {
        assert_eq!(ConversationId::parse(&input), Err(IdError::Malformed), "refusé à tort : {input:?}");
        assert_eq!(AgentId::parse(&input), Err(IdError::Malformed));
        assert_eq!(ContactId::parse(&input), Err(IdError::Malformed));
    }
}

proptest! {
    #[test]
    fn prop_id_text_roundtrip(bits in 1u128..) {
        let uuid = Uuid::from_u128(bits);
        let id = ConversationId::from_uuid(uuid).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let text = id.to_string();
        prop_assert_eq!(text.len(), 36);
        prop_assert_eq!(&text, &text.to_ascii_lowercase());
        prop_assert_eq!(ConversationId::parse(&text), Ok(id));
        prop_assert_eq!(ConversationId::parse(&text.to_ascii_uppercase()), Ok(id));
    }

    #[test]
    fn prop_conversation_number_roundtrip(n in 1u64..=limits::CONVERSATION_NUMBER_MAX, prefix in any_prefix()) {
        let number = ConversationNumber::new(n).map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(number.get(), n);
        let text = number.to_text(&prefix);
        prop_assert_eq!(&text, &format!("{}-{n}", prefix.as_str()));
        prop_assert_eq!(ConversationNumber::parse(&text, &prefix), Ok(number));
    }

    /// Texte quelconque : jamais de panique ; un succès a exactement la forme canonique `<préfixe>-n`.
    #[test]
    fn prop_conversation_number_parse_total(input in "\\PC{0,40}", prefix in any_prefix()) {
        if let Ok(number) = ConversationNumber::parse(&input, &prefix) {
            prop_assert_eq!(number.to_text(&prefix), input);
        }
    }
}

#[test]
fn ac_p0_t2_rejects_invalid_conversation_numbers() {
    use ConversationNumberError::{Format, OutOfRange};
    // Préfixe d'une association dans sa configuration, pris comme exemple : le code n'en connaît aucun.
    let ws = || ConversationPrefix::parse("WS").expect("préfixe de test");
    let too_big = format!("WS-{}", u128::from(limits::CONVERSATION_NUMBER_MAX) + 1);
    let cases: Vec<(String, ConversationNumberError)> = vec![
        (String::new(), Format),
        ("WS".into(), Format),
        ("WS-".into(), Format),
        ("1234".into(), Format),
        ("WS1234".into(), Format),
        ("WS_1234".into(), Format),
        ("waqf-12".into(), Format),
        ("Ws-12".into(), Format),
        ("WS-01".into(), Format),
        ("WS-007".into(), Format),
        ("WS-+5".into(), Format),
        ("WS--5".into(), Format),
        ("WS- 5".into(), Format),
        (" WS-5".into(), Format),
        ("WS-5 ".into(), Format),
        ("WS-5\n".into(), Format),
        ("WS-5.0".into(), Format),
        ("WS-1e3".into(), Format),
        ("WS-1_000".into(), Format),
        ("[WS-5]".into(), Format),
        ("WS-٣".into(), Format),
        ("WS-５".into(), Format),
        ("WS-0".into(), OutOfRange),
        (too_big, OutOfRange),
        ("WS-99999999999999999999999999".into(), OutOfRange),
    ];
    for (input, expected) in cases {
        assert_eq!(ConversationNumber::parse(&input, &ws()), Err(expected), "entrée : {input:?}");
    }
    assert_eq!(ConversationNumber::new(0), Err(OutOfRange));
    assert_eq!(ConversationNumber::new(limits::CONVERSATION_NUMBER_MAX + 1), Err(OutOfRange));
    assert!(ConversationNumber::new(limits::CONVERSATION_NUMBER_MAX).is_ok());
    assert!(ConversationNumber::parse("WS-1", &ws()).is_ok());
    assert!(ConversationNumber::parse("WS-9223372036854775807", &ws()).is_ok());
}

#[test]
fn ac_p0_t2_conversation_prefix_rejects_invalid() {
    for bad in [
        "", "ABCDEF", "ws", "Ws", "M-Q", "WS-", "-WS", " WS", "WS ", "M Q", "M1", "1", "M_Q", "É", "ÀB", "ＭＱ", "Μ",
        "WS\n", "M\0",
    ] {
        assert_eq!(ConversationPrefix::parse(bad), Err(ConversationPrefixError::Invalid), "préfixe : {bad:?}");
    }
    for good in ["A", "WS", "ABCDE", "ZZZ"] {
        assert_eq!(ConversationPrefix::parse(good).map(|p| p.as_str().to_owned()), Ok(good.to_owned()));
    }
}

#[test]
fn ac_p0_t2_number_with_other_prefix_rejected() {
    let prefix = |p: &str| ConversationPrefix::parse(p).expect("préfixe de test");
    let twelve = ConversationNumber::new(12).expect("numéro de test");
    for (input, configured) in [
        ("AB-12", "WS"),
        ("WSX-12", "WS"),
        ("XMQ-12", "WS"),
        ("M-12", "WS"),
        ("WS-12", "M"),
        ("WS-12", "WSX"),
        ("WS-12", "QM"),
    ] {
        let configured = prefix(configured);
        assert_eq!(ConversationNumber::parse(input, &configured), Err(ConversationNumberError::Format), "{input:?}");
    }
    for p in ["AB", "M", "WSX", "QM"] {
        assert_eq!(ConversationNumber::parse(&format!("{p}-12"), &prefix(p)), Ok(twelve));
    }
}
