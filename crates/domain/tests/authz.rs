//! P0-T4 : autorisation par capacités. La matrice attendue est SPEC §0, recopiée ici à la main.

use domain::authz::{self, AccountState, CanIngest, Denied, Principal};
use domain::conversation::{Actor, ConversationStatus, DomainError, Sensitivity};
use domain::decide::{Command, Event, State, apply, decide};
use domain::{AgentId, ConversationId, IdError, Role, TagId, Timestamp};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn agent(n: u128) -> Result<AgentId, IdError> {
    AgentId::from_uuid(Uuid::from_u128(n))
}

fn conversation(n: u128) -> Result<ConversationId, IdError> {
    ConversationId::from_uuid(Uuid::from_u128(n))
}

fn active(n: u128, role: Role) -> Result<Principal, Box<dyn std::error::Error>> {
    Ok(Principal::new(agent(n)?, role, AccountState::Active)?)
}

/// Ce qu'un rôle peut faire, d'après SPEC §0. `✓` = permis.
/// Colonnes : répondre, note, traiter (assigner, taguer, statut), administrer, éditer la base de connaissances, inviter.
const MATRIX: [(Role, [bool; 6]); 4] = [
    (Role::Admin, [true, true, true, true, true, true]),
    (Role::Agent, [true, true, true, false, false, false]),
    (Role::KbEditor, [true, true, true, false, true, false]),
    (Role::Viewer, [false, false, false, false, false, false]),
];

/// Commandes de conversation × rôle, d'après SPEC §0 (« lire et traiter », notes, tags ; `viewer` : lecture seule).
/// Rôles dans l'ordre de `Role::ALL` : admin, agent, `kb_editor`, viewer.
const COMMANDS: [(&str, [bool; 4]); 8] = [
    ("note", [true, true, true, false]),
    ("assign", [true, true, true, false]),
    ("tag", [true, true, true, false]),
    ("snooze", [true, true, true, false]),
    ("resolve", [true, true, true, false]),
    ("reopen", [true, true, true, false]),
    ("unsnooze", [true, true, true, false]),
    ("spam", [true, true, true, false]),
];

fn granted(p: &Principal) -> [bool; 6] {
    [
        authz::can_reply(p).is_ok(),
        authz::can_note(p).is_ok(),
        authz::can_assign(p).is_ok(),
        authz::can_admin(p).is_ok(),
        authz::can_edit_kb(p).is_ok(),
        authz::can_invite_agent(p).is_ok(),
    ]
}

/// La commande `name`, si `p` obtient la capacité qu'elle exige.
fn build(name: &str, p: &Principal) -> Result<Option<Command>, Box<dyn std::error::Error>> {
    let (other, tag, until) = (agent(2)?, TagId::from_uuid(Uuid::from_u128(9))?, Timestamp::from_unix_micros(10)?);
    Ok(match name {
        "note" => authz::can_note(p).ok().map(|cap| Command::AddNote { cap }),
        "assign" => authz::can_assign(p).ok().map(|cap| Command::Assign { cap, agent: other }),
        "tag" => authz::can_assign(p).ok().map(|cap| Command::Tag { cap, tag }),
        "snooze" => authz::can_assign(p).ok().map(|cap| Command::Snooze { cap, until }),
        "resolve" => authz::can_assign(p).ok().map(|cap| Command::Resolve { cap }),
        "reopen" => authz::can_assign(p).ok().map(|cap| Command::Reopen { cap }),
        "unsnooze" => authz::can_assign(p).ok().map(|cap| Command::Unsnooze { cap }),
        "spam" => authz::can_assign(p).ok().map(|cap| Command::MarkSpam { cap }),
        _ => None,
    })
}

#[test]
fn ac_p0_t4_permission_matrix_exhaustive() -> TestResult {
    let now = Timestamp::from_unix_micros(1)?;
    let open =
        Command::Open { cap: CanIngest::for_reception_job(), id: conversation(7)?, sensitivity: Sensitivity::Normal };
    let opened = apply(&State::NotOpened, decide(&State::NotOpened, open, now)?.events())?;
    assert_eq!(Role::ALL.len(), MATRIX.len());
    for (column, role) in Role::ALL.into_iter().enumerate() {
        let p = active(1, role)?;
        assert_eq!(MATRIX.iter().find(|(r, _)| *r == role).map(|(_, g)| *g), Some(granted(&p)), "rôle {role:?}");
        for (name, allowed) in COMMANDS {
            let command = build(name, &p)?;
            assert_eq!(command.is_some(), allowed[column], "{name} par {role:?}");
            // Construite : `decide` l'accepte (sauf rouvrir et réveiller, invalides sur une conversation ouverte)
            // et l'auteur éventuel est l'agent de la capacité, jamais une donnée d'entrée.
            let Some(command) = command else { continue };
            match decide(&opened, command, now) {
                // P0-T5c : la décision porte l'agent de la capacité comme auteur.
                Ok(decided) => match (decided.actor() == Actor::Agent(p.agent()), decided.events()) {
                    (false, _) => panic!("{name} par {role:?} : auteur différent de la capacité"),
                    (true, [Event::InternalNoteAdded { author }]) => assert_eq!(*author, p.agent()),
                    (
                        true,
                        [
                            Event::StatusChanged {
                                to: ConversationStatus::Resolved { by, .. } | ConversationStatus::Spam { by, .. },
                            },
                        ],
                    ) => {
                        assert_eq!(*by, Actor::Agent(p.agent()));
                    }
                    _ => {}
                },
                Err(e) => assert!(["reopen", "unsnooze"].contains(&name), "{name} par {role:?} refusée : {e}"),
            }
        }
    }
    assert_eq!(authz::can_reply(&active(1, Role::Viewer)?).err(), Some(Denied::Role));
    Ok(())
}

#[test]
fn ac_p0_t4_disabled_agent_gets_no_capability() -> TestResult {
    for role in Role::ALL {
        assert_eq!(Principal::new(agent(1)?, role, AccountState::Disabled).err(), Some(Denied::Disabled), "{role:?}");
    }
    Ok(())
}

#[test]
fn ac_p0_t4_capability_carries_its_agent() -> TestResult {
    let p = active(5, Role::Agent)?;
    assert_eq!(authz::can_reply(&p).map(|c| c.agent()), Ok(agent(5)?));
    assert_eq!(authz::can_note(&p).map(|c| c.agent()), Ok(agent(5)?));
    assert_eq!(authz::can_assign(&p).map(|c| c.agent()), Ok(agent(5)?));
    assert_eq!((p.agent(), p.role()), (agent(5)?, Role::Agent));
    Ok(())
}

#[test]
fn ac_p0_t4_sensitive_resolution_needs_admin_second_agent() -> TestResult {
    let (first, target) = (active(1, Role::Agent)?, conversation(7)?);
    for role in Role::ALL {
        let second = active(2, role)?;
        let got =
            authz::can_resolve_sensitive(&first, &second, target).map(|c| (c.agent(), c.second(), c.conversation()));
        let want = if role == Role::Admin { Ok((agent(1)?, agent(2)?, target)) } else { Err(Denied::Role) };
        assert_eq!(got, want, "2ᵉ validation par {role:?}");
    }
    let admin = active(1, Role::Admin)?;
    assert_eq!(authz::can_resolve_sensitive(&admin, &admin, target).err(), Some(Denied::SameAgent));
    let viewer = active(3, Role::Viewer)?;
    assert_eq!(authz::can_resolve_sensitive(&viewer, &admin, target).err(), Some(Denied::Role));
    Ok(())
}

#[test]
fn ac_p0_t4_role_names_match_sql_enum() {
    let names: Vec<&str> = Role::ALL.iter().map(Role::as_str).collect();
    assert_eq!(names, ["admin", "agent", "kb_editor", "viewer"]);
    assert_eq!(Role::parse("kb_editor"), Some(Role::KbEditor));
    assert_eq!(Role::parse("Admin"), None);
}

fn opened(sensitivity: Sensitivity) -> Result<State, Box<dyn std::error::Error>> {
    let open = Command::Open { cap: CanIngest::for_reception_job(), id: conversation(7)?, sensitivity };
    let decided = decide(&State::NotOpened, open, Timestamp::from_unix_micros(1)?)?;
    assert_eq!(decided.actor(), Actor::System);
    Ok(apply(&State::NotOpened, decided.events())?)
}

/// P1-T1 : l'ouverture vient du job de réception (`CanIngest`) ; son auteur est le système, jamais un agent.
#[test]
fn ac_p1_t1_open_recorded_as_system() -> TestResult {
    let state = opened(Sensitivity::Normal)?;
    assert!(matches!(state, State::Opened(_)));
    Ok(())
}

/// P1-T1 : un email des indésirables classe la conversation en spam au nom du système.
#[test]
fn ac_p1_t1_system_spam_recorded_as_system() -> TestResult {
    let now = Timestamp::from_unix_micros(2)?;
    let decided =
        decide(&opened(Sensitivity::Normal)?, Command::MarkSpamBySystem { cap: CanIngest::for_reception_job() }, now)?;
    assert_eq!(decided.actor(), Actor::System);
    assert_eq!(
        decided.events(),
        [Event::StatusChanged { to: ConversationStatus::Spam { at: now, by: Actor::System } }]
    );
    Ok(())
}

/// P1-T1 (condition C de l'architecte) : le système ne cache jamais une demande sensible dans le spam ; un agent non plus
/// depuis l'audit G6 (P1-T8a) : seul un admin le peut.
#[test]
fn ac_p1_t1_system_spam_never_hides_sensitive() -> TestResult {
    let (state, now) = (opened(Sensitivity::Sensitive)?, Timestamp::from_unix_micros(2)?);
    let refused = decide(&state, Command::MarkSpamBySystem { cap: CanIngest::for_reception_job() }, now);
    assert_eq!(refused.err(), Some(DomainError::SensitiveNeverSpamBySystem));
    let cap = authz::can_assign(&active(1, Role::Agent)?)?;
    assert_eq!(decide(&state, Command::MarkSpam { cap }, now).err(), Some(DomainError::SensitiveRequiresAdmin));
    let cap = authz::can_admin(&active(2, Role::Admin)?)?;
    assert!(decide(&state, Command::MarkSpamByAdmin { cap }, now).is_ok());
    Ok(())
}
