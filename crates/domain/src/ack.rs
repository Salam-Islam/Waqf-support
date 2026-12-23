//! Accusé de réception automatique (P1-T16a, F-WIDGET-4, EMAIL §4.2) : qui peut en recevoir un. Fonction pure. Dans le doute,
//! rien ne part : un accusé de trop dérange une personne qui n'a rien demandé (adresse usurpée) ou fait une boucle ;
//! un accusé de moins ne perd rien, la demande est ouverte et l'équipe la voit.

use crate::auth::dmarc_aligned;
use crate::classify::{AutoAck, Category, effects};
use crate::parsed::ParsedEmail;
use crate::threading::{SenderCheck, ThreadDecision};
use crate::{EmailAddress, Timestamp, limits};

/// L'adresse à laquelle un accusé peut partir. Seules `ack_to` et `form_ack_to` la créent : aucune ligne d'accusé ne s'écrit sans ces règles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AckTo(EmailAddress);

impl AckTo {
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// Sans son étiquette (`support+r.x@…` devient `support@…`), pour reconnaître nos propres adresses.
    pub fn untagged(&self) -> String {
        match self.as_str().split_once('@') {
            Some((local, domain)) => format!("{}@{domain}", local.split('+').next().unwrap_or(local)),
            None => self.as_str().to_owned(),
        }
    }
}

/// Morceaux d'une adresse que personne ne lit, cherchés n'importe où dans la partie locale réduite à ses lettres et
/// chiffres (`no-reply`, `ne.pas.repondre` et `billing_noreply2` compris).
const UNATTENDED: [&str; 14] = [
    "noreply",
    "noresponse",
    "donotreply",
    "dontreply",
    "nepasrepondre",
    "pasdereponse",
    "noresponder",
    "naoresponder",
    "nonrispondere",
    "nichtantworten",
    "keineantwort",
    "mailerdaemon",
    "notification",
    "newsletter",
];

/// Adresses de service, comparées en entier (avant une étiquette `+…`) : un vrai nom peut en contenir une.
const SERVICE: [&str; 7] = ["postmaster", "bounce", "bounces", "daemon", "root", "listserv", "majordomo"];

fn unattended(address: &str) -> bool {
    let local = address.split('@').next().unwrap_or_default();
    let letters: String = local.chars().filter(char::is_ascii_alphanumeric).collect();
    let name = local.split('+').next().unwrap_or_default();
    UNATTENDED.iter().any(|part| letters.contains(part))
        || SERVICE.contains(&name)
        || name.starts_with("owner-")
        || name.ends_with("-request")
}

/// L'email refuse une réponse automatique (chemin de retour vide, RFC 3834 §2, ou en-tête d'Exchange), ou un serveur l'a
/// marqué indésirable : on ne sait pas lequel, donc cela ne classe pas la demande, mais suffit à se taire.
fn declines(email: &ParsedEmail) -> bool {
    email.classification_headers.iter().any(|(name, value)| match name.as_str() {
        "x-auto-response-suppress" => true,
        "return-path" => value.trim() == "<>",
        "x-spam-flag" | "x-spam-status" => value.trim().to_ascii_lowercase().starts_with("yes"),
        _ => false,
    })
}

/// Daté de `ACK_MAX_AGE` au plus, et pas du futur (à `ACK_CLOCK_SKEW` près). Une date absente ou illisible vaut « ancien ».
fn recent(email: &ParsedEmail, now: Timestamp) -> bool {
    let secs = |limit: std::time::Duration| i64::try_from(limit.as_secs()).unwrap_or(0);
    let now = now.as_unix_micros().div_euclid(1_000_000);
    let admitted = now.saturating_sub(secs(limits::ACK_MAX_AGE))..=now.saturating_add(secs(limits::ACK_CLOCK_SKEW));
    email.date.is_some_and(|date| admitted.contains(&date))
}

/// L'adresse à laquelle accuser réception de cet email, ou `None`. Il faut tout à la fois : une nouvelle demande (ou la
/// suite d'une demande fermée, écrite par son contact), un email écrit par une personne, récent, et la preuve que
/// l'adresse a bien écrit : DMARC `pass` du serveur de confiance pour le domaine du `From`. SPF seul ne suffit pas (il
/// juge l'enveloppe, pas le `From`), ni un verdict inconnu : on répondrait à une adresse usurpée.
pub fn ack_to(email: &ParsedEmail, category: Category, thread: &ThreadDecision, now: Timestamp) -> Option<AckTo> {
    let new = matches!(thread, ThreadDecision::New | ThreadDecision::NewLinked { sender: SenderCheck::Contact, .. });
    let allowed = new
        && effects(category).ack == AutoAck::Allowed
        && !email.is_suspicious()
        && dmarc_aligned(&email.auth, email.from.domain().as_deref())
        && !declines(email)
        && recent(email, now);
    let address = email.from.address.as_ref().filter(|address| allowed && !unattended(address.as_str()))?;
    Some(AckTo(address.clone()))
}

/// L'adresse tapée dans le formulaire de contact (P3-T1c), sauf si personne ne la lit. Rien ne prouve qu'elle est au
/// visiteur : l'accusé ne contient rien de lui, et `limits::WIDGET_ACK_*` bornent les envois.
pub fn form_ack_to(address: &EmailAddress) -> Option<AckTo> {
    (!unattended(address.as_str())).then(|| AckTo(address.clone()))
}
