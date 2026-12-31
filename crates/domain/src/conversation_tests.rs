//! P0-T3 : machine à états, `decide()` et `apply()`. Tests internes à la crate pour partager le modèle de référence
//! (`reference.rs`) avec les preuves Kani et pour construire des états quelconques.

use proptest::prelude::*;
use proptest::strategy::ValueTree;
use uuid::Uuid;

use crate::authz::{
    AccountState, CanAssign, CanIngest, CanNote, CanReception, CanRecordSend, CanReply, Principal, can_assign,
    can_note, can_reception, can_reply,
};
use crate::catalogue::CatalogueField;
use crate::conversation::{Actor, ConversationStatus, DomainError, Outcome, Priority, Trigger, transition};
use crate::decide::{Command, Conversation, Event, SinceQueued, State, apply, decide, language_from_email};
use crate::ids::{AgentId, BulletinId, CatalogueItemId, ConversationId, MessageId, TagId};
use crate::limits;
use crate::locale::Locale;
use crate::reference::{Cell, Kind, TABLE, cell, execute, expected, trigger_of};
use crate::reply::{ReplyBody, ReplyBodyError};
use crate::role::Role;
use crate::routing::{Given, Why};
use crate::sla::{AutoDelays, auto_due};
use crate::timestamp::Timestamp;
use crate::version::Version;

fn t(micros: i64) -> Timestamp {
    Timestamp::from_unix_micros(micros).unwrap()
}
fn agent(n: u128) -> AgentId {
    AgentId::from_uuid(Uuid::from_u128(n)).unwrap()
}
/// Capacités d'un agent de rôle `agent` (P0-T4).
fn handler(n: u128) -> CanAssign {
    can_assign(
        &Principal::new(
            agent(n),
            Role::Agent,
            (crate::rights::Extras::EMPTY, crate::role_rights::RoleRights::STARTING),
            AccountState::Active,
        )
        .unwrap(),
    )
    .unwrap()
}
fn admin(n: u128) -> CanReception {
    can_reception(
        &Principal::new(
            agent(n),
            Role::Admin,
            (crate::rights::Extras::EMPTY, crate::role_rights::RoleRights::STARTING),
            AccountState::Active,
        )
        .unwrap(),
    )
    .unwrap()
}
fn noter(n: u128) -> CanNote {
    can_note(
        &Principal::new(
            agent(n),
            Role::Agent,
            (crate::rights::Extras::EMPTY, crate::role_rights::RoleRights::STARTING),
            AccountState::Active,
        )
        .unwrap(),
    )
    .unwrap()
}
fn replier(n: u128) -> CanReply {
    can_reply(
        &Principal::new(
            agent(n),
            Role::Agent,
            (crate::rights::Extras::EMPTY, crate::role_rights::RoleRights::STARTING),
            AccountState::Active,
        )
        .unwrap(),
    )
    .unwrap()
}
fn reply(expected: Version) -> Command {
    Command::SendPublicReply { cap: replier(1), expected, message: MessageId::from_uuid(Uuid::from_u128(99)).unwrap() }
}
fn sent_message() -> MessageId {
    MessageId::from_uuid(Uuid::from_u128(99)).unwrap()
}
fn recorded() -> Command {
    recorded_since(SinceQueued::Nothing)
}
fn recorded_since(since: SinceQueued) -> Command {
    Command::RecordPublicReplySent { cap: CanRecordSend::for_send_worker(), message: sent_message(), since }
}
fn failed() -> Command {
    Command::RecordPublicReplyFailed { cap: CanRecordSend::for_send_worker(), message: sent_message() }
}
fn bounced() -> Command {
    Command::RecordPublicReplyBounced { cap: CanIngest::for_reception_job(), message: sent_message() }
}
fn tag(n: u128) -> TagId {
    TagId::from_uuid(Uuid::from_u128(n)).unwrap()
}
fn conv_id() -> ConversationId {
    ConversationId::from_uuid(Uuid::from_u128(7)).unwrap()
}
fn opened() -> State {
    let open = Command::Open { cap: CanIngest::for_reception_job(), id: conv_id() };
    execute(&State::NotOpened, open, t(0)).unwrap().0
}
/// Les événements d'une décision acceptée.
fn decide_events(state: &State, command: Command, now: Timestamp) -> Result<Vec<Event>, DomainError> {
    decide(state, command, now).map(|decided| decided.events().to_vec())
}

fn conversation(state: &State) -> &Conversation {
    match state {
        State::Opened(c) => c,
        State::NotOpened => panic!("conversation non ouverte"),
    }
}
fn with_status(status: ConversationStatus) -> State {
    let mut state = opened();
    if let State::Opened(c) = &mut state {
        c.status = status;
    }
    state
}

/// Un représentant de chaque ligne et de chaque colonne, avec des instants avant, à et après les échéances.
fn statuses() -> Vec<ConversationStatus> {
    let by = Actor::Agent(agent(1));
    vec![
        ConversationStatus::Open,
        ConversationStatus::Pending { since: t(10) },
        ConversationStatus::Snoozed { until: t(50) },
        ConversationStatus::Resolved { at: t(10), by },
        ConversationStatus::Closed { at: t(10) },
        ConversationStatus::Spam { at: t(10), by: Actor::System },
    ]
}
fn triggers() -> Vec<Trigger> {
    let by = Actor::Agent(agent(2));
    vec![
        Trigger::MessageReceived,
        Trigger::PublicReplySent,
        Trigger::Snooze { until: t(80) },
        Trigger::Snooze { until: t(50) },
        Trigger::Snooze { until: t(20) },
        Trigger::Timer,
        Trigger::Unsnooze,
        Trigger::Resolve { by },
        Trigger::AutoResolve,
        Trigger::AutoClose,
        Trigger::Reopen,
        Trigger::MarkSpam { by },
        Trigger::MarkSpam { by: Actor::System },
        Trigger::NotSpam,
        Trigger::PublicReplyFailed,
    ]
}

#[test]
fn ac_p0_t3_table_exhaustive() {
    let mut checked = 0;
    for from in statuses() {
        for trigger in triggers() {
            for now in [t(20), t(50), t(60)] {
                assert_eq!(transition(&from, &trigger, now), expected(&from, &trigger, now), "{from:?} + {trigger:?}");
                checked += 1;
            }
        }
    }
    assert_eq!(checked, 6 * 15 * 3);
}

#[test]
fn ac_p0_t3_table_matches_architecture() {
    // Garde-fou du modèle lui-même : nombre de cellules permises par ligne, compté à la main dans ARCHITECTURE §5.
    let allowed = |k: Kind| {
        TABLE.iter().filter(|(row, _)| *row == k).flat_map(|(_, c)| c.iter()).filter(|c| **c != Cell::No).count()
    };
    let counts = [
        (Kind::Open, 6),
        (Kind::Pending, 7),
        (Kind::Snoozed, 8),
        (Kind::Resolved, 6),
        (Kind::Closed, 1),
        (Kind::Spam, 2),
    ];
    for (k, n) in counts {
        assert_eq!(allowed(k), n, "{k:?}");
    }
    assert_eq!(cell(Kind::Closed, &Trigger::MessageReceived), Cell::Linked);
    assert_eq!(cell(Kind::Spam, &Trigger::MessageReceived), Cell::Same);
}

#[test]
fn ac_p0_t3_pending_autoresolves() {
    let pending = ConversationStatus::Pending { since: t(0) };
    let got = transition(&pending, &Trigger::AutoResolve, t(5));
    assert_eq!(got, Ok(Outcome::Status(ConversationStatus::Resolved { at: t(5), by: Actor::System })));
}

#[test]
fn ac_p0_t3_timer_wakes_only_when_due() {
    let snoozed = ConversationStatus::Snoozed { until: t(50) };
    assert_eq!(transition(&snoozed, &Trigger::Timer, t(49)), Err(DomainError::InvalidTransition));
    let open = Ok(Outcome::Status(ConversationStatus::Open));
    assert_eq!(transition(&snoozed, &Trigger::Timer, t(50)), open);
    assert_eq!(transition(&snoozed, &Trigger::Unsnooze, t(1)), open);
}

/// P2-T4a : le réveil automatique d'une demande reportée. À l'échéance (et après), elle redevient Ouverte, au nom du
/// système ; avant l'échéance, ou pour une demande qui n'est pas reportée, la commande est refusée sans effet.
#[test]
fn ac_p2_t4_wake_opens_snoozed_conversation_when_due() {
    let snoozed = with_status(ConversationStatus::Snoozed { until: t(50) });
    let open = Ok(vec![Event::StatusChanged { to: ConversationStatus::Open }]);
    assert_eq!(decide_events(&snoozed, Command::WakeSnoozed, t(50)), open, "à l'échéance exacte");
    assert_eq!(decide_events(&snoozed, Command::WakeSnoozed, t(51)), open, "après l'échéance");
    assert_eq!(decide(&snoozed, Command::WakeSnoozed, t(50)).map(|d| d.actor()), Ok(Actor::System));
}

#[test]
fn ac_p2_t4_wake_refused_before_due() {
    let snoozed = with_status(ConversationStatus::Snoozed { until: t(50) });
    assert_eq!(decide_events(&snoozed, Command::WakeSnoozed, t(49)), Err(DomainError::InvalidTransition));
}

#[test]
fn ac_p2_t4_wake_refused_when_not_snoozed() {
    for status in statuses().into_iter().filter(|s| !matches!(s, ConversationStatus::Snoozed { .. })) {
        let got = decide_events(&with_status(status), Command::WakeSnoozed, t(1_000));
        assert_eq!(got, Err(DomainError::InvalidTransition), "{status:?}");
    }
}

/// Une heure, en microsecondes.
const HOUR: i64 = 3_600_000_000;

/// P2-T4 (AC-CONV-2, F-CONV-4) : 168 h pile après la dernière réponse envoyée, une demande en attente du client passe
/// à Résolue, au nom du système.
#[test]
fn ac_p2_t4_auto_resolve_at_168_hours() {
    let pending = with_status(ConversationStatus::Pending { since: t(HOUR) });
    let due = t(HOUR + 168 * HOUR);
    let resolved = ConversationStatus::Resolved { at: due, by: Actor::System };
    assert_eq!(
        decide_events(&pending, Command::AutoResolve { delays: AutoDelays::default() }, due),
        Ok(vec![Event::StatusChanged { to: resolved }])
    );
    assert_eq!(
        decide(&pending, Command::AutoResolve { delays: AutoDelays::default() }, due).map(|d| d.actor()),
        Ok(Actor::System)
    );
}

/// AC-CONV-2, juste avant : une microseconde avant les 168 h, rien ne change.
#[test]
fn ac_p2_t4_auto_resolve_refused_just_before_168_hours() {
    let pending = with_status(ConversationStatus::Pending { since: t(HOUR) });
    let got = decide_events(&pending, Command::AutoResolve { delays: AutoDelays::default() }, t(HOUR + 168 * HOUR - 1));
    assert_eq!(got, Err(DomainError::InvalidTransition));
}

#[test]
fn ac_p2_t4_auto_resolve_refused_when_not_pending() {
    for status in statuses().into_iter().filter(|s| !matches!(s, ConversationStatus::Pending { .. })) {
        let got =
            decide_events(&with_status(status), Command::AutoResolve { delays: AutoDelays::default() }, Timestamp::MAX);
        assert_eq!(got, Err(DomainError::InvalidTransition), "{status:?}");
    }
}

/// F-CONV-4 : 720 h pile après sa résolution (par un agent ou par le système), une demande passe à Fermée.
#[test]
fn ac_p2_t4_auto_close_at_720_hours() {
    for by in [Actor::Agent(agent(1)), Actor::System] {
        let resolved = with_status(ConversationStatus::Resolved { at: t(HOUR), by });
        let due = t(HOUR + 720 * HOUR);
        let closed = Ok(vec![Event::StatusChanged { to: ConversationStatus::Closed { at: due } }]);
        assert_eq!(
            decide_events(&resolved, Command::AutoClose { delays: AutoDelays::default() }, due),
            closed,
            "{by:?}"
        );
        assert_eq!(
            decide(&resolved, Command::AutoClose { delays: AutoDelays::default() }, due).map(|d| d.actor()),
            Ok(Actor::System)
        );
    }
}

#[test]
fn ac_p2_t4_auto_close_refused_just_before_720_hours() {
    let resolved = with_status(ConversationStatus::Resolved { at: t(HOUR), by: Actor::System });
    let got = decide_events(&resolved, Command::AutoClose { delays: AutoDelays::default() }, t(HOUR + 720 * HOUR - 1));
    assert_eq!(got, Err(DomainError::InvalidTransition));
}

#[test]
fn ac_p2_t4_auto_close_refused_when_not_resolved() {
    for status in statuses().into_iter().filter(|s| !matches!(s, ConversationStatus::Resolved { .. })) {
        let got =
            decide_events(&with_status(status), Command::AutoClose { delays: AutoDelays::default() }, Timestamp::MAX);
        assert_eq!(got, Err(DomainError::InvalidTransition), "{status:?}");
    }
}

/// P2-T4c (F-CONV-4 « configurable ») : avec 48 h et 336 h réglées, les échéances suivent le réglage, pas les défauts.
#[test]
fn ac_p2_t4_auto_status_follows_configured_delays() {
    let Ok(delays) = AutoDelays::from_hours(48, 336) else { panic!("48 h et 336 h sont permises") };
    let pending = with_status(ConversationStatus::Pending { since: t(HOUR) });
    let early = decide_events(&pending, Command::AutoResolve { delays }, t(HOUR + 48 * HOUR - 1));
    assert_eq!(early, Err(DomainError::InvalidTransition));
    let resolved = ConversationStatus::Resolved { at: t(HOUR + 48 * HOUR), by: Actor::System };
    let due = decide_events(&pending, Command::AutoResolve { delays }, t(HOUR + 48 * HOUR));
    assert_eq!(due, Ok(vec![Event::StatusChanged { to: resolved }]));
    let resolved = with_status(ConversationStatus::Resolved { at: t(HOUR), by: Actor::System });
    let early = decide_events(&resolved, Command::AutoClose { delays }, t(HOUR + 336 * HOUR - 1));
    assert_eq!(early, Err(DomainError::InvalidTransition));
    let closed = Ok(vec![Event::StatusChanged { to: ConversationStatus::Closed { at: t(HOUR + 336 * HOUR) } }]);
    assert_eq!(decide_events(&resolved, Command::AutoClose { delays }, t(HOUR + 336 * HOUR)), closed);
}

/// K8 (cas limites ; la preuve est `kani_sla_no_overflow`) : l'échéance est le départ plus le délai.
#[test]
fn ac_p2_t4_deadline_adds_delay() {
    let delay = std::time::Duration::from_hours(168);
    assert_eq!(crate::sla::deadline(t(HOUR), delay), Some(t(HOUR + 168 * HOUR)));
}

/// Au-delà du plus grand instant représentable, pas d'échéance (ni débordement ni échéance avancée) : la demande n'est
/// jamais résolue ni fermée trop tôt, même à `Timestamp::MAX`.
#[test]
fn ac_p2_t4_deadline_beyond_max_never_due() {
    let late = t(Timestamp::MAX.as_unix_micros() - HOUR);
    assert_eq!(crate::sla::deadline(late, std::time::Duration::from_hours(168)), None);
    assert_eq!(crate::sla::deadline(late, std::time::Duration::MAX), None);
    let pending = with_status(ConversationStatus::Pending { since: late });
    assert_eq!(
        decide_events(&pending, Command::AutoResolve { delays: AutoDelays::default() }, Timestamp::MAX),
        Err(DomainError::InvalidTransition)
    );
    let resolved = with_status(ConversationStatus::Resolved { at: late, by: Actor::System });
    assert_eq!(
        decide_events(&resolved, Command::AutoClose { delays: AutoDelays::default() }, Timestamp::MAX),
        Err(DomainError::InvalidTransition)
    );
}

#[test]
fn ac_p0_t3_snooze_must_be_in_future() {
    let state = opened();
    assert_eq!(
        decide_events(&state, Command::Snooze { cap: handler(1), until: t(10) }, t(10)),
        Err(DomainError::SnoozeNotInFuture)
    );
    let to = ConversationStatus::Snoozed { until: t(11) };
    assert_eq!(
        decide_events(&state, Command::Snooze { cap: handler(1), until: t(11) }, t(10)),
        Ok(vec![Event::StatusChanged { to }])
    );
}

#[test]
fn ac_p0_t3_closed_and_spam_on_message() {
    let closed = ConversationStatus::Closed { at: t(1) };
    let got = transition(&closed, &Trigger::MessageReceived, t(2));
    assert_eq!(got, Ok(Outcome::NewLinkedConversation));
    let spam = ConversationStatus::Spam { at: t(1), by: Actor::System };
    assert_eq!(transition(&spam, &Trigger::MessageReceived, t(2)), Ok(Outcome::Status(spam)));
}

#[test]
fn ac_p0_t3_open_starts_at_initial_version() {
    let state = opened();
    let c = conversation(&state);
    assert_eq!((c.status(), c.version()), (ConversationStatus::Open, Version::INITIAL));
    assert_eq!((c.id, c.assignee, c.tags), (conv_id(), None, [None; limits::MAX_TAGS_PER_CONVERSATION]));
    let again = Command::Open { cap: CanIngest::for_reception_job(), id: conv_id() };
    assert_eq!(decide_events(&state, again, t(1)), Err(DomainError::AlreadyOpened));
    assert_eq!(
        decide_events(&State::NotOpened, Command::Reopen { cap: handler(1) }, t(1)),
        Err(DomainError::NotOpened)
    );
}

/// Audit du 22 déc. 2026 (D-4) : un agent rend une demande à l'équipe, quel que soit son statut ; sans assigné, rien.
#[test]
fn ac_p1_t11_unassign_by_agent() {
    for status in statuses() {
        let free = with_status(status);
        let unassign = || Command::Unassign { cap: handler(1) };
        assert_eq!(decide_events(&free, unassign(), t(1)), Err(DomainError::NoChange), "{status:?}");
        let (taken, _) = execute(&free, Command::Assign { cap: handler(1), agent: agent(2) }, t(1)).unwrap();
        assert_eq!(decide(&taken, unassign(), t(2)).map(|d| d.actor()), Ok(Actor::Agent(agent(1))));
        let (freed, events) = execute(&taken, unassign(), t(2)).unwrap();
        assert_eq!(events, vec![Event::Unassigned { agent: agent(2) }]);
        let c = conversation(&freed);
        assert_eq!((c.assignee(), c.status()), (None, status), "le statut ne bouge pas");
    }
}

/// Audit du 22 déc. 2026 (D-4, S1) : le système ne libère qu'une demande encore à traiter ; résolue, fermée ou en
/// indésirable, elle garde le nom de qui l'a traitée (elle sera libérée si elle se rouvre).
#[test]
fn ac_p1_t11_release_only_live_requests() {
    for status in statuses() {
        let free = with_status(status);
        let live = matches!(
            status,
            ConversationStatus::Open | ConversationStatus::Pending { .. } | ConversationStatus::Snoozed { .. }
        );
        let refused = if live { DomainError::NoChange } else { DomainError::InvalidTransition };
        assert_eq!(decide_events(&free, Command::ReleaseAssignee, t(1)), Err(refused), "{status:?}");
        let (taken, _) = execute(&free, Command::Assign { cap: handler(1), agent: agent(2) }, t(1)).unwrap();
        let got = decide(&taken, Command::ReleaseAssignee, t(2)).map(|d| (d.actor(), d.events().to_vec()));
        let want = (Actor::System, vec![Event::Unassigned { agent: agent(2) }]);
        assert_eq!(got, if live { Ok(want) } else { Err(DomainError::InvalidTransition) }, "{status:?}");
    }
}

/// P1-T13d : la répartition ne donne qu'une demande ouverte et sans assigné ; elle ne la reprend jamais à quelqu'un.
#[test]
fn ac_p1_t13d_routing_only_gives_an_open_unassigned_request() {
    let route =
        |n| Command::Route { cap: CanIngest::for_reception_job(), to: Given { agent: agent(n), why: Why::Chance } };
    let decided = decide(&opened(), route(2), t(1)).unwrap();
    assert_eq!(
        (decided.actor(), decided.events()),
        (Actor::System, &[Event::Assigned { agent: agent(2), rule: None }][..])
    );
    // P1-T24 : la suite d'une demande fermée, dite à part, l'assigne de même.
    let to = Given { agent: agent(2), why: Why::FollowUp };
    let back = Command::Route { cap: CanIngest::for_reception_job(), to };
    let (state, events) = execute(&opened(), back, t(1)).unwrap();
    assert_eq!(events, [Event::GivenBack { agent: agent(2) }]);
    let State::Opened(given) = state else { panic!("ouverte") };
    assert_eq!(given.assignee(), Some(agent(2)));
    let (taken, _) = execute(&opened(), Command::Assign { cap: handler(1), agent: agent(1) }, t(1)).unwrap();
    for n in [1, 2] {
        assert_eq!(decide_events(&taken, route(n), t(2)), Err(DomainError::NoChange), "déjà prise");
    }
    let (spam, _) =
        execute(&opened(), Command::MarkSpamBySystem { cap: CanIngest::for_reception_job() }, t(1)).unwrap();
    assert_eq!(decide_events(&spam, route(2), t(2)), Err(DomainError::InvalidTransition), "indésirable");
}

#[test]
fn ac_p0_t3_note_assign_tag() {
    let state = opened();
    let (state, events) = execute(&state, Command::AddNote { cap: noter(1) }, t(1)).unwrap();
    assert_eq!(events, vec![Event::InternalNoteAdded { author: agent(1) }]);
    let (state, _) = execute(&state, Command::Assign { cap: handler(1), agent: agent(2) }, t(2)).unwrap();
    assert_eq!(
        decide_events(&state, Command::Assign { cap: handler(1), agent: agent(2) }, t(3)),
        Err(DomainError::NoChange)
    );
    let (state, _) = execute(&state, Command::Tag { cap: handler(1), tag: tag(1) }, t(3)).unwrap();
    assert_eq!(decide_events(&state, Command::Tag { cap: handler(1), tag: tag(1) }, t(4)), Err(DomainError::NoChange));
    let c = conversation(&state);
    assert_eq!((c.assignee, c.tags[0], c.version().get()), (Some(agent(2)), Some(tag(1)), 3));
}

#[test]
fn ac_p0_t3_tags_bounded() {
    let mut state = opened();
    for n in 1..=limits::MAX_TAGS_PER_CONVERSATION {
        state = execute(&state, Command::Tag { cap: handler(1), tag: tag(n as u128) }, t(1)).unwrap().0;
    }
    let extra = Command::Tag { cap: handler(1), tag: tag(10_000) };
    assert_eq!(decide_events(&state, extra, t(1)), Err(DomainError::TooManyTags));
}

#[test]
fn ac_p0_t3_version_overflow_refuses_command() {
    let mut state = opened();
    if let State::Opened(c) = &mut state {
        c.version = Version::new(limits::VERSION_MAX).unwrap();
    }
    assert_eq!(decide_events(&state, Command::AddNote { cap: noter(1) }, t(1)), Err(DomainError::VersionOverflow));
}

#[test]
fn ac_p0_t3_apply_rejects_inconsistent_events() {
    let opened_state = opened();
    let open = Event::ConversationOpened { id: conv_id() };
    assert_eq!(apply(&opened_state, std::slice::from_ref(&open)), Err(DomainError::AlreadyOpened));
    assert_eq!(apply(&State::NotOpened, &[Event::InternalNoteAdded { author: agent(1) }]), Err(DomainError::NotOpened));
    assert_eq!(apply(&State::NotOpened, &[open.clone(), open]), Err(DomainError::AlreadyOpened));
    assert_eq!(apply(&opened_state, &[]), Ok(opened_state.clone()));
    let note = Event::InternalNoteAdded { author: agent(1) };
    let many = vec![note; limits::MAX_EVENTS_PER_COMMAND + 1];
    assert_eq!(apply(&opened_state, &many), Err(DomainError::TooManyEvents));
}

fn any_time() -> impl Strategy<Value = Timestamp> {
    (0_i64..100).prop_map(t)
}
fn any_actor() -> impl Strategy<Value = Actor> {
    prop_oneof![Just(Actor::System), (1_u128..4).prop_map(|n| Actor::Agent(agent(n)))]
}
fn any_status() -> impl Strategy<Value = ConversationStatus> {
    prop_oneof![
        Just(ConversationStatus::Open),
        any_time().prop_map(|since| ConversationStatus::Pending { since }),
        any_time().prop_map(|until| ConversationStatus::Snoozed { until }),
        (any_time(), any_actor()).prop_map(|(at, by)| ConversationStatus::Resolved { at, by }),
        any_time().prop_map(|at| ConversationStatus::Closed { at }),
        (any_time(), any_actor()).prop_map(|(at, by)| ConversationStatus::Spam { at, by }),
    ]
}
/// Description d'une commande, copiable pour proptest : la commande (et sa capacité, non copiable) est construite
/// au moment de l'exécuter.
#[derive(Debug, Clone, Copy)]
enum Spec {
    Open,
    AddNote(u128),
    Assign(u128, u128),
    Route(u128),
    Unassign(u128),
    Release,
    Tag(u128),
    TagByBot(u128),
    Untag(u128),
    Snooze(Timestamp),
    Resolve(u128),
    Reopen,
    Unsnooze,
    Wake,
    AutoResolve,
    AutoClose,
    MarkSpam(u128),
    NotSpam(u128),
    SystemSpam,
    Receive,
    Sent,
    SentCrossed,
    Failed,
    Bounced,
    Priority(usize),
    PriorityByBot(usize),
    Language(usize),
    LanguageFromEmail(usize),
    Bulletin(Option<u128>),
    Classify(CatalogueField, Option<u128>),
    Reply { stale: bool },
}
impl Spec {
    /// La commande, telle qu'elle serait préparée sur `state` : seule une réponse porte la version qu'elle a lue.
    fn build(self, state: &State) -> Command {
        match self {
            Spec::Reply { stale } => {
                let read = match state {
                    State::Opened(c) => c.version(),
                    State::NotOpened => Version::INITIAL,
                };
                reply(if stale { Version::new(read.get() + 1).unwrap() } else { read })
            }
            Spec::Open => Command::Open { cap: CanIngest::for_reception_job(), id: conv_id() },
            Spec::AddNote(n) => Command::AddNote { cap: noter(n) },
            Spec::Assign(by, n) => Command::Assign { cap: handler(by), agent: agent(n) },
            Spec::Route(n) => {
                Command::Route { cap: CanIngest::for_reception_job(), to: Given { agent: agent(n), why: Why::Chance } }
            }
            Spec::Unassign(by) => Command::Unassign { cap: handler(by) },
            Spec::Release => Command::ReleaseAssignee,
            Spec::Tag(n) => Command::Tag { cap: handler(1), tag: tag(n) },
            Spec::TagByBot(n) => Command::TagByBot { cap: CanIngest::for_reception_job(), tag: tag(n) },
            Spec::Untag(n) => Command::Untag { cap: handler(1), tag: tag(n) },
            Spec::Snooze(until) => Command::Snooze { cap: handler(1), until },
            Spec::Resolve(n) => Command::Resolve { cap: handler(n) },
            Spec::Reopen => Command::Reopen { cap: handler(2) },
            Spec::Unsnooze => Command::Unsnooze { cap: handler(2) },
            Spec::Wake => Command::WakeSnoozed,
            Spec::AutoResolve => Command::AutoResolve { delays: AutoDelays::default() },
            Spec::AutoClose => Command::AutoClose { delays: AutoDelays::default() },
            Spec::MarkSpam(n) => Command::MarkSpam { cap: handler(n) },
            Spec::NotSpam(n) => Command::NotSpam { cap: admin(n) },
            Spec::SystemSpam => Command::MarkSpamBySystem { cap: CanIngest::for_reception_job() },
            Spec::Receive => Command::ReceiveMessage { cap: CanIngest::for_reception_job() },
            Spec::Priority(n) => Command::SetPriority { cap: handler(1), priority: Priority::ALL[n % 4] },
            Spec::PriorityByBot(n) => Command::SetPriorityBySystem {
                cap: CanIngest::for_reception_job(),
                priority: Priority::ALL[n % 4],
                rule: None,
            },
            Spec::Language(n) => Command::SetLanguage { cap: handler(1), language: language(n) },
            Spec::LanguageFromEmail(n) => {
                Command::SetLanguageFromEmail { cap: CanIngest::for_reception_job(), language: language(n) }
            }
            Spec::Bulletin(n) => Command::LinkBulletin { cap: handler(1), bulletin: n.map(bulletin) },
            Spec::Classify(field, n) => Command::Classify { cap: handler(1), field, item: n.map(item) },
            Spec::Sent => recorded(),
            Spec::SentCrossed => recorded_since(SinceQueued::Superseded),
            Spec::Failed => failed(),
            Spec::Bounced => bounced(),
        }
    }
}
fn bulletin(n: u128) -> BulletinId {
    BulletinId::parse(&agent(n).to_string()).unwrap()
}
fn item(n: u128) -> CatalogueItemId {
    CatalogueItemId::parse(&agent(n).to_string()).unwrap()
}
fn language(n: usize) -> Locale {
    Locale::parse(["fr", "ar", "en"][n % 3]).unwrap()
}
/// Toutes les commandes : un cas de `Spec` par variante de `Command` (`ac_p0_t3_any_command_covers_every_command`).
fn any_command() -> impl Strategy<Value = Spec> {
    prop_oneof![
        Just(Spec::Open),
        (1_u128..4).prop_map(Spec::AddNote),
        (1_u128..4, 1_u128..4).prop_map(|(by, n)| Spec::Assign(by, n)),
        (1_u128..4).prop_map(Spec::Route),
        (1_u128..4).prop_map(Spec::Unassign),
        Just(Spec::Release),
        (1_u128..4).prop_map(Spec::Tag),
        (1_u128..4).prop_map(Spec::Untag),
        any::<bool>().prop_map(|stale| Spec::Reply { stale }),
        any_time().prop_map(Spec::Snooze),
        (1_u128..4).prop_map(Spec::Resolve),
        Just(Spec::Reopen),
        Just(Spec::Unsnooze),
        Just(Spec::Wake),
        Just(Spec::AutoResolve),
        Just(Spec::AutoClose),
        (1_u128..4).prop_map(Spec::MarkSpam),
        (1_u128..4).prop_map(Spec::NotSpam),
        Just(Spec::SystemSpam),
        Just(Spec::Receive),
        (0_usize..3).prop_map(Spec::Language),
        (0_usize..3).prop_map(Spec::LanguageFromEmail),
        prop::option::of(1_u128..4).prop_map(Spec::Bulletin),
        (any::<bool>(), prop::option::of(1_u128..4)).prop_map(|(product, n)| {
            Spec::Classify(if product { CatalogueField::Product } else { CatalogueField::Theme }, n)
        }),
        Just(Spec::Sent),
        Just(Spec::SentCrossed),
        Just(Spec::Failed),
        Just(Spec::Bounced),
        (0_usize..4).prop_map(Spec::Priority),
        (1_u128..4).prop_map(Spec::TagByBot),
        (0_usize..4).prop_map(Spec::PriorityByBot),
    ]
}
/// Une suite de commandes horodatées, en partant d'une conversation pas encore ouverte ou d'un statut quelconque.
fn any_run() -> impl Strategy<Value = (State, Vec<(Spec, Timestamp)>)> {
    let start = prop_oneof![Just(State::NotOpened), any_status().prop_map(with_status),];
    (start, prop::collection::vec((any_command(), any_time()), 0..16))
}

/// Rang de chaque variante. Une commande nouvelle ne compile pas sans passer ici, puis fait échouer le test ci-dessous
/// tant que `any_command` ne la tire pas.
fn rank(command: &Command) -> usize {
    match command {
        Command::Open { .. } => 0,
        Command::AddNote { .. } => 1,
        Command::Assign { .. } => 2,
        Command::Unassign { .. } => 3,
        Command::Tag { .. } => 4,
        Command::Untag { .. } => 5,
        Command::SetPriority { .. } => 6,
        Command::SetLanguage { .. } => 7,
        Command::SetLanguageFromEmail { .. } => 8,
        Command::Snooze { .. } => 9,
        Command::Resolve { .. } => 10,
        Command::Reopen { .. } => 11,
        Command::Unsnooze { .. } => 12,
        Command::MarkSpam { .. } => 13,
        Command::NotSpam { .. } => 14,
        Command::MarkSpamBySystem { .. } => 15,
        Command::ReceiveMessage { .. } => 16,
        Command::SendPublicReply { .. } => 17,
        Command::RecordPublicReplySent { .. } => 18,
        Command::RecordPublicReplyFailed { .. } => 19,
        Command::WakeSnoozed => 20,
        Command::ReleaseAssignee => 21,
        Command::AutoResolve { .. } => 22,
        Command::AutoClose { .. } => 23,
        Command::RecordPublicReplyBounced { .. } => 24,
        Command::Route { .. } => 25,
        Command::LinkBulletin { .. } => 26,
        Command::TagByBot { .. } => 27,
        Command::SetPriorityBySystem { .. } => 28,
        Command::Classify { .. } => 29,
    }
}

/// Audit du 22 déc. 2026 (D-6) : les propriétés disent « toute suite de commandes », donc `any_command` les tire toutes.
#[test]
fn ac_p0_t3_any_command_covers_every_command() {
    let mut runner = proptest::test_runner::TestRunner::deterministic();
    let state = opened();
    let seen: std::collections::BTreeSet<usize> =
        (0..2_000).map(|_| rank(&any_command().new_tree(&mut runner).unwrap().current().build(&state))).collect();
    assert_eq!(seen, (0..30).collect());
}

proptest! {
    #[test]
    fn prop_transitions_only_from_table((mut state, run) in any_run()) {
        for (spec, now) in run {
            let command = spec.build(&state);
            let trigger = trigger_of(&command);
            if let Ok((next, events)) = execute(&state, command, now) {
                if let (State::Opened(before), State::Opened(after)) = (&state, &next) {
                    let changed = events.iter().any(|e| matches!(e, Event::StatusChanged { .. }));
                    prop_assert_eq!(changed, before.status() != after.status());
                    if changed {
                        let trigger = trigger.ok_or_else(|| TestCaseError::fail("statut changé sans événement de table"))?;
                        let want = expected(&before.status(), &trigger, now);
                        prop_assert_eq!(want, Ok(Outcome::Status(after.status())));
                    }
                }
                state = next;
            }
        }
    }

    #[test]
    fn prop_version_strictly_increments((mut state, run) in any_run()) {
        for (spec, now) in run {
            let command = spec.build(&state);
            let before = match &state { State::Opened(c) => Some(c.version()), State::NotOpened => None };
            // Refusée : l'état n'est pas touché (`decide` ne reçoit qu'une référence).
            if let Ok(events) = decide_events(&state, command, now) {
                prop_assert!(!events.is_empty());
                let next = apply(&state, &events);
                prop_assert!(next.is_ok(), "apply refuse les événements de decide : {:?}", next);
                let next = next.map_err(|e| TestCaseError::fail(e.to_string()))?;
                let after = conversation(&next).version();
                prop_assert_eq!(after, before.map_or(Ok(Version::INITIAL), |v| v.next()).unwrap());
                state = next;
            }
        }
    }
}

proptest! {
    /// K11 pour toute commande (audit du 22 déc. 2026, D-6 : la preuve n'essaie ni l'ouverture, ni les étiquettes, ni la
    /// langue, ni l'auto-résolution et l'auto-clôture) : seule une réponse partie sans rien reçu depuis fait passer à
    /// « en attente » une conversation qui n'y était pas. Et une réponse partie, en échec ou non remise est toujours notée, jamais
    /// refusée, depuis tout état d'une conversation ouverte.
    #[test]
    fn prop_pending_only_after_send((mut state, run) in any_run()) {
        let pending = |state: &State| match state {
            State::Opened(c) => matches!(c.status(), ConversationStatus::Pending { .. }),
            State::NotOpened => false,
        };
        for (spec, now) in run {
            let sent = matches!(spec, Spec::Sent);
            let outcome = sent || matches!(spec, Spec::SentCrossed | Spec::Failed | Spec::Bounced);
            match execute(&state, spec.build(&state), now) {
                Ok((next, _)) => {
                    prop_assert!(sent || pending(&state) || !pending(&next), "{:?} mène à « en attente »", spec);
                    state = next;
                }
                Err(error) => prop_assert!(!outcome || state == State::NotOpened, "{:?} refusée : {:?}", spec, error),
            }
        }
    }
}

/// P1-T9a : une réponse se décide sur la version lue ; la même version ne sert qu'une fois (K4).
#[test]
fn ac_p1_t9a_stale_version_conflict() {
    let state = opened();
    let v0 = conversation(&state).version();
    let events = decide_events(&state, reply(v0), t(1)).unwrap();
    let message = MessageId::from_uuid(Uuid::from_u128(99)).unwrap();
    assert_eq!(events, vec![Event::PublicReplyQueued { author: agent(1), message }]);
    let next = apply(&state, &events).unwrap();
    assert_eq!(conversation(&next).version(), v0.next().unwrap());
    assert_eq!(conversation(&next).status(), ConversationStatus::Open, "statut inchangé avant l'envoi réel");
    assert_eq!(decide_events(&next, reply(v0), t(2)), Err(DomainError::StaleVersion));
}

/// P1-T9a : pas de réponse en spam ni sur une conversation fermée ; ailleurs, la mise en file ne change pas le statut.
#[test]
fn ac_p1_t9a_reply_refused_on_spam_or_closed() {
    for status in statuses() {
        let state = with_status(status);
        let result = decide_events(&state, reply(conversation(&state).version()), t(20));
        match status {
            ConversationStatus::Spam { .. } | ConversationStatus::Closed { .. } => {
                assert_eq!(result, Err(DomainError::ReplyNotAllowed), "{status:?}");
            }
            _ => assert_eq!(conversation(&apply(&state, &result.unwrap()).unwrap()).status(), status),
        }
    }
}

/// P1-T9a : texte brut ; contrôles bidirectionnels et de contrôle retirés (sauf retour à la ligne et tabulation).
#[test]
fn ac_p1_t9a_reply_body_parsed() {
    let body = ReplyBody::parse("Salam\r\n\u{202E}gnp.exe\t<b>ok</b>\u{7}").unwrap();
    assert_eq!(body.as_str(), "Salam\ngnp.exe\t<b>ok</b>");
    assert_eq!(ReplyBody::parse(" \n\u{202E}\t"), Err(ReplyBodyError::Empty));
    assert!(ReplyBody::parse(&"ا".repeat(limits::REPLY_MAX_CHARS)).is_ok());
    assert_eq!(ReplyBody::parse(&"ا".repeat(limits::REPLY_MAX_CHARS + 1)), Err(ReplyBodyError::TooLong));
}

proptest! {
    /// K4 en propriété : après n'importe quelle suite de commandes, deux réponses préparées sur la même version ne sont
    /// jamais acceptées toutes les deux.
    #[test]
    fn prop_single_reply_per_version((mut state, run) in any_run()) {
        for (spec, now) in run {
            if let Ok(events) = decide_events(&state, spec.build(&state), now) {
                state = apply(&state, &events).map_err(|e| TestCaseError::fail(e.to_string()))?;
            }
        }
        let State::Opened(c) = &state else { return Ok(()) };
        let expected = c.version();
        let first = decide_events(&state, reply(expected), t(5));
        let after = match &first {
            Ok(events) => apply(&state, events).map_err(|e| TestCaseError::fail(e.to_string()))?,
            Err(_) => state.clone(),
        };
        let second = decide_events(&after, reply(expected), t(6));
        prop_assert!(first.is_err() || second == Err(DomainError::StaleVersion), "{:?} puis {:?}", first, second);
    }
}

/// P1-T9c, F-MAIL-OUT-5 : « en attente » seulement après l'envoi réel. La mise en file et une note interne ne changent
/// pas le statut ; `RecordPublicReplySent` écrit le fait puis passe en attente, y compris depuis résolu ou en pause ;
/// spam ou fermé : le fait s'écrit (le message est parti), le statut reste.
#[test]
fn ac_p1_t9c_status_pending_only_after_send() {
    let state = opened();
    let v0 = conversation(&state).version();
    let queued = decide_events(&state, reply(v0), t(1)).unwrap();
    assert!(!queued.iter().any(|e| matches!(e, Event::StatusChanged { .. })));
    let noted = decide_events(&state, Command::AddNote { cap: noter(1) }, t(1)).unwrap();
    assert!(!noted.iter().any(|e| matches!(e, Event::StatusChanged { .. })));
    let queued_state = apply(&state, &queued).unwrap();
    assert_eq!(conversation(&queued_state).status(), ConversationStatus::Open);
    // Après l'envoi réel.
    let sent = decide_events(&queued_state, recorded(), t(30)).unwrap();
    let pending = ConversationStatus::Pending { since: t(30) };
    assert_eq!(sent, vec![Event::PublicReplySent { message: sent_message() }, Event::StatusChanged { to: pending }]);
    let after = apply(&queued_state, &sent).unwrap();
    assert_eq!(conversation(&after).status(), pending);
    assert_eq!(conversation(&after).version(), conversation(&queued_state).version().next().unwrap());
    // Résolu ou en pause : l'envoi rouvre le fil en attente (table d'états). Spam ou fermé : le fait seul.
    for status in statuses() {
        let state = with_status(status);
        let events = decide_events(&state, recorded(), t(40)).unwrap();
        assert_eq!(events.first(), Some(&Event::PublicReplySent { message: sent_message() }), "{status:?}");
        let changes = events.iter().any(|e| matches!(e, Event::StatusChanged { .. }));
        let expect_change = !matches!(status, ConversationStatus::Closed { .. } | ConversationStatus::Spam { .. });
        // Déjà en attente : le statut change quand même d'horodatage (le délai d'attente repart de l'envoi).
        assert_eq!(changes, expect_change, "{status:?}");
        let next = apply(&state, &events).unwrap();
        let want = if expect_change { ConversationStatus::Pending { since: t(40) } } else { status };
        assert_eq!(conversation(&next).status(), want, "{status:?}");
    }
}

/// Audit du 22 déc. 2026 (D-1) : quelque chose a dépassé la réponse depuis sa mise en file. L'envoi s'écrit au journal et le
/// statut reste celui qu'il est, quel qu'il soit : un message du client n'est jamais caché par « en attente ».
#[test]
fn ac_p1_t9_sent_reply_keeps_status_when_team_is_needed() {
    for status in statuses() {
        let state = with_status(status);
        let events = decide_events(&state, recorded_since(SinceQueued::Superseded), t(40)).unwrap();
        assert_eq!(events, vec![Event::PublicReplySent { message: sent_message() }], "{status:?}");
        assert_eq!(conversation(&apply(&state, &events).unwrap()).status(), status);
    }
}

/// Audit du 22 déc. 2026 (D-3) : une réponse en échec s'écrit toujours au journal, au nom du système, et rouvre une
/// demande en attente, reportée ou résolue. Spam ou fermé : le fait seul.
#[test]
fn ac_p1_t9_failed_reply_reopens_request() {
    for status in statuses() {
        let state = with_status(status);
        let decided = decide(&state, failed(), t(40)).unwrap();
        assert_eq!(decided.actor(), Actor::System);
        let mut want = vec![Event::PublicReplyFailed { message: sent_message() }];
        let reopened = !matches!(
            status,
            ConversationStatus::Open | ConversationStatus::Closed { .. } | ConversationStatus::Spam { .. }
        );
        if reopened {
            want.push(Event::StatusChanged { to: ConversationStatus::Open });
        }
        assert_eq!(decided.events(), want, "{status:?}");
    }
}

/// P2-T4c2 : un avis de non-remise, noté par la réception, a exactement l'effet d'un échec d'envoi, dans tout statut.
#[test]
fn ac_p2_t4_bounce_has_the_effect_of_a_failed_send() {
    for status in statuses() {
        let state = with_status(status);
        let bounced = decide(&state, bounced(), t(40)).unwrap();
        assert_eq!(bounced, decide(&state, failed(), t(40)).unwrap(), "{status:?}");
        assert_eq!(bounced.actor(), Actor::System);
    }
}

/// Audit du 22 déc. 2026 (D-2, F-COLLAB-4) : un message du client s'écrit toujours et fait avancer la version, même sur
/// une demande déjà ouverte. En spam : silencieux. Fermée : il ouvre une demande liée, jamais rattaché ici.
#[test]
fn ac_p1_t11_client_message_always_moves_version() {
    let receive = || Command::ReceiveMessage { cap: CanIngest::for_reception_job() };
    for status in statuses() {
        let state = with_status(status);
        let got = decide_events(&state, receive(), t(40));
        let want = match status {
            ConversationStatus::Spam { .. } => Err(DomainError::NoChange),
            ConversationStatus::Closed { .. } => Err(DomainError::InvalidTransition),
            ConversationStatus::Open => Ok(vec![Event::MessageReceived]),
            _ => Ok(vec![Event::MessageReceived, Event::StatusChanged { to: ConversationStatus::Open }]),
        };
        assert_eq!(got, want, "{status:?}");
        if let Ok(events) = got {
            let version = conversation(&state).version();
            let next = apply(&state, &events).unwrap();
            assert_eq!(conversation(&next).version(), version.next().unwrap(), "{status:?}");
        }
    }
}

/// P1-T9c : depuis aucun statut, aucun déclencheur autre que `PublicReplySent` ne mène à « en attente » pour une
/// conversation qui n'y était pas déjà (table d'états entière).
#[test]
fn ac_p1_t9c_only_public_reply_sent_leads_to_pending() {
    for status in statuses() {
        for trigger in triggers() {
            if let Ok(Outcome::Status(ConversationStatus::Pending { .. })) = transition(&status, &trigger, t(60)) {
                let was_pending = matches!(status, ConversationStatus::Pending { .. });
                assert!(was_pending || trigger == Trigger::PublicReplySent, "{status:?} + {trigger:?}");
            }
        }
    }
}

/// P1-T11a : la priorité change seule (ni statut, ni assigné), de façon visible dans l'événement ; la même valeur est un
/// refus sans effet ; chaque valeur s'écrit et se relit exactement (`parse`), aucune autre n'est admise.
#[test]
fn ac_p1_t11_priority_changes_only_priority() {
    let state = opened();
    let v0 = conversation(&state).version();
    assert_eq!(conversation(&state).priority(), Priority::Normal);
    let set = |p| Command::SetPriority { cap: handler(1), priority: p };
    assert_eq!(decide_events(&state, set(Priority::Normal), t(1)), Err(DomainError::NoChange));
    let events = decide_events(&state, set(Priority::Urgent), t(1)).unwrap();
    assert_eq!(events, vec![Event::PriorityChanged { to: Priority::Urgent, rule: None }]);
    let next = apply(&state, &events).unwrap();
    let c = conversation(&next);
    assert_eq!((c.priority(), c.status(), c.assignee()), (Priority::Urgent, ConversationStatus::Open, None));
    assert_eq!(c.version(), v0.next().unwrap());
    for priority in Priority::ALL {
        assert_eq!(Priority::parse(priority.as_str()), Some(priority));
    }
    for other in ["", "URGENT", "urgent ", "5", "medium", "normal\n"] {
        assert_eq!(Priority::parse(other), None, "{other:?}");
    }
}

/// P4-T4c : un agent lie une demande à un bulletin, change de bulletin ou l'en retire, à son nom ; le refaire ne change
/// rien, et seul le lien bouge.
#[test]
fn ac_p4_t4_request_is_linked_then_unlinked() {
    let link = |n: Option<u128>| Command::LinkBulletin { cap: handler(1), bulletin: n.map(bulletin) };
    let state = opened();
    assert_eq!(decide_events(&state, link(None), t(1)), Err(DomainError::NoChange));
    let decided = decide(&state, link(Some(1)), t(1)).unwrap();
    assert_eq!(decided.actor(), Actor::Agent(agent(1)));
    let linked = apply(&state, decided.events()).unwrap();
    let c = conversation(&linked);
    assert_eq!((c.bulletin(), c.status()), (Some(bulletin(1)), ConversationStatus::Open));
    let restored = Conversation::restore(conv_id(), c.status(), None, c.priority(), &[], None, c.version()).unwrap();
    assert_eq!(&restored.in_bulletin(Some(bulletin(1))), c);
    assert_eq!(decide_events(&linked, link(Some(1)), t(2)), Err(DomainError::NoChange));
    let (other, _) = execute(&linked, link(Some(2)), t(2)).unwrap();
    assert_eq!(conversation(&other).bulletin(), Some(bulletin(2)));
    let (none, _) = execute(&other, link(None), t(3)).unwrap();
    assert_eq!(conversation(&none).bulletin(), None);
}

/// P2-T29b : un agent choisit le produit et le thème, chacun à part, les change ou les retire, à son nom ; refaire le même
/// choix ne change rien, et rien d'autre ne bouge.
#[test]
fn ac_p2_t29_product_and_theme_are_chosen_changed_and_removed() {
    let choose = |field, n: Option<u128>| Command::Classify { cap: handler(1), field, item: n.map(item) };
    let (product, theme) = (CatalogueField::Product, CatalogueField::Theme);
    let state = opened();
    for field in [product, theme] {
        assert_eq!(decide_events(&state, choose(field, None), t(1)), Err(DomainError::NoChange));
    }
    let decided = decide(&state, choose(product, Some(1)), t(1)).unwrap();
    assert_eq!(decided.actor(), Actor::Agent(agent(1)));
    assert_eq!(decided.events(), &[Event::Classified { field: product, item: Some(item(1)) }][..]);
    let sold = apply(&state, decided.events()).unwrap();
    let c = conversation(&sold);
    assert_eq!((c.product(), c.theme(), c.status()), (Some(item(1)), None, ConversationStatus::Open));
    assert_eq!(decide_events(&sold, choose(product, Some(1)), t(2)), Err(DomainError::NoChange));
    let (both, _) = execute(&sold, choose(theme, Some(1)), t(2)).unwrap();
    let c = conversation(&both);
    assert_eq!((c.product(), c.theme()), (Some(item(1)), Some(item(1))));
    let restored = Conversation::restore(conv_id(), c.status(), None, c.priority(), &[], None, c.version()).unwrap();
    assert_eq!(&restored.classified(Some(item(1)), Some(item(1))), c);
    assert_eq!(decide_events(&both, choose(theme, Some(1)), t(3)), Err(DomainError::NoChange));
    let (other, _) = execute(&both, choose(theme, Some(2)), t(3)).unwrap();
    assert_eq!(conversation(&other).theme(), Some(item(2)));
    let (none, _) = execute(&other, choose(product, None), t(4)).unwrap();
    assert_eq!((conversation(&none).product(), conversation(&none).theme()), (None, Some(item(2))));
}

/// P1-T13c3 : la réception fixe la langue d'une demande une seule fois, au nom du système ; l'agent la corrige, à son nom.
/// Même langue : refus sans effet. Ni le statut, ni la priorité, ni l'assigné ne bougent ; la version avance de 1.
#[test]
fn ac_p1_t13c_language_set_once_by_reception_then_corrected_by_agent() {
    let (ar, fr) = (Locale::parse("ar").unwrap(), Locale::parse("fr").unwrap());
    // Code de 3 octets sans allocation : il s'écrit et se compare comme son texte.
    assert_eq!((ar.to_string(), Locale::parse("FRA-be").unwrap().to_string()), ("ar".to_owned(), "fra".to_owned()));
    assert!(Locale::parse("ar").unwrap() < Locale::parse("ara").unwrap() && ar < fr);
    let state = opened();
    assert_eq!(conversation(&state).language(), None);
    let detected = |language| Command::SetLanguageFromEmail { cap: CanIngest::for_reception_job(), language };
    let decided = decide(&state, detected(ar), t(1)).unwrap();
    assert_eq!((decided.actor(), decided.events()), (Actor::System, &[Event::LanguageChanged { to: ar }][..]));
    let next = apply(&state, decided.events()).unwrap();
    let c = conversation(&next);
    assert_eq!((c.language(), c.status(), c.priority()), (Some(&ar), ConversationStatus::Open, Priority::Normal));
    assert_eq!(c.version(), conversation(&state).version().next().unwrap());
    // La réception ne remplace jamais une langue déjà connue, même par une autre.
    assert_eq!(decide_events(&next, detected(fr), t(2)), Err(DomainError::NoChange));
    let set = |language| Command::SetLanguage { cap: handler(1), language };
    assert_eq!(decide_events(&next, set(ar), t(2)), Err(DomainError::NoChange));
    let decided = decide(&next, set(fr), t(2)).unwrap();
    assert_eq!(decided.actor(), Actor::Agent(agent(1)));
    assert_eq!(decided.events(), &[Event::LanguageChanged { to: fr }][..]);
    let corrected = apply(&next, decided.events()).unwrap();
    assert_eq!(conversation(&corrected).language(), Some(&fr));
    // Relue en base, la langue revient telle quelle.
    let c = conversation(&corrected);
    let restored =
        Conversation::restore(conv_id(), c.status(), None, c.priority(), &[], Some(fr), c.version()).unwrap();
    assert_eq!(&restored, c);
    // Ce que la réception appelle : `None` quand la langue est déjà connue, la décision sinon.
    let from_email = |state: &State, language| {
        let State::Opened(c) = state else { panic!("ouverte") };
        language_from_email(c.as_ref().clone(), CanIngest::for_reception_job(), language, t(3))
    };
    assert_eq!(from_email(&corrected, ar), Ok(None));
    let decided = from_email(&state, ar).unwrap().unwrap();
    assert_eq!(decided.events(), &[Event::LanguageChanged { to: ar }][..]);
    // Pareil pour une réponse écrite depuis le lien de suivi (P3-T3b).
    let from_link = |state: &State| {
        let State::Opened(c) = state else { panic!("ouverte") };
        crate::tracking::TrackingToken::from_bytes([1; 16]).speaks(c.as_ref().clone(), ar, t(3))
    };
    assert_eq!(from_link(&corrected), Ok(None));
    assert_eq!(from_link(&state).unwrap().unwrap().events(), &[Event::LanguageChanged { to: ar }][..]);
}

proptest! {
    /// P1-T10, AC-MAIL-OUT-3 : dans n'importe quelle suite de commandes, une note interne ne produit jamais d'email
    /// (`PublicReplyQueued`) ni d'envoi (`PublicReplySent`) : seulement `InternalNoteAdded`, au nom de son auteur.
    #[test]
    fn prop_internal_note_never_emailed((mut state, run) in any_run(), author in 1_u128..4) {
        for (spec, now) in run {
            if let Ok(events) = decide_events(&state, spec.build(&state), now) {
                state = apply(&state, &events).map_err(|e| TestCaseError::fail(e.to_string()))?;
            }
            if let Ok(events) = decide_events(&state, Command::AddNote { cap: noter(author) }, now) {
                prop_assert_eq!(&events, &vec![Event::InternalNoteAdded { author: agent(author) }]);
                // La note entre dans la suite : les commandes suivantes partent de l'état qui la contient.
                state = apply(&state, &events).map_err(|e| TestCaseError::fail(e.to_string()))?;
            }
        }
    }
}

proptest! {
    /// P2-T4c1 : pour tout réglage accepté des délais, tout début de statut et tout instant, `decide` accepte
    /// l'auto-résolution ou l'auto-clôture exactement quand `auto_due` le dit (prouvée par `kani_auto_due_never_early`),
    /// et seulement dans le bon statut.
    #[test]
    fn prop_auto_status_follows_auto_due(
        resolve_h in limits::AUTO_RESOLVE_MIN_HOURS..=limits::AUTO_DELAY_MAX_HOURS,
        close_h in limits::AUTO_CLOSE_MIN_HOURS..=limits::AUTO_DELAY_MAX_HOURS,
        start in 0_i64..1_000_000 * HOUR,
        offset in 0_i64..9_000 * HOUR,
        pending in any::<bool>(),
        resolve in any::<bool>(),
    ) {
        let Ok(delays) = AutoDelays::from_hours(resolve_h, close_h) else { panic!("délais dans leurs bornes") };
        let status = if pending {
            ConversationStatus::Pending { since: t(start) }
        } else {
            ConversationStatus::Resolved { at: t(start), by: Actor::System }
        };
        let now = t(start + offset);
        let command = if resolve { Command::AutoResolve { delays } } else { Command::AutoClose { delays } };
        let accepted = decide(&with_status(status), command, now).is_ok();
        prop_assert_eq!(accepted, pending == resolve && auto_due(&status, now, delays));
    }
}
