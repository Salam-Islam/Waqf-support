//! P1-T9b1 : composition d'une réponse publique (EMAIL §4.1), sans réseau. Données inventées, domaines `example.*`.
//! Les instantanés (`fixtures/mail/out/*.eml`) fixent la sortie exacte : date, `Message-ID` et clé sont injectés.

use std::error::Error;
use std::path::Path;

use domain::reply::ReplyBody;
use domain::reply_token::{ReplySigner, reply_conversation};
use domain::{ConversationId, EmailAddress, Locale, MessageId, Timestamp, limits};
use mail::compose::{ComposedEmail, OutgoingReply, ReplyAddress, compose};
use mail_parser::MessageParser;

type R<T> = Result<T, Box<dyn Error>>;

const CONVERSATION: &str = "0190a8f0-0000-7000-8000-0000000000c1";
const MESSAGE: &str = "0190a8f0-0000-7000-8000-0000000000e1";
const NOW: i64 = 1_796_205_600_000_000;

/// Clé de test : empreinte FNV-1a répétée (stable d'une version de Rust à l'autre, et différente pour chaque message).
struct FixedSigner;
impl ReplySigner for FixedSigner {
    fn mac(&self, message: &[u8]) -> [u8; 32] {
        let mut out = [0u8; 32];
        for (round, chunk) in (0u8..).zip(out.chunks_mut(8)) {
            let mut hash: u64 = 0xcbf2_9ce4_8422_2325 ^ u64::from(round);
            for byte in message {
                hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
            }
            chunk.copy_from_slice(&hash.to_be_bytes());
        }
        out
    }
}

struct Fixture {
    mailbox: EmailAddress,
    to: EmailAddress,
    conversation: ConversationId,
    message: MessageId,
    locale: Locale,
    body: ReplyBody,
}

fn fixture(locale: &str, body: &str) -> R<Fixture> {
    Ok(Fixture {
        mailbox: EmailAddress::parse("support@example.org")?,
        to: EmailAddress::parse("nadia@example.net")?,
        conversation: ConversationId::parse(CONVERSATION)?,
        message: MessageId::parse(MESSAGE)?,
        locale: Locale::parse(locale)?,
        body: ReplyBody::parse(body)?,
    })
}

fn build<'a>(f: &'a Fixture, edit: impl FnOnce(&mut OutgoingReply<'a>)) -> R<ComposedEmail> {
    let mut reply = OutgoingReply {
        mailbox: &f.mailbox,
        reply_domain: "reply.example.org",
        agent_name: "Aïcha",
        conversation: &f.conversation,
        number: "WS-1234",
        to: &f.to,
        message_id: &f.message,
        subject: "Écran noir",
        in_reply_to: Some("<client-1@example.net>"),
        references: &[],
        locale: &f.locale,
        body: &f.body,
        quoted: Some("Bonjour,\nl'écran reste noir."),
        reply_address: ReplyAddress::Signed,
        now: Timestamp::from_unix_micros(NOW)?,
    };
    edit(&mut reply);
    Ok(compose(&reply, &FixedSigner)?)
}

fn text(email: &ComposedEmail) -> R<String> {
    Ok(String::from_utf8(email.raw.clone())?)
}

/// Valeur (dépliée) du premier en-tête `name` de la partie d'en-têtes.
fn header(email: &ComposedEmail, name: &str) -> R<Option<String>> {
    let raw = String::from_utf8(email.raw.clone())?;
    let head = raw.split("\r\n\r\n").next().ok_or("sans en-têtes")?.replace("\r\n ", " ").replace("\r\n\t", " ");
    let prefix = format!("{}:", name.to_ascii_lowercase());
    Ok(head.lines().find(|l| l.to_ascii_lowercase().starts_with(&prefix)).map(|l| l[prefix.len()..].trim().to_owned()))
}

fn snapshot(name: &str) -> R<String> {
    Ok(std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/mail/out").join(name))?)
}

/// AC-MAIL-OUT-1 : la sortie exacte en français, en arabe (RTL) et en anglais.
#[test]
fn ac_p1_t9b_mail_out_snapshots_fr_ar_en() -> R<()> {
    let cases = [
        ("fr", "Bonjour Nadia,\nvotre écran est corrigé.", "fr.eml"),
        ("ar", "السلام عليكم،\nتم إصلاح المشكلة.", "ar.eml"),
        ("en", "Hello Nadia,\nyour screen is fixed.", "en.eml"),
    ];
    for (locale, body, file) in cases {
        let email = build(&fixture(locale, body)?, |_| {})?;
        assert_eq!(text(&email)?.replace("\r\n", "\n"), snapshot(file)?.replace("\r\n", "\n"), "{file}");
    }
    Ok(())
}

/// `References` : la chaîne existante, puis le message du client ; au plus 20, le premier et les 19 derniers.
#[test]
fn ac_p1_t9b_references_capped_first_and_last_19() -> R<()> {
    let chain: Vec<String> = (1..=30).map(|n| format!("<m{n}@example.net>")).collect();
    let f = fixture("fr", "Salam")?;
    let email = build(&f, |r| {
        r.references = &chain;
        r.in_reply_to = Some("<m30@example.net>");
    })?;
    let refs = header(&email, "References")?.ok_or("pas de References")?;
    let refs: Vec<&str> = refs.split_whitespace().collect();
    assert_eq!(refs.len(), limits::REPLY_REFERENCES_MAX);
    assert_eq!((refs[0], refs[1], refs[19]), ("<m1@example.net>", "<m12@example.net>", "<m30@example.net>"));
    assert_eq!(header(&email, "In-Reply-To")?.as_deref(), Some("<m30@example.net>"));
    // Un client sans chaîne : seulement lui.
    let email = build(&f, |r| r.references = &[])?;
    assert_eq!(header(&email, "References")?.as_deref(), Some("<client-1@example.net>"));
    Ok(())
}

/// Rien de ce qu'un tiers a écrit (sujet, nom, identifiants reçus) ne crée un en-tête ni n'en casse un.
#[test]
fn ac_p1_t9b_no_header_injection_from_subject() -> R<()> {
    let f = fixture("en", "Hello")?;
    let hostile = ["<ok@example.net>".to_owned(), "<a@b>\r\nBcc: evil@example.net".to_owned(), "pas un id".to_owned()];
    let email = build(&f, |r| {
        r.subject = "Salut\r\nBcc: evil@example.net\u{202E}";
        r.agent_name = "Aïcha\r\nBcc: evil@example.net";
        r.references = &hostile;
        r.in_reply_to = Some("<x@y>\r\nBcc: evil@example.net");
    })?;
    let raw = text(&email)?;
    let head = raw.split("\r\n\r\n").next().ok_or("sans en-têtes")?;
    assert!(!head.lines().any(|l| l.to_ascii_lowercase().starts_with("bcc")), "{head}");
    let parsed = MessageParser::default().parse(&email.raw).ok_or("illisible")?;
    assert_eq!(header(&email, "In-Reply-To")?, None);
    assert_eq!(header(&email, "References")?.as_deref(), Some("<ok@example.net>"));
    assert!(
        parsed
            .subject()
            .is_some_and(|s| s.starts_with("Re: Salut") && s.ends_with("[WS-1234]") && !s.contains('\u{202E}'))
    );
    Ok(())
}

/// Texte saisi par un agent ou reçu d'un client : échappé dans le HTML, qui n'a ni script, ni image, ni lien.
#[test]
fn ac_p1_t9b_html_has_no_script_or_tracking() -> R<()> {
    let f = fixture("fr", "<script>alert(1)</script> <img src=\"https://t.example.net/p.gif\"> & <b>gras</b>")?;
    let email = build(&f, |r| r.quoted = Some("<iframe src=x></iframe> <a href=\"https://example.net\">lien</a>"))?;
    let parsed = MessageParser::default().parse(&email.raw).ok_or("illisible")?;
    let html = parsed.body_html(0).ok_or("pas de HTML")?.to_string();
    // Seules des balises de mise en page : tout texte reçu ou saisi est échappé (`&lt;`), jamais une balise.
    let allowed = [
        "!DOCTYPE html>",
        "html ",
        "/html>",
        "head>",
        "/head>",
        "meta charset",
        "body ",
        "/body>",
        "p>",
        "/p>",
        "br>",
        "blockquote>",
        "/blockquote>",
    ];
    for tag in html.split('<').skip(1) {
        assert!(allowed.iter().any(|a| tag.starts_with(a)), "balise inattendue <{tag} dans {html}");
    }
    assert!(html.contains("&lt;script&gt;") && html.contains("&amp;"), "{html}");
    let plain = parsed.body_text(0).ok_or("pas de texte")?.to_string();
    assert!(plain.contains("<script>alert(1)</script>"), "le texte brut reste fidèle : {plain}");
    Ok(())
}

/// `Reply-To` : l'adresse signée est reconnue à la réception, avec la même clé (et refusée avec une autre).
#[test]
fn ac_p1_t9b_reply_to_token_verifies() -> R<()> {
    let f = fixture("fr", "Salam")?;
    let email = build(&f, |_| {})?;
    let parsed = MessageParser::default().parse(&email.raw).ok_or("illisible")?;
    let address =
        parsed.reply_to().and_then(|a| a.first()).and_then(|a| a.address()).ok_or("pas de Reply-To")?.to_owned();
    assert!(address.starts_with("support+r.") && address.ends_with("@reply.example.org"), "{address}");
    assert_eq!(reply_conversation(&address, "reply.example.org", &[&FixedSigner]), Some(f.conversation));
    struct Other;
    impl ReplySigner for Other {
        fn mac(&self, _: &[u8]) -> [u8; 32] {
            [1; 32]
        }
    }
    assert_eq!(reply_conversation(&address, "reply.example.org", &[&Other]), None);
    Ok(())
}

/// Boîte sans adresses « + » (EMAIL §3) : aucun `Reply-To`, donc la réponse du contact revient à l'adresse de la
/// boîte (`From`), jamais à une adresse `+r.…` que le fournisseur pourrait refuser. Le reste du message est inchangé.
#[test]
fn ac_p1_t9b_no_signed_reply_to_without_plus_addressing() -> R<()> {
    let f = fixture("fr", "Salam")?;
    let email = build(&f, |r| r.reply_address = ReplyAddress::Mailbox)?;
    assert_eq!(header(&email, "Reply-To")?, None);
    assert!(!text(&email)?.contains("+r."), "aucune adresse signée dans le message");
    assert!(header(&email, "From")?.ok_or("pas de From")?.ends_with("<support@example.org>"));
    assert_eq!(header(&email, "In-Reply-To")?.as_deref(), Some("<client-1@example.net>"));
    // Le domaine du `Message-ID` reste contrôlé.
    assert!(build(&f, |r| (r.reply_address, r.reply_domain) = (ReplyAddress::Mailbox, "domaine invalide")).is_err());
    Ok(())
}

/// Citation : le dernier message du client seulement, tronquée à `REPLY_QUOTE_MAX_CHARS` caractères.
#[test]
fn ac_p1_t9b_quote_truncated_to_2000_chars() -> R<()> {
    let f = fixture("fr", "Salam")?;
    let long = "é".repeat(5_000);
    let email = build(&f, |r| r.quoted = Some(&long))?;
    let parsed = MessageParser::default().parse(&email.raw).ok_or("illisible")?;
    let plain = parsed.body_text(0).ok_or("pas de texte")?.to_string();
    assert_eq!(plain.matches('é').count(), limits::REPLY_QUOTE_MAX_CHARS);
    assert!(plain.contains('…'));
    Ok(())
}

/// `X-Waqf-Loop` : une empreinte courte, différente pour chaque message, qui ne contient pas la clé.
#[test]
fn ac_p1_t9b_loop_header_short_and_per_message() -> R<()> {
    let f = fixture("fr", "Salam")?;
    let value =
        |email: &ComposedEmail| -> R<String> { header(email, "X-Waqf-Loop")?.ok_or_else(|| "pas d'en-tête".into()) };
    let first = value(&build(&f, |_| {})?)?;
    assert!(first.len() == 16 && first.chars().all(|c| c.is_ascii_hexdigit()), "{first}");
    let other = MessageId::parse("0190a8f0-0000-7000-8000-0000000000e2")?;
    assert_ne!(first, value(&build(&f, |r| r.message_id = &other)?)?);
    Ok(())
}
