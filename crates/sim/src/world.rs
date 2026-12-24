//! Simulateur déterministe, version légère (P2-T1b, VERIFICATION §4). Un seul fil, aucune bibliothèque de simulation :
//! une heure simulée, un aléa à graine et `MemoryRepo`. À chaque pas, la graine choisit : un email arrive (parfois en double), la
//! réception avance d'une phase, un agent fait un geste, répond (parfois à deux sur la même version) ou annule, les échéances passent, l'envoi avance d'une phase, le temps
//! avance, ou le serveur s'arrête brutalement (tout ce qui est en cours en mémoire est perdu ; la base et la boîte
//! mail restent). Après chaque pas, les invariants de DATA_MODEL qui se voient ici sont vérifiés ; à la fin, une
//! vidange sans panne vérifie qu'aucune demande n'est perdue et qu'aucun email n'est parti deux fois.
//!
//! Hors du champ d'ici : les jetons (INV-9 : aucun jeton n'existe en mémoire) ; la gestion des comptes (aucun pas ne
//! désactive ni ne rétrograde un agent) : INV-8 (un administrateur actif) est contrôlé mais rien ici ne peut le violer
//! (éprouvé par `tests/postgres`, P2-T1c3). La panne brutale éprouve le modèle de `MemoryRepo` : le vrai code de `store` et de `jobs` n'est appelé que
//! par `tests/postgres`, sur un vrai PostgreSQL.
//!
//! `testkit` reste une dépendance de test seulement (`ac_p0_t5c_testkit_only_dev_dependency`) : le jeton des agents
//! simulés vient de l'appelant (`Grant`, `testkit::active_principal` dans les tests et `just sim`).

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use domain::authz::{Denied, Principal, can_assign, can_note, can_reception, can_reply};
use domain::conversation::{ConversationStatus, Outcome, Priority, Trigger, transition};
use domain::decide::{Command, Conversation, Decided, Event, State, apply, decide};
use domain::ports::{Rng, SendFailure};
use domain::reply::CancelWindow;
use domain::role::Role;
use domain::sla::AutoDelays;
use domain::{AgentId, ConversationId, Locale, MessageId, TagId, Timestamp, Version, limits};
use store::conversation::{Aging, Change, OutboxKind, RepoError, event_record};

use crate::memory::{
    AgentState, Claim, DeadReason, Delivery, EmailKey, Ingested, MemoryRepo, ReplyState, Subject, TagState,
};
use crate::repo::Repo;

/// Début de chaque scénario (2 déc. 2026, 10 h UTC).
const SIM_START_MICROS: i64 = 1_796_205_600_000_000;

/// Tirage d'une action sur 100 : bornes (exclues) de chaque tranche, dans l'ordre de `World::act` ; le reste
/// (98 et 99) est un arrêt brutal.
const ACT_OUT_OF: usize = 100;
const ACT_MAIL_END: usize = 15;
const ACT_INGEST_END: usize = 32;
const ACT_GESTURE_END: usize = 52;
const ACT_REPLY_END: usize = 60;
const ACT_TIMERS_END: usize = 68;
const ACT_SEND_END: usize = 85;
const ACT_WAIT_END: usize = 98;
/// Une attente sur `WAIT_LONG_ONE_IN` dure quatre jours (au-delà des échéances de clôture) ; les autres, de 1 à
/// `WAIT_MAX_MINUTES` minutes.
const WAIT_LONG_ONE_IN: usize = 20;
const WAIT_LONG_SECS: u64 = 4 * 24 * 3600;
const WAIT_MAX_MINUTES: usize = 360;
/// Un report dure de 1 à `SNOOZE_MAX_HOURS` heures.
const SNOOZE_MAX_HOURS: usize = 72;
/// Issue d'un envoi sur 20 : envoyé sous `SEND_OK_END`, échec passager sous `SEND_TRANSIENT_END`, sinon définitif.
const SEND_OUT_OF: usize = 20;
const SEND_OK_END: usize = 17;
const SEND_TRANSIENT_END: usize = 19;
/// INV-11 : un code fait au plus 32 caractères ; un UUID écrit en a 36.
const CODE_MAX_CHARS: usize = 32;
const UUID_CHARS: usize = 36;

/// La graine de `just sim` : `42` ou `SEED=42` (just passe l'argument tel qu'écrit).
pub fn parse_seed(arg: &str) -> Option<u64> {
    arg.strip_prefix("SEED=").unwrap_or(arg).parse().ok()
}

/// Pas d'un scénario en test normal.
pub const SIM_STEPS: u32 = 300;
/// Pas au plus, quelle que soit la demande : un scénario finit toujours.
pub const SIM_MAX_STEPS: u32 = 10_000;
/// Tours au plus de la vidange finale.
pub const SIM_DRAIN_MAX: u32 = 5_000;

/// Reprise après un arrêt brutal. `Sweep` est le comportement du produit (`jobs::notices`) ; `ResendUnfinished` est un
/// défaut injecté exprès, pour montrer que la simulation attrape un double envoi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recovery {
    Sweep,
    ResendUnfinished,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Crashes {
    Never,
    Random,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    pub steps: u32,
    pub crashes: Crashes,
    pub recovery: Recovery,
}

impl Default for Config {
    fn default() -> Self {
        Self { steps: SIM_STEPS, crashes: Crashes::Random, recovery: Recovery::Sweep }
    }
}

/// Un invariant violé : la graine le rejoue exactement (`just sim SEED=…`). Aucune donnée personnelle : tout est simulé.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    pub seed: u64,
    pub step: u32,
    pub rule: &'static str,
    pub detail: String,
}

impl std::fmt::Display for Violation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "graine {}, pas {} : {} ({})", self.seed, self.step, self.rule, self.detail)
    }
}

/// Bilan d'un scénario sans violation. `trace` résume les choix faits : même graine, même trace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub steps: u32,
    pub crashes: u32,
    pub conversations: usize,
    pub emails: usize,
    pub sent: usize,
    pub unknown: usize,
    /// Réponses publiques acceptées, et tentées sur une version déjà dépassée (refusées).
    pub replies: usize,
    pub refused_replies: u32,
    /// Réponses annulées avant leur départ.
    pub cancelled_replies: usize,
    /// Alertes levées par le balayage des annonces (une par ligne passée en « résultat inconnu »).
    pub alerts: u32,
    /// Décisions écrites, toutes demandes confondues.
    pub decisions: u64,
    /// Temps simulé écoulé, en secondes.
    pub elapsed_secs: u64,
    pub trace: u64,
}

/// Graines de `regressions.txt` : une par ligne, `#` pour un commentaire.
pub fn regressions(text: &str) -> Result<Vec<u64>, String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| line.parse::<u64>().map_err(|_| format!("graine illisible : {line}")))
        .collect()
}

/// Ce qui donne son jeton à un agent simulé : seul le code de test sait en fabriquer un.
pub type Grant = fn(AgentId, Role) -> Result<Principal, Denied>;

/// Joue la graine `seed`.
pub fn run(seed: u64, config: Config, grant: Grant) -> Result<Report, Violation> {
    let mut world = World::new(seed, config, grant).map_err(|detail| violation(seed, 0, "mise en place", detail))?;
    let steps = config.steps.min(SIM_MAX_STEPS);
    for step in 1..=steps {
        world.step = step;
        world.act()?;
        world.check()?;
    }
    world.drain()
}

fn violation(seed: u64, step: u32, rule: &'static str, detail: impl ToString) -> Violation {
    Violation { seed, step, rule, detail: detail.to_string() }
}

/// Les futurs de `MemoryRepo` sont prêts dès leur premier appel : aucun exécuteur, aucun fil.
fn ready<T>(future: impl Future<Output = T>) -> Result<T, String> {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(value) => Ok(value),
        Poll::Pending => Err("futur en attente : le dépôt n'est pas en mémoire".into()),
    }
}

#[derive(Debug, Clone, Copy)]
struct Mail {
    key: EmailKey,
    to: Option<ConversationId>,
    seen: bool,
}

/// Travail en cours, en mémoire seulement : perdu à l'arrêt brutal.
#[derive(Debug, Clone)]
enum Ingest {
    Idle,
    Fetched(usize),
    Stored(usize),
}

#[derive(Debug, Clone)]
enum Send {
    Idle,
    Claimed(Claim),
    Tried(Claim, Result<(), SendFailure>),
}

struct World {
    seed: u64,
    step: u32,
    config: Config,
    repo: MemoryRepo,
    grant: Grant,
    now: Timestamp,
    rng: Mix,
    actors: Vec<(AgentId, Role)>,
    assignees: Vec<AgentId>,
    tags: Vec<TagId>,
    /// Chaque demande ouverte, telle qu'à sa naissance (INV-1), et le nombre de décisions écrites (INV-3).
    born: BTreeMap<ConversationId, (Conversation, u64)>,
    touched: BTreeSet<ConversationId>,
    stale: Option<(ConversationId, State)>,
    mailbox: Vec<Mail>,
    ingested: BTreeSet<EmailKey>,
    ingest: Ingest,
    send: Send,
    /// Ce que le serveur SMTP simulé a réellement reçu, par clé d'idempotence.
    delivered: BTreeMap<String, u32>,
    alerts: u32,
    /// La réponse acceptée sur chaque version de base (INV-4).
    answered: BTreeMap<(ConversationId, u64), MessageId>,
    refused_replies: u32,
    next: u64,
    crashes: u32,
    trace: u64,
}

/// Aléa à graine (splitmix64, celui de `testkit::SeededRng`), pour une suite de tirages reproductible.
struct Mix(u64);

impl Rng for Mix {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

fn agent(n: u64) -> Result<AgentId, String> {
    AgentId::parse(&format!("0190a8f0-0000-7000-8000-a{n:011x}")).map_err(|e| e.to_string())
}

impl World {
    fn new(seed: u64, config: Config, grant: Grant) -> Result<Self, String> {
        let start = Timestamp::from_unix_micros(SIM_START_MICROS).map_err(|e| e.to_string())?;
        let repo = MemoryRepo::new();
        // Trois agents agissent ; une assignation peut aussi viser un compte désactivé, un observateur ou un inconnu
        // (le sixième, jamais créé) : la base les refuse.
        let (active, disabled) = (AgentState::Active, AgentState::Disabled);
        let team = [
            (Role::Admin, active),
            (Role::Agent, active),
            (Role::Agent, active),
            (Role::Agent, disabled),
            (Role::Viewer, active),
        ];
        let (mut actors, mut assignees) = (Vec::new(), vec![agent(6)?]);
        for (n, (role, state)) in (1..).zip(team) {
            let id = agent(n)?;
            repo.add_agent(id, role, state).map_err(|e| e.to_string())?;
            assignees.push(id);
            if n <= 3 {
                actors.push((id, role));
            }
        }
        repo.set_present((1..=5).map(agent).collect::<Result<_, _>>()?);
        let mut tags = Vec::new();
        for (n, state) in (1..).zip([TagState::Active, TagState::Active, TagState::Archived]) {
            let id = TagId::parse(&format!("0190a8f0-0000-7000-8000-b{n:011x}")).map_err(|e| e.to_string())?;
            repo.add_tag(id, state).map_err(|e| e.to_string())?;
            tags.push(id);
        }
        Ok(Self {
            seed,
            step: 0,
            config,
            repo,
            grant,
            now: start,
            rng: Mix(seed),
            actors,
            assignees,
            tags,
            born: BTreeMap::new(),
            touched: BTreeSet::new(),
            stale: None,
            mailbox: Vec::new(),
            ingested: BTreeSet::new(),
            ingest: Ingest::Idle,
            send: Send::Idle,
            delivered: BTreeMap::new(),
            alerts: 0,
            answered: BTreeMap::new(),
            refused_replies: 0,
            next: 0,
            crashes: 0,
            trace: 0xcbf2_9ce4_8422_2325,
        })
    }

    fn fail(&self, rule: &'static str, detail: impl ToString) -> Violation {
        violation(self.seed, self.step, rule, detail)
    }

    /// Un appel au dépôt dont toute erreur est une violation.
    fn db<T>(&self, call: impl Future<Output = Result<T, RepoError>>) -> Result<T, Violation> {
        ready(call).map_err(|e| self.fail("dépôt", e))?.map_err(|e| self.fail("dépôt", e))
    }

    /// Un tirage dans `0..n` (n > 0), noté dans la trace.
    fn pick(&mut self, n: usize) -> usize {
        let n64 = u64::try_from(n.max(1)).unwrap_or(u64::MAX);
        let value = self.rng.next_u64() % n64;
        self.trace = (self.trace ^ value).wrapping_mul(0x0100_0000_01b3);
        usize::try_from(value).unwrap_or(0)
    }

    /// Un tirage dans `1..=n` (n > 0).
    fn one_to(&mut self, n: usize) -> u64 {
        u64::try_from(self.pick(n)).unwrap_or(0).saturating_add(1)
    }

    fn one<T: Copy>(&mut self, items: &[T]) -> Option<T> {
        let n = self.pick(items.len());
        items.get(n).copied()
    }

    fn advance(&mut self, seconds: u64) -> Result<(), Violation> {
        self.now = self.now.checked_add(Duration::from_secs(seconds)).map_err(|e| self.fail("horloge", e))?;
        Ok(())
    }

    fn act(&mut self) -> Result<(), Violation> {
        match self.pick(ACT_OUT_OF) {
            0..ACT_MAIL_END => self.mail_arrives(),
            ACT_MAIL_END..ACT_INGEST_END => self.ingest_step(),
            ACT_INGEST_END..ACT_GESTURE_END => self.agent_gesture(),
            ACT_GESTURE_END..ACT_REPLY_END => self.reply_step(),
            ACT_REPLY_END..ACT_TIMERS_END => self.timers(),
            ACT_TIMERS_END..ACT_SEND_END => self.send_step(),
            ACT_SEND_END..ACT_WAIT_END => {
                let seconds =
                    if self.pick(WAIT_LONG_ONE_IN) == 0 { WAIT_LONG_SECS } else { 60 * self.one_to(WAIT_MAX_MINUTES) };
                self.advance(seconds)
            }
            _ if self.config.crashes == Crashes::Random => {
                self.crash();
                Ok(())
            }
            _ => self.advance(60),
        }
    }

    /// Arrêt brutal puis reprise : le travail en cours en mémoire est perdu.
    fn crash(&mut self) {
        self.crashes = self.crashes.saturating_add(1);
        self.ingest = Ingest::Idle;
        self.stale = None;
        self.send = match (&self.send, self.config.recovery) {
            // Défaut injecté : le travailleur repart de sa mémoire au lieu du balayage, et renvoie.
            (Send::Tried(claim, _), Recovery::ResendUnfinished) => Send::Claimed(claim.clone()),
            _ => Send::Idle,
        };
    }

    fn mail_arrives(&mut self) -> Result<(), Violation> {
        // Le serveur redonne parfois un email déjà donné (même empreinte) : il ne doit être stocké qu'une fois.
        if !self.mailbox.is_empty() && self.pick(10) == 0 {
            let again = self.pick(self.mailbox.len());
            if let Some(mail) = self.mailbox.get(again).copied() {
                self.mailbox.push(Mail { seen: false, ..mail });
            }
            return Ok(());
        }
        self.next = self.next.saturating_add(1);
        let known: Vec<ConversationId> = self.born.keys().copied().collect();
        let to = if self.pick(10) < 3 { self.one(&known) } else { None };
        self.mailbox.push(Mail { key: EmailKey(self.next), to, seen: false });
        Ok(())
    }

    fn ingest_step(&mut self) -> Result<(), Violation> {
        match self.ingest.clone() {
            Ingest::Idle => {
                if let Some(index) = self.mailbox.iter().position(|m| !m.seen) {
                    self.ingest = Ingest::Fetched(index);
                }
            }
            Ingest::Fetched(index) => {
                let mail = *self.mailbox.get(index).ok_or_else(|| self.fail("réception", "email disparu"))?;
                self.next = self.next.saturating_add(1);
                let new_id = ConversationId::parse(&format!("0190a8f0-0000-7000-8000-c{:011x}", self.next))
                    .map_err(|e| self.fail("réception", e))?;
                let ingested = self.repo.ingest(mail.key, mail.to, new_id, None, self.now);
                match ingested.map_err(|e| self.fail("réception", e))? {
                    Ingested::Opened(id) => {
                        let State::Opened(born) = self.load(id)? else { return Err(self.fail("réception", id)) };
                        // La répartition a déjà pu la donner : une décision de la réception.
                        let decisions = born.version().get();
                        self.born.insert(id, (*born, decisions));
                        self.ingested.insert(mail.key);
                    }
                    Ingested::Added(id) => {
                        self.ingested.insert(mail.key);
                        self.received(id)?;
                    }
                    Ingested::Duplicate => {}
                }
                self.ingest = Ingest::Stored(index);
            }
            // `\Seen` seulement après le COMMIT : un arrêt avant ce point fait relire l'email, que l'empreinte écarte.
            Ingest::Stored(index) => {
                if let Some(mail) = self.mailbox.get_mut(index) {
                    mail.seen = true;
                }
                self.ingest = Ingest::Idle;
            }
        }
        Ok(())
    }

    fn command(&mut self, actor: AgentId, role: Role) -> Result<Option<Command>, Violation> {
        let principal = (self.grant)(actor, role).map_err(|e| self.fail("capacité", e))?;
        let Ok(cap) = can_assign(&principal) else { return Ok(None) };
        let now = self.now;
        let command = match self.pick(14) {
            0 | 12 | 13 => {
                let assignees = self.assignees.clone();
                self.one(&assignees).map(|agent| Command::Assign { cap, agent })
            }
            n @ (1 | 2) => {
                let tags = self.tags.clone();
                self.one(&tags).map(|tag| if n == 1 { Command::Tag { cap, tag } } else { Command::Untag { cap, tag } })
            }
            3 => self.one(&Priority::ALL).map(|priority| Command::SetPriority { cap, priority }),
            4 => {
                let code = self.one(&["fr", "ar", "en"]).unwrap_or("fr");
                Locale::parse(code).ok().map(|language| Command::SetLanguage { cap, language })
            }
            5 => {
                let until = now.checked_add(Duration::from_secs(3600 * self.one_to(SNOOZE_MAX_HOURS))).ok();
                until.map(|until| Command::Snooze { cap, until })
            }
            6 => Some(Command::Unsnooze { cap }),
            7 => Some(Command::Resolve { cap }),
            8 => Some(Command::Reopen { cap }),
            9 => Some(Command::MarkSpam { cap }),
            10 => can_reception(&principal).ok().map(|cap| Command::NotSpam { cap }),
            _ => can_note(&principal).ok().map(|cap| Command::AddNote { cap }),
        };
        Ok(command)
    }

    fn agent_gesture(&mut self) -> Result<(), Violation> {
        let known: Vec<ConversationId> = self.born.keys().copied().collect();
        let (Some(id), Some((actor, role))) = (self.one(&known), self.one(&self.actors.clone())) else { return Ok(()) };
        let Some(command) = self.command(actor, role)? else { return Ok(()) };
        let state = self.seen_by_agent(id)?;
        let Ok(decided) = decide(&state, command, self.now) else { return Ok(()) };
        let outbox_before = self.repo.outbox().len();
        let result = ready(self.repo.commit(Change { decided: &decided, now: self.now, outbox: &[], audit: None }))
            .map_err(|e| self.fail("dépôt", e))?;
        match result {
            Ok(committed) => {
                self.accepted(id, committed.version)?;
                let note = decided.events().iter().all(|e| matches!(e, Event::InternalNoteAdded { .. }));
                if note && self.repo.outbox().len() != outbox_before {
                    return Err(self.fail("INV-2", "une note interne a produit un effet externe"));
                }
                Ok(())
            }
            Err(RepoError::StaleVersion | RepoError::AssigneeUnavailable | RepoError::TagUnavailable) => Ok(()),
            Err(other) => Err(self.fail("dépôt", other)),
        }
    }

    /// La demande telle que l'agent la voit : parfois un état lu plus tôt (un onglet resté ouvert), que la version refuse.
    fn seen_by_agent(&mut self, id: ConversationId) -> Result<State, Violation> {
        let state = match self.stale.take() {
            Some((stale_id, state)) if stale_id == id && self.pick(3) == 0 => state,
            _ => self.load(id)?,
        };
        if self.pick(4) == 0 {
            self.stale = Some((id, state.clone()));
        }
        Ok(state)
    }

    /// Une réponse publique, parfois deux agents sur le même état ; ou l'annulation de la dernière.
    fn reply_step(&mut self) -> Result<(), Violation> {
        if self.pick(5) == 0 {
            if let Some((message, reply)) = self.repo.replies().last().copied() {
                // Trop tard ou déjà réservée : refusée, rien ne change. La vidange voit une réponse annulée mais partie.
                match self.repo.cancel_reply(reply.author, message, self.now) {
                    Ok(()) | Err(RepoError::NotCancellable) => {}
                    Err(other) => return Err(self.fail("dépôt", other)),
                }
            }
            return Ok(());
        }
        let known: Vec<ConversationId> = self.born.keys().copied().collect();
        let Some(id) = self.one(&known) else { return Ok(()) };
        let state = self.seen_by_agent(id)?;
        let State::Opened(seen) = &state else { return Err(self.fail("dépôt", id)) };
        let expected = seen.version();
        for _ in 0..self.one_to(2) {
            let Some((actor, role)) = self.one(&self.actors.clone()) else { return Ok(()) };
            let principal = (self.grant)(actor, role).map_err(|e| self.fail("capacité", e))?;
            let cap = can_reply(&principal).map_err(|e| self.fail("capacité", e))?;
            self.next = self.next.saturating_add(1);
            let message = MessageId::parse(&format!("0190a8f0-0000-7000-8000-d{:011x}", self.next))
                .map_err(|e| self.fail("réponse", e))?;
            let command = Command::SendPublicReply { cap, expected, message };
            let Ok(decided) = decide(&state, command, self.now) else { return Ok(()) };
            self.reply(&decided, message, expected)?;
        }
        Ok(())
    }

    /// INV-4 : au plus une réponse acceptée par version de base.
    fn reply(&mut self, decided: &Decided, message: MessageId, base: Version) -> Result<(), Violation> {
        let id = decided.conversation();
        match self.repo.queue_reply(decided, CancelWindow::default(), self.now) {
            Ok(committed) => {
                if let Some(first) = self.answered.insert((id, base.get()), message) {
                    return Err(self.fail("INV-4", format!("{first} et {message} sur la version {}", base.get())));
                }
                self.accepted(id, committed.version)
            }
            Err(RepoError::StaleVersion) => {
                self.refused_replies = self.refused_replies.saturating_add(1);
                Ok(())
            }
            Err(other) => Err(self.fail("dépôt", other)),
        }
    }

    /// L'issue d'une réponse s'écrit dans sa demande : une décision du système, ou rien si elle avait déjà la sienne.
    fn reply_ended(&mut self, key: &str) -> Result<(), Violation> {
        let outbox = self.repo.outbox();
        let Some(Subject::Reply(message)) = outbox.iter().find(|o| o.key == key).map(|o| o.subject) else {
            return Ok(());
        };
        let replies = self.repo.replies();
        let Some((_, reply)) = replies.iter().find(|(id, _)| *id == message) else {
            return Err(self.fail("INV-4", format!("{key} sans réponse")));
        };
        match reply.state {
            ReplyState::Queued | ReplyState::Cancelled => Ok(()),
            ReplyState::Sent | ReplyState::Failed => {
                let State::Opened(current) = self.load(reply.conversation)? else {
                    return Err(self.fail("dépôt", message));
                };
                self.accepted(reply.conversation, current.version())
            }
        }
    }

    fn load(&self, id: ConversationId) -> Result<State, Violation> {
        let loaded = self.db(self.repo.load(id))?.ok_or_else(|| self.fail("dépôt", "demande perdue"))?;
        Ok(State::Opened(Box::new(loaded)))
    }

    /// Un message entré dans la demande est une décision (il la rouvre), sauf en indésirable : rien ne change.
    fn received(&mut self, id: ConversationId) -> Result<(), Violation> {
        let State::Opened(current) = self.load(id)? else { return Err(self.fail("réception", id)) };
        if matches!(current.status(), ConversationStatus::Spam { .. }) {
            return Ok(());
        }
        if current.status() != ConversationStatus::Open {
            return Err(self.fail("réception", "un message du contact n'a pas rouvert la demande"));
        }
        self.accepted(id, current.version())
    }

    /// INV-3 : une décision écrite donne exactement la version suivante.
    fn accepted(&mut self, id: ConversationId, version: Version) -> Result<(), Violation> {
        let count = self.born.get_mut(&id).map(|(_, count)| {
            *count = count.saturating_add(1);
            *count
        });
        if count != Some(version.get()) {
            return Err(self.fail("INV-3", format!("version {} après {count:?} décisions", version.get())));
        }
        self.touched.insert(id);
        Ok(())
    }

    /// Les échéances : réveil des reportées, résolution de celles en attente, clôture des résolues (le domaine juge
    /// l'échéance).
    fn timers(&mut self) -> Result<(), Violation> {
        let now = self.now;
        for due in self.db(self.repo.due_snoozed(now, None, limits::WAKE_BATCH_MAX))? {
            self.system(due.id, Command::WakeSnoozed, false)?;
        }
        for due in self.db(self.repo.due_aged(Aging::Pending, now, None, limits::WAKE_BATCH_MAX))? {
            self.system(due.id, Command::AutoResolve { delays: AutoDelays::default() }, true)?;
        }
        for due in self.db(self.repo.due_aged(Aging::Resolved, now, None, limits::WAKE_BATCH_MAX))? {
            self.system(due.id, Command::AutoClose { delays: AutoDelays::default() }, true)?;
        }
        Ok(())
    }

    fn system(&mut self, id: ConversationId, command: Command, aged: bool) -> Result<(), Violation> {
        let now = self.now;
        let Ok(decided) = decide(&self.load(id)?, command, now) else { return Ok(()) };
        let change = Change { decided: &decided, now, outbox: &[], audit: None };
        let written = if aged {
            ready(self.repo.commit_aged(change)).map_err(|e| self.fail("dépôt", e))?
        } else {
            ready(self.repo.commit(change)).map_err(|e| self.fail("dépôt", e))?.map(Some)
        };
        match written {
            Ok(Some(committed)) => self.accepted(id, committed.version),
            Ok(None) | Err(RepoError::StaleVersion) => Ok(()),
            Err(other) => Err(self.fail("dépôt", other)),
        }
    }

    fn send_step(&mut self) -> Result<(), Violation> {
        let now = self.now;
        match self.send.clone() {
            Send::Idle => {
                // Chaque passage commence par ce qu'un arrêt a laissé, comme `jobs::notices` et `jobs::outbox`.
                let kind = if self.pick(2) == 0 { OutboxKind::NotifyAgent } else { OutboxKind::SendEmail };
                if kind == OutboxKind::NotifyAgent {
                    let swept = self.repo.sweep(now).map_err(|e| self.fail("envoi", e))?;
                    self.alerts = self.alerts.saturating_add(swept.lost);
                } else {
                    for lost in self.repo.lost_replies(now) {
                        self.repo.end_lost(&lost, now).map_err(|e| self.fail("envoi", e))?;
                        self.reply_ended(&lost)?;
                    }
                }
                if let Some(claim) = self.repo.claim(kind, now).map_err(|e| self.fail("envoi", e))? {
                    self.send = Send::Claimed(claim);
                }
            }
            Send::Claimed(claim) => {
                let attempt = match self.pick(SEND_OUT_OF) {
                    0..SEND_OK_END => Ok(()),
                    SEND_OK_END..SEND_TRANSIENT_END => Err(SendFailure::Transient { code: None }),
                    _ => Err(SendFailure::Permanent { code: None }),
                };
                if attempt.is_ok() {
                    let count = self.delivered.entry(claim.key.clone()).or_insert(0);
                    *count = count.saturating_add(1);
                }
                self.send = Send::Tried(claim, attempt);
            }
            Send::Tried(claim, attempt) => {
                if self.repo.finish(&claim, attempt, now).map_err(|e| self.fail("envoi", e))? {
                    self.reply_ended(&claim.key)?;
                }
                self.send = Send::Idle;
            }
        }
        Ok(())
    }

    /// Les invariants visibles après chaque pas.
    fn check(&mut self) -> Result<(), Violation> {
        for id in std::mem::take(&mut self.touched) {
            self.replay(id)?;
        }
        let outbox = self.repo.outbox();
        let known: BTreeSet<&MessageId> = self.answered.values().collect();
        let replied = |subject: &Subject| matches!(subject, Subject::Reply(message) if known.contains(message));
        if let Some(reply) = outbox.iter().find(|o| o.kind == OutboxKind::SendEmail && !replied(&o.subject)) {
            return Err(self.fail("INV-4", format!("réponse en file hors du chemin des réponses : {}", reply.key)));
        }
        if let Some((key, count)) = self.delivered.iter().find(|(_, count)| **count > 1) {
            return Err(self.fail("envoi en double", format!("{key} envoyé {count} fois")));
        }
        let emails = self.repo.emails();
        if emails.keys().copied().collect::<BTreeSet<_>>() != self.ingested {
            return Err(self.fail("INV-6", "empreintes stockées différentes des emails reçus"));
        }
        if emails.values().collect::<BTreeSet<_>>().len() < self.born.len() {
            return Err(self.fail("INV-6", "une demande sans email, ou un email qui en a ouvert deux"));
        }
        // Chaque email reçu a ouvert une demande ou ajouté un seul message à une demande : un email redonné vers une
        // demande existante n'ajoute rien.
        if self.repo.inbound_count().saturating_add(self.born.len()) != emails.len() {
            return Err(self.fail("INV-6", "messages entrants différents des emails reçus"));
        }
        if !self.repo.has_active_admin() {
            return Err(self.fail("INV-8", "plus aucun administrateur actif"));
        }
        Ok(())
    }

    /// INV-1 et INV-11 pour une demande : chaque changement de statut appartient à la table d'ARCHITECTURE §5, et la
    /// relecture des événements depuis sa naissance redonne l'état écrit ; chaque événement est sans donnée personnelle.
    fn replay(&self, id: ConversationId) -> Result<(), Violation> {
        let Some((born, decisions)) = self.born.get(&id) else { return Ok(()) };
        let mut state = State::Opened(Box::new(born.clone()));
        for (event, _) in self.repo.events_of(id) {
            if !codes_only(&event_record(&event).1) {
                return Err(self.fail("INV-11", format!("{} porte une valeur libre", event_record(&event).0)));
            }
            if let (Event::StatusChanged { to }, State::Opened(current)) = (&event, &state)
                && !legal(current.status(), *to, self.now)
            {
                return Err(self.fail("INV-1", format!("{:?} vers {to:?}", current.status())));
            }
            state = apply(&state, std::slice::from_ref(&event)).map_err(|e| self.fail("INV-1", e))?;
        }
        let (State::Opened(replayed), State::Opened(stored)) = (state, self.load(id)?) else {
            return Err(self.fail("INV-1", "demande non ouverte"));
        };
        let mut tags: Vec<TagId> = replayed.tags().collect();
        tags.sort();
        let expected = Conversation::restore(
            id,
            replayed.status(),
            replayed.assignee(),
            replayed.priority(),
            &tags,
            replayed.language().cloned(),
            stored.version(),
        )
        .map_err(|e| self.fail("INV-1", e))?;
        if expected != *stored {
            return Err(self.fail("INV-1", "la relecture des événements diffère de l'état écrit"));
        }
        if stored.version().get() != *decisions {
            return Err(self.fail("INV-3", format!("version {} pour {decisions} décisions", stored.version().get())));
        }
        Ok(())
    }

    /// Vidange sans panne : tout email est reçu, tout effet finit envoyé ou clos ; un « résultat inconnu » a son alerte.
    fn drain(mut self) -> Result<Report, Violation> {
        self.step = self.step.saturating_add(1);
        self.crash_free_drain()?;
        for id in self.born.keys().copied().collect::<Vec<_>>() {
            self.replay(id)?;
        }
        self.check()?;
        if let Some(lost) = self.mailbox.iter().find(|m| !m.seen || !self.ingested.contains(&m.key)) {
            return Err(self.fail("demande perdue", format!("email {:?} jamais reçu", lost.key)));
        }
        let outbox = self.repo.outbox();
        let (mut unknown, mut silent) = (0_usize, 0_usize);
        for item in &outbox {
            let delivered = self.delivered.get(&item.key).copied().unwrap_or(0);
            match item.delivery {
                Delivery::Sent if delivered == 1 => {}
                Delivery::Dead(DeadReason::Unknown) => {
                    unknown = unknown.saturating_add(1);
                    // Une réponse perdue revient devant l'équipe, en échec dans sa demande ; une annonce lève une alerte.
                    silent = silent.saturating_add(usize::from(item.kind == OutboxKind::NotifyAgent));
                }
                Delivery::Dead(_) | Delivery::Cancelled if delivered == 0 => {}
                other => {
                    return Err(self.fail("outbox", format!("{} fini en {other:?}, envoyé {delivered} fois", item.key)));
                }
            }
        }
        if silent > usize::try_from(self.alerts).unwrap_or(usize::MAX) {
            return Err(self.fail("outbox", "un résultat inconnu sans alerte"));
        }
        let replies = self.repo.replies();
        Ok(Report {
            steps: self.step.saturating_sub(1),
            crashes: self.crashes,
            conversations: self.born.len(),
            emails: self.ingested.len(),
            sent: self.delivered.len(),
            unknown,
            replies: self.answered.len(),
            refused_replies: self.refused_replies,
            cancelled_replies: replies.iter().filter(|(_, reply)| reply.state == ReplyState::Cancelled).count(),
            alerts: self.alerts,
            decisions: self.born.values().map(|(_, n)| *n).sum(),
            elapsed_secs: Timestamp::from_unix_micros(SIM_START_MICROS)
                .ok()
                .and_then(|start| self.now.duration_since(start))
                .map_or(0, |d| d.as_secs()),
            trace: self.trace,
        })
    }

    fn crash_free_drain(&mut self) -> Result<(), Violation> {
        for _ in 0..SIM_DRAIN_MAX {
            let mail_left = self.mailbox.iter().any(|m| !m.seen) || !matches!(self.ingest, Ingest::Idle);
            let send_left = !matches!(self.send, Send::Idle)
                || self
                    .repo
                    .outbox()
                    .iter()
                    .any(|o| matches!(o.delivery, Delivery::Queued { .. } | Delivery::Claimed { .. }));
            if !mail_left && !send_left {
                return Ok(());
            }
            if mail_left {
                self.ingest_step()?;
            }
            if send_left {
                self.send_step()?;
                if matches!(self.send, Send::Idle) {
                    // Rien de prêt : attendre la prochaine relance ou la fin d'un bail.
                    self.advance(limits::OUTBOX_LEASE_SECS)?;
                }
            }
        }
        Err(self.fail("vidange", "pas finie dans la borne"))
    }
}

/// Valeurs d'un événement tel que la base l'écrit : codes, identifiants, nombres, rien d'autre (INV-11).
fn codes_only(payload: &serde_json::Value) -> bool {
    let code =
        |s: &str| !s.is_empty() && s.len() <= CODE_MAX_CHARS && s.chars().all(|c| c.is_ascii_lowercase() || c == '_');
    let uuid = |s: &str| s.len() == UUID_CHARS && s.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    payload.as_object().is_some_and(|fields| {
        fields.iter().all(|(key, value)| {
            code(key)
                && (value.as_str().is_some_and(|s| code(s) || uuid(s))
                    || value.is_number()
                    || value.is_boolean()
                    || value.is_null())
        })
    })
}

/// Un changement de statut `from` → `to` est-il dans la table (`domain::conversation::transition`) ?
fn legal(from: ConversationStatus, to: ConversationStatus, now: Timestamp) -> bool {
    let before = |t: Timestamp| t.checked_sub(Duration::from_micros(1)).unwrap_or(t);
    let candidates: Vec<(Trigger, Timestamp)> = match to {
        ConversationStatus::Open => [
            Trigger::MessageReceived,
            Trigger::NotSpam,
            Trigger::Reopen,
            Trigger::Unsnooze,
            Trigger::Timer,
            Trigger::PublicReplyFailed,
        ]
        .into_iter()
        .map(|t| (t, now))
        .collect(),
        ConversationStatus::Pending { since } => vec![(Trigger::PublicReplySent, since)],
        ConversationStatus::Snoozed { until } => vec![(Trigger::Snooze { until }, before(until))],
        ConversationStatus::Resolved { at, by } => vec![(Trigger::Resolve { by }, at), (Trigger::AutoResolve, at)],
        ConversationStatus::Closed { at } => vec![(Trigger::AutoClose, at)],
        ConversationStatus::Spam { at, by } => vec![(Trigger::MarkSpam { by }, at)],
    };
    candidates.iter().any(|(trigger, at)| transition(&from, trigger, *at) == Ok(Outcome::Status(to)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain::conversation::Actor;
    use serde_json::json;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    /// Un monde joué `steps` pas, sans vidange.
    fn played(seed: u64, steps: u32) -> TestResult<World> {
        let mut world = World::new(seed, Config::default(), testkit::active_principal)?;
        for step in 1..=steps {
            world.step = step;
            world.act().map_err(|v| v.to_string())?;
            world.check().map_err(|v| v.to_string())?;
        }
        Ok(world)
    }

    /// Un monde joué puis vidé sans panne, prêt pour les contrôles finaux, dont l'outbox a une ligne qui vérifie `pred`.
    fn drained_with(pred: impl Fn(&World, &crate::memory::Outboxed) -> bool) -> TestResult<(World, String)> {
        for seed in 1..=200 {
            let mut world = played(seed, SIM_STEPS)?;
            world.crash_free_drain().map_err(|v| v.to_string())?;
            if let Some(item) = world.repo.outbox().iter().find(|o| pred(&world, o)) {
                let key = item.key.clone();
                return Ok((world, key));
            }
        }
        Err("aucune graine ne donne ce cas".into())
    }

    #[test]
    fn ac_p2_t1_sim_violation_names_seed() {
        let v = Violation { seed: 9, step: 4, rule: "INV-6", detail: "x".to_owned() };
        assert_eq!(v.to_string(), "graine 9, pas 4 : INV-6 (x)");
    }

    /// Une graine rejoue le même scénario d'une version à l'autre (`regressions.txt` n'aurait sinon aucun sens). Si le
    /// générateur change exprès, ces valeurs changent avec lui, dans la même PR.
    #[test]
    fn ac_p2_t1_sim_scenario_pinned() -> TestResult {
        let report = |seed| run(seed, Config::default(), testkit::active_principal).map_err(|v| v.to_string());
        let one = Report {
            steps: 300,
            crashes: 6,
            conversations: 26,
            emails: 38,
            sent: 38,
            unknown: 3,
            replies: 16,
            refused_replies: 8,
            cancelled_replies: 1,
            alerts: 2,
            decisions: 88,
            elapsed_secs: 701_700,
            trace: 16_192_658_095_155_221_768,
        };
        let forty_two = Report {
            steps: 300,
            crashes: 4,
            conversations: 31,
            emails: 45,
            sent: 37,
            unknown: 3,
            replies: 11,
            refused_replies: 5,
            cancelled_replies: 0,
            alerts: 1,
            decisions: 84,
            elapsed_secs: 1_263_360,
            trace: 1_372_159_897_732_591_154,
        };
        assert_eq!(report(1)?, one);
        assert_eq!(report(42)?, forty_two);
        Ok(())
    }

    /// Les échéances agissent : une demande reportée dont l'heure est passée est rouverte.
    #[test]
    fn ac_p2_t1_sim_timers_wake_snoozed() -> TestResult {
        for seed in 1..=200 {
            let mut world = played(seed, SIM_STEPS)?;
            world.now = world.now.checked_add(Duration::from_secs(3600 * u64::try_from(SNOOZE_MAX_HOURS)?))?;
            let due = |w: &World| -> TestResult<usize> {
                Ok(ready(w.repo.due_snoozed(w.now, None, limits::WAKE_BATCH_MAX))??.len())
            };
            if due(&world)? == 0 {
                continue;
            }
            world.timers().map_err(|v| v.to_string())?;
            assert_eq!(due(&world)?, 0, "graine {seed}");
            return Ok(());
        }
        Err("aucune graine ne laisse de demande reportée".into())
    }

    #[test]
    fn ac_p2_t1_sim_legal_follows_table() -> TestResult {
        let now = Timestamp::from_unix_micros(1_796_205_600_000_000)?;
        let by = Actor::Agent(agent(1)?);
        assert!(legal(ConversationStatus::Open, ConversationStatus::Resolved { at: now, by }, now));
        assert!(!legal(ConversationStatus::Open, ConversationStatus::Closed { at: now }, now));
        assert!(!legal(ConversationStatus::Closed { at: now }, ConversationStatus::Resolved { at: now, by }, now));
        Ok(())
    }

    #[test]
    fn ac_p2_t1_sim_codes_only() {
        let uuid = "0190a8f0-0000-7000-8000-0000000000aa";
        assert!(codes_only(&json!({ "status": "open", "agent_id": uuid, "n": 3, "b": true, "z": null })));
        assert!(codes_only(&json!({})));
        for free in [
            json!({ "status": "Texte libre" }),
            json!({ "status": "" }),
            json!({ "status": "a".repeat(33) }),
            json!({ "Status": "open" }),
            json!({ "": "open" }),
            json!({ "id": "zzzzzzzz-0000-7000-8000-0000000000aa" }),
            json!({ "id": format!("{uuid}0") }),
            json!({ "list": ["open"] }),
            json!(["open"]),
            json!("open"),
        ] {
            assert!(!codes_only(&free), "{free}");
        }
        assert!(codes_only(&json!({ "s": "a".repeat(32) })));
    }

    /// Les contrôles ont des dents : un état falsifié à la main est vu.
    #[test]
    fn ac_p2_t1_sim_replay_catches_tampering() -> TestResult {
        let mut world = played(3, SIM_STEPS)?;
        let id = world.born.iter().find(|(_, (_, n))| *n > 0).map(|(id, _)| *id).ok_or("aucune décision")?;
        world.replay(id).map_err(|v| v.to_string())?;
        if let Some((_, n)) = world.born.get_mut(&id) {
            *n += 1;
        }
        assert_eq!(world.replay(id).map_err(|v| v.rule), Err("INV-3"));
        Ok(())
    }

    #[test]
    fn ac_p2_t1_sim_check_catches_tampering() -> TestResult {
        let mut world = played(3, SIM_STEPS)?;
        let (_, (born, _)) = world.born.iter().next().ok_or("aucune demande")?;
        let ghost = ConversationId::parse("0190a8f0-0000-7000-8000-ffffffffffff")?;
        let copy = Conversation::restore(ghost, born.status(), None, born.priority(), &[], None, born.version())?;
        world.born.insert(ghost, (copy, 0));
        // Le message aussi : le compte des messages, vérifié ensuite, verrait la même falsification.
        let seen = world.check().map_err(|v| (v.rule, v.detail));
        assert_eq!(seen, Err(("INV-6", "une demande sans email, ou un email qui en a ouvert deux".to_owned())));
        Ok(())
    }

    /// INV-6 compte les messages : un email redonné qui ajouterait un second message à une demande est vu.
    #[test]
    fn ac_p2_t1_sim_check_catches_duplicate_message() -> TestResult {
        let mut world = played(3, SIM_STEPS)?;
        let id = *world.born.keys().next().ok_or("aucune demande")?;
        world.repo.add_inbound(id, world.now, crate::memory::Inbound::Contact)?;
        assert_eq!(world.check().map_err(|v| v.rule), Err("INV-6"));
        Ok(())
    }

    /// INV-4 a des dents : une seconde réponse acceptée sur une version déjà répondue est vue, et une ligne d'envoi qui
    /// n'est celle d'aucune réponse acceptée aussi.
    #[test]
    fn ac_p2_t1_sim_catches_second_reply_same_version() -> TestResult {
        let mut world = (1..=200)
            .map(|seed| played(seed, SIM_STEPS))
            .find(|w| w.as_ref().is_ok_and(|w| !w.born.is_empty()))
            .ok_or("aucune demande")??;
        let id = *world.born.keys().next().ok_or("aucune demande")?;
        let State::Opened(seen) = world.load(id).map_err(|v| v.to_string())? else { return Err("fermée".into()) };
        let message = MessageId::parse("0190a8f0-0000-7000-8000-eeeeeeeeeeee")?;
        let (actor, role) = *world.actors.first().ok_or("personne")?;
        let cap = can_reply(&testkit::active_principal(actor, role)?)?;
        let base = seen.version();
        let command = Command::SendPublicReply { cap, expected: base, message };
        let decided = decide(&State::Opened(seen), command, world.now)?;
        // Comme si une autre réponse avait déjà été acceptée sur cette version.
        world.answered.insert((id, base.get()), MessageId::parse("0190a8f0-0000-7000-8000-ffffffffffff")?);
        assert_eq!(world.reply(&decided, message, base).map_err(|v| v.rule), Err("INV-4"));
        world.answered.retain(|_, reply| *reply != message);
        assert_eq!(world.check().map_err(|v| v.rule), Err("INV-4"));
        Ok(())
    }

    #[test]
    fn ac_p2_t1_sim_seed_argument() {
        assert_eq!(parse_seed("42"), Some(42));
        assert_eq!(parse_seed("SEED=42"), Some(42));
        assert_eq!(parse_seed("SEED="), None);
        assert_eq!(parse_seed("seed=42"), None);
        assert_eq!(parse_seed("quarante-deux"), None);
    }

    #[test]
    fn ac_p2_t1_sim_drain_catches_lost_mail() -> TestResult {
        let mut world = played(3, SIM_STEPS)?;
        world.mailbox.push(Mail { key: EmailKey(u64::MAX), to: None, seen: true });
        assert_eq!(world.drain().map(|_| ()).map_err(|v| v.rule), Err("demande perdue"));
        Ok(())
    }

    #[test]
    fn ac_p2_t1_sim_drain_catches_unsent() -> TestResult {
        let (mut world, key) = drained_with(|_, o| o.delivery == Delivery::Sent)?;
        world.delivered.remove(&key);
        assert_eq!(world.drain().map(|_| ()).map_err(|v| v.rule), Err("outbox"));
        Ok(())
    }

    #[test]
    fn ac_p2_t1_sim_drain_catches_sent_dead() -> TestResult {
        let (mut world, key) =
            drained_with(|_, o| matches!(o.delivery, Delivery::Dead(DeadReason::Permanent | DeadReason::Exhausted)))?;
        world.delivered.insert(key, 1);
        assert_eq!(world.drain().map(|_| ()).map_err(|v| v.rule), Err("outbox"));
        Ok(())
    }

    #[test]
    fn ac_p2_t1_sim_drain_catches_silent_unknown() -> TestResult {
        let (mut world, _) = drained_with(|_, o| {
            o.kind == OutboxKind::NotifyAgent && o.delivery == Delivery::Dead(DeadReason::Unknown)
        })?;
        world.alerts = 0;
        assert_eq!(world.drain().map(|_| ()).map_err(|v| v.rule), Err("outbox"));
        Ok(())
    }
}
