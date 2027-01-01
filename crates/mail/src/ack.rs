//! Accusé de réception automatique (P1-T16a, F-WIDGET-4, EMAIL §4.2) : un texte fixe par langue et le numéro de la demande.
//! Ni sujet, ni nom, ni texte de l'expéditeur n'entrent ici : `OutgoingAck` n'a pas de champ pour eux. De lui ne viennent que
//! son adresse (`To`) et les identifiants de son email (`In-Reply-To`, `References`), si leur format est valide.

use std::time::{Duration, UNIX_EPOCH};

use domain::reply_token::ReplySigner;
use domain::team_hours::TeamHours;
use domain::time_zone::TimeZone;
use domain::tool_name::ToolName;
use domain::{ConversationId, EmailAddress, Locale, Timestamp, limits};
use lettre::Message;
use lettre::message::header::{HeaderName, HeaderValue};
use lettre::message::{Mailbox, SinglePart};

use crate::compose::{
    ComposeError, ComposedEmail, ReplyAddress, loop_tag, message_id_of, one_line, references_of, reply_to_of, row_id,
};

pub struct OutgoingAck<'a> {
    /// Adresse de la boîte : `From`, et partie locale de l'adresse de réponse.
    pub mailbox: &'a EmailAddress,
    pub reply_domain: &'a str,
    pub reply_address: ReplyAddress,
    pub conversation: &'a ConversationId,
    /// Numéro affiché, par exemple `WS-1234`.
    pub number: &'a str,
    pub to: &'a EmailAddress,
    /// Identifiant de la ligne d'outbox (UUID) : fait le `Message-ID`, le même à chaque tentative.
    pub outbox_id: &'a str,
    /// `Message-ID` de l'email reçu, avec `<>`.
    pub in_reply_to: Option<&'a str>,
    pub references: &'a [String],
    /// Lien de suivi : demande venue du formulaire de contact (P3-T1c). `None` : demande venue d'un email.
    pub tracking_link: Option<&'a str>,
    pub locale: &'a Locale,
    pub now: Timestamp,
    /// Nom de l'outil au moment de l'envoi.
    pub tool: &'a ToolName,
    /// Horaires de l'équipe et leur fuseau, au moment de l'envoi (P2-T32c) ; aucun jour : rien n'en est dit.
    pub hours: &'a (TeamHours, TimeZone),
}

/// La mention sur les données (P2-T32a, SECURITY §7), dans tout accusé : à quoi elles servent, comment en demander une
/// copie ou l'effacement. Sans lien : aucune adresse de politique de confidentialité n'est encore réglée. « avec cette
/// demande » : l'accusé du formulaire peut arriver à quelqu'un qui n'a rien envoyé.
fn data_notice(locale: &Locale) -> &'static str {
    match locale.as_str() {
        "fr" => {
            "Les informations envoyées avec cette demande servent à la traiter. \
             Pour en demander une copie ou leur effacement, répondez à cet email."
        }
        "ar" => "تُستخدم المعلومات المرسلة مع هذا الطلب لمعالجته. ولطلب نسخة منها أو حذفها، يكفي الرد على هذه الرسالة.",
        _ => {
            "The information sent with this request is used to handle it. \
             To ask for a copy of it or to have it erased, reply to this email."
        }
    }
}

/// Sujet et corps fixes, où `{n}` est le numéro de la demande et `{d}` la mention sur les données. Une langue sans traduction reçoit l'anglais, comme une réponse
/// (`compose`). `{h}` : les horaires de l'équipe, s'ils sont réglés. Aucun délai n'est promis, et aucun lien n'est donné (pas encore de centre d'aide).
/// Demande du formulaire : `form_texts`.
fn texts(locale: &Locale) -> (&'static str, &'static str) {
    match locale.as_str() {
        "fr" => (
            "Nous avons bien reçu votre message [{n}]",
            "Bonjour,\r\n\r\nNous avons bien reçu votre message. Votre demande porte le numéro {n}. Une personne de l'équipe vous répondra par email.\r\n\r\n{h}\
             Pour ajouter une précision, répondez simplement à cet email.\r\n\r\n{d}\r\n\r\nCeci est un message automatique.",
        ),
        "ar" => (
            "لقد وصلتنا رسالتكم [{n}]",
            "السلام عليكم،\r\n\r\nلقد وصلتنا رسالتكم. رقم طلبكم: {n}. سيرد عليكم شخص من الفريق بالبريد الإلكتروني.\r\n\r\n{h}\
             لإضافة أي توضيح، يكفي الرد على هذه الرسالة.\r\n\r\n{d}\r\n\r\nهذه رسالة آلية.",
        ),
        _ => (
            "We have received your message [{n}]",
            "Hello,\r\n\r\nWe have received your message. Your request number is {n}. A person from the team will reply to you by email.\r\n\r\n{h}\
             To add anything, simply reply to this email.\r\n\r\n{d}\r\n\r\nThis is an automatic message.",
        ),
    }
}

/// Comme `texts`, pour une demande du formulaire : `{l}` est le lien de suivi. L'adresse a pu être tapée par un autre : le
/// texte le dit ; hors la mention sur les données, il n'invite qu'à ouvrir ce lien.
fn form_texts(locale: &Locale) -> (&'static str, &'static str) {
    let (subject, _) = texts(locale);
    let body = match locale.as_str() {
        "fr" => {
            "Bonjour,\r\n\r\nNous avons bien reçu votre message. Votre demande porte le numéro {n}. Une personne de l'équipe vous répondra par email.\r\n\r\n{h}\
             Pour suivre votre demande, ouvrez ce lien personnel, à ne pas partager :\r\n{l}\r\n\r\n\
             {d}\r\n\r\nSi vous n'avez rien demandé, ignorez cet email.\r\n\r\nCeci est un message automatique."
        }
        "ar" => {
            "السلام عليكم،\r\n\r\nلقد وصلتنا رسالتكم. رقم طلبكم: {n}. سيرد عليكم شخص من الفريق بالبريد الإلكتروني.\r\n\r\n{h}\
             لمتابعة طلبكم، افتحوا هذا الرابط الشخصي، ويرجى عدم مشاركته:\r\n{l}\r\n\r\n\
             {d}\r\n\r\nإذا لم ترسلوا أي طلب، فتجاهلوا هذه الرسالة.\r\n\r\nهذه رسالة آلية."
        }
        _ => {
            "Hello,\r\n\r\nWe have received your message. Your request number is {n}. A person from the team will reply to you by email.\r\n\r\n{h}\
             To follow your request, open this personal link and do not share it:\r\n{l}\r\n\r\n\
             {d}\r\n\r\nIf you did not ask for anything, ignore this email.\r\n\r\nThis is an automatic message."
        }
    };
    (subject, body)
}

fn header(name: HeaderName, value: &str) -> HeaderValue {
    HeaderValue::new(name, value.to_owned())
}

/// L'accusé prêt à remettre. `Auto-Submitted` (RFC 3834) et `X-Auto-Response-Suppress` (Exchange) demandent qu'aucun
/// répondeur n'y réponde ; la marque anti-boucle est celle d'une réponse.
pub fn compose(ack: &OutgoingAck<'_>, signer: &dyn ReplySigner) -> Result<ComposedEmail, ComposeError> {
    let id = format!("ack-{}", row_id(ack.outbox_id)?);
    let number = one_line(ack.number, limits::REPLY_NUMBER_MAX_CHARS);
    let (subject, body) = if ack.tracking_link.is_some() { form_texts(ack.locale) } else { texts(ack.locale) };
    let address = |a: &EmailAddress| a.as_str().parse().map_err(|_| ComposeError::Address);
    let micros = u64::try_from(ack.now.as_unix_micros()).map_err(|_| ComposeError::Time)?;
    let date = UNIX_EPOCH.checked_add(Duration::from_micros(micros)).ok_or(ComposeError::Time)?;
    let mut builder = Message::builder()
        .date(date)
        .from(Mailbox::new(Some(ack.tool.in_language(ack.locale).to_owned()), address(ack.mailbox)?))
        .to(Mailbox::new(None, address(ack.to)?))
        .subject(subject.replace("{n}", &number))
        .message_id(Some(format!("<{id}@{}>", ack.reply_domain)))
        .header(loop_tag(&id, signer))
        .raw_header(header(HeaderName::new_from_ascii_str("Auto-Submitted"), "auto-replied"))
        .raw_header(header(HeaderName::new_from_ascii_str("X-Auto-Response-Suppress"), "All"));
    if let Some(to) = reply_to_of(ack.mailbox, ack.reply_domain, ack.reply_address, ack.conversation, signer)? {
        builder = builder.reply_to(to);
    }
    let in_reply_to = ack.in_reply_to.and_then(message_id_of);
    if let Some(received) = in_reply_to {
        builder = builder.in_reply_to(received.to_owned());
    }
    let references = references_of(ack.references, in_reply_to);
    if !references.is_empty() {
        builder = builder.references(references.join(" "));
    }
    let (hours, zone) = ack.hours;
    let hours = hours.sentence(zone, ack.locale.as_str()).map(|said| said + "\r\n\r\n").unwrap_or_default();
    let body = body
        .replace("{h}", &hours)
        .replace("{d}", data_notice(ack.locale))
        .replace("{n}", &number)
        .replace("{l}", ack.tracking_link.unwrap_or_default());
    let body = format!("{body}\r\n{}\r\n", ack.tool.in_language(ack.locale));
    let message = builder.singlepart(SinglePart::plain(body)).map_err(|_| ComposeError::Build)?;
    Ok(ComposedEmail { raw: message.formatted() })
}
