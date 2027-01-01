//! P1-T16a : l'accusé de réception automatique composé (EMAIL §4.2). Données inventées, domaines `example.*`.

use domain::parsed::{ParseOutcome, ParsedEmail};
use domain::reply_token::{RecipientToken, ReplySigner, recipients_token};
use domain::team_hours::TeamHours;
use domain::time_zone::TimeZone;
use domain::tool_name::ToolName;
use domain::{ConversationId, EmailAddress, Locale, Timestamp};
use mail::ack::{OutgoingAck, compose};
use mail::compose::ReplyAddress;
use proptest::prelude::*;

type R<T> = Result<T, Box<dyn std::error::Error>>;

const ROW: &str = "0190a8f0-0000-7000-8000-0000000000f1";
const CONVERSATION: &str = "0190a8f0-0000-7000-8000-0000000000c1";

struct FixedSigner;

impl ReplySigner for FixedSigner {
    fn mac(&self, message: &[u8]) -> [u8; 32] {
        let mut out = [7_u8; 32];
        for (i, b) in message.iter().enumerate() {
            if let Some(slot) = out.get_mut(i % 32) {
                *slot = slot.rotate_left(1) ^ b;
            }
        }
        out
    }
}

struct Sent {
    raw: String,
    email: ParsedEmail,
}

/// L'accusé de `locale`, à `to`, en réponse à l'email `id` (avec `<>`), tel qu'il part puis tel qu'il se lit.
fn sent(locale: &str, to: &str, id: Option<&str>, references: &[String], address: ReplyAddress) -> R<Sent> {
    compose_with(locale, to, id, references, address, None)
}

/// Comme `sent`, avec le lien de suivi d'une demande du formulaire.
fn compose_with(
    locale: &str,
    to: &str,
    id: Option<&str>,
    references: &[String],
    address: ReplyAddress,
    link: Option<&str>,
) -> R<Sent> {
    compose_at(&Default::default(), locale, (to, id, references), address, link)
}

/// Comme `compose_with`, avec ces horaires de l'équipe.
fn compose_at(
    hours: &(TeamHours, TimeZone),
    locale: &str,
    (to, id, references): (&str, Option<&str>, &[String]),
    address: ReplyAddress,
    link: Option<&str>,
) -> R<Sent> {
    let ack = OutgoingAck {
        tool: &ToolName::default(),
        hours,
        mailbox: &EmailAddress::parse("support@example.org")?,
        reply_domain: "reply.example.org",
        reply_address: address,
        conversation: &ConversationId::parse(CONVERSATION)?,
        number: "WS-12",
        to: &EmailAddress::parse(to)?,
        outbox_id: ROW,
        in_reply_to: id,
        references,
        tracking_link: link,
        locale: &Locale::parse(locale)?,
        now: Timestamp::from_unix_micros(1_796_205_600_000_000)?,
    };
    let raw = compose(&ack, &FixedSigner)?.raw;
    match mail::parse::parse(&raw, None, &[]) {
        ParseOutcome::Parsed(email) => Ok(Sent { raw: String::from_utf8(raw)?, email: *email }),
        ParseOutcome::Refused(refusal) => Err(format!("{refusal:?}").into()),
    }
}

fn signed(locale: &str) -> R<Sent> {
    sent(locale, "nadia@example.net", Some("<a@example.net>"), &[], ReplyAddress::Signed)
}

/// Le texte exact, dans les trois langues ; une autre langue reçoit l'anglais, comme une réponse. Aucun délai promis,
/// aucun lien.
#[test]
fn ac_p1_t16_ack_texts_fr_ar_en() -> R<()> {
    let expected = [
        (
            "fr",
            "Nous avons bien reçu votre message [WS-12]",
            "Bonjour,\r\n\r\nNous avons bien reçu votre message. Votre demande porte le numéro WS-12. Une personne de l'équipe vous répondra par email.\r\n\r\n\
             Pour ajouter une précision, répondez simplement à cet email.\r\n\r\n\
             Les informations envoyées avec cette demande servent à la traiter. \
             Pour en demander une copie ou leur effacement, répondez à cet email.\r\n\r\n\
             Ceci est un message automatique.\r\nWaqf Support",
        ),
        (
            "ar",
            "لقد وصلتنا رسالتكم [WS-12]",
            "السلام عليكم،\r\n\r\nلقد وصلتنا رسالتكم. رقم طلبكم: WS-12. سيرد عليكم شخص من الفريق بالبريد الإلكتروني.\r\n\r\n\
             لإضافة أي توضيح، يكفي الرد على هذه الرسالة.\r\n\r\nتُستخدم المعلومات المرسلة مع هذا الطلب لمعالجته. ولطلب نسخة منها أو حذفها، يكفي الرد على هذه الرسالة.\r\n\r\n\
             هذه رسالة آلية.\r\nدعم الوقف",
        ),
        (
            "en",
            "We have received your message [WS-12]",
            "Hello,\r\n\r\nWe have received your message. Your request number is WS-12. A person from the team will reply to you by email.\r\n\r\n\
             To add anything, simply reply to this email.\r\n\r\n\
             The information sent with this request is used to handle it. \
             To ask for a copy of it or to have it erased, reply to this email.\r\n\r\n\
             This is an automatic message.\r\nWaqf Support",
        ),
    ];
    for (locale, subject, body) in expected {
        let Sent { email, .. } = signed(locale)?;
        assert_eq!(email.subject, subject);
        assert_eq!(email.text.unwrap_or_default().trim_end(), body);
        assert_eq!(email.html, None);
    }
    assert_eq!(signed("it")?.email.subject, "We have received your message [WS-12]");
    Ok(())
}

/// Aucun répondeur ne doit répondre à l'accusé, et notre propre réception doit le reconnaître comme automatique.
#[test]
fn ac_p1_t16_ack_headers() -> R<()> {
    let Sent { raw, email } = signed("fr")?;
    for line in ["Auto-Submitted: auto-replied\r\n", "X-Auto-Response-Suppress: All\r\n", "X-Waqf-Loop: "] {
        assert!(raw.contains(line), "{line} absent : {raw}");
    }
    assert_eq!(email.from.raw.as_deref(), Some("support@example.org"));
    assert_eq!(email.recipients, ["nadia@example.net"]);
    assert_eq!(email.message_id, Some(format!("ack-{ROW}@reply.example.org")));
    assert_eq!((email.in_reply_to, email.references), (vec!["a@example.net".into()], vec!["a@example.net".into()]));
    Ok(())
}

/// Le contact qui répond à l'accusé revient à sa demande : `Reply-To` signé, si la boîte accepte les adresses « + ».
#[test]
fn ac_p1_t16_reply_to_the_ack_reaches_the_request() -> R<()> {
    let Sent { raw, .. } = signed("fr")?;
    let line = raw.lines().find_map(|l| l.strip_prefix("Reply-To: ")).ok_or("Reply-To absent")?;
    assert_eq!(
        recipients_token(&[line.trim().to_owned()], "reply.example.org", &[&FixedSigner]),
        RecipientToken::Valid(ConversationId::parse(CONVERSATION)?)
    );
    let plain = sent("fr", "nadia@example.net", None, &[], ReplyAddress::Mailbox)?;
    assert!(!plain.raw.contains("Reply-To:"));
    assert!(!plain.raw.contains("In-Reply-To:") && !plain.raw.contains("References:"));
    Ok(())
}

/// Un identifiant de ligne qui n'est pas un UUID n'entre pas dans un en-tête.
#[test]
fn ac_p1_t16_ack_refuses_a_row_id_that_is_not_a_uuid() -> R<()> {
    let (mailbox, to) = (EmailAddress::parse("support@example.org")?, EmailAddress::parse("nadia@example.net")?);
    let (conversation, locale) = (ConversationId::parse(CONVERSATION)?, Locale::parse("fr")?);
    let ack = OutgoingAck {
        tool: &ToolName::default(),
        hours: &Default::default(),
        mailbox: &mailbox,
        reply_domain: "reply.example.org",
        reply_address: ReplyAddress::Signed,
        conversation: &conversation,
        number: "WS-12",
        to: &to,
        outbox_id: "x>\r\nBcc: b@example.org",
        in_reply_to: None,
        references: &[],
        tracking_link: None,
        locale: &locale,
        now: Timestamp::EPOCH,
    };
    assert!(compose(&ack, &FixedSigner).is_err());
    Ok(())
}

proptest! {
    /// Quoi que l'expéditeur choisisse (adresse, identifiants de son email), le sujet et le corps de l'accusé restent
    /// exactement les textes fixes, et aucun en-tête ne s'ajoute.
    #[test]
    fn prop_ack_never_echoes_input(
        local in "[a-z][a-z0-9_+-]{0,20}[a-z0-9]",
        id in ".{0,80}",
        references in prop::collection::vec("(<[a-z]{1,9}@[a-z]{1,9}>)|(.{0,40})|(<x\r\nBcc: [a-z]{1,5}@y>)", 0..5),
        locale in prop::sample::select(vec!["fr", "ar", "en", "tr"]),
    ) {
        let fixed = signed(locale).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let hostile = sent(locale, &format!("{local}@example.net"), Some(&id), &references, ReplyAddress::Signed)
            .map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(&hostile.email.subject, &fixed.email.subject);
        prop_assert_eq!(&hostile.email.text, &fixed.email.text);
        prop_assert!(fixed.email.text.is_some_and(|t| t.contains("WS-12")));
        prop_assert_eq!(hostile.email.recipients.len(), 1);
        prop_assert!(!hostile.raw.contains("\nBcc:"));
        // Accusé du formulaire : seuls la langue, le numéro et le lien comptent, quelle que soit l'adresse.
        let form = |to: &str| compose_with(locale, to, None, &[], ReplyAddress::Signed, Some("https://x.example/t"))
            .map_err(|e| TestCaseError::fail(e.to_string()));
        let (fixed, hostile) = (form("nadia@example.net")?, form(&format!("{local}@example.net"))?);
        prop_assert_eq!(&hostile.email.subject, &fixed.email.subject);
        prop_assert_eq!(&hostile.email.text, &fixed.email.text);
    }
}

/// Accusé du formulaire (P3-T1c), lien de suivi compris : le texte exact, dans les trois langues, et rien d'autre.
#[test]
fn ac_p3_t1c_form_ack_texts_fr_ar_en() -> R<()> {
    let link = "https://support.example.org/w/v1/track/0123456789abcdef0123456789abcdef";
    let expected = [
        (
            "fr",
            "Nous avons bien reçu votre message [WS-12]",
            "Bonjour,\r\n\r\nNous avons bien reçu votre message. Votre demande porte le numéro WS-12. Une personne de l'équipe vous répondra par email.\r\n\r\n\
             Pour suivre votre demande, ouvrez ce lien personnel, à ne pas partager :\r\n{l}\r\n\r\n\
             Les informations envoyées avec cette demande servent à la traiter. \
             Pour en demander une copie ou leur effacement, répondez à cet email.\r\n\r\n\
             Si vous n'avez rien demandé, ignorez cet email.\r\n\r\nCeci est un message automatique.\r\nWaqf Support",
        ),
        (
            "ar",
            "لقد وصلتنا رسالتكم [WS-12]",
            "السلام عليكم،\r\n\r\nلقد وصلتنا رسالتكم. رقم طلبكم: WS-12. سيرد عليكم شخص من الفريق بالبريد الإلكتروني.\r\n\r\n\
             لمتابعة طلبكم، افتحوا هذا الرابط الشخصي، ويرجى عدم مشاركته:\r\n{l}\r\n\r\n\
             تُستخدم المعلومات المرسلة مع هذا الطلب لمعالجته. ولطلب نسخة منها أو حذفها، يكفي الرد على هذه الرسالة.\r\n\r\n\
             إذا لم ترسلوا أي طلب، فتجاهلوا هذه الرسالة.\r\n\r\nهذه رسالة آلية.\r\nدعم الوقف",
        ),
        (
            "tr",
            "We have received your message [WS-12]",
            "Hello,\r\n\r\nWe have received your message. Your request number is WS-12. A person from the team will reply to you by email.\r\n\r\n\
             To follow your request, open this personal link and do not share it:\r\n{l}\r\n\r\n\
             The information sent with this request is used to handle it. \
             To ask for a copy of it or to have it erased, reply to this email.\r\n\r\n\
             If you did not ask for anything, ignore this email.\r\n\r\nThis is an automatic message.\r\nWaqf Support",
        ),
    ];
    for (locale, subject, body) in expected {
        let sent = compose_with(locale, "nadia@example.net", None, &[], ReplyAddress::Signed, Some(link))?;
        assert_eq!(sent.email.subject, subject);
        assert_eq!(sent.email.text.as_deref().map(str::trim_end), Some(body.replace("{l}", link).as_str()));
        assert!(sent.raw.contains("Auto-Submitted: auto-replied\r\n"), "{}", sent.raw);
    }
    Ok(())
}

/// L'analyse garde les en-têtes par lesquels un email refuse une réponse automatique (`domain::ack`).
#[test]
fn ac_p1_t16_headers_that_refuse_an_ack_are_read() -> R<()> {
    let raw = b"Return-Path: <>\r\nX-Auto-Response-Suppress: All\r\nFrom: nadia@example.net\r\n\r\nBonjour\r\n";
    let ParseOutcome::Parsed(email) = mail::parse::parse(raw, None, &[]) else { return Err("refusé".into()) };
    let expected =
        [("return-path".to_owned(), "<>".to_owned()), ("x-auto-response-suppress".to_owned(), "All".to_owned())];
    assert_eq!(email.classification_headers, expected);
    Ok(())
}

/// P2-T32a (SECURITY §7) : chaque accusé, d'un email ou du formulaire, dit à quoi servent les données et comment en
/// demander une copie ou l'effacement. Une langue sans traduction le reçoit en anglais. Aucun lien n'est ajouté.
#[test]
fn ac_p2_t32_every_ack_says_what_the_data_is_for() -> R<()> {
    let link = "https://support.example.org/w/v1/track/0123456789abcdef0123456789abcdef";
    let fr = "Les informations envoyées avec cette demande servent à la traiter. \
              Pour en demander une copie ou leur effacement, répondez à cet email.";
    let ar = "تُستخدم المعلومات المرسلة مع هذا الطلب لمعالجته. ولطلب نسخة منها أو حذفها، يكفي الرد على هذه الرسالة.";
    let en = "The information sent with this request is used to handle it. \
              To ask for a copy of it or to have it erased, reply to this email.";
    for (locale, notice) in [("fr", fr), ("ar", ar), ("en", en), ("tr", en)] {
        let email = signed(locale)?.email.text.unwrap_or_default();
        let form = compose_with(locale, "nadia@example.net", None, &[], ReplyAddress::Signed, Some(link))?;
        let form = form.email.text.unwrap_or_default();
        for text in [&email, &form] {
            assert!(text.contains(&format!("\r\n\r\n{notice}\r\n\r\n")), "{locale} : {text}");
        }
        assert!(!email.contains("http"), "{locale} : {email}");
        assert_eq!(form.matches("http").count(), 1, "{locale} : {form}");
    }
    Ok(())
}

/// P2-T32c : des horaires réglés s'ajoutent après le numéro, dans la langue de l'accusé, email ou formulaire ; rien d'autre ne
/// change.
#[test]
fn ac_p2_t32_ack_says_the_team_hours() -> R<()> {
    let days = [const { String::new() }; 7].map(|_| "09:00-18:00".to_owned());
    let hours = TeamHours::from_texts(&days).map_err(|rank| format!("jour {rank}"))?;
    let (hours, none) = ((hours, TimeZone::parse("Europe/Paris")?), Default::default());
    for (locale, before, said) in [
        (
            "fr",
            "vous répondra par email.",
            "Notre équipe répond tous les jours, de 09:00 à 18:00 (fuseau horaire : Europe/Paris).",
        ),
        (
            "ar",
            "بالبريد الإلكتروني.",
            "يجيب فريقنا كل يوم، من الساعة 09:00 إلى الساعة 18:00 (المنطقة الزمنية: Europe/Paris).",
        ),
        ("tr", "will reply to you by email.", "Our team replies every day, 09:00 to 18:00 (time zone: Europe/Paris)."),
    ] {
        for link in [None, Some("https://support.example.org/w/v1/track/01")] {
            let text = |hours| -> R<String> {
                let sent = compose_at(hours, locale, ("nadia@example.net", None, &[]), ReplyAddress::Signed, link)?;
                Ok(sent.email.text.unwrap_or_default())
            };
            let (with, without) = (text(&hours)?, text(&none)?);
            assert!(with.contains(&format!("{before}\r\n\r\n{said}\r\n\r\n")), "{with}");
            assert_eq!(with.replacen(&format!("{said}\r\n\r\n"), "", 1), without);
            assert!(!without.contains("{h}"));
        }
    }
    Ok(())
}
