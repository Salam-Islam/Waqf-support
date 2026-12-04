//! Clés des adresses de réponse signées (P1-T5c2, EMAIL §3) : HMAC-SHA256, hors du domaine (port `ReplySigner`).
//! Secrets `reply_key` (signe et vérifie) et `reply_key_previous` (vérifie seulement, pendant une rotation), lus comme
//! ceux des boîtes : dans `$CREDENTIALS_DIRECTORY`, sans variable d'environnement, 64 caractères hexadécimaux exactement.

use std::fmt;
use std::io::ErrorKind;
use std::path::Path;

use domain::reply_token::ReplySigner;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::secret::{SecretRefError, read_file};

pub const REPLY_KEY: &str = "reply_key";
pub const REPLY_KEY_PREVIOUS: &str = "reply_key_previous";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReplyKeyError {
    #[error(transparent)]
    Secret(#[from] SecretRefError),
    #[error("secret « {0} » : 64 caractères hexadécimaux exigés")]
    NotHex(&'static str),
    #[error("secret « reply_key_previous » sans « reply_key »")]
    PreviousWithoutCurrent,
}

/// Une clé de 32 octets, prête pour le HMAC. Ni `Clone` ni `Display` ; `Debug` la masque.
pub struct ReplyKey(Hmac<Sha256>);

impl ReplyKey {
    /// Exactement 64 caractères hexadécimaux (32 octets), majuscules ou minuscules.
    pub fn from_hex(text: &[u8], name: &'static str) -> Result<Self, ReplyKeyError> {
        let mut key = [0_u8; 32];
        if text.len() != 64 {
            return Err(ReplyKeyError::NotHex(name));
        }
        for (byte, [high, low]) in key.iter_mut().zip(text.as_chunks::<2>().0) {
            *byte =
                hex_digit(*high).zip(hex_digit(*low)).map(|(h, l)| h << 4 | l).ok_or(ReplyKeyError::NotHex(name))?;
        }
        let mac = Hmac::<Sha256>::new_from_slice(&key).map_err(|_| ReplyKeyError::NotHex(name))?;
        key.fill(0);
        Ok(Self(mac))
    }
}

impl ReplySigner for ReplyKey {
    fn mac(&self, message: &[u8]) -> [u8; 32] {
        let mut mac = self.0.clone();
        mac.update(message);
        mac.finalize().into_bytes().into()
    }
}

impl fmt::Debug for ReplyKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ReplyKey(<masquée>)")
    }
}

/// La clé courante et, pendant une rotation, la précédente.
#[derive(Debug)]
pub struct ReplyKeys {
    current: ReplyKey,
    previous: Option<ReplyKey>,
}

impl ReplyKeys {
    pub fn new(current: ReplyKey, previous: Option<ReplyKey>) -> Self {
        Self { current, previous }
    }

    /// Lit les deux secrets ; `None` si `reply_key` n'existe pas (et `reply_key_previous` non plus).
    pub fn load(credentials_dir: &Path) -> Result<Option<Self>, ReplyKeyError> {
        let current = optional(credentials_dir, REPLY_KEY)?;
        let previous = optional(credentials_dir, REPLY_KEY_PREVIOUS)?;
        match (current, previous) {
            (None, None) => Ok(None),
            (None, Some(_)) => Err(ReplyKeyError::PreviousWithoutCurrent),
            (Some(current), previous) => Ok(Some(Self { current, previous })),
        }
    }

    /// Pour signer une adresse de réponse : la clé courante seulement, jamais la précédente.
    pub fn signer(&self) -> &dyn ReplySigner {
        &self.current
    }

    /// Pour vérifier un jeton reçu : la clé courante, puis la précédente.
    pub fn verifiers(&self) -> Vec<&dyn ReplySigner> {
        let mut all: Vec<&dyn ReplySigner> = vec![&self.current];
        if let Some(previous) = &self.previous {
            all.push(previous);
        }
        all
    }
}

/// Un chiffre hexadécimal (`from_str_radix` accepterait aussi un signe `+`).
fn hex_digit(c: u8) -> Option<u8> {
    char::from(c).to_digit(16).and_then(|d| u8::try_from(d).ok())
}

fn optional(dir: &Path, name: &'static str) -> Result<Option<ReplyKey>, ReplyKeyError> {
    let path = dir.join(name);
    if std::fs::symlink_metadata(&path).is_err_and(|e| e.kind() == ErrorKind::NotFound) {
        return Ok(None);
    }
    let secret = read_file(&path, name)?;
    ReplyKey::from_hex(secret.expose(), name).map(Some)
}
