//! Preuve de travail du formulaire de contact (SPEC F-WIDGET-6, P3-T1a), sans service tiers. Le serveur donne un défi
//! signé, sans rien garder en mémoire ; le navigateur cherche un nombre tel que `SHA-256("<défi>.<nombre>")` commence par
//! `bits` bits nuls ; le serveur vérifie en un HMAC et un hachage. Un défi vit `WIDGET_POW_VALIDITY` et ne sert qu'une
//! fois : son `nonce` est inscrit en base dans la transaction de la demande (`store::contact_form::spend`).
//!
//! Limite connue : la preuve rend l'envoi en masse coûteux depuis un navigateur, pas pour un attaquant équipé. Les limites
//! de débit restent la vraie barrière.
//!
//! Défi : `v1.<aléa>.<échéance en µs UTC>.<bits>.<signature>`. La signature couvre tout ce qui la précède.

use crate::limits;
use crate::reply_token::same;
use crate::timestamp::{Timestamp, TimestampError};

const FORMAT: &str = "v1";
const MAC_BYTES: usize = 16;

/// HMAC-SHA256 avec la clé des défis, et SHA-256. Un port : le domaine ne fait pas de cryptographie, la clé ne le
/// traverse jamais. Production : `web::contact_challenge::ChallengeKey`.
pub trait ChallengeCrypto {
    fn mac(&self, message: &[u8]) -> [u8; 32];
    fn sha256(&self, data: &[u8]) -> [u8; 32];
}

/// Bits nuls exigés, de `WIDGET_POW_MIN_BITS` à `WIDGET_POW_MAX_BITS` ; `WIDGET_POW_BITS` sans réglage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Difficulty(u32);

impl Difficulty {
    pub fn parse(bits: u32) -> Option<Self> {
        (limits::WIDGET_POW_MIN_BITS..=limits::WIDGET_POW_MAX_BITS).contains(&bits).then_some(Self(bits))
    }

    pub fn bits(self) -> u32 {
        self.0
    }
}

impl Default for Difficulty {
    fn default() -> Self {
        Self(limits::WIDGET_POW_BITS)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ProofError {
    /// Défi absent, modifié ou signé par une autre clé, ou solution mal écrite.
    #[error("preuve de travail invalide")]
    Invalid,
    #[error("preuve de travail insuffisante")]
    Unsolved,
}

/// Défi signé par nous et résolu. Seul [`verify`] en crée. Restent à vérifier son échéance et qu'il n'a pas déjà servi :
/// `store::contact_form::spend` fait les deux, après avoir cherché une réponse déjà donnée (relance honnête d'une demande
/// créée, dont le défi a pu expirer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SolvedChallenge {
    nonce: [u8; 16],
    expires_at: Timestamp,
}

impl SolvedChallenge {
    pub fn nonce(&self) -> &[u8; 16] {
        &self.nonce
    }

    pub fn expires_at(&self) -> Timestamp {
        self.expires_at
    }

    /// Avant l'échéance. Plus loin que la durée de vie : horloge reculée depuis l'émission, refusé aussi (un défi ne vit
    /// jamais plus longtemps).
    pub fn is_fresh(&self, now: Timestamp) -> bool {
        let left = self.expires_at.duration_since(now).unwrap_or_default();
        !left.is_zero() && left <= limits::WIDGET_POW_VALIDITY
    }

    /// Une réponse donnée à une demande qui portait ce défi peut-elle encore exister ? Non s'il vient du futur, ou si
    /// `IDEMPOTENCY_KEEP` a passé depuis son échéance : à refuser sans consulter la base, sinon un défi résolu une seule
    /// fois ouvrirait des transactions pour toujours.
    pub fn may_be_replayed(&self, now: Timestamp) -> bool {
        self.is_fresh(now) || now.duration_since(self.expires_at).is_some_and(|age| age < limits::IDEMPOTENCY_KEEP)
    }
}

/// Nouveau défi. `nonce` : 128 bits tirés d'un `SecretRng` par l'appelant, jamais réutilisés.
pub fn issue(
    nonce: [u8; 16],
    difficulty: Difficulty,
    now: Timestamp,
    crypto: &dyn ChallengeCrypto,
) -> Result<String, TimestampError> {
    let expires = now.checked_add(limits::WIDGET_POW_VALIDITY)?.as_unix_micros();
    let payload = format!("{FORMAT}.{:032x}.{expires}.{}", u128::from_be_bytes(nonce), difficulty.bits());
    let mac = mac_text(&payload, crypto);
    Ok(format!("{payload}.{mac}"))
}

/// Vérifie la signature d'abord : rien n'est lu d'un défi que nous n'avons pas écrit. Ne juge pas l'échéance.
pub fn verify(challenge: &str, solution: &str, crypto: &dyn ChallengeCrypto) -> Result<SolvedChallenge, ProofError> {
    let solution_ok = (1..=limits::WIDGET_POW_SOLUTION_MAX_BYTES).contains(&solution.len())
        && solution.bytes().all(|b| b.is_ascii_digit());
    if challenge.len() > limits::WIDGET_POW_CHALLENGE_MAX_BYTES || !solution_ok {
        return Err(ProofError::Invalid);
    }
    let (payload, mac) = challenge.rsplit_once('.').ok_or(ProofError::Invalid)?;
    if !same(mac.as_bytes(), mac_text(payload, crypto).as_bytes()) {
        return Err(ProofError::Invalid);
    }
    let (solved, difficulty) = read(payload).ok_or(ProofError::Invalid)?;
    let hash = crypto.sha256(format!("{challenge}.{solution}").as_bytes());
    let head = u32::from_be_bytes(hash.first_chunk().copied().unwrap_or([0xff; 4]));
    if head.leading_zeros() < difficulty.bits() {
        return Err(ProofError::Unsolved);
    }
    Ok(solved)
}

fn read(payload: &str) -> Option<(SolvedChallenge, Difficulty)> {
    let mut fields = payload.split('.');
    let (FORMAT, nonce, expires, bits, None) =
        (fields.next()?, fields.next()?, fields.next()?, fields.next()?, fields.next())
    else {
        return None;
    };
    let nonce = u128::from_str_radix(nonce, 16).ok()?.to_be_bytes();
    let expires_at = Timestamp::from_unix_micros(expires.parse().ok()?).ok()?;
    Some((SolvedChallenge { nonce, expires_at }, Difficulty::parse(bits.parse().ok()?)?))
}

/// 128 premiers bits du HMAC, en hexadécimal.
fn mac_text(payload: &str, crypto: &dyn ChallengeCrypto) -> String {
    crypto
        .mac(payload.as_bytes())
        .iter()
        .take(MAC_BYTES)
        .fold(String::new(), |text, byte| text + &format!("{byte:02x}"))
}
