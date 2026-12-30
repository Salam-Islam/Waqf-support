//! P3-T1a : cœur de l'API publique du formulaire de contact (SPEC F-WIDGET-3, 4b et 6), sans route : preuve de travail,
//! puis admission d'une demande. Hachage de remplacement, sans valeur cryptographique : le vrai (SHA-256, HMAC) est essayé
//! dans `crates/web/tests/contact_challenge.rs`.

use std::cell::Cell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Duration;

use domain::authz::{AccountState, Principal, can_handle_lists};
use domain::bot::graph::Filed;
use domain::bot::graph::joined::Joined;
use domain::contact_form::{
    ContactMessage, ContactMessageError, DisposableDomains, DomainListError, IdempotencyKey, ListRequest, Refusal,
    Submission,
};
use domain::conversation::{Actor, DomainError, Priority};
use domain::decide::{Event, State, apply};
use domain::proof_of_work::{ChallengeCrypto, Difficulty, ProofError, issue, verify};
use domain::rights::Extras;
use domain::role::Role;
use domain::role_rights::RoleRights;
use domain::routing::Ranked;
use domain::{AgentId, ConversationId, EmailError, Locale, RuleId, TagId, Timestamp, limits};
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
    let good = |n: &u64| verify(challenge, &n.to_string(), &KEY).is_ok();
    (0_u64..100_000).find(good).map_or_else(String::new, |n| n.to_string())
}

fn challenge() -> String {
    let easiest = Difficulty::parse(limits::WIDGET_POW_MIN_BITS).unwrap_or_default();
    issue(NONCE, easiest, now(), &KEY).unwrap_or_default()
}

#[test]
fn ac_p3_t1_pow_solved_challenge_accepted() {
    let challenge = challenge();
    let solved = verify(&challenge, &solve(&challenge), &KEY).unwrap();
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
        assert_eq!(verify(&challenge, &n.to_string(), &KEY), Err(ProofError::Unsolved));
    }
}

#[test]
fn ac_p3_t1_pow_solution_is_bounded_digits() {
    let challenge = challenge();
    let too_long = "1".repeat(limits::WIDGET_POW_SOLUTION_MAX_BYTES + 1);
    for solution in ["", "-1", "+1", " 1", "1.5", "1a", "١", &too_long] {
        assert_eq!(verify(&challenge, solution, &KEY), Err(ProofError::Invalid), "{solution}");
    }
}

/// Dernier instant accepté : juste avant l'échéance. Un défi « venu du futur » (horloge reculée) ne vit pas plus longtemps.
#[test]
fn ac_p3_t1_pow_short_lived() {
    let challenge = challenge();
    let solved = verify(&challenge, &solve(&challenge), &KEY).unwrap();
    let end = later(limits::WIDGET_POW_VALIDITY);
    let tick = Duration::from_micros(1);
    assert!(solved.is_fresh(now()) && solved.is_fresh(end.checked_sub(tick).unwrap()));
    assert!(!solved.is_fresh(end) && !solved.is_fresh(end.checked_add(tick).unwrap()));
    assert!(!solved.is_fresh(now().checked_sub(tick).unwrap()));
}

/// Une relance reste possible pendant `IDEMPOTENCY_KEEP` après l'échéance, pas un instant de plus, ni avant l'émission.
#[test]
fn ac_p3_t1_pow_replay_window_bounded() {
    let challenge = challenge();
    let solved = verify(&challenge, &solve(&challenge), &KEY).unwrap();
    let tick = Duration::from_micros(1);
    let closed = solved.expires_at().checked_add(limits::IDEMPOTENCY_KEEP).unwrap();
    assert!(solved.may_be_replayed(now()) && solved.may_be_replayed(solved.expires_at()));
    assert!(solved.may_be_replayed(closed.checked_sub(tick).unwrap()));
    assert!(!solved.may_be_replayed(closed) && !solved.may_be_replayed(now().checked_sub(tick).unwrap()));
}

/// Compte les HMAC demandés.
struct CountedMac {
    calls: Cell<u32>,
}

impl ChallengeCrypto for CountedMac {
    fn mac(&self, message: &[u8]) -> [u8; 32] {
        self.calls.set(self.calls.get() + 1);
        KEY.mac(message)
    }
    fn sha256(&self, data: &[u8]) -> [u8; 32] {
        KEY.sha256(data)
    }
}

/// Défi de 128 octets : signature calculée. De 129 : refusé sans aucun calcul.
#[test]
fn ac_p3_t1_pow_oversized_challenge_costs_nothing() {
    for (bytes, calls) in [(128, 1), (129, 0)] {
        let crypto = CountedMac { calls: Cell::new(0) };
        let challenge = format!("{}.{}", "a".repeat(bytes - 33), "0".repeat(32));
        assert_eq!(challenge.len(), bytes);
        assert_eq!(verify(&challenge, "0", &crypto), Err(ProofError::Invalid));
        assert_eq!(crypto.calls.get(), calls, "{bytes} octets");
    }
}

#[test]
fn ac_p3_t1_pow_other_key_refused() {
    let challenge = challenge();
    let solution = solve(&challenge);
    assert_eq!(verify(&challenge, &solution, &FakeCrypto { key: 2 }), Err(ProofError::Invalid));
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
        prop_assert_eq!(verify(&altered, &solution, &KEY), Err(ProofError::Invalid));
    }

    /// Texte quelconque : jamais de panique, jamais accepté.
    #[test]
    fn prop_p3_t1_pow_any_text_refused(challenge in "\\PC{0,200}", solution in "[0-9]{1,20}") {
        prop_assert_eq!(verify(&challenge, &solution, &KEY), Err(ProofError::Invalid));
    }

    /// Accepté si et seulement si le hachage commence par assez de bits nuls, pour toute difficulté permise.
    #[test]
    fn prop_p3_t1_pow_accepts_exactly_enough_zero_bits(
        bits in limits::WIDGET_POW_MIN_BITS..=limits::WIDGET_POW_MAX_BITS, zeros in 0_u32..=32,
    ) {
        let crypto = FixedHash { zeros };
        let challenge = issue(NONCE, Difficulty::parse(bits).unwrap(), now(), &crypto).unwrap();
        prop_assert_eq!(verify(&challenge, "0", &crypto).is_ok(), zeros >= bits);
    }
}

fn policy() -> DisposableDomains {
    DisposableDomains::parse(&["Jetable.example".to_owned(), "mail.court.example".to_owned()]).unwrap_or_default()
}

fn proven(challenge: &str) -> Submission {
    Submission {
        email: " Amina@Example.net ".to_owned(),
        message: "Salam,\r\nl'écran est noir.".to_owned(),
        locale: Some("ar-MA".to_owned()),
        product: None,
        from: None,
        joined: Joined::default(),
        trap: String::new(),
        challenge: challenge.to_owned(),
        solution: String::new(),
    }
}

/// Soumet `change(demande valable)` avec une preuve juste.
fn admit(change: impl Fn(&mut Submission)) -> Result<domain::contact_form::AdmittedRequest, Refusal> {
    let challenge = challenge();
    let solution = solve(&challenge);
    let mut submission = Submission { solution, ..proven(&challenge) };
    change(&mut submission);
    submission.admit(&policy(), &KEY)
}

#[test]
fn ac_p3_t1_valid_request_admitted() {
    let request = admit(|_| ()).unwrap();
    assert_eq!(request.email().as_str(), "amina@example.net");
    assert_eq!(request.message().as_str(), "Salam,\nl'écran est noir.");
    assert_eq!(request.locale().map(|l| l.to_string()), Some("ar".to_owned()));
    assert_eq!(request.proof().nonce(), &NONCE);
}

/// Un produit mal écrit s'oublie : il ne fait jamais refuser une demande.
#[test]
fn ac_p3_t3_product_never_refuses_a_request() {
    let product = |sent: Option<&str>| {
        let request = admit(|s| s.product = sent.map(str::to_owned)).unwrap();
        request.product().map(|code| code.as_str().to_owned())
    };
    assert_eq!(product(Some("tv-mosquee")), Some("tv-mosquee".to_owned()));
    for ignored in [None, Some(""), Some("Télé <b>"), Some(&*"a".repeat(41))] {
        assert_eq!(product(ignored), None);
    }
}

/// Sans preuve juste, rien n'est admis, et rien d'autre n'est dit de la demande.
#[test]
fn ac_p3_t1_pow_required() {
    let refused = |challenge: &str, solution: &str| {
        let submission =
            Submission { solution: solution.to_owned(), email: "pas une adresse".to_owned(), ..proven(challenge) };
        submission.admit(&policy(), &KEY).unwrap_err()
    };
    assert_eq!(refused("", ""), Refusal::Proof(ProofError::Invalid));
    assert_eq!(refused(&challenge(), ""), Refusal::Proof(ProofError::Invalid));
    assert_eq!(refused(&challenge(), "0"), Refusal::Proof(ProofError::Unsolved));
}

/// Parcours du bot déclaré : gardé s'il est bien écrit, oublié sinon ; jamais un refus (P5-T4c2).
#[test]
fn ac_p5_t4_declared_trail_never_refuses_a_request() {
    let read = |from: &str| {
        let request = admit(|s| s.from = Some(from.to_owned())).unwrap();
        request.trail().map(domain::bot::graph::trail::Trail::encode)
    };
    assert_eq!(read("001f0203040506ab.1.5.0.b").as_deref(), Some("001f0203040506ab.1.5.0.b"));
    assert_eq!(read("n'importe quoi"), None);
    assert_eq!(admit(|_| ()).unwrap().trail(), None);
}

/// Les réponses au bot jointes à l'envoi suivent la demande admise, telles que reçues (P5-T15d).
#[test]
fn ac_p5_t15_answers_follow_the_admitted_request() {
    let joined = Joined::parse(Some("r"), [Some((2, "Amina".to_owned()))]);
    let request = admit(|s| s.joined = joined.clone()).unwrap();
    assert_eq!(request.joined(), &joined);
    let given: Vec<_> = request.joined().answers().iter().map(|(id, text)| (id.get(), text.as_str())).collect();
    assert_eq!(given, [(2, "Amina")]);
    assert_eq!(admit(|_| ()).unwrap().joined(), &Joined::default());
}

/// Champ piège rempli, même d'une espace : refus, avant tout calcul sur la preuve.
#[test]
fn ac_p3_t1_trap_field_refused() {
    for trap in ["https://pub.example", " "] {
        assert_eq!(admit(|s| s.trap = trap.to_owned()).unwrap_err(), Refusal::Trap);
        assert_eq!(admit(|s| (s.trap, s.challenge) = (trap.to_owned(), String::new())).unwrap_err(), Refusal::Trap);
    }
}

#[test]
fn ac_p3_t1_bad_email_or_message_refused() {
    assert_eq!(admit(|s| s.email = "amina".to_owned()).unwrap_err(), Refusal::Email(EmailError::MissingAt));
    let injected = "a@example.net\nBcc: b@example.net";
    assert_eq!(admit(|s| s.email = injected.to_owned()).unwrap_err(), Refusal::Email(EmailError::ControlCharacter));
    assert_eq!(admit(|s| s.message = " \n".to_owned()).unwrap_err(), Refusal::Message(ContactMessageError::Empty));
}

/// Langue illisible : la demande passe, langue inconnue.
#[test]
fn ac_p3_t1_unreadable_locale_is_unknown() {
    assert_eq!(admit(|s| s.locale = Some("<script>".to_owned())).unwrap().locale(), None);
    assert_eq!(admit(|s| s.locale = None).unwrap().locale(), None);
}

/// Domaine de la liste et ses sous-domaines, sans tenir compte de la casse ; ni son parent, ni un nom qui finit pareil.
#[test]
fn ac_p3_t1_disposable_domains_refused() {
    for email in ["a@jetable.example", "a@JETABLE.example", "a@x.y.jetable.example", "a@mail.court.example"] {
        assert_eq!(admit(|s| s.email = email.to_owned()).unwrap_err(), Refusal::DisposableDomain, "{email}");
    }
    for email in ["a@court.example", "a@pasjetable.example", "a@jetable.example.net"] {
        assert!(admit(|s| s.email = email.to_owned()).is_ok(), "{email}");
    }
}

/// Liste mal écrite ou trop longue : refusée en disant la ligne, jamais appliquée à moitié.
#[test]
fn ac_p3_t1_disposable_list_validated() {
    for bad in ["", "example", "*.example.net", "a@example.net", " example.net"] {
        let list = DisposableDomains::parse(&["ok.example".to_owned(), bad.to_owned()]);
        assert_eq!(list.unwrap_err(), DomainListError::Invalid { entry: 2 }, "{bad}");
    }
    let max = limits::WIDGET_DISPOSABLE_DOMAINS_MAX;
    let names: Vec<String> = (0..=max).map(|n| format!("d{n}.example")).collect();
    assert!(DisposableDomains::parse(&names[..max]).is_ok());
    assert_eq!(DisposableDomains::parse(&names).unwrap_err(), DomainListError::TooMany);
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

/// Séparateurs de ligne Unicode : des retours à la ligne. Un message sans rien de visible est vide ; les liants de l'arabe et
/// du persan restent dans un vrai message.
#[test]
fn ac_p3_t1_message_needs_visible_text() {
    assert_eq!(ContactMessage::parse("a\u{2028}b\u{2029}c").unwrap().as_str(), "a\nb\nc");
    for hidden in ["\u{200B}", "\u{FEFF} \u{200D}", "\u{2028}\u{2029}", "\u{3164}", "\u{2800}\u{AD}", "\u{E0041}"] {
        assert_eq!(ContactMessage::parse(hidden), Err(ContactMessageError::Empty), "{hidden:?}");
    }
    assert_eq!(ContactMessage::parse("می\u{200C}خواهم").unwrap().as_str(), "می\u{200C}خواهم");
}

/// Une demande admise ouvre au nom du système ; sa langue se lit dans le message, sinon dans la page, et passe par `decide`.
#[test]
fn ac_p3_t1_admitted_request_opens_as_system() {
    let id = ConversationId::parse("0190a8f0-0000-7000-8000-0000000000d1").unwrap();
    let arabic = "السلام عليكم، أوقات الصلاة في مسجدنا غير صحيحة منذ أسبوع";
    for (message, page, language) in
        [(arabic, Some("fr"), Some("ar")), ("ok", Some("fr"), Some("fr")), ("ok", None, None)]
    {
        let request = admit(|s| (s.message, s.locale) = (message.to_owned(), page.map(str::to_owned))).unwrap();
        let language = language.map(|l| Locale::parse(l).unwrap());
        assert_eq!(request.language(), language);
        let opening = request.open(id, now()).unwrap();
        assert_eq!((opening.opened.actor(), opening.opened.expected_version()), (Actor::System, None));
        assert_eq!(opening.opened.events(), [Event::ConversationOpened { id }]);
        let set = opening.language.as_ref();
        assert_eq!(set.map(|d| d.events().to_vec()), language.map(|to| vec![Event::LanguageChanged { to }]));
        assert!(set.is_none_or(|d| d.expected_version() == Some(opening.version)));
    }
}

/// P2-T23 : une règle fixe la priorité au nom du système, et l'événement la nomme ; déjà celle-là : refus sans effet.
#[test]
fn ac_p2_t23_admitted_request_ranked_by_a_rule() {
    let id = ConversationId::parse("01900000-0000-7000-8000-000000000001").unwrap();
    let rule = RuleId::parse("01900000-0000-7000-8000-000000000002").unwrap();
    let request = admit(|_| ()).unwrap();
    let opening = request.open(id, now()).unwrap();
    let State::Opened(opened) = apply(&State::NotOpened, opening.opened.events()).unwrap() else { panic!("ouverte") };
    let ranked = |priority| request.rank(*opened.clone(), Ranked { priority, rule }, now());
    let done = ranked(Priority::High).unwrap();
    let expected = [Event::PriorityChanged { to: Priority::High, rule: Some(rule) }];
    assert_eq!((done.actor(), done.events()), (Actor::System, &expected[..]));
    assert!(matches!(ranked(Priority::Normal), Err(DomainError::NoChange)));
}

/// Le classement du bot ne bloque jamais la demande : étiquettes en trop et priorité déjà posée s'oublient, le reste est posé.
#[test]
fn ac_p5_t15_filing_never_blocks_the_request() {
    let id = ConversationId::parse("01900000-0000-7000-8000-000000000001").unwrap();
    let request = admit(|_| ()).unwrap();
    let opening = request.open(id, now()).unwrap();
    let State::Opened(opened) = apply(&State::NotOpened, opening.opened.events()).unwrap() else { panic!("ouverte") };
    let tag = |n: usize| TagId::parse(&format!("01900000-0000-7000-8000-{n:012}")).unwrap();
    let tags: Vec<TagId> = (0..=limits::MAX_TAGS_PER_CONVERSATION).map(tag).collect();
    let filed = |priority| Filed { tags: tags.clone(), product: None, priority: Some(priority) };
    let posed: Vec<Event> =
        tags[..limits::MAX_TAGS_PER_CONVERSATION].iter().map(|tag| Event::Tagged { tag: *tag }).collect();
    let events = |filed: &Filed| {
        let done = request.file(*opened.clone(), filed, now()).unwrap();
        assert!(done.iter().all(|decided| decided.actor() == Actor::System));
        done.iter().flat_map(|decided| decided.events().to_vec()).collect::<Vec<_>>()
    };
    assert_eq!(events(&filed(Priority::Normal)), posed);
    let high = [Event::PriorityChanged { to: Priority::High, rule: None }];
    assert_eq!(events(&filed(Priority::High)), [posed, high.to_vec()].concat());
}

#[test]
fn ac_p3_t1_idempotency_key_validated() {
    let (min, max) = (limits::IDEMPOTENCY_KEY_MIN_BYTES, limits::IDEMPOTENCY_KEY_MAX_BYTES);
    for good in ["0190a8f0-0000-7000-8000-0000000000d1", &"a".repeat(min), &"_".repeat(max)] {
        assert_eq!(IdempotencyKey::parse(good).unwrap().as_str(), good);
    }
    let spaced = format!("{} ", "a".repeat(min));
    for bad in ["", &"a".repeat(min - 1), &"a".repeat(max + 1), &spaced, &"é".repeat(min)] {
        assert!(IdempotencyKey::parse(bad).is_err(), "{bad}");
    }
    assert_eq!(format!("{:?}", IdempotencyKey::parse(&"a".repeat(min)).unwrap()), "IdempotencyKey(<masquée>)");
}

/// Ni l'adresse ni le message n'apparaissent dans un journal qui écrirait la demande.
#[test]
fn ac_p3_t1_request_debug_is_masked() {
    let shown = format!("{:?}", admit(|_| ()).unwrap());
    assert!(!shown.contains("amina") && !shown.contains("noir"), "{shown}");
    assert_eq!(format!("{:?}", ContactMessage::parse("noir").unwrap()), "ContactMessage(<masqué>)");
}

proptest! {
    /// Le message gardé n'a ni caractère de contrôle (hors retour à la ligne et tabulation), ni contrôle
    /// bidirectionnel, ni blanc autour, reste dans la borne, et le relire ne le change plus.
    #[test]
    fn prop_p3_t1_message_is_clean_and_stable(input in "(\\PC|[\r\n\t\0\u{7}\u{202E}\u{2066}\u{2028}\u{200B} a\u{0645}]){0,60}") {
        if let Ok(message) = ContactMessage::parse(&input) {
            let text = message.as_str();
            let bad = |c: char| (c.is_control() && !"\n\t".contains(c))
                || matches!(c, '\u{2028}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
            prop_assert!(!text.is_empty() && text.trim() == text && !text.contains(bad));
            prop_assert_eq!(ContactMessage::parse(text).unwrap(), message);
        }
    }
}

/// P3-T1d : débits, taille et durée d'une requête du formulaire (SPEC F-WIDGET-6).
#[test]
fn ac_p3_t1d_rate_limits_match_spec() {
    let minutes = std::time::Duration::from_mins;
    assert_eq!((limits::WIDGET_RATE_WINDOW, limits::WIDGET_RATE_ADMITTED_WINDOW), (minutes(10), minutes(60)));
    assert_eq!((limits::WIDGET_RATE_PER_IP, limits::WIDGET_RATE_PER_NETWORK), (10, 60));
    assert_eq!((limits::WIDGET_RATE_CHALLENGES_PER_IP, limits::WIDGET_RATE_CHALLENGES_PER_NETWORK), (30, 180));
    assert_eq!(limits::WIDGET_RATE_GLOBAL, 120);
    assert_eq!(limits::WIDGET_RATE_ADMITTED_PER_NETWORK, 30);
    const { assert!(limits::WIDGET_RATE_ADMITTED_PER_NETWORK < limits::WIDGET_RATE_GLOBAL) };
    assert_eq!((limits::WIDGET_BODY_MAX_BYTES, limits::WIDGET_ORIGINS_MAX), (65_536, 20));
    assert_eq!(limits::WIDGET_REQUEST_TIMEOUT, std::time::Duration::from_secs(10));
    assert_eq!((limits::WIDGET_UPLOADS_MAX, limits::WIDGET_UPLOADS_PER_NETWORK), (6, 2));
    assert_eq!((limits::WIDGET_FILES_MIB, limits::WIDGET_FILES_MIB_PER_NETWORK), (300, 60));
    assert_eq!(limits::WIDGET_FILES_WINDOW, minutes(24 * 60));
    assert_eq!(limits::WIDGET_DRAIN_MAX, std::time::Duration::from_secs(5));
    assert_eq!(limits::WIDGET_UPLOAD_STALL_MAX, std::time::Duration::from_secs(15));
    assert_eq!(limits::WIDGET_UPLOAD_MAX, minutes(3));
    const { assert!(limits::WIDGET_BODY_MAX_BYTES > limits::WIDGET_MESSAGE_RAW_MAX_BYTES) };
}

/// Une entrée de liste devient une demande comme au formulaire : le message réunit ses textes, l'adresse reste déclarée.
#[test]
fn ac_p5_t16_list_request_opens_like_the_form() {
    let agent = AgentId::parse("0190a8f0-0000-7000-8000-000000000001").unwrap();
    let cap = can_handle_lists(
        &Principal::new(agent, Role::Agent, (Extras::EMPTY, RoleRights::STARTING), AccountState::Active).unwrap(),
    )
    .unwrap();
    let locale = Locale::parse("ar").unwrap();
    let ask = |email: &str, texts: &[&str]| ListRequest::new(&cap, email, texts, locale);
    let request =
        ask("samira@example.net", &["Un thème sombre pour l'écran", "Merci beaucoup à toute l'équipe"]).unwrap();
    assert_eq!(request.email().as_str(), "samira@example.net");
    assert_eq!(request.message().as_str(), "Un thème sombre pour l'écran\n\nMerci beaucoup à toute l'équipe");
    assert_eq!(request.language().as_ref().map(Locale::as_str), Some("fr"), "lue dans le texte, pas dans la page");
    let id = ConversationId::parse("0190a8f0-0000-7000-8000-000000000002").unwrap();
    let opening = request.open(id, now()).unwrap();
    assert!(!opening.opened.events().is_empty() && opening.language.is_some());
    assert_eq!(ask("samira", &["x"]).unwrap_err(), Refusal::Email(EmailError::MissingAt));
    assert_eq!(ask("samira@example.net", &[]).unwrap_err(), Refusal::Message(ContactMessageError::Empty));
}
