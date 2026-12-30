//! P5-T14a : rôles et droits (SPEC §0, ADR 0020). Le tableau attendu est recopié à la main depuis SPEC §0.

use std::time::Duration;

use domain::rights::{
    Access, Extra, Extras, Grant, GrantError, GrantLength, ManageError, Right, TeamChange, active_extras, may_change,
};
use domain::role_rights::{self, RoleRights};
use domain::{AgentId, IdError, Role, Timestamp};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const DAY: Duration = Duration::from_hours(24);

/// Rôles du modèle, du plus faible au plus fort.
const ROLES: [Role; 4] = [Role::Viewer, Role::Agent, Role::Admin, Role::Owner];

/// SPEC §0, ligne par ligne : numéro, droit, observateur, agent, administrateur, propriétaire, droit en plus qui le donne à un agent.
const TABLE: [(u8, Right, [bool; 4], Option<Extra>); 24] = [
    (1, Right::SeeConversations, [true, true, true, true], None),
    (7, Right::SeeBot, [true, true, true, true], None),
    (15, Right::SeeReports, [true, true, true, true], None),
    (2, Right::HandleConversations, [false, true, true, true], None),
    (4, Right::PersonalMacros, [false, true, true, true], None),
    (8, Right::FollowBot, [false, true, true, true], None),
    (9, Right::StopBot, [false, true, true, true], None),
    (5, Right::SharedMacros, [false, false, true, true], Some(Extra::SharedMacros)),
    (6, Right::TagCatalog, [false, false, true, true], Some(Extra::TagCatalog)),
    (24, Right::BulkReply, [false, false, true, true], Some(Extra::BulkReply)),
    (10, Right::EditBot, [false, false, true, true], Some(Extra::EditBot)),
    (11, Right::PublishBot, [false, false, true, true], Some(Extra::PublishBot)),
    (12, Right::ResumeBot, [false, false, true, true], Some(Extra::ResumeBot)),
    (13, Right::EditHelpCenter, [false, false, true, true], Some(Extra::EditHelpCenter)),
    (14, Right::PublishHelpCenter, [false, false, true, true], Some(Extra::PublishHelpCenter)),
    (23, Right::Reception, [false, false, true, true], None),
    (3, Right::PersonData, [false, false, true, true], None),
    (22, Right::AdministerBot, [false, false, true, true], None),
    (16, Right::ManageTeam, [false, false, true, true], None),
    (17, Right::Settings, [false, false, true, true], None),
    (18, Right::AuditLog, [false, false, true, true], None),
    (19, Right::ManageAdmins, [false, false, false, true], None),
    (20, Right::SensitiveSettings, [false, false, false, true], None),
    (21, Right::DataExport, [false, false, false, true], None),
];

/// Droits marqués « clé » dans SPEC §0.
const REAUTH: [u8; 8] = [3, 11, 12, 16, 19, 20, 21, 22];

fn subset(bits: u16) -> Extras {
    let chosen: Vec<Extra> =
        Extra::ALL.into_iter().enumerate().filter(|(i, _)| bits & (1 << i) != 0).map(|(_, extra)| extra).collect();
    Extras::from_list(&chosen)
}

fn agent(n: u128) -> Result<AgentId, IdError> {
    AgentId::from_uuid(Uuid::from_u128(n))
}

fn at(seconds: i64) -> Result<Timestamp, Box<dyn std::error::Error>> {
    Ok(Timestamp::from_unix_micros(seconds * 1_000_000)?)
}

/// Le tableau d'avant P2-T39 : l'agent n'a aucun droit réglable, l'administrateur les a tous. Refusé, ce serait celui de départ, et ces tests échoueraient.
fn strict() -> RoleRights {
    RoleRights::new(&[], &role_rights::ADJUSTABLE.map(|(right, _)| right)).unwrap_or(RoleRights::STARTING)
}

fn plain(role: Role) -> Result<Access, GrantError> {
    Access::new(role, Extras::EMPTY, strict())
}

#[test]
fn ac_p5_t14_rights_table_exhaustive() {
    assert_eq!(Right::ALL.len(), 24);
    for (number, right, _, _) in TABLE {
        assert_eq!(right.number(), number, "{right:?}");
        assert_eq!(right.needs_reauth(), REAUTH.contains(&number), "clé de {right:?}");
    }
    let mut checked = 0;
    for (column, role) in ROLES.into_iter().enumerate() {
        for bits in 0..256 {
            let extras = subset(bits);
            let Ok(access) = Access::new(role, extras, strict()) else { continue };
            for (_, right, by_role, extra) in TABLE {
                let base = by_role.get(column).copied().unwrap_or(false);
                let added = extra.is_some_and(|e| role == Role::Agent && extras.contains(e));
                assert_eq!(access.allows(right), base || added, "{role:?} {bits:#010b} {right:?}");
                checked += 1;
            }
        }
    }
    // Agent : toutes les combinaisons qui respectent les deux dépendances (3 × 3 × 2⁴ = 144) ; autres rôles : aucun droit en plus.
    assert_eq!(checked, (144 + 3) * 24);
}

#[test]
fn ac_p5_t14_grant_on_non_agent_refused() {
    for role in [Role::Viewer, Role::Admin, Role::Owner, Role::KbEditor] {
        for extra in Extra::ALL {
            assert_eq!(
                Access::new(role, Extras::from_list(&[extra]), strict()),
                Err(GrantError::NotAnAgent),
                "{role:?} {extra:?}"
            );
        }
        assert!(Access::new(role, Extras::EMPTY, strict()).is_ok());
    }
}

#[test]
fn ac_p5_t14_grant_dependencies_enforced() {
    let refused = [(Extra::PublishBot, Extra::EditBot), (Extra::PublishHelpCenter, Extra::EditHelpCenter)];
    for (extra, needed) in refused {
        assert_eq!(Access::new(Role::Agent, Extras::from_list(&[extra]), strict()), Err(GrantError::Requires(needed)));
        assert!(Access::new(Role::Agent, Extras::from_list(&[extra, needed]), strict()).is_ok());
    }
    assert!(Access::new(Role::Agent, Extras::from_list(&[Extra::ResumeBot]), strict()).is_ok());
}

#[test]
fn ac_p5_t14_kb_editor_keeps_rights_until_converted() -> TestResult {
    let legacy = Access::new(Role::KbEditor, Extras::EMPTY, strict())?;
    let converted = Access::new(
        Role::Agent,
        Extras::from_list(&[Extra::EditBot, Extra::PublishBot, Extra::EditHelpCenter, Extra::PublishHelpCenter]),
        strict(),
    )?;
    for right in Right::ALL {
        assert_eq!(legacy.allows(right), converted.allows(right), "{right:?}");
    }
    Ok(())
}

#[test]
fn ac_p5_t14_extras_names_match_sql() {
    let names: Vec<&str> = Extra::ALL.iter().map(|e| e.as_str()).collect();
    assert_eq!(
        names,
        [
            "bot_edit",
            "bot_publish",
            "bot_resume",
            "kb_edit",
            "kb_publish",
            "shared_macros",
            "tag_catalog",
            "bulk_reply"
        ]
    );
    for extra in Extra::ALL {
        assert_eq!(Extra::parse(extra.as_str()), Some(extra));
    }
    assert_eq!(Extra::parse("admin"), None);
    assert_eq!(Extras::from_list(&[Extra::EditBot, Extra::EditBot]).iter().count(), 1);
}

#[test]
fn ac_p5_t14_grant_duration_bounds() -> TestResult {
    assert_eq!(GrantLength::days(0), Err(GrantError::Duration));
    assert_eq!(GrantLength::days(91), Err(GrantError::Duration));
    let start = at(1_000_000)?;
    for days in [1, 90] {
        let grant = Grant::new(Extra::PublishBot, start, GrantLength::days(days)?)?;
        assert_eq!(grant.ends_at(), Some(start.checked_add(DAY * u32::from(days))?));
    }
    assert_eq!(Grant::new(Extra::ResumeBot, start, GrantLength::FOREVER)?.ends_at(), None);
    for extra in Extra::ALL {
        assert_eq!(Grant::stored(extra, None)?.extra(), extra);
    }
    assert_eq!(Grant::stored(Extra::PublishBot, Some(start))?.ends_at(), Some(start));
    for extra in Extra::ALL.into_iter().filter(|e| !matches!(e, Extra::PublishBot | Extra::ResumeBot)) {
        assert_eq!(Grant::new(extra, start, GrantLength::days(5)?), Err(GrantError::CannotExpire(extra)));
        assert_eq!(Grant::stored(extra, Some(start)), Err(GrantError::CannotExpire(extra)));
        assert!(Grant::new(extra, start, GrantLength::FOREVER).is_ok());
    }
    Ok(())
}

#[test]
fn ac_p5_t14_revoked_or_expired_grant_refused() -> TestResult {
    let start = at(1_000_000)?;
    let publish = Grant::new(Extra::PublishBot, start, GrantLength::days(1)?)?;
    let edit = Grant::new(Extra::EditBot, start, GrantLength::FOREVER)?;
    let end = start.checked_add(DAY)?;
    let before = active_extras(&[edit, publish], end.checked_sub(Duration::from_micros(1))?);
    assert!(before.contains(Extra::PublishBot) && before.contains(Extra::EditBot));
    let after = active_extras(&[edit, publish], end);
    assert!(!after.contains(Extra::PublishBot) && after.contains(Extra::EditBot));
    assert!(!Access::new(Role::Agent, after, strict())?.allows(Right::PublishBot));
    // Retiré = absent de la liste lue : le droit tombe au calcul suivant.
    assert!(!Access::new(Role::Agent, active_extras(&[], start), strict())?.allows(Right::EditBot));
    Ok(())
}

#[test]
fn ac_p5_t14_cannot_change_own_rights() -> TestResult {
    let me = agent(1)?;
    for role in ROLES {
        let changes = [
            TeamChange::SetRole { target: me, from: role, to: Role::Viewer },
            TeamChange::SetExtras { target: me, role },
            TeamChange::Account { target: me, role },
        ];
        for change in changes {
            assert_eq!(may_change(me, plain(role)?, &change), Err(ManageError::OwnAccount), "{role:?} {change:?}");
        }
    }
    Ok(())
}

#[test]
fn ac_p5_t14_admin_cannot_touch_admin_or_owner() -> TestResult {
    let (me, other) = (agent(1)?, agent(2)?);
    let ok = |actor: Role, change: TeamChange| plain(actor).is_ok_and(|actor| may_change(me, actor, &change).is_ok());
    for actor in [Role::Viewer, Role::Agent, Role::KbEditor] {
        assert!(!ok(actor, TeamChange::Invite { role: Role::Viewer }), "{actor:?}");
        assert!(!ok(actor, TeamChange::Account { target: other, role: Role::Viewer }), "{actor:?}");
    }
    for target in [Role::Admin, Role::Owner] {
        assert!(!ok(Role::Admin, TeamChange::Invite { role: target }));
        assert!(!ok(Role::Admin, TeamChange::Account { target: other, role: target }));
        assert!(!ok(Role::Admin, TeamChange::SetRole { target: other, from: target, to: Role::Agent }));
        assert!(!ok(Role::Admin, TeamChange::SetRole { target: other, from: Role::Agent, to: target }));
    }
    for target in [Role::Viewer, Role::Agent] {
        assert!(ok(Role::Admin, TeamChange::Invite { role: target }));
        assert!(ok(Role::Admin, TeamChange::Account { target: other, role: target }));
    }
    assert!(ok(Role::Admin, TeamChange::SetRole { target: other, from: Role::Viewer, to: Role::Agent }));
    assert!(ok(Role::Admin, TeamChange::SetRole { target: other, from: Role::KbEditor, to: Role::Agent }));
    assert!(ok(Role::Admin, TeamChange::SetExtras { target: other, role: Role::Agent }));
    assert!(!ok(Role::Admin, TeamChange::SetExtras { target: other, role: Role::Viewer }));
    // Le propriétaire gère les administrateurs, jamais un propriétaire (commande du serveur seulement, G9).
    assert!(ok(Role::Owner, TeamChange::Invite { role: Role::Admin }));
    assert!(ok(Role::Owner, TeamChange::SetRole { target: other, from: Role::Admin, to: Role::Agent }));
    assert!(ok(Role::Owner, TeamChange::Account { target: other, role: Role::Admin }));
    assert!(!ok(Role::Owner, TeamChange::Invite { role: Role::Owner }));
    assert!(!ok(Role::Owner, TeamChange::SetRole { target: other, from: Role::Admin, to: Role::Owner }));
    assert!(!ok(Role::Owner, TeamChange::Account { target: other, role: Role::Owner }));
    // Plus aucun `kb_editor` ne s'attribue.
    assert!(!ok(Role::Owner, TeamChange::Invite { role: Role::KbEditor }));
    assert!(!ok(Role::Owner, TeamChange::SetRole { target: other, from: Role::Agent, to: Role::KbEditor }));
    Ok(())
}

/// Oracle de « qui peut changer quoi », recopié à la main de SPEC §0 et SECURITY §4 (G9, G10). Ordre : `ALL_ROLES`.
const ALL_ROLES: [Role; 5] = [Role::Viewer, Role::Agent, Role::KbEditor, Role::Admin, Role::Owner];
/// `MANAGES[acteur][cible]` : l'acteur gère une personne de ce rôle (comptes, droits, rôle de départ).
const MANAGES: [[bool; 5]; 5] = [
    [false, false, false, false, false],
    [false, false, false, false, false],
    [false, false, false, false, false],
    [true, true, true, false, false],
    [true, true, true, true, false],
];
/// `GIVES[acteur][rôle]` : l'acteur peut donner ce rôle (invitation ou changement de rôle).
const GIVES: [[bool; 5]; 5] = [
    [false, false, false, false, false],
    [false, false, false, false, false],
    [false, false, false, false, false],
    [true, true, false, false, false],
    [true, true, false, true, false],
];

#[test]
fn ac_p5_t14_team_changes_exhaustive() -> TestResult {
    let (me, other) = (agent(1)?, agent(2)?);
    let cell =
        |table: &[[bool; 5]; 5], a: usize, b: usize| table.get(a).and_then(|row| row.get(b)).copied() == Some(true);
    for (a, actor) in ALL_ROLES.into_iter().enumerate() {
        let access = plain(actor)?;
        for (t, role) in ALL_ROLES.into_iter().enumerate() {
            let check = |change: TeamChange, expected: bool| {
                assert_eq!(may_change(me, access, &change).is_ok(), expected, "{actor:?} {change:?}");
            };
            check(TeamChange::Invite { role }, cell(&GIVES, a, t));
            check(TeamChange::Account { target: other, role }, cell(&MANAGES, a, t));
            check(TeamChange::SetExtras { target: other, role }, role == Role::Agent && cell(&MANAGES, a, t));
            for (n, to) in ALL_ROLES.into_iter().enumerate() {
                let expected = t != n && cell(&MANAGES, a, t) && cell(&GIVES, a, n);
                check(TeamChange::SetRole { target: other, from: role, to }, expected);
            }
        }
    }
    Ok(())
}
