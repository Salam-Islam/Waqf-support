//! P1-T5a : adresse de réponse signée et rattachement d'un email à une conversation (EMAIL §3, plan de P1-T5, D6 durci).

use domain::ConversationId;
use domain::auth::{AuthResults, AuthVerdict, Verified};
use domain::limits;
use domain::reply_token::{RecipientToken, ReplySigner, format_reply_tag, recipients_token};
use domain::threading::{
    ConversationState, KnownConversation, SenderCheck, ThreadDecision, ThreadInput, ThreadVia, TokenCheck,
    attached_unverified, follow_up, resolve_thread,
};
use proptest::prelude::*;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Signeur de test déterministe (le vrai HMAC-SHA256 vit hors du domaine) : la clé change tout le MAC.
struct TestSigner(u8);

impl ReplySigner for TestSigner {
    fn mac(&self, message: &[u8]) -> [u8; 32] {
        let mut out = [self.0; 32];
        let (mut acc, mut step) = (self.0, 0_u8);
        for (slot, byte) in out.iter_mut().zip(message.iter().cycle()) {
            step = step.wrapping_add(31);
            acc = acc.rotate_left(3) ^ byte ^ step;
            *slot = acc;
        }
        out
    }
}

/// Lecture d'une seule adresse par la fonction de la réception (`recipients_token`).
fn read_token(address: &str, reply_domain: &str, signers: &[&dyn ReplySigner]) -> RecipientToken {
    recipients_token(&[address.to_owned()], reply_domain, signers)
}

fn conv(n: u128) -> Result<ConversationId, Box<dyn std::error::Error>> {
    Ok(ConversationId::from_uuid(Uuid::from_u128(n))?)
}

fn known(id: ConversationId, state: ConversationState, sender: SenderCheck) -> KnownConversation {
    KnownConversation { id, state, sender }
}

fn input(token: TokenCheck, headers: Vec<ConversationId>, subject: Option<ConversationId>) -> ThreadInput {
    ThreadInput { token, header_matches: headers, subject_match: subject }
}

#[test]
fn ac_p1_t5_forged_mac_falls_through() -> TestResult {
    let key = TestSigner(7);
    let c = conv(0x0191_2345_6789_abcd_ef01_2345_6789_abcd)?;
    let tag = format_reply_tag(&c, &key);
    assert_eq!(tag.len(), 39);
    let address = format!("support+{tag}@reply.example.org");
    assert_eq!(read_token(&address, "reply.example.org", &[&key]), RecipientToken::Valid(c));
    assert_eq!(
        read_token(&address.to_uppercase(), "REPLY.example.org", &[&key]),
        RecipientToken::Valid(c),
        "casse ignorée"
    );
    // Autre clé, MAC modifié, autre domaine, autre conversation sous le même MAC : jamais reconnu.
    assert_eq!(read_token(&address, "reply.example.org", &[&TestSigner(8)]), RecipientToken::Invalid);
    let forged = format!("{}{}", &address[..address.len() - 19], "aaaaaaaaaa@reply.example.org");
    assert_eq!(read_token(&forged, "reply.example.org", &[&key]), RecipientToken::Invalid);
    assert_eq!(read_token(&address, "example.org", &[&key]), RecipientToken::Absent);
    let other = format_reply_tag(&conv(2)?, &key);
    let swapped = format!("support+r.{}.{}@reply.example.org", &other[2..28], &tag[29..]);
    assert_eq!(read_token(&swapped, "reply.example.org", &[&key]), RecipientToken::Invalid);
    // Rotation : l'ancienne clé est encore acceptée en lecture.
    assert_eq!(read_token(&address, "reply.example.org", &[&TestSigner(9), &key]), RecipientToken::Valid(c));
    // Un MAC invalide ne décide rien : l'étape suivante (en-têtes) s'applique.
    let a = conv(10)?;
    let index = [known(a, ConversationState::Active, SenderCheck::Contact)];
    let decision = resolve_thread(&input(TokenCheck::Invalid, vec![a], None), &index);
    assert_eq!(
        decision,
        ThreadDecision::Attach { conversation: a, via: ThreadVia::Headers, sender: SenderCheck::Contact }
    );
    Ok(())
}

#[test]
fn ac_p1_t5_reply_to_closed_creates_new() -> TestResult {
    let closed = conv(1)?;
    let index = [known(closed, ConversationState::Closed, SenderCheck::Contact)];
    for token in [TokenCheck::Valid(closed), TokenCheck::Absent] {
        let headers = if token == TokenCheck::Absent { vec![closed] } else { vec![] };
        let decision = resolve_thread(&input(token, headers, None), &index);
        assert!(matches!(decision, ThreadDecision::NewLinked { previous, .. } if previous == closed), "{decision:?}");
    }
    Ok(())
}

#[test]
fn ac_p1_t5_subject_token_needs_contact_email() -> TestResult {
    let c = conv(1)?;
    let ours = [known(c, ConversationState::Active, SenderCheck::Contact)];
    let theirs = [known(c, ConversationState::Active, SenderCheck::Mismatch)];
    let by_subject = input(TokenCheck::Absent, vec![], Some(c));
    assert_eq!(
        resolve_thread(&by_subject, &ours),
        ThreadDecision::Attach { conversation: c, via: ThreadVia::Subject, sender: SenderCheck::Contact }
    );
    assert_eq!(resolve_thread(&by_subject, &theirs), ThreadDecision::New);
    Ok(())
}

/// Seul le jeton signé attache un autre expéditeur (un collègue en copie), toujours marqué non concordant.
#[test]
fn ac_p1_t5_sender_mismatch_marked() -> TestResult {
    let c = conv(1)?;
    let index = [known(c, ConversationState::Active, SenderCheck::Mismatch)];
    let decision = resolve_thread(&input(TokenCheck::Valid(c), vec![], None), &index);
    assert_eq!(
        decision,
        ThreadDecision::Attach { conversation: c, via: ThreadVia::Token, sender: SenderCheck::Mismatch }
    );
    Ok(())
}

/// D6 durci : un Message-ID se devine ou se recopie ; sans jeton, il n'attache jamais l'email d'un autre expéditeur.
#[test]
fn ac_p1_t5_message_id_from_other_sender_never_attaches() -> TestResult {
    let victim = conv(1)?;
    let attacker_own = conv(2)?;
    let index = [
        known(victim, ConversationState::Active, SenderCheck::Mismatch),
        known(attacker_own, ConversationState::Active, SenderCheck::Contact),
    ];
    let decision = resolve_thread(&input(TokenCheck::Absent, vec![victim], None), &index);
    assert_eq!(decision, ThreadDecision::NewLinked { previous: victim, sender: SenderCheck::Mismatch });
    // Le Message-ID d'un fil de l'expéditeur, même cité après, l'emporte : c'est son propre fil.
    let decision = resolve_thread(&input(TokenCheck::Absent, vec![victim, attacker_own], None), &index);
    assert_eq!(
        decision,
        ThreadDecision::Attach { conversation: attacker_own, via: ThreadVia::Headers, sender: SenderCheck::Contact }
    );
    // Ni un fil en spam ni un numéro de sujet ne contournent la règle.
    let decision = resolve_thread(&input(TokenCheck::Absent, vec![victim], Some(victim)), &index);
    assert!(
        matches!(decision, ThreadDecision::NewLinked { previous, sender: SenderCheck::Mismatch } if previous == victim)
    );
    Ok(())
}

fn any_state() -> impl Strategy<Value = ConversationState> {
    prop::sample::select(vec![ConversationState::Active, ConversationState::Closed, ConversationState::Spam])
}

fn any_sender() -> impl Strategy<Value = SenderCheck> {
    prop::sample::select(vec![SenderCheck::Contact, SenderCheck::Mismatch])
}

proptest! {
    #[test]
    fn prop_reply_token_roundtrip(n in 1..=u128::MAX, key in any::<u8>(), other in any::<u8>(), junk in "[a-z2-7.+]{0,64}") {
        let c = ConversationId::from_uuid(Uuid::from_u128(n)).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let address = format!("support+{}@reply.example.org", format_reply_tag(&c, &TestSigner(key)));
        prop_assert_eq!(read_token(&address, "reply.example.org", &[&TestSigner(key)]), RecipientToken::Valid(c));
        if other != key {
            prop_assert_eq!(read_token(&address, "reply.example.org", &[&TestSigner(other)]), RecipientToken::Invalid);
        }
        let _ = read_token(&format!("support+{junk}@reply.example.org"), "reply.example.org", &[&TestSigner(key)]);
    }

    /// Même entrée, même décision ; et l'ordre de priorité : jeton valide connu > en-têtes > sujet > nouveau.
    #[test]
    fn prop_thread_resolution_deterministic(
        states in prop::collection::vec((any_state(), any_sender()), 3),
        token in 0..5_u8, headers in prop::collection::vec(1..=4_u128, 0..4), subject in prop::option::of(1..=4_u128),
    ) {
        let id = |n: u128| ConversationId::from_uuid(Uuid::from_u128(n)).map_err(|e| TestCaseError::fail(e.to_string()));
        let index: Vec<KnownConversation> = states.iter().enumerate()
            .map(|(i, (state, sender))| Ok(KnownConversation { id: id(i as u128 + 1)?, state: *state, sender: *sender }))
            .collect::<Result<_, TestCaseError>>()?;
        let token = match token { 0 => TokenCheck::Absent, 1 => TokenCheck::Invalid, n => TokenCheck::Valid(id(u128::from(n) - 1)?) };
        let thread = ThreadInput {
            token,
            header_matches: headers.iter().map(|n| id(*n)).collect::<Result<_, _>>()?,
            subject_match: subject.map(id).transpose()?,
        };
        let decision = resolve_thread(&thread, &index);
        prop_assert_eq!(&decision, &resolve_thread(&thread, &index));
        if let TokenCheck::Valid(c) = token
            && index.iter().any(|k| k.id == c)
        {
            let target = match &decision {
                ThreadDecision::Attach { conversation, via, .. } => { prop_assert_eq!(*via, ThreadVia::Token); *conversation }
                ThreadDecision::NewLinked { previous, .. } => *previous,
                ThreadDecision::New | ThreadDecision::Bounce { .. } | ThreadDecision::AckBounce { .. } => {
                    return Err(TestCaseError::fail("jeton valide ignoré"));
                }
            };
            prop_assert_eq!(target, c);
        }
        // Jamais d'attache à un fil dont l'expéditeur n'est pas le contact, sauf par le jeton signé.
        if let ThreadDecision::Attach { via, sender, .. } = decision {
            prop_assert!(via == ThreadVia::Token || sender == SenderCheck::Contact);
        }
    }
}

/// Le numéro du sujet n'est lu qu'entre crochets, avec le préfixe de l'instance ; le premier valide l'emporte.
#[test]
fn ac_p1_t5_subject_number_needs_brackets_and_prefix() -> Result<(), Box<dyn std::error::Error>> {
    use domain::threading::subject_number;
    use domain::{ConversationNumber, ConversationPrefix};
    let ws = ConversationPrefix::parse("WS")?;
    let n = |v| ConversationNumber::new(v);
    assert_eq!(subject_number("Re: Horaires [WS-12]", &ws), Some(n(12)?));
    assert_eq!(subject_number("[AB-3] [WS-0] [WS-7] [WS-8]", &ws), Some(n(7)?));
    for subject in ["WS-12", "Re: [WS-12", "[ WS-12]", "[ws-12]", "[XWS-12]", "[WS-12 ]", "]WS-12[", ""] {
        assert_eq!(subject_number(subject, &ws), None, "{subject:?}");
    }
    Ok(())
}

/// Relecture de P1-T5a : un `From` égal au contact mais refusé par DMARC (`fail`, `permerror`) n'est le contact de
/// personne ; sans vérification ou avec `none`, l'adresse compte.
#[test]
fn ac_p1_t5_spoofed_contact_never_attaches() -> Result<(), Box<dyn std::error::Error>> {
    use domain::EmailAddress;
    use domain::auth::{AuthResults, AuthVerdict, Verified};
    use domain::parsed::{IdempotenceKey, ParsedEmail, Sender};
    use domain::threading::claimed_sender;
    let address = EmailAddress::parse("fidele@example.net")?;
    let email = |auth: AuthResults| ParsedEmail {
        message_id: None,
        key: IdempotenceKey::Raw,
        in_reply_to: vec![],
        references: vec![],
        from: Sender { raw: Some(address.as_str().into()), display_name: None, address: Some(address.clone()) },
        recipients: vec![],
        subject: String::new(),
        date: None,
        classification_headers: vec![],
        report: None,
        text: None,
        html: None,
        attachments: vec![],
        auth,
        suspicion: vec![],
        dsn: None,
        language: None,
    };
    let dmarc = |v| AuthResults::Trusted(Verified { dmarc: Some(v), ..Verified::default() });
    for refused in [AuthVerdict::Fail, AuthVerdict::PermError] {
        assert_eq!(claimed_sender(&email(dmarc(refused))), None, "{refused:?}");
    }
    for counted in
        [AuthResults::Unknown, dmarc(AuthVerdict::None), dmarc(AuthVerdict::Pass), dmarc(AuthVerdict::TempError)]
    {
        assert_eq!(claimed_sender(&email(counted.clone())), Some(&address), "{counted:?}");
    }
    Ok(())
}

/// P1-T5c2 : deux jetons valides pour deux conversations différentes s'annulent (on passe aux `Message-ID`) ; un jeton
/// valide l'emporte sur un faux ; `Delivered-To` vient en premier ; au-delà de 50 adresses, rien n'est lu.
#[test]
fn ac_p1_t5_conflicting_tokens_ignored() -> TestResult {
    let key = TestSigner(7);
    let signers: [&dyn ReplySigner; 1] = [&key];
    let (a, b) = (conv(11)?, conv(12)?);
    let addr = |id: &ConversationId| format!("support+{}@example.org", format_reply_tag(id, &key));
    let forged = format!("support+{}@example.org", format_reply_tag(&a, &TestSigner(8)));
    let token = |list: &[String]| recipients_token(list, "example.org", &signers);
    assert_eq!(token(&[addr(&a), addr(&b)]), RecipientToken::Conflict);
    assert_eq!(token(&[addr(&a), addr(&b)]).check(), TokenCheck::Invalid);
    assert_eq!(token(&[addr(&a), addr(&a).to_uppercase()]), RecipientToken::Valid(a));
    assert_eq!(token(&[forged.clone(), format!("<{}>", addr(&b))]), RecipientToken::Valid(b));
    assert_eq!(token(std::slice::from_ref(&forged)), RecipientToken::Invalid);
    assert_eq!(
        token(&[addr(&a).replace("example.org", "example.net"), "support+x@example.org".into()]),
        RecipientToken::Absent
    );
    let mut many = vec!["autre@example.net".to_owned(); limits::REPLY_TOKEN_MAX_ADDRESSES];
    many.push(addr(&a));
    assert_eq!(token(&many), RecipientToken::Absent, "au-delà de la borne, rien n'est lu");
    Ok(())
}

/// Audit du 7 déc. (S1) : un message rattaché par les en-têtes ou le sujet, sans DMARC `pass` pour le domaine exact du
/// `From`, n'est pas prouvé venir du contact : l'agent en est averti. Le jeton signé, lui, prouve l'adresse de réponse.
#[test]
fn ac_p1_t5_unverified_attach_flagged() -> TestResult {
    let a = conv(10)?;
    let via = |via| ThreadDecision::Attach { conversation: a, via, sender: SenderCheck::Contact };
    let aligned = AuthResults::Trusted(Verified {
        dmarc: Some(AuthVerdict::Pass),
        dmarc_from: Some("example.net".to_owned()),
        ..Verified::default()
    });
    let other_domain = AuthResults::Trusted(Verified {
        dmarc: Some(AuthVerdict::Pass),
        dmarc_from: Some("example.org".to_owned()),
        ..Verified::default()
    });
    let none = AuthResults::Trusted(Verified { dmarc: Some(AuthVerdict::None), ..Verified::default() });
    let bounce = ThreadDecision::Bounce {
        conversation: a,
        message: domain::MessageId::parse("0190a8f0-0000-7000-8000-0000000000e1")?,
        outcome: domain::bounce::BounceOutcome::Failed,
    };
    let ack = ThreadDecision::AckBounce {
        conversation: a,
        ack: domain::AckId::parse("0190a8f0-0000-7000-8000-0000000000e2")?,
        outcome: domain::bounce::BounceOutcome::Failed,
    };
    let from = Some("example.net");
    // (décision, authentification, attendu)
    let cases = [
        (via(ThreadVia::Headers), &AuthResults::Unknown, true),
        (via(ThreadVia::Subject), &AuthResults::Unknown, true),
        (via(ThreadVia::Subject), &none, true),
        (via(ThreadVia::Headers), &other_domain, true),
        (via(ThreadVia::Headers), &aligned, false),
        (via(ThreadVia::Subject), &aligned, false),
        (via(ThreadVia::Token), &AuthResults::Unknown, false),
        (bounce, &AuthResults::Unknown, true),
        (bounce, &aligned, false),
        (ack, &AuthResults::Unknown, true),
        (ack, &aligned, false),
        (ThreadDecision::New, &AuthResults::Unknown, false),
        (ThreadDecision::NewLinked { previous: a, sender: SenderCheck::Mismatch }, &AuthResults::Unknown, false),
    ];
    for (decision, auth, expected) in cases {
        assert_eq!(attached_unverified(&decision, auth, from), expected, "{decision:?} {auth:?}");
    }
    assert!(attached_unverified(&via(ThreadVia::Headers), &aligned, None), "domaine inconnu : jamais prouvé");
    Ok(())
}

/// Audit du 22 déc. 2026 (T9) : tous les numéros de l'instance sont retirés, et le retrait n'en forme pas de nouveau.
#[test]
fn ac_p1_t9b_numbers_removed_from_a_subject() -> Result<(), Box<dyn std::error::Error>> {
    let prefix = domain::ConversationPrefix::parse("WS")?;
    for (subject, left) in [
        ("Horaires [WS-12] urgent [WS-3]", "Horaires   urgent  "),
        ("[WS-12]] fin", " ] fin"),
        ("[WS-[WS-1]2]", "[WS- 2]"),
        ("[AB-1] [WS-01] [salle] [", "[AB-1] [WS-01] [salle] ["),
        ("", ""),
    ] {
        let got = domain::threading::without_numbers(subject, &prefix);
        assert_eq!(got, left, "{subject}");
        assert_eq!(domain::threading::subject_number(&got, &prefix), None, "{subject}");
    }
    Ok(())
}

/// P1-T17b : la suite déjà ouverte par le même expéditeur reçoit le message, comme rattachée par les en-têtes (donc
/// signalée sans DMARC, même avec un jeton) ; sans suite, ou pour toute autre décision, rien ne change.
#[test]
fn ac_p1_t17_follow_up_replaces_a_second_linked_conversation() -> TestResult {
    let (previous, next) = (conv(1)?, conv(2)?);
    let attached = ThreadDecision::Attach { conversation: next, via: ThreadVia::Headers, sender: SenderCheck::Contact };
    for sender in [SenderCheck::Contact, SenderCheck::Mismatch] {
        let linked = ThreadDecision::NewLinked { previous, sender };
        assert_eq!(follow_up(linked, Some(next)), attached);
        assert_eq!(follow_up(linked, None), linked);
    }
    assert!(attached_unverified(&attached, &AuthResults::Unknown, Some("example.net")));
    let token = ThreadDecision::Attach { conversation: previous, via: ThreadVia::Token, sender: SenderCheck::Mismatch };
    for decision in [ThreadDecision::New, token] {
        assert_eq!(follow_up(decision, Some(next)), decision);
    }
    Ok(())
}
