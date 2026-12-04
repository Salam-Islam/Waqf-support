//! Preuves Kani (VERIFICATION §2). Compilé seulement par `cargo kani`.

use uuid::Uuid;

use crate::authz::{AccountState, CanAssign, CanIngest, CanNote, Principal, can_assign, can_note};
use crate::conversation::{Actor, ConversationStatus, Sensitivity, Trigger, transition};
use crate::decide::{Command, Conversation, State, apply, decide};
use crate::ids::{AgentId, ConversationId, TagId};
use crate::limits;
use crate::reference::expected;
use crate::role::Role;
use crate::timestamp::Timestamp;
use crate::version::Version;

/// La valeur d'un résultat dont on suppose (`kani::assume`) qu'il est `Ok`.
fn assumed<T, E>(result: Result<T, E>) -> T {
    kani::assume(result.is_ok());
    match result {
        Ok(value) => value,
        Err(_) => unreachable!(),
    }
}

fn any_time() -> Timestamp {
    assumed(Timestamp::from_unix_micros(kani::any()))
}

fn any_uuid() -> Uuid {
    let n: u128 = kani::any();
    kani::assume(n != 0);
    Uuid::from_u128(n)
}

fn any_agent() -> AgentId {
    assumed(AgentId::from_uuid(any_uuid()))
}

fn any_actor() -> Actor {
    if kani::any() { Actor::System } else { Actor::Agent(any_agent()) }
}

fn any_principal() -> Principal {
    assumed(Principal::new(any_agent(), Role::ALL[usize::from(kani::any::<u8>() % 4)], AccountState::Active))
}

/// Capacités d'un rôle quelconque, supposées accordées (les refus d'`authz` sont testés à part).
fn any_handler() -> CanAssign {
    assumed(can_assign(&any_principal()))
}

fn any_noter() -> CanNote {
    assumed(can_note(&any_principal()))
}

fn any_sensitivity() -> Sensitivity {
    if kani::any() { Sensitivity::Sensitive } else { Sensitivity::Normal }
}

fn any_status() -> ConversationStatus {
    match kani::any::<u8>() % 6 {
        0 => ConversationStatus::Open,
        1 => ConversationStatus::Pending { since: any_time() },
        2 => ConversationStatus::Snoozed { until: any_time() },
        3 => ConversationStatus::Resolved { at: any_time(), by: any_actor() },
        4 => ConversationStatus::Closed { at: any_time() },
        _ => ConversationStatus::Spam { at: any_time(), by: any_actor() },
    }
}

fn any_trigger() -> Trigger {
    match kani::any::<u8>() % 11 {
        0 => Trigger::MessageReceived,
        1 => Trigger::PublicReplySent,
        2 => Trigger::Snooze { until: any_time() },
        3 => Trigger::Timer,
        4 => Trigger::Unsnooze,
        5 => Trigger::Resolve { by: any_actor() },
        6 => Trigger::AutoResolve,
        7 => Trigger::AutoClose,
        8 => Trigger::Reopen,
        9 => Trigger::MarkSpam { by: any_actor() },
        _ => Trigger::NotSpam,
    }
}

/// K1 : pour tout statut et tout événement, `transition()` ne panique pas et rend exactement ce que dit la table
/// (un statut permis, ou un refus).
#[kani::proof]
fn kani_transition_total_and_sound() {
    let (from, trigger, sensitivity, now) = (any_status(), any_trigger(), any_sensitivity(), any_time());
    assert!(transition(&from, &trigger, sensitivity, now) == expected(&from, &trigger, sensitivity, now));
}

/// Une conversation ouverte quelconque. `tags` vaut `[None; …]` sauf pour le harnais des tags.
fn any_conversation(tags: [Option<TagId>; limits::MAX_TAGS_PER_CONVERSATION]) -> Conversation {
    Conversation {
        id: assumed(ConversationId::from_uuid(any_uuid())),
        status: any_status(),
        sensitivity: any_sensitivity(),
        assignee: if kani::any() { Some(any_agent()) } else { None },
        tags,
        version: assumed(Version::new(kani::any())),
    }
}

/// Une étape : acceptée, `apply` réussit et `version` + 1 exactement ; refusée, l'état est inchangé.
fn check_step(before: Conversation, command: Command) {
    let state = State::Opened(Box::new(before.clone()));
    match decide(&state, command, any_time()) {
        Ok(decided) => match apply(&state, decided.events()) {
            Ok(State::Opened(after)) => assert!(after.version.get() == before.version.get() + 1),
            _ => unreachable!(),
        },
        Err(_) => assert!(state == State::Opened(Box::new(before))),
    }
}

// K3 par récurrence (VERIFICATION §2), découpée par famille de commandes. Hors du harnais des tags, ils sont vides :
// seuls `Command::Tag` et `Event::Tagged` les lisent (`tag_event`), les autres chemins les recopient tels quels.

/// K3, commandes de statut : mettre en attente, résoudre, rouvrir, réveiller, spam (agent ou système).
#[kani::proof]
#[kani::unwind(21)]
fn kani_version_monotonic_status() {
    let command = match kani::any::<u8>() % 6 {
        0 => Command::Snooze { cap: any_handler(), until: any_time() },
        1 => Command::Resolve { cap: any_handler() },
        2 => Command::Reopen { cap: any_handler() },
        3 => Command::Unsnooze { cap: any_handler() },
        4 => Command::MarkSpamBySystem { cap: CanIngest::for_reception_job() },
        _ => Command::MarkSpam { cap: any_handler() },
    };
    check_step(any_conversation([None; limits::MAX_TAGS_PER_CONVERSATION]), command);
}

/// K3, ouverture (refusée sur une conversation déjà ouverte), note et assignation.
#[kani::proof]
#[kani::unwind(21)]
fn kani_version_monotonic_note_assign() {
    let command = match kani::any::<u8>() % 3 {
        0 => Command::Open {
            cap: CanIngest::for_reception_job(),
            id: assumed(ConversationId::from_uuid(any_uuid())),
            sensitivity: any_sensitivity(),
        },
        1 => Command::AddNote { cap: any_noter() },
        _ => Command::Assign { cap: any_handler(), agent: any_agent() },
    };
    check_step(any_conversation([None; limits::MAX_TAGS_PER_CONVERSATION]), command);
}

/// K3, tags : chaque emplacement est quelconque (vide ou n'importe quel tag, doublons compris).
#[kani::proof]
#[kani::unwind(21)]
fn kani_version_monotonic_tag() {
    let tags = core::array::from_fn(|_| if kani::any() { Some(assumed(TagId::from_uuid(any_uuid()))) } else { None });
    check_step(any_conversation(tags), Command::Tag { cap: any_handler(), tag: assumed(TagId::from_uuid(any_uuid())) });
}
