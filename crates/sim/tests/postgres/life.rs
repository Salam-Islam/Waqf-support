//! Une vie : le vrai code et le modèle avancent ensemble, un pas à la fois. `interleave` : deux processus à la fois.

mod access;
mod interleave;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use domain::authz::{can_assign, can_note, can_reception, can_reply};
use domain::conversation::Priority;
use domain::decide::{Command, Conversation, Decided, State, decide};
use domain::mailbox::{MailFolder, SecretName, UidValidity};
use domain::ports::{BlobError, BlobStore, Clock, OutboundMail, OutgoingMail, RawSha256, Rng, SendFailure};
use domain::reply::{CancelWindow, ReplyBody};
use domain::response_actions::MacroActions;
use domain::role::Role;
use domain::sla::{AutoClose, AutoDelays};
use domain::{AgentId, ConversationId, ConversationPrefix, Locale, MailboxId, MessageId, TagId, Timestamp, limits};
use jobs::ack::FloodAlert;
use jobs::processing::Settings;
use jobs::timers;
use mail::MemorySource;
use mail::reply::{ReplyKey, ReplyKeys};
use sim::memory::{AgentState, DeadReason, Delivery, EmailKey, ReplyState, TagState};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::ack::AutoAcks;
use store::conversation::{Change, PgRepo, RepoError};
use store::mailboxes::MailboxConfig;
use store::reply::{self, QueuedReply};
use store::send::MailboxSmtp;
use testkit::{SeededRng, active_principal};

use crate::follow::{Letter, Model, Observed, Op};
use crate::gate::{Error, Fate, Gate, Kill};
use crate::snapshot;

pub use access::Step;
pub use interleave::{Meetings, Odd, Pair};

const START_MICROS: i64 = 1_796_205_600_000_000;
const ORIGIN: &str = "https://support.example.org";
const REPLY_DOMAIN: &str = "reply.example.org";
const MAILBOX: &str = "0190a8f0-0000-7000-8000-0000000000b1";
/// Tours au plus de la vidange finale.
const DRAIN_MAX: u32 = 400;
/// Au-delà, un email neuf est presque toujours une réponse dans une demande déjà ouverte.
const CONVERSATIONS_WANTED: usize = 5;
/// Ordres SQL au plus d'une opération tuée partout (une boucle sans fin échouerait ici).
const SCENE_MAX_STATEMENTS: u32 = 120;
/// Attente au plus (en millisecondes) que PostgreSQL ait fermé les sessions d'un processus mort.
const FUNERAL_MAX_MS: u32 = 10_000;

/// Nom de session du processus principal.
const HOST: &str = "sim";

/// Un défaut injecté exprès dans ce que le vrai code voit ou fait, pour montrer que la comparaison l'attrape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    None,
    /// Après un arrêt, les lignes réservées sont remises en file au lieu d'attendre la fin du bail : l'email déjà parti
    /// repart.
    RequeueAfterCrash,
    /// Un message reçu change la demande sans faire avancer sa version.
    SilentWrite,
    /// L'annulation lit « pas encore réservée », puis écrit sans le revérifier : fautive seulement si l'envoi passe entre
    /// les deux.
    BlindCancel,
    /// Un propriétaire qui part compte les autres, puis écrit sans verrou.
    BlindLeave,
}

/// Une opération à tuer à chacun de ses ordres SQL. `Lost` : le passage qui classe une réponse au bail échu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scene {
    Fetch,
    Process,
    Assign,
    Timers,
    Notices,
    Queue,
    Cancel,
    Replies,
    Lost,
    Resend,
}

/// Bilan d'une vie. `trace` résume les choix, les ordres SQL et les arrêts : même graine, même trace.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outcome {
    pub crashes: u32,
    pub conversations: usize,
    pub emails: usize,
    pub duplicates: usize,
    pub failed_emails: usize,
    pub replies: usize,
    pub sent_replies: usize,
    pub failed_replies: usize,
    /// Réponses dont une tentative a fini au résultat inconnu.
    pub lost_replies: usize,
    pub notices_sent: usize,
    /// Gestes et réponses refusés, faits sur un état dépassé.
    pub stale: u32,
    pub statements: u64,
    pub trace: u64,
}

/// Le stockage des bruts : il survit au processus, comme un disque.
#[derive(Clone, Default)]
struct Disk(Arc<Mutex<BTreeMap<[u8; 32], Vec<u8>>>>);

impl BlobStore for Disk {
    fn put(&self, raw: &[u8]) -> Result<RawSha256, BlobError> {
        let sha = store::blobs::sha256(raw);
        self.0.lock().map_err(|_| BlobError::Unavailable)?.insert(*sha.as_bytes(), raw.to_vec());
        Ok(sha)
    }
    fn get(&self, key: RawSha256) -> Result<Option<Vec<u8>>, BlobError> {
        Ok(self.0.lock().map_err(|_| BlobError::Unavailable)?.get(key.as_bytes()).cloned())
    }
    fn delete(&self, key: RawSha256) -> Result<(), BlobError> {
        self.0.lock().map_err(|_| BlobError::Unavailable)?.remove(key.as_bytes());
        Ok(())
    }
}

/// Le serveur de courrier : tire sa réponse, et garde ce qui est vraiment parti, par `Message-ID`.
struct Post {
    rng: SeededRng,
    /// Réponses données par l'opération en cours, avec le processus qui a présenté l'email.
    answers: Vec<(Who, Result<(), SendFailure>)>,
    /// Tout est accepté : pour les scènes où seul l'ordre des processus compte.
    accepts_all: bool,
    /// `Message-ID` et destinataire de chaque email présenté par l'opération en cours, parti ou non.
    handed: Vec<(String, String)>,
    delivered: BTreeMap<String, u32>,
}

/// Le processus principal, ou le second des opérations entrelacées.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Who {
    Host,
    Guest,
}

#[derive(Clone)]
struct Sender(Arc<Mutex<Post>>, Who);

impl OutboundMail for Sender {
    async fn send(&self, mail: &OutgoingMail) -> Result<(), SendFailure> {
        let mut post = self.0.lock().map_err(|_| SendFailure::Network)?;
        let drawn = post.rng.next_u64();
        let (answer, left) = match drawn % 20 {
            _ if post.accepts_all => (Ok(()), true),
            0..=12 => (Ok(()), true),
            13 => (Err(SendFailure::Transient { code: Some(451) }), false),
            14 => (Err(SendFailure::Transient { code: Some(421) }), false),
            15 => (Err(SendFailure::Permanent { code: Some(550) }), false),
            16 => (Err(SendFailure::Network), false),
            17 => (Err(SendFailure::Tls), false),
            18 => (Err(SendFailure::Auth { code: Some(535) }), false),
            _ => (Err(SendFailure::Unknown), drawn & 0x100 == 0),
        };
        post.answers.push((self.1, answer));
        let raw = String::from_utf8_lossy(&mail.raw).into_owned();
        let id = raw.lines().find_map(|l| l.strip_prefix("Message-ID: ")).unwrap_or("absent").trim().to_owned();
        post.handed.push((id.clone(), mail.to.as_str().to_owned()));
        if left {
            *post.delivered.entry(id).or_default() += 1;
        }
        answer
    }
}

struct Now(Timestamp);

impl Clock for Now {
    fn now(&self) -> Timestamp {
        self.0
    }
}

/// Ce qui meurt : les connexions, par leur relais.
struct Process {
    gate: Gate,
    pool: PgPool,
}

impl Process {
    async fn start(admin: &PgPool, name: &str) -> Result<Self, Error> {
        let server = (*admin.connect_options()).clone();
        let gate = Gate::open(&server).await?;
        let options = gate.through(&server).application_name(name);
        // Une seule connexion : l'ordre des requêtes ne dépend que du code.
        // Le modèle ne connaît pas le résumé de rattrapage : ici, un avis de demande est abandonné après 24 heures.
        sqlx::query("UPDATE service_settings SET notice_keep_hours = 24").execute(admin).await?;
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .after_connect(|conn, _| {
                Box::pin(async move {
                    sqlx::query("SET ROLE app_rw").execute(conn).await?;
                    Ok(())
                })
            })
            .connect_lazy_with(options);
        Ok(Self { gate, pool })
    }
}

pub struct Life {
    fault: Fault,
    admin: PgPool,
    process: Process,
    source: MemorySource,
    disk: Disk,
    post: Arc<Mutex<Post>>,
    keys: ReplyKeys,
    mailboxes: Vec<MailboxConfig>,
    prefix: ConversationPrefix,
    rng: SeededRng,
    now: Timestamp,
    model: Model,
    /// Expéditeur (`c<n>@example.net`) de chaque demande, et `Message-ID` de son premier email.
    contacts: BTreeMap<ConversationId, (u64, String)>,
    /// Pour chaque email déposé, dans l'ordre : son expéditeur et son `Message-ID`.
    senders: Vec<(u64, String)>,
    raws: Vec<Vec<u8>>,
    /// Une réponse acceptée par version de base (INV-4, AC-COLLAB-2).
    bases: BTreeMap<(ConversationId, u64), MessageId>,
    stale: Option<(ConversationId, Conversation)>,
    team: BTreeMap<AgentId, (Role, AgentState)>,
    tags: Vec<TagId>,
    next: u64,
    claim_statement: u32,
    known: snapshot::Known,
    outcome: Outcome,
}

fn agent(n: u64) -> Result<AgentId, Error> {
    Ok(AgentId::parse(&format!("0190a8f0-0000-7000-8000-a{n:011x}"))?)
}

fn message_id(raw: &str) -> String {
    format!("{raw}@example.net")
}

impl Life {
    pub async fn start(seed: u64, admin: PgPool, fault: Fault) -> Result<Self, Error> {
        // L'heure que la base donne aux lignes d'outbox est l'heure simulée, comme les deux horloges d'un vrai serveur.
        // Seul le client meurt, jamais PostgreSQL : attendre le disque à chaque COMMIT n'apprendrait rien.
        sqlx::raw_sql(
            "DO $$ BEGIN EXECUTE format('ALTER DATABASE %I SET synchronous_commit = off', current_database()); END $$;
             SET synchronous_commit = off;
             CREATE TABLE sim_clock (at timestamptz NOT NULL);
             INSERT INTO sim_clock VALUES ('epoch');
             GRANT SELECT ON sim_clock TO app_rw;
             CREATE FUNCTION sim_now() RETURNS timestamptz LANGUAGE sql STABLE AS 'SELECT at FROM public.sim_clock';
             ALTER TABLE outbox ALTER COLUMN created_at SET DEFAULT public.sim_now(),
                                ALTER COLUMN not_before SET DEFAULT public.sim_now(),
                                ALTER COLUMN next_attempt_at SET DEFAULT public.sim_now();
             INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
               VALUES ('0190a8f0-0000-7000-8000-0000000000b1', 'support@example.org', 'reply.example.org',
                       'imap.example.org', 993, 'smtp.example.org', 587, 'mailbox-support')",
        )
        .execute(&admin)
        .await?;
        let model = Model::default();
        // Un seul présent : PostgreSQL tire l'identifiant d'une demande, donc le choix entre plusieurs changerait d'une
        // exécution à l'autre pour une même graine. `sim::world` et `testkit` éprouvent le tirage.
        let present = agent(2)?;
        model.repo.set_present(vec![present]);
        let (active, disabled) = (AgentState::Active, AgentState::Disabled);
        let roles = [
            (Role::Admin, active),
            (Role::Agent, active),
            (Role::Agent, active),
            (Role::Agent, disabled),
            (Role::Viewer, active),
        ];
        let mut team = BTreeMap::new();
        for (n, (role, state)) in (1..).zip(roles) {
            sqlx::query(
                "INSERT INTO agents (id, email, display_name, role, available)
                         VALUES ($1::uuid, $2, 'Agent', 'agent', $3)",
            )
            .bind(agent(n)?.to_string())
            .bind(format!("a{n}@example.org"))
            .bind(agent(n)? == present)
            .execute(&admin)
            .await?;
            team.insert(agent(n)?, (role, state));
        }
        let mut tags = Vec::new();
        for (n, state) in (1..).zip([TagState::Active, TagState::Active, TagState::Archived]) {
            let id = TagId::parse(&format!("0190a8f0-0000-7000-8000-b{n:011x}"))?;
            sqlx::query(
                "INSERT INTO tags (id, slug, label, color, archived_at)
                 VALUES ($1::uuid, $2, '{\"fr\":\"x\",\"ar\":\"x\",\"en\":\"x\"}', '#2e7d32', CASE WHEN $3 THEN now() END)",
            )
            .bind(id.as_uuid().to_string())
            .bind(format!("tag-{n}"))
            .bind(state == TagState::Archived)
            .execute(&admin)
            .await?;
            model.repo.add_tag(id, state)?;
            tags.push(id);
        }
        let mailbox = MailboxConfig {
            id: MailboxId::parse(MAILBOX)?,
            secret_ref: SecretName::parse("mailbox-support")?,
            send_secret: None,
            junk_folder: None,
            sent_folder: None,
            imap_host: "imap.example.org".into(),
            imap_port: 993,
            login: "support@example.org".into(),
            authserv_id: None,
            reply_domain: REPLY_DOMAIN.into(),
            plus_addressing: false,
        };
        let post = Post {
            rng: SeededRng::new(!seed),
            answers: Vec::new(),
            accepts_all: false,
            handed: Vec::new(),
            delivered: BTreeMap::new(),
        };
        let mut life = Self {
            fault,
            process: Process::start(&admin, HOST).await?,
            admin,
            source: MemorySource::new(UidValidity::new(7).ok_or("UIDVALIDITY nulle")?),
            disk: Disk::default(),
            post: Arc::new(Mutex::new(post)),
            keys: ReplyKeys::new(ReplyKey::from_hex("33".repeat(32).as_bytes(), "reply-key")?, None),
            mailboxes: vec![mailbox],
            prefix: ConversationPrefix::parse("WS")?,
            rng: SeededRng::new(seed),
            now: Timestamp::from_unix_micros(START_MICROS)?,
            model,
            contacts: BTreeMap::new(),
            senders: Vec::new(),
            raws: Vec::new(),
            bases: BTreeMap::new(),
            stale: None,
            team: BTreeMap::new(),
            tags,
            next: 0,
            claim_statement: 1,
            known: snapshot::Known::new(),
            outcome: Outcome::default(),
        };
        for (id, (role, state)) in team {
            life.seat(id, role, state).await?;
        }
        life.advance(0).await?;
        Ok(life)
    }

    pub async fn play(mut self, steps: u32) -> Result<Outcome, Error> {
        for step in 1..=steps {
            self.act(true).await.map_err(|e| format!("pas {step} : {e}"))?;
        }
        self.drain().await.map_err(|e| format!("vidange : {e}"))?;
        Ok(self.outcome)
    }

    /// Une même opération, tuée tour à tour à **chacun** de ses ordres SQL, perdu, jusqu'à ce qu'elle finisse vivante. Après chaque mort, un processus neuf reprend et tout doit finir.
    pub async fn kill_everywhere(mut self, scenes: &[Scene]) -> Result<Vec<(Scene, u32)>, Error> {
        let mut lengths = Vec::new();
        self.next += 1;
        self.letter(self.next, None, None)?;
        self.settle().await?;
        for scene in scenes {
            let (mut length, mut finished) = (0, false);
            // `Unanswered` au n-ième ordre laisse la base comme `Lost` au suivant : un seul des deux suffit ici.
            for statement in 1..=SCENE_MAX_STATEMENTS {
                let at = |e: Error| format!("{scene:?}, ordre {statement} : {e}");
                let op = self.set(*scene).await.map_err(at)?;
                let kill = Kill { statement, fate: Fate::Lost };
                let died = self.run_killed(&op, Some(kill)).await.map_err(at)?;
                self.settle().await.map_err(at)?;
                if !died {
                    finished = true;
                    break;
                }
                length = statement;
            }
            if !finished {
                return Err(format!("{scene:?} : pas finie en {SCENE_MAX_STATEMENTS} ordres").into());
            }
            lengths.push((*scene, length));
        }
        self.drain().await?;
        Ok(lengths)
    }

    /// Prépare la scène et rend l'opération à tuer. L'agent 1 agit ; l'agent 2 reçoit les annonces.
    async fn set(&mut self, scene: Scene) -> Result<Op, Error> {
        let id = *self.contacts.keys().next().ok_or("aucune demande")?;
        let (me, principal) = (agent(1)?, active_principal(agent(1)?, Role::Agent)?);
        let cap = || can_assign(&principal);
        self.account(agent(2)?, Role::Agent, AgentState::Active).await?;
        match scene {
            Scene::Fetch | Scene::Process => {
                // Une réponse du client dans sa demande, puis un inconnu.
                let (from, first) = self.contacts.get(&id).cloned().ok_or("contact inconnu")?;
                self.next += 2;
                self.letter(from, Some(id), Some(first))?;
                self.letter(self.next, None, None)?;
                if scene == Scene::Fetch {
                    return Ok(Op::Fetch);
                }
                self.run_killed(&Op::Fetch, None).await?;
                Ok(Op::Process)
            }
            Scene::Assign => {
                self.clear(id).await?;
                self.decided(id, Command::Assign { cap: cap()?, agent: agent(2)? }).map(Op::Gesture)
            }
            Scene::Notices => {
                self.clear(id).await?;
                let assign = self.decided(id, Command::Assign { cap: cap()?, agent: agent(2)? })?;
                self.run_killed(&Op::Gesture(assign), None).await?;
                Ok(Op::Notices)
            }
            Scene::Timers => {
                self.clear(id).await?;
                self.reopen(id).await?;
                let assign = self.decided(id, Command::Assign { cap: cap()?, agent: agent(2)? })?;
                self.run_killed(&Op::Gesture(assign), None).await?;
                let until = self.now.checked_add(Duration::from_secs(60))?;
                let snooze = self.decided(id, Command::Snooze { cap: cap()?, until })?;
                self.run_killed(&Op::Gesture(snooze), None).await?;
                self.account(agent(2)?, Role::Viewer, AgentState::Active).await?;
                self.advance(60).await?;
                Ok(Op::Timers)
            }
            Scene::Queue | Scene::Cancel | Scene::Replies | Scene::Lost | Scene::Resend => {
                self.reopen(id).await?;
                let message = reply::new_message_id(&self.admin).await?;
                let expected = self.current(id)?.version();
                let cap = can_reply(&principal)?;
                let decided = self.decided(id, Command::SendPublicReply { cap, expected, message })?;
                let queue = Op::Queue(decided, CancelWindow::default());
                if scene == Scene::Queue {
                    return Ok(queue);
                }
                self.run_killed(&queue, None).await?;
                if scene == Scene::Cancel {
                    return Ok(Op::Cancel { conversation: id, author: me, message });
                }
                self.advance(CancelWindow::default().secs()).await?;
                if scene == Scene::Replies {
                    return Ok(Op::Replies);
                }
                self.die_holding_a_reply().await?;
                self.advance(limits::OUTBOX_LEASE_SECS).await?;
                if scene == Scene::Lost {
                    return Ok(Op::Replies);
                }
                self.run_killed(&Op::Replies, None).await?;
                Ok(Op::Resend { conversation: id, author: me, message })
            }
        }
    }

    /// Mort juste après une réservation, avant l'envoi : l'issue restera inconnue. L'ordre qui réserve est cherché une
    /// fois, puis retenu (un processus neuf fait toujours les mêmes ordres).
    async fn die_holding_a_reply(&mut self) -> Result<(), Error> {
        for statement in self.claim_statement..=SCENE_MAX_STATEMENTS {
            self.restart().await?;
            self.run_killed(&Op::Replies, Some(Kill { statement, fate: Fate::Unanswered })).await?;
            if matches!(self.model.repo.outbox().last().map(|o| o.delivery), Some(Delivery::Claimed { .. })) {
                self.claim_statement = statement;
                return Ok(());
            }
        }
        Err("aucun ordre ne réserve la réponse".into())
    }

    /// Une décision prise sur l'état du moment.
    fn decided(&self, id: ConversationId, command: Command) -> Result<Decided, Error> {
        Ok(decide(&State::Opened(Box::new(self.current(id)?)), command, self.now)?)
    }

    fn current(&self, id: ConversationId) -> Result<Conversation, Error> {
        let found = self.model.repo.conversations().into_iter().find(|(other, ..)| *other == id);
        Ok(found.ok_or("demande absente")?.1)
    }

    /// Retire l'assigné, s'il y en a un, et rouvre.
    async fn clear(&mut self, id: ConversationId) -> Result<(), Error> {
        let cap = can_assign(&active_principal(agent(1)?, Role::Agent)?)?;
        if let Ok(unassign) = self.decided(id, Command::Unassign { cap }) {
            self.run_killed(&Op::Gesture(unassign), None).await?;
        }
        Ok(())
    }

    async fn reopen(&mut self, id: ConversationId) -> Result<(), Error> {
        let principal = active_principal(agent(1)?, Role::Agent)?;
        for command in
            [Command::Reopen { cap: can_assign(&principal)? }, Command::Unsnooze { cap: can_assign(&principal)? }]
        {
            if let Ok(decided) = self.decided(id, command) {
                self.run_killed(&Op::Gesture(decided), None).await?;
            }
        }
        Ok(())
    }

    /// Le processus neuf reprend le travail laissé : relève, traitement, échéances, envois, bail échu compris.
    async fn settle(&mut self) -> Result<(), Error> {
        if self.model.mail_left() {
            self.run_killed(&Op::Fetch, None).await?;
            self.run_killed(&Op::Process, None).await?;
        }
        if self.waiting() > 0 {
            self.run_killed(&Op::Notices, None).await?;
            self.run_killed(&Op::Replies, None).await?;
        }
        self.run_killed(&Op::Timers, None).await?;
        self.advance(limits::OUTBOX_LEASE_SECS).await
    }

    /// Lignes d'outbox sans issue.
    fn waiting(&self) -> usize {
        let waits = |d: Delivery| matches!(d, Delivery::Queued { .. } | Delivery::Claimed { .. });
        self.model.repo.outbox().iter().filter(|o| waits(o.delivery)).count()
    }

    fn note(&mut self, value: u64) {
        self.outcome.trace = (self.outcome.trace ^ value).wrapping_mul(0x0100_0000_01b3).rotate_left(7);
    }

    /// Un tirage dans `0..n`.
    fn pick(&mut self, n: usize) -> usize {
        let value = self.rng.next_u64() % u64::try_from(n.max(1)).unwrap_or(1);
        self.note(value);
        usize::try_from(value).unwrap_or(0)
    }

    fn one<T: Clone>(&mut self, items: &[T]) -> Option<T> {
        let index = self.pick(items.len());
        items.get(index).cloned()
    }

    async fn advance(&mut self, secs: u64) -> Result<(), Error> {
        self.now = self.now.checked_add(Duration::from_secs(secs))?;
        sqlx::query("UPDATE sim_clock SET at = 'epoch'::timestamptz + $1 * interval '1 microsecond'")
            .bind(self.now.as_unix_micros())
            .execute(&self.admin)
            .await?;
        Ok(())
    }

    async fn act(&mut self, crashes: bool) -> Result<(), Error> {
        match self.pick(100) {
            0..=15 => self.letter_arrives()?,
            16..=24 => self.run(Op::Fetch, crashes).await?,
            25..=36 => self.run(Op::Process, crashes).await?,
            37..=54 => self.gesture(crashes).await?,
            55..=64 => self.write_reply(crashes).await?,
            65..=68 => self.second_thoughts(crashes).await?,
            69..=70 => self.team_changes().await?,
            71..=75 => self.run(Op::Timers, crashes).await?,
            76..=81 => self.run(Op::Notices, crashes).await?,
            82..=89 => self.run(Op::Replies, crashes).await?,
            _ => {
                let secs = match self.pick(12) {
                    0 => 8 * 24 * 3600,
                    1 => 31 * 24 * 3600,
                    2..=5 => 60 * (1 + u64::try_from(self.pick(360))?),
                    _ => 1 + u64::try_from(self.pick(400))?,
                };
                self.advance(secs).await?;
            }
        }
        Ok(())
    }

    /// Un email : du contact d'une demande (en réponse à elle), d'un inconnu qui cite la demande d'un autre, neuf, ou
    /// redonné par le serveur (même brut, ou même `Message-ID` par un autre chemin).
    fn letter_arrives(&mut self) -> Result<(), Error> {
        let kind = self.pick(10);
        if kind == 0
            && let index = self.pick(self.raws.len())
            && let Some(raw) = self.raws.get(index).cloned()
            && let Some(sender) = self.senders.get(index).cloned()
            && let Some(letter) = self.model.letters.get(index).cloned()
        {
            let copy = if self.pick(2) == 0 { raw } else { [b"X-Relay: b\r\n".as_slice(), &raw].concat() };
            return self.deliver(copy, sender, letter);
        }
        self.next += 1;
        let known: Vec<ConversationId> = self.contacts.keys().copied().collect();
        // Peu de demandes, beaucoup d'emails dans chacune : c'est là que les règles se croisent.
        let answers = if known.len() < CONVERSATIONS_WANTED { 1..=4 } else { 1..=8 };
        let (from, to, reference) = match (kind, self.one(&known)) {
            (kind, Some(to)) if answers.contains(&kind) => {
                let (from, first) = self.contacts.get(&to).cloned().ok_or("contact inconnu")?;
                // Le client répond à notre réponse s'il y en a une, sinon à son propre email.
                let ours = self.model.repo.replies().into_iter().find(|(_, r)| r.conversation == to);
                (from, Some(to), Some(ours.map_or(first, |(reply, _)| format!("{reply}@{REPLY_DOMAIN}"))))
            }
            (9, Some(other)) => (self.next, None, self.contacts.get(&other).map(|(_, first)| first.clone())),
            _ => (self.next, None, None),
        };
        let french = self.pick(2) == 0;
        let body = if french {
            "Bonjour, les horaires de notre mosquée ne sont plus à jour depuis hier, pouvez-vous nous aider ? Merci beaucoup."
        } else {
            "12:45"
        };
        self.letter_with(from, to, reference, french, body)
    }

    fn letter(&mut self, from: u64, to: Option<ConversationId>, reference: Option<String>) -> Result<(), Error> {
        self.next += 1;
        self.letter_with(from, to, reference, false, "12:45")
    }

    fn letter_with(
        &mut self,
        from: u64,
        to: Option<ConversationId>,
        reference: Option<String>,
        french: bool,
        body: &str,
    ) -> Result<(), Error> {
        let id = message_id(&format!("m{}", self.next));
        let cited = reference.map(|r| format!("In-Reply-To: <{r}>\r\n")).unwrap_or_default();
        let raw = format!(
            "From: c{from}@example.net\r\nTo: support@example.org\r\nSubject: Horaires\r\nMessage-ID: <{id}>\r\n\
             {cited}Content-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n"
        );
        let language = french.then(|| Locale::parse("fr")).transpose()?;
        let letter = Letter { sha: Vec::new(), key: EmailKey(self.next), to, language };
        self.deliver(raw.into_bytes(), (from, id), letter)
    }

    fn deliver(&mut self, raw: Vec<u8>, sender: (u64, String), letter: Letter) -> Result<(), Error> {
        let sha = store::blobs::sha256(&raw).as_bytes().to_vec();
        self.source.deliver(MailFolder::Inbox, raw.clone())?;
        self.raws.push(raw);
        self.senders.push(sender);
        self.model.letters.push(Letter { sha, ..letter });
        Ok(())
    }

    /// Un agent qui peut agir en ce moment.
    fn actor(&mut self) -> Result<(AgentId, Role), Error> {
        let able: Vec<(AgentId, Role)> = self
            .team
            .iter()
            .filter(|(_, (role, state))| *state == AgentState::Active && *role != Role::Viewer)
            .map(|(id, (role, _))| (*id, *role))
            .collect();
        Ok(self.one(&able).ok_or("plus personne")?)
    }

    /// La demande telle que l'agent la voit : parfois un onglet resté ouvert.
    fn seen_by_agent(&mut self) -> Option<Conversation> {
        let rows = self.model.repo.conversations();
        let index = self.pick(rows.len());
        let (id, fresh, _) = rows.get(index)?.clone();
        let stale = self.stale.take_if(|(other, _)| *other == id).map(|(_, old)| old);
        if self.pick(3) == 0 {
            self.stale = Some((id, fresh.clone()));
        }
        Some(stale.unwrap_or(fresh))
    }

    async fn gesture(&mut self, crashes: bool) -> Result<(), Error> {
        let Some(seen) = self.seen_by_agent() else { return Ok(()) };
        let (actor, role) = self.actor()?;
        let principal = active_principal(actor, role)?;
        let cap = can_assign(&principal)?;
        let command = match self.pick(20) {
            14..=19 | 0..=3 => {
                let mut everyone: Vec<AgentId> = self.team.keys().copied().collect();
                everyone.push(agent(9)?);
                everyone.extend([agent(1)?, agent(2)?, agent(3)?, agent(2)?, agent(3)?]);
                Command::Assign { cap, agent: self.one(&everyone).ok_or("équipe vide")? }
            }
            4 => Command::Tag { cap, tag: self.one(&self.tags.clone()).ok_or("aucun tag")? },
            5 => Command::Untag { cap, tag: self.one(&self.tags.clone()).ok_or("aucun tag")? },
            6 => Command::SetPriority { cap, priority: self.one(&Priority::ALL).ok_or("aucune priorité")? },
            7 => Command::Unassign { cap },
            8 => {
                let hours = 1 + u64::try_from(self.pick(72))?;
                Command::Snooze { cap, until: self.now.checked_add(Duration::from_secs(3600 * hours))? }
            }
            9 | 10 => Command::Resolve { cap },
            11 => Command::Reopen { cap },
            12 => Command::MarkSpam { cap },
            _ if self.pick(2) == 0 => Command::AddNote { cap: can_note(&principal)? },
            _ => match can_reception(&principal) {
                Ok(cap) => Command::NotSpam { cap },
                Err(_) => return Ok(()),
            },
        };
        match decide(&State::Opened(Box::new(seen)), command, self.now) {
            Ok(decided) => self.run(Op::Gesture(decided), crashes).await,
            Err(_) => Ok(()),
        }
    }

    async fn write_reply(&mut self, crashes: bool) -> Result<(), Error> {
        let Some(seen) = self.seen_by_agent() else { return Ok(()) };
        let (actor, role) = self.actor()?;
        // L'identifiant est tiré par la base avant la décision, comme la page qui envoie.
        let message = reply::new_message_id(&self.admin).await?;
        let expected = seen.version();
        let cap = can_reply(&active_principal(actor, role)?)?;
        let command = Command::SendPublicReply { cap, expected, message };
        match decide(&State::Opened(Box::new(seen)), command, self.now) {
            Ok(decided) => self.run(Op::Queue(decided, CancelWindow::default()), crashes).await,
            Err(_) => Ok(()),
        }
    }

    /// Annuler une réponse en file, ou renvoyer celle dont on ignore l'issue ; parfois à contretemps.
    async fn second_thoughts(&mut self, crashes: bool) -> Result<(), Error> {
        let replies = self.model.repo.replies();
        let wanted = if self.pick(2) == 0 { ReplyState::Queued } else { ReplyState::Failed };
        let some: Vec<_> = replies.iter().filter(|(_, r)| r.state == wanted).copied().collect();
        let Some((message, found)) = self.one(&some) else { return Ok(()) };
        let (conversation, author) = (found.conversation, found.author);
        let op = match wanted {
            ReplyState::Queued if self.pick(4) == 0 => Op::Cancel { conversation, author: agent(1)?, message },
            ReplyState::Queued => Op::Cancel { conversation, author, message },
            _ => Op::Resend { conversation, author, message },
        };
        self.run(op, crashes).await
    }

    /// Un compte change de rôle, est désactivé ou réactivé. L'administrateur (le premier) reste.
    async fn team_changes(&mut self) -> Result<(), Error> {
        let id = agent(2 + u64::try_from(self.pick(4))?)?;
        let role = if self.pick(4) == 0 { Role::Viewer } else { Role::Agent };
        let state = if self.pick(4) == 0 { AgentState::Disabled } else { AgentState::Active };
        self.account(id, role, state).await
    }

    async fn account(&mut self, id: AgentId, role: Role, state: AgentState) -> Result<(), Error> {
        if self.team.get(&id) != Some(&(role, state)) {
            self.team_acts(id, role, state).await?;
            self.model.repo.add_agent(id, role, state)?;
            self.team.insert(id, (role, state));
        }
        Ok(())
    }

    /// Un compte de départ, écrit directement : personne n'est encore là pour le créer.
    async fn seat(&mut self, id: AgentId, role: Role, state: AgentState) -> Result<(), Error> {
        let name = match role {
            Role::Admin => "admin",
            Role::Viewer => "viewer",
            _ => "agent",
        };
        sqlx::query(
            "UPDATE agents SET role = $2::agent_role, disabled_at = CASE WHEN $3 THEN now() END WHERE id = $1::uuid",
        )
        .bind(id.to_string())
        .bind(name)
        .bind(state == AgentState::Disabled)
        .execute(&self.admin)
        .await?;
        self.model.repo.add_agent(id, role, state)?;
        self.team.insert(id, (role, state));
        Ok(())
    }

    /// Joue `op` par le vrai code, le tue parfois en chemin, puis fait suivre le modèle et vérifie. L'ordre fatal est
    /// tiré dans la longueur probable de l'opération, pour tomber souvent au milieu du travail.
    async fn run(&mut self, op: Op, crashes: bool) -> Result<(), Error> {
        let work = match op {
            Op::Fetch => 0,
            Op::Process => self.model.registry.iter().filter(|r| r.outcome.is_none()).count(),
            _ => self.waiting(),
        };
        let (one_in, reach) = match op {
            Op::Process | Op::Replies | Op::Notices if work == 0 => (4, 8),
            Op::Process => (2, 4 + 20 * work.min(3)),
            Op::Replies | Op::Notices => (2, 6 + 12 * work.min(3)),
            _ => (4, 16),
        };
        let kill = (crashes && self.pick(one_in) == 0).then(|| Kill {
            statement: 1 + u32::try_from(self.pick(reach)).unwrap_or(0),
            fate: if self.pick(2) == 0 { Fate::Lost } else { Fate::Unanswered },
        });
        self.run_killed(&op, kill).await.map(|_| ())
    }

    /// `true` : le processus est mort avant la fin.
    async fn run_killed(&mut self, op: &Op, kill: Option<Kill>) -> Result<bool, Error> {
        self.process.gate.arm(kill);
        self.clear_post();
        let done = {
            let Self { process, source, disk, post, keys, mailboxes, prefix, now, fault, .. } = &mut *self;
            let (pool, who) = (&process.pool, Who::Host);
            let hands = Hands { pool, disk, post, who, keys, mailboxes, prefix, now: *now, fault: *fault };
            tokio::select! {
                biased;
                () = process.gate.dead() => None,
                done = hands.perform(op, source) => Some(done),
            }
        };
        let statements = self.process.gate.statements();
        self.outcome.statements += u64::from(statements);
        self.note(u64::from(statements));
        let crashed = done.is_none();
        match done {
            Some(result) => result.map_err(|e| format!("{op:?} : {e}"))?,
            None => self.bury().await?,
        }
        self.inject(Fault::SilentWrite).await?;
        let real = snapshot::real(&self.admin, &mut self.known).await?;
        let answers = self.answers(Who::Host);
        let before = self.model.snapshot();
        let seen = Observed { real: &real, crashed, answers: &answers };
        let detail = |e: Error| format!("{op:?} (arrêt : {crashed}, {statements} ordres) : {e}");
        self.model.follow(op, self.now, &seen).await.map_err(detail)?;
        self.learn(op, before == real, crashed)?;
        self.check(&real)?;
        self.check_recipients(&real).await?;
        Ok(crashed)
    }

    fn clear_post(&self) {
        if let Ok(mut post) = self.post.lock() {
            post.answers.clear();
            post.handed.clear();
        }
    }

    fn answers(&self, who: Who) -> Vec<Result<(), SendFailure>> {
        let all = self.post.lock().map(|p| p.answers.clone()).unwrap_or_default();
        all.into_iter().filter(|(by, _)| *by == who).map(|(_, answer)| answer).collect()
    }

    /// Le processus est mort : connexions coupées, puis PostgreSQL les a toutes fermées, puis un processus neuf.
    async fn bury(&mut self) -> Result<(), Error> {
        self.outcome.crashes += 1;
        self.stale = None;
        self.restart().await?;
        self.inject(Fault::RequeueAfterCrash).await
    }

    async fn restart(&mut self) -> Result<(), Error> {
        let next = Process::start(&self.admin, HOST).await?;
        drop(std::mem::replace(&mut self.process, next));
        for _ in 0..FUNERAL_MAX_MS {
            let left: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND application_name = $1",
            )
            .bind(HOST)
            .fetch_one(&self.admin)
            .await?;
            if left == 0 {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        Err("les sessions du processus mort sont encore ouvertes".into())
    }

    /// Le défaut demandé, écrit dans la base derrière le dos du modèle.
    async fn inject(&self, fault: Fault) -> Result<(), Error> {
        if self.fault != fault {
            return Ok(());
        }
        let sql = match fault {
            Fault::None | Fault::BlindCancel | Fault::BlindLeave => return Ok(()),
            Fault::RequeueAfterCrash => {
                "UPDATE outbox SET lease_until = NULL, attempts = attempts - 1 WHERE lease_until IS NOT NULL AND dead_at IS NULL"
            }
            Fault::SilentWrite => "UPDATE conversations SET priority = 'urgent' WHERE version > 3",
        };
        sqlx::query(sql).execute(&self.admin).await?;
        Ok(())
    }

    /// Ce que la suite du scénario doit savoir : les demandes neuves, leur contact, et les réponses acceptées.
    fn learn(&mut self, op: &Op, unchanged: bool, crashed: bool) -> Result<(), Error> {
        self.learn_contacts()?;
        if unchanged && !crashed && matches!(op, Op::Gesture(_) | Op::Queue(..)) {
            self.outcome.stale += 1;
        }
        if let (Op::Queue(decided, _), false) = (op, unchanged) {
            self.accepted(decided)?;
        }
        Ok(())
    }

    fn learn_contacts(&mut self) -> Result<(), Error> {
        for (key, id) in self.model.repo.emails() {
            let opener = self.model.letters.iter().position(|l| l.key == key).ok_or("email inconnu")?;
            let sender = self.senders.get(opener).ok_or("expéditeur inconnu")?;
            self.contacts.entry(id).or_insert_with(|| sender.clone());
        }
        Ok(())
    }

    /// Une réponse publique acceptée : la seule de sa version de base (INV-4, AC-COLLAB-2).
    fn accepted(&mut self, decided: &Decided) -> Result<(), Error> {
        let base = decided.expected_version().ok_or("réponse sans version")?.get();
        let message = replied(decided)?;
        if let Some(first) = self.bases.insert((decided.conversation(), base), message) {
            return Err(format!("INV-4 : {first} et {message} sur la version {base}").into());
        }
        Ok(())
    }

    /// Ce que l'égalité ne dit pas : aucun email n'est parti deux fois sans un renvoi demandé par une personne.
    fn check(&self, real: &snapshot::Snapshot) -> Result<(), Error> {
        let post = self.post.lock().map_err(|_| "serveur de courrier perdu")?;
        for (id, count) in &post.delivered {
            let message = id.trim_matches(['<', '>']).split('@').next().unwrap_or_default();
            let rows = real.outbox.keys().filter(|key| key.contains(message)).count();
            if usize::try_from(*count)? > rows.max(1) {
                return Err(format!("envoi en double : {id} parti {count} fois pour {rows} demandes d'envoi").into());
            }
        }
        Ok(())
    }

    /// Chaque email présenté l'est à la bonne personne : une réponse au contact de sa demande, une annonce à l'assigné.
    async fn check_recipients(&self, real: &snapshot::Snapshot) -> Result<(), Error> {
        let handed = self.post.lock().map_err(|_| "serveur de courrier perdu")?.handed.clone();
        for (id, to) in handed {
            let name = id.trim_matches(['<', '>']).split('@').next().unwrap_or_default();
            let expected = if let Some(row) = name.strip_prefix("notice-") {
                let key: String = sqlx::query_scalar("SELECT idempotency_key FROM outbox WHERE id = $1::uuid")
                    .bind(row)
                    .fetch_one(&self.admin)
                    .await?;
                let (kind, about) = key.split_once(':').ok_or("annonce sans demande")?;
                // Échec d'une réponse (P2-T31) : à son auteur ; s'il ne peut plus traiter de demandes, à l'assigné du moment.
                let reader = if kind == "conversation_reply_failed" {
                    sqlx::query_scalar(
                        "SELECT a.id::text FROM messages m JOIN agents a ON a.id = m.author_agent_id
                             OR EXISTS (SELECT 1 FROM conversation_events e WHERE e.conversation_id = m.conversation_id
                                        AND e.type = 'Assigned' AND e.payload->>'agent_id' = a.id::text)
                         WHERE m.id = $1::uuid ORDER BY a.email = $2::citext DESC, a.id = m.author_agent_id DESC LIMIT 1",
                    )
                    .bind(about)
                    .bind(&to)
                    .fetch_one(&self.admin)
                    .await?
                } else {
                    let about = about.split(':').next().unwrap_or_default();
                    let (conversation, _) = real
                        .conversations
                        .get(&ConversationId::parse(about)?)
                        .ok_or("annonce d'une demande inconnue")?;
                    conversation.assignee().ok_or("annonce sans assigné")?.to_string()
                };
                sqlx::query_scalar("SELECT email::text FROM agents WHERE id = $1::uuid")
                    .bind(reader)
                    .fetch_one(&self.admin)
                    .await?
            } else {
                let (conversation, _) = real.replies.get(name).ok_or("email parti sans réponse en base")?;
                let (contact, _) = self.contacts.get(conversation).ok_or("contact inconnu")?;
                format!("c{contact}@example.net")
            };
            if to != expected {
                return Err(format!("mauvais destinataire : {id} présenté à {to}, attendu {expected}").into());
            }
        }
        Ok(())
    }

    /// AC-COLLAB-2, sans hasard : deux agents répondent à la même version ; la seconde réponse est refusée, rien d'autre
    /// n'est écrit, et une seule part.
    pub async fn second_reply_refused(mut self) -> Result<(), Error> {
        self.next += 1;
        self.letter(self.next, None, None)?;
        self.settle().await?;
        let id = *self.contacts.keys().next().ok_or("aucune demande")?;
        let expected = self.current(id)?.version();
        let mut decisions = Vec::new();
        for n in [1, 2] {
            let message = reply::new_message_id(&self.admin).await?;
            let cap = can_reply(&active_principal(agent(n)?, Role::Agent)?)?;
            decisions.push(self.decided(id, Command::SendPublicReply { cap, expected, message })?);
        }
        let mut answers = Vec::new();
        for decided in &decisions {
            let (body, actions) = (ReplyBody::parse("Salam, c'est corrigé.")?, MacroActions::none());
            let cancel = CancelWindow::default();
            let queued = QueuedReply { decided, body: &body, now: self.now, actions: &actions, cancel, files: &[] };
            let real = reply::queue_public_reply(&self.process.pool, queued).await;
            let model = self.model.repo.queue_reply(decided, cancel, self.now);
            answers.push((real.map(|c| c.version), model.map(|c| c.version)));
        }
        let [(Ok(real), Ok(model)), (Err(RepoError::StaleVersion), Err(RepoError::StaleVersion))] = answers.as_slice()
        else {
            return Err(format!("attendu : acceptée puis refusée, obtenu {answers:?}").into());
        };
        if real != model {
            return Err(format!("version réelle {real:?}, du modèle {model:?}").into());
        }
        let real = snapshot::real(&self.admin, &mut self.known).await?;
        if let Some(found) = self.model.snapshot().difference(&real) {
            return Err(found.into());
        }
        let queued = real.outbox.values().filter(|(kind, _)| kind == "send_email").count();
        if (queued, real.replies.len()) != (1, 1) {
            return Err(format!("{queued} envois et {} réponses, attendu un de chaque", real.replies.len()).into());
        }
        self.drain().await
    }

    /// Sans panne : tout email a son issue, tout envoi finit.
    async fn drain(&mut self) -> Result<(), Error> {
        for _ in 0..DRAIN_MAX {
            if self.waiting() == 0 && !self.model.mail_left() {
                return self.close().await;
            }
            for op in [Op::Fetch, Op::Process, Op::Timers, Op::Notices, Op::Replies] {
                self.run(op, false).await?;
            }
            self.advance(limits::OUTBOX_LEASE_SECS).await?;
        }
        Err("pas finie dans la borne".into())
    }

    /// Une réponse notée envoyée est partie ; une réponse annulée, jamais.
    fn check_ends(&self, real: &snapshot::Snapshot) -> Result<(), Error> {
        let post = self.post.lock().map_err(|_| "serveur de courrier perdu")?;
        for message in self.bases.values() {
            let left = post.delivered.get(&format!("<{message}@{REPLY_DOMAIN}>")).copied().unwrap_or(0);
            let state = real.replies.get(&message.to_string()).map(|(_, state)| state.as_str());
            if state == Some("sent") && left == 0 {
                return Err(format!("{message} notée envoyée, jamais partie").into());
            }
            if state == Some("cancelled") && left > 0 {
                return Err(format!("{message} annulée mais partie").into());
            }
        }
        Ok(())
    }

    async fn close(&mut self) -> Result<(), Error> {
        use crate::snapshot::Settled;
        let real = snapshot::real(&self.admin, &mut self.known).await?;
        self.check(&real)?;
        self.check_ends(&real)?;
        let post = self.post.lock().map_err(|_| "serveur de courrier perdu")?;
        let outcomes = |wanted: fn(&Settled) -> bool| {
            real.registry.iter().filter(|r| r.outcome.as_ref().is_some_and(wanted)).count()
        };
        self.outcome.emails = outcomes(|s| matches!(s, Settled::Ingested(_)));
        self.outcome.duplicates = outcomes(|s| *s == Settled::Duplicate);
        self.outcome.failed_emails = outcomes(|s| *s == Settled::Failed);
        self.outcome.conversations = real.conversations.len();
        self.outcome.replies = real.replies.len();
        let ended = |wanted: &str| real.replies.values().filter(|(_, state)| state == wanted).count();
        self.outcome.sent_replies = ended("sent");
        self.outcome.failed_replies = ended("failed");
        let lost = ("send_email".to_owned(), Delivery::Dead(DeadReason::Unknown));
        self.outcome.lost_replies = real.outbox.values().filter(|row| **row == lost).count();
        self.outcome.notices_sent = post.delivered.keys().filter(|id| id.starts_with("<notice-")).count();
        Ok(())
    }
}

/// Le vrai code et ce qu'il tient en main pendant une opération.
struct Hands<'a> {
    pool: &'a PgPool,
    disk: &'a Disk,
    post: &'a Arc<Mutex<Post>>,
    who: Who,
    keys: &'a ReplyKeys,
    mailboxes: &'a [MailboxConfig],
    prefix: &'a ConversationPrefix,
    now: Timestamp,
    fault: Fault,
}

impl Hands<'_> {
    async fn perform(&self, op: &Op, source: &mut MemorySource) -> Result<(), Error> {
        let (pool, now) = (self.pool, self.now);
        let open = |_: &MailboxSmtp| Ok::<_, SendFailure>(Sender(self.post.clone(), self.who));
        let page = limits::WAKE_BATCH_MAX;
        match op {
            Op::Fetch => {
                let mailbox = self.mailboxes.first().ok_or("aucune boîte")?.id;
                jobs::reception::ingest_once(source, self.disk, pool, mailbox, MailFolder::Inbox).await?;
            }
            Op::Process => {
                // Accusés de réception éteints, comme par défaut en production : le modèle ne les connaît pas.
                let flood = FloodAlert::default();
                let settings = Settings { prefix: self.prefix, keys: None, acks: AutoAcks::Off, flood: &flood };
                jobs::processing::process_batch(pool, self.disk, self.mailboxes, settings, now, || false).await?;
            }
            Op::Gesture(decided) => refused(self.commit(decided).await)?,
            Op::Queue(decided, cancel) => {
                let (body, actions) = (ReplyBody::parse("Salam, c'est corrigé.")?, MacroActions::none());
                let queued = QueuedReply { decided, body: &body, now, actions: &actions, cancel: *cancel, files: &[] };
                refused(reply::queue_public_reply(pool, queued).await)?;
            }
            Op::Cancel { message, .. } if self.fault == Fault::BlindCancel => self.cancel_blindly(message).await?,
            Op::Cancel { conversation, author, message } => {
                let cap = can_reply(&active_principal(*author, Role::Agent)?)?;
                refused(reply::cancel_queued(pool, &cap, conversation, message, now).await)?;
            }
            Op::Resend { conversation, author, message } => {
                let cap = can_reply(&active_principal(*author, Role::Agent)?)?;
                refused(reply::resend_unknown(pool, &cap, conversation, message, now).await)?;
            }
            Op::Timers => {
                let repo = PgRepo::new(pool.clone());
                let woken = timers::wake_pass(&repo, now, page).await?;
                let released = timers::release_pass(&repo, now, page).await?;
                let aged = timers::auto_status_pass(&repo, now, page, AutoClose::On, AutoDelays::default()).await?;
                if woken.failed + released.failed + aged.failed > 0 {
                    return Err("une échéance refusée par la base".into());
                }
            }
            Op::Notices => {
                jobs::notices::run_batch(pool, ORIGIN, self.prefix, open, &Now(now), || false).await.1?;
            }
            Op::Replies => {
                let signer = self.keys.signer();
                jobs::outbox::run_batch(pool, signer, self.prefix, Some(self.disk), open, &Now(now), || false)
                    .await
                    .1?;
            }
        }
        Ok(())
    }

    /// Le défaut `BlindCancel` : juste, tant que personne ne passe entre ses deux ordres.
    async fn cancel_blindly(&self, message: &MessageId) -> Result<(), Error> {
        let free: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM outbox WHERE message_id = $1::uuid AND kind = 'send_email' AND attempts = 0)",
        )
        .bind(message.to_string())
        .fetch_one(self.pool)
        .await?;
        if free {
            sqlx::query(
                "WITH line AS (UPDATE outbox SET cancelled_at = now() WHERE message_id = $1::uuid AND kind = 'send_email'
                                 AND sent_at IS NULL)
                 UPDATE messages SET delivery = 'cancelled' WHERE id = $1::uuid",
            )
            .bind(message.to_string())
            .execute(self.pool)
            .await?;
        }
        Ok(())
    }

    async fn commit(&self, decided: &Decided) -> Result<(), RepoError> {
        let change = Change { decided, now: self.now, outbox: &[], audit: None };
        PgRepo::new(self.pool.clone()).commit(change).await.map(|_| ())
    }
}

/// Le message d'une décision de réponse publique.
fn replied(decided: &Decided) -> Result<MessageId, Error> {
    match decided.events() {
        [domain::decide::Event::PublicReplyQueued { message, .. }] => Ok(*message),
        _ => Err("réponse sans événement".into()),
    }
}

/// Un refus prévu laisse la base telle quelle (la comparaison le vérifie) ; tout autre échec est un défaut.
fn refused<T>(result: Result<T, RepoError>) -> Result<(), Error> {
    match result {
        Ok(_)
        | Err(
            RepoError::StaleVersion
            | RepoError::AssigneeUnavailable
            | RepoError::TagUnavailable
            | RepoError::NotCancellable
            | RepoError::NotResendable,
        ) => Ok(()),
        Err(error) => Err(error.into()),
    }
}
