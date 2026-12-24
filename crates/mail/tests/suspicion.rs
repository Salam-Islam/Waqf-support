//! P1-T4b : raisons de suspicion (nom affiché trompeur, décision D6) et détails des DSN (D5).
//! Emails synthétiques : domaine protégé `example.org`, domaines extérieurs `example.net` et `example.com`.

use std::path::Path;

use domain::auth::AuthservId;
use domain::limits;
use domain::parsed::{DsnReport, ParseOutcome, ParsedEmail, SuspicionReason};
use mail::parse::parse;
use proptest::prelude::*;

type Error = Box<dyn std::error::Error>;
type TestResult = Result<(), Error>;

fn parsed(raw: &str) -> Result<ParsedEmail, Error> {
    let trusted = AuthservId::parse("mx.example.org")?;
    match parse(raw.as_bytes(), Some(&trusted), &["example.org".to_owned()]) {
        ParseOutcome::Parsed(email) => Ok(*email),
        ParseOutcome::Refused(refusal) => Err(format!("refusé : {refusal:?}").into()),
    }
}

fn from(from: &str) -> Result<Vec<SuspicionReason>, Error> {
    let raw = format!(
        "Authentication-Results: mx.example.org; dmarc=pass header.from=example.net\r\nFrom: {from}\r\n\
         To: support@example.org\r\nSubject: Question\r\nMessage-ID: <s1@example.net>\r\n\r\nBonjour.\r\n"
    );
    Ok(parsed(&raw)?.suspicion)
}

/// D6 : un domaine extérieur dont le nom affiché imite un domaine protégé, homoglyphes compris.
#[test]
fn ac_p1_t4_display_name_impersonation_suspicious() -> TestResult {
    let impersonation = vec![SuspicionReason::DisplayNameImpersonation];
    for name in [
        "Support Example <x@example.net>",
        "\"support@example.org\" <x@example.net>",
        "EXAMP1E Support <x@example.net>",
        "=?utf-8?B?0LV4YW1wbGU=?= <x@example.net>",
        "\"E x a m p l e\" <x@example.net>",
        "=?utf-8?Q?=CE=B5xample?= <x@example.net>",
    ] {
        assert_eq!(from(name)?, impersonation, "{name:?}");
    }
    let fixture = parsed(&fixture("34-display-name-impersonation.eml")?)?;
    assert_eq!(fixture.suspicion, impersonation);
    for name in ["Nadia <nadia@example.net>", "Exam Center <x@example.net>", "x@example.net", "Ex <x@example.net>"] {
        assert_eq!(from(name)?, Vec::<SuspicionReason>::new(), "{name:?}");
    }
    Ok(())
}

#[test]
fn ac_p1_t4_display_name_from_protected_domain_ok() -> TestResult {
    let raw = "Authentication-Results: mx.example.org; dmarc=pass header.from=example.org\r\n\
               From: Support Example <support@example.org>\r\nTo: x@example.net\r\nSubject: Note\r\n\r\nBonjour.\r\n";
    assert!(!parsed(raw)?.is_suspicious());
    // Sans DMARC pass, la raison est l'authentification, jamais le nom affiché.
    let forged = raw.replace("dmarc=pass", "dmarc=fail");
    assert_eq!(parsed(&forged)?.suspicion, vec![SuspicionReason::DmarcNotPass]);
    Ok(())
}

fn fixture(name: &str) -> Result<String, Error> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/mail").join(name);
    Ok(String::from_utf8_lossy(&std::fs::read(path)?).into_owned())
}

#[test]
fn ac_p1_t4_dsn_failed_recipients_extracted() -> TestResult {
    let report = |failed: &[&str], delayed: &[&str], original: &str| DsnReport {
        gone: failed.iter().map(|a| (*a).to_owned()).collect(),
        failed: failed.iter().map(|s| (*s).to_owned()).collect(),
        delayed: delayed.iter().map(|s| (*s).to_owned()).collect(),
        original_message_id: Some(original.to_owned()),
    };
    for (name, expected) in [
        ("16-dsn-failure.eml", report(&["inconnu@example.net"], &[], "0189dead@reply.example.org")),
        ("17-dsn-delay.eml", report(&[], &["lent@example.net"], "0189beef@reply.example.org")),
        ("35-dsn-multiple.eml", report(&["un@example.net"], &["deux@example.net"], "0189f00d@reply.example.org")),
    ] {
        assert_eq!(parsed(&fixture(name)?)?.dsn, Some(expected), "{name}");
    }
    // Un bounce non standard n'a aucun détail : il ne marquera jamais d'adresse (D5).
    assert_eq!(parsed(&fixture("32-bounce-nonstandard.eml")?)?.dsn, None);
    assert_eq!(parsed(&fixture("01-simple-fr.eml")?)?.dsn, None);
    Ok(())
}

fn dsn(recipients: usize) -> String {
    let groups: String = (0..recipients)
        .map(|i| format!("\r\nFinal-Recipient: rfc822; r{i}@example.net\r\nAction: failed\r\nStatus: 5.1.1\r\n"))
        .collect();
    format!(
        "From: mailer-daemon@mx.example.net\r\nTo: support@example.org\r\nSubject: Echec\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/report; report-type=delivery-status; boundary=\"b\"\r\n\r\n--b\r\n\
         Content-Type: message/delivery-status\r\n\r\nReporting-MTA: dns; mx.example.net\r\n{groups}--b--\r\n"
    )
}

/// Audit du 22 déc. 2026 (07, E16) : un avis encodé en base64, ou dans la forme internationale (RFC 6533), est lu comme
/// les autres, `Message-ID` replié sur la ligne suivante compris.
#[test]
fn ac_p2_t4_encoded_or_international_dsn_read() -> TestResult {
    // Une fois décodés : « Final-Recipient: rfc822; nadia@example.net » (puis « utf-8; … »), « Action: failed », et les
    // en-têtes de la réponse d'origine.
    const RFC822: &str = "UmVwb3J0aW5nLU1UQTogZG5zOyBteC5leGFtcGxlLm5ldA0KDQpGaW5hbC1SZWNpcGllbnQ6IHJmYzgyMjsgbmFkaWFAZXhhbXBsZS5uZXQNCkFjdGlvbjogZmFpbGVkDQo=";
    const UTF8: &str = "UmVwb3J0aW5nLU1UQTogZG5zOyBteC5leGFtcGxlLm5ldA0KDQpGaW5hbC1SZWNpcGllbnQ6IHV0Zi04OyBuYWRpYUBleGFtcGxlLm5ldA0KQWN0aW9uOiBmYWlsZWQNCg==";
    const HEADERS: &str = "U3ViamVjdDogUmUNCk1lc3NhZ2UtSUQ6DQogPDAxOTBhOGYwQHJlcGx5LmV4YW1wbGUub3JnPg0K";
    let encoded = "\r\nContent-Transfer-Encoding: base64\r\n\r\n";
    let headers = "Subject: Re\r\nMessage-ID:\r\n <0190a8f0@reply.example.org>\r\n";
    for (test, status, original) in [
        (
            "base64",
            format!("message/delivery-status{encoded}{RFC822}"),
            format!("text/rfc822-headers{encoded}{HEADERS}"),
        ),
        (
            "rfc 6533",
            format!("message/global-delivery-status{encoded}{UTF8}"),
            format!("message/global-headers\r\n\r\n{headers}"),
        ),
    ] {
        let raw = format!(
            "From: mailer-daemon@mx.example.net\r\nTo: support@example.org\r\nSubject: Echec\r\nMIME-Version: 1.0\r\n\
             Content-Type: multipart/report; report-type=delivery-status; boundary=\"b\"\r\n\r\n\
             --b\r\nContent-Type: {status}\r\n--b\r\nContent-Type: {original}\r\n--b--\r\n"
        );
        let report = parsed(&raw)?.dsn.ok_or("DSN attendu")?;
        assert_eq!(report.failed, ["nadia@example.net"], "{test}");
        assert_eq!(report.original_message_id.as_deref(), Some("0190a8f0@reply.example.org"), "{test}");
    }
    Ok(())
}

/// Seule la partie des en-têtes d'origine nomme notre envoi : le texte de l'avis peut citer n'importe quel `Message-ID`.
#[test]
fn ac_p2_t4_dsn_text_never_names_our_message() -> TestResult {
    let raw = "From: mailer-daemon@mx.example.net\r\nSubject: Echec\r\nMIME-Version: 1.0\r\n\
               Content-Type: multipart/report; report-type=delivery-status; boundary=\"b\"\r\n\r\n\
               --b\r\nContent-Type: text/plain\r\n\r\nMessage-ID: <autre@reply.example.org>\r\n\
               --b\r\nContent-Type: message/delivery-status\r\n\r\nReporting-MTA: dns; mx.example.net\r\n\r\n\
               Final-Recipient: rfc822; nadia@example.net\r\nAction: failed\r\n--b--\r\n";
    let report = parsed(raw)?.dsn.ok_or("DSN attendu")?;
    assert_eq!(report.failed, ["nadia@example.net"]);
    assert_eq!(report.original_message_id, None);
    Ok(())
}

#[test]
fn ac_p1_t4_dsn_bounded() -> TestResult {
    let report = parsed(&dsn(limits::PARSED_MAX_RECIPIENTS + 50))?.dsn.ok_or("DSN attendu")?;
    assert_eq!(report.failed.len(), limits::PARSED_MAX_RECIPIENTS);
    assert_eq!(report.failed.first().map(String::as_str), Some("r0@example.net"));
    Ok(())
}

proptest! {
    /// Chaque raison au plus une fois, et dans un ordre stable.
    #[test]
    fn prop_suspicion_reasons_unique_and_bounded(name in "\\PC{0,40}", dmarc in prop::sample::select(vec!["pass", "fail"]),
        domain in prop::sample::select(vec!["example.org", "example.net"]), twice in any::<bool>()) {
        let second = if twice { "From: autre@example.net\r\n" } else { "" };
        let raw = format!(
            "Authentication-Results: mx.example.org; dmarc={dmarc} header.from={domain}\r\nFrom: \"{}\" <a@{domain}>\r\n{second}\
             Subject: Q\r\n\r\nB\r\n", name.replace(['"', '\\'], "")
        );
        if let Ok(email) = parsed(&raw) {
            let mut sorted = email.suspicion.clone();
            sorted.sort();
            sorted.dedup();
            prop_assert_eq!(&sorted, &email.suspicion);
            prop_assert!(email.suspicion.len() <= 3);
        }
    }
}

/// Le code étendu (`Status`) dit seul que l'adresse n'existe pas ; sans lui, l'échec reste un échec ordinaire.
#[test]
fn ac_p2_t27_dsn_status_read_per_recipient() -> TestResult {
    let groups: String =
        [("a", "Status: 5.1.1\r\n"), ("b", "Status: 5.2.2\r\n"), ("c", ""), ("d", "Status: n'importe\r\n")]
            .map(|(who, status)| {
                format!("\r\nFinal-Recipient: rfc822; {who}@example.net\r\nAction: failed\r\n{status}")
            })
            .concat();
    let delayed = "\r\nFinal-Recipient: rfc822; e@example.net\r\nAction: delayed\r\nStatus: 5.1.1\r\n";
    let raw = dsn(0).replace("mx.example.net\r\n--b--", &format!("mx.example.net\r\n{groups}{delayed}--b--"));
    let report = parsed(&raw)?.dsn.ok_or("DSN attendu")?;
    assert_eq!(report.failed.len(), 4);
    assert_eq!(report.gone, ["a@example.net"]);
    Ok(())
}
