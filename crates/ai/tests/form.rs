//! P6-T9c (ADR 0026) : fiche à choix fermés. Une valeur hors liste, et rien ne part.

use ai::form::{Choices, Form, FormError};
use serde_json::{Value, json};

type R = Result<(), FormError>;

fn choices() -> Result<Choices, FormError> {
    Choices::new(&["ecran-noir", "horaires"], &["ecran", "mobile"], &["redemarrer", "mise-a-jour"], &["6.12", "6.12.3"])
}

fn full() -> Value {
    json!({ "topic": "ecran-noir", "product": "ecran", "language": "ar", "version": "6.12.3",
            "tried": ["redemarrer", "mise-a-jour", "redemarrer"] })
}

fn with(field: &str, new: Value) -> Result<Form, FormError> {
    let mut value = full();
    if let Some(map) = value.as_object_mut() {
        map.insert(field.to_owned(), new);
    }
    Form::parse(&value.to_string(), &choices()?)
}

#[test]
fn ac_p6_t9_form_text_holds_only_listed_values() -> R {
    let form = Form::parse(&full().to_string(), &choices()?)?;
    let text = "sujet: ecran-noir\nlangue: ar\nproduit: ecran\nversion: 6.12.3\nessais: mise-a-jour, redemarrer";
    assert_eq!(form.text(), text);
    let empty = json!({ "topic": "horaires", "product": null, "language": "en", "version": null, "tried": [] });
    assert_eq!(Form::parse(&empty.to_string(), &choices()?)?.text(), "sujet: horaires\nlangue: en");
    assert_eq!(with("language", json!("fr"))?.text().lines().nth(1), Some("langue: fr"));
    Ok(())
}

#[test]
fn ac_p6_t9_form_value_outside_the_list_sends_nothing() -> R {
    for (field, value) in [
        ("topic", json!("Karim Benali")),
        ("topic", json!("Ecran-noir")),
        ("topic", json!("ecran-noir ")),
        ("product", json!("ali@example.org")),
        ("product", json!("redemarrer")),
        ("language", json!("ali")),
        ("version", json!("0612345678")),
        ("version", json!("12.03.85")),
        ("version", json!("06.12.34")),
        ("version", json!("6.1")),
        ("version", json!("")),
        ("version", json!("Karim")),
        ("tried", json!(["redemarrer", "Karim"])),
    ] {
        assert_eq!(with(field, value.clone()), Err(FormError::NotListed), "{field} = {value}");
    }
    for (field, value) in [
        ("topic", json!(null)),
        ("product", json!(3)),
        ("language", json!(null)),
        ("version", json!(6)),
        ("tried", json!("redemarrer")),
        ("tried", json!([1])),
        ("tried", json!(vec!["redemarrer"; 101])),
        ("note", json!("Karim")),
    ] {
        assert_eq!(with(field, value.clone()), Err(FormError::Malformed), "{field} = {value}");
    }
    assert!(with("tried", json!(vec!["redemarrer"; 100])).is_ok());
    assert_eq!(with("topic", json!("other")), Err(FormError::OtherTopic));
    for text in ["", "[]", "{}", "Karim {}", r#"{"a":1,"b":1,"c":1,"d":1,"e":1}"#] {
        assert_eq!(Form::parse(text, &choices()?), Err(FormError::Malformed), "{text}");
    }
    Ok(())
}

#[test]
fn ac_p6_t9_form_choices_are_short_codes() {
    let one = |code: &str| Choices::new(&["ok"], &[code], &[], &[]).is_ok();
    assert!(one(&"a".repeat(40)) && one("a-1"));
    for bad in ["", "Écran", "deux mots", "a\nb", "MAJ", "0612345678", "6-a", &"a".repeat(41)] {
        assert!(!one(bad), "{bad:?}");
    }
    assert!(Choices::new(&[], &[], &[], &[]).is_err());
    assert!(Choices::new(&["other"], &[], &[], &[]).is_err());
    assert!(Choices::new(&["a"; 100], &[], &[], &[]).is_ok());
    assert!(Choices::new(&["a"; 101], &[], &[], &[]).is_err());
    let version = |text: &str| Choices::new(&["ok"], &[], &[], &[text]).is_ok();
    assert!(version("6.12") && !version("6.12-beta") && !version(""));
}
