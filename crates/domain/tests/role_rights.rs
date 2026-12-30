//! P2-T39 (F-RBAC-6) : le tableau des droits réglé par le propriétaire.

use std::time::Duration;

use domain::authz::{self, AccountState, Principal};
use domain::bot_rules::KeyLockout;
use domain::rights::{Access, Extra, Extras, ManageError, Right, TeamChange, may_change};
use domain::role_rights::{self, ADJUSTABLE, RoleRights, RoleRightsError, RoleRules, Schedule};
use domain::{AgentId, Role, Timestamp};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const ALL_ROLES: [Role; 5] = [Role::Viewer, Role::Agent, Role::KbEditor, Role::Admin, Role::Owner];
/// SPEC §0, recopié à la main : ce que chacun peut toujours, et ce que seul le propriétaire peut.
const EVERYONE: [u8; 3] = [1, 7, 15];
const AGENTS: [u8; 4] = [2, 4, 8, 9];
const OWNER_ONLY: [u8; 3] = [19, 20, 21];
/// Les valeurs de départ de l'agent, choisies par le propriétaire.
const AGENT_STARTS_WITH: [u8; 5] = [5, 6, 10, 13, 23];
/// D11 exige D10, D14 exige D13.
const NEEDS: [(Right, Right); 2] =
    [(Right::PublishBot, Right::EditBot), (Right::PublishHelpCenter, Right::EditHelpCenter)];

fn all() -> Vec<Right> {
    ADJUSTABLE.iter().map(|(right, _)| *right).collect()
}

fn at(seconds: i64) -> Result<Timestamp, Box<dyn std::error::Error>> {
    Ok(Timestamp::from_unix_micros(seconds * 1_000_000)?)
}

/// Vérifie les 24 droits de chaque rôle contre les deux listes cochées.
fn check(agent: &[Right], admin: &[Right]) -> TestResult {
    let table = RoleRights::new(agent, admin)?;
    for role in ALL_ROLES {
        let access = Access::new(role, Extras::EMPTY, table)?;
        for right in Right::ALL {
            let n = right.number();
            let kb = role == Role::KbEditor && [10, 11, 13, 14].contains(&n);
            let expected = role == Role::Owner
                || EVERYONE.contains(&n)
                || (AGENTS.contains(&n) && role != Role::Viewer)
                || kb
                || match role {
                    Role::Agent | Role::KbEditor => agent.contains(&right),
                    Role::Admin => admin.contains(&right),
                    Role::Viewer | Role::Owner => false,
                };
            assert_eq!(access.allows(right), expected, "{role:?} {right:?} agent {agent:?} admin {admin:?}");
            assert!(!OWNER_ONLY.contains(&n) || !access.allows(right) || role == Role::Owner);
        }
    }
    Ok(())
}

/// AC-RBAC-6-1 : les 2¹⁴ colonnes possibles de l'agent, puis de l'administrateur.
#[test]
fn ac_p2_t39_rights_table_exhaustive() -> TestResult {
    let every = all();
    assert_eq!(every.len(), 14);
    let numbers: Vec<u8> = every.iter().map(|right| right.number()).collect();
    assert_eq!(numbers, [3, 5, 6, 10, 11, 12, 13, 14, 16, 17, 18, 22, 23, 24]);
    let twice = RoleRights::new(&[], &[Right::BulkReply, Right::BulkReply])?;
    assert!(twice.admin_has(Right::BulkReply), "un nom donné deux fois compte une fois");
    let mut valid = 0;
    for bits in 0..1u32 << 14 {
        let chosen: Vec<Right> =
            every.iter().enumerate().filter(|(i, _)| bits & (1 << i) != 0).map(|(_, right)| *right).collect();
        let missing = NEEDS.iter().find(|(right, needed)| chosen.contains(right) && !chosen.contains(needed));
        if let Some((_, needed)) = missing {
            assert_eq!(RoleRights::new(&[], &chosen), Err(RoleRightsError::Requires(*needed)));
            assert_eq!(RoleRights::new(&chosen, &every), Err(RoleRightsError::Requires(*needed)));
            continue;
        }
        check(&chosen, &every)?;
        check(&chosen, &chosen)?;
        check(&[], &chosen)?;
        valid += 1;
    }
    assert_eq!(valid, 3 * 3 * (1 << 10));
    Ok(())
}

/// Aucun tableau, même vide, n'ôte un droit au propriétaire ; aucun ne dispense de la clé ni ne donne D19 à D21.
#[test]
fn ac_p2_t39_owner_never_loses_a_right() -> TestResult {
    for table in [RoleRights::new(&[], &[])?, RoleRights::STARTING, RoleRights::new(&all(), &all())?] {
        let owner = Access::new(Role::Owner, Extras::EMPTY, table)?;
        assert!(Right::ALL.into_iter().all(|right| owner.allows(right)));
        assert!(owner.administers());
    }
    for right in Right::ALL.into_iter().filter(|right| !all().contains(right)) {
        assert!(!RoleRights::is_adjustable(right));
        assert_eq!(RoleRights::new(&[], &[right]), Err(RoleRightsError::Fixed(right)));
        assert_eq!(RoleRights::new(&[right], &all()), Err(RoleRightsError::Fixed(right)));
        assert_eq!(role_rights::name(right), None);
    }
    Ok(())
}

#[test]
fn ac_p2_t39_starting_values_are_the_owners() {
    for (right, name) in ADJUSTABLE {
        assert_eq!(RoleRights::STARTING.agent_has(right), AGENT_STARTS_WITH.contains(&right.number()), "{right:?}");
        assert!(RoleRights::STARTING.admin_has(right) && RoleRights::is_adjustable(right));
        assert_eq!((role_rights::name(right), role_rights::parse(name)), (Some(name), Some(right)));
        // Le même droit porte le même nom, réglé pour tous ou donné à une personne.
        if let Some(extra) = Extra::ALL.into_iter().find(|extra| extra.right() == right) {
            assert_eq!(extra.as_str(), name);
        }
    }
    assert_eq!(role_rights::parse("data_export"), None);
    assert_eq!(RoleRules::STARTING, RoleRules { rights: RoleRights::STARTING, wait: None });
}

#[test]
fn ac_p2_t39_admin_has_at_least_what_the_agent_has() {
    assert_eq!(RoleRights::new(&[Right::AuditLog], &[]), Err(RoleRightsError::AdminLacks(Right::AuditLog)));
    assert!(RoleRights::new(&[Right::AuditLog], &[Right::AuditLog]).is_ok());
}

/// Un agent qui gère l'équipe : ni administrateur, ni propriétaire, ni lui-même, et seulement les droits de son rôle.
#[test]
fn ac_p2_t39_agent_managing_the_team_gives_only_what_the_role_has() -> TestResult {
    let (me, other) = (AgentId::from_uuid(Uuid::from_u128(1))?, AgentId::from_uuid(Uuid::from_u128(2))?);
    let table = RoleRights::new(&[Right::ManageTeam, Right::TagCatalog], &all())?;
    // Un droit en plus ne se donne pas en cascade.
    let access = Access::new(Role::Agent, Extras::from_list(&[Extra::BulkReply]), table)?;
    assert!(access.allows(Right::BulkReply) && !access.administers());
    for extra in Extra::ALL {
        assert_eq!(access.may_give(extra), extra == Extra::TagCatalog, "{extra:?}");
    }
    let ok = |change: TeamChange| may_change(me, access, &change).is_ok();
    for role in ALL_ROLES {
        let below = matches!(role, Role::Viewer | Role::Agent | Role::KbEditor);
        assert_eq!(ok(TeamChange::Account { target: other, role }), below, "{role:?}");
        assert_eq!(ok(TeamChange::Invite { role }), matches!(role, Role::Viewer | Role::Agent), "{role:?}");
        assert_eq!(ok(TeamChange::SetExtras { target: other, role }), role == Role::Agent, "{role:?}");
        assert!(!ok(TeamChange::SetRole { target: other, from: Role::Agent, to: Role::Admin }));
    }
    let own = TeamChange::SetExtras { target: me, role: Role::Agent };
    assert_eq!(may_change(me, access, &own), Err(ManageError::OwnAccount));
    // Un administrateur à qui l'équipe est retirée ne gère et ne donne plus rien.
    let admin = Access::new(Role::Admin, Extras::EMPTY, RoleRights::new(&[], &[Right::TagCatalog])?)?;
    assert!(admin.administers() && !admin.may_give(Extra::TagCatalog));
    let invite = TeamChange::Invite { role: Role::Viewer };
    assert_eq!(may_change(me, admin, &invite), Err(ManageError::NotAllowed));
    let owner = Access::new(Role::Owner, Extras::EMPTY, RoleRights::new(&[], &[])?)?;
    assert!(Extra::ALL.into_iter().all(|extra| owner.may_give(extra)));
    Ok(())
}

/// G11 : gérer l'équipe ne fait pas d'un agent un administrateur ; sans l'équipe, un administrateur le reste.
#[test]
fn ac_p2_t39_managing_the_team_is_not_administering() -> TestResult {
    let me = AgentId::from_uuid(Uuid::from_u128(1))?;
    let every = RoleRights::new(&all(), &all())?;
    let agent = Principal::new(me, Role::Agent, (Extras::EMPTY, every), AccountState::Active)?;
    assert!(!authz::can_resume_bot(&agent)?.administers());
    assert!(!authz::can_edit_shared_responses(&agent)?.administers());
    assert!(authz::can_manage_team(&agent)?.access().may_give(Extra::ResumeBot));
    assert!(authz::can_change_sensitive_settings(&agent).is_err() && authz::can_export_everything(&agent).is_err());
    let few = RoleRights::new(&[], &[Right::ResumeBot, Right::SharedMacros])?;
    let admin = Principal::new(me, Role::Admin, (Extras::EMPTY, few), AccountState::Active)?;
    assert!(authz::can_resume_bot(&admin)?.administers() && authz::can_edit_shared_responses(&admin)?.administers());
    assert!(authz::can_manage_team(&admin).is_err());
    Ok(())
}

#[test]
fn ac_p2_t39_no_wait_unless_chosen() -> TestResult {
    let now = at(1_000_000)?;
    let start = Schedule { current: RoleRules::STARTING, next: None };
    let more = RoleRules { rights: RoleRights::new(&all(), &all())?, wait: None };
    assert_eq!(start.ask(more, now)?, Schedule { current: more, next: None });
    // Cocher l'attente en même temps qu'un ajout : cet ajout-là vaut encore tout de suite.
    let waiting = RoleRules { wait: KeyLockout::from_hours(5), ..more };
    assert_eq!(start.ask(waiting, now)?, Schedule { current: waiting, next: None });
    Ok(())
}

#[test]
fn ac_p2_t39_chosen_wait_holds_additions_never_removals() -> TestResult {
    let now = at(1_000_000)?;
    let five = KeyLockout::from_hours(5);
    let base = RoleRules { rights: RoleRights::new(&[Right::TagCatalog], &all())?, wait: five };
    let start = Schedule { current: base, next: None };
    let end = now.checked_add(Duration::from_hours(5))?;

    let fewer = RoleRules { rights: RoleRights::new(&[], &all())?, wait: five };
    assert_eq!(start.ask(fewer, now)?, Schedule { current: fewer, next: None });

    // Retirer l'un et ajouter l'autre : le retrait vaut déjà, l'ajout attend.
    let swap = RoleRules { rights: RoleRights::new(&[Right::AuditLog], &all())?, wait: five };
    let asked = start.ask(swap, now)?;
    assert_eq!(asked, Schedule { current: fewer, next: Some((swap, end)) });
    assert_eq!(asked.asked(), swap);
    assert_eq!(asked.settled(end.checked_sub(Duration::from_micros(1))?), asked);
    assert_eq!(asked.settled(end), Schedule { current: swap, next: None });
    // Redemander la même chose ne repousse rien ; redemander le tableau en vigueur abandonne l'ajout.
    let later = now.checked_add(Duration::from_hours(1))?;
    assert_eq!(asked.ask(swap, later)?, asked);
    assert_eq!(asked.ask(fewer, later)?, Schedule { current: fewer, next: None });

    // Décocher ou raccourcir l'attente attend aussi ; l'allonger vaut tout de suite.
    let none = RoleRules { wait: None, ..base };
    assert_eq!(start.ask(none, now)?, Schedule { current: base, next: Some((none, end)) });
    let longer = RoleRules { wait: KeyLockout::from_hours(6), ..base };
    assert_eq!(start.ask(longer, now)?, Schedule { current: longer, next: None });
    // La colonne de l'administrateur suit la même règle : le droit retiré l'est, l'ajouté attend.
    let admin = |right| RoleRights::new(&[], &[right]).map(|rights| RoleRules { rights, wait: base.wait });
    let (before, asks) = (Schedule { current: admin(Right::Settings)?, next: None }, admin(Right::AuditLog)?);
    let nothing = RoleRules { rights: RoleRights::new(&[], &[])?, wait: base.wait };
    assert_eq!(before.ask(asks, now)?, Schedule { current: nothing, next: Some((asks, end)) });
    assert!(base.loosened_by(swap) && base.loosened_by(none));
    assert!(!base.loosened_by(base) && !base.loosened_by(fewer) && !base.loosened_by(longer));
    Ok(())
}
