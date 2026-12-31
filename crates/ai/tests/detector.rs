//! Second filet (P6-T9e2, ADR 0025 §3) : ce que le détecteur trouve est masqué, un doute ou une panne ne laisse rien
//! passer, et un modèle externe exige la preuve de la relecture. Données fictives.

use std::future::{Future, ready};
use std::ops::Range;
use std::time::{Duration, Instant};

use ai::context::{ContextError, Instructions, Question};
use ai::detector::{Category, Detection, Detector, DetectorError, redact_checked};
use ai::form::{Choices, Form};
use ai::llm::{ChatRequest, LlmClient, LlmError, Reasoning};
use ai::openai::{Dialect, Endpoint, OpenAiCompatible, Reach, Relay};
use ai::personal::Known;
use ai::profile::{Hosting, Profile, ProfileError};
use ai::redact::{redact, redact_all};
use ai::scripted::ScriptedDetector;
use domain::limits;
use proptest::prelude::*;

type R = Result<(), Box<dyn std::error::Error>>;
type Words = &'static [(&'static str, Category)];
type Reply = Result<Vec<Detection>, DetectorError>;

/// Détecteur de test : ces mots, partout où ils sont écrits ainsi.
struct Finder(Words);

impl Detector for Finder {
    fn detect(&self, text: &str) -> impl Future<Output = Result<Vec<Detection>, DetectorError>> + Send {
        let found = |&(word, category): &(&'static str, Category)| {
            text.match_indices(word)
                .map(|(at, _)| Detection { category, bytes: at..at + word.len() })
                .collect::<Vec<_>>()
        };
        ready(Ok(self.0.iter().flat_map(found).collect()))
    }
}

fn at(category: Category, bytes: Range<usize>) -> Detection {
    Detection { category, bytes }
}

fn external() -> Result<Profile, ProfileError> {
    Profile::new("gros", Hosting::External, 200_000, 16_000, Duration::from_secs(20))
}

async fn masked(inputs: &[&str], detector: &impl Detector) -> Result<Vec<String>, DetectorError> {
    let masked = redact_checked(&Profile::local(), inputs, &[], detector).await?;
    for (one, input) in masked.iter().zip(inputs) {
        assert_eq!(one.restore(one.text()).as_deref(), Ok(*input), "retour exact");
    }
    Ok(masked.iter().map(|one| one.text().to_owned()).collect())
}

#[tokio::test]
async fn ac_p6_t9_detected_value_is_masked() -> R {
    use Category::{Address, Other, Person};
    let cases: [(&[&str], Words, &[&str]); 12] = [
        // Un nom que les règles oublient ; même valeur, même repère dans toute la conversation, quelle que soit la casse.
        (
            &["J'ai vu Karim hier", "karim dit que Karim, a@example.org"],
            &[("Karim", Person)],
            &["J'ai vu [PERSONNE_1] hier", "[PERSONNE_2] dit que [PERSONNE_1], [EMAIL_1]"],
        ),
        (&["Karim et Karim"], &[("Karim", Person)], &["[PERSONNE_1] et [PERSONNE_1]"]),
        // Nom entier trouvé : ses mots à majuscule sont cherchés seuls, comme un nom annoncé.
        (
            &["vu Karim Exemple", "Exemple, un exemple"],
            &[("Karim Exemple", Person)],
            &["vu [PERSONNE_1]", "[PERSONNE_2], un exemple"],
        ),
        // Genre écrit que les règles n'annonçaient pas.
        (&["madame karim", "karim"], &[("karim", Person)], &["madame [FEMME_1]", "[FEMME_1]"]),
        // Un morceau de mot masque le mot entier ; blancs et ponctuation du bord restent.
        (&["vu Karim, là"], &[("Kar", Person)], &["vu [PERSONNE_1], là"]),
        (&["vu Karim, là"], &[("rim, ", Person)], &["vu [PERSONNE_1], là"]),
        // Adresse, et autre donnée (même repère que les textes en forme de repère) avec sa ponctuation.
        (&["au Quai Vert 7."], &[("Quai Vert 7.", Address)], &["au [ADR_1]."]),
        (
            &["TEL_1 ali [at] example, x!y!"],
            &[("ali [at] example", Other), (" x!y!", Other)],
            &["[TXT_1] [TXT_2], [TXT_3]"],
        ),
        (&["code x!y"], &[("x!", Other)], &["code [TXT_1]"]),
        // Une place qui couvre un repère ne masque que le reste.
        (
            &["Karim a@example.org Lina."],
            &[("Karim [EMAIL_1] Lina", Person)],
            &["[PERSONNE_1] [EMAIL_1] [PERSONNE_2]."],
        ),
        // Une valeur trouvée ne coupe pas un numéro que les règles masquent.
        (&["salle 12 est le 06 12 34 56 78"], &[("12", Other)], &["salle [TXT_1] est le [TEL_1]"]),
        // Rien trouvé que des repères et de la ponctuation : le masque des règles.
        (&["a@example.org !"], &[("[EMAIL_1] !", Other)], &["[EMAIL_1] !"]),
    ];
    for (inputs, finds, expected) in cases {
        assert_eq!(masked(inputs, &Finder(finds)).await?, expected, "{inputs:?}");
    }
    // Premier filet plein, second vide : une seule lecture ; sinon tout est relu une fois, déjà masqué.
    let quiet = ScriptedDetector::new(vec![Ok(vec![]), Ok(vec![])]);
    masked(&["a@example.org", "b"], &quiet).await?;
    assert_eq!(quiet.texts(), ["[EMAIL_1]", "b"]);
    let once = ScriptedDetector::new(vec![Ok(vec![at(Person, 0..5)]), Ok(vec![]), Ok(vec![]), Ok(vec![])]);
    masked(&["Karim", "b"], &once).await?;
    assert_eq!(once.texts(), ["Karim", "b", "[PERSONNE_1]", "b"]);
    // Arabe : le mot entier, et ailleurs le nom sans sa conjonction, que le détecteur n'y a pas vu.
    let detector = ScriptedDetector::new(vec![Ok(vec![at(Person, 11..19)]), Ok(vec![]), Ok(vec![]), Ok(vec![])]);
    assert_eq!(masked(&["رأيت وكريم", "كريم هنا"], &detector).await?, ["رأيت [PERSONNE_1]", "[PERSONNE_2] هنا"]);
    // Les valeurs connues du contact servent aussi.
    let known = redact_checked(&Profile::local(), &["lina"], &[Known::Name("Lina")], &Finder(&[])).await?;
    assert_eq!(known.first().map(|one| one.text()), Some("[PERSONNE_1]"));
    Ok(())
}

#[tokio::test]
async fn ac_p6_t9_doubt_or_failure_sends_nothing() -> R {
    let max = limits::AI_DETECTION_MAX_CHARS;
    let long = "é".repeat(max + 1);
    let tags = "a@example.org ".repeat(max);
    let person = |bytes| at(Category::Person, bytes);
    let many = |count| vec![person(0..2); count];
    let cases: Vec<(&str, Vec<Reply>, DetectorError)> = vec![
        ("é Karim", vec![Err(DetectorError::Unavailable)], DetectorError::Unavailable),
        ("é Karim", vec![Ok(many(1)), Err(DetectorError::Unavailable)], DetectorError::Unavailable),
        // La relecture trouve encore.
        ("é Karim", vec![Ok(many(1)), Ok(vec![person(13..18)])], DetectorError::StillFound),
        // Réponses invalides : hors du texte, au milieu d'un signe, vide, inversée, trop nombreuses, trop longue.
        ("é Karim", vec![Ok(vec![person(3..9)])], DetectorError::Malformed),
        ("é Karim", vec![Ok(vec![person(usize::MAX - 1..usize::MAX)])], DetectorError::Malformed),
        ("é Karim", vec![Ok(vec![person(1..2)])], DetectorError::Malformed),
        ("é Karim", vec![Ok(vec![person(0..1)])], DetectorError::Malformed),
        ("é Karim", vec![Ok(vec![person(3..3)])], DetectorError::Malformed),
        ("é Karim", vec![Ok(vec![person(Range { start: 5, end: 3 })])], DetectorError::Malformed),
        ("é Karim", vec![Ok(many(limits::AI_DETECTIONS_MAX + 1))], DetectorError::Malformed),
        (&long, vec![Ok(vec![person(0..2 * (max + 1))])], DetectorError::Malformed),
        // Un court morceau d'un mot plus long que la borne.
        (&long, vec![Ok(vec![person(0..2)])], DetectorError::Malformed),
        // Trop longue, même faite surtout de repères.
        (&tags, vec![Ok(vec![person(0..max + 1)])], DetectorError::Malformed),
        // Une réponse invalide à la relecture.
        ("é Karim", vec![Ok(many(1)), Ok(vec![person(0..99)])], DetectorError::Malformed),
    ];
    for (text, replies, expected) in cases {
        let shown = format!("{replies:?}");
        let detector = ScriptedDetector::new(replies);
        let refused = redact_checked(&Profile::local(), &[text], &[], &detector).await;
        assert_eq!(refused.err(), Some(expected), "{shown}");
        assert!(!format!("{expected:?} {expected}").contains("Karim"));
    }
    // Exactement aux bornes, tout passe ; la borne du nombre vaut pour la conversation.
    let full = || Ok(many(limits::AI_DETECTIONS_MAX));
    let detector = ScriptedDetector::new(vec![full(), Ok(vec![])]);
    assert!(redact_checked(&Profile::local(), &["é Karim"], &[], &detector).await.is_ok());
    let detector = ScriptedDetector::new(vec![full(), Ok(many(1))]);
    let refused = redact_checked(&Profile::local(), &["é Karim", "é"], &[], &detector).await;
    assert_eq!(refused.err(), Some(DetectorError::Malformed));
    let detector = ScriptedDetector::new(vec![Ok(vec![person(0..2 * max)]), Ok(vec![])]);
    assert!(redact_checked(&Profile::local(), &[&"é".repeat(max)], &[], &detector).await.is_ok());
    // Texte trop long : le détecteur n'est pas interrogé.
    let detector = ScriptedDetector::new(vec![]);
    let long = "a".repeat(limits::AI_REDACT_MAX_CHARS + 1);
    let refused = redact_checked(&Profile::local(), &[&long], &[], &detector).await;
    assert_eq!((refused.err(), detector.texts().len()), (Some(DetectorError::TooLarge), 0));
    // La question suit la même voie, et l'erreur ne porte rien.
    let detector = ScriptedDetector::new(vec![]);
    let refused = Question::prepare_checked(&external()?, "Karim", &[], &detector).await.err();
    assert_eq!(refused, Some(ContextError::Check(DetectorError::Unavailable)));
    Ok(())
}

/// La relecture laisse une preuve ; même avec elle, un message ne part jamais vers un modèle externe (ADR 0026).
#[tokio::test]
async fn ac_p6_t9_external_profile_gets_only_the_form() -> R {
    let external = external()?;
    let new = |profile: &Profile, data| ChatRequest::new(profile, "consignes", data, 100, Reasoning::Off);
    let rules = redact(&external, "Karim", &[])?;
    assert_eq!(redact_all(&external, &["Karim"], &[])?.first(), Some(&rules));
    let checked = redact_checked(&external, &["Karim"], &[], &Finder(&[])).await?;
    let checked = checked.first().ok_or("un texte par message")?;
    assert_eq!((rules.is_checked(), checked.is_checked()), (false, true));
    for data in [&rules, checked] {
        assert_eq!(new(&external, data).err(), Some(LlmError::MessageNotAllowed));
    }
    let message = new(&Profile::local(), checked)?;
    let form = Form::parse(
        r#"{"topic":"ecran-noir","product":null,"language":"fr","version":null,"tried":[]}"#,
        &Choices::new(&["ecran-noir"], &[], &[], &[])?,
    )?;
    let sendable = ChatRequest::from_form(&external, &Instructions::fixed("consignes"), &form, 100, Reasoning::Off)?;
    assert!(
        ChatRequest::from_form(&Profile::local(), &Instructions::fixed("consignes"), &form, 100, Reasoning::Off)
            .is_ok()
    );
    // Une requête faite pour le modèle local ne part pas non plus par l'adaptateur externe : refus avant tout réseau
    // (port 1 : une connexion serait refusée).
    let endpoint = Endpoint::parse("https://api.example.org/v1")?;
    let relay = Reach::Relay(Relay::parse("http://127.0.0.1:1")?);
    let client =
        OpenAiCompatible::new(&external, endpoint, "m", Some("cle-de-test".to_owned()), relay, Dialect::PLAIN)?;
    assert_eq!(client.complete(&message).await.err(), Some(LlmError::MessageNotAllowed));
    assert_eq!(client.complete(&message.capped(1)).await.err(), Some(LlmError::MessageNotAllowed));
    assert_eq!(client.complete(&sendable).await.err(), Some(LlmError::Unavailable));
    assert_eq!(client.complete(&sendable.capped(1)).await.err(), Some(LlmError::Unavailable));
    Ok(())
}

/// Deux cents valeurs dans la plus longue conversation : temps borné, même en build de debug.
#[tokio::test]
async fn ac_p6_t9_detected_values_bounded_at_the_ceiling() -> R {
    let external = external()?;
    let max = limits::AI_DETECTIONS_MAX;
    // Des noms de vingt mots, tous différents : le plus de mots à chercher seuls.
    let letter = |n: usize| char::from(b'a' + u8::try_from(n % 26).unwrap_or(0));
    let name = |n: usize| {
        (0..20)
            .map(|w| format!("Z{}{}{} ", letter(n / 26), letter(n), letter(w)))
            .collect::<String>()
            .trim_end()
            .to_owned()
    };
    let mut text = String::new();
    let mut found = Vec::new();
    for n in 0..max {
        let start = text.len();
        text.push_str(&name(n));
        found.push(at(Category::Person, start..text.len()));
        text.push('\n');
    }
    text.push_str(&"mot ".repeat((external.redact_max_chars() - text.len()) / 4));
    let detector = ScriptedDetector::new(vec![Ok(found), Ok(vec![])]);
    let start = Instant::now();
    let masked = redact_checked(&external, &[&text], &[], &detector).await?;
    println!("{:?}", start.elapsed());
    assert!(start.elapsed() < Duration::from_secs(20), "{:?}", start.elapsed());
    let one = masked.first().ok_or("un texte par message")?;
    assert!(one.text().contains(&format!("[PERSONNE_{max}]")));
    assert_eq!(one.restore(one.text()).as_deref(), Ok(text.as_str()));
    Ok(())
}

const PIECES: &[&str] = &[
    "Karim",
    "karim ",
    "Mme Benali ",
    "a@example.org",
    "06 12 34 56 78 ",
    "é",
    "مرحبا ",
    "كريم",
    "[EMAIL_1]",
    "TEL_1",
    "[",
    "]",
    "_",
    "1",
    "x",
    " ",
    "\n",
    "TEL",
    "\0",
    ", ",
    "[TEL 1",
    "12 rue des Lilas ",
];

fn text() -> impl Strategy<Value = String> {
    proptest::collection::vec(proptest::sample::select(PIECES), 0..14).prop_map(|parts| parts.concat())
}

/// Places arbitraires, dont beaucoup tombent dans le texte.
fn detections() -> impl Strategy<Value = Vec<Detection>> {
    let category = prop_oneof![Just(Category::Person), Just(Category::Address), Just(Category::Other)];
    let bytes = prop_oneof![
        8 => (0_usize..40, 1_usize..16).prop_map(|(start, len)| start..start + len),
        1 => any::<Range<usize>>(),
    ];
    let one = (category, bytes).prop_map(|(category, bytes)| Detection { category, bytes });
    proptest::collection::vec(one, 0..4)
}

proptest! {
    /// Réponse hostile : jamais de panique ; ou c'est refusé, ou chaque repère est entier et le texte revient exact.
    #[test]
    fn prop_hostile_detector_never_damages_a_tag(
        first in text(), second in text(), found in detections(), more in detections(), again in detections(),
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build()?;
        let inputs = [first.as_str(), second.as_str()];
        // La relecture muette montre le masque ; la relecture hostile ne fait que refuser.
        for last in [vec![], again] {
            let hostile = !last.is_empty();
            let detector = ScriptedDetector::new(vec![Ok(found.clone()), Ok(more.clone()), Ok(last), Ok(vec![])]);
            match runtime.block_on(redact_checked(&Profile::local(), &inputs, &[], &detector)) {
                Ok(masked) => {
                    prop_assert_eq!(masked.len(), 2);
                    for (one, input) in masked.iter().zip(inputs) {
                        prop_assert_eq!(one.restore(one.text()), Ok(input.to_owned()), "{}", one.text());
                    }
                }
                Err(DetectorError::Malformed) => {}
                Err(error) => prop_assert!(hostile && error == DetectorError::StillFound, "{error}"),
            }
        }
    }
}
