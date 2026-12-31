//! Preuves Kani (VERIFICATION §2). Compilé seulement par `cargo kani`.

use uuid::Uuid;

use crate::authz::{
    AccountState, CanAssign, CanIngest, CanNote, CanReception, CanRecordSend, CanReply, Principal, can_assign,
    can_note, can_reception, can_reply,
};
use crate::bot::TopicId;
use crate::bot_flow::{Button, Node, NodeKind, Origin, Screen, offers, step};
use crate::bulletin::ExpectedHours;
use crate::conversation::{Actor, ConversationStatus, Priority, Trigger, transition};
use crate::decide::{Command, Conversation, SinceQueued, State, apply, decide};
use crate::ids::{AgentId, ConversationId, MessageId, TagId};
use crate::limits;
use crate::pause::Pause;
use crate::proof_of_work::Difficulty;
use crate::reference::expected;
use crate::reply::CancelWindow;
use crate::reply_token::{CONV_CHARS, base32_into, decode_base32, same};
use crate::retention::{RetentionMode, RetentionPolicy};
use crate::role::Role;
use crate::routing::{Given, Why};
use crate::sla::{AutoDelays, SlaTargets, auto_due, deadline};
use crate::threading::{
    ConversationState, KnownConversation, SenderCheck, ThreadDecision, ThreadVia, TokenCheck, resolve,
};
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
    assumed(Principal::new(
        any_agent(),
        Role::ALL[usize::from(kani::any::<u8>() % 5)],
        (crate::rights::Extras::EMPTY, crate::role_rights::RoleRights::STARTING),
        AccountState::Active,
    ))
}

/// Capacités d'un rôle quelconque, supposées accordées (les refus d'`authz` sont testés à part).
fn any_handler() -> CanAssign {
    assumed(can_assign(&any_principal()))
}

fn any_admin() -> CanReception {
    assumed(can_reception(&assumed(Principal::new(
        any_agent(),
        Role::Admin,
        (crate::rights::Extras::EMPTY, crate::role_rights::RoleRights::STARTING),
        AccountState::Active,
    ))))
}

fn any_noter() -> CanNote {
    assumed(can_note(&any_principal()))
}

fn any_replier() -> CanReply {
    assumed(can_reply(&any_principal()))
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
    match kani::any::<u8>() % 12 {
        0 => Trigger::MessageReceived,
        11 => Trigger::PublicReplyFailed,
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
    let (from, trigger, now) = (any_status(), any_trigger(), any_time());
    assert!(transition(&from, &trigger, now) == expected(&from, &trigger, now));
}

/// Une conversation ouverte quelconque. `tags` vaut `[None; …]` sauf pour le harnais des tags.
fn any_conversation(tags: [Option<TagId>; limits::MAX_TAGS_PER_CONVERSATION]) -> Conversation {
    Conversation {
        id: assumed(ConversationId::from_uuid(any_uuid())),
        status: any_status(),
        assignee: if kani::any() { Some(any_agent()) } else { None },
        priority: Priority::ALL[usize::from(kani::any::<u8>() % 4)],
        tags,
        // Sans allocation (Kani) : la langue ne joue sur aucun invariant prouvé ici, testée dans `conversation_tests`.
        language: None,
        bulletin: None,
        product: None,
        theme: None,
        version: assumed(Version::new(kani::any())),
    }
}

/// Une étape : acceptée, `apply` réussit et `version` + 1 exactement. Refusée, rien à prouver : `decide` ne reçoit qu'une
/// référence, donc l'état ne peut pas avoir changé.
fn check_step(before: Conversation, command: Command) {
    let state = State::Opened(Box::new(before.clone()));
    match decide(&state, command, any_time()) {
        Ok(decided) => match apply(&state, decided.events()) {
            Ok(State::Opened(after)) => assert!(after.version.get() == before.version.get() + 1),
            _ => unreachable!(),
        },
        Err(_) => {}
    }
}

// K3 par récurrence (VERIFICATION §2), découpée par famille de commandes. Hors du harnais des tags, ils sont vides :
// seuls `Command::Tag`, `Command::Untag` et leurs événements les lisent, les autres chemins les recopient tels quels.
// Pas dans ces harnais : la réponse mise en file (`SendPublicReply`), la langue (`SetLanguage`, `SetLanguageFromEmail`)
// le bulletin (`LinkBulletin`), le produit et le thème (`Classify`) et le classement du bot (`TagByBot`, `SetPriorityBySystem`), couverts par la propriété `prop_version_strictly_increments`, qui tire toutes les commandes.

fn any_message() -> MessageId {
    assumed(MessageId::from_uuid(any_uuid()))
}

fn any_since() -> SinceQueued {
    if kani::any() { SinceQueued::Nothing } else { SinceQueued::Superseded }
}

fn any_sent(since: SinceQueued) -> Command {
    Command::RecordPublicReplySent { cap: CanRecordSend::for_send_worker(), message: any_message(), since }
}

fn any_failed() -> Command {
    Command::RecordPublicReplyFailed { cap: CanRecordSend::for_send_worker(), message: any_message() }
}

/// Avis de non-remise : même bras de `decide` que `any_failed` (`ac_p2_t4_bounce_has_the_effect_of_a_failed_send`), donc
/// prouvé une seule fois : l'ajouter aux deux preuves d'envoi épuisait la mémoire.
fn any_bounced() -> Command {
    Command::RecordPublicReplyBounced { cap: CanIngest::for_reception_job(), message: any_message() }
}

/// K3, commandes de statut : mettre en attente, résoudre, rouvrir, réveiller (agent ou échéance), spam (agent ou système),
/// « pas un spam » (admin), message reçu, réponse notée partie (rien reçu depuis, ou quelque chose), en échec ou
/// non remise.
#[kani::proof]
#[kani::unwind(21)]
fn kani_version_monotonic_status() {
    let command = match kani::any::<u8>() % 12 {
        9 => any_sent(any_since()),
        10 => any_failed(),
        11 => any_bounced(),
        0 => Command::Snooze { cap: any_handler(), until: any_time() },
        8 => Command::WakeSnoozed,
        7 => Command::NotSpam { cap: any_admin() },
        5 => Command::ReceiveMessage { cap: CanIngest::for_reception_job() },
        1 => Command::Resolve { cap: any_handler() },
        2 => Command::Reopen { cap: any_handler() },
        3 => Command::Unsnooze { cap: any_handler() },
        4 => Command::MarkSpamBySystem { cap: CanIngest::for_reception_job() },
        _ => Command::MarkSpam { cap: any_handler() },
    };
    check_step(any_conversation([None; limits::MAX_TAGS_PER_CONVERSATION]), command);
}

/// K3, ouverture (refusée sur une conversation déjà ouverte), note, assignation, son retrait et priorité.
#[kani::proof]
#[kani::unwind(21)]
fn kani_version_monotonic_note_assign() {
    let command = match kani::any::<u8>() % 7 {
        6 => Command::Route { cap: CanIngest::for_reception_job(), to: Given { agent: any_agent(), why: Why::Chance } },
        4 => Command::Unassign { cap: any_handler() },
        5 => Command::ReleaseAssignee,
        0 => Command::Open { cap: CanIngest::for_reception_job(), id: assumed(ConversationId::from_uuid(any_uuid())) },
        1 => Command::AddNote { cap: any_noter() },
        2 => Command::Assign { cap: any_handler(), agent: any_agent() },
        _ => Command::SetPriority { cap: any_handler(), priority: Priority::ALL[usize::from(kani::any::<u8>() % 4)] },
    };
    check_step(any_conversation([None; limits::MAX_TAGS_PER_CONVERSATION]), command);
}

/// K2 : dans tout état (pas encore ouverte, ou ouverte avec n'importe quels statut, version, assignation et priorité ;
/// sans étiquette ni langue, que `AddNote` ne lit pas : `prop_internal_note_never_emailed` les fait varier), par tout
/// agent qui peut écrire une note, une note interne ne produit jamais d'email ni d'envoi : la décision acceptée ne porte que `InternalNoteAdded`, au nom de l'auteur. L'état étant quelconque, cela vaut pour l'état
/// atteint après toute suite de commandes, de toute longueur (VERIFICATION §2) ; aucune commande ne prend une note en
/// entrée, donc aucune ne peut en tirer un email plus tard.
#[kani::proof]
#[kani::unwind(21)]
fn kani_note_never_emailed() {
    let state = if kani::any() {
        State::NotOpened
    } else {
        State::Opened(Box::new(any_conversation([None; limits::MAX_TAGS_PER_CONVERSATION])))
    };
    let cap = any_noter();
    let author = cap.agent();
    if let Ok(decided) = decide(&state, Command::AddNote { cap }, any_time()) {
        assert!(decided.events() == [crate::decide::Event::InternalNoteAdded { author }]);
    }
}

/// K4 : deux `SendPublicReply` préparées sur la même version (quelconque), par n'importe quels agents, sur n'importe
/// quelle conversation : au plus une est acceptée.
#[kani::proof]
#[kani::unwind(21)]
fn kani_single_reply_per_version() {
    let expected = assumed(Version::new(kani::any()));
    let state = State::Opened(Box::new(any_conversation([None; limits::MAX_TAGS_PER_CONVERSATION])));
    let reply = || Command::SendPublicReply {
        cap: any_replier(),
        expected,
        message: assumed(MessageId::from_uuid(any_uuid())),
    };
    let first = decide(&state, reply(), any_time());
    let after = match &first {
        Ok(decided) => match apply(&state, decided.events()) {
            Ok(next) => next,
            Err(_) => unreachable!(),
        },
        Err(_) => state.clone(),
    };
    let second = decide(&after, reply(), any_time());
    assert!(first.is_err() || second.is_err());
}

/// F-MAIL-OUT-5 : « en attente » n'est atteint que par `RecordPublicReplySent`. Aucune des commandes essayées ici (réponse
/// mise en file, note interne, statut, assignation, priorité, spam, message reçu, échec d'envoi) ne fait passer une
/// conversation qui n'était pas en attente à « en attente ». L'avis de non-remise, l'ouverture,
/// les étiquettes, la langue, l'auto-résolution et l'auto-clôture n'y sont pas : la propriété `prop_pending_only_after_send` tire toutes les commandes.
#[kani::proof]
#[kani::unwind(21)]
fn kani_pending_only_after_send() {
    let before = any_conversation([None; limits::MAX_TAGS_PER_CONVERSATION]);
    let state = State::Opened(Box::new(before.clone()));
    let was_pending = matches!(before.status, ConversationStatus::Pending { .. });
    let other = match kani::any::<u8>() % 16 {
        15 => Command::Unassign { cap: any_handler() },
        14 => Command::ReleaseAssignee,
        13 => any_failed(),
        12 => Command::WakeSnoozed,
        11 => Command::NotSpam { cap: any_admin() },
        0 => Command::Snooze { cap: any_handler(), until: any_time() },
        1 => Command::Resolve { cap: any_handler() },
        2 => Command::Reopen { cap: any_handler() },
        3 => Command::Unsnooze { cap: any_handler() },
        4 => Command::MarkSpamBySystem { cap: CanIngest::for_reception_job() },
        5 => Command::MarkSpam { cap: any_handler() },
        6 => Command::ReceiveMessage { cap: CanIngest::for_reception_job() },
        7 => Command::AddNote { cap: any_noter() },
        8 => Command::Assign { cap: any_handler(), agent: any_agent() },
        9 => Command::SetPriority { cap: any_handler(), priority: Priority::ALL[usize::from(kani::any::<u8>() % 4)] },
        _ => Command::SendPublicReply {
            cap: any_replier(),
            expected: before.version,
            message: assumed(MessageId::from_uuid(any_uuid())),
        },
    };
    if let Ok(decided) = decide(&state, other, any_time())
        && let Ok(State::Opened(after)) = apply(&state, decided.events())
        && matches!(after.status, ConversationStatus::Pending { .. })
    {
        assert!(was_pending);
    }
}

/// F-MAIL-OUT-5, suite de `kani_pending_only_after_send` : `RecordPublicReplySent` mène toujours à « en attente » si rien
/// n'est entré depuis la mise en file, sauf spam ou fermé, et ne change jamais le statut sinon. Un échec laisse toujours
/// la demande ouverte, sauf spam ou fermé. La preuve porte sur les commandes acceptées ; qu'elles ne soient jamais refusées
/// (hors version au maximum) est vérifié par `prop_pending_only_after_send`. Preuve à part : réunies, elles approchaient la limite de temps du job de CI.
/// Solveur kissat : le solveur par défaut prenait 7,6 Go et arrêtait le runner selon l'ordre des symboles ; ici 3,2 Go.
#[kani::proof]
#[kani::unwind(21)]
#[kani::solver(kissat)]
fn kani_send_outcome_status() {
    let before = any_conversation([None; limits::MAX_TAGS_PER_CONVERSATION]);
    let status = before.status;
    let state = State::Opened(Box::new(before));
    let closed = matches!(status, ConversationStatus::Spam { .. } | ConversationStatus::Closed { .. });
    let since = any_since();
    if let Ok(decided) = decide(&state, any_sent(since), any_time())
        && let Ok(State::Opened(after)) = apply(&state, decided.events())
    {
        match since {
            SinceQueued::Nothing => assert!(closed || matches!(after.status, ConversationStatus::Pending { .. })),
            SinceQueued::Superseded => assert!(after.status == status),
        }
    }
    if let Ok(decided) = decide(&state, any_failed(), any_time())
        && let Ok(State::Opened(after)) = apply(&state, decided.events())
    {
        assert!(if closed { after.status == status } else { after.status == ConversationStatus::Open });
    }
}

/// K8 : pour tout départ et toute durée, le calcul de l'échéance ne panique pas (ni débordement ni conversion) et une
/// échéance rendue n'est jamais avant le départ.
#[kani::proof]
fn kani_sla_no_overflow() {
    let start = any_time();
    let nanos: u32 = kani::any();
    kani::assume(nanos < 1_000_000_000);
    let delay = std::time::Duration::new(kani::any(), nanos);
    if let Some(due) = deadline(start, delay) {
        assert!(due >= start);
    }
}

/// K9 : pour tout nombre, une borne de `limits` accepte exactement ce qui est dans ses limites, bornes comprises, et garde la
/// valeur donnée ; aucun de ces contrôles ne panique. La session SMTP reste entre sa base et son maximum, quel que soit le
/// poids du message, et un message plus lourd n'a jamais moins de temps.
#[kani::proof]
fn kani_limits() {
    let n: u32 = kani::any();
    let long: u64 = kani::any();
    let signed: i64 = kani::any();

    let version = Version::new(long).ok().map(|v| v.get());
    assert!(version == (long <= limits::VERSION_MAX).then_some(long));
    let instant = Timestamp::from_unix_micros(signed).ok().map(|t| t.as_unix_micros());
    let in_time = signed >= limits::TIMESTAMP_MIN_UNIX_MICROS && signed <= limits::TIMESTAMP_MAX_UNIX_MICROS;
    assert!(instant == in_time.then_some(signed));
    let window = CancelWindow::parse(long).ok().map(|w| w.secs());
    assert!(window == (long <= limits::REPLY_CANCEL_WINDOW_MAX_SECS).then_some(long));
    let bits = Difficulty::parse(n).map(|d| d.bits());
    assert!(bits == (n >= limits::WIDGET_POW_MIN_BITS && n <= limits::WIDGET_POW_MAX_BITS).then_some(n));
    let pause = Pause::from_hours(n).map(|p| p.hours());
    assert!(pause == (n >= 1 && n <= limits::PAUSE_MAX_HOURS).then_some(n));
    let lasts = ExpectedHours::new(signed).ok().map(|h| i64::from(h.get()));
    assert!(lasts == (signed >= 1 && signed <= i64::from(limits::BULLETIN_HOURS_MAX)).then_some(signed));

    let other: u32 = kani::any();
    let hours = |h: u32| std::time::Duration::from_secs(u64::from(h) * 3600);
    let delays_fit = n >= limits::AUTO_RESOLVE_MIN_HOURS
        && n <= limits::AUTO_DELAY_MAX_HOURS
        && other >= limits::AUTO_CLOSE_MIN_HOURS
        && other <= limits::AUTO_DELAY_MAX_HOURS;
    let delays = AutoDelays::from_hours(n, other).ok().map(|d| (d.resolve_after(), d.close_after()));
    assert!(delays == delays_fit.then_some((hours(n), hours(other))));
    let targets_fit = n >= 1 && n <= other && other <= limits::SLA_TARGET_MAX_HOURS;
    let targets = SlaTargets::from_hours(n, other).ok().map(|t| (t.first_response(), t.resolution()));
    assert!(targets == targets_fit.then_some((hours(n), hours(other))));
    let days_fit = n >= limits::RAW_RETENTION_MIN_DAYS
        && n <= limits::RETENTION_MAX_DAYS
        && other >= limits::SENT_FILE_RETENTION_MIN_DAYS
        && other <= limits::RETENTION_MAX_DAYS;
    let kept =
        RetentionPolicy::from_days(RetentionMode::Delete, Some(n), Some(other)).ok().map(|p| (p.raw(), p.sent_files()));
    let days = |d: u32| Some(std::time::Duration::from_secs(u64::from(d) * 86_400));
    assert!(kept == days_fit.then_some((days(n), days(other))));

    let (light, heavy): (usize, usize) = (kani::any(), kani::any());
    kani::assume(light <= heavy);
    let secs = limits::smtp_session_secs(light);
    assert!(secs >= limits::SMTP_SESSION_TIMEOUT_SECS && secs <= limits::SMTP_SESSION_MAX_SECS);
    assert!(secs <= limits::smtp_session_secs(heavy));
    assert!(limits::smtp_session_secs(0) == limits::SMTP_SESSION_TIMEOUT_SECS);
    assert!(limits::smtp_session_secs(usize::MAX) == limits::SMTP_SESSION_MAX_SECS);
}

/// K3 et F-CONV-4 pour l'auto-résolution et l'auto-clôture, délais par défaut : acceptées, la version avance
/// d'exactement 1, et jamais avant que le délai se soit écoulé depuis le début du statut (168 h en attente, 720 h
/// résolue). Pour tout délai réglé : `kani_auto_due_never_early` (la comparaison seule) et la propriété
/// `prop_auto_status_follows_auto_due` (qui relie `decide` à cette comparaison). Des délais symboliques ici
/// dépassaient 30 min (CI de la PR 291).
#[kani::proof]
#[kani::unwind(21)]
fn kani_auto_status_never_early() {
    let before = any_conversation([None; limits::MAX_TAGS_PER_CONVERSATION]);
    let resolve = kani::any::<bool>();
    let delays = AutoDelays::default();
    let command = || if resolve { Command::AutoResolve { delays } } else { Command::AutoClose { delays } };
    let now = any_time();
    let state = State::Opened(Box::new(before.clone()));
    if decide(&state, command(), now).is_ok() {
        let elapsed = |start: Timestamp, delay| now.duration_since(start).is_some_and(|d| d >= delay);
        match before.status {
            ConversationStatus::Pending { since } => assert!(resolve && elapsed(since, delays.resolve_after())),
            ConversationStatus::Resolved { at, .. } => assert!(!resolve && elapsed(at, delays.close_after())),
            _ => unreachable!(),
        }
    }
    check_step(before, command());
}

/// F-CONV-4, P2-T4c1 : pour tout statut, tout instant et tout réglage accepté des délais, l'échéance n'est atteinte
/// qu'une fois le délai écoulé depuis le début du statut (en attente ou résolue), et jamais pour un autre statut.
#[kani::proof]
fn kani_auto_due_never_early() {
    let status = any_status();
    let delays = assumed(AutoDelays::from_hours(kani::any(), kani::any()));
    let now = any_time();
    if auto_due(&status, now, delays) {
        // Comparé en microsecondes (les délais sont des heures entières, donc exacts) : `duration_since` divise par 10⁶,
        // ce qui rendait la preuve trop lente pour des délais symboliques.
        let elapsed = |start: Timestamp, delay: std::time::Duration| {
            i128::from(now.as_unix_micros()) - i128::from(start.as_unix_micros())
                >= i128::try_from(delay.as_micros()).unwrap_or(i128::MAX)
        };
        match status {
            ConversationStatus::Pending { since } => assert!(elapsed(since, delays.resolve_after())),
            ConversationStatus::Resolved { at, .. } => assert!(elapsed(at, delays.close_after())),
            _ => unreachable!(),
        }
    }
}

/// K3, ajout d'un tag : chaque emplacement est quelconque (vide ou n'importe quel tag, doublons compris).
#[kani::proof]
#[kani::unwind(21)]
fn kani_version_monotonic_tag() {
    let tags = core::array::from_fn(|_| if kani::any() { Some(assumed(TagId::from_uuid(any_uuid()))) } else { None });
    let tag = assumed(TagId::from_uuid(any_uuid()));
    check_step(any_conversation(tags), Command::Tag { cap: any_handler(), tag });
}

/// K3, retrait d'un tag : même espace que l'ajout, dans un harnais à part (un seul à explorer à la fois).
#[kani::proof]
#[kani::unwind(21)]
fn kani_version_monotonic_untag() {
    let tags = core::array::from_fn(|_| if kani::any() { Some(assumed(TagId::from_uuid(any_uuid()))) } else { None });
    let tag = assumed(TagId::from_uuid(any_uuid()));
    check_step(any_conversation(tags), Command::Untag { cap: any_handler(), tag });
}

/// K6, aller-retour : l'écriture base 32 d'une conversation se relit à l'identique, et un MAC est égal à lui-même.
/// La mise en forme `r.<conv>.<mac>` autour, et le MAC réel, sont testés par propriétés (`prop_reply_token_roundtrip`).
#[kani::proof]
#[kani::unwind(28)]
fn kani_reply_token() {
    let value = any_uuid().as_u128();
    let mut text = [0_u8; CONV_CHARS];
    base32_into(value, &mut text);
    assert!(decode_base32(&text) == Some(value));
    let mac: [u8; 10] = kani::any();
    assert!(same(&mac, &mac));
}

/// K6, refus : `parse_reply_tag` refuse toute autre longueur à la première garde, puis n'accepte que l'écriture
/// canonique d'une conversation (le décodage base 32 est l'inverse exact de l'encodage, sur 26 octets quelconques) et
/// un MAC égal octet pour octet (comparaison en temps constant exacte).
#[kani::proof]
#[kani::unwind(28)]
fn kani_reply_token_rejects_others() {
    let bytes: [u8; CONV_CHARS] = kani::any();
    if let Some(value) = decode_base32(&bytes) {
        let mut again = [0_u8; CONV_CHARS];
        base32_into(value, &mut again);
        assert!(again == bytes);
    }
    let (a, b): ([u8; 10], [u8; 10]) = (kani::any(), kani::any());
    assert!(same(&a, &b) == (a == b));
}

fn any_known(id: ConversationId) -> KnownConversation {
    let state = match kani::any::<u8>() % 3 {
        0 => ConversationState::Active,
        1 => ConversationState::Closed,
        _ => ConversationState::Spam,
    };
    let sender = if kani::any() { SenderCheck::Contact } else { SenderCheck::Mismatch };
    KnownConversation { id, state, sender }
}

/// K7 : jeton signé valide et connu > en-têtes (fil dont l'expéditeur est le contact, sinon nouvelle liée) > sujet
/// (contact seulement) > nouveau, pour toutes les combinaisons de présence et de validité ; jamais d'attache d'un autre
/// expéditeur sans le jeton.
#[kani::proof]
#[kani::unwind(4)]
fn kani_thread_priority() {
    let (a, b) = (assumed(ConversationId::from_uuid(any_uuid())), assumed(ConversationId::from_uuid(any_uuid())));
    let unknown = assumed(ConversationId::from_uuid(any_uuid()));
    kani::assume(a != b && a != unknown && b != unknown);
    let known = [any_known(a), any_known(b)];
    let pick = || match kani::any::<u8>() % 3 {
        0 => a,
        1 => b,
        _ => unknown,
    };
    let token = match kani::any::<u8>() % 3 {
        0 => TokenCheck::Absent,
        1 => TokenCheck::Invalid,
        _ => TokenCheck::Valid(pick()),
    };
    let all = [pick(), pick()];
    let headers = all.get(..usize::from(kani::any::<u8>() % 3)).unwrap_or(&[]);
    let subject = if kani::any() { Some(pick()) } else { None };
    let find = |id: ConversationId| known.iter().find(|k| k.id == id).copied();
    let target = |d: ThreadDecision| match d {
        ThreadDecision::Attach { conversation, .. } => Some(conversation),
        ThreadDecision::NewLinked { previous, .. } => Some(previous),
        ThreadDecision::New => None,
        // Un avis de non-remise ne passe pas par `resolve`.
        ThreadDecision::Bounce { .. } | ThreadDecision::AckBounce { .. } => unreachable!(),
    };
    let decision = resolve(token, headers, subject, &known);
    let first_own = headers.iter().filter_map(|id| find(*id)).find(|k| k.sender == SenderCheck::Contact);
    let first_any = headers.iter().find_map(|id| find(*id));
    let by_subject = subject.and_then(find).filter(|k| k.sender == SenderCheck::Contact);
    let expected = match token {
        TokenCheck::Valid(id) if find(id).is_some() => Some(id),
        _ => first_own.or(first_any).or(by_subject).map(|k| k.id),
    };
    assert!(target(decision) == expected);
    if let ThreadDecision::Attach { conversation, via, sender } = decision {
        assert!(via == ThreadVia::Token || sender == SenderCheck::Contact);
        assert!(find(conversation).is_some_and(|k| k.state != ConversationState::Closed));
    }
}

/// Modèle de K10 : plan de 8 lignes au plus (thèmes et sujets, identifiants 1 à 8), sans texte.
const K10_LINES: usize = 8;

fn k10_id(n: u32) -> TopicId {
    assumed(TopicId::new(n))
}

/// Un identifiant du plan, ou 9 (absent du plan).
fn k10_any_id() -> TopicId {
    let n: u32 = kani::any();
    kani::assume((1..=9).contains(&n));
    k10_id(n)
}

fn k10_any_screen() -> Screen {
    match kani::any::<u8>() % 5 {
        0 => Screen::Welcome,
        1 => Screen::Theme(k10_any_id()),
        2 => Screen::Answer(k10_any_id()),
        3 => Screen::Solved(k10_any_id()),
        _ => Screen::Team(match kani::any::<u8>() % 7 {
            0 => Origin::Home,
            1 => Origin::Theme(k10_any_id()),
            2 => Origin::Topic(k10_any_id()),
            3 => Origin::Answer(k10_any_id()),
            4 => Origin::Solved(k10_any_id()),
            5 => Origin::DontKnow(None),
            _ => Origin::DontKnow(Some(k10_any_id())),
        }),
    }
}

fn k10_any_button() -> Button {
    match kani::any::<u8>() % 7 {
        0 => Button::Theme(k10_any_id()),
        1 => Button::Topic(k10_any_id()),
        2 => Button::DontKnow,
        3 => Button::Back,
        4 => Button::Solved,
        5 => Button::Restart,
        _ => Button::WriteTeam,
    }
}

/// K10 (VERIFICATION §2, BOT §3) : pour tout plan de 8 lignes au plus, le formulaire ne montre aucun bouton ; depuis
/// tout écran du plan, « Écrire à l'équipe » est montré et mène au formulaire, et tout pas mène au formulaire ou à un
/// écran du plan (qui montre donc à son tour « Écrire à l'équipe ») ; toute marche en avant (thème, sujet, « Je ne sais
/// pas », « Écrire à l'équipe ») va de l'accueil à un thème ou au but, et d'un thème au but (réponse du plan ou
/// formulaire) : deux clics au plus. Les identifiants du modèle valent 1 à 8 dans l'ordre du plan : le moteur ne les
/// compare que par égalité. Le plan réel est couvert par `prop_bot_tree_human_exit`.
#[kani::proof]
#[kani::unwind(10)]
fn kani_bot_outline_human_exit() {
    let kinds = [NodeKind::Theme, NodeKind::Answer, NodeKind::Unanswered, NodeKind::Team];
    let mut all = [Node { id: k10_id(1), kind: NodeKind::Theme }; K10_LINES];
    for (n, node) in (1_u32..).zip(all.iter_mut()) {
        let kind = kinds.get(usize::from(kani::any::<u8>() % 4)).copied().unwrap_or(NodeKind::Theme);
        *node = Node { id: k10_id(n), kind };
    }
    let len: usize = kani::any();
    kani::assume(len <= K10_LINES);
    let nodes = all.get(..len).unwrap_or(&[]);
    // Bien formé : un sujet suit toujours un thème.
    kani::assume(nodes.first().is_none_or(|n| n.kind == NodeKind::Theme));
    let kind_of = |id: TopicId| nodes.iter().find(|n| n.id == id).map(|n| n.kind);
    let in_plan = |screen: Screen| match screen {
        Screen::Welcome => true,
        Screen::Theme(t) => kind_of(t) == Some(NodeKind::Theme),
        Screen::Answer(x) | Screen::Solved(x) => kind_of(x) == Some(NodeKind::Answer),
        Screen::Team(_) => false,
    };
    let (screen, button) = (k10_any_screen(), k10_any_button());
    if let Screen::Team(_) = screen {
        assert!(!offers(nodes, screen, button));
    }
    if !in_plan(screen) {
        return;
    }
    assert!(offers(nodes, screen, Button::WriteTeam));
    assert!(matches!(step(nodes, screen, Button::WriteTeam), Some(Screen::Team(_))));
    let Some(next) = step(nodes, screen, button) else { return };
    let form = matches!(next, Screen::Team(_));
    assert!(form || in_plan(next));
    let forward = matches!(button, Button::Theme(_) | Button::Topic(_) | Button::DontKnow | Button::WriteTeam);
    if forward {
        let goal = form || matches!(next, Screen::Answer(_));
        match screen {
            Screen::Welcome => assert!(goal || matches!(next, Screen::Theme(_))),
            _ => assert!(goal),
        }
    }
}

// ---- K10 sur le graphe (ADR 0019, P5-T1e) ----

use crate::bot::graph::walk::{
    At, Origin as GOrigin, Screen as GScreen, Tap, offers as goffers, start as gstart, step as gstep,
};
use crate::bot::graph::{
    AnswerKind, AnswerName, Block, BlockId, BlockKind, Button as GButton, Flow, FlowId, FlowKind, Graph, Skip,
};
use crate::bot::{Label, Texts};

/// Nombre de blocs du modèle de la preuve K10 sur le graphe (Début compris).
const K10G_BLOCKS: u32 = 3;

fn k10g_block(n: u32) -> BlockId {
    assumed(BlockId::new(n))
}

/// Une sortie du bloc `from` : aucune suite, ou un bloc plus loin dans la liste (le modèle est donc sans boucle, et
/// tout graphe sans boucle de `K10G_BLOCKS` blocs s'y ramène en numérotant ses blocs dans un ordre topologique).
fn k10g_next(from: u32) -> Option<BlockId> {
    let n: u32 = kani::any();
    kani::assume(n == 0 || (n > from && n <= K10G_BLOCKS));
    if n == 0 { None } else { Some(k10g_block(n)) }
}

/// Un graphe d'un parcours par défaut : Début, puis des blocs de sortes et de liens quelconques vers l'avant. Les
/// sortes traversées (Message, Lien, Vidéo, Image, Article, Classer) se comportent de même : Message les représente. Chaque preuve
/// l'oublie (`forget`) au lieu de le détruire : libérer les textes de toutes les sortes n'est pas ce qu'elle prouve, et coûte la mémoire de la machine.
fn k10g_graph() -> Graph {
    let mut blocks = vec![Block { id: k10g_block(1), kind: BlockKind::Start { next: k10g_next(1) } }];
    for n in 2..=K10G_BLOCKS {
        let text = assumed(Texts::new(Vec::new()));
        let kind = match kani::any::<u8>() % 6 {
            0 => BlockKind::Message { text, next: k10g_next(n) },
            1 => {
                let label = assumed(Texts::new(Vec::new()));
                let button = |next| GButton { label: label.clone(), next };
                BlockKind::Buttons { text, buttons: vec![button(k10g_next(n)), button(k10g_next(n))] }
            }
            2 => BlockKind::Answer(assumed(crate::ResponseId::from_uuid(Uuid::from_u128(1)))),
            3 => BlockKind::Question {
                name: AnswerName::kani_blank(),
                answer: AnswerKind::Identifier,
                text,
                fallback: assumed(Texts::new(Vec::new())),
                received: k10g_next(n),
                skipped: if kani::any() { Skip::Never } else { Skip::To(k10g_next(n)) },
            },
            4 => BlockKind::List { list: assumed(crate::BotListId::from_uuid(Uuid::from_u128(1))), thanks: text },
            _ => BlockKind::Team,
        };
        blocks.push(Block { id: k10g_block(n), kind });
    }
    let root = assumed(FlowId::new(1));
    Graph::kani_unchecked(vec![Flow { id: root, name: Label::kani_blank(), kind: FlowKind::Default, blocks }])
}

/// Un écran quelconque d'un bloc du parcours 1 (bloc, ou fin après « C'est réglé »).
fn k10g_screen() -> GScreen {
    let id: u32 = kani::any();
    kani::assume(id >= 1 && id <= K10G_BLOCKS);
    let at = At { flow: assumed(FlowId::new(1)), block: k10g_block(id), call: None };
    if kani::any() { GScreen::Block(at) } else { GScreen::Solved(at) }
}

fn k10g_tap() -> Tap {
    match kani::any::<u8>() % 8 {
        0 => Tap::Choice(0),
        1 => Tap::Choice(1),
        2 => Tap::Received,
        3 => Tap::Skipped,
        4 => Tap::DontKnow,
        5 => Tap::Solved,
        6 => Tap::Restart,
        _ => Tap::WriteTeam,
    }
}

/// Vrai si l'écran est le formulaire, ou un écran du parcours qui montre « Écrire à l'équipe ».
fn k10g_human(graph: &Graph, screen: GScreen) -> bool {
    matches!(screen, GScreen::Team(_)) || goffers(graph, assumed(FlowId::new(1)), screen, Tap::WriteTeam)
}

/// K10 sur le graphe (ADR 0019, VERIFICATION §2), première partie : sur un modèle d'un parcours de `K10G_BLOCKS` blocs
/// sans boucle, de sortes et de liens quelconques, le premier écran est le formulaire ou montre « Écrire à l'équipe » ;
/// tout écran qui montre un bouton montre aussi « Écrire à l'équipe », qui mène au formulaire ; le formulaire ne montre
/// aucun bouton ; tout bloc où le visiteur s'arrête, sauf le formulaire, montre « Écrire à l'équipe » (`is_screen` et le
/// moteur disent donc la même chose, et le compte des écrans est juste). L'absence de boucle et les limites d'un chemin
/// (12 écrans, 40 blocs, ADR 0027) sont garanties par `Graph::new` (propriétés de `bot_graph.rs`) ; le graphe réel (600 blocs, sous-parcours) est couvert par `ac_p5_t1_graph_table_human_exit`.
#[kani::proof]
#[kani::unwind(4)]
fn kani_bot_graph_human_exit() {
    let graph = k10g_graph();
    let root = assumed(FlowId::new(1));
    assert!(gstart(&graph, root).is_some_and(|a| k10g_human(&graph, a.screen)));
    let (screen, tap) = (k10g_screen(), k10g_tap());
    let at = At { flow: root, block: k10g_block(1), call: None };
    assert!(!goffers(&graph, root, GScreen::Team(GOrigin::Gap(at)), tap));
    if goffers(&graph, root, screen, tap) {
        assert!(goffers(&graph, root, screen, Tap::WriteTeam));
        assert!(gstep(&graph, root, screen, Tap::WriteTeam).is_some_and(|a| matches!(a.screen, GScreen::Team(_))));
    }
    if let GScreen::Block(at) = screen {
        let kind = graph.flows().first().and_then(|f| f.blocks.iter().find(|b| b.id == at.block)).map(|b| &b.kind);
        let stops = kind.is_some_and(|k| k.is_screen() && !matches!(k, BlockKind::Team));
        assert!(goffers(&graph, root, screen, Tap::WriteTeam) == stops);
    }
    std::mem::forget(graph);
}

/// K10 sur le graphe, seconde partie : sur le même modèle, tout bouton « en avant » montré (un bouton du bloc, « reçu »,
/// « passer ») mène, après au plus autant de blocs traversés que le parcours en a, au formulaire ou à un écran de
/// bloc Boutons, Question, Réponse ou Liste du parcours choisi, écrans qui montrent « Écrire à l'équipe » (première
/// partie). Les autres boutons ne traversent rien : formulaire, même écran, ou premier écran (première partie).
#[kani::proof]
#[kani::unwind(4)]
fn kani_bot_graph_step_stays_human() {
    let graph = k10g_graph();
    let root = assumed(FlowId::new(1));
    // Seul l'écran d'un bloc montre un bouton en avant (la fin après « C'est réglé » n'en a pas, première partie).
    let id: u32 = kani::any();
    kani::assume(id >= 1 && id <= K10G_BLOCKS);
    let screen = GScreen::Block(At { flow: root, block: k10g_block(id), call: None });
    let tap = match kani::any::<u8>() % 4 {
        0 => Tap::Choice(0),
        1 => Tap::Choice(1),
        2 => Tap::Received,
        _ => Tap::Skipped,
    };
    let blocks = usize::try_from(K10G_BLOCKS).unwrap_or(usize::MAX);
    let kind_of =
        |id: BlockId| graph.flows().first().and_then(|f| f.blocks.iter().find(|b| b.id == id)).map(|b| &b.kind);
    if let Some(arrival) = gstep(&graph, root, screen, tap) {
        assert!(arrival.passed.len() <= blocks);
        // Un bouton en avant ne mène jamais à la fin après « C'est réglé ».
        assert!(!matches!(arrival.screen, GScreen::Solved(_)));
        match arrival.screen {
            GScreen::Team(_) | GScreen::Solved(_) => {}
            GScreen::Block(at) => {
                assert!(at.flow == root && at.call.is_none());
                assert!(kind_of(at.block).is_some_and(|k| k.is_screen() && !matches!(k, BlockKind::Team)));
            }
        }
    }
    std::mem::forget(graph);
}
