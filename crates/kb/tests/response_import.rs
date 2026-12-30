//! Fichier des réponses types reprises d'un ancien outil (P4-T3c). Jeu inventé : `fixtures/articles-import/responses.json`.

use domain::import_key::ImportKey;
use domain::response::{AllowedLinks, ResponseError, ResponseScope};
use domain::{Locale, limits};
use kb::help_import::{Fault, FileError, Refused};
use kb::response_import::{SavedReply, read};
use serde_json::{Value, json};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SAMPLE: &str = include_str!("fixtures/articles-import/responses.json");

fn load(json: &str) -> R<Result<Vec<Result<SavedReply, Refused>>, FileError>> {
    Ok(read(json.as_bytes(), &AllowedLinks::parse(&["example.org/aide"])?))
}

/// Le jeu d'essai se lit en entier ; la langue d'origine passe devant, les autres gardent leur ordre.
#[test]
fn ac_p4_t3_sample_responses_read() -> R {
    let replies = load(SAMPLE)??;
    let read = |at: usize| replies.get(at).and_then(|r| r.as_ref().ok()).ok_or("refusée");
    let langs: Vec<String> = read(0)?.texts.iter().map(|t| t.locale.to_string()).collect();
    assert_eq!((replies.len(), langs), (2, vec!["fr".to_owned(), "en".to_owned(), "ar".to_owned()]));
    assert_eq!((read(0)?.scope, read(1)?.scope), (ResponseScope::Public, ResponseScope::Agents));
    let emails: Vec<bool> = read(0)?.texts.iter().map(|t| t.translation.email().is_some()).collect();
    assert_eq!(emails, [true, false, false]);
    Ok(())
}

#[test]
fn ac_p4_t3_whole_responses_file_refused() -> R {
    let envelope = |format: u32, n: usize| json!({"format": format, "responses": vec![1; n]}).to_string();
    let max = limits::RESPONSE_LIST_MAX;
    for (json, why) in [
        (envelope(2, 0), FileError::Format),
        (envelope(1, max + 1), FileError::TooMany),
        ("{\n secret".to_owned(), FileError::Json { line: 2, column: 2 }),
    ] {
        assert_eq!(load(&json)?.err(), Some(why));
    }
    assert_eq!(load(&envelope(1, max))??.len(), max);
    let padded = |size: usize| {
        let mut json = envelope(1, 0);
        json.push_str(&" ".repeat(size - json.len()));
        json
    };
    assert!(load(&padded(limits::RESPONSE_IMPORT_MAX_BYTES))?.is_ok());
    assert_eq!(load(&padded(limits::RESPONSE_IMPORT_MAX_BYTES + 1))?.err(), Some(FileError::TooLarge));
    Ok(())
}

/// Une seule langue refusée refuse la réponse, et la nomme ; les autres réponses passent.
#[test]
fn ac_p4_t3_each_response_checked_alone() -> R {
    let text = |lang: &str, body: &str| json!({"lang": lang, "title": "T", "body": body});
    let ok = |id: &str| json!({"id": id, "scope": "agents", "origin": "fr", "texts": [text("fr", "x")]});
    let with = |name: &str, value: Value| {
        let mut reply = ok("k");
        reply[name] = value;
        reply
    };
    let ar = Locale::parse("ar")?;
    let bad = |second: Value| with("texts", json!([text("fr", "x"), second]));
    for (reply, key, fault) in [
        (json!(3), None, Fault::Shape),
        (with("extra", json!(1)), Some("k"), Fault::Shape),
        (with("scope", json!("all")), Some("k"), Fault::Shape),
        (with("id", json!("../k")), None, Fault::Key),
        (with("origin", json!("ar")), Some("k"), Fault::Origin),
        (with("origin", json!("?")), Some("k"), Fault::Language),
        (bad(text("fr", "y")), Some("k"), Fault::Language),
        (bad(text("ar", "")), Some("k"), Fault::Response(ar, ResponseError::Empty)),
        (bad(text("ar", "Écrivez à a@example.org")), Some("k"), Fault::Response(ar, ResponseError::EmailAddress)),
        (bad(text("ar", "[x](https://example.net/)")), Some("k"), Fault::Response(ar, ResponseError::LinkNotAllowed)),
        // Une règle de la saisie seulement : coordonnée coupée par du gras.
        (bad(text("ar", "**exemple**.com")), Some("k"), Fault::Response(ar, ResponseError::WebAddress)),
        (bad(json!({"lang": "ar", "title": " ", "body": "x"})), Some("k"), Fault::Response(ar, ResponseError::Title)),
        (
            bad(json!({"lang": "ar", "title": "T", "body": "x", "email": "{{inconnue}}"})),
            Some("k"),
            Fault::Response(ar, ResponseError::UnknownVariable),
        ),
        (ok("first"), Some("first"), Fault::Twice),
    ] {
        let file = json!({"format": 1, "responses": [ok("first"), reply, ok("last")]}).to_string();
        let read = load(&file)??;
        let key = key.map(ImportKey::parse).transpose()?;
        assert_eq!(read.get(1), Some(&Err(Refused { place: 2, key, fault })), "{file}");
        assert!(read.first().is_some_and(Result::is_ok) && read.get(2).is_some_and(Result::is_ok));
    }
    let link =
        json!({"format": 1, "responses": [with("texts", json!([text("fr", "[x](https://example.org/aide/a)")]))]});
    assert!(load(&link.to_string())??.iter().all(Result::is_ok));
    Ok(())
}
