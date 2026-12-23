//! P3-T1a : cœur de l'API publique du formulaire de contact (SPEC F-WIDGET-3, 4b et 6), sans route : preuve de travail,
//! puis admission d'une demande. Hachage de remplacement, sans valeur cryptographique : le vrai (SHA-256, HMAC) est essayé
//! dans `crates/web/tests/contact_challenge.rs`.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Duration;

use domain::contact_form::{
    ContactMessage, ContactMessageError, DisposableDomains, DomainListError, Refusal, Submission,
};
use domain::proof_of_work::{ChallengeCrypto, Difficulty, ProofError, issue, verify};
use domain::{EmailError, Timestamp, limits};
use proptest::prelude::*;

const NONCE: [u8; 16] = [7; 16];
const KEY: FakeCrypto = FakeCrypto { key: 1 };

struct FakeCrypto {
    key: u64,
}

fn mix(seed: u64, data: &[u8]) -> [u8; 32] {
    let mut out = [0; 32];
    for (n, chunk) in (0_u64..).zip(out.as_chunks_mut::<8>().0) {
        let mut hasher = DefaultHasher::new();
        (seed, n, data).hash(&mut hasher);
        *chunk = hasher.finish().to_be_bytes();
    }
    out
}

impl ChallengeCrypto for FakeCrypto {
    fn mac(&self, message: &[u8]) -> [u8; 32] {
        mix(self.key, message)
    }
    fn sha256(&self, data: &[u8]) -> [u8; 32] {
        mix(0, data)
    }
}

/// Hachage constant qui commence par exactement `zeros` bits nuls.
struct FixedHash {
    zeros: u32,
}

impl ChallengeCrypto for FixedHash {
    fn mac(&self, message: &[u8]) -> [u8; 32] {
        mix(9, message)
    }
    fn sha256(&self, _: &[u8]) -> [u8; 32] {
        let mut out = [0xff; 32];
        out[..8].copy_from_slice(&(u64::MAX >> self.zeros).to_be_bytes());
        out
    }
}

// Outils sans `unwrap` (réservé aux tests) : une valeur de repli fausse fait échouer le test qui s'en sert.
fn now() -> Timestamp {
    Timestamp::from_unix_micros(1_798_000_000_000_000).unwrap_or(Timestamp::EPOCH)
}

fn later(delta: Duration) -> Timestamp {
    now().checked_add(delta).unwrap_or(Timestamp::MAX)
}

/// Première solution, cherchée comme le fera le navigateur.
fn solve(challenge: &str) -> String {
    let good = |n: &u64| verify(challenge, &n.to_string(), now(), &KEY).is_ok();
    (0_u64..100_000).find(good).map_or_else(String::new, |n| n.to_string())
}

fn challenge() -> String {
    let easiest = Difficulty::parse(limits::WIDGET_POW_MIN_BITS).unwrap_or_default();
    issue(NONCE, easiest, now(), &KEY).unwrap_or_default()
}

#[test]
fn ac_p3_t1_pow_solved_challenge_accepted() {
    let challenge = challenge();
    let solved = verify(&challenge, &solve(&challenge), later(Duration::from_secs(1)), &KEY).unwrap();
    assert_eq!(solved.nonce(), &NONCE);
    assert_eq!(solved.expires_at(), later(limits::WIDGET_POW_VALIDITY));
    assert!(challenge.len() <= limits::WIDGET_POW_CHALLENGE_MAX_BYTES);
}

/// Forme lue par le navigateur : version, aléa, échéance, difficulté, signature.
#[test]
fn ac_p3_t1_pow_challenge_form_is_stable() {
    let challenge = challenge();
    let fields: Vec<&str> = challenge.split('.').collect();
    let expires = later(limits::WIDGET_POW_VALIDITY).as_unix_micros().to_string();
    assert_eq!(fields[..4], ["v1", "07070707070707070707070707070707", expires.as_str(), "8"]);
    assert_eq!((fields.len(), fields[4].len()), (5, 32));
}

#[test]
fn ac_p3_t1_pow_wrong_work_refused() {
    let challenge = challenge();
    let good: u64 = solve(&challenge).parse().unwrap();
    // `solve` rend la première solution : aucun nombre plus petit n'en est une.
    assert!(good > 0, "la graine du test doit demander du travail");
    for n in 0..good {
        assert_eq!(verify(&challenge, &n.to_string(), later(Duration::from_secs(1)), &KEY), Err(ProofError::Unsolved));
    }
}

#[test]
fn ac_p3_t1_pow_solution_is_bounded_digits() {
    let challenge = challenge();
    let too_long = "1".repeat(limits::WIDGET_POW_SOLUTION_MAX_BYTES + 1);
    for solution in ["", "-1", "+1", " 1", "1.5", "1a", "١", &too_long] {
        assert_eq!(
            verify(&challenge, solution, later(Duration::from_secs(1)), &KEY),
            Err(ProofError::Invalid),
            "{solution}"
        );
    }
}

/// Dernier instant accepté : juste avant l'échéance. Un défi « venu du futur » (horloge reculée) ne vit pas plus longtemps.
#[test]
fn ac_p3_t1_pow_short_lived() {
    let challenge = challenge();
    let solution = solve(&challenge);
    let end = later(limits::WIDGET_POW_VALIDITY);
    let before = end.checked_sub(Duration::from_micros(1)).unwrap();
    assert!(verify(&challenge, &solution, before, &KEY).is_ok());
    assert!(verify(&challenge, &solution, now(), &KEY).is_ok());
    assert_eq!(verify(&challenge, &solution, end, &KEY), Err(ProofError::Expired));
    let earlier = now().checked_sub(Duration::from_micros(1)).unwrap();
    assert_eq!(verify(&challenge, &solution, earlier, &KEY), Err(ProofError::Expired));
}

#[test]
fn ac_p3_t1_pow_other_key_refused() {
    let challenge = challenge();
    let solution = solve(&challenge);
    assert_eq!(
        verify(&challenge, &solution, later(Duration::from_secs(1)), &FakeCrypto { key: 2 }),
        Err(ProofError::Invalid)
    );
}

/// Une difficulté nulle ou démesurée ne se règle pas.
#[test]
fn ac_p3_t1_pow_difficulty_bounded() {
    let (min, max) = (limits::WIDGET_POW_MIN_BITS, limits::WIDGET_POW_MAX_BITS);
    assert!(Difficulty::parse(min - 1).is_none() && Difficulty::parse(max + 1).is_none());
    assert_eq!(Difficulty::parse(max).map(Difficulty::bits), Some(max));
    assert_eq!(Difficulty::default().bits(), limits::WIDGET_POW_BITS);
}

proptest! {
    /// Un défi modifié (difficulté baissée, échéance repoussée, aléa changé) est refusé : la signature couvre tout.
    #[test]
    fn prop_p3_t1_pow_altered_challenge_refused(place in 0_usize..200, byte in 0x20_u8..0x7f) {
        let challenge = challenge();
        let solution = solve(&challenge);
        let mut bytes = challenge.clone().into_bytes();
        let place = place % bytes.len();
        prop_assume!(bytes[place] != byte);
        bytes[place] = byte;
        let altered = String::from_utf8(bytes).unwrap();
        prop_assert_eq!(verify(&altered, &solution, later(Duration::from_secs(1)), &KEY), Err(ProofError::Invalid));
    }

    /// Texte quelconque : jamais de panique, jamais accepté.
    #[test]
    fn prop_p3_t1_pow_any_text_refused(challenge in "\\PC{0,200}", solution in "[0-9]{1,20}") {
        prop_assert_eq!(verify(&challenge, &solution, later(Duration::from_secs(1)), &KEY), Err(ProofError::Invalid));
    }

    /// Accepté si et seulement si le hachage commence par assez de bits nuls, pour toute difficulté permise.
    #[test]
    fn prop_p3_t1_pow_accepts_exactly_enough_zero_bits(
        bits in limits::WIDGET_POW_MIN_BITS..=limits::WIDGET_POW_MAX_BITS, zeros in 0_u32..=32,
    ) {
        let crypto = FixedHash { zeros };
        let challenge = issue(NONCE, Difficulty::parse(bits).unwrap(), now(), &crypto).unwrap();
        prop_assert_eq!(verify(&challenge, "0", later(Duration::from_secs(1)), &crypto).is_ok(), zeros >= bits);
    }
}

fn policy() -> DisposableDomains {
    DisposableDomains::parse(["Jetable.example", "mail.court.example"]).unwrap_or_default()
}

fn proven(challenge: &str) -> Submission<'_> {
    Submission {
        email: " Amina@Example.net ",
        message: "Salam,\r\nl'écran est noir.",
        locale: Some("ar-MA"),
        trap: "",
        challenge,
        solution: "",
    }
}

/// Soumet `change(demande valable)` avec une preuve juste.
fn admit(change: impl Fn(&mut Submission<'_>)) -> Result<domain::contact_form::AdmittedRequest, Refusal> {
    let challenge = challenge();
    let solution = solve(&challenge);
    let mut submission = Submission { solution: &solution, ..proven(&challenge) };
    change(&mut submission);
    submission.admit(&policy(), now(), &KEY)
}

#[test]
fn ac_p3_t1_valid_request_admitted() {
    let request = admit(|_| ()).unwrap();
    assert_eq!(request.email().as_str(), "amina@example.net");
    assert_eq!(request.message().as_str(), "Salam,\nl'écran est noir.");
    assert_eq!(request.locale().map(|l| l.to_string()), Some("ar".to_owned()));
    assert_eq!(request.proof().nonce(), &NONCE);
}

/// Sans preuve juste, rien n'est admis, et rien d'autre n'est dit de la demande.
#[test]
fn ac_p3_t1_pow_required() {
    let refused = |challenge: &str, solution: &str| {
        let submission = Submission { solution, email: "pas une adresse", ..proven(challenge) };
        submission.admit(&policy(), now(), &KEY).unwrap_err()
    };
    assert_eq!(refused("", ""), Refusal::Proof(ProofError::Invalid));
    assert_eq!(refused(&challenge(), ""), Refusal::Proof(ProofError::Invalid));
    assert_eq!(refused(&challenge(), "0"), Refusal::Proof(ProofError::Unsolved));
}

/// Champ piège rempli, même d'une espace : refus, avant tout calcul sur la preuve.
#[test]
fn ac_p3_t1_trap_field_refused() {
    for trap in ["https://pub.example", " "] {
        assert_eq!(admit(|s| s.trap = trap).unwrap_err(), Refusal::Trap);
        assert_eq!(admit(|s| (s.trap, s.challenge) = (trap, "")).unwrap_err(), Refusal::Trap);
    }
}

#[test]
fn ac_p3_t1_bad_email_or_message_refused() {
    assert_eq!(admit(|s| s.email = "amina").unwrap_err(), Refusal::Email(EmailError::MissingAt));
    let injected = "a@example.net\nBcc: b@example.net";
    assert_eq!(admit(|s| s.email = injected).unwrap_err(), Refusal::Email(EmailError::ControlCharacter));
    assert_eq!(admit(|s| s.message = " \n").unwrap_err(), Refusal::Message(ContactMessageError::Empty));
}

/// Langue illisible : la demande passe, langue inconnue.
#[test]
fn ac_p3_t1_unreadable_locale_is_unknown() {
    assert_eq!(admit(|s| s.locale = Some("<script>")).unwrap().locale(), None);
    assert_eq!(admit(|s| s.locale = None).unwrap().locale(), None);
}

/// Domaine de la liste et ses sous-domaines, sans tenir compte de la casse ; ni son parent, ni un nom qui finit pareil.
#[test]
fn ac_p3_t1_disposable_domains_refused() {
    for email in ["a@jetable.example", "a@JETABLE.example", "a@x.y.jetable.example", "a@mail.court.example"] {
        assert_eq!(admit(|s| s.email = email).unwrap_err(), Refusal::DisposableDomain, "{email}");
    }
    for email in ["a@court.example", "a@pasjetable.example", "a@jetable.example.net"] {
        assert!(admit(|s| s.email = email).is_ok(), "{email}");
    }
}

/// Liste mal écrite ou trop longue : refusée en disant la ligne, jamais appliquée à moitié.
#[test]
fn ac_p3_t1_disposable_list_validated() {
    for bad in ["", "example", "*.example.net", "a@example.net", " example.net"] {
        let list = DisposableDomains::parse(["ok.example", bad]);
        assert_eq!(list.unwrap_err(), DomainListError::Invalid { entry: 2 }, "{bad}");
    }
    let max = limits::WIDGET_DISPOSABLE_DOMAINS_MAX;
    let names: Vec<String> = (0..=max).map(|n| format!("d{n}.example")).collect();
    assert!(DisposableDomains::parse(names.iter().take(max).map(String::as_str)).is_ok());
    assert_eq!(DisposableDomains::parse(names.iter().map(String::as_str)).unwrap_err(), DomainListError::TooMany);
}

/// 5 000 caractères, comptés comme des caractères (pas des octets) après nettoyage.
#[test]
fn ac_p3_t1_message_length_bounded() {
    let max = "\u{1F54C}".repeat(limits::WIDGET_MAX_MESSAGE_CHARS);
    assert_eq!(ContactMessage::parse(&format!("  {max}\r\n")).unwrap().as_str(), max);
    assert_eq!(ContactMessage::parse(&format!("{max}a")), Err(ContactMessageError::TooLong));
    let padded = |spaces: usize| format!("{}a", " ".repeat(spaces));
    assert!(ContactMessage::parse(&padded(limits::WIDGET_MESSAGE_RAW_MAX_BYTES - 1)).is_ok());
    let over = padded(limits::WIDGET_MESSAGE_RAW_MAX_BYTES);
    assert_eq!(ContactMessage::parse(&over), Err(ContactMessageError::TooLong));
}

/// Ni l'adresse ni le message n'apparaissent dans un journal qui écrirait la demande.
#[test]
fn ac_p3_t1_request_debug_is_masked() {
    let shown = format!("{:?}", admit(|_| ()).unwrap());
    assert!(!shown.contains("amina") && !shown.contains("noir"), "{shown}");
}

proptest! {
    /// Le message gardé n'a ni caractère de contrôle (hors retour à la ligne et tabulation), ni contrôle
    /// bidirectionnel, ni blanc autour, reste dans la borne, et le relire ne le change plus.
    #[test]
    fn prop_p3_t1_message_is_clean_and_stable(input in "(\\PC|[\r\n\t\0\u{7}\u{202E}\u{2066} a\u{0645}]){0,60}") {
        if let Ok(message) = ContactMessage::parse(&input) {
            let text = message.as_str();
            let bad = |c: char| (c.is_control() && !"\n\t".contains(c))
                || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
            prop_assert!(!text.is_empty() && text.trim() == text && !text.contains(bad));
            prop_assert_eq!(ContactMessage::parse(text).unwrap(), message);
        }
    }
}
