//! P1-T12e : actions d'une macro (SPEC F-MACRO-1) : étiquettes, assignation, statut. Liste fermée, bornée, relue à
//! chaque lecture ; appliquées à l'envoi de la réponse, comme dans Intercom (décision du propriétaire, 16 déc. 2026).

use domain::response_actions::{MacroActions, MacroAssign, MacroStatus, ResponseActionsError};
use domain::{AgentId, TagId, limits};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const TAG_A: &str = "0190a8f0-0000-7000-8000-0000000000a1";
const TAG_B: &str = "0190a8f0-0000-7000-8000-0000000000a2";
const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000b";

/// Chaque action se lit depuis sa forme stockée et y revient à l'identique ; aucune action : `none`.
#[test]
fn ac_p1_t12_macro_actions_round_trip() -> R {
    let actions = MacroActions::parse(&[TAG_A, TAG_B], Some(AGENT), Some("resolve"))?;
    assert_eq!(actions.tags(), [TagId::parse(TAG_A)?, TagId::parse(TAG_B)?]);
    assert_eq!(actions.assign(), Some(MacroAssign::Agent(AgentId::parse(AGENT)?)));
    assert_eq!(actions.status(), Some(MacroStatus::Resolve));
    let (tags, assign, status) = actions.to_parts();
    assert_eq!(
        MacroActions::parse(
            &tags.iter().map(String::as_str).collect::<Vec<_>>(),
            assign.as_deref(),
            status.as_deref()
        )?,
        actions
    );
    let me = MacroActions::parse(&[], Some("me"), Some("snooze:3600"))?;
    assert_eq!(me.assign(), Some(MacroAssign::Me));
    assert_eq!(me.status(), Some(MacroStatus::Snooze { secs: 3_600 }));
    assert_eq!(me.to_parts(), (Vec::new(), Some("me".to_owned()), Some("snooze:3600".to_owned())));
    let none = MacroActions::parse(&[], None, None)?;
    assert!(none.is_empty());
    // Une seule action suffit à rendre la liste non vide.
    assert!(!MacroActions::parse(&[TAG_A], None, None)?.is_empty());
    assert!(!MacroActions::parse(&[], Some("me"), None)?.is_empty());
    assert!(!MacroActions::parse(&[], None, Some("resolve"))?.is_empty());
    assert_eq!(none, MacroActions::none());
    // Une étiquette répétée ne compte qu'une fois, dans l'ordre de première apparition.
    assert_eq!(
        MacroActions::parse(&[TAG_B, TAG_A, TAG_B], None, None)?.tags(),
        [TagId::parse(TAG_B)?, TagId::parse(TAG_A)?]
    );
    Ok(())
}

/// Tout ce qui sort de la liste fermée est refusé : identifiant illisible, statut inconnu, délai hors des choix de
/// l'interface, trop d'étiquettes.
#[test]
fn ac_p1_t12_macro_actions_closed_list() {
    assert_eq!(MacroActions::parse(&["pas-un-id"], None, None), Err(ResponseActionsError::Tag));
    assert_eq!(MacroActions::parse(&[], Some("tout le monde"), None), Err(ResponseActionsError::Assign));
    for status in ["spam", "reopen", "snooze:60", "snooze:", "snooze:x", "Resolve", ""] {
        assert_eq!(MacroActions::parse(&[], None, Some(status)), Err(ResponseActionsError::Status), "{status}");
    }
    for secs in limits::SNOOZE_CHOICES_SECS {
        assert!(MacroActions::parse(&[], None, Some(&format!("snooze:{secs}"))).is_ok(), "{secs}");
    }
    let many: Vec<String> =
        (0..=limits::RESPONSE_ACTION_TAGS_MAX).map(|i| format!("0190a8f0-0000-7000-8000-{:012x}", i + 1)).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    assert_eq!(MacroActions::parse(&many, None, None), Err(ResponseActionsError::TooManyTags));
    assert!(MacroActions::parse(many.split_at(limits::RESPONSE_ACTION_TAGS_MAX).0, None, None).is_ok());
}
