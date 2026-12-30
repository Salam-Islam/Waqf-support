//! Le modèle suit le réel : chaque opération du vrai code est une suite de petites écritures, une transaction chacune.
//! Sans panne, le modèle les fait toutes et doit arriver au même état. Après un arrêt brutal, PostgreSQL doit être dans
//! l'état d'**un** des points de la suite : ni à moitié d'une écriture, ni plus loin que ce que le serveur de courrier a vu.

use std::time::Duration;

use domain::decide::{Command, Decided, State, decide};
use domain::ports::SendFailure;
use domain::reply::CancelWindow;
use domain::sla::AutoDelays;
use domain::{AgentId, ConversationId, Locale, MessageId, Timestamp, limits};
use sim::memory::{EmailKey, Ingested, MemoryRepo};
use sim::repo::Repo;
use store::conversation::{Aging, Change, OutboxKind, RepoError};

use crate::gate::Error;
use crate::snapshot::{self, Registered, Settled, Snapshot};

/// Un email déposé dans la boîte. `key` : son `Message-ID` ; `to` : la demande de son expéditeur qu'il cite.
#[derive(Debug, Clone)]
pub struct Letter {
    pub sha: Vec<u8>,
    pub key: EmailKey,
    pub to: Option<ConversationId>,
    pub language: Option<Locale>,
}

/// Une opération du vrai code. Les gestes portent la décision déjà prise : la même va aux deux dépôts.
#[derive(Debug, Clone)]
pub enum Op {
    Fetch,
    Process,
    Gesture(Decided),
    Queue(Decided, CancelWindow),
    Cancel { conversation: ConversationId, author: AgentId, message: MessageId },
    Resend { conversation: ConversationId, author: AgentId, message: MessageId },
    Timers,
    Notices,
    Replies,
}

/// Un second processus : son opération passe entière au n-ième point entre deux écritures de la première.
#[derive(Clone)]
struct Guest {
    op: Op,
    now: Timestamp,
    answers: Vec<Result<(), SendFailure>>,
    points: usize,
}

/// Une des deux opérations entrelacées : l'heure lue par son processus, et ce que le serveur de courrier lui a répondu.
pub struct Turn<'a> {
    pub op: &'a Op,
    pub now: Timestamp,
    pub answers: &'a [Result<(), SendFailure>],
}

/// Points d'arrêt au plus d'une opération : une boucle sans fin échouerait ici.
const POINTS_MAX: usize = 60;

#[derive(Default, Clone)]
pub struct Model {
    pub repo: MemoryRepo,
    pub letters: Vec<Letter>,
    fetched: usize,
    pub registry: Vec<Registered>,
    guest: Option<Guest>,
}

/// Ce qu'on sait de l'opération réelle : l'état de la base après, si le processus est mort, et ce que le faux serveur de
/// courrier a répondu, dans l'ordre.
pub struct Observed<'a> {
    pub real: &'a Snapshot,
    pub crashed: bool,
    pub answers: &'a [Result<(), SendFailure>],
}

impl Model {
    pub fn snapshot(&self) -> Snapshot {
        snapshot::model(&self.repo, &self.registry)
    }

    /// Emails déposés pas encore relevés, ou relevés sans issue.
    pub fn mail_left(&self) -> bool {
        self.fetched < self.letters.len() || self.registry.iter().any(|r| r.outcome.is_none())
    }

    /// Joue `op` sur le modèle, puis exige l'égalité avec la base.
    pub async fn follow(&mut self, op: &Op, now: Timestamp, seen: &Observed<'_>) -> Result<(), Error> {
        if self.stops(seen).await? {
            return unseen(seen.answers);
        }
        self.play(op, now, seen).await?;
        match self.snapshot().difference(seen.real) {
            None => Ok(()),
            Some(found) if seen.crashed => Err(format!("état impossible après un arrêt brutal : {found}").into()),
            Some(found) => Err(found.into()),
        }
    }

    /// Deux opérations entrelacées sur la base : l'état réel doit être celui d'un ordre en série, la seconde passant
    /// entière avant, après, ou entre deux écritures de la première (une transaction chacune). Le modèle prend cet état.
    pub async fn follow_both(&mut self, host: &Turn<'_>, guest: &Turn<'_>, real: &Snapshot) -> Result<(), Error> {
        let mut found = Vec::new();
        for points in 0..POINTS_MAX {
            let mut order = self.clone();
            let answers = guest.answers.to_vec();
            order.guest = Some(Guest { op: guest.op.clone(), now: guest.now, answers, points });
            let seen = Observed { real, crashed: false, answers: host.answers };
            let mut played = order.begin(host, &seen).await;
            let last = order.guest.is_some();
            if last && played.is_ok() {
                played = order.guest_plays(&seen).await;
            }
            match played.map(|()| order.snapshot().difference(real)) {
                Ok(None) => {
                    *self = order;
                    return Ok(());
                }
                Ok(Some(difference)) => found.push(difference),
                Err(error) => found.push(error.to_string()),
            }
            if last {
                return Err(format!("aucun ordre en série ne donne cet état : {}", found.join("\n")).into());
            }
        }
        Err(format!("plus de {POINTS_MAX} points d'arrêt").into())
    }

    async fn begin(&mut self, host: &Turn<'_>, seen: &Observed<'_>) -> Result<(), Error> {
        self.stops(seen).await?;
        self.play(host.op, host.now, seen).await
    }

    async fn guest_plays(&mut self, seen: &Observed<'_>) -> Result<(), Error> {
        let Some(guest) = self.guest.take() else { return Ok(()) };
        let seen = Observed { real: seen.real, crashed: false, answers: &guest.answers };
        Box::pin(self.play(&guest.op, guest.now, &seen)).await
    }

    /// Entre deux écritures : le second processus passe si c'est son tour ; `true` : l'arrêt brutal est ici.
    async fn stops(&mut self, seen: &Observed<'_>) -> Result<bool, Error> {
        match &mut self.guest {
            Some(guest) if guest.points > 0 => guest.points -= 1,
            Some(_) => self.guest_plays(seen).await?,
            None => {}
        }
        Ok(seen.crashed && self.snapshot().difference(seen.real).is_none())
    }

    async fn play(&mut self, op: &Op, now: Timestamp, seen: &Observed<'_>) -> Result<(), Error> {
        match op {
            Op::Fetch => self.fetch(),
            Op::Process => self.process(now, seen).await?,
            Op::Gesture(decided) => {
                accepted(self.repo.commit(Change { decided, now, outbox: &[], audit: None }).await)?;
            }
            Op::Queue(decided, cancel) => accepted(self.repo.queue_reply(decided, *cancel, now))?,
            Op::Cancel { author, message, .. } => accepted(self.repo.cancel_reply(*author, *message, now))?,
            Op::Resend { message, .. } => accepted(self.repo.resend_reply(*message, now))?,
            Op::Timers => self.timers(now, seen).await?,
            Op::Notices => self.send(OutboxKind::NotifyAgent, now, seen).await?,
            Op::Replies => self.send(OutboxKind::SendEmail, now, seen).await?,
        }
        Ok(())
    }

    fn fetch(&mut self) {
        for letter in self.letters.iter().skip(self.fetched).take(limits::INGEST_BATCH_MAX_MESSAGES) {
            self.fetched += 1;
            if self.registry.iter().all(|r| r.sha != letter.sha) {
                self.registry.push(Registered { sha: letter.sha.clone(), starts: 0, outcome: None });
            }
        }
    }

    fn entry(&mut self, index: usize) -> Result<&mut Registered, Error> {
        self.registry.get_mut(index).ok_or_else(|| "email inconnu".into())
    }

    /// Chaque email en attente : début compté, écriture, début oublié. Mort `PROCESS_MAX_STARTS` fois en chemin, il est
    /// mis en échec sans être relu.
    async fn process(&mut self, now: Timestamp, seen: &Observed<'_>) -> Result<(), Error> {
        let waiting: Vec<usize> =
            self.registry.iter().enumerate().filter(|(_, r)| r.outcome.is_none()).map(|(i, _)| i).collect();
        for index in waiting.into_iter().take(usize::from(limits::PROCESS_BATCH_MAX)) {
            let entry = self.entry(index)?;
            // Comme `ingest::count_start` : le compte s'arrête juste au-delà du plafond.
            entry.starts =
                entry.starts.saturating_add(1).min(i16::try_from(limits::PROCESS_MAX_STARTS)?.saturating_add(1));
            let (starts, sha) = (u32::try_from(entry.starts)?, entry.sha.clone());
            if self.stops(seen).await? {
                return Ok(());
            }
            if starts > limits::PROCESS_MAX_STARTS {
                self.entry(index)?.outcome = Some(Settled::Failed);
                if self.stops(seen).await? {
                    return Ok(());
                }
                continue;
            }
            // L'identifiant d'une demande neuve est tiré par la base : le modèle le reprend.
            let real = seen.real.registry.get(index).and_then(|r| r.outcome).ok_or("email resté sans issue")?;
            let id = match real {
                Settled::Ingested(id) => id,
                Settled::Duplicate | Settled::Failed => ConversationId::parse("0190a8f0-0000-7000-8000-ffffffffffff")?,
            };
            let letter = self.letters.iter().find(|l| l.sha == sha).ok_or("email jamais déposé")?;
            let settled = match self.repo.ingest(letter.key, letter.to, id, letter.language, now)? {
                Ingested::Opened(id) | Ingested::Added(id) => Settled::Ingested(id),
                Ingested::Duplicate => Settled::Duplicate,
            };
            self.entry(index)?.outcome = Some(settled);
            if self.stops(seen).await? {
                return Ok(());
            }
            self.entry(index)?.starts -= 1;
            if self.stops(seen).await? {
                return Ok(());
            }
        }
        Ok(())
    }

    /// Réveil, libération des demandes sans assigné capable, auto-résolution, auto-clôture : dans cet ordre.
    async fn timers(&mut self, now: Timestamp, seen: &Observed<'_>) -> Result<(), Error> {
        let page = limits::WAKE_BATCH_MAX;
        let delays = AutoDelays::default();
        let before = |delay: Duration| now.checked_sub(delay).unwrap_or(Timestamp::EPOCH);
        for due in self.repo.due_snoozed(now, None, page).await? {
            self.system(due.id, Command::WakeSnoozed, now).await?;
            if self.stops(seen).await? {
                return Ok(());
            }
        }
        for id in self.repo.orphaned() {
            self.system(id, Command::ReleaseAssignee, now).await?;
            if self.stops(seen).await? {
                return Ok(());
            }
        }
        for due in self.repo.due_aged(Aging::Pending, before(delays.resolve_after()), None, page).await? {
            self.system(due.id, Command::AutoResolve { delays }, now).await?;
            if self.stops(seen).await? {
                return Ok(());
            }
        }
        for due in self.repo.due_aged(Aging::Resolved, before(delays.close_after()), None, page).await? {
            self.system(due.id, Command::AutoClose { delays }, now).await?;
            if self.stops(seen).await? {
                return Ok(());
            }
        }
        Ok(())
    }

    async fn system(&self, id: ConversationId, command: Command, now: Timestamp) -> Result<(), Error> {
        let current = self.repo.load(id).await?.ok_or("demande inconnue")?;
        if let Ok(decided) = decide(&State::Opened(Box::new(current)), command, now) {
            self.repo.commit(Change { decided: &decided, now, outbox: &[], audit: None }).await?;
        }
        Ok(())
    }

    /// Un passage d'envoi : ce qui est perdu d'abord, puis une ligne à la fois (réservée, présentée, issue notée).
    async fn send(&mut self, kind: OutboxKind, now: Timestamp, seen: &Observed<'_>) -> Result<(), Error> {
        if kind == OutboxKind::NotifyAgent {
            self.repo.sweep(now)?;
        }
        for lost in self.repo.lost_replies(now).into_iter().filter(|_| kind == OutboxKind::SendEmail) {
            if self.stops(seen).await? {
                return unseen(seen.answers);
            }
            self.repo.end_lost(&lost, now)?;
        }
        let mut answers = seen.answers.iter();
        for _ in 0..limits::OUTBOX_BATCH_MAX {
            if self.stops(seen).await? {
                return unseen(answers.as_slice());
            }
            let Some(claim) = self.repo.claim(kind, now)? else { break };
            if self.stops(seen).await? {
                // Réservée : elle a pu être présentée, une fois, sans que son issue soit écrite.
                return unseen(answers.as_slice().get(1..).unwrap_or_default());
            }
            let answer = *answers.next().ok_or("ligne réservée mais jamais présentée au serveur de courrier")?;
            self.repo.finish(&claim, answer, now)?;
            // Boîte injoignable : le passage s'arrête (une seule boîte ici), les suivantes attendraient autant. Pour une
            // réponse, une issue inconnue (coupure) accuse aussi la boîte.
            let unreachable = match answer {
                Ok(()) | Err(SendFailure::Permanent { .. }) => false,
                Err(SendFailure::Transient { code }) => code == Some(421),
                Err(SendFailure::Unknown) => kind == OutboxKind::SendEmail,
                Err(SendFailure::Network | SendFailure::Tls | SendFailure::Auth { .. }) => true,
            };
            if matches!(answer, Err(SendFailure::Auth { .. })) {
                if self.stops(seen).await? {
                    return unseen(answers.as_slice());
                }
                for overdue in self.repo.claim_overdue(now)? {
                    if self.stops(seen).await? {
                        return unseen(answers.as_slice());
                    }
                    self.repo.give_up(&overdue, now)?;
                }
            }
            if unreachable {
                break;
            }
        }
        unseen(answers.as_slice())
    }
}

/// Le serveur de courrier n'a rien vu d'autre que ce que la base a réservé.
fn unseen(left: &[Result<(), SendFailure>]) -> Result<(), Error> {
    if left.is_empty() {
        Ok(())
    } else {
        Err("un email de plus que prévu a été présenté au serveur de courrier".into())
    }
}

/// Un refus du modèle laisse son état tel quel ; la comparaison dira si le réel a accepté.
fn accepted<T>(result: Result<T, RepoError>) -> Result<(), Error> {
    match result {
        Err(error) if error.is_outage() || matches!(error, RepoError::Corrupt | RepoError::Domain(_)) => {
            Err(error.into())
        }
        _ => Ok(()),
    }
}
