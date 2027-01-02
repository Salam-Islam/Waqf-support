//! P1-T25d (ADR 0021) : l'enregistrement reçu, et le texte entendu.

use domain::limits::{PAROLE_MAX_CHARS, VOICE_CLIP_MAX_BYTES};
use domain::parole::interpret;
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

/// P1-T25e : un modèle écrit les grands nombres par groupes de trois chiffres (« 10.482 », « 31 200 »), qu'aucun numéro de demande ne porte.
#[test]
fn ac_p1_t25_a_number_heard_in_groups_is_one_number() {
    for (said, number) in [
        ("10.482", "10482"),
        ("31 200", "31200"),
        ("10,010", "10010"),
        ("1\u{202f}107", "1107"),
        ("40.718.", "40718"),
        ("١٥٬٠٦٣", "١٥٠٦٣"),
        ("۱۰،۴۸۲", "۱۰۴۸۲"),
        ("123.456.789", "123456789"),
        ("WS-10.482", "WS-10482"),
        ("10.482 et 31 200", "10482 et 31200"),
        ("10.482. Merci", "10482. Merci"),
    ] {
        assert_eq!(heard(&format!("Ouvre {said}")), Ok(format!("Ouvre {number}")), "{said}");
    }
    for kept in [
        "1.5",
        "10.48",
        "10.4821",
        "1234.567",
        "1234 567",
        "0.125",
        "01 234",
        "٠٫١٢٥",
        "٠ ١٢٣",
        "۰ ۱۲۳",
        "1-234",
        "12 h 300",
        "3 . 200",
        "1.234.5",
        "1.234.56",
        "1,234.567",
        "10 120 5",
        "2 1010",
        "1010 200 3",
    ] {
        assert_eq!(heard(&format!("Cherche {kept} ici")), Ok(format!("Cherche {kept} ici")), "{kept}");
    }
}

/// L'ordre entendu en groupes ouvre la demande.
#[test]
fn ac_p1_t25_a_request_heard_in_groups_is_found() -> Result<(), Box<dyn std::error::Error>> {
    for said in ["Ouvre la demande 10.482.", "Open request 10,482.", "افتح الطلب 10.482."] {
        assert_eq!(interpret(&heard(said)?), interpret("ouvre la demande 10482"), "{said}");
    }
    assert!(interpret("ouvre la demande 10482").is_ok());
    Ok(())
}
