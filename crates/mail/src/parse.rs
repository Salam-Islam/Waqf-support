//! Analyse d'un email stocké (P1-T3b, EMAIL §2 étapes 3 et 4) : `mail-parser` (ADR 0015), avec ses limites de profondeur
//! et de parties réglées sur `domain::limits` ; jeux de caractères complets (Windows-1256, ISO-8859-6…). Fonction pure :
//! aucun journal, aucune I/O. Ni le contenu ni les adresses ne sortent d'ici autrement que dans `ParsedEmail`.

use domain::EmailAddress;
use domain::attachment::{FileKind, FileName};
use domain::auth::{AuthResults, AuthservId, dmarc_aligned, impersonates, parse_trusted, suspicious};
use domain::bounce::EnhancedStatus;
use domain::classify::ReportKind;
use domain::limits;
use domain::parsed::{
    Attachment, DsnReport, IdempotenceKey, KeyAuth, ParseOutcome, ParseRefusal, ParsedEmail, Sender, SuspicionReason,
};
use mail_parser::{AddressList, Message, MessageParser, PartFlags, PartRole, TextList};

/// En-têtes lus pour la classification (P1-T4).
const CLASSIFICATION_HEADERS: [&str; 10] = [
    "auto-submitted",
    "precedence",
    "x-autoreply",
    "x-autorespond",
    "list-id",
    "x-waqf-loop",
    // Lus seulement pour l'accusé de réception (`domain::ack`).
    "x-spam-flag",
    "x-spam-status",
    "return-path",
    "x-auto-response-suppress",
];

/// Type annoncé par l'expéditeur : gardé pour information, jamais utilisé pour décider (P1-T7).
fn declared_mime(part: &mail_parser::MessagePart<'_>) -> String {
    part.content_type().map_or_else(
        || "application/octet-stream".to_owned(),
        |ct| {
            bounded(&format!("{}/{}", ct.ctype(), ct.subtype().unwrap_or_default()), limits::PARSED_MAX_NAME_CHARS)
                .to_ascii_lowercase()
        },
    )
}

/// Les fichiers d'un message : ses pièces jointes, et aussi les images et vidéos « en ligne » que le logiciel de
/// l'expéditeur place dans le corps (cas des photos envoyées d'un téléphone). Un message imbriqué compte pour un seul
/// fichier ; ses propres pièces ne sortent pas.
fn file_parts<'m>(message: &'m Message<'_>) -> impl Iterator<Item = mail_parser::MessagePart<'m>> {
    message
        .messages()
        .next()
        .into_iter()
        .flat_map(|root| root.parts())
        .filter(|part| matches!(part.role(), PartRole::Attachment | PartRole::MediaBody))
        .take(limits::MAX_MIME_PARTS)
}

/// Une pièce jointe sortie du brut, prête à être rangée : type lu dans le contenu, nom nettoyé (P1-T7a).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentFile {
    pub name: FileName,
    pub kind: FileKind,
    pub declared_mime: String,
    pub content: Vec<u8>,
}

/// Les pièces jointes de `raw`, dans l'ordre du message et le même que `ParsedEmail::attachments`. Mêmes bornes que
/// `parse` pour la profondeur et le nombre de parties : au-delà, aucune pièce.
pub fn attachment_files(raw: &[u8]) -> Vec<AttachmentFile> {
    let parser = MessageParser::new().max_depth(limits::MAX_MIME_DEPTH).max_parts(limits::MAX_MIME_PARTS);
    let Some(message) = parser.parse(raw) else { return Vec::new() };
    if message.parts().any(|part| part.flags().contains(PartFlags::LIMIT_REACHED)) {
        return Vec::new();
    }
    file_parts(&message)
        .map(|part| {
            let content = part.decoded().into_owned();
            let kind = FileKind::sniff(&content);
            AttachmentFile {
                name: FileName::clean(part.attachment_name(), kind),
                kind,
                declared_mime: declared_mime(&part),
                content,
            }
        })
        .collect()
}

/// Adresse du premier `From`, lue dans les seuls en-têtes, pour un email que `parse` refuse ou qui échoue : sert à
/// retrouver son brut lors d'un effacement (G7). Bornée comme dans `parse`. `None` si illisible.
pub fn sender_hint(raw: &[u8]) -> Option<String> {
    let message = MessageParser::new().parse_headers(raw)?;
    let address = message.from()?.first()?.address()?;
    Some(bounded(address, limits::PARSED_MAX_FIELD_CHARS))
}

/// `Message-ID` lu dans les seuls en-têtes, normalisé comme dans `parse` : sert au rapprochement de la boîte avec les
/// emails reçus (P2-T10b). `None` si absent ou illisible.
pub fn message_id_of_headers(headers: &[u8]) -> Option<String> {
    MessageParser::new().parse_headers(headers)?.message_id().and_then(normalize_message_id)
}

/// `Message-ID` et `References` lus dans les seuls en-têtes, tels que l'expéditeur les a écrits : à citer dans une réponse,
/// un logiciel de courrier peut comparer exactement (audit du 22 déc. 2026, E9). Mêmes bornes et même ordre que `parse`,
/// dont la forme normalisée ne sert qu'à comparer. `None` sans `Message-ID` lisible.
pub fn thread_ids_as_sent(raw: &[u8]) -> Option<(String, Vec<String>)> {
    let message = MessageParser::new().parse_headers(raw)?;
    let id = message.message_id().and_then(clean_message_id)?;
    Some((id, ids(message.references(), clean_message_id)))
}

/// `protected` : domaines des boîtes (décision D2). `authserv_id` absent : authentification inconnue.
pub fn parse(raw: &[u8], authserv_id: Option<&AuthservId>, protected: &[String]) -> ParseOutcome {
    let parser = MessageParser::new().max_depth(limits::MAX_MIME_DEPTH).max_parts(limits::MAX_MIME_PARTS);
    let Some(message) = parser.parse(raw) else { return ParseOutcome::Refused(ParseRefusal::Unparsable) };
    if message.parts().any(|part| part.flags().contains(PartFlags::LIMIT_REACHED)) {
        let refusal = if message.parts().len() >= limits::MAX_MIME_PARTS {
            ParseRefusal::TooManyParts
        } else {
            ParseRefusal::MimeTooDeep
        };
        return ParseOutcome::Refused(refusal);
    }
    let auth_headers: Vec<String> =
        header_values(&message, "authentication-results").take(limits::AUTH_RESULTS_MAX_HEADERS).collect();
    let auth_refs: Vec<&str> = auth_headers.iter().map(String::as_str).collect();
    let auth = authserv_id.map_or(AuthResults::Unknown, |id| parse_trusted(&auth_refs, id));
    let from_raw = message
        .from()
        .and_then(|list| list.first())
        .and_then(|m| m.address())
        .map(|a| bounded(a, limits::PARSED_MAX_FIELD_CHARS));
    let display_name = message
        .from()
        .and_then(|list| list.first())
        .and_then(|m| m.name())
        .map(|n| bounded(n, limits::PARSED_MAX_NAME_CHARS));
    let address = from_raw.as_deref().and_then(|a| EmailAddress::parse(a).ok());
    let from = Sender { address, raw: from_raw, display_name };
    // Zéro ou plusieurs `From`, ou plusieurs adresses dans le `From` : on ne sait pas qui écrit, donc suspect.
    let from_headers = message.headers().iter().filter(|h| h.raw_name().eq_ignore_ascii_case("from")).count();
    let from_addresses = message.from().map_or(0, |list| list.mailboxes().count());
    let single_from = from_headers == 1 && from_addresses == 1;
    let mut suspicion = Vec::new();
    if suspicious(&auth, from.domain().as_deref(), protected) {
        suspicion.push(SuspicionReason::DmarcNotPass);
    }
    if !single_from {
        suspicion.push(SuspicionReason::AmbiguousFrom);
    }
    if impersonates(from.display_name.as_deref(), from.domain().as_deref(), protected) {
        suspicion.push(SuspicionReason::DisplayNameImpersonation);
    }
    let message_id = message.message_id().and_then(normalize_message_id);
    let key = message_id.as_ref().map_or(IdempotenceKey::Raw, |id| IdempotenceKey::MessageId {
        id: id.clone(),
        from: from.raw.as_deref().unwrap_or_default().to_ascii_lowercase(),
        auth: if dmarc_aligned(&auth, from.domain().as_deref()) { KeyAuth::DmarcAligned } else { KeyAuth::Unverified },
    });
    // `Delivered-To` d'abord : notre serveur le pose ; c'est là que le jeton de réponse est lu en premier (P1-T5c2).
    let mut recipients: Vec<String> =
        header_values(&message, "delivered-to").take(limits::PARSED_MAX_RECIPIENTS).collect();
    recipients.extend(addresses(message.to()));
    recipients.extend(addresses(message.cc()));
    recipients.truncate(limits::PARSED_MAX_RECIPIENTS);
    let classification_headers = message
        .headers()
        .iter()
        .filter_map(|h| {
            let name = h.raw_name().to_ascii_lowercase();
            CLASSIFICATION_HEADERS.contains(&name.as_str()).then(|| (name, raw_text(h.raw_value())))
        })
        .take(limits::PARSED_MAX_CLASSIFICATION_HEADERS)
        .collect();
    // Listes de la RFC 8621 : chacune se rabat sur l'autre forme ; on ne garde que la vraie forme de chaque partie.
    let is_html = |p: &mail_parser::MessagePart<'_>| p.is_content_type("text", "html");
    let text = joined(message.text_body().filter(|p| !is_html(p)), limits::PARSED_MAX_BODY_CHARS);
    // Un caractère de plus que la borne du nettoyage : un HTML trop grand y est refusé, jamais affiché coupé.
    let html = joined(message.html_body().filter(is_html), limits::EMAIL_HTML_MAX_KIB * 1024 + 1);
    let subject = bounded(message.subject().unwrap_or_default(), limits::PARSED_MAX_SUBJECT_CHARS);
    // Langue (P1-T13c) : lue dans le texte, sinon dans le texte tiré du HTML ; `Content-Language` en dernier, s'il
    // n'est écrit qu'une fois.
    let mut declared = header_values(&message, "content-language");
    let content_language = match (declared.next(), declared.next()) {
        (Some(only), None) => Some(only),
        _ => None,
    };
    let written = text.as_deref().filter(|t| !t.trim().is_empty()).map(str::to_owned);
    let from_html = || html.as_deref().map(|h| mail_parser::decoders::html::html_to_text(before_quote(h)));
    let readable = written.or_else(from_html).unwrap_or_default();
    let language = domain::language::detect(&subject, &readable, content_language.as_deref());
    let attachments = file_parts(&message)
        .map(|part| Attachment {
            name: part.attachment_name().map(|n| bounded(n, limits::PARSED_MAX_NAME_CHARS)),
            declared_mime: declared_mime(&part),
            size_bytes: part.decoded_len(),
        })
        .collect();
    ParseOutcome::Parsed(Box::new(ParsedEmail {
        message_id,
        key,
        in_reply_to: ids(message.in_reply_to(), normalize_message_id),
        references: ids(message.references(), normalize_message_id),
        from,
        recipients,
        subject,
        date: message.date().map(|d| d.to_timestamp()),
        classification_headers,
        report: report_kind(&message),
        text,
        html,
        attachments,
        auth,
        suspicion,
        dsn: dsn_report(&message),
        language,
    }))
}

/// Le texte de toutes ces parties, dans l'ordre du message, séparées par une ligne vide : un téléphone coupe le texte
/// autour de chaque photo. N'ajoutent rien : une partie sans texte (une photo « en ligne ») ou vide, et une partie
/// identique à la précédente dans un `multipart/alternative` (deux versions du même texte). `None` si aucune partie n'a de texte.
/// Au plus `max` caractères.
fn joined<'m>(parts: impl Iterator<Item = mail_parser::MessagePart<'m>>, max: usize) -> Option<String> {
    let mut whole: Option<String> = None;
    let mut last = String::new();
    for part in parts.take(limits::MAX_MIME_PARTS) {
        let Some(text) = part.text() else { continue };
        let version = part.parent().is_some_and(|p| p.is_content_type("multipart", "alternative"));
        if whole.is_some() && (text.trim().is_empty() || version && text.trim() == last) {
            continue;
        }
        text.trim().clone_into(&mut last);
        match &mut whole {
            Some(before) if !before.trim().is_empty() => {
                before.push_str("\n\n");
                before.push_str(&text);
            }
            _ => whole = Some(text.into_owned()),
        }
    }
    whole.map(|text| bounded(&text, max))
}

/// `multipart/report` de la partie principale (RFC 6522) : DSN (RFC 3464) ou accusé de lecture (RFC 8098).
fn report_kind(message: &Message<'_>) -> Option<ReportKind> {
    let content_type = message.root_part().content_type()?;
    let report = content_type.ctype().eq_ignore_ascii_case("multipart")
        && content_type.subtype().is_some_and(|s| s.eq_ignore_ascii_case("report"));
    report.then(|| match content_type.attribute("report-type").map(str::to_ascii_lowercase).as_deref() {
        Some("delivery-status") => ReportKind::DeliveryStatus,
        Some("disposition-notification") => ReportKind::DispositionNotification,
        _ => ReportKind::Other,
    })
}

/// DSN standard (RFC 3464) : destinataires par action et Message-ID d'origine, lus dans les parties directes du rapport.
fn dsn_report(message: &Message<'_>) -> Option<DsnReport> {
    if report_kind(message) != Some(ReportKind::DeliveryStatus) {
        return None;
    }
    let mut report = DsnReport::default();
    for part in message.root_part().children() {
        let body = part.decoded();
        let body = String::from_utf8_lossy(body.get(..limits::DSN_MAX_BYTES).unwrap_or(&body));
        // Les formes `global` : adresses internationales (RFC 6533).
        let is = |main, sub| part.is_content_type(main, sub);
        if is("message", "delivery-status") || is("message", "global-delivery-status") {
            // Groupes séparés par une ligne vide : `Final-Recipient: rfc822; adresse` et `Action: failed | delayed`.
            for group in body.replace("\r\n", "\n").split("\n\n") {
                let field = |name: &str| {
                    let line = group
                        .lines()
                        .find_map(|l| l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case(name)));
                    line.map(|(_, v)| v.trim().to_ascii_lowercase())
                };
                let recipient =
                    field("final-recipient").and_then(|v| v.split_once(';').map(|(_, a)| a.trim().to_owned()));
                let (Some(recipient), Some(action)) = (recipient, field("action")) else { continue };
                if report.failed.len() + report.delayed.len() >= limits::PARSED_MAX_RECIPIENTS {
                    break;
                }
                let recipient = bounded(&recipient, limits::PARSED_MAX_FIELD_CHARS);
                match action.as_str() {
                    "failed" => {
                        let status = field("status").and_then(|v| EnhancedStatus::parse(&v));
                        if status.is_some_and(EnhancedStatus::address_gone) {
                            report.gone.push(recipient.clone());
                        }
                        report.failed.push(recipient);
                    }
                    "delayed" => report.delayed.push(recipient),
                    _ => {}
                }
            }
        } else if report.original_message_id.is_none() {
            report.original_message_id = match part.nested() {
                Some(nested) => nested.message_id().and_then(normalize_message_id),
                None if is("text", "rfc822-headers") || is("message", "global-headers") => {
                    message_id_of_headers(body.as_bytes())
                }
                None => None,
            };
        }
    }
    Some(report)
}

/// Message-ID sans `<>` ni espaces, casse gardée.
fn clean_message_id(id: &str) -> Option<String> {
    let id: String = id.chars().filter(|c| !c.is_whitespace() && !matches!(c, '<' | '>' | '\0')).collect();
    (!id.is_empty() && id.len() <= limits::PARSED_MAX_MESSAGE_ID_BYTES).then_some(id)
}

/// `clean_message_id`, partie droite en minuscules, partie gauche telle quelle (RFC 5322) : pour comparer.
fn normalize_message_id(id: &str) -> Option<String> {
    let id = clean_message_id(id)?;
    Some(match id.rsplit_once('@') {
        Some((left, right)) => format!("{left}@{}", right.to_ascii_lowercase()),
        None => id,
    })
}

fn ids(list: Option<TextList<'_>>, read: fn(&str) -> Option<String>) -> Vec<String> {
    let Some(list) = list else { return Vec::new() };
    list.iter().filter_map(read).take(limits::PARSED_MAX_REFERENCES).collect()
}

fn addresses(list: Option<AddressList<'_>>) -> Vec<String> {
    let Some(list) = list else { return Vec::new() };
    let found = list.mailboxes().filter_map(|m| m.address().map(|a| bounded(a, limits::PARSED_MAX_FIELD_CHARS)));
    found.take(limits::PARSED_MAX_RECIPIENTS).collect()
}

/// Valeurs brutes d'un en-tête, dépliées, du haut vers le bas.
/// HTML avant sa première citation (`<blockquote>`) : ce qui suit est le message auquel la personne répond, souvent
/// le nôtre, et ne dit pas sa langue. Le texte tiré du HTML n'a plus les marques `>` que `domain::quote` reconnaît.
fn before_quote(html: &str) -> &str {
    let cut = html.to_ascii_lowercase().find("<blockquote");
    cut.and_then(|at| html.get(..at)).unwrap_or(html)
}

fn header_values<'m>(message: &'m Message<'_>, name: &'m str) -> impl Iterator<Item = String> + 'm {
    message.headers().iter().filter(move |h| h.raw_name().eq_ignore_ascii_case(name)).map(|h| raw_text(h.raw_value()))
}

fn raw_text(value: &[u8]) -> String {
    let text = String::from_utf8_lossy(value);
    // Un caractère de plus que la limite : un en-tête trop long reste reconnaissable comme tel (`domain::auth`).
    bounded(text.replace(['\r', '\n'], " ").trim(), limits::AUTH_RESULTS_MAX_HEADER_BYTES + 1)
}

/// Au plus `max` caractères, sans octet NUL : PostgreSQL le refuse dans un `text`, et l'email d'un fidèle ne doit pas
/// disparaître pour cela (audit du 7 déc., S4). Tout texte venu du dehors passe ici.
pub(crate) fn bounded(text: &str, max: usize) -> String {
    text.chars().filter(|c| *c != '\0').take(max).collect()
}
