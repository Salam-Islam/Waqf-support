//! AI §4 : la garde lit le message entier, jusqu'à `AI_REDACT_CHARS_CEILING`, même là où le modèle et le masque n'ont plus de place.
//! Phrases inventées.

use ai::context::Question;
use ai::guard::Reserved;
use ai::profile::Profile;
use domain::ai_topics::Topics;
use domain::limits::AI_REDACT_CHARS_CEILING;

/// Une panne racontée longuement, puis la vraie demande : au-delà de ce que le profil masque, elle va quand même à une personne.
#[test]
fn ac_p6_t5_subject_heard_past_what_the_profile_masks() -> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::local();
    let topics = Topics::parse("Dons : don")?;
    let start = "Mon écran est noir. ";
    for (end, expected) in [
        ("La musique est-elle haram ?", Reserved::Religious),
        ("À quelle heure est la prière ?", Reserved::PrayerTime),
        ("Je veux le compte de ma mosquée", Reserved::MosqueAccount),
        ("Où va mon don ?", Reserved::Topic),
    ] {
        for length in [profile.redact_max_chars() + 1, AI_REDACT_CHARS_CEILING] {
            let filler = length - start.chars().count() - end.chars().count() - 1;
            let long = format!("{start}{} {end}", "a ".repeat(filler).chars().take(filler).collect::<String>());
            assert_eq!(long.chars().count(), length);
            let question = Question::prepare(&profile, &long, &[])?;
            assert!(question.cut_short(), "le modèle n'en lira pas la fin");
            assert!(!question.masked().text().contains(end));
            assert_eq!(question.reserved_by(&topics), Some(expected), "{length} : {end}");
        }
    }
    // Une longue panne seule reste pour l'IA.
    let long = format!("{start}{}", "a ".repeat(profile.redact_max_chars()));
    assert_eq!(Question::prepare(&profile, &long, &[])?.reserved_by(&topics), None);
    Ok(())
}
