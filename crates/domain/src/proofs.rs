//! Preuves Kani (VERIFICATION §2). Compilé seulement par `cargo kani`.

use uuid::Uuid;

use crate::authz::{
    AccountState, CanAdmin, CanAssign, CanIngest, CanNote, CanRecordSend, CanReply, Principal, can_admin, can_assign,
    can_note, can_reply,
};
use crate::bot::TopicId;
use crate::bot_flow::{Button, Node, NodeKind, Origin, Screen, offers, step};
use crate::conversation::{Actor, ConversationStatus, Priority, Trigger, transition};
use crate::decide::{Command, Conversation, State, apply, decide};
use crate::ids::{AgentId, ConversationId, MessageId, TagId};
use crate::limits;
use crate::reference::expected;
use crate::reply_token::{CONV_CHARS, base32_into, decode_base32, same};
use crate::role::Role;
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
        crate::rights::Extras::EMPTY,
        AccountState::Active,
    ))
}

/// Capacités d'un rôle quelconque, supposées accordées (les refus d'`authz` sont testés à part).
fn any_handler() -> CanAssign {
    assumed(can_assign(&any_principal()))
}

fn any_admin() -> CanAdmin {
    assumed(can_admin(&assumed(Principal::new(
        any_agent(),
        Role::Admin,
        crate::rights::Extras::EMPTY,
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

/// K3, commandes de statut : mettre en attente, résoudre, rouvrir, réveiller (agent ou échéance), spam (agent ou système),
/// « pas un spam » (admin), message reçu.
#[kani::proof]
#[kani::unwind(21)]
fn kani_version_monotonic_status() {
    let command = match kani::any::<u8>() % 9 {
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

/// K3, ouverture (refusée sur une conversation déjà ouverte), note, assignation et priorité.
#[kani::proof]
#[kani::unwind(21)]
fn kani_version_monotonic_note_assign() {
    let command = match kani::any::<u8>() % 4 {
        0 => Command::Open { cap: CanIngest::for_reception_job(), id: assumed(ConversationId::from_uuid(any_uuid())) },
        1 => Command::AddNote { cap: any_noter() },
        2 => Command::Assign { cap: any_handler(), agent: any_agent() },
        _ => Command::SetPriority { cap: any_handler(), priority: Priority::ALL[usize::from(kani::any::<u8>() % 4)] },
    };
    check_step(any_conversation([None; limits::MAX_TAGS_PER_CONVERSATION]), command);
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

/// F-MAIL-OUT-5 : « en attente » n'est atteint que par `RecordPublicReplySent`. Aucune autre commande (réponse mise en
/// file, note interne, statut, assignation, spam, message reçu) ne fait passer une conversation qui n'était pas en
/// attente à « en attente » ; et `RecordPublicReplySent` y mène toujours, sauf spam ou fermé (statut inchangé).
#[kani::proof]
#[kani::unwind(21)]
fn kani_pending_only_after_send() {
    let before = any_conversation([None; limits::MAX_TAGS_PER_CONVERSATION]);
    let state = State::Opened(Box::new(before.clone()));
    let was_pending = matches!(before.status, ConversationStatus::Pending { .. });
    let other = match kani::any::<u8>() % 13 {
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
    let sent = Command::RecordPublicReplySent {
        cap: CanRecordSend::for_send_worker(),
        message: assumed(MessageId::from_uuid(any_uuid())),
    };
    if let Ok(decided) = decide(&state, sent, any_time())
        && let Ok(State::Opened(after)) = apply(&state, decided.events())
    {
        let closed = matches!(before.status, ConversationStatus::Spam { .. } | ConversationStatus::Closed { .. });
        assert!(closed || matches!(after.status, ConversationStatus::Pending { .. }));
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
