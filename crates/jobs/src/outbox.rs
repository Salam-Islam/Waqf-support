//! Travailleur d'envoi des réponses publiques (P1-T9b2b, EMAIL §4) : réserve une ligne `send_email` de l'outbox, relit le
//! message, compose le courriel (`mail::compose`), l'envoie, puis note l'issue. L'adresse du destinataire est celle figée à la mise en file
//! (`outbox.recipient`), relue au moment d'envoyer seulement pour une ancienne ligne ; elle ne figure jamais dans la charge utile. Le passage de la conversation en
//! « en attente » après l'envoi et l'annulation viennent en T9c. `settle_unknown` contrôle ensuite « Envoyés » pour les
//! résultats inconnus (T9c4b, EMAIL §4.4).

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use domain::ConversationPrefix;
use domain::attachment::{FileKind, FileName, outgoing_kind};
use domain::authz::CanRecordSend;
use domain::limits;
use domain::mailbox::SecretName;
use domain::mailbox::{SentMessageId, SourceError};
use domain::outgoing::Sending;
use domain::ports::{BlobError, BlobStore, Clock, OutboundMail, OutgoingMail, SendFailure, SentLookup};
use domain::reply::ReplyBody;
use domain::reply_token::ReplySigner;
use domain::timestamp::Timestamp;
use domain::{ConversationId, ConversationNumber, EmailAddress, Locale, MessageId};
use mail::SecretRef;
use mail::compose::{DEFAULT_LOCALE, OutgoingReply, ReplyAddress, ReplyAttachment, compose};
use mail::smtp::{SmtpSender, SmtpSettings};
use sqlx::PgPool;
use store::conversation::RepoError;
use store::mailboxes::{MailboxConfig, MailboxError};
use store::send::{self, Claimed, MailboxSmtp, SendContext, SentFile, Unsettled};

use crate::send_log::{self, Kind};

/// Port SMTP du TLS dès la connexion ; tout autre port exige STARTTLS.
const IMPLICIT_TLS_PORT: u16 = 465;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Rien à envoyer pour l'instant.
    Idle,
    Sent,
    /// Échec temporaire : la ligne sera reprise après un délai.
    Retry,
    /// Échec définitif : le message est en échec.
    Failed,
}

#[derive(Debug, thiserror::Error)]
pub enum OutboxError {
    #[error(transparent)]
    Store(#[from] RepoError),
    #[error(transparent)]
    Mailboxes(#[from] MailboxError),
}

impl From<sqlx::Error> for OutboxError {
    fn from(error: sqlx::Error) -> Self {
        Self::Store(RepoError::from(error))
    }
}

/// La capacité du travailleur d'envoi, créée seulement dans ce fichier (garde `ac_p1_t9c_…`). Les annonces d'équipe
/// (`crate::notices`, P5-T14e1) partent dans la même boucle d'envoi et la reçoivent d'ici.
pub(crate) fn send_capability() -> CanRecordSend {
    CanRecordSend::for_send_worker()
}

/// Un passage d'envoi : les baux échus d'abord, une fois, puis une ligne de l'outbox à la fois, jusqu'à `OUTBOX_BATCH_MAX` ou jusqu'à ce qu'il n'y ait plus
/// rien à envoyer. Rend le nombre de lignes prises en main, quelle qu'en soit l'issue, et l'erreur qui a interrompu
/// le passage s'il y en a une (le compte de ce qui était déjà fait n'est pas perdu). `stop`, lu avant chaque ligne :
/// l'arrêt demandé laisse finir l'envoi en cours et n'en commence pas d'autre. Une boîte injoignable est écartée jusqu'à
/// la fin du passage : elle ne fait attendre les autres qu'une fois.
pub async fn run_batch<B, S, F, C>(
    pool: &PgPool,
    signer: &dyn ReplySigner,
    prefix: &ConversationPrefix,
    blobs: Option<&B>,
    open: F,
    clock: &C,
    stop: impl Fn() -> bool,
) -> (u64, Result<(), OutboxError>)
where
    B: BlobStore + Clone + Send + 'static,
    S: OutboundMail,
    F: Fn(&MailboxSmtp) -> Result<S, SendFailure>,
    C: Clock,
{
    if let Err(error) = finish_lost(pool, clock.now()).await {
        return (0, Err(error.into()));
    }
    let (mut handled, mut aside) = (0, Vec::new());
    for _ in 0..limits::OUTBOX_BATCH_MAX {
        if stop() {
            break;
        }
        match attempt(pool, signer, prefix, blobs, &open, clock, &mut aside).await {
            Ok(Outcome::Idle) => break,
            Ok(_) => handled += 1,
            Err(error) => return (handled, Err(error)),
        }
    }
    (handled, Ok(()))
}

/// Un travailleur disparu laisse un bail échu : résultat inconnu, la demande revient devant l'équipe. Une ligne gênée est
/// reprise au passage suivant et n'empêche ni les autres ni les envois : elle ne peut plus être réservée.
async fn finish_lost(pool: &PgPool, now: Timestamp) -> Result<(), RepoError> {
    for lost in send::lost(pool, &CanRecordSend::for_send_worker(), now).await? {
        let (outbox_id, attempts) = (&lost.outbox_id, lost.attempts);
        match send::finish_lost(pool, CanRecordSend::for_send_worker(), &lost, now).await {
            // Cette tentative n'a pas pu écrire sa ligne « envoi » : son travailleur s'est arrêté avant.
            Ok(true) => tracing::warn!(outbox_id, attempts, "envoi interrompu : résultat inconnu"),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(%error, outbox_id, "envoi au résultat inconnu non classé, nouvel essai au passage suivant");
            }
        }
    }
    Ok(())
}

/// Une tentative d'envoi. `open` ouvre l'expéditeur de la boîte (lit son secret à chaque fois : rotation sans redémarrage).
pub async fn run_once<B, S, F>(
    pool: &PgPool,
    signer: &dyn ReplySigner,
    prefix: &ConversationPrefix,
    blobs: Option<&B>,
    open: F,
    now: Timestamp,
) -> Result<Outcome, OutboxError>
where
    B: BlobStore + Clone + Send + 'static,
    S: OutboundMail,
    F: Fn(&MailboxSmtp) -> Result<S, SendFailure>,
{
    attempt(pool, signer, prefix, blobs, open, &At(now), &mut Vec::new()).await
}

/// Heure fixe d'une tentative isolée (`run_once`).
struct At(Timestamp);

impl Clock for At {
    fn now(&self) -> Timestamp {
        self.0
    }
}

/// `aside` : adresses des boîtes écartées de ce passage ; celle que cette tentative trouve injoignable s'y ajoute.
/// L'heure est relue après l'envoi, qui peut durer des minutes : l'issue et la reprise partent de sa fin.
async fn attempt<B, S, F, C>(
    pool: &PgPool,
    signer: &dyn ReplySigner,
    prefix: &ConversationPrefix,
    blobs: Option<&B>,
    open: F,
    clock: &C,
    aside: &mut Vec<String>,
) -> Result<Outcome, OutboxError>
where
    B: BlobStore + Clone + Send + 'static,
    S: OutboundMail,
    F: Fn(&MailboxSmtp) -> Result<S, SendFailure>,
    C: Clock,
{
    let (now, cap) = (clock.now(), CanRecordSend::for_send_worker());
    if let Err(error) = send::hold(pool, &cap, now).await {
        tracing::warn!(%error, "retenue de la marche parallèle remise au passage suivant");
    }
    let Some(mut claimed) = send::claim_except(pool, &cap, now, aside).await? else { return Ok(Outcome::Idle) };
    let context = {
        let mut conn = pool.acquire().await?;
        send::context(&mut conn, &claimed).await?
    };
    let Some(mut context) = context else { return end(pool, &claimed, "unknown_result", now).await };
    cite_as_sent(blobs, &mut context).await;
    let files = match read_files(blobs, &context.files).await {
        Ok(files) => files,
        Err(FileError::Missing) => return end(pool, &claimed, "attachment_missing", now).await,
        Err(FileError::Unavailable) => {
            // Stockage momentanément illisible : rien ne part, nouvel essai au barème d'une panne de réseau.
            let retry = SendFailure::Network.retry_after(claimed.attempts);
            tracing::warn!(outbox_id = %claimed.outbox_id, attempts = claimed.attempts, "fichier joint illisible : réponse non envoyée");
            record_failure(pool, &claimed, "attachment_unavailable", retry, now).await?;
            return Ok(if retry.is_some() { Outcome::Retry } else { Outcome::Failed });
        }
    };
    let attached: Vec<ReplyAttachment<'_>> =
        files.iter().map(|(name, kind, content)| ReplyAttachment { name, kind: *kind, content }).collect();
    let mail = match prepare(&context, &claimed, signer, prefix, &attached, now) {
        Ok(mail) => mail,
        Err(code) => return end(pool, &claimed, code, now).await,
    };
    // Jamais d'envoi sans trace : l'adresse réelle et l'empreinte du brut sont inscrites avant de présenter le message.
    let digest = store::blobs::sha256(&mail.raw);
    let traced = send::record_handover(pool, &cap, &claimed, mail.to.as_str(), &digest, mail.raw.len(), now).await;
    let opened = traced
        .map_err(|error| {
            // Rien n'est parti, on le sait : la ligne est reprise plus tard comme après une panne de réseau, au lieu de
            // finir « au résultat inconnu » à l'expiration du bail.
            tracing::error!(%error, outbox_id = %claimed.outbox_id, "trace de remise non écrite : réponse non envoyée, nouvel essai plus tard");
            SendFailure::Network
        })
        .and_then(|()| open(&context.mailbox));
    let failure = match send_log::deliver(Kind::Reply, &claimed.outbox_id, claimed.attempts, opened, &mail).await {
        Ok(()) => {
            let now = clock.now();
            // L'email est parti : une base gênée un instant ne doit pas laisser cet envoi « au résultat inconnu ».
            let mut attempt = 1;
            let mut cap = cap;
            let recorded = loop {
                match send::finish_sent(pool, cap, &claimed, now).await {
                    Err(error) if error.is_transient() && attempt < limits::SEND_RECORD_ATTEMPTS => {
                        tracing::warn!(%error, attempt, "« envoyé » non écrit, nouvel essai");
                        attempt += 1;
                        cap = CanRecordSend::for_send_worker();
                    }
                    result => break result?,
                }
            };
            if recorded {
                // Après « envoyé » (qui passe la demande « en attente ») : un « résolue » de la macro n'est pas
                // écrasé. Les actions s'exécutent une fois, au nom de l'auteur ; leur échec ne change rien à l'envoi.
                if let Err(error) = crate::macro_actions::apply(pool, &claimed.message_id, now).await {
                    tracing::warn!(%error, "actions de macro non exécutées");
                }
                return Ok(Outcome::Sent);
            }
            // Le bail avait expiré et un autre travailleur a classé la ligne : le message reste en échec.
            tracing::warn!(outbox_id = %claimed.outbox_id, "réponse envoyée après la fin de sa ligne : résultat inconnu");
            return Ok(Outcome::Failed);
        }
        Err(failure) => failure,
    };
    let now = clock.now();
    // Une réponse du serveur sur ce message n'accuse pas la boîte ; une boîte inutilisable ou une coupure en plein envoi si :
    // la réponse suivante attendrait autant.
    if failure.mailbox_down() || failure == SendFailure::Unknown {
        aside.push(context.mailbox.address.clone());
    }
    if matches!(failure, SendFailure::Auth { .. }) {
        // Même calcul que les annonces : le rythme est celui de la boîte, pas de cette réponse.
        let others = send::refusal(pool, &context.mailbox.address, Some(&claimed.outbox_id), now).await?;
        claimed.attempts = claimed.attempts.max(others.map_or(1, |others| others.tries + 1));
    }
    let due = Timestamp::from_unix_micros(claimed.due_us).map_err(|_| RepoError::Corrupt)?;
    let retry = failure.reply_retry_after(claimed.attempts, now.duration_since(due).unwrap_or_default());
    record_failure(pool, &claimed, &failure.error_code(), retry, now).await?;
    if matches!(failure, SendFailure::Auth { .. }) {
        password_refused(pool, &context.mailbox.address, failure, now).await?;
    }
    Ok(if retry.is_some() { Outcome::Retry } else { Outcome::Failed })
}

/// Mot de passe de la boîte `address` refusé à une réponse ou à une annonce : tout ce qui part de cette boîte attend, c'est
/// à l'exploitant d'agir. Les réponses qui attendaient leur tour n'attendent pas plus de `OUTBOX_HOLD_MAX`.
pub(crate) async fn password_refused(
    pool: &PgPool,
    address: &str,
    failure: SendFailure,
    now: Timestamp,
) -> Result<(), RepoError> {
    tracing::error!(code = %failure.error_code(), "mot de passe d'envoi refusé : corriger le secret de la boîte");
    for _ in 0..limits::OUTBOX_BATCH_MAX {
        let overdue = send::claim_overdue(pool, &CanRecordSend::for_send_worker(), address, now).await?;
        if overdue.is_empty() {
            break;
        }
        for reply in overdue {
            record_failure(pool, &reply, &failure.error_code(), None, now).await?;
        }
    }
    Ok(())
}

/// La boîte attend-elle le prochain essai de son mot de passe (`send::refusal`) ? L'empreinte d'audit et la sonde du canari
/// n'ajoutent pas le leur.
pub(crate) async fn password_held(pool: &PgPool, address: &str, now: Timestamp) -> Result<bool, RepoError> {
    Ok(send::refusal(pool, address, None, now).await?.is_some_and(|refusal| refusal.waiting))
}

/// Code journalisé quand rien n'a été envoyé pour cette raison.
pub(crate) const PASSWORD_HELD: &str = "password_refused";

/// Ouvre l'expéditeur SMTP d'une boîte, en relisant son secret à chaque envoi (rotation sans redémarrage). Seuls les
/// secrets `mailbox-…` sont acceptés (`SecretName`) : une boîte ne peut pas désigner `db_password` ou `csrf_key`. Un
/// secret refusé ou illisible est une `SendFailure::Tls` : aucune connexion n'est tentée, et la relance laisse à
/// l'exploitant le temps de corriger.
pub fn smtp_opener(credentials_dir: &Path) -> impl Fn(&MailboxSmtp) -> Result<SmtpSender, SendFailure> + '_ {
    move |mailbox| {
        let name = SecretName::parse(&mailbox.secret_ref).map_err(|_| SendFailure::Tls)?;
        let secret = SecretRef::check(name, credentials_dir).and_then(|r| r.read()).map_err(|_| SendFailure::Tls)?;
        SmtpSender::connect_tls(&smtp_settings(mailbox), secret.expose(), &[])
    }
}

/// Connexion SMTP d'une boîte : l'identifiant est celui de l'envoi (`user`), jamais déduit du `From`.
pub fn smtp_settings(mailbox: &MailboxSmtp) -> SmtpSettings {
    SmtpSettings {
        host: mailbox.host.clone(),
        port: mailbox.port,
        implicit_tls: mailbox.port == IMPLICIT_TLS_PORT,
        user: mailbox.user.clone(),
        hello_name: mailbox.reply_domain.clone(),
    }
}

/// Un fichier joint qui ne peut pas partir. Jamais de nom ni d'empreinte dans le journal.
pub(crate) enum FileError {
    /// Contenu absent, empreinte différente, type relu autre que celui enregistré, ou aucun stockage configuré.
    Missing,
    /// Stockage illisible pour l'instant.
    Unavailable,
}

/// Relit chaque fichier joint au moment de l'envoi (P1-T7d2) : le contenu doit avoir son empreinte (vérifiée par le
/// stockage) et le type lu à l'ajout, relu ici dans le contenu (`outgoing_kind`). Le nom rangé est nettoyé à nouveau.
pub(crate) async fn read_files<B: BlobStore + Clone + Send + 'static>(
    blobs: Option<&B>,
    files: &[SentFile],
) -> Result<Vec<(FileName, FileKind, Vec<u8>)>, FileError> {
    let mut read = Vec::new();
    for file in files {
        let blobs = blobs.ok_or(FileError::Missing)?.clone();
        let sha = file.sha;
        let content = match tokio::task::spawn_blocking(move || blobs.get(sha)).await {
            Ok(Ok(Some(content))) => content,
            Ok(Ok(None) | Err(BlobError::Corrupted | BlobError::TooLarge)) => return Err(FileError::Missing),
            Ok(Err(BlobError::Unavailable)) | Err(_) => return Err(FileError::Unavailable),
        };
        let kind = outgoing_kind(&content).map_err(|_| FileError::Missing)?;
        if kind.mime() != file.mime {
            return Err(FileError::Missing);
        }
        read.push((FileName::clean(Some(&file.name), kind), kind, content));
    }
    Ok(read)
}

/// Remplace les identifiants du fil par ceux que le client a écrits, relus dans le brut de son email (audit du 22 déc. 2026,
/// E9) : la base n'en garde que la forme normalisée, qu'un logiciel de courrier strict ne reconnaît pas. Brut absent,
/// illisible, ou portant d'autres identifiants : la forme normalisée reste, l'envoi n'attend pas.
pub(crate) async fn cite_as_sent<B: BlobStore + Clone + Send + 'static>(blobs: Option<&B>, context: &mut SendContext) {
    let (Some(blobs), Some(sha), Some(known)) = (blobs.cloned(), context.in_reply_to_raw, &context.in_reply_to) else {
        return;
    };
    let read = move || blobs.get(sha).ok().flatten().and_then(|raw| mail::parse::thread_ids_as_sent(&raw));
    let Some((id, references)) = tokio::task::spawn_blocking(read).await.ok().flatten() else { return };
    let id = format!("<{id}>");
    let references: Vec<String> = references.iter().map(|r| format!("<{r}>")).collect();
    let same = id.eq_ignore_ascii_case(known)
        && references.len() == context.references.len()
        && references.iter().zip(&context.references).all(|(sent, known)| sent.eq_ignore_ascii_case(known));
    if same {
        context.in_reply_to = Some(id);
        context.references = references;
    }
}

/// Fin définitive sans envoi.
async fn end(pool: &PgPool, claimed: &Claimed, code: &str, now: Timestamp) -> Result<Outcome, OutboxError> {
    tracing::warn!(code, outbox_id = claimed.outbox_id, "réponse abandonnée avant l'envoi");
    record_failure(pool, claimed, code, None, now).await?;
    Ok(Outcome::Failed)
}

/// Inscrit un échec connu. Il attend le verrou de la demande : gênée un instant, la base est réessayée, pour ne pas finir
/// « au résultat inconnu » au bail échu.
async fn record_failure(
    pool: &PgPool,
    claimed: &Claimed,
    code: &str,
    retry: Option<std::time::Duration>,
    now: Timestamp,
) -> Result<(), RepoError> {
    let mut attempt = 1;
    loop {
        match send::finish_failed(pool, CanRecordSend::for_send_worker(), claimed, code, retry, now).await {
            Err(error) if error.is_transient() && attempt < limits::SEND_RECORD_ATTEMPTS => {
                tracing::warn!(%error, attempt, "échec d'envoi non écrit, nouvel essai");
                attempt += 1;
            }
            result => return result,
        }
    }
}

/// Le courriel à envoyer, ou le code d'échec définitif (`outbox.send_error`).
pub(crate) fn prepare(
    context: &SendContext,
    claimed: &Claimed,
    signer: &dyn ReplySigner,
    prefix: &ConversationPrefix,
    files: &[ReplyAttachment<'_>],
    now: Timestamp,
) -> Result<OutgoingMail, &'static str> {
    const COMPOSE: &str = "compose_failed";
    let to = context.recipient.as_deref().and_then(|r| EmailAddress::parse(r).ok()).ok_or("no_recipient")?;
    let mailbox = EmailAddress::parse(&context.mailbox.address).map_err(|_| COMPOSE)?;
    let conversation = ConversationId::parse(&context.conversation_id).map_err(|_| COMPOSE)?;
    let message_id = MessageId::parse(&claimed.message_id).map_err(|_| COMPOSE)?;
    let number = ConversationNumber::new(context.number).map_err(|_| COMPOSE)?.to_text(prefix);
    let body = ReplyBody::parse(&context.body).map_err(|_| COMPOSE)?;
    let locale = context
        .language
        .as_deref()
        .and_then(|l| Locale::parse(l).ok())
        .or_else(|| Locale::parse(DEFAULT_LOCALE).ok())
        .ok_or(COMPOSE)?;
    let reply = OutgoingReply {
        mailbox: &mailbox,
        reply_domain: &context.mailbox.reply_domain,
        agent_name: &context.agent_name,
        conversation: &conversation,
        number: &number,
        to: &to,
        message_id: &message_id,
        subject: &context.subject,
        in_reply_to: context.in_reply_to.as_deref(),
        references: &context.references,
        locale: &locale,
        body: &body,
        quoted: context.quoted.as_deref(),
        reply_address: if context.mailbox.plus_addressing { ReplyAddress::Signed } else { ReplyAddress::Mailbox },
        now,
        files,
        signature: context.signatures.for_locale(&locale),
        tool: &context.tool,
    };
    let composed = compose(&reply, signer).map_err(|_| COMPOSE)?;
    Ok(OutgoingMail { from: mailbox, to, raw: composed.raw })
}

/// Nom rendu par la sonde interne `/tasksz` quand des réponses attendent une boîte inutilisable (EMAIL §4.4).
pub const BLOCKED: &str = "envoi_bloque";

/// Dernier verdict publié par la boucle d'envoi, en mémoire seulement. Une base illisible garde le précédent.
#[derive(Debug, Default)]
pub struct Verdict(AtomicBool);

impl Verdict {
    /// Relit la file après un passage. `sending` : ce que l'écran laisse partir vers les personnes.
    pub async fn refresh(&self, pool: &PgPool, sending: Sending, now: Timestamp) -> Result<(), RepoError> {
        self.0.store(send::blocked_by_mailbox(pool, sending, now).await?, Ordering::Relaxed);
        Ok(())
    }

    /// Rien ne part, annonces comprises (P2-T37b) : ce qui attend n'est pas en panne.
    pub fn clear(&self) {
        self.0.store(false, Ordering::Relaxed);
    }

    pub fn blocked(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Bilan d'un passage de `settle_unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Settled {
    /// Copie trouvée : le message est passé en « envoyé ».
    pub found: u32,
    /// Contrôle fait, copie absente : compté, le message reste en échec.
    pub absent: u32,
    /// Contrôle impossible (dossier inconnu, serveur injoignable, boîte ou identifiant illisible) ou que la base n'a pas
    /// pu noter : rien n'a changé.
    pub deferred: u32,
}

impl Settled {
    /// Contrôles menés au bout par ce passage, copie trouvée ou non.
    pub fn checked(&self) -> u32 {
        self.found + self.absent
    }

    /// Le passage a eu au moins un message à contrôler, que le contrôle ait pu se faire ou non.
    pub fn any(&self) -> bool {
        self.checked() + self.deferred > 0
    }
}

/// Note l'issue d'un contrôle mené au bout. `false` : le message n'était plus à régler.
async fn record_check(pool: &PgPool, item: &Unsettled, present: bool, now: Timestamp) -> Result<bool, RepoError> {
    if present {
        return send::settle_sent(pool, CanRecordSend::for_send_worker(), item, now).await;
    }
    send::record_absent(pool, item).await?;
    Ok(true)
}

/// Règle les résultats d'envoi inconnus d'après « Envoyés » (T9c4b, EMAIL §4.4), au plus `SETTLE_BATCH_MAX` par passage.
/// La tâche ne conclut « envoyé » que sur un « trouvé » : une erreur (dossier inconnu, réseau) laisse tout inchangé et le
/// contrôle est refait au passage suivant ; une copie absente après les trois contrôles laisse le message en échec, et
/// AUCUN renvoi n'est déclenché : c'est un humain qui décide. Une boîte en erreur n'est plus sollicitée pendant ce passage ;
/// seule une panne de la base l'arrête.
/// `connect` ouvre la source IMAP d'une boîte (elle lit son secret) ; l'identifiant cherché est celui que l'application
/// a écrit (`<message>@domaine-de-réponse`), reparsé avant d'entrer dans la commande IMAP.
/// Puis les actions de macro des réponses parties, pas encore exécutées, sont reprises (`macro_actions::catch_up`) :
/// celles que ce passage vient de confirmer, et celles d'un travailleur arrêté juste après « envoyée ».
pub async fn settle_unknown<L, F>(pool: &PgPool, connect: F, now: Timestamp) -> Result<Settled, OutboxError>
where
    L: SentLookup + Send,
    F: Fn(&MailboxConfig) -> Result<L, SourceError> + Sync,
{
    let settled = settle_due(pool, connect, now).await;
    if let Err(error) = crate::macro_actions::catch_up(pool, now).await {
        tracing::warn!(%error, "actions de macro non reprises, nouvel essai au passage suivant");
    }
    settled
}

async fn settle_due<L, F>(pool: &PgPool, connect: F, now: Timestamp) -> Result<Settled, OutboxError>
where
    L: SentLookup + Send,
    F: Fn(&MailboxConfig) -> Result<L, SourceError> + Sync,
{
    let due = send::unsettled(pool, now, limits::SETTLE_BATCH_MAX).await?;
    let mut report = Settled::default();
    if due.is_empty() {
        return Ok(report);
    }
    let boxes = store::mailboxes::enabled(pool).await?;
    // Une source par boîte, ouverte au premier besoin ; `None` : cette boîte a échoué à ce passage.
    let mut sources: Vec<(String, Option<L>)> = Vec::new();
    for item in due {
        let position = match sources.iter().position(|(id, _)| *id == item.mailbox_id) {
            Some(position) => position,
            None => {
                let source = boxes.iter().find(|b| b.id.to_string() == item.mailbox_id).and_then(|b| connect(b).ok());
                sources.push((item.mailbox_id.clone(), source));
                sources.len() - 1
            }
        };
        let domain = boxes.iter().find(|b| b.id.to_string() == item.mailbox_id).map(|b| b.reply_domain.clone());
        let id = domain.and_then(|d| SentMessageId::parse(&format!("<{}@{d}>", item.message_id)).ok());
        let source = sources.get_mut(position).and_then(|(_, source)| source.as_mut());
        let (Some(id), Some(source)) = (id, source) else {
            report.deferred += 1;
            continue;
        };
        match source.has_message_id(&id).await {
            Ok(present) => match record_check(pool, &item, present, now).await {
                Ok(true) if present => report.found += 1,
                Ok(true) => report.absent += 1,
                Ok(false) => {}
                Err(error) if error.is_outage() => return Err(error.into()),
                Err(error) => {
                    // Cette ligne seule attend le passage suivant : elle ne prive pas les autres de leur contrôle.
                    tracing::warn!(%error, "contrôle d'Envoyés non noté, nouvel essai au passage suivant");
                    report.deferred += 1;
                }
            },
            Err(error) => {
                // Sans identifiant ni adresse : seule la cause. Cette boîte n'est plus sollicitée à ce passage.
                tracing::warn!(%error, "contrôle d'Envoyés impossible");
                if let Some(entry) = sources.get_mut(position) {
                    entry.1 = None;
                }
                report.deferred += 1;
            }
        }
    }
    Ok(report)
}
