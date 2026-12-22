//! Codes de récupération (P0-T8b3b, SPEC F-AUTH-3) : `limits::RECOVERY_CODE_BYTES` octets d'aléa du système, affichés
//! en base32 par groupes de 4 ; seule leur empreinte va en base. Saisie normalisée (casse, espaces, tirets).

use std::fmt;

use data_encoding::BASE32_NOPAD;
use domain::limits;
use domain::ports::SecretRng;
use store::recovery::RecoveryCodeHash;

use crate::PublicOrigin;
use crate::os_rng::OsSecretRng;

type Code = [u8; limits::RECOVERY_CODE_BYTES];

/// Code affiché : base32 (RFC 4648, sans remplissage), groupes de 4 séparés par des tirets.
#[must_use]
pub fn format_code(code: &Code) -> String {
    let text = BASE32_NOPAD.encode(code);
    let groups: Vec<String> = text.as_bytes().chunks(4).map(|g| String::from_utf8_lossy(g).into_owned()).collect();
    groups.join("-")
}

/// Code saisi, après normalisation : casse ignorée, espaces et tirets retirés. `None` s'il n'a pas la forme exacte.
#[must_use]
pub fn parse_code(input: &str) -> Option<Code> {
    if input.len() > limits::RECOVERY_CODE_INPUT_MAX_BYTES {
        return None;
    }
    let text: String = input.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    BASE32_NOPAD.decode(text.to_ascii_uppercase().as_bytes()).ok()?.try_into().ok()
}

/// Série neuve : les codes à montrer une seule fois, et leurs empreintes à enregistrer.
pub struct RecoveryCodes {
    shown: Vec<String>,
    hashes: [RecoveryCodeHash; limits::RECOVERY_CODE_COUNT],
}

impl RecoveryCodes {
    /// `None` si l'aléa du système est indisponible.
    #[must_use]
    pub fn generate() -> Option<Self> {
        let mut raw = [[0; limits::RECOVERY_CODE_BYTES]; limits::RECOVERY_CODE_COUNT];
        for code in &mut raw {
            OsSecretRng.fill_secret(code).ok()?;
        }
        let shown = raw.iter().map(format_code).collect();
        Some(Self { shown, hashes: raw.map(|code| RecoveryCodeHash::of_code(&code)) })
    }

    #[must_use]
    pub fn shown(&self) -> &[String] {
        &self.shown
    }

    #[must_use]
    pub fn hashes(&self) -> &[RecoveryCodeHash; limits::RECOVERY_CODE_COUNT] {
        &self.hashes
    }
}

impl fmt::Debug for RecoveryCodes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RecoveryCodes(<masqués>)")
    }
}

/// Lien de remise à zéro d'un accès (`app agent-reset`) : la page de connexion, avec un code neuf après le `#`. Le
/// navigateur n'envoie jamais cette partie : ni journal d'accès, ni `Referer`. La page la met dans le champ du code ; la
/// personne saisit son adresse, que le lien ne porte pas.
pub struct AccessResetLink(String);

impl AccessResetLink {
    /// Le lien, à montrer une seule fois, et l'empreinte à enregistrer. `None` si l'aléa du système est indisponible.
    #[must_use]
    pub fn generate(origin: &PublicOrigin) -> Option<(Self, RecoveryCodeHash)> {
        let mut code: Code = [0; limits::RECOVERY_CODE_BYTES];
        OsSecretRng.fill_secret(&mut code).ok()?;
        let link = format!("{}/login#recovery={}", origin.as_str(), format_code(&code));
        Some((Self(link), RecoveryCodeHash::of_code(&code)))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for AccessResetLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccessResetLink(<masqué>)")
    }
}
