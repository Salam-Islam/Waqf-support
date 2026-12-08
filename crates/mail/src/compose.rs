//! Composition d'une réponse publique (EMAIL §4.1, P1-T9b1) : une fonction pure, sans réseau ni horloge (la date et
//! le `Message-ID` sont fournis). Tout texte venu d'un tiers (sujet, nom, identifiants, citation) est nettoyé avant
//! d'entrer dans un en-tête : aucun retour à la ligne, aucun contrôle bidirectionnel, jamais d'en-tête inventé.

use std::time::{Duration, UNIX_EPOCH};

use domain::inbox::neutralize_bidi;
use domain::reply::ReplyBody;
use domain::reply_token::{ReplySigner, format_reply_tag};
use domain::{ConversationId, EmailAddress, Locale, MessageId, Timestamp, limits};
use lettre::Message;
use lettre::message::header::{Header, HeaderName, HeaderValue};
use lettre::message::{Mailbox, MultiPart, SinglePart};

/// Marque affichée après le nom de l'agent et dans la signature.
const BRAND: &str = "Waqf Support";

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
}

fn texts(locale: &Locale) -> Texts {
    match locale.as_str() {
        "fr" => Texts { lang: "fr", rtl: false, closing: "Cordialement,", quote_intro: "Votre message :" },
        "ar" => {
            Texts { lang: "ar", rtl: true, closing: "مع أطيب التحيات،", quote_intro: "رسالتك:" }
        }
        _ => Texts { lang: "en", rtl: false, closing: "Kind regards,", quote_intro: "Your message:" },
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

pub fn compose(reply: &OutgoingReply<'_>, signer: &dyn ReplySigner) -> Result<ComposedEmail, ComposeError> {
    let t = texts(reply.locale);
    let agent = one_line(reply.agent_name, limits::AGENT_DISPLAY_NAME_MAX_CHARS);
    let number = one_line(reply.number, 20);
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
    let mut plain = format!("{}\n\n{signature}", reply.body.as_str());
    let mut html = format!("<p>{}</p>\n<p>{}</p>\n", paragraphs(reply.body.as_str()), paragraphs(&signature));
    if let Some(quote) = &quote {
        let prefixed: Vec<String> = quote.lines().map(|l| format!("> {l}")).collect();
        plain.push_str(&format!("\n\n{}\n{}", t.quote_intro, prefixed.join("\n")));
        html.push_str(&format!("<p>{}</p>\n<blockquote>{}</blockquote>\n", escape(t.quote_intro), paragraphs(quote)));
    }
    let dir = if t.rtl { "rtl" } else { "ltr" };
    let html = format!(
        "<!DOCTYPE html>\n<html lang=\"{}\" dir=\"{dir}\"><head><meta charset=\"utf-8\"></head><body dir=\"{dir}\">\n{html}</body></html>\n",
        t.lang
    );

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
