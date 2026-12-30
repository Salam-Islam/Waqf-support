//! P0-T4 : autorisation par capacités. La matrice attendue est SPEC §0, recopiée ici à la main.

use domain::authz::{self, AccountState, CanIngest, Denied, Principal};
use domain::conversation::{Actor, ConversationStatus};
use domain::decide::{Command, Event, State, apply, decide};
use domain::rights::{Access, Extra, Extras, Right};
use domain::role_rights::{self, RoleRights};
use domain::{AgentId, ConversationId, IdError, Role, TagId, TagProposalId, Timestamp};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Le tableau d'avant P2-T39 : l'agent n'a aucun droit réglable, l'administrateur les a tous. Refusé, ce serait celui de départ, et ces tests échoueraient.
fn strict() -> RoleRights {
    RoleRights::new(&[], &role_rights::ADJUSTABLE.map(|(right, _)| right)).unwrap_or(RoleRights::STARTING)
}

fn agent(n: u128) -> Result<AgentId, IdError> {
    AgentId::from_uuid(Uuid::from_u128(n))
}

fn conversation(n: u128) -> Result<ConversationId, IdError> {
    ConversationId::from_uuid(Uuid::from_u128(n))
}

fn active(n: u128, role: Role) -> Result<Principal, Box<dyn std::error::Error>> {
    Ok(Principal::new(agent(n)?, role, (Extras::EMPTY, strict()), AccountState::Active)?)
}

/// Ce qu'un rôle peut faire, d'après SPEC §0. `✓` = permis.
/// Colonnes : répondre, note, traiter (assigner, taguer, statut), réception (D23, administrateur), modifier le bot,
/// inviter.
const MATRIX: [(Role, [bool; 6]); 5] = [
    (Role::Admin, [true, true, true, true, true, true]),
    (Role::Agent, [true, true, true, false, false, false]),
    (Role::KbEditor, [true, true, true, false, true, false]),
    (Role::Viewer, [false, false, false, false, false, false]),
    (Role::Owner, [true, true, true, true, true, true]),
];

/// Commandes de conversation × rôle, d'après SPEC §0 (« lire et traiter », notes, tags ; `viewer` : lecture seule).
/// Rôles dans l'ordre de `Role::ALL` : admin, agent, `kb_editor`, viewer, owner.
const COMMANDS: [(&str, [bool; 5]); 9] = [
    ("note", [true, true, true, false, true]),
    ("assign", [true, true, true, false, true]),
    ("unassign", [true, true, true, false, true]),
    ("tag", [true, true, true, false, true]),
    ("snooze", [true, true, true, false, true]),
    ("resolve", [true, true, true, false, true]),
    ("reopen", [true, true, true, false, true]),
    ("unsnooze", [true, true, true, false, true]),
    ("spam", [true, true, true, false, true]),
];

fn granted(p: &Principal) -> [bool; 6] {
    [
        authz::can_reply(p).is_ok(),
        authz::can_note(p).is_ok(),
        authz::can_assign(p).is_ok(),
        authz::can_reception(p).is_ok(),
        authz::can_edit_bot(p).is_ok(),
        authz::can_manage_team(p).is_ok(),
    ]
}

/// La commande `name`, si `p` obtient la capacité qu'elle exige.
fn build(name: &str, p: &Principal) -> Result<Option<Command>, Box<dyn std::error::Error>> {
    let (other, tag, until) = (agent(2)?, TagId::from_uuid(Uuid::from_u128(9))?, Timestamp::from_unix_micros(10)?);
    Ok(match name {
        "note" => authz::can_note(p).ok().map(|cap| Command::AddNote { cap }),
        "assign" => authz::can_assign(p).ok().map(|cap| Command::Assign { cap, agent: other }),
        "unassign" => authz::can_assign(p).ok().map(|cap| Command::Unassign { cap }),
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
    let open = Command::Open { cap: CanIngest::for_reception_job(), id: conversation(7)? };
    let opened = apply(&State::NotOpened, decide(&State::NotOpened, open, now)?.events())?;
    assert_eq!(Role::ALL.len(), MATRIX.len());
    for (column, role) in Role::ALL.into_iter().enumerate() {
        let p = active(1, role)?;
        assert_eq!(MATRIX.iter().find(|(r, _)| *r == role).map(|(_, g)| *g), Some(granted(&p)), "rôle {role:?}");
        for (name, allowed) in COMMANDS {
            let command = build(name, &p)?;
            assert_eq!(command.is_some(), allowed[column], "{name} par {role:?}");
            // Construite : `decide` l'accepte (sauf rouvrir et réveiller, invalides sur une conversation ouverte, et désassigner, sans
            // effet faute d'assigné)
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
                Err(e) => {
                    assert!(["reopen", "unsnooze", "unassign"].contains(&name), "{name} par {role:?} refusée : {e}");
                }
            }
        }
    }
    assert_eq!(authz::can_reply(&active(1, Role::Viewer)?).err(), Some(Denied::Role));
    Ok(())
}

/// P5-T14a : le propriétaire a d'office tout ce que peut l'administrateur (rôles emboîtés, ADR 0020) ; la base le
/// connaît depuis P5-T14b (migration 0048).
#[test]
fn ac_p5_t14_owner_has_every_admin_capability() -> TestResult {
    assert_eq!(granted(&active(1, Role::Owner)?), [true; 6]);
    assert_eq!(Role::parse("owner"), Some(Role::Owner));
    Ok(())
}

/// P5-T14c1 : les droits que demande chaque capacité (colonnes de `granted`), recopiés à la main de SPEC §0.
/// Administrer (D17) et la base de connaissances (les quatre droits de `kb_editor`) sont provisoires : ces capacités
/// se scindent par geste au lot c2.
const RIGHTS_OF: [&[Right]; 6] = [
    &[Right::HandleConversations],
    &[Right::HandleConversations],
    &[Right::HandleConversations],
    &[Right::Reception],
    &[Right::EditBot],
    &[Right::ManageTeam],
];

/// Les droits en plus dont le bit `i` de `bits` est mis.
fn extras_of(bits: u8) -> Extras {
    let chosen: Vec<Extra> =
        Extra::ALL.into_iter().enumerate().filter(|(i, _)| bits >> i & 1 == 1).map(|(_, e)| e).collect();
    Extras::from_list(&chosen)
}

/// P5-T14c1 : pour chaque rôle et chacune des 256 combinaisons de droits en plus, une capacité est donnée si et
/// seulement si le droit qu'elle demande est permis ; une combinaison interdite (droit en plus hors agent, D11 sans
/// D10, D14 sans D13) ne donne aucun `Principal`.
#[test]
fn ac_p5_t14_capabilities_follow_rights() -> TestResult {
    let mut refused = 0;
    for role in Role::ALL {
        for bits in 0..=u8::MAX {
            let extras = extras_of(bits);
            let built = Principal::new(agent(1)?, role, (extras, strict()), AccountState::Active);
            if let Ok(access) = Access::new(role, extras, strict()) {
                let expected = RIGHTS_OF.map(|rights| rights.iter().all(|r| access.allows(*r)));
                let principal = built?;
                assert_eq!(granted(&principal), expected, "{role:?} {bits:#010b}");
                assert!(Right::ALL.iter().all(|r| principal.allows(*r) == access.allows(*r)), "{role:?} {bits:#010b}");
            } else {
                assert_eq!(built.err(), Some(Denied::Grants), "{role:?} {bits:#010b}");
                refused += 1;
            }
        }
    }
    // Agent : 256 - 64 - 64 + 16 = 144 combinaisons valides ; les 4 autres rôles n'admettent que la combinaison vide.
    assert_eq!(refused, 5 * 256 - 144 - 4);
    // Les quatre droits de `kb_editor` donnent ce que donne ce rôle.
    let four = [Extra::EditBot, Extra::PublishBot, Extra::EditHelpCenter, Extra::PublishHelpCenter];
    let editor = Principal::new(agent(1)?, Role::Agent, (Extras::from_list(&four), strict()), AccountState::Active)?;
    assert_eq!(granted(&editor), granted(&active(1, Role::KbEditor)?));
    Ok(())
}

#[test]
fn ac_p0_t4_disabled_agent_gets_no_capability() -> TestResult {
    for role in Role::ALL {
        assert_eq!(
            Principal::new(agent(1)?, role, (Extras::EMPTY, strict()), AccountState::Disabled).err(),
            Some(Denied::Disabled),
            "{role:?}"
        );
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
fn ac_p0_t4_role_names_match_sql_enum() {
    let names: Vec<&str> = Role::ALL.iter().map(Role::as_str).collect();
    assert_eq!(names, ["admin", "agent", "kb_editor", "viewer", "owner"]);
    assert_eq!(Role::parse("kb_editor"), Some(Role::KbEditor));
    assert_eq!(Role::parse("Admin"), None);
}

fn opened() -> Result<State, Box<dyn std::error::Error>> {
    let open = Command::Open { cap: CanIngest::for_reception_job(), id: conversation(7)? };
    let decided = decide(&State::NotOpened, open, Timestamp::from_unix_micros(1)?)?;
    assert_eq!(decided.actor(), Actor::System);
    Ok(apply(&State::NotOpened, decided.events())?)
}

/// P1-T1 : l'ouverture vient du job de réception (`CanIngest`) ; son auteur est le système, jamais un agent.
#[test]
fn ac_p1_t1_open_recorded_as_system() -> TestResult {
    let state = opened()?;
    assert!(matches!(state, State::Opened(_)));
    Ok(())
}

/// P1-T1 : un email des indésirables classe la conversation en spam au nom du système.
#[test]
fn ac_p1_t1_system_spam_recorded_as_system() -> TestResult {
    let now = Timestamp::from_unix_micros(2)?;
    let decided = decide(&opened()?, Command::MarkSpamBySystem { cap: CanIngest::for_reception_job() }, now)?;
    assert_eq!(decided.actor(), Actor::System);
    assert_eq!(
        decided.events(),
        [Event::StatusChanged { to: ConversationStatus::Spam { at: now, by: Actor::System } }]
    );
    Ok(())
}

/// P5-T14c2a : capacités par geste, recopiées à la main de SPEC §0 : catalogue des étiquettes (D6), réception des
/// emails (D23), réponses publiques de la bibliothèque (D5, ou D10 car les textes du bot en sont).
fn by_gesture(p: &Principal) -> [bool; 3] {
    [authz::can_manage_tags(p).is_ok(), authz::can_reception(p).is_ok(), authz::can_edit_shared_responses(p).is_ok()]
}

const GESTURE_RIGHTS: [&[Right]; 3] =
    [&[Right::TagCatalog], &[Right::Reception], &[Right::SharedMacros, Right::EditBot]];

#[test]
fn ac_p5_t14_capabilities_by_gesture() -> TestResult {
    for role in Role::ALL {
        for bits in 0..=u8::MAX {
            let extras = extras_of(bits);
            let Ok(access) = Access::new(role, extras, strict()) else { continue };
            let p = Principal::new(agent(3)?, role, (extras, strict()), AccountState::Active)?;
            let expected = GESTURE_RIGHTS.map(|any| any.iter().any(|r| access.allows(*r)));
            assert_eq!(by_gesture(&p), expected, "{role:?} {bits:#010b}");
        }
    }
    // D'office : administrateur et propriétaire ; ni agent ni observateur ; le rédacteur (`kb_editor` = agent + D10,
    // D11, D13, D14) garde les réponses publiques par D10.
    for (role, expected) in [
        (Role::Admin, [true; 3]),
        (Role::Owner, [true; 3]),
        (Role::Agent, [false; 3]),
        (Role::Viewer, [false; 3]),
        (Role::KbEditor, [false, false, true]),
    ] {
        assert_eq!(by_gesture(&active(3, role)?), expected, "{role:?}");
    }
    // Cochés sur un agent : chacun ouvre son geste, et seulement lui.
    let tags = Principal::new(
        agent(3)?,
        Role::Agent,
        (Extras::from_list(&[Extra::TagCatalog]), strict()),
        AccountState::Active,
    )?;
    assert_eq!(by_gesture(&tags), [true, false, false]);
    let shared = Extras::from_list(&[Extra::SharedMacros]);
    assert_eq!(
        by_gesture(&Principal::new(agent(3)?, Role::Agent, (shared, strict()), AccountState::Active)?),
        [false, false, true]
    );
    let bot = Extras::from_list(&[Extra::EditBot]);
    assert_eq!(
        by_gesture(&Principal::new(agent(3)?, Role::Agent, (bot, strict()), AccountState::Active)?),
        [false, false, true]
    );
    assert_eq!(authz::can_manage_tags(&tags).map(|c| c.agent()), Ok(agent(3)?));
    assert_eq!(authz::can_reception(&active(3, Role::Admin)?).map(|c| c.agent()), Ok(agent(3)?));
    assert_eq!(authz::can_edit_shared_responses(&tags).err(), Some(Denied::Role));
    Ok(())
}

/// P4-T4c, SPEC §0 : la réponse groupée (D24) est à l'administrateur et au propriétaire, ou à l'agent à qui elle est
/// cochée ; aucun autre droit en plus ne la donne.
#[test]
fn ac_p4_t4_bulk_reply_needs_its_right() -> TestResult {
    for role in Role::ALL {
        let expected = matches!(role, Role::Admin | Role::Owner);
        assert_eq!(authz::can_bulk_reply(&active(3, role)?).is_ok(), expected, "{role:?}");
    }
    for bits in 0..=u8::MAX {
        let extras = extras_of(bits);
        let Ok(p) = Principal::new(agent(3)?, Role::Agent, (extras, strict()), AccountState::Active) else { continue };
        let expected = if extras.contains(Extra::BulkReply) { Ok(agent(3)?) } else { Err(Denied::Role) };
        assert_eq!(authz::can_bulk_reply(&p).map(|c| c.agent()), expected, "{bits:#010b}");
    }
    Ok(())
}

/// Décision du 23 déc. 2026 : la capacité dit si l'auteur administre ; D5 ou D10 coché sur un agent n'y suffit pas.
#[test]
fn ac_p1_t12_shared_responses_cap_says_who_administers() -> TestResult {
    let bot =
        Principal::new(agent(3)?, Role::Agent, (Extras::from_list(&[Extra::EditBot]), strict()), AccountState::Active)?;
    assert_eq!(authz::can_edit_shared_responses(&bot).map(|c| c.administers()), Ok(false));
    for role in [Role::Admin, Role::Owner] {
        assert_eq!(authz::can_edit_shared_responses(&active(3, role)?).map(|c| c.administers()), Ok(true), "{role:?}");
    }
    Ok(())
}

/// P5-T15f : envoyer une image demande D13 (centre d'aide) ou D10 (bot) ; aucun autre droit en plus n'y suffit.
#[test]
fn ac_p5_t15_images_added_by_help_or_bot_editors() -> TestResult {
    for role in Role::ALL {
        let expected = matches!(role, Role::Admin | Role::Owner | Role::KbEditor);
        assert_eq!(authz::can_add_images(&active(3, role)?).is_ok(), expected, "{role:?}");
    }
    for bits in 0..=u8::MAX {
        let extras = extras_of(bits);
        let Ok(p) = Principal::new(agent(3)?, Role::Agent, (extras, strict()), AccountState::Active) else { continue };
        let either = extras.contains(Extra::EditBot) || extras.contains(Extra::EditHelpCenter);
        let expected = if either { Ok(agent(3)?) } else { Err(Denied::Role) };
        assert_eq!(authz::can_add_images(&p).map(|c| c.agent()), expected, "{bits:#010b}");
    }
    Ok(())
}

/// P5-T3d (SPEC §0, D22) : importer, exporter le bot et caviarder une version ; aucun droit en plus ne les donne.
#[test]
fn ac_p5_t3_administer_bot_admin_only() -> TestResult {
    for role in Role::ALL {
        for bits in 0..=u8::MAX {
            let extras = extras_of(bits);
            if Access::new(role, extras, strict()).is_err() {
                continue;
            }
            let p = Principal::new(agent(4)?, role, (extras, strict()), AccountState::Active)?;
            let expected = if matches!(role, Role::Admin | Role::Owner) { Some(agent(4)?) } else { None };
            assert_eq!(authz::can_administer_bot(&p).map(|c| c.agent()).ok(), expected, "{role:?} {bits:#010b}");
        }
    }
    Ok(())
}

/// P5-T14c2b : capacités du bot, recopiées à la main de SPEC §0 : modifier (D10), mettre en ligne et revenir à une
/// version (D11), relancer (D12). La relance dit aussi si l'auteur administre (G11 : après un arrêt « compte peut-être
/// volé », seul un administrateur ou un propriétaire relance).
fn bot_gestures(p: &Principal) -> [bool; 5] {
    [
        authz::can_stop_bot(p).is_ok(),
        authz::can_edit_bot(p).is_ok(),
        authz::can_publish_bot(p).is_ok(),
        authz::can_resume_bot(p).is_ok(),
        authz::can_resume_bot(p).is_ok_and(|cap| cap.administers()),
    ]
}

#[test]
fn ac_p5_t14_bot_capabilities_follow_rights() -> TestResult {
    for role in Role::ALL {
        for bits in 0..=u8::MAX {
            let extras = extras_of(bits);
            let Ok(access) = Access::new(role, extras, strict()) else { continue };
            let p = Principal::new(agent(4)?, role, (extras, strict()), AccountState::Active)?;
            let expected = [
                access.allows(Right::StopBot),
                access.allows(Right::EditBot),
                access.allows(Right::PublishBot),
                access.allows(Right::ResumeBot),
                access.allows(Right::ResumeBot) && matches!(role, Role::Admin | Role::Owner),
            ];
            assert_eq!(bot_gestures(&p), expected, "{role:?} {bits:#010b}");
        }
    }
    for (role, expected) in [
        (Role::Admin, [true; 5]),
        (Role::Owner, [true; 5]),
        (Role::KbEditor, [true, true, true, false, false]),
        (Role::Agent, [true, false, false, false, false]),
        (Role::Viewer, [false; 5]),
    ] {
        assert_eq!(bot_gestures(&active(4, role)?), expected, "{role:?}");
    }
    let resume = Principal::new(
        agent(4)?,
        Role::Agent,
        (Extras::from_list(&[Extra::ResumeBot]), strict()),
        AccountState::Active,
    )?;
    assert_eq!(bot_gestures(&resume), [true, false, false, true, false]);
    assert_eq!(authz::can_stop_bot(&resume).map(|c| c.agent()), Ok(agent(4)?));
    assert_eq!(authz::can_resume_bot(&resume).map(|c| c.agent()), Ok(agent(4)?));
    assert_eq!(authz::can_edit_bot(&active(4, Role::Admin)?).map(|c| c.agent()), Ok(agent(4)?));
    assert_eq!(authz::can_publish_bot(&active(4, Role::Admin)?).map(|c| c.agent()), Ok(agent(4)?));
    Ok(())
}

/// P1-T16b (SPEC §0, D2) : fusionner deux fiches contact est un geste de traitement.
#[test]
fn ac_p1_t16_merge_contacts_needs_handling_right() -> Result<(), Box<dyn std::error::Error>> {
    for role in Role::ALL {
        assert_eq!(authz::can_merge_contacts(&active(6, role)?).is_ok(), role != Role::Viewer, "{role:?}");
    }
    assert_eq!(authz::can_merge_contacts(&active(6, Role::Viewer)?).err(), Some(Denied::Role));
    assert_eq!(authz::can_merge_contacts(&active(6, Role::Agent)?).map(|c| c.agent()), Ok(agent(6)?));
    Ok(())
}

/// P1-T16d (SPEC §0, D2) : corriger une fiche contact aussi.
#[test]
fn ac_p1_t16_edit_contact_needs_handling_right() -> Result<(), Box<dyn std::error::Error>> {
    for role in Role::ALL {
        assert_eq!(authz::can_edit_contact(&active(6, role)?).is_ok(), role != Role::Viewer, "{role:?}");
    }
    assert_eq!(authz::can_edit_contact(&active(6, Role::Viewer)?).err(), Some(Denied::Role));
    assert_eq!(authz::can_edit_contact(&active(6, Role::Agent)?).map(|c| c.agent()), Ok(agent(6)?));
    Ok(())
}

/// P1-T7c1 (SPEC §0, D1 et D2) : ouvrir une pièce jointe est un geste de traitement ; l'observateur lit les demandes
/// « sans les pièces jointes ».
#[test]
fn ac_p1_t7_open_attachment_needs_handling_right() -> Result<(), Box<dyn std::error::Error>> {
    for role in Role::ALL {
        let p = active(6, role)?;
        assert_eq!(authz::can_open_attachment(&p).is_ok(), role != Role::Viewer, "{role:?}");
    }
    assert_eq!(authz::can_open_attachment(&active(6, Role::Viewer)?).err(), Some(Denied::Role));
    assert_eq!(authz::can_open_attachment(&active(6, Role::Agent)?).map(|c| c.agent()), Ok(agent(6)?));
    Ok(())
}

/// F-REPORT-4, AC-REPORT-4 : chaque rôle, pour tous les agents, pour soi et pour un autre.
#[test]
fn ac_p2_t6b_who_sees_agent_figures() -> TestResult {
    let (me, other) = (agent(1)?, agent(2)?);
    let refused = Err(Denied::Role);
    for (role, all, own, another) in [
        (Role::Owner, Ok(None), Ok(Some(me)), Ok(Some(other))),
        (Role::Admin, Ok(None), Ok(Some(me)), Ok(Some(other))),
        (Role::Agent, Ok(Some(me)), Ok(Some(me)), refused),
        (Role::KbEditor, Ok(Some(me)), Ok(Some(me)), refused),
        (Role::Viewer, refused, refused, refused),
    ] {
        let p = active(1, role)?;
        let seen = |asked| authz::can_see_agent_figures(&p, asked).map(|cap| cap.only());
        assert_eq!((seen(None), seen(Some(me)), seen(Some(other))), (all, own, another), "{role:?}");
        assert!(authz::can_see_reports(&p).is_ok(), "{role:?} voit les totaux");
    }
    Ok(())
}

/// P5-T11 : les changements en attente du bot se voient avec D8, jamais par un observateur (BOT §10).
#[test]
fn ac_p5_t11_following_the_bot_follows_d8() -> TestResult {
    for (role, allowed) in [(Role::Viewer, false), (Role::Agent, true), (Role::Admin, true), (Role::Owner, true)] {
        assert_eq!(authz::can_follow_bot(&active(3, role)?).is_ok(), allowed, "{role:?}");
    }
    Ok(())
}

/// P5-T5 : la version du bot en ligne se voit avec D7, observateur compris (BOT §10).
#[test]
fn ac_p5_t5_online_bot_follows_d7() -> TestResult {
    for role in [Role::Viewer, Role::Agent, Role::Admin, Role::Owner] {
        assert!(authz::can_see_bot(&active(3, role)?).is_ok(), "{role:?}");
    }
    Ok(())
}

/// P2-T24 : le journal se lit avec D18 (administrateur et propriétaire), jamais sinon.
#[test]
fn ac_p2_t24_audit_reading_follows_d18() -> TestResult {
    for (role, allowed) in [(Role::Viewer, false), (Role::Agent, false), (Role::Admin, true), (Role::Owner, true)] {
        assert_eq!(authz::can_read_audit(&active(3, role)?).is_ok(), allowed, "{role:?}");
    }
    Ok(())
}

/// D21 : le propriétaire seul, même face à un administrateur qui lit le journal ; la capacité garde qui exporte.
#[test]
fn ac_p2_t24_audit_export_follows_d21() -> TestResult {
    for (role, allowed) in [(Role::Viewer, false), (Role::Agent, false), (Role::Admin, false), (Role::Owner, true)] {
        let by = authz::can_export_audit(&active(3, role)?).ok().map(|cap| cap.agent());
        assert_eq!(by, allowed.then_some(agent(3)?), "{role:?}");
    }
    Ok(())
}

/// P2-T26b : propose une étiquette qui peut en poser une (D2) et n'a pas le catalogue (D6), et personne d'autre.
#[test]
fn ac_p2_t26_who_proposes_a_tag() -> TestResult {
    for role in Role::ALL {
        for bits in 0..=u8::MAX {
            let extras = extras_of(bits);
            let Ok(access) = Access::new(role, extras, strict()) else { continue };
            let p = Principal::new(agent(3)?, role, (extras, strict()), AccountState::Active)?;
            let expected = access.allows(Right::HandleConversations) && !access.allows(Right::TagCatalog);
            assert_eq!(authz::can_propose_tags(&p).is_ok(), expected, "{role:?} {bits:#010b}");
        }
    }
    assert_eq!(authz::can_propose_tags(&active(3, Role::Agent)?).map(|c| c.agent()), Ok(agent(3)?));
    for role in [Role::Viewer, Role::Admin, Role::Owner] {
        assert_eq!(authz::can_propose_tags(&active(3, role)?).err(), Some(Denied::Role), "{role:?}");
    }
    Ok(())
}

#[test]
fn ac_p2_t26_proposal_id_round_trips() -> Result<(), IdError> {
    let text = "0193b5f0-0000-7000-8000-0000000000b1";
    assert_eq!(TagProposalId::parse(text)?.as_uuid().hyphenated().to_string(), text);
    Ok(())
}
