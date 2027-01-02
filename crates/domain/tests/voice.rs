//! P1-T25d (ADR 0021) : l'enregistrement reçu, et le texte entendu.

use domain::limits::{PAROLE_MAX_CHARS, VOICE_CLIP_MAX_BYTES};
use domain::voice::{Clip, ClipError, HeardError, heard};

/// Un son de `samples` mesures au niveau `level`.
fn wav(samples: usize, level: i16) -> Vec<u8> {
    let bytes = u32::try_from(samples * 2).unwrap_or(0);
    let mut wav = b"RIFF".to_vec();
    wav.extend((bytes + 36).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data");
    wav.extend(bytes.to_le_bytes());
    wav.extend(level.to_le_bytes().repeat(samples));
    wav
}

#[test]
fn ac_p1_t25_voice_clip_is_short_mono_and_audible() -> Result<(), ClipError> {
    let clip = Clip::parse(wav(16_000, 300))?;
    assert_eq!(clip.as_bytes(), wav(16_000, 300));
    assert_eq!(format!("{clip:?}"), "Clip { bytes: 32044 }", "la voix ne s'affiche jamais");
    // De 0,3 à 15 secondes, exactement ; en dessous du niveau, le micro est coupé. Le plus bas des niveaux se lit sans déborder.
    for good in [wav(4_800, 300), wav(240_000, 300), wav(4_800, -300), wav(4_800, i16::MIN)] {
        assert!(Clip::parse(good).is_ok());
    }
    assert_eq!(wav(240_000, 0).len(), VOICE_CLIP_MAX_BYTES);
    assert_eq!(Clip::parse(wav(240_001, 300)), Err(ClipError::TooLong));
    for silent in [wav(4_799, 300), wav(0, 0), wav(16_000, 299), wav(16_000, -299)] {
        assert_eq!(Clip::parse(silent), Err(ClipError::Silent));
    }
    Ok(())
}

#[test]
fn ac_p1_t25_voice_clip_of_another_form_is_refused() {
    let good = wav(16_000, 900);
    // Chaque octet de l'en-tête compte : forme, canal, cadence, longueurs.
    for at in 0..44 {
        let mut other = good.clone();
        if let Some(byte) = other.get_mut(at) {
            *byte ^= 1;
        }
        assert_eq!(Clip::parse(other), Err(ClipError::Format), "octet {at}");
    }
    let mut odd = good.clone();
    odd.push(0);
    for (at, step) in [(4, 1), (40, 1)] {
        if let Some(byte) = odd.get_mut(at) {
            *byte += step;
        }
    }
    for bad in [odd, good.into_iter().take(43).collect(), b"<html>".to_vec(), Vec::new()] {
        assert_eq!(Clip::parse(bad), Err(ClipError::Format));
    }
}

#[test]
fn ac_p1_t25_heard_text_is_one_line_or_nothing() {
    assert_eq!(heard(" Passe à\n Sârah.\u{0} "), Ok("Passe à Sârah".to_owned()));
    assert_eq!(heard("إحالة إلى سلمى"), Ok("إحالة إلى سلمى".to_owned()));
    for nothing in ["", " \n", "...", "[Musique]", "(bruit)", "* soupir *", "[ BLANK_AUDIO ]"] {
        assert_eq!(heard(nothing), Err(HeardError::Nothing), "{nothing:?}");
    }
    for words in ["[WS] 1010", "résoudre (vite)", "où est 1.5 ?"] {
        assert_eq!(heard(words).as_deref(), Ok(words));
    }
    for end in [".", "…", " !", ",", "،", "..."] {
        assert_eq!(heard(&format!("Ouvre la demande 1010{end}")).as_deref(), Ok("Ouvre la demande 1010"), "{end}");
    }
    assert!(heard(&"a".repeat(PAROLE_MAX_CHARS)).is_ok());
    assert_eq!(heard(&"a".repeat(PAROLE_MAX_CHARS + 1)), Err(HeardError::TooLong));
}
