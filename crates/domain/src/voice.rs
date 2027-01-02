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
/// (« [Musique] »), n'est pas un mot entendu. Le point final que les modèles ajoutent s'en va : « 1010. » n'est pas un numéro. Un nombre
/// écrit par groupes de trois chiffres (« 10.482 ») est remis d'un bloc.
pub fn heard(text: &str) -> Result<String, HeardError> {
    let line = text.split(|c: char| c.is_whitespace() || c.is_control()).filter(|word| !word.is_empty());
    let line = line.collect::<Vec<_>>().join(" ");
    let noise = [('[', ']'), ('(', ')'), ('*', '*')];
    let noise = noise.iter().any(|(open, close)| line.starts_with(*open) && line.ends_with(*close));
    if noise || !line.chars().any(char::is_alphanumeric) {
        return Err(HeardError::Nothing);
    }
    let line = ungrouped(line.trim_end_matches(['.', '…', '!', ',', '،', ' ']));
    if line.chars().count() > PAROLE_MAX_CHARS { Err(HeardError::TooLong) } else { Ok(line) }
}

fn is_digit(c: char) -> bool {
    c.is_ascii_digit() || ('٠'..='٩').contains(&c) || ('۰'..='۹').contains(&c)
}

/// Ce qui peut séparer deux groupes de chiffres.
const MARKS: [char; 5] = ['.', ',', ' ', '٬', '،'];

/// « 10.482 », « 31 200 » et « 10,010 » deviennent 10482, 31200 et 10010 ; « 1.5 » et « 01 234 » restent.
fn ungrouped(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some((before, number)) = rest.find(is_digit).and_then(|at| rest.split_at_checked(at)) {
        out.push_str(before);
        // Les chiffres, et un signe seulement entre deux chiffres.
        let end = number
            .char_indices()
            .zip(number.chars().skip(1).map(Some).chain([None]))
            .find(|((_, c), next)| !(is_digit(*c) || MARKS.contains(c) && next.is_some_and(is_digit)))
            .map_or(number.len(), |((at, _), _)| at);
        let (written, after) = number.split_at_checked(end).unwrap_or((number, ""));
        if in_groups(written) {
            out.extend(written.chars().filter(|c| is_digit(*c)));
        } else {
            out.push_str(written);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Un à trois chiffres sans zéro devant, puis des groupes de trois, séparés partout par le même signe.
fn in_groups(number: &str) -> bool {
    let mut marks = number.chars().filter(|c| !is_digit(*c));
    let Some(mark) = marks.next() else { return false };
    let mut parts = number.split(mark).map(|part| part.chars().count());
    marks.all(|other| other == mark)
        && !number.starts_with(['0', '٠', '۰'])
        && parts.next().is_some_and(|head| head <= 3)
        && parts.all(|group| group == 3)
}
