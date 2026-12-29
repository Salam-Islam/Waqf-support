//! P1-T3b : analyse des emails stockés (mail-parser, ADR 0015). Corpus synthétique `fixtures/mail/` : adresses
//! `example.org` et `example.net`, textes inventés, aucune donnée réelle.

use std::path::Path;

use domain::attachment::FileKind;
use domain::auth::{AuthResults, AuthVerdict, AuthservId};
use domain::limits;
use domain::parsed::{IdempotenceKey, KeyAuth, ParseOutcome, ParseRefusal, ParsedEmail};
use mail::html::{Sanitized, sanitize};
use mail::parse::{attachment_files, parse};
use proptest::prelude::*;

type Error = Box<dyn std::error::Error>;
type TestResult = Result<(), Error>;

fn fixture(name: &str) -> Result<Vec<u8>, Error> {
    Ok(std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/mail").join(name))?)
}

fn parsed(raw: &[u8]) -> Result<ParsedEmail, Error> {
    let trusted = AuthservId::parse("mx.example.org")?;
    match parse(raw, Some(&trusted), &["example.org".to_owned()]) {
        ParseOutcome::Parsed(email) => Ok(*email),
        ParseOutcome::Refused(refusal) => Err(format!("refusé : {refusal:?}").into()),
    }
}

/// AC-MAIL-IN-5 : sujet (RFC 2047) et corps en Windows-1256 décodés en arabe.
#[test]
fn ac_p1_t3_windows_1256_decoded() -> TestResult {
    let email = parsed(&fixture("02-windows-1256.eml")?)?;
    assert_eq!(email.subject, "سؤال عن الأوقات");
    assert_eq!(email.text.as_deref(), Some("السلام عليكم، ما هو وقت صلاة الفجر في مسجدنا؟\r\n"));
    Ok(())
}

#[test]
fn ac_p1_t3_iso_8859_6_and_encoded_words() -> TestResult {
    let arabic = parsed(&fixture("03-iso-8859-6.eml")?)?;
    assert_eq!((arabic.subject.as_str(), arabic.text.as_deref()), ("مرحبا", Some("شكرا جزيلا\r\n")));
    let latin = parsed(&fixture("12-latin1.eml")?)?;
    assert_eq!(
        (latin.subject.as_str(), latin.text.as_deref()),
        ("Problème d'écran", Some("L'écran affiche « Erreur ».\r\n"))
    );
    // RFC 2231 : nom de pièce jointe encodé en UTF-8.
    let attached = parsed(&fixture("05-attachment-2231.eml")?)?;
    let names: Vec<Option<&str>> = attached.attachments.iter().map(|a| a.name.as_deref()).collect();
    assert_eq!(names, [Some("صورة.png")]);
    Ok(())
}

/// P1-T7a : chaque pièce jointe sort avec son contenu décodé, un type lu dans ce contenu (jamais dans le nom ni dans
/// le type annoncé) et un nom nettoyé. Un programme annoncé comme PDF est reconnu « autre » ; une photo annoncée
/// comme programme, avec un chemin dans son nom, reste une photo au nom sûr.
#[test]
fn ac_p1_t7_attachment_files_typed_by_content() -> Result<(), Error> {
    let files = attachment_files(&fixture("05-attachment-2231.eml")?);
    let seen: Vec<_> =
        files.iter().map(|f| (f.name.as_str(), f.kind, f.declared_mime.as_str(), &f.content[..])).collect();
    assert_eq!(seen, [("صورة.png", FileKind::Png, "image/png", &b"\x89PNG\r\n\x1a\n"[..])]);
    let raw = "From: a@example.net\r\nMessage-ID: <t7@example.net>\r\nMIME-Version: 1.0\r\n\
        Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nSalam\r\n\
        --b\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"facture.pdf\"\r\n\
        Content-Transfer-Encoding: base64\r\n\r\nTVqQAAMAAAA=\r\n\
        --b\r\nContent-Type: application/x-msdownload\r\nContent-Disposition: attachment; filename=\"../../x.exe\"\r\n\
        Content-Transfer-Encoding: base64\r\n\r\n/9j/4AAQSkZJRg==\r\n--b--\r\n";
    let files = attachment_files(raw.as_bytes());
    let seen: Vec<_> = files.iter().map(|f| (f.name.as_str(), f.kind, f.declared_mime.as_str())).collect();
    assert_eq!(
        seen,
        [
            ("facture.pdf", FileKind::Other, "application/pdf"),
            ("x.exe.jpg", FileKind::Jpeg, "application/x-msdownload")
        ]
    );
    assert_eq!(parsed(raw.as_bytes())?.attachments.len(), files.len());
    // Photo « en ligne » (téléphone), sans nom ni disposition de pièce jointe : elle sort aussi. Un message imbriqué
    // compte pour un seul fichier, en quarantaine ; la pièce qu'il contient ne sort pas.
    let raw = "From: a@example.net\r\nMessage-ID: <t7b@example.net>\r\nMIME-Version: 1.0\r\n\
        Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nSalam\r\n\
        --b\r\nContent-Type: image/jpeg\r\nContent-Disposition: inline\r\n\
        Content-Transfer-Encoding: base64\r\n\r\n/9j/4AAQSkZJRg==\r\n\
        --b\r\nContent-Type: message/rfc822\r\n\r\nFrom: b@example.net\r\nMIME-Version: 1.0\r\n\
        Content-Type: multipart/mixed; boundary=\"c\"\r\n\r\n--c\r\nContent-Type: application/pdf\r\n\
        Content-Disposition: attachment; filename=\"dedans.pdf\"\r\n\r\n%PDF-1.7\r\n--c--\r\n--b--\r\n";
    let files = attachment_files(raw.as_bytes());
    let seen: Vec<_> = files.iter().map(|f| (f.name.as_str(), f.kind)).collect();
    assert_eq!(seen, [("piece-jointe.jpg", FileKind::Jpeg), ("piece-jointe", FileKind::Other)]);
    assert_eq!(parsed(raw.as_bytes())?.attachments.len(), files.len());
    // Un brut que l'analyse refuse (trop de parties) ne donne aucune pièce.
    assert!(attachment_files(&wide(limits::MAX_MIME_PARTS + 1)).is_empty());
    Ok(())
}

/// Un message `multipart/mixed` fait de ces parties (en-têtes et contenu de chacune).
fn mixed(parts: &[&str]) -> Vec<u8> {
    let mut email = String::from(
        "From: a@example.net\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n",
    );
    for part in parts {
        email.push_str(&format!("--b\r\n{part}\r\n"));
    }
    email.push_str("--b--\r\n");
    email.into_bytes()
}

const PHOTO: &str = "Content-Type: image/jpeg\r\nContent-Disposition: inline; filename=\"image0.jpeg\"\r\n\
                     Content-Transfer-Encoding: base64\r\n\r\n/9j/4AAQSkZJRg==";

/// Audit du 22 déc. 2026 (E1) : une photo « en ligne » placée avant le texte faisait perdre tout le texte.
#[test]
fn ac_p1_t3_text_after_inline_photo_kept() -> TestResult {
    let email = parsed(&mixed(&[PHOTO, "Content-Type: text/plain\r\n\r\nSalam, l'ecran est noir"]))?;
    assert_eq!(email.text.as_deref(), Some("Salam, l'ecran est noir"));
    assert_eq!((email.html, email.attachments.len()), (None, 1));
    // Une photo seule : aucun texte, pas un texte vide.
    assert_eq!(parsed(&mixed(&[PHOTO]))?.text, None);
    Ok(())
}

/// E1 : le texte en plusieurs morceaux sort en entier et dans l'ordre ; un morceau vide n'ajoute rien.
#[test]
fn ac_p1_t3_every_text_part_kept_in_order() -> TestResult {
    let text = |t: &str| format!("Content-Type: text/plain\r\n\r\n{t}");
    let email = parsed(&mixed(&[&text("Avant"), PHOTO, &text(" "), PHOTO, &text("Apres")]))?;
    assert_eq!((email.text.as_deref(), email.attachments.len()), (Some("Avant\n\nApres"), 2));
    // Un premier morceau vide disparaît, sans ligne vide à sa place.
    let email = parsed(&mixed(&[&text(" "), PHOTO, &text("Salam")]))?;
    assert_eq!(email.text.as_deref(), Some("Salam"));
    // Deux versions identiques du même texte ne s'affichent qu'une fois.
    let both = String::from_utf8(mixed(&[&text("Salam"), &text("Salam ")]))?.replace("/mixed", "/alternative");
    assert_eq!(parsed(both.as_bytes())?.text.as_deref(), Some("Salam"));
    // Répété de part et d'autre d'une photo, il a été écrit deux fois.
    let email = parsed(&mixed(&[&text("Oui"), PHOTO, &text("Oui")]))?;
    assert_eq!(email.text.as_deref(), Some("Oui\n\nOui"));
    // La limite de taille vaut pour l'ensemble.
    let long = "a".repeat(limits::PARSED_MAX_BODY_CHARS - 3);
    let email = parsed(&mixed(&[&text(&long), PHOTO, &text("Apres")]))?;
    assert_eq!(email.text, Some(format!("{long}\n\nA")));
    Ok(())
}

#[test]
fn ac_p1_t3_every_html_part_kept_in_order() -> TestResult {
    let html = |t: &str| format!("Content-Type: text/html\r\n\r\n<p>{t}</p>");
    let email = parsed(&mixed(&[PHOTO, &html("Avant"), PHOTO, &html("Apres")]))?;
    assert_eq!((email.html.as_deref(), email.text), (Some("<p>Avant</p>\n\n<p>Apres</p>"), None));
    Ok(())
}

/// Audit du 22 déc. 2026 (E6) : le HTML n'est jamais coupé en silence. Jusqu'à la borne du nettoyage il arrive entier ;
/// au-delà, le nettoyage le refuse (texte seul, tiré du HTML au traitement s'il n'y en a pas d'autre).
#[test]
fn ac_p1_t6_long_html_whole_or_refused() -> TestResult {
    let html = |body: &str| format!("Content-Type: text/html\r\n\r\n{body}");
    let max = limits::EMAIL_HTML_MAX_KIB * 1024;
    let whole = format!("<p>{}</p><p>Salam</p>", "a".repeat(max - 19));
    assert_eq!(whole.len(), max);
    let email = parsed(html(&whole).as_bytes())?;
    assert!(email.html.as_deref() == Some(whole.as_str()), "HTML coupé sous la borne");
    // Des contrôles bidirectionnels, retirés avant l'analyse, ne ramènent pas un HTML coupé sous la borne.
    for filler in ["a", "é", "a\u{202E}"] {
        let long = format!("<p>Salam</p><p>{}</p>", filler.repeat(max));
        let email = parsed(html(&long).as_bytes())?;
        assert!(sanitize(&email.html.ok_or("HTML absent")?) == Sanitized::TooLarge, "{filler:?}");
    }
    // Un seul octet de trop, sans balise que le nettoyage refermerait : refusé aussi, pas coupé à la borne.
    let email = parsed(html(&format!("<p>Salam</p>{}", "a".repeat(max - 11))).as_bytes())?;
    assert!(sanitize(&email.html.ok_or("HTML absent")?) == Sanitized::TooLarge, "un octet de trop");
    Ok(())
}

/// `n` conteneurs multipart imbriqués sous le message.
fn nested(n: usize) -> Vec<u8> {
    let mut email = String::from("From: a@example.net\r\nMessage-ID: <deep@example.net>\r\n");
    for level in 0..n {
        email.push_str(&format!("Content-Type: multipart/mixed; boundary=\"b{level}\"\r\n\r\n--b{level}\r\n"));
    }
    email.push_str("Content-Type: text/plain\r\n\r\nfond\r\n");
    for level in (0..n).rev() {
        email.push_str(&format!("--b{level}--\r\n"));
    }
    email.into_bytes()
}

/// Profondeur MIME : au plus `MAX_MIME_DEPTH` conteneurs, message compris ; au-delà, refusé (brut gardé, décision D4).
#[test]
fn ac_p1_t3_mime_depth_over_20_refused() -> TestResult {
    parsed(&nested(limits::MAX_MIME_DEPTH - 1))?;
    assert_eq!(parse(&nested(limits::MAX_MIME_DEPTH), None, &[]), ParseOutcome::Refused(ParseRefusal::MimeTooDeep));
    Ok(())
}

/// Un multipart de `n` parties texte.
fn wide(n: usize) -> Vec<u8> {
    let mut email = String::from("From: a@example.net\r\nContent-Type: multipart/mixed; boundary=\"w\"\r\n\r\n");
    for part in 0..n {
        email.push_str(&format!("--w\r\nContent-Type: text/plain\r\n\r\npartie {part}\r\n"));
    }
    email.push_str("--w--\r\n");
    email.into_bytes()
}

/// Au plus `MAX_MIME_PARTS` parties, le multipart racine compris ; au-delà, refusé.
#[test]
fn ac_p1_t3_mime_parts_over_200_refused() -> TestResult {
    parsed(&wide(limits::MAX_MIME_PARTS - 1))?;
    assert_eq!(parse(&wide(limits::MAX_MIME_PARTS), None, &[]), ParseOutcome::Refused(ParseRefusal::TooManyParts));
    Ok(())
}

/// Décision D1 : même Message-ID (écriture différente) et même expéditeur, même clé ; la partie gauche garde sa casse.
#[test]
fn ac_p1_t3_message_id_key_stable() -> TestResult {
    let email = |mid: &str, from: &str| format!("From: {from}\r\nMessage-ID: {mid}\r\n\r\nx\r\n").into_bytes();
    let key = |mid: &str, from: &str| -> Result<IdempotenceKey, Error> { Ok(parsed(&email(mid, from))?.key) };
    let base = key("<Ab.1@Example.ORG>", "Nadia@Example.net")?;
    assert_eq!(
        base,
        IdempotenceKey::MessageId {
            id: "Ab.1@example.org".into(),
            from: "nadia@example.net".into(),
            auth: KeyAuth::Unverified
        }
    );
    assert_eq!(key("  <Ab.1@example.org> ", "nadia@example.net")?, base);
    assert_ne!(key("<ab.1@example.org>", "nadia@example.net")?, base);
    assert_ne!(key("<Ab.1@example.org>", "intrus@example.net")?, base);
    assert_eq!(base.material(&[0; 32]), b"mid\0Ab.1@example.org\0nadia@example.net\0none");
    Ok(())
}

#[test]
fn ac_p1_t3_missing_message_id_uses_raw_sha256() -> TestResult {
    let email = parsed(&fixture("06-no-message-id.eml")?)?;
    assert_eq!((email.message_id, &email.key), (None, &IdempotenceKey::Raw));
    let material = email.key.material(&[7; 32]);
    assert_eq!(material, [b"raw\0".as_slice(), &[7; 32]].concat());
    Ok(())
}

/// EMAIL §2bis : un expéditeur hors du format strict est gardé tel quel, sans adresse validée, et l'email est analysé.
#[test]
fn ac_p1_t3_unparsable_sender_kept() -> TestResult {
    let email = parsed(&fixture("09-unparsable-from.eml")?)?;
    assert_eq!((email.from.raw.as_deref(), email.from.address), (Some("\"ali smith\"@example.net"), None));
    Ok(())
}

/// Expéditeur ambigu, même d'un domaine non protégé et authentifié : suspect.
#[test]
fn ac_p1_t3_multiple_from_suspicious() -> TestResult {
    let email = |from: &str| {
        format!(
            "Authentication-Results: mx.example.org; dmarc=pass header.from=example.net\r\n{from}To: support@example.org\r\n\
             Subject: Test\r\nMessage-ID: <m1@example.net>\r\n\r\nBonjour.\r\n"
        )
    };
    let single = parsed(email("From: Ali <ali@example.net>\r\n").as_bytes())?;
    assert!(!single.is_suspicious());
    for from in [
        "",
        "From: Ali <ali@example.net>\r\nFrom: Bob <bob@example.net>\r\n",
        "From: Ali <ali@example.net>, Bob <bob@example.net>\r\n",
    ] {
        assert!(parsed(email(from).as_bytes())?.is_suspicious(), "From : {from:?}");
    }
    Ok(())
}

/// Une ligne par email du corpus : ce que la suite lira (classification, rattachement, authentification).
fn summary(email: &ParsedEmail) -> String {
    let auth = match &email.auth {
        AuthResults::Unknown => "inconnu".to_owned(),
        AuthResults::Trusted(v) => format!("dmarc={:?}", v.dmarc.unwrap_or(AuthVerdict::None)).to_lowercase(),
    };
    let headers: Vec<String> = email.classification_headers.iter().map(|(n, v)| format!("{n}={v}")).collect();
    format!(
        "id={} de={} à={} sujet={:?} réf={} texte={} html={} pj={} {} suspect={} {}",
        email.message_id.as_deref().unwrap_or("-"),
        email.from.raw.as_deref().unwrap_or("-"),
        email.recipients.join(","),
        email.subject,
        email.in_reply_to.len() + email.references.len(),
        email.text.as_ref().map_or(0, |t| t.chars().count()),
        email.html.as_ref().map_or(0, |t| t.chars().count()),
        email.attachments.len(),
        auth,
        email.is_suspicious(),
        headers.join(" "),
    )
}

#[test]
fn ac_p1_t3_corpus_snapshots() -> TestResult {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/mail");
    let mut names: Vec<String> = std::fs::read_dir(&dir)?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.ends_with(".eml"))
        .collect();
    names.sort();
    let mut got = String::new();
    for name in names {
        got.push_str(&format!("{name} : {}\n", summary(&parsed(&fixture(&name)?)?).trim_end()));
    }
    let expected = std::fs::read_to_string(dir.join("expected-parse.txt"))?;
    assert_eq!(got, expected, "\n{got}");
    Ok(())
}

proptest! {
    /// Octets quelconques ou emails générés autour des limites : jamais de panique, sortie toujours bornée.
    #[test]
    fn prop_parse_never_panics_and_bounded(
        noise in prop::collection::vec(any::<u8>(), 0..4096),
        depth in 0..(limits::MAX_MIME_DEPTH + 3),
        parts in 0..(limits::MAX_MIME_PARTS + 3),
    ) {
        for raw in [noise, nested(depth), wide(parts)] {
            let files = attachment_files(&raw);
            prop_assert!(files.len() <= limits::MAX_MIME_PARTS);
            prop_assert!(files.iter().all(|f| f.content.len() <= raw.len()));
            if let ParseOutcome::Parsed(email) = parse(&raw, None, &["example.org".to_owned()]) {
                prop_assert_eq!(email.attachments.len(), files.len());
                prop_assert!(email.recipients.len() <= limits::PARSED_MAX_RECIPIENTS);
                prop_assert!(email.references.len() <= limits::PARSED_MAX_REFERENCES);
                prop_assert!(email.attachments.len() <= limits::MAX_MIME_PARTS);
                prop_assert!(email.subject.chars().count() <= limits::PARSED_MAX_SUBJECT_CHARS);
                prop_assert!(email.text.as_ref().is_none_or(|t| t.chars().count() <= limits::PARSED_MAX_BODY_CHARS));
                prop_assert_eq!(email.auth, AuthResults::Unknown);
            }
        }
    }
}

/// Règle D7 (P1-T5c) : même Message-ID et même `From`, mais une copie authentifiée (DMARC `pass` pour le domaine exact)
/// et une qui ne l'est pas n'ont pas la même clé ; une fausse copie arrivée la première ne cache jamais la vraie.
#[test]
fn ac_p1_t5_spoofed_first_copy_never_hides_real() -> TestResult {
    let trusted = AuthservId::parse("mx.example.org")?;
    let email = |verdict: &str| {
        format!(
            "Authentication-Results: mx.example.org; dmarc={verdict} header.from=example.net\r\n\
             From: nadia@example.net\r\nMessage-ID: <k@example.net>\r\n\r\nx\r\n"
        )
        .into_bytes()
    };
    let key = |verdict: &str| -> Result<IdempotenceKey, Error> {
        match parse(&email(verdict), Some(&trusted), &[]) {
            ParseOutcome::Parsed(parsed) => Ok(parsed.key),
            ParseOutcome::Refused(reason) => Err(format!("refusé : {reason:?}").into()),
        }
    };
    let real = key("pass")?;
    assert!(matches!(real, IdempotenceKey::MessageId { auth: KeyAuth::DmarcAligned, .. }), "{real:?}");
    assert_ne!(key("fail")?, real);
    assert_eq!(key("fail")?, key("none")?);
    assert!(real.material(&[0; 32]).ends_with(b"\0dmarc"));
    Ok(())
}

/// Relecture de l'audit du 7 déc. (S4) : PostgreSQL refuse l'octet NUL dans un `text` ; il ne doit jamais survivre
/// à la frontière, quel que soit l'endroit où il se cache (en-tête brut, mot encodé, corps encodé, nom de pièce jointe).
#[test]
fn ac_p1_t3_nul_removed_from_every_text_field() -> TestResult {
    let mut raw = b"From: Al\x00ice <a@example.net>\r\nMessage-ID: <nul\x00@example.net>\r\n".to_vec();
    raw.extend_from_slice(b"Subject: =?utf-8?Q?bon=00jour?= la\x00fin\r\n");
    raw.extend_from_slice(b"Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\n");
    raw.extend_from_slice(b"Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\nun=00deux\x00trois\r\n");
    raw.extend_from_slice(b"--b\r\nContent-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n<p>un=00deux</p>\r\n");
    raw.extend_from_slice(b"--b\r\nContent-Type: image/png; name=\"a=?utf-8?Q?=00?=b.png\"\r\nContent-Disposition: attachment; filename=\"c\x00d.png\"\r\n\r\nx\r\n--b--\r\n");
    let email = parsed(&raw)?;
    let mut texts: Vec<&str> = vec![email.subject.as_str()];
    texts.extend(email.text.as_deref());
    texts.extend(email.html.as_deref());
    texts.extend(email.message_id.as_deref());
    texts.extend(email.from.raw.as_deref());
    texts.extend(email.from.display_name.as_deref());
    texts.extend(email.recipients.iter().map(String::as_str));
    texts.extend(email.attachments.iter().filter_map(|a| a.name.as_deref()));
    texts.extend(email.classification_headers.iter().flat_map(|(n, v)| [n.as_str(), v.as_str()]));
    let with_nul: Vec<&&str> = texts.iter().filter(|t| t.contains('\0')).collect();
    assert!(with_nul.is_empty(), "octet NUL conservé : {with_nul:?}");
    Ok(())
}

/// P1-T13c : la langue est lue à l'analyse (objet, texte ou HTML seul, `Content-Language`) ; inconnue dans le doute.
#[test]
fn ac_p1_t13c_language_read_when_the_email_is_parsed() -> TestResult {
    let expected = [
        ("01-simple-fr.eml", Some("fr")),
        ("22-arabic-utf8-base64.eml", Some("ar")),
        ("02-windows-1256.eml", Some("ar")),
        // HTML seul : le texte est tiré du HTML.
        ("20-html-only-ar.eml", Some("ar")),
        ("36-simple-it.eml", Some("it")),
        // Corps trop court, objet d'une réponse : l'en-tête `Content-Language` décide.
        ("37-content-language.eml", Some("it")),
        ("11-html-only.eml", None),
        ("05-attachment-2231.eml", None),
    ];
    for (name, language) in expected {
        let email = parsed(&fixture(name)?)?;
        assert_eq!(email.language.as_ref().map(domain::Locale::as_str), language, "{name}");
    }
    Ok(())
}

/// P1-T13c : ce que l'analyse ne doit pas lire pour dire la langue.
#[test]
fn ac_p1_t13c_language_ignores_quoted_html_and_ambiguous_headers() -> TestResult {
    let head =
        "From: Paolo <paolo@example.net>\r\nMessage-ID: <l1@example.net>\r\nSubject: Re: WS-7\r\nMIME-Version: 1.0\r\n";
    let french = "Bonjour, pouvez-vous nous donner le nom de la mosquée et la ville où elle se trouve ?";
    let italian = "Buongiorno, gli orari di preghiera sullo schermo della nostra moschea non sono corretti.";
    let language = |raw: String| parsed(raw.as_bytes()).map(|e| e.language.map(|l| l.as_str().to_owned()));
    // HTML seul : notre texte, cité dans un `<blockquote>`, n'est pas la langue de la personne.
    let quoting = format!(
        "{head}Content-Type: text/html; charset=utf-8\r\n\r\n<div>Ok</div><BLOCKQUOTE>{french}</BLOCKQUOTE>\r\n"
    );
    assert_eq!(language(quoting)?, None);
    let own = format!(
        "{head}Content-Type: text/html; charset=utf-8\r\n\r\n<p>{italian}</p><blockquote>{french}</blockquote>\r\n"
    );
    assert_eq!(language(own)?.as_deref(), Some("it"));
    // Partie texte vide à côté d'un HTML complet : le HTML est lu.
    let alternative = format!(
        "{head}Content-Type: multipart/alternative; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\n \r\n\
         --b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>{italian}</p>\r\n--b--\r\n"
    );
    assert_eq!(language(alternative)?.as_deref(), Some("it"));
    // `Content-Language` répété : plusieurs langues, donc aucune.
    let once = format!("{head}Content-Language: it\r\nContent-Type: text/plain\r\n\r\nOk\r\n");
    assert_eq!(language(once)?.as_deref(), Some("it"));
    let twice = format!("{head}Content-Language: it\r\nContent-Language: fr\r\nContent-Type: text/plain\r\n\r\nOk\r\n");
    assert_eq!(language(twice)?, None);
    Ok(())
}

/// P2-T10b : le `Message-ID` lu dans les seuls en-têtes (réponse IMAP `HEADER.FIELDS (MESSAGE-ID)`) est normalisé comme
/// à la réception, pour être comparé à `email_meta.rfc_message_id`.
#[test]
fn ac_p2_t10_message_id_of_headers_is_normalised_like_parse() -> TestResult {
    use mail::parse::message_id_of_headers;
    assert_eq!(message_id_of_headers(b"Message-ID: <Abc.1@Example.NET>\r\n\r\n").as_deref(), Some("Abc.1@example.net"));
    assert_eq!(
        message_id_of_headers(b"message-id:\r\n <folded@example.net>\r\n\r\n").as_deref(),
        Some("folded@example.net")
    );
    assert_eq!(message_id_of_headers(b"\r\n"), None);
    let raw = b"From: a@example.net\r\nMessage-ID: <Same@Example.NET>\r\nSubject: x\r\n\r\nSalam";
    let ParseOutcome::Parsed(email) = parse(raw, None, &[]) else { return Err("email refusé".into()) };
    assert_eq!(message_id_of_headers(b"Message-ID: <Same@Example.NET>\r\n\r\n"), email.message_id);
    Ok(())
}

/// Audit du 22 déc. 2026 (07, E9) : les identifiants d'un fil sont rendus tels que l'expéditeur les a écrits, dans le même
/// ordre et avec les mêmes bornes que `parse`, qui les normalise pour les comparer.
#[test]
fn ac_p1_t9b_thread_ids_kept_as_sent() -> TestResult {
    let raw = b"From: a@example.net\r\nMessage-ID:\r\n <Abc@DB7PR04.Prod.EXAMPLE.net>\r\nReferences: <Un@EXAMPLE.net>\r\n <deux@example.org>\r\n\r\nSalam";
    let (id, references) = mail::parse::thread_ids_as_sent(raw).ok_or("identifiants absents")?;
    assert_eq!(id, "Abc@DB7PR04.Prod.EXAMPLE.net");
    assert_eq!(references, ["Un@EXAMPLE.net", "deux@example.org"]);
    let email = parsed(raw)?;
    assert_eq!(email.message_id.as_deref(), Some("Abc@db7pr04.prod.example.net"));
    assert_eq!(email.references, ["Un@example.net", "deux@example.org"]);
    assert_eq!(mail::parse::thread_ids_as_sent(b"From: a@example.net\r\n\r\nSalam"), None);
    // Un identifiant à la borne passe, un octet de plus est ignoré.
    let raw_id = |len: usize| format!("Message-ID: <{}@x.org>\r\n\r\nSalam", "a".repeat(len - "@x.org".len()));
    let read = |len: usize| mail::parse::thread_ids_as_sent(raw_id(len).as_bytes()).map(|(id, _)| id.len());
    let max = domain::limits::PARSED_MAX_MESSAGE_ID_BYTES;
    assert_eq!((read(max), read(max + 1)), (Some(max), None));
    Ok(())
}

/// P1-T17 (AC-MAIL-IN-1, volume) : au moins 100 `.eml` inventés, fils compris. Les attendus de chacun sont vérifiés
/// par les tests de corpus (`expected-parse.txt`, `expected-category.txt`, `expected.json`).
#[test]
fn ac_p1_t17_corpus_has_at_least_100_emails() -> TestResult {
    fn count(dir: &Path) -> Result<usize, Error> {
        let mut found = 0;
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            found +=
                if path.is_dir() { count(&path)? } else { usize::from(path.extension().is_some_and(|e| e == "eml")) };
        }
        Ok(found)
    }
    let found = count(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/mail"))?;
    assert!(found >= 100, "{found} emails seulement");
    Ok(())
}
