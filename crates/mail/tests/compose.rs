//! P1-T9b1 : composition d'une réponse publique (EMAIL §4.1), sans réseau. Données inventées, domaines `example.*`.
//! Les instantanés (`fixtures/mail/out/*.eml`) fixent la sortie exacte : date, `Message-ID` et clé sont injectés.

use std::error::Error;
use std::path::Path;

use domain::attachment::{FileKind, FileName};
use domain::reply::ReplyBody;
use domain::reply_token::{RecipientToken, ReplySigner, recipients_token};
use domain::tool_name::ToolName;
use domain::{ConversationId, EmailAddress, Locale, MessageId, Timestamp, limits};
use mail::compose::{
    ComposeError, ComposedEmail, EmailPreview, OutgoingReply, ReplyAddress, ReplyAttachment, compose, preview_html,
};
use mail_parser::MessageParser;
use proptest::prelude::*;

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
    tool: ToolName,
}

fn fixture(locale: &str, body: &str) -> R<Fixture> {
    Ok(Fixture {
        mailbox: EmailAddress::parse("support@example.org")?,
        to: EmailAddress::parse("nadia@example.net")?,
        conversation: ConversationId::parse(CONVERSATION)?,
        message: MessageId::parse(MESSAGE)?,
        locale: Locale::parse(locale)?,
        body: ReplyBody::parse(body)?,
        tool: ToolName::default(),
    })
}

fn build<'a>(f: &'a Fixture, edit: impl FnOnce(&mut OutgoingReply<'a>)) -> R<ComposedEmail> {
    let mut reply = OutgoingReply {
        tool: &f.tool,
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
        files: &[],
        signature: None,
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

/// Audit du 22 déc. 2026 (T9) : une demande ouverte à la suite d'une autre garde l'ancien sujet ; un seul numéro part, le sien.
#[test]
fn ac_p1_t9b_subject_carries_only_its_own_number() -> R<()> {
    let f = fixture("en", "Hello")?;
    for (subject, expected) in [
        ("Re: Écran noir [WS-5]", "Re: Écran noir [WS-1234]"),
        ("Écran noir [WS-5] [WS-77]", "Re: Écran noir [WS-1234]"),
        ("Re: Écran noir [WS-5] Re: [WS-1234]", "Re: Écran noir Re: [WS-1234]"),
        ("Écran noir [AB-5]", "Re: Écran noir [AB-5] [WS-1234]"),
        ("Écran noir [WS-05]", "Re: Écran noir [WS-05] [WS-1234]"),
        ("Écran [WS-5] noir", "Re: Écran noir [WS-1234]"),
        ("Horaires [WS-12] urgent", "Re: Horaires urgent [WS-1234]"),
        ("[WS-12] Re: Horaires", "Re: Horaires [WS-1234]"),
        ("Écran noir [salle]", "Re: Écran noir [salle] [WS-1234]"),
    ] {
        let email = build(&f, |r| r.subject = subject)?;
        let parsed = MessageParser::default().parse(&email.raw).ok_or("illisible")?;
        assert_eq!(parsed.subject(), Some(expected), "{subject}");
    }
    Ok(())
}

/// Audit du 31 déc. 2026 : un sujet reçu peut contenir, une fois décodé, le texte d'un mot encodé (RFC 2047). Reparti tel
/// quel, il serait décodé chez le destinataire : un numéro ou un caractère de sens d'écriture y échapperait à nos filtres.
#[test]
fn ac_p1_t9b_subject_never_holds_an_encoded_word() -> R<()> {
    let f = fixture("en", "Hello")?;
    for (subject, expected) in [
        ("=?utf-8?Q?Horaires_[WS-5]?=", "Re: = ?utf-8?Q?Horaires_ ?= [WS-1234]"),
        ("=?utf-8?B?4oCuYWJj?= urgent", "Re: = ?utf-8?B?4oCuYWJj?= urgent [WS-1234]"),
        // Le numéro retiré ne recolle pas les deux signes ; une forme doublée non plus.
        ("=[WS-5]?utf-8?Q?abc?=", "Re: = ?utf-8?Q?abc?= [WS-1234]"),
        ("==??utf-8?Q?abc?=", "Re: == ??utf-8?Q?abc?= [WS-1234]"),
        ("Écran =?utf-8?Q?abc?=", "Re: Écran = ?utf-8?Q?abc?= [WS-1234]"),
        ("1 + 1 = ?", "Re: 1 + 1 = ? [WS-1234]"),
    ] {
        let email = build(&f, |r| r.subject = subject)?;
        let parsed = MessageParser::default().parse(&email.raw).ok_or("illisible")?;
        assert_eq!(parsed.subject(), Some(expected), "{subject}");
    }
    Ok(())
}

fn html_of(email: &ComposedEmail) -> R<String> {
    let parsed = MessageParser::default().parse(&email.raw).ok_or("illisible")?;
    Ok(parsed.body_html(0).ok_or("pas de HTML")?.replace("\r\n", "\n"))
}

/// Texte saisi par un agent ou reçu d'un client : échappé dans le HTML, qui n'a ni script, ni image, ni ressource
/// distante. Seules nos balises de mise en page existent, et un lien ne vient que d'une adresse écrite par l'agent.
#[test]
fn ac_p1_t9b_html_has_no_script_or_tracking() -> R<()> {
    let f = fixture("fr", "<script>alert(1)</script> <img src=\"https://t.example.net/p.gif\"> & <b>gras</b>")?;
    let email = build(&f, |r| r.quoted = Some("<iframe src=x></iframe> <a href=\"https://example.net\">lien</a>"))?;
    let html = html_of(&email)?;
    let allowed = [
        "!DOCTYPE html>",
        "html ",
        "/html>",
        "head>",
        "/head>",
        "meta charset",
        "meta name=\"viewport\"",
        "body ",
        "/body>",
        "table ",
        "/table>",
        "tr>",
        "/tr>",
        "td ",
        "/td>",
        "p ",
        "/p>",
        "br>",
        "blockquote ",
        "/blockquote>",
        "strong ",
        "/strong>",
        "span dir=\"ltr\" style=\"white-space:nowrap\">",
        "/span>",
        "ul ",
        "/ul>",
        "ol ",
        "/ol>",
        "li ",
        "/li>",
    ];
    for tag in html.split('<').skip(1) {
        assert!(allowed.iter().any(|a| tag.starts_with(a)), "balise inattendue <{tag} dans {html}");
    }
    for remote in ["src=\"", "url(", "@import", "http://", "https://example.net\""] {
        assert!(!html.contains(remote), "ressource ou lien inattendu ({remote}) dans {html}");
    }
    assert!(html.contains("&lt;script&gt;") && html.contains("&amp;"), "{html}");
    let parsed = MessageParser::default().parse(&email.raw).ok_or("illisible")?;
    let plain = parsed.body_text(0).ok_or("pas de texte")?.to_string();
    assert!(plain.contains("<script>alert(1)</script>"), "le texte brut reste fidèle : {plain}");
    Ok(())
}

/// Mise en forme (P1-T19) : paragraphes, liste numérotée et liste à puces deviennent de vraies balises ; une adresse
/// écrite en entier par l'agent devient un lien dont le texte est l'adresse elle-même.
#[test]
fn ac_p1_t19_email_has_paragraphs_lists_and_links() -> R<()> {
    let body = "Salam,\nvoici :\n\n1. Ouvrir\n2. Régler\n\n- un\n- deux\n\nGuide : https://example.org/aide?a=1&b=2.";
    let html = html_of(&build(&fixture("fr", body)?, |_| {})?)?;
    assert!(html.contains(">Salam,<br>\nvoici :</p>"), "{html}");
    let ol = html.split("<ol ").nth(1).and_then(|s| s.split("</ol>").next()).ok_or("pas de liste numérotée")?;
    assert_eq!((ol.matches("<li ").count(), ol.contains(">Ouvrir</li>"), ol.contains(">Régler</li>")), (2, true, true));
    let ul = html.split("<ul ").nth(1).and_then(|s| s.split("</ul>").next()).ok_or("pas de liste à puces")?;
    assert_eq!((ul.matches("<li ").count(), ul.contains(">deux</li>")), (2, true));
    let link = "<a href=\"https://example.org/aide?a=1&amp;b=2\" dir=\"ltr\" style=\"color:#2743b8\">https://example.org/aide?a=1&amp;b=2</a>.";
    assert!(html.contains(link), "{html}");
    assert_eq!(html.matches("<a ").count(), 1);
    Ok(())
}

/// P1-T19c : dans le texte de l'agent, `**texte**` devient du gras et `[libellé](adresse)` un lien qui montre son
/// libellé (échappé) ; la partie texte brut les écrit sans étoiles et sous la forme « libellé (adresse) ».
#[test]
fn ac_p1_t19c_email_has_bold_and_labelled_link() -> R<()> {
    let body = "Appuyez sur **Enregistrer**.\n\n- [Le guide \"complet\" & l'aide](https://example.org/aide?a=1&b=2)";
    let email = build(&fixture("fr", body)?, |_| {})?;
    let html = html_of(&email)?;
    assert!(html.contains(">Appuyez sur <strong>Enregistrer</strong>.</p>"), "{html}");
    let link = "<a href=\"https://example.org/aide?a=1&amp;b=2\" style=\"color:#2743b8\">Le guide &quot;complet&quot; &amp; l&#39;aide</a></li>";
    assert!(html.contains(link), "{html}");
    assert!(!html.contains("**") && !html.contains("]("), "{html}");
    let parsed = MessageParser::default().parse(&email.raw).ok_or("email illisible")?;
    let plain = parsed.body_text(0).ok_or("pas de texte")?.replace("\r\n", "\n");
    assert!(
        plain.starts_with(
            "Appuyez sur Enregistrer.\n\n- Le guide \"complet\" & l'aide (https://example.org/aide?a=1&b=2)\n"
        ),
        "{plain}"
    );
    Ok(())
}

/// P1-T19c : le texte cité vient du contact : ses étoiles et ses crochets restent écrits, sans gras ni lien.
#[test]
fn ac_p1_t19c_quoted_text_never_gets_bold_or_label() -> R<()> {
    let f = fixture("fr", "Salam")?;
    let quoted = "**Urgent** [votre banque](https://evil.example.net/x)";
    let email = build(&f, |r| r.quoted = Some(quoted))?;
    let html = html_of(&email)?;
    assert!(html.contains("**Urgent** [votre banque](https://evil.example.net/x)</blockquote>"), "{html}");
    assert!(!html.contains("<strong>Urgent") && !html.contains("<a "), "{html}");
    let parsed = MessageParser::default().parse(&email.raw).ok_or("email illisible")?;
    let plain = parsed.body_text(0).ok_or("pas de texte")?.to_string();
    assert!(plain.contains(&format!("> {quoted}")), "{plain}");
    Ok(())
}

/// Le texte cité vient du contact : une adresse qu'il a écrite n'y devient jamais un lien, ni une liste.
#[test]
fn ac_p1_t19_quoted_text_is_never_formatted() -> R<()> {
    let f = fixture("fr", "Salam")?;
    let html = html_of(&build(&f, |r| r.quoted = Some("Voir https://evil.example.net/x\n- un\n1. deux"))?)?;
    assert!(html.contains("Voir https://evil.example.net/x<br>\n- un<br>\n1. deux</blockquote>"), "{html}");
    assert!(!html.contains("<a ") && !html.contains("<li") && !html.contains("<ol") && !html.contains("<ul"), "{html}");
    Ok(())
}

/// Signature (nom, marque ; ni initiale ni image), rappel « répondez à cet email » avec le numéro, et sens d'écriture : tout est
/// aligné à droite en arabe. Le nom de l'agent est échappé.
#[test]
fn ac_p1_t19_email_signature_reference_and_direction() -> R<()> {
    let fr = html_of(&build(&fixture("fr", "Salam")?, |r| r.agent_name = "élise <b>")?)?;
    assert!(fr.contains(">élise &lt;b&gt;</strong><br>Waqf Support</p>"), "{fr}");
    assert!(
        fr.contains("répondez simplement à cet email")
            && fr.contains("<span dir=\"ltr\" style=\"white-space:nowrap\">WS-1234</span>"),
        "{fr}"
    );
    assert!(fr.contains("text-align:left") && !fr.contains("text-align:right"), "{fr}");
    let ar = html_of(&build(&fixture("ar", "السلام عليكم\n\n- واحد")?, |r| r.agent_name = "عائشة")?)?;
    assert!(
        ar.contains(">عائشة</strong><br>")
            && ar.contains("<span dir=\"ltr\" style=\"white-space:nowrap\">WS-1234</span>"),
        "{ar}"
    );
    // La citation, en français, garde son sens (P1-T28).
    let reply = ar.split("<blockquote").next().ok_or("réponse")?;
    assert!(reply.contains("text-align:right") && !reply.contains("text-align:left"), "{ar}");
    assert!(ar.contains("<ul style=\"margin:0 0 14px;padding:0 24px 0 0\">"), "{ar}");
    let en = html_of(&build(&fixture("en", "Hello\n\n- one")?, |r| r.agent_name = "  ")?)?;
    assert!(en.contains(">Waqf Support</strong></p>"), "{en}");
    assert!(en.contains("simply reply to this email"), "{en}");
    assert!(en.contains("<ul style=\"margin:0 0 14px;padding:0 0 0 24px\">"), "{en}");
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
    assert_eq!(
        recipients_token(std::slice::from_ref(&address), "reply.example.org", &[&FixedSigner]),
        RecipientToken::Valid(f.conversation)
    );
    struct Other;
    impl ReplySigner for Other {
        fn mac(&self, _: &[u8]) -> [u8; 32] {
            [1; 32]
        }
    }
    assert_eq!(
        recipients_token(std::slice::from_ref(&address), "reply.example.org", &[&Other]),
        RecipientToken::Invalid
    );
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

/// P2-T17 : l'email d'une sonde va de la boîte à elle-même ; relu par notre analyse, son sujet redonne le jeton et son
/// `Message-ID` porte l'identifiant de la sonde. Le jeton n'apparaît nulle part ailleurs que dans le sujet.
#[test]
fn ac_p2_t17_probe_email_carries_the_token_in_its_subject() -> Result<(), Box<dyn std::error::Error>> {
    use domain::canary::ProbeToken;
    use domain::parsed::ParseOutcome;
    let token = ProbeToken::from_bytes([0x5a; domain::limits::CANARY_TOKEN_BYTES]);
    let mailbox = domain::EmailAddress::parse("support@example.org")?;
    let now = domain::Timestamp::from_unix_micros(1_796_205_600_000_000)?;
    let id = "0190a8f0-0000-7000-8000-0000000000aa";
    let raw = mail::compose::probe(&mailbox, "example.org", id, &token, now)?.raw;
    let ParseOutcome::Parsed(email) = mail::parse::parse(&raw, None, &[]) else { return Err("sonde illisible".into()) };
    assert_eq!(ProbeToken::from_subject(&email.subject), Some(token));
    assert_eq!(email.message_id.as_deref(), Some("canari-0190a8f0-0000-7000-8000-0000000000aa@example.org"));
    assert_eq!(email.from.raw.as_deref(), Some("support@example.org"));
    assert_eq!(email.recipients, ["support@example.org"]);
    assert_eq!(email.date, Some(1_796_205_600));
    let text = String::from_utf8(raw)?;
    assert_eq!(text.matches(&"5a".repeat(domain::limits::CANARY_TOKEN_BYTES)).count(), 1, "{text}");
    // Audit du 22 déc. 2026 (07, E18) : une réponse d'absence réglée sur la boîte ne répond pas à la sonde.
    assert!(text.lines().any(|line| line == "Auto-Submitted: auto-generated"), "{text}");
    Ok(())
}

/// P1-T19c2 : l'aperçu montré avant l'envoi est, caractère pour caractère, la partie HTML de l'email envoyé (texte
/// de l'agent mis en forme, signature, citation, numéro), en français comme en arabe, avec ou sans message cité.
#[test]
fn ac_p1_t19c_preview_is_the_html_part_of_the_email() -> R<()> {
    let body =
        "Bonjour,\n\nAppuyez sur **Enregistrer** puis lisez [le guide](https://example.org/guide).\n- un\n- deux";
    for (locale, quoted) in [("fr", Some("Bonjour,\nl'écran <reste> noir.")), ("ar", Some("مرحبا")), ("en", None)]
    {
        let f = fixture(locale, body)?;
        let email = build(&f, |r| r.quoted = quoted)?;
        let preview = preview_html(&EmailPreview {
            tool: &ToolName::default(),
            signature: None,
            locale: &f.locale,
            agent_name: "Aïcha",
            number: "WS-1234",
            body: &f.body,
            quoted,
        });
        assert_eq!(preview, html_of(&email)?, "{locale}");
        assert!(preview.contains("<strong>Enregistrer</strong>") && preview.contains(">le guide</a>"), "{preview}");
    }
    Ok(())
}

/// P2-T18 : l'email de l'empreinte d'audit va de la boîte à l'adresse réglée ; il porte le numéro de la ligne et son
/// empreinte en hexadécimal, dans le sujet (numéro) et dans le corps, et rien d'autre du journal.
#[test]
fn ac_p2_t18_anchor_email_carries_the_line_number_and_its_hash() -> Result<(), Box<dyn std::error::Error>> {
    use domain::parsed::ParseOutcome;
    let mailbox = domain::EmailAddress::parse("support@example.org")?;
    let to = domain::EmailAddress::parse("garde@example.net")?;
    let now = domain::Timestamp::from_unix_micros(1_796_205_600_000_000)?;
    let raw = mail::compose::audit_anchor(&mailbox, "example.org", &to, 4_217, &[0xab; 32], now)?.raw;
    let ParseOutcome::Parsed(email) = mail::parse::parse(&raw, None, &[]) else { return Err("email illisible".into()) };
    assert_eq!(email.subject, "Empreinte d'audit, ligne 4217");
    assert_eq!(email.from.raw.as_deref(), Some("support@example.org"));
    assert_eq!(email.recipients, ["garde@example.net"]);
    assert_eq!(email.date, Some(1_796_205_600));
    assert_eq!(email.message_id.as_deref(), Some("audit-4217-1796205600@example.org"));
    let text = String::from_utf8(raw)?;
    assert_eq!(text.matches(&"ab".repeat(32)).count(), 1, "{text}");
    assert!(text.contains("Ligne : 4217\r\n"), "{text}");
    assert!(text.contains("Auto-Submitted: auto-generated\r\n"), "aucun répondeur ne doit y répondre : {text}");
    Ok(())
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR-synthetic";
const PDF: &[u8] = b"%PDF-1.4\n% synthetic test file\n";

/// P1-T7d2 : sans fichier joint, l'email reste octet pour octet celui d'avant (instantané `fr.eml`).
#[test]
fn ac_p1_t7_reply_without_files_unchanged() -> R<()> {
    let email = build(&fixture("fr", "Bonjour Nadia,\nvotre écran est corrigé.")?, |r| r.files = &[])?;
    assert_eq!(text(&email)?.replace("\r\n", "\n"), snapshot("fr.eml")?.replace("\r\n", "\n"));
    Ok(())
}

/// P1-T7d2 : avec des fichiers, `multipart/mixed` : d'abord le corps (texte et HTML) tel qu'avant, puis une partie par
/// fichier, dans l'ordre, au type reconnu, en pièce jointe nommée, encodée en base64 par lignes de 76 caractères.
#[test]
fn ac_p1_t7_reply_files_sent_as_mixed_parts() -> R<()> {
    let f = fixture("fr", "Voici la capture.")?;
    let png = FileName::clean(Some("écran du téléphone.png"), FileKind::Png);
    let pdf = FileName::clean(Some("reçu.pdf"), FileKind::Pdf);
    let big = PDF.repeat(40);
    let files = [
        ReplyAttachment { name: &png, kind: FileKind::Png, content: PNG },
        ReplyAttachment { name: &pdf, kind: FileKind::Pdf, content: &big },
    ];
    let email = build(&f, |r| r.files = &files)?;
    let content_type = header(&email, "Content-Type")?.ok_or("pas de Content-Type")?;
    assert!(content_type.starts_with("multipart/mixed"), "{content_type}");
    let parsed = MessageParser::default().parse(&email.raw).ok_or("illisible")?;
    assert!(parsed.body_text(0).is_some_and(|t| t.contains("Voici la capture.")), "le texte reste la 1re partie");
    assert!(parsed.body_html(0).is_some_and(|h| h.contains("Voici la capture.")), "le HTML aussi");
    let found: Vec<(Option<&str>, Option<String>, Vec<u8>)> = parsed
        .attachments()
        .map(|a| {
            let mime = a.content_type().map(|c| format!("{}/{}", c.ctype(), c.subtype().unwrap_or_default()));
            (a.attachment_name(), mime, a.decoded().into_owned())
        })
        .collect();
    assert_eq!(
        found,
        [
            (Some(png.as_str()), Some("image/png".to_owned()), PNG.to_vec()),
            (Some(pdf.as_str()), Some("application/pdf".to_owned()), big.clone())
        ]
    );
    let raw = text(&email)?;
    assert_eq!(raw.matches("Content-Disposition: attachment").count(), 2, "{raw}");
    assert_eq!(raw.matches("Content-Transfer-Encoding: base64").count(), 2, "{raw}");
    let encoded = base64_lines(&raw);
    assert!(encoded.iter().all(|l| l.len() <= 76) && encoded.iter().any(|l| l.len() == 76), "{encoded:?}");
    Ok(())
}

/// Lignes de base64 des pièces jointes : celles qui suivent un en-tête `Content-Transfer-Encoding: base64`.
fn base64_lines(raw: &str) -> Vec<&str> {
    raw.split("Content-Transfer-Encoding: base64\r\n")
        .skip(1)
        .flat_map(|part| part.split("\r\n").skip_while(|l| !l.is_empty()).skip(1).take_while(|l| !l.starts_with("--")))
        .filter(|l| !l.is_empty())
        .collect()
}

/// P1-T7d2 : un message qui dépasserait `MAX_RAW_EMAIL_BYTES` une fois encodé n'est pas composé (les bornes des
/// fichiers l'empêchent ; cette garde ne laisse jamais partir un brut que la réception refuserait).
#[test]
fn ac_p1_t7_reply_over_raw_limit_refused() -> R<()> {
    let f = fixture("fr", "Voici.")?;
    let name = FileName::clean(Some("gros.pdf"), FileKind::Pdf);
    let content = [PDF, &vec![b'x'; limits::MAX_RAW_EMAIL_BYTES / 2][..]].concat();
    let files = [
        ReplyAttachment { name: &name, kind: FileKind::Pdf, content: &content },
        ReplyAttachment { name: &name, kind: FileKind::Pdf, content: &content },
    ];
    let refused = build(&f, |r| r.files = &files);
    assert!(
        refused
            .as_ref()
            .err()
            .and_then(|e| e.downcast_ref::<ComposeError>())
            .is_some_and(|e| matches!(e, ComposeError::TooLarge)),
        "{:?}",
        refused.map(|e| e.raw.len())
    );
    let one = [ReplyAttachment { name: &name, kind: FileKind::Pdf, content: &content[..limits::REPLY_FILE_MAX_BYTES] }];
    assert!(build(&f, |r| r.files = &one).is_ok(), "un fichier à la borne passe");
    Ok(())
}

fn any_file() -> impl Strategy<Value = (String, FileKind, Vec<u8>)> {
    let kinds = prop_oneof![
        Just((FileKind::Png, PNG)),
        Just((FileKind::Pdf, PDF)),
        Just((FileKind::Jpeg, &b"\xFF\xD8\xFF\xE0"[..])),
        Just((FileKind::Gif, &b"GIF89a"[..])),
    ];
    ("\\PC{0,120}", kinds, prop::collection::vec(any::<u8>(), 0..3000))
        .prop_map(|(name, (kind, head), tail)| (name, kind, [head, &tail[..]].concat()))
}

/// Morceaux d'un sujet hostile : numéros entiers, coupés, imbriqués, et de quoi atteindre la borne de longueur.
fn subject_piece() -> impl Strategy<Value = String> {
    let fixed = ["[WS-12]", "[WS-", "12]", "[", "]", "WS-7", "[AB-3]", "Re: ", " ", "é"].map(str::to_owned).to_vec();
    prop_oneof![8 => proptest::sample::select(fixed), 1 => (150_usize..200).prop_map(|n| "x".repeat(n))]
}

proptest! {
    /// Audit du 22 déc. 2026 (T9) : quel que soit le sujet reçu, la réponse du contact est lue avec le numéro de sa demande.
    #[test]
    fn prop_p1_t9b_subject_reads_back_its_own_number(
        pieces in proptest::collection::vec(subject_piece(), 0..24),
        n in 1_u64..100_000,
    ) {
        let subject = pieces.concat();
        let prefix = domain::ConversationPrefix::parse("WS").map_err(|e| TestCaseError::fail(e.to_string()))?;
        let number = domain::ConversationNumber::new(n).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let text = number.to_text(&prefix);
        let f = fixture("en", "Hello").map_err(|e| TestCaseError::fail(e.to_string()))?;
        let email = build(&f, |r| {
            r.subject = &subject;
            r.number = &text;
        })
        .map_err(|e| TestCaseError::fail(e.to_string()))?;
        let parsed = MessageParser::default().parse(&email.raw).ok_or(TestCaseError::fail("illisible"))?;
        let sent = parsed.subject().unwrap_or_default();
        prop_assert_eq!(domain::threading::subject_number(sent, &prefix), Some(number), "{}", sent);
    }

    /// P1-T7d2 : quel que soit le nom saisi (toutes écritures, ponctuation, long) et le contenu, l'email composé se
    /// relit par `mail-parser` avec, dans l'ordre, les mêmes noms nettoyés et les mêmes octets.
    #[test]
    fn ac_p1_t7_reply_files_read_back_by_parser(files in prop::collection::vec(any_file(), 1..=5)) {
        let f = fixture("ar", "مرحبا").map_err(|e| TestCaseError::fail(e.to_string()))?;
        let names: Vec<FileName> = files.iter().map(|(name, kind, _)| FileName::clean(Some(name), *kind)).collect();
        let attached: Vec<ReplyAttachment<'_>> = names
            .iter()
            .zip(&files)
            .map(|(name, (_, kind, content))| ReplyAttachment { name, kind: *kind, content })
            .collect();
        let email = build(&f, |r| r.files = &attached).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let parsed = MessageParser::default().parse(&email.raw).ok_or_else(|| TestCaseError::fail("illisible"))?;
        let found: Vec<(Option<&str>, Vec<u8>)> =
            parsed.attachments().map(|a| (a.attachment_name(), a.decoded().into_owned())).collect();
        let expected: Vec<(Option<&str>, Vec<u8>)> =
            names.iter().zip(&files).map(|(name, (_, _, content))| (Some(name.as_str()), content.clone())).collect();
        prop_assert_eq!(found, expected);
    }
}

/// P1-T7d2 : pour les logiciels qui ne lisent pas `filename*` (RFC 2231), `Content-Type` porte aussi un `name` ASCII :
/// le nom lui-même s'il est tout en ASCII, sinon `piece-jointe.<extension du type>`. Les deux se relisent.
#[test]
fn ac_p1_t7_reply_file_has_ascii_fallback_name() -> R<()> {
    let f = fixture("fr", "Voici.")?;
    let accented = FileName::clean(Some("écran du téléphone.png"), FileKind::Png);
    let ascii = FileName::clean(Some("plan-salle (2).pdf"), FileKind::Pdf);
    let files = [
        ReplyAttachment { name: &accented, kind: FileKind::Png, content: PNG },
        ReplyAttachment { name: &ascii, kind: FileKind::Pdf, content: PDF },
    ];
    let raw = text(&build(&f, |r| r.files = &files)?)?.replace("\r\n ", " ");
    assert!(raw.contains("Content-Type: image/png; name=\"piece-jointe.png\""), "{raw}");
    assert!(raw.contains("Content-Type: application/pdf; name=\"plan-salle (2).pdf\""), "{raw}");
    let parsed = MessageParser::default().parse(raw.as_bytes()).ok_or("illisible")?;
    let names: Vec<Option<&str>> = parsed.attachments().map(|a| a.attachment_name()).collect();
    assert_eq!(names, [Some(accented.as_str()), Some(ascii.as_str())], "filename* reste le nom lu");
    Ok(())
}

/// Relecture du 23 déc. 2026 : notre propre email, cité sans marque par Outlook sous la réponse de la personne, se retire
/// en entier, alors que notre pied de page suit le message cité (EMAIL §5).
#[test]
fn ac_p1_t6_our_own_email_quoted_by_outlook_is_trimmed() -> R<()> {
    for locale in ["fr", "ar", "en"] {
        let f = fixture(locale, "Bonjour Nadia,\nvotre écran est corrigé.")?;
        let html = preview_html(&EmailPreview {
            tool: &ToolName::default(),
            signature: None,
            locale: &f.locale,
            agent_name: "Aïcha",
            number: "WS-1234",
            body: &f.body,
            quoted: Some("L'écran est noir."),
        });
        let mail::html::Sanitized::Clean { html, .. } = mail::html::sanitize(&html) else {
            return Err("HTML refusé".into());
        };
        let ours = mail::html_text::text(&html);
        let below = ours.split_once("> L'écran est noir.").ok_or("sans citation")?.1;
        assert!(below.contains("WS-1234"), "le pied suit la citation : {ours}");
        let header =
            "De : Aïcha <support@example.org>\nEnvoyé : lundi 4 décembre 2026 10:12\nÀ : Nadia\nObjet : Re: Écran";
        let body = format!("Merci, c'est réglé.\n\n{header}\n\n{ours}");
        assert_eq!(
            domain::quote::new_text(&body),
            domain::quote::NewText::Trimmed("Merci, c'est réglé.".to_owned()),
            "{body}"
        );
    }
    Ok(())
}

/// Le texte du message et sa partie HTML, décodés.
fn parts(email: &ComposedEmail) -> R<(String, String)> {
    let parsed = MessageParser::default().parse(&email.raw).ok_or("illisible")?;
    let plain = parsed.body_text(0).ok_or("sans texte")?.replace("\r\n", "\n");
    Ok((plain, parsed.body_html(0).ok_or("sans HTML")?.replace("\r\n", "\n")))
}

/// Sans signature réglée, l'email est à l'octet près celui d'avant ; réglée, elle remplace la ligne sous le nom de
/// l'agent, et rien d'autre : ni l'expéditeur, ni le sujet, ni l'en-tête de la carte.
#[test]
fn ac_p2_t32_signature_replaces_only_the_brand_line() -> R<()> {
    let f = fixture("fr", "Salam.")?;
    let before = build(&f, |_| {})?;
    let after = build(&f, |r| r.signature = Some("Support du Waqf\nexample.org"))?;
    assert_eq!(header(&after, "From")?, header(&before, "From")?);
    assert_eq!(header(&after, "Subject")?, header(&before, "Subject")?);
    let ((plain_before, html_before), (plain, html)) = (parts(&before)?, parts(&after)?);
    assert!(plain_before.contains("Cordialement,\nAïcha\nWaqf Support\n"), "{plain_before}");
    assert_eq!(plain, plain_before.replace("Aïcha\nWaqf Support", "Aïcha\nSupport du Waqf\nexample.org"),);
    let lines = "<span dir=\"auto\">Support du Waqf</span><br><span dir=\"auto\">example.org</span>";
    assert_eq!(html, html_before.replace("<br>Waqf Support</p>", &format!("<br>{lines}</p>")));
    assert_ne!(html, html_before);
    Ok(())
}

#[test]
fn ac_p2_t32_signature_is_never_interpreted() -> R<()> {
    let f = fixture("fr", "Salam.")?;
    let hostile = "<img src=x onerror=alert(1)>\n**gras** [ici](https://example.net)\n\"'&\nSubject: faux";
    let email = build(&f, |r| r.signature = Some(hostile))?;
    let (plain, html) = parts(&email)?;
    assert!(plain.contains(hostile), "{plain}");
    assert!(
        !html.contains("<img") && !html.contains("<strong>gras") && !html.contains("href=\"https://example.net"),
        "{html}"
    );
    assert!(html.contains("&lt;img src=x onerror=alert(1)&gt;") && html.contains("&quot;&#39;&amp;"), "{html}");
    assert_eq!(header(&email, "Subject")?, header(&build(&f, |_| {})?, "Subject")?);
    Ok(())
}

#[test]
fn ac_p2_t32_arabic_signature_stays_right_to_left() -> R<()> {
    let f = fixture("ar", "وعليكم السلام.")?;
    let email = build(&f, |r| r.signature = Some("دعم الوقف"))?;
    let (plain, html) = parts(&email)?;
    assert!(plain.contains("مع أطيب التحيات،\nAïcha\nدعم الوقف\n"), "{plain}");
    assert!(html.contains("<html lang=\"ar\" dir=\"rtl\">"), "{html}");
    assert!(html.contains("text-align:right") && html.contains("<span dir=\"auto\">دعم الوقف</span></p>"), "{html}");
    Ok(())
}

/// L'aperçu montre la partie HTML envoyée, signature comprise, même sans nom d'agent.
#[test]
fn ac_p2_t32_preview_is_the_sent_html() -> R<()> {
    let f = fixture("en", "Hello.")?;
    for agent_name in ["Aïcha", ""] {
        let sent = build(&f, |r| {
            r.agent_name = agent_name;
            r.signature = Some("Waqf team");
            r.quoted = None;
        })?;
        let shown = preview_html(&EmailPreview {
            tool: &ToolName::default(),
            locale: &f.locale,
            agent_name,
            number: "WS-1234",
            body: &f.body,
            quoted: None,
            signature: Some("Waqf team"),
        });
        assert_eq!(parts(&sent)?.1, shown);
        assert!(shown.contains("<span dir=\"auto\">Waqf team</span>"), "{shown}");
    }
    Ok(())
}

/// P2-T35a : le nom choisi remplace celui d'origine partout dans l'email, échappé dans le HTML ; rien d'autre ne change.
#[test]
fn ac_p2_t35_reply_carries_the_chosen_name() -> R<()> {
    let mut f = fixture("ar", "Salam.")?;
    let (plain_before, html_before) = parts(&build(&f, |_| {})?)?;
    let origin = "دعم الوقف";
    assert_eq!((plain_before.matches(origin).count(), html_before.matches(origin).count()), (1, 2));
    assert!(!plain_before.contains("Waqf Support") && !html_before.contains("Waqf Support"), "{plain_before}");
    f.tool = ToolName::parse("<Aide>")?;
    let after = build(&f, |_| {})?;
    let from = MessageParser::default().parse(&after.raw).and_then(|m| m.from()?.first()?.name().map(str::to_owned));
    assert_eq!(from.as_deref(), Some("Aïcha — <Aide>"));
    let (plain, html) = parts(&after)?;
    assert_eq!(plain, plain_before.replace(origin, "<Aide>"));
    assert_eq!(html, html_before.replace(origin, "<span dir=\"auto\">&lt;Aide&gt;</span>"));
    // Un agent sans nom : l'outil signe seul.
    let html = parts(&build(&f, |r| r.agent_name = "")?)?.1;
    assert!(html.contains(">&lt;Aide&gt;</span></strong></p>"), "{html}");
    Ok(())
}

/// P1-T28 : les couleurs de l'email sont des jetons clairs du design, comme les pages publiques ; ni trait coloré, ni initiale.
#[test]
fn ac_p1_t28_reply_uses_the_colours_of_the_pages() -> R<()> {
    let tokens = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/design/jetons.json");
    let tokens = std::fs::read_to_string(tokens)?.to_lowercase();
    let tokens = tokens.split("\"sombre\"").next().ok_or("thème clair")?;
    for (locale, body) in [("fr", "Bonjour,\n\n- un\n\nhttps://example.org/aide"), ("ar", "السلام عليكم")] {
        let html = html_of(&build(&fixture(locale, body)?, |_| {})?)?;
        let colours: Vec<&str> = html.split('#').skip(1).filter_map(|rest| rest.get(..6)).collect();
        assert!(colours.len() > 6, "{html}");
        for colour in colours.into_iter().filter(|c| c.bytes().all(|b| b.is_ascii_hexdigit())) {
            assert!(tokens.contains(&format!("#{colour}")), "{colour} : {html}");
        }
        assert!(!html.contains("border-top:3px") && !html.contains("width=\"40\""), "{html}");
    }
    Ok(())
}

/// P1-T28 : dans un email arabe, un message cité en français garde son sens (et l'inverse) ; une ligne sans lettre suit la
/// précédente ; un message dans le sens de l'email ne change pas.
#[test]
fn ac_p1_t28_quote_keeps_its_own_direction() -> R<()> {
    let (ltr, rtl) = ("<div dir=\"ltr\" style=\"text-align:left\">", "<div dir=\"rtl\" style=\"text-align:right\">");
    let quoted = |locale: &str, text: &str| -> R<String> {
        let html = html_of(&build(&fixture(locale, "Salam")?, |r| r.quoted = Some(text))?)?;
        let quote = html.split("<blockquote").nth(1).and_then(|q| q.split_once('>')).ok_or("citation")?.1;
        Ok(quote.split("</blockquote>").next().ok_or("fin")?.to_owned())
    };
    assert_eq!(
        quoted("ar", "Bonjour,\n!\nl'écran <b>.")?,
        format!("{ltr}Bonjour,<br>\n!<br>\nl&#39;écran &lt;b&gt;.</div>")
    );
    assert_eq!(quoted("fr", "السلام عليكم،\nBonjour.")?, format!("{rtl}السلام عليكم،</div>\nBonjour."));
    assert_eq!(quoted("ar", "السلام عليكم،\n123.")?, "السلام عليكم،<br>\n123.");
    assert_eq!(quoted("fr", "Bonjour,\n123.")?, "Bonjour,<br>\n123.");
    Ok(())
}
