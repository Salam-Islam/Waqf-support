//! Composition d'une réponse publique (EMAIL §4.1, P1-T9b1) : une fonction pure, sans réseau ni horloge (la date et
//! le `Message-ID` sont fournis). Tout texte venu d'un tiers (sujet, nom, identifiants, citation) est nettoyé avant
//! d'entrer dans un en-tête : aucun retour à la ligne, aucun contrôle bidirectionnel, jamais d'en-tête inventé.

use std::time::{Duration, UNIX_EPOCH};

use domain::canary::ProbeToken;
use domain::inbox::neutralize_bidi;
use domain::reply::ReplyBody;
use domain::reply_token::{ReplySigner, format_reply_tag};
use domain::richtext::{Block, Inline, Line, authored_blocks, authored_plain};
use domain::{ConversationId, EmailAddress, Locale, MessageId, Timestamp, limits};
use lettre::Message;
use lettre::message::header::{Header, HeaderName, HeaderValue};
use lettre::message::{Mailbox, MultiPart, SinglePart};

/// Marque affichée après le nom de l'agent et dans la signature.
const BRAND: &str = "Waqf Support";

/// Langue de l'email quand la conversation n'en a pas (la détection vient plus tard) : la même à l'envoi et dans
/// l'aperçu.
pub const DEFAULT_LOCALE: &str = "fr";

#[derive(Debug, thiserror::Error)]
pub enum ComposeError {
    #[error("adresse refusée par la construction MIME")]
    Address,
    #[error("date hors limites")]
    Time,
    #[error("construction MIME impossible")]
    Build,
}

/// Où le contact répond (EMAIL §3 et §4.1), d'après le réglage `plus_addressing` de la boîte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyAddress {
    /// `Reply-To: <boîte>+r.<conv>.<mac>@<reply_domain>` : la boîte accepte les adresses « + ».
    Signed,
    /// Aucun `Reply-To` : le contact répond à l'adresse de la boîte (`From`).
    Mailbox,
}

pub struct OutgoingReply<'a> {
    /// Adresse de la boîte : `From`, et partie locale de l'adresse de réponse.
    pub mailbox: &'a EmailAddress,
    pub reply_domain: &'a str,
    pub agent_name: &'a str,
    pub conversation: &'a ConversationId,
    /// Numéro affiché, par exemple `WS-1234`.
    pub number: &'a str,
    pub to: &'a EmailAddress,
    /// `Message-ID` : `<uuid@reply_domain>`, réservé avant la mise en file.
    pub message_id: &'a MessageId,
    /// Sujet d'origine de la conversation.
    pub subject: &'a str,
    /// `Message-ID` du dernier message du client.
    pub in_reply_to: Option<&'a str>,
    /// Chaîne `References` existante, du plus ancien au plus récent.
    pub references: &'a [String],
    pub locale: &'a Locale,
    pub body: &'a ReplyBody,
    /// Texte nouveau du dernier message du client.
    pub quoted: Option<&'a str>,
    pub reply_address: ReplyAddress,
    pub now: Timestamp,
}

/// Le message prêt à être remis au serveur SMTP (`DATA`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposedEmail {
    pub raw: Vec<u8>,
}

#[derive(Clone)]
struct WaqfLoop(String);

impl Header for WaqfLoop {
    fn name() -> HeaderName {
        HeaderName::new_from_ascii_str("X-Waqf-Loop")
    }
    fn parse(s: &str) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Ok(Self(s.to_owned()))
    }
    fn display(&self) -> HeaderValue {
        HeaderValue::new(Self::name(), self.0.clone())
    }
}

struct Texts {
    lang: &'static str,
    rtl: bool,
    closing: &'static str,
    quote_intro: &'static str,
    /// Rappel de fin de message : le numéro de la demande s'insère entre les deux morceaux.
    footer: (&'static str, &'static str),
}

fn texts(locale: &Locale) -> Texts {
    match locale.as_str() {
        "fr" => Texts {
            lang: "fr",
            rtl: false,
            closing: "Cordialement,",
            quote_intro: "Votre message :",
            footer: ("Pour nous répondre, répondez simplement à cet email. Référence de votre demande : ", "."),
        },
        "ar" => Texts {
            lang: "ar",
            rtl: true,
            closing: "مع أطيب التحيات،",
            quote_intro: "رسالتك:",
            footer: ("للرد علينا، يكفي الرد على هذه الرسالة. رقم طلبكم: ", "."),
        },
        _ => Texts {
            lang: "en",
            rtl: false,
            closing: "Kind regards,",
            quote_intro: "Your message:",
            footer: ("To reply, simply reply to this email. Your request reference: ", "."),
        },
    }
}

/// Une ligne : contrôles et marques bidirectionnelles retirés, espaces réduits, au plus `max` caractères.
fn one_line(text: &str, max: usize) -> String {
    neutralize_bidi(text).split_whitespace().collect::<Vec<_>>().join(" ").chars().take(max).collect()
}

/// `<…@…>` sans espace ni contrôle, sinon rien : un identifiant reçu ne devient jamais un en-tête brut.
fn message_id_of(text: &str) -> Option<&str> {
    let inner = text.strip_prefix('<')?.strip_suffix('>')?;
    let ok = !inner.is_empty()
        && inner.len() <= 200
        && inner.matches('@').count() == 1
        && inner.chars().all(|c| c.is_ascii_graphic() && !matches!(c, '<' | '>' | '(' | ')' | '"' | '\\'));
    ok.then_some(text)
}

/// `References` : la chaîne, puis le message du client ; au plus `REPLY_REFERENCES_MAX`, le premier et les derniers.
fn references_of(chain: &[String], in_reply_to: Option<&str>) -> Vec<String> {
    let mut ids: Vec<&str> = chain.iter().filter_map(|r| message_id_of(r)).collect();
    if let Some(last) = in_reply_to.filter(|last| ids.last() != Some(last)) {
        ids.push(last);
    }
    let max = limits::REPLY_REFERENCES_MAX;
    if ids.len() > max {
        let tail = ids.split_off(ids.len() - (max - 1));
        ids.truncate(1);
        ids.extend(tail);
    }
    ids.into_iter().map(str::to_owned).collect()
}

fn subject_of(subject: &str, number: &str) -> String {
    let mut text = one_line(subject, limits::REPLY_SUBJECT_MAX_CHARS * 2);
    let tag = format!("[{number}]");
    loop {
        let trimmed = text.trim();
        let stripped = trimmed
            .get(..3)
            .filter(|p| p.eq_ignore_ascii_case("re:"))
            .and_then(|_| trimmed.get(3..))
            .or_else(|| trimmed.strip_suffix(tag.as_str()));
        match stripped {
            Some(rest) => text = rest.trim().to_owned(),
            None => break,
        }
    }
    let text: String = text.chars().take(limits::REPLY_SUBJECT_MAX_CHARS).collect();
    format!("Re: {text} [{number}]")
}

/// Le dernier message du client, nettoyé et tronqué (le texte brut préfixe chaque ligne par `> `).
fn quote_of(quoted: &str) -> String {
    let clean: String = quoted
        .replace("\r\n", "\n")
        .chars()
        .filter(|c| *c == '\n' || !(c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')))
        .collect();
    let cut: String = clean.trim().chars().take(limits::REPLY_QUOTE_MAX_CHARS).collect();
    let more = if clean.trim().chars().count() > limits::REPLY_QUOTE_MAX_CHARS { "\n…" } else { "" };
    format!("{cut}{more}")
}

fn escape(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '&' => "&amp;".to_owned(),
            '<' => "&lt;".to_owned(),
            '>' => "&gt;".to_owned(),
            '"' => "&quot;".to_owned(),
            '\'' => "&#39;".to_owned(),
            c => c.to_string(),
        })
        .collect::<Vec<_>>()
        .concat()
}

fn paragraphs(text: &str) -> String {
    escape(text).replace('\n', "<br>\n")
}

/// Police du message : celles du système, aucune n'est téléchargée.
const FONT: &str = "font-family:-apple-system,'Segoe UI',Roboto,Arial,sans-serif";

/// Une ligne mise en forme : le texte est échappé, une adresse écrite par l'agent devient un lien vers elle-même,
/// `**texte**` du gras et `[libellé](adresse)` un lien qui montre son libellé (P1-T19c).
fn line_html(line: &Line) -> String {
    let part = |inline: &Inline| match inline {
        Inline::Text(text) => escape(text),
        // `dir="ltr"` : dans un message en arabe, l'adresse se lit dans l'ordre où elle est suivie.
        Inline::Link(url) => format!("<a href=\"{0}\" dir=\"ltr\" style=\"color:#2a3c9c\">{0}</a>", escape(url)),
        Inline::Bold(text) => format!("<strong>{}</strong>", escape(text)),
        // Le libellé a été écrit par l'agent et ne ressemble pas à une adresse (`domain::richtext`).
        Inline::Named { label, url } => {
            format!("<a href=\"{}\" style=\"color:#2a3c9c\">{}</a>", escape(url), escape(label))
        }
    };
    line.iter().map(part).collect::<Vec<_>>().concat()
}

/// Le texte de l'agent en paragraphes et en listes (`domain::richtext`).
fn body_html(text: &str, rtl: bool) -> String {
    let pad = if rtl { "0 24px 0 0" } else { "0 0 0 24px" };
    let items = |lines: &[Line]| {
        lines
            .iter()
            .map(|l| format!("<li style=\"margin:0 0 6px\">{}</li>\n", line_html(l)))
            .collect::<Vec<_>>()
            .concat()
    };
    let block = |block: &Block| match block {
        Block::Paragraph(lines) => {
            let lines: Vec<String> = lines.iter().map(line_html).collect();
            format!("<p style=\"margin:0 0 14px\">{}</p>\n", lines.join("<br>\n"))
        }
        Block::Bullets(lines) => format!("<ul style=\"margin:0 0 14px;padding:{pad}\">\n{}</ul>\n", items(lines)),
        Block::Numbered(lines) => format!("<ol style=\"margin:0 0 14px;padding:{pad}\">\n{}</ol>\n", items(lines)),
    };
    authored_blocks(text).iter().map(block).collect::<Vec<_>>().concat()
}

/// Le message HTML (EMAIL §4.1) : une carte de 600 px au plus, en tableaux et styles en ligne (seule mise en page lue
/// partout), sans image, sans script et sans ressource distante. La citation reste du texte échappé.
fn html_of(t: &Texts, agent: &str, number: &str, body: &str, quote: Option<&str>) -> String {
    let dir = if t.rtl { "rtl" } else { "ltr" };
    let align = if t.rtl { "right" } else { "left" };
    let initial =
        agent.chars().find(|c| c.is_alphanumeric()).map_or_else(|| "W".to_owned(), |c| c.to_uppercase().collect());
    let name =
        if agent.is_empty() { format!("{BRAND}</strong>") } else { format!("{}</strong><br>{BRAND}", escape(agent)) };
    let quote = quote.map_or_else(String::new, |q| {
        format!(
            "<p style=\"margin:20px 0 6px;font-size:13px;font-weight:bold;color:#5c5a54\">{}</p>\n<blockquote style=\"margin:0;padding:14px 16px;background:#f5f4f1;border-radius:8px;font-size:14px;line-height:1.55;color:#5c5a54\">{}</blockquote>\n",
            escape(t.quote_intro),
            paragraphs(q)
        )
    });
    format!(
        "<!DOCTYPE html>\n<html lang=\"{lang}\" dir=\"{dir}\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"></head><body dir=\"{dir}\" style=\"margin:0;padding:0;background:#efede8\">\n\
<table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" style=\"background:#efede8\"><tr><td align=\"center\" style=\"padding:24px 12px\">\n\
<table role=\"presentation\" dir=\"{dir}\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" style=\"max-width:600px;background:#ffffff;border-top:3px solid #2a3c9c;border-radius:10px\"><tr><td style=\"padding:24px 28px;{FONT};font-size:16px;line-height:1.6;color:#1b1a17;text-align:{align}\">\n\
<p style=\"margin:0 0 14px;font-size:13px;font-weight:bold;color:#2a3c9c\">{BRAND}</p>\n\
{body}<p style=\"margin:0 0 14px\">{closing}</p>\n\
<table role=\"presentation\" dir=\"{dir}\" cellpadding=\"0\" cellspacing=\"0\"><tr>\n\
<td width=\"40\" height=\"40\" align=\"center\" valign=\"middle\" style=\"background:#2a3c9c;border-radius:10px;{FONT};font-size:16px;font-weight:bold;color:#ffffff\">{initial}</td>\n\
<td style=\"padding:0 12px;{FONT};font-size:14px;line-height:1.4;color:#5c5a54;text-align:{align}\"><strong style=\"font-size:15px;color:#1b1a17\">{name}</td>\n\
</tr></table>\n\
{quote}<p style=\"margin:20px 0 0;font-size:13px;line-height:1.5;color:#5c5a54\">{before}<span dir=\"ltr\" style=\"white-space:nowrap\">{number}</span>{after}</p>\n\
</td></tr></table>\n\
</td></tr></table>\n</body></html>\n",
        lang = t.lang,
        body = body_html(body, t.rtl),
        closing = escape(t.closing),
        initial = escape(&initial),
        number = escape(number),
        before = escape(t.footer.0),
        after = escape(t.footer.1),
    )
}

/// Ce qu'il faut pour montrer l'email avant l'envoi (P1-T19c2) : ni adresse, ni clé, ni identifiant de message.
pub struct EmailPreview<'a> {
    pub locale: &'a Locale,
    pub agent_name: &'a str,
    /// Numéro affiché, par exemple `WS-1234`.
    pub number: &'a str,
    pub body: &'a ReplyBody,
    /// Texte nouveau du dernier message du client.
    pub quoted: Option<&'a str>,
}

/// La partie HTML de l'email, telle que `compose` l'envoie : `compose` passe par ici, les deux ne peuvent pas diverger.
#[must_use]
pub fn preview_html(preview: &EmailPreview<'_>) -> String {
    let agent = one_line(preview.agent_name, limits::AGENT_DISPLAY_NAME_MAX_CHARS);
    let number = one_line(preview.number, limits::REPLY_NUMBER_MAX_CHARS);
    let quote = preview.quoted.map(quote_of).filter(|q| !q.is_empty());
    html_of(&texts(preview.locale), &agent, &number, preview.body.as_str(), quote.as_deref())
}

pub fn compose(reply: &OutgoingReply<'_>, signer: &dyn ReplySigner) -> Result<ComposedEmail, ComposeError> {
    let t = texts(reply.locale);
    let agent = one_line(reply.agent_name, limits::AGENT_DISPLAY_NAME_MAX_CHARS);
    let number = one_line(reply.number, limits::REPLY_NUMBER_MAX_CHARS);
    let (local, _) = reply.mailbox.as_str().split_once('@').ok_or(ComposeError::Address)?;
    let address = |text: &str| text.parse().map_err(|_| ComposeError::Address);
    let from = Mailbox::new(Some(format!("{agent} — {BRAND}")), address(reply.mailbox.as_str())?);
    let reply_to = match reply.reply_address {
        ReplyAddress::Signed => {
            let tag = format_reply_tag(reply.conversation, signer);
            Some(Mailbox::new(None, address(&format!("{local}+{tag}@{}", reply.reply_domain))?))
        }
        ReplyAddress::Mailbox => {
            // Le domaine sert encore au `Message-ID` : un domaine invalide reste refusé, comme avec l'adresse signée.
            address(&format!("{local}@{}", reply.reply_domain))?;
            None
        }
    };
    let to = Mailbox::new(None, address(reply.to.as_str())?);
    let message_id = reply.message_id.to_string();
    let mac = signer.mac(format!("loop:{message_id}").as_bytes());
    let loop_tag: String = mac.iter().take(8).map(|b| format!("{b:02x}")).collect();
    let micros = u64::try_from(reply.now.as_unix_micros()).map_err(|_| ComposeError::Time)?;
    let date = UNIX_EPOCH.checked_add(Duration::from_micros(micros)).ok_or(ComposeError::Time)?;

    let signature = format!("{}\n{agent}\n{BRAND}", t.closing);
    let quote = reply.quoted.map(quote_of).filter(|q| !q.is_empty());
    let mut plain = format!("{}\n\n{signature}", authored_plain(reply.body.as_str()));
    if let Some(quote) = &quote {
        let prefixed: Vec<String> = quote.lines().map(|l| format!("> {l}")).collect();
        plain.push_str(&format!("\n\n{}\n{}", t.quote_intro, prefixed.join("\n")));
    }
    let html = preview_html(&EmailPreview {
        locale: reply.locale,
        agent_name: reply.agent_name,
        number: reply.number,
        body: reply.body,
        quoted: reply.quoted,
    });

    let mut builder = Message::builder().date(date).from(from);
    if let Some(reply_to) = reply_to {
        builder = builder.reply_to(reply_to);
    }
    builder = builder
        .to(to)
        .subject(subject_of(reply.subject, &number))
        .message_id(Some(format!("<{message_id}@{}>", reply.reply_domain)))
        .header(WaqfLoop(loop_tag));
    if let Some(id) = reply.in_reply_to.and_then(message_id_of) {
        builder = builder.in_reply_to(id.to_owned());
    }
    let references = references_of(reply.references, reply.in_reply_to.and_then(message_id_of));
    if !references.is_empty() {
        builder = builder.references(references.join(" "));
    }
    let boundary = format!("waqf-{}", message_id.replace('-', ""));
    let body = MultiPart::alternative()
        .boundary(boundary)
        .singlepart(SinglePart::plain(plain))
        .singlepart(SinglePart::html(html));
    let message = builder.multipart(body).map_err(|_| ComposeError::Build)?;
    Ok(ComposedEmail { raw: message.formatted() })
}

/// Corps d'une sonde : pour un humain qui ouvrirait la boîte à la main.
const PROBE_BODY: &str =
    "Sonde automatique de l'outil de support : elle vérifie que les emails arrivent. Ne pas répondre.\n";

/// L'email d'une sonde du canari (P2-T17) : la boîte s'écrit à elle-même. Le jeton est dans le sujet, seul en-tête lu
/// au retour ; `probe_id` (identifiant de la sonde en base, sans secret) fait le `Message-ID`. Aucun texte d'un tiers.
pub fn probe(
    mailbox: &EmailAddress,
    reply_domain: &str,
    probe_id: &str,
    token: &ProbeToken,
    now: Timestamp,
) -> Result<ComposedEmail, ComposeError> {
    let address = || mailbox.as_str().parse().map(|a| Mailbox::new(None, a)).map_err(|_| ComposeError::Address);
    let micros = u64::try_from(now.as_unix_micros()).map_err(|_| ComposeError::Time)?;
    let date = UNIX_EPOCH.checked_add(Duration::from_micros(micros)).ok_or(ComposeError::Time)?;
    let message = Message::builder()
        .date(date)
        .from(address()?)
        .to(address()?)
        .subject(token.subject())
        .message_id(Some(format!("<canari-{}@{reply_domain}>", one_line(probe_id, 36))))
        .singlepart(SinglePart::plain(PROBE_BODY.to_owned()))
        .map_err(|_| ComposeError::Build)?;
    Ok(ComposedEmail { raw: message.formatted() })
}
