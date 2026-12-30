//! Traitement des emails stockés (P1-T5c, EMAIL §2 étapes 3 à 9), séparé de la relève (décision D1) : le registre sert
//! de file durable. Pour chaque email sans issue : brut, analyse, classement, rattachement, puis `commit_inbound` en une
//! transaction. Seul fichier du code livré qui crée `CanIngest` (garde textuelle et exception clippy de `jobs`).
//! Les journaux ne citent que l'identifiant du registre, jamais l'email.

use std::panic::catch_unwind;

use domain::EmailAddress;
use domain::authz::CanIngest;
use domain::canary::ProbeToken;
use domain::classify::classify;
use domain::conversation_number::ConversationPrefix;
use domain::limits;
use domain::parsed::ParseOutcome;
use domain::ports::Clock;
use domain::ports::{BlobError, BlobStore, RawSha256};
use domain::reply_token::{RecipientToken, recipients_token};
use domain::threading::{ThreadDecision, claimed_sender, follow_up, resolve_thread, subject_number};
use domain::timestamp::Timestamp;
use mail::html::Sanitized;
use mail::reply::ReplyKeys;
use store::ack::{Acked, AutoAcks};
use store::attachments::StoredFile;
use store::conversation::RepoError;
use store::ingest::{self, Ingested, NotIngested, Pending, Received, ReceptionCaps};
use store::mailboxes::{self, MailboxConfig};

use crate::ack::FloodAlert;
use crate::outbox::send_capability;
use crate::pass_log::{self, Task};
use crate::reception::Pause;
use crate::supervise::unless_panic;

#[derive(Debug, thiserror::Error)]
pub enum ProcessError {
    #[error(transparent)]
    Blob(#[from] BlobError),
    #[error("brut absent du stockage")]
    BlobMissing,
    #[error(transparent)]
    Store(#[from] RepoError),
    /// Le traitement de cet email a paniqué (défaut d'une bibliothèque sur une entrée inattendue) : compté comme un
    /// essai, pour que l'email finisse en `failed` au lieu de bloquer ceux qui le suivent (P1-T18).
    #[error("traitement interrompu par une panique")]
    Crashed,
}

impl From<sqlx::Error> for ProcessError {
    fn from(error: sqlx::Error) -> Self {
        Self::Store(RepoError::from(error))
    }
}

impl ProcessError {
    /// Base ou disque injoignables : le lot s'arrête, l'email reste en attente, sans compter d'essai.
    fn outage(&self) -> bool {
        match self {
            Self::Blob(BlobError::Unavailable) => true,
            Self::Store(error) => error.is_outage(),
            _ => false,
        }
    }

    /// Verrou tenu ailleurs ou requête annulée : cet email attend le passage suivant, les autres sont traités.
    fn contention(&self) -> bool {
        matches!(self, Self::Store(error) if error.is_contention())
    }
}

/// Bilan d'un lot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Processed {
    pub ingested: usize,
    pub duplicates: usize,
    pub refused: usize,
    pub failed: usize,
    /// Sondes de l'email canari reconnues (P2-T17) : ni message ni conversation.
    pub probes: usize,
    /// Emails laissés en attente par une gêne passagère (verrou, délai) : retentés au passage suivant, sans essai compté.
    pub deferred: usize,
    /// Adresses `+r.` au MAC faux : seulement comptées, jamais journalisées (ni jeton, ni adresse).
    pub invalid_tokens: usize,
}

impl Processed {
    /// Emails sortis de la file par ce lot, quelle qu'en soit l'issue (les sondes du canari en font partie).
    pub fn settled(&self) -> usize {
        self.ingested + self.duplicates + self.refused + self.failed + self.probes
    }

    /// Tout le lot a été gêné sans qu'aucun email sorte de la file : ce n'est plus passager, quelqu'un doit regarder.
    pub fn stuck(&self) -> bool {
        self.deferred > 0 && self.settled() == 0
    }

    /// Lot plein : d'autres emails attendent sans doute, le lot suivant part sans pause.
    pub fn full(&self) -> bool {
        self.settled() >= usize::from(limits::PROCESS_BATCH_MAX)
    }
}

/// Ce qu'est devenu un email traité : une sonde du canari reconnue (P2-T17), ou un email ordinaire avec son issue
/// (`None` : refusé par l'analyse).
enum Done {
    Probe,
    Email(Option<Ingested>),
}

/// Réglages du traitement, fixés au démarrage.
#[derive(Clone, Copy)]
pub struct Settings<'a> {
    /// Préfixe des numéros de demande.
    pub prefix: &'a ConversationPrefix,
    /// Clés du jeton de réponse (P1-T5c2) ; `None` : aucun jeton n'est lu.
    pub keys: Option<&'a ReplyKeys>,
    /// Accusés de réception (P1-T16a).
    pub acks: AutoAcks,
    /// Dernière alerte de leur borne horaire.
    pub flood: &'a FloodAlert,
}

/// Ce qui vaut pour tout le lot : nos adresses (boucles), leurs domaines (protégés, P1-T3 D2).
struct Batch {
    own: Vec<String>,
    protected: Vec<String>,
    now: Timestamp,
}

/// Traite au plus `PROCESS_BATCH_MAX` emails en attente des boîtes `mailboxes` (les autres attendent leur boîte).
/// Jeton de réponse lu seulement pour une boîte à `plus_addressing`, avec les clés de `settings` (P1-T5c2).
/// Un email qui échoue `PROCESS_MAX_ATTEMPTS` fois passe à `failed`, avec une alerte ; une panne de la base ou du disque
/// arrête le lot sans rien marquer. Un email dont le traitement a commencé `PROCESS_MAX_STARTS` fois sans jamais revenir
/// (processus mort en chemin) passe à `failed` sans être relu. `stop`, lu avant chaque email : l'arrêt demandé laisse
/// finir l'email en cours et n'en commence pas d'autre (son début serait compté si le processus était coupé).
pub async fn process_batch<B: BlobStore + Clone + Send + 'static>(
    pool: &sqlx::PgPool,
    blobs: &B,
    mailboxes: &[MailboxConfig],
    settings: Settings<'_>,
    now: Timestamp,
    stop: impl Fn() -> bool,
) -> Result<Processed, ProcessError> {
    let ids: Vec<_> = mailboxes.iter().map(|m| m.id).collect();
    let pending = ingest::pending(&mut *pool.acquire().await?, &ids, limits::PROCESS_BATCH_MAX).await?;
    let own: Vec<String> = mailboxes.iter().map(|m| m.login.to_ascii_lowercase()).collect();
    let protected = own.iter().filter_map(|o| o.rsplit_once('@')).map(|(_, d)| d.to_owned()).collect();
    let batch = Batch { own, protected, now };
    let mut done = Processed::default();
    for email in &pending {
        if stop() {
            break;
        }
        let Some(mailbox) = mailboxes.iter().find(|m| m.id == email.mailbox) else { continue };
        // Début inscrit en base avant de lire le brut (P1-T18c) : si le processus meurt en traitant cet email, la trace
        // reste, et au-delà du plafond l'email est mis en échec sans être relu (le relire tuerait peut-être encore).
        if ingest::count_start(pool, email).await? > limits::PROCESS_MAX_STARTS {
            tracing::error!(
                inbound = email.id(),
                "processus mort plusieurs fois pendant le traitement de cet email : en échec sans relecture, brut gardé"
            );
            ingest::record(pool, email, NotIngested::Failed, None).await?;
            done.failed += 1;
            continue;
        }
        let mut attempt = 0;
        let result = loop {
            attempt += 1;
            let one = unless_panic(process_one(pool, blobs, mailbox, settings, &batch, email)).await;
            match one.unwrap_or(Err(ProcessError::Crashed)) {
                Err(error) if error.outage() => {
                    returned(pool, email).await;
                    return Err(error);
                }
                Err(error) if error.contention() => break Err(error),
                Err(_) if attempt < limits::PROCESS_MAX_ATTEMPTS => {}
                result => break result,
            }
        };
        returned(pool, email).await;
        if let Ok((_, RecipientToken::Invalid)) = result {
            done.invalid_tokens += 1;
        }
        match result.map(|(one, _)| one) {
            Ok(Done::Probe) => done.probes += 1,
            Ok(Done::Email(Some(Ingested::Message { .. }))) => done.ingested += 1,
            Ok(Done::Email(Some(Ingested::Duplicate))) => done.duplicates += 1,
            Ok(Done::Email(Some(Ingested::AlreadyDone))) => {}
            Ok(Done::Email(None)) => done.refused += 1,
            Err(error) if error.contention() => {
                tracing::warn!(%error, inbound = email.id(), "email gêné par un verrou ou un délai : retenté au prochain passage");
                done.deferred += 1;
            }
            Err(error) => {
                tracing::error!(%error, inbound = email.id(), "email stocké non traité : brut gardé");
                let raw = get(blobs, email.raw).await.ok().flatten();
                // Même garde que plus haut : l'analyse qui vient de paniquer peut paniquer encore sur le même brut.
                let sender =
                    raw.as_deref().and_then(|raw| catch_unwind(|| mail::parse::sender_hint(raw)).ok().flatten());
                ingest::record(pool, email, NotIngested::Failed, sender.as_deref()).await?;
                done.failed += 1;
            }
        }
    }
    Ok(done)
}

/// Le traitement de cet email est revenu, quelle qu'en soit la suite : son début ne compte plus (P1-T18c). Si la base
/// refuse (c'est elle la panne), le début reste compté à tort, une fois par panne, et c'est journalisé.
async fn returned(pool: &sqlx::PgPool, email: &Pending) {
    if let Err(error) = ingest::forget_start(pool, email).await {
        tracing::warn!(%error, inbound = email.id(), "début de traitement resté compté : la base a refusé de l'effacer");
    }
}

/// Avec le jeton de réponse lu dans les destinataires. Un email refusé par l'analyse est inscrit `refused`.
async fn process_one<B: BlobStore + Clone + Send + 'static>(
    pool: &sqlx::PgPool,
    blobs: &B,
    mailbox: &MailboxConfig,
    settings: Settings<'_>,
    batch: &Batch,
    pending: &Pending,
) -> Result<(Done, RecipientToken), ProcessError> {
    let raw = get(blobs, pending.raw).await?.ok_or(ProcessError::BlobMissing)?;
    let mut email = match mail::parse::parse(&raw, mailbox.authserv_id.as_ref(), &batch.protected) {
        ParseOutcome::Parsed(email) => email,
        ParseOutcome::Refused(reason) => {
            let sender = mail::parse::sender_hint(&raw);
            ingest::record(pool, pending, NotIngested::Refused(reason), sender.as_deref()).await?;
            return Ok((Done::Email(None), RecipientToken::Absent));
        }
    };
    // Sonde du canari (P2-T17) : reconnue à son sujet, et seulement si l'outil a bien envoyé ce jeton depuis cette boîte
    // et ne l'a pas encore vu revenir. Tout autre cas suit le chemin ordinaire : l'email reste visible des agents.
    if let Some(probe) = ProbeToken::from_subject(&email.subject)
        && store::canary::seen(pool, pending, &probe, batch.now).await?
    {
        return Ok((Done::Probe, RecipientToken::Absent));
    }
    let mut conn = pool.acquire().await?;
    let from = email.from.address.as_ref().map(EmailAddress::as_str).or(email.from.raw.as_deref()).unwrap_or_default();
    let aligned = domain::auth::dmarc_aligned(&email.auth, email.from.domain().as_deref());
    let recent = ingest::recent_from_sender(&mut conn, from, aligned, batch.now).await?;
    let category = classify(&email, pending.folder, &batch.own, recent);
    // `In-Reply-To`, puis `References` du plus récent (le dernier) au plus ancien (EMAIL §3).
    let headers: Vec<String> = email.in_reply_to.iter().chain(email.references.iter().rev()).cloned().collect();
    let subject = subject_number(&email.subject, settings.prefix);
    let token = match settings.keys.filter(|_| mailbox.plus_addressing) {
        Some(keys) => recipients_token(&email.recipients, &mailbox.reply_domain, &keys.verifiers()),
        None => RecipientToken::Absent,
    };
    if token == RecipientToken::Conflict {
        tracing::warn!(inbound = pending.id(), "jetons de réponse valides pour deux conversations : ignorés");
    }
    // Avis de non-remise d'une de nos réponses (P2-T4c2) : il va dans sa demande, quelle que soit sa catégorie. Une rafale
    // d'avis du même serveur est classée « boucle » et le fournisseur en range aux indésirables : l'échec resterait caché.
    // Les trois correspondances de `cited` suffisent contre un faux.
    let bounced = match &email.dsn {
        Some(dsn) => store::bounce::cited(&mut conn, pending.mailbox, dsn).await?,
        None => None,
    };
    let thread = match bounced {
        Some(thread) => thread,
        None => {
            let sender = claimed_sender(&email);
            let lookup = ingest::thread_index(&mut conn, token.check(), &headers, subject, sender).await?;
            let thread = resolve_thread(&lookup.input, &lookup.known);
            let open = match (thread, sender) {
                (ThreadDecision::NewLinked { previous, .. }, Some(sender)) => {
                    ingest::open_follow_up(&mut conn, previous, sender).await?
                }
                _ => None,
            };
            follow_up(thread, open)
        }
    };
    drop(conn);
    let caps = ReceptionCaps {
        open: CanIngest::for_reception_job(),
        status: CanIngest::for_reception_job(),
        language: CanIngest::for_reception_job(),
        routing: CanIngest::for_reception_job(),
        priority: CanIngest::for_reception_job(),
    };
    // HTML nettoyé (P1-T6b) ; trop grand, il n'est pas gardé et seul le texte s'affiche.
    let html = match email.html.clone() {
        None => None,
        Some(received) => match mail::html::sanitize_apart(received).await {
            Ok(Sanitized::Clean { html, .. }) => {
                // Sans partie texte écrite, le corps est tiré du HTML nettoyé : la recherche,
                // l'extrait et la citation le lisent comme tout autre texte.
                if email.text.as_deref().is_none_or(|text| text.trim().is_empty()) {
                    email.text = Some(mail::html_text::text(&html));
                }
                Some(html.into_string())
            }
            Ok(Sanitized::TooLarge) => None,
            Err(error) => {
                tracing::error!(%error, inbound = pending.id(), "HTML non nettoyé : texte seul");
                None
            }
        },
    };
    // HTML refusé et aucune partie texte écrite : son texte brut, plutôt qu'un message vide que personne ne lirait.
    if html.is_none()
        && let Some(refused) = email.html.as_deref()
        && email.text.as_deref().is_none_or(|text| text.trim().is_empty())
    {
        email.text = Some(mail::html_text::text_of_refused(refused));
    }
    // Pièces jointes : empreintes inscrites dans la transaction, contenus rangés APRÈS le COMMIT (donc jamais pour un
    // doublon ni après un échec). La purge tient le verrou de chaque contenu : voir `store::attachments`.
    let files = mail::parse::attachment_files(&raw);
    let stored: Vec<StoredFile> = files
        .iter()
        .map(|f| StoredFile {
            name: f.name.clone(),
            kind: f.kind,
            declared_mime: f.declared_mime.clone(),
            size: f.content.len(),
            sha: store::blobs::sha256(&f.content),
        })
        .collect();
    let received = Received {
        pending,
        email: &email,
        category,
        thread,
        now: batch.now,
        html_clean: html.as_deref(),
        files: &stored,
        acks: settings.acks,
    };
    let ingested = ingest::commit_inbound(pool, received, caps).await?;
    if let Ingested::Message { ack, .. } = ingested {
        if ack == Acked::Capped && settings.flood.due(batch.now) {
            tracing::error!(
                max = limits::ACK_MAX_PER_HOUR,
                "trop d'accusés de réception en une heure : les suivants ne partent pas, un abus est possible"
            );
        }
        let contents: Vec<Vec<u8>> = files.into_iter().map(|f| f.content).collect();
        // Le message est déjà enregistré et son brut gardé : un échec ici est journalisé. La pièce
        // reste alors sans contenu (rien ne la refait encore du brut), et une image finit en `error` après ses essais.
        if let Err(error) = put_all(blobs, contents).await {
            tracing::error!(%error, inbound = pending.id(), "pièces jointes non rangées : brut gardé");
        }
    }
    Ok((Done::Email(Some(ingested)), token))
}

/// Traite les emails stockés jusqu'à l'arrêt : un lot, puis une pause de `PROCESS_POLL_INTERVAL`, sauf après un lot
/// plein. Une panne (base, disque) est journalisée et le lot suivant attend la pause ; rien n'est perdu (registre).
/// `settings`, relu à chaque lot : les accusés s'allument et s'éteignent à l'écran (P2-T37b).
pub async fn run<'s, B, C, P, S>(pool: &sqlx::PgPool, blobs: &B, settings: S, clock: &C, pause: &mut P)
where
    S: Fn() -> Settings<'s>,
    B: BlobStore + Clone + Send + 'static,
    C: Clock,
    P: Pause,
{
    loop {
        let settings = settings();
        // Accusés éteints : ce qui attendait encore ne part pas, ni maintenant ni au rallumage.
        if settings.acks == AutoAcks::Off
            && let Err(error) =
                store::ack::sweep(pool, &send_capability(), std::time::Duration::ZERO, clock.now()).await
        {
            tracing::warn!(%error, "accusés de réception en file non arrêtés, nouvel essai");
        }
        // Chaque panne écrit sa cause ici ; la ligne du passage dit seulement qu'il a été interrompu.
        let (timed, done) = pass_log::watch(Task::Processing, async {
            let list = mailboxes::enabled(pool)
                .await
                .map_err(|error| tracing::warn!(%error, "boîtes mail illisibles, traitement reporté"))?;
            process_batch(pool, blobs, &list, settings, clock.now(), || pause.stopping())
                .await
                .map_err(|error| tracing::warn!(%error, "traitement des emails stockés interrompu, nouvel essai"))
        })
        .await;
        let full = match done {
            Ok(done) => {
                if done.stuck() {
                    tracing::error!(deferred = done.deferred, "aucun email traité : verrous ou délais répétés en base");
                }
                timed.done(pass_log::count(done.settled()));
                done.full()
            }
            Err(()) => {
                timed.failed(0);
                false
            }
        };
        let delay = if full { std::time::Duration::ZERO } else { limits::PROCESS_POLL_INTERVAL };
        if !pause.pause(delay).await {
            return;
        }
    }
}

/// Range le contenu de chaque pièce jointe, hors de la boucle asynchrone (P1-T7a).
async fn put_all<B: BlobStore + Clone + Send + 'static>(blobs: &B, contents: Vec<Vec<u8>>) -> Result<(), BlobError> {
    let blobs = blobs.clone();
    tokio::task::spawn_blocking(move || contents.iter().try_for_each(|content| blobs.put(content).map(drop)))
        .await
        .unwrap_or(Err(BlobError::Unavailable))
}

/// Lit le brut hors de la boucle asynchrone (le stockage est bloquant).
async fn get<B: BlobStore + Clone + Send + 'static>(blobs: &B, key: RawSha256) -> Result<Option<Vec<u8>>, BlobError> {
    let blobs = blobs.clone();
    tokio::task::spawn_blocking(move || blobs.get(key)).await.unwrap_or(Err(BlobError::Unavailable))
}
