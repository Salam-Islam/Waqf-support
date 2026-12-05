//! Adresse de réponse signée (EMAIL §3 étape 1, P1-T5a) : `support+r.<conv>.<mac>@<reply_domain>`. `conv` : l'identifiant
//! de la conversation en base 32 (26 caractères, minuscules) ; `mac` : les 50 premiers bits du HMAC-SHA256 de la
//! conversation, en base 32 (10 caractères). Le HMAC est un port (`ReplySigner`, décision D2) : le domaine ne fait pas de
//! cryptographie ; la clé ne le traverse jamais.

use crate::ids::ConversationId;
use crate::limits;
use crate::threading::TokenCheck;

/// `Sync` : le travailleur d'envoi garde le signataire à travers des attentes.
/// HMAC-SHA256 avec la clé de réponse (production : `reply-key`, dans le dossier des secrets).
pub trait ReplySigner: Sync {
    fn mac(&self, message: &[u8]) -> [u8; 32];
}

pub(crate) const CONV_CHARS: usize = 26;
const MAC_CHARS: usize = 10;
/// `r.` + conversation + `.` + MAC.
pub const REPLY_TAG_CHARS: usize = 2 + CONV_CHARS + 1 + MAC_CHARS;

/// `r.<conv>.<mac>`, à placer après le `+` de l'adresse de la boîte.
pub fn format_reply_tag(conversation: &ConversationId, signer: &dyn ReplySigner) -> String {
    let id = conversation.as_uuid().as_u128();
    format!("r.{}.{}", base32(id, CONV_CHARS), mac_text(id, signer))
}

/// La conversation d'une adresse de réponse au domaine `reply_domain`, si son MAC est valide pour l'une des clés
/// (la clé courante, puis la précédente pendant une rotation). Sinon `None` : on passe à l'étape suivante.
pub fn reply_conversation(address: &str, reply_domain: &str, signers: &[&dyn ReplySigner]) -> Option<ConversationId> {
    let (local, domain) = address.trim().rsplit_once('@')?;
    if !domain.eq_ignore_ascii_case(reply_domain) {
        return None;
    }
    parse_reply_tag(local.split_once('+')?.1, signers)
}

/// Jeton lu dans les destinataires d'un email reçu (P1-T5c2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecipientToken {
    /// Aucune adresse `+r.` à notre domaine de réponse.
    Absent,
    /// Seulement des adresses `+r.` au MAC faux.
    Invalid,
    Valid(ConversationId),
    /// Deux jetons valides pour deux conversations différentes : ignorés.
    Conflict,
}

impl RecipientToken {
    /// Pour `resolve_thread` : un jeton faux ou en conflit ne rattache rien, on passe aux `Message-ID`.
    pub fn check(self) -> TokenCheck {
        match self {
            Self::Valid(id) => TokenCheck::Valid(id),
            Self::Absent => TokenCheck::Absent,
            Self::Invalid | Self::Conflict => TokenCheck::Invalid,
        }
    }
}

/// Le jeton des destinataires (`Delivered-To`, posé par notre serveur, puis `To`, puis `Cc`), sur au plus
/// `REPLY_TOKEN_MAX_ADDRESSES` adresses. Un jeton valide l'emporte sur un faux ; deux valides différents s'annulent.
pub fn recipients_token(recipients: &[String], reply_domain: &str, signers: &[&dyn ReplySigner]) -> RecipientToken {
    let mut found = RecipientToken::Absent;
    for address in recipients.iter().take(limits::REPLY_TOKEN_MAX_ADDRESSES) {
        let Some(tag) = reply_tag(address, reply_domain) else { continue };
        match (parse_reply_tag(&tag, signers), found) {
            (Some(id), RecipientToken::Valid(seen)) if seen != id => return RecipientToken::Conflict,
            (Some(id), _) => found = RecipientToken::Valid(id),
            (None, RecipientToken::Absent) => found = RecipientToken::Invalid,
            (None, _) => {}
        }
    }
    found
}

/// La partie après le `+` d'une adresse à `reply_domain`, si elle commence par `r.` (casse ignorée).
fn reply_tag(address: &str, reply_domain: &str) -> Option<String> {
    let (local, domain) = address.trim().trim_matches(['<', '>']).rsplit_once('@')?;
    let tag = local.split_once('+')?.1;
    let looks_like = tag.get(..2).is_some_and(|start| start.eq_ignore_ascii_case("r."));
    (domain.eq_ignore_ascii_case(reply_domain) && looks_like).then(|| tag.to_owned())
}

/// `r.<conv>.<mac>` seul (casse ignorée) ; `None` pour toute autre chaîne (preuve K6).
pub fn parse_reply_tag(tag: &str, signers: &[&dyn ReplySigner]) -> Option<ConversationId> {
    if tag.len() != REPLY_TAG_CHARS {
        return None;
    }
    let tag = tag.to_ascii_lowercase();
    let rest = tag.strip_prefix("r.")?;
    let (conv, mac) = rest.split_once('.')?;
    let id = decode_base32(conv.as_bytes())?;
    let valid = signers.iter().any(|signer| same(mac.as_bytes(), mac_text(id, *signer).as_bytes()));
    if !valid {
        return None;
    }
    ConversationId::from_uuid(uuid::Uuid::from_u128(id)).ok()
}

fn mac_text(id: u128, signer: &dyn ReplySigner) -> String {
    let mac = signer.mac(&id.to_be_bytes());
    let head: [u8; 8] = mac.first_chunk::<8>().copied().unwrap_or_default();
    base32(u128::from(u64::from_be_bytes(head) >> 14), MAC_CHARS)
}

/// `chars` chiffres en base 32 (`a`-`z`, `2`-`7`), poids fort d'abord.
fn base32(value: u128, chars: usize) -> String {
    let mut out = [0_u8; CONV_CHARS];
    let digits = out.get_mut(..chars).unwrap_or_default();
    base32_into(value, digits);
    String::from_utf8_lossy(digits).into_owned()
}

/// Remplit `out` (poids fort d'abord) ; forme sans allocation, pour la preuve K6.
pub(crate) fn base32_into(value: u128, out: &mut [u8]) {
    let mut rest = value;
    for slot in out.iter_mut().rev() {
        let digit = (rest & 31) as u8;
        *slot = if digit < 26 { b'a' + digit } else { b'2' + digit - 26 };
        rest >>= 5;
    }
}

/// Inverse de `base32` sur 26 chiffres ; `None` si un caractère est hors alphabet ou si la valeur dépasse 128 bits.
pub(crate) fn decode_base32(text: &[u8]) -> Option<u128> {
    if text.len() != CONV_CHARS {
        return None;
    }
    text.iter().copied().try_fold(0_u128, |acc, c| {
        let digit = match c {
            b'a'..=b'z' => c - b'a',
            b'2'..=b'7' => c - b'2' + 26,
            _ => return None,
        };
        acc.checked_mul(32)?.checked_add(u128::from(digit))
    })
}

/// Comparaison en temps constant de deux MAC de même longueur.
pub(crate) fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0_u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
