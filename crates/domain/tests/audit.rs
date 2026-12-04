//! P0-T6b : une entrée d'audit ne peut contenir que des codes, des identifiants, des nombres et des booléens (INV-11).

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditError, AuditTarget, AuditValue, IpHash};
use domain::{AgentId, limits};
use uuid::Uuid;

const AGENT: &str = "0190a8f0-0000-7000-8000-000000000001";

#[test]
fn ac_p0_t6_details_reject_personal_data() {
    // Un code n'accepte ni texte libre, ni email, ni nom, ni majuscule, ni chiffre en tête : rien qui identifie une personne.
    let refused = [
        "",
        "ali@example.org",
        "Connexion de Ali",
        "agent login",
        "Agent.login",
        "agent..login",
        ".agent",
        "agent.",
        "1agent",
        "agent-login",
        "عربي",
        "a.b.c.d.e",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", // 33 octets
    ];
    assert_eq!(refused.last().map(|s| s.len()), Some(limits::AUDIT_CODE_SEGMENT_MAX_BYTES + 1));
    for input in refused {
        assert_eq!(AuditCode::from_static(input), Err(AuditError::InvalidCode), "{input:?}");
    }
    // La grammaire seule n'arrête pas un nom latin en minuscules : c'est pourquoi un code ne vient que d'un littéral
    // (`from_static` exige une chaîne `'static`), jamais d'une saisie.
    for input in ["agent.login", "passkey.added", "a", "role_changed.to_admin.v2", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"] {
        assert_eq!(AuditCode::from_static(input).map(|c| c.as_str()), Ok(input));
    }

    // Une cible : un genre (lettres et _) et un identifiant non nul.
    let id = Uuid::parse_str(AGENT).unwrap();
    assert_eq!(AuditTarget::new("agent", id).map(|t| t.to_string()), Ok(format!("agent:{AGENT}")));
    for kind in ["", "ali@example.org", "agent.login", "Agent", "agent2"] {
        assert_eq!(AuditTarget::new(kind, id), Err(AuditError::InvalidTarget), "{kind:?}");
    }
    assert_eq!(AuditTarget::new("agent", Uuid::nil()), Err(AuditError::InvalidTarget));

    // Les détails sont bornés et chaque clé est unique.
    let mut details = AuditDetails::new();
    for n in 0..limits::AUDIT_DETAILS_MAX_ENTRIES {
        let key = AuditCode::from_static(Box::leak(format!("k{n}").into_boxed_str())).unwrap();
        assert_eq!(details.insert(key, AuditValue::Int(1)), Ok(()));
    }
    let extra = AuditCode::from_static("extra").unwrap();
    assert_eq!(details.insert(extra, AuditValue::Bool(true)), Err(AuditError::TooManyDetails));
    let mut details = AuditDetails::new();
    let key = AuditCode::from_static("passkeys").unwrap();
    assert_eq!(details.insert(key, AuditValue::Int(1)), Ok(()));
    assert_eq!(details.insert(key, AuditValue::Int(2)), Err(AuditError::DuplicateDetail));
    let dotted = AuditCode::from_static("passkey.count").unwrap();
    assert_eq!(details.insert(dotted, AuditValue::Int(1)), Err(AuditError::InvalidCode), "clé de détail à un segment");

    // Acteur : genre et identifiant toujours cohérents (même règle que la contrainte SQL).
    let agent = AuditActor::Agent(AgentId::parse(AGENT).unwrap());
    assert_eq!((agent.kind(), agent.id()), ("agent", Some(id)));
    assert_eq!((AuditActor::System.kind(), AuditActor::System.id()), ("system", None));
    assert_eq!((AuditActor::Bot.kind(), AuditActor::Bot.id()), ("bot", None));

    // L'empreinte d'IP fait 32 octets et ne s'affiche pas.
    let ip = IpHash::from_bytes([7; 32]);
    assert_eq!(ip.as_bytes(), &[7; 32]);
    assert!(!format!("{ip:?}").contains('7'));
}

#[test]
fn ac_p0_t6_audit_errors_never_echo_input() {
    const INPUT: &str = "zorro@example.org";
    for error in [AuditCode::from_static(INPUT).err(), AuditTarget::new(INPUT, Uuid::nil()).err()] {
        let error = error.unwrap();
        assert!(!error.to_string().contains("zorro") && !format!("{error:?}").contains("zorro"));
    }
}
