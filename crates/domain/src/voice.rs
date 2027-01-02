//! Un ordre dit à voix haute (P1-T25d, ADR 0021) : l'enregistrement reçu de la page, puis le texte qu'un modèle en a tiré. La voix reste en
//! mémoire le temps de l'appel ; elle n'est ni gardée ni journalisée. Le texte suit ensuite le chemin d'un ordre tapé.

use std::fmt;

use crate::limits::{
    PAROLE_MAX_CHARS, VOICE_CLIP_MAX_BYTES, VOICE_CLIP_MIN_BYTES, VOICE_HEADER_BYTES, VOICE_SAMPLES_PER_SEC,
    VOICE_SILENCE_PEAK,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ClipError {
    #[error("enregistrement illisible : WAV 16 bits, un canal, 16 kHz")]
    Format,
    #[error("enregistrement trop long")]
    TooLong,
    #[error("rien à entendre")]
    Silent,
}

/// Un enregistrement WAV de la forme que tous les serveurs acceptent sans conversion, assez long et pas muet.
#[derive(Clone, PartialEq, Eq)]
pub struct Clip(Vec<u8>);

/// La voix n'apparaît jamais.
impl fmt::Debug for Clip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Clip").field("bytes", &self.0.len()).finish()
    }
}

impl Clip {
    pub fn parse(wav: Vec<u8>) -> Result<Self, ClipError> {
        if wav.len() > VOICE_CLIP_MAX_BYTES {
            return Err(ClipError::TooLong);
        }
        let (head, sound) = wav.split_at_checked(VOICE_HEADER_BYTES).ok_or(ClipError::Format)?;
        if header(sound.len()).as_deref() != Some(head) || sound.len() % 2 != 0 {
            return Err(ClipError::Format);
        }
        let (levels, _) = sound.as_chunks::<2>();
        let peak = levels.iter().map(|level| i16::from_le_bytes(*level).unsigned_abs()).max().unwrap_or(0);
        if wav.len() < VOICE_CLIP_MIN_BYTES || peak < VOICE_SILENCE_PEAK {
            return Err(ClipError::Silent);
        }
        Ok(Self(wav))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// Le seul en-tête admis devant `sound` octets de son.
fn header(sound: usize) -> Option<Vec<u8>> {
    let sound = u32::try_from(sound).ok()?;
    let mut head = Vec::with_capacity(VOICE_HEADER_BYTES);
    head.extend(b"RIFF");
    head.extend(sound.checked_add(36)?.to_le_bytes());
    head.extend(b"WAVEfmt ");
    head.extend(16_u32.to_le_bytes());
    head.extend([1, 0, 1, 0]); // sans compression, un canal
    head.extend(VOICE_SAMPLES_PER_SEC.to_le_bytes());
    head.extend((VOICE_SAMPLES_PER_SEC * 2).to_le_bytes());
    head.extend([2, 0, 16, 0]); // deux octets par mesure
    head.extend(b"data");
    head.extend(sound.to_le_bytes());
    Some(head)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum HeardError {
    #[error("aucun mot entendu")]
    Nothing,
    #[error("phrase trop longue pour un ordre")]
    TooLong,
}

/// Le texte rendu par le modèle, sur une ligne, prêt pour le champ de « Demander ». Un signe seul, ou un bruit décrit entre crochets
/// (« [Musique] »), n'est pas un mot entendu. Le point final que les modèles ajoutent s'en va : « 1010. » n'est pas un numéro.
pub fn heard(text: &str) -> Result<String, HeardError> {
    let line = text.split(|c: char| c.is_whitespace() || c.is_control()).filter(|word| !word.is_empty());
    let line = line.collect::<Vec<_>>().join(" ");
    let noise = [('[', ']'), ('(', ')'), ('*', '*')];
    let noise = noise.iter().any(|(open, close)| line.starts_with(*open) && line.ends_with(*close));
    if noise || !line.chars().any(char::is_alphanumeric) {
        return Err(HeardError::Nothing);
    }
    let line = line.trim_end_matches(['.', '…', '!', ',', '،', ' ']).to_owned();
    if line.chars().count() > PAROLE_MAX_CHARS { Err(HeardError::TooLong) } else { Ok(line) }
}
