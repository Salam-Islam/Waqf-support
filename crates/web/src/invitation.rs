//! Jeton d'une invitation d'agent (P0-T8a) : 256 bits d'aléa secret du système, transmis dans le lien d'invitation.
//! Seule son empreinte SHA-256 est enregistrée (INV-9) : la base seule ne permet pas de fabriquer un lien valide.

use std::fmt;

use data_encoding::BASE64URL_NOPAD;
use domain::ports::{SecretRng, SecretRngError};
use store::invitations::TokenHash;

use crate::os_rng::OsSecretRng;

const TOKEN_BYTES: usize = 32;
/// Longueur du jeton encodé : 32 octets en base64url sans remplissage.
const TOKEN_CHARS: usize = 43;

/// Jeton en base64url sans remplissage (43 caractères), à placer dans le lien envoyé à la personne invitée.
pub struct InvitationToken(String);

impl InvitationToken {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for InvitationToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("InvitationToken(<masqué>)")
    }
}

/// Tire un jeton neuf. Renvoie le jeton (pour le lien) et son empreinte (pour la base).
pub fn new_invitation_token() -> Result<(InvitationToken, TokenHash), SecretRngError> {
    let mut raw = [0; TOKEN_BYTES];
    OsSecretRng.fill_secret(&mut raw)?;
    Ok((InvitationToken(BASE64URL_NOPAD.encode(&raw)), TokenHash::of_token(&raw)))
}

/// Empreinte du jeton lu dans un lien, ou `None` s'il n'a pas la forme exacte d'un jeton (longueur vérifiée avant décodage).
#[must_use]
pub fn invitation_token_hash(text: &str) -> Option<TokenHash> {
    if text.len() != TOKEN_CHARS {
        return None;
    }
    let raw: [u8; TOKEN_BYTES] = BASE64URL_NOPAD.decode(text.as_bytes()).ok()?.try_into().ok()?;
    Some(TokenHash::of_token(&raw))
}
