//! Profils de modèle (P6-T9a, ADR 0025 §1) : valeurs du profil local, plafonds, et ce qu'un gros profil assemble.
//! Données fictives.

use std::time::{Duration, Instant};

use ai::llm::{ChatRequest, LlmError, Reasoning};
use ai::profile::{Hosting, Profile, ProfileError};
use ai::redact::{redact, redact_all};
use domain::limits;

type R = Result<(), Box<dyn std::error::Error>>;

fn large() -> Result<Profile, ProfileError> {
    Profile::new("gros", Hosting::Local, 200_000, 16_000, Duration::from_secs(20))
}

#[test]
fn ac_p6_t9_local_profile_values() -> R {
    let local = Profile::local();
    assert_eq!((local.name(), local.hosting()), ("local", Hosting::Local));
    assert_eq!((local.context_tokens(), local.output_tokens()), (24_000, 3_000));
    assert_eq!(local.timeout(), Duration::from_mins(10));
    assert_eq!(local.input_tokens(), 18_000);
    assert_eq!(local.request_max_chars(), 54_000);
    assert_eq!(local.question_max_bytes(), 2_000);
    assert_eq!(local.redact_max_chars(), 8_000);
    assert_eq!(local.summary_max_chars(), 40_500);
    assert_eq!(local.translation_max_bytes(), 6_000);
    // Les mêmes bornes à l'usage.
    redact(&local, &"a".repeat(8_000), &[])?;
    assert_eq!(redact(&local, &"a".repeat(8_001), &[]), Err(LlmError::RequestTooLarge));
    let data = redact(&local, "", &[])?;
    let new = |chars, output| ChatRequest::new(&local, &"a".repeat(chars), &data, output, Reasoning::On).map(|_| ());
    assert_eq!(new(54_000, 3_000), Ok(()));
    assert_eq!(new(54_001, 1), Err(LlmError::RequestTooLarge));
    Ok(())
}

#[test]
fn ac_p6_t9_profile_over_the_ceiling_refused() -> R {
    let minute = Duration::from_mins(1);
    let new =
        |name: &str, context, output, timeout| Profile::new(name, Hosting::Local, context, output, timeout).map(|_| ());
    assert_eq!(new("p", 200_000, 16_000, Duration::from_mins(10)), Ok(()));
    assert_eq!(new("p", 200_001, 16_000, minute), Err(ProfileError::Context));
    assert_eq!(new("p", 200_000, 16_001, minute), Err(ProfileError::Output));
    assert_eq!(new("p", 16_000, 0, minute), Err(ProfileError::Output));
    assert_eq!(new("p", 16_000, 3_000, Duration::ZERO), Err(ProfileError::Timeout));
    assert_eq!(new("p", 16_000, 3_000, Duration::from_mins(10) + Duration::from_nanos(1)), Err(ProfileError::Timeout));
    // La sortie laisse au moins 10 000 jetons d'entrée, marge d'un huitième retirée : 16 000 − 2 000 − 4 000.
    assert_eq!(new("p", 16_000, 4_000, minute), Ok(()));
    // Là, c'est l'entrée qui borne un texte à traduire (la moitié de ses jetons), plus la sortie.
    assert_eq!(Profile::new("p", Hosting::Local, 16_000, 4_000, minute)?.translation_max_bytes(), 5_000);
    assert_eq!(new("p", 16_000, 4_001, minute), Err(ProfileError::NoRoomForInput));
    assert_eq!(new("p", 16_000, 15_000, minute), Err(ProfileError::NoRoomForInput));
    assert_eq!(new("p", 0, 1, minute), Err(ProfileError::NoRoomForInput));
    assert_eq!(new(&"é".repeat(40), 16_000, 3_000, minute), Ok(()));
    for name in ["", "a\nb", &"é".repeat(41)] {
        assert_eq!(new(name, 16_000, 3_000, minute), Err(ProfileError::Name), "{name:?}");
    }
    // Au plafond, le masquage reste borné ; la sortie demandée reste celle du profil.
    let large = large()?;
    assert_eq!((large.request_max_chars(), large.question_max_bytes()), (477_000, 17_666));
    assert_eq!(large.redact_max_chars(), 70_664);
    let data = redact(&large, "", &[])?;
    let request = ChatRequest::new(&large, "c", &data, u32::MAX, Reasoning::Off)?;
    assert!(format!("{request:?}").contains("max_output_tokens: 16000"), "{request:?}");
    Ok(())
}

/// Le masquage au plafond : 200 000 caractères hostiles, en messages, temps borné même en build de debug.
#[test]
fn ac_p6_t9_masking_bounded_at_the_ceiling() -> R {
    let large = large()?;
    let max = large.redact_max_chars();
    // Les formes les plus lentes mesurées sur 23 (0,23 s chacune au plus en release, 1,6 s en debug).
    let pieces = ["Mme Ab ", "1 a ", "1 ", "12 rue ", "12:30 "];
    for piece in pieces {
        let text = piece.repeat(max / piece.chars().count());
        let start = Instant::now();
        redact(&large, &text, &[])?;
        let spent = start.elapsed();
        assert!(spent < Duration::from_secs(20), "{piece:?} : {spent:?}");
    }
    // Cinquante noms appris puis cherchés partout.
    let name = |n: usize| {
        let letter = |n: usize| char::from(b'a' + u8::try_from(n % 26).unwrap_or(0));
        format!("X{}{}", letter(n / 26), letter(n))
    };
    let mut text: String = (0..limits::AI_REDACT_LEARNED_MAX).map(|n| format!("Mme {} ", name(n))).collect();
    text.push_str(&"mot ".repeat((max - text.len()) / 4));
    let start = Instant::now();
    let masked = redact_all(&large, &[&text], &[])?;
    let draft = masked.first().map_or("", |m| m.text()).to_owned();
    assert!(masked.first().is_some_and(|m| m.restore(&draft).is_ok()));
    assert!(start.elapsed() < Duration::from_secs(20), "{:?}", start.elapsed());
    Ok(())
}
