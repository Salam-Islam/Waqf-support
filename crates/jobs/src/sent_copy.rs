//! Copie des réponses envoyées dans « Envoyés » (P1-T9b3, F-MAIL-OUT-6, EMAIL §4.4) : pour une boîte `sent_copy = 'append'`,
//! réserve une copie (`store::sent_copy`), recompose l'email parti, vérifie son empreinte, puis le dépose par IMAP
//! (`SentDeposit`, qui cherche d'abord le `Message-ID`). L'email n'est rangé nulle part en attendant : aucun endroit de plus
//! à effacer. Une copie qui ne serait pas, à l'octet près, ce qui est parti n'est jamais déposée. Aucune issue ne change
//! la réponse. Ni adresse ni contenu au journal.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use domain::mailbox::{SentMessageId, SourceError};
use domain::ports::{BlobStore, Clock, Deposited, SentDeposit};
use domain::reply_token::ReplySigner;
use domain::{ConversationPrefix, MailboxId, limits};
use mail::compose::ReplyAttachment;
use sqlx::PgPool;
use store::conversation::RepoError;
use store::mailboxes::MailboxConfig;
use store::send;
use store::sent_copy::{self, ClaimedCopy};

use crate::outbox::{FileError, OutboxError, cite_as_sent, prepare, read_files, send_capability};

/// Pannes de dépôt déjà signalées (boîte, code) : une seule alerte pour chacune, jusqu'à ce qu'un dépôt réussisse dans la
/// boîte (ou au redémarrage). En mémoire seulement.
#[derive(Debug, Default)]
pub struct Alerts(Mutex<Vec<(MailboxId, &'static str)>>);

impl Alerts {
    fn first(&self, mailbox: MailboxId, code: &'static str) -> bool {
        self.0.lock().is_ok_and(|mut known| {
            let new = !known.contains(&(mailbox, code));
            if new {
                known.push((mailbox, code));
            }
            new
        })
    }

    fn cleared(&self, mailbox: MailboxId) {
        if let Ok(mut known) = self.0.lock() {
            known.retain(|(id, _)| *id != mailbox);
        }
    }

    /// `ERROR` pour ce qu'une personne doit regarder : une copie perdue, chaque fois ; un dossier introuvable ou un dépôt
    /// refusé, une fois. Le reste s'arrange seul, ou finit abandonné avec une alerte (`sweep`). Aucune donnée personnelle.
    fn report(&self, copy: &ClaimedCopy, failure: Failure) {
        let (boite, code) = (copy.mailbox, failure.code);
        if !failure.retry {
            tracing::error!(%boite, code, "copie dans « Envoyés » perdue : la réponse, elle, est partie");
        } else if code == sent_copy::FOLDER_MISSING && self.first(boite, code) {
            tracing::error!(
                %boite,
                "dossier « Envoyés » introuvable : copies des réponses non déposées, régler `mailboxes.sent_folder`"
            );
        } else if code == COPY_FAILED && self.first(boite, code) {
            tracing::error!(%boite, "dépôt dans « Envoyés » refusé par le serveur : boîte pleine ?");
        } else {
            tracing::warn!(%boite, code, attempts = copy.attempts, "copie dans « Envoyés » non déposée");
        }
    }
}

/// Bilan d'un passage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Copied {
    pub added: u32,
    /// Copie déjà dans « Envoyés » : rien d'ajouté.
    pub present: u32,
    /// Dépôt pas fait : repris plus tard ou abandonné.
    pub failed: u32,
}

impl Copied {
    pub fn handled(&self) -> u64 {
        u64::from(self.added) + u64::from(self.present) + u64::from(self.failed)
    }
}

const COPY_FAILED: &str = "copy_failed";

/// Pourquoi une copie n'est pas déposée : code de `outbox.send_error`, et un nouvel essai a-t-il un sens ?
#[derive(Clone, Copy)]
struct Failure {
    code: &'static str,
    retry: bool,
}

impl From<SourceError> for Failure {
    fn from(error: SourceError) -> Self {
        let code = match error {
            SourceError::Unavailable => sent_copy::NETWORK,
            SourceError::AuthFailed | SourceError::SecretUnavailable => sent_copy::IMAP_AUTH,
            SourceError::FolderMissing => sent_copy::FOLDER_MISSING,
            _ => COPY_FAILED,
        };
        Self { code, retry: error != SourceError::TooLarge }
    }
}

/// Un passage : clôt les copies trop vieilles ou plus voulues, puis une copie à la fois, au plus `SENT_COPY_BATCH_MAX`.
/// `connect` ouvre la boîte (il lit son secret) ; une session par boîte et par passage. Une copie qui ne se lit pas ou dont
/// l'issue ne s'écrit pas n'arrête pas les autres ; une base injoignable, si.
pub async fn run_batch<L, F, B, C>(
    pool: &PgPool,
    signer: &dyn ReplySigner,
    prefix: &ConversationPrefix,
    blobs: Option<&B>,
    connect: F,
    alerts: &Alerts,
    clock: &C,
) -> Result<Copied, OutboxError>
where
    L: SentDeposit + Send,
    F: Fn(&MailboxConfig) -> Result<L, SourceError>,
    B: BlobStore + Clone + Send + 'static,
    C: Clock,
{
    let cap = send_capability();
    sent_copy::cancel_unwanted(pool, &cap, clock.now()).await?;
    let ended = sent_copy::sweep(pool, &cap, clock.now()).await?;
    if ended > 0 {
        tracing::error!(ended, "copies dans « Envoyés » abandonnées : dépôt impossible trop longtemps");
    }
    let mut report = Copied::default();
    let mut boxes: Option<Vec<MailboxConfig>> = None;
    let mut sources: BTreeMap<String, L> = BTreeMap::new();
    for _ in 0..limits::SENT_COPY_BATCH_MAX {
        let Some(copy) = sent_copy::claim(pool, &cap, clock.now()).await? else { break };
        let known = match &boxes {
            Some(known) => known,
            None => boxes.insert(store::mailboxes::enabled(pool).await?),
        };
        let mailbox = known.iter().find(|b| b.id == copy.mailbox);
        // Tout le travail tient dans le bail. Coupé en plein dépôt : l'essai suivant cherche la copie d'abord.
        let work = async {
            let (id, raw) = recompose(pool, signer, prefix, blobs, &copy).await?;
            Ok(deposit(&mut sources, &connect, mailbox, &id, &raw).await?)
        };
        let outcome = tokio::time::timeout(limits::SENT_COPY_SESSION_MAX, work)
            .await
            .unwrap_or(Err(SourceError::Unavailable.into()));
        let failure = match outcome {
            Ok(deposited) => {
                alerts.cleared(copy.mailbox);
                match deposited {
                    Deposited::Added => report.added += 1,
                    Deposited::AlreadyThere => report.present += 1,
                }
                None
            }
            Err(failure) => {
                alerts.report(&copy, failure);
                report.failed += 1;
                Some((failure.code, failure.retry.then(|| retry_after(failure.code, copy.attempts))))
            }
        };
        if let Err(error) = sent_copy::finish(pool, &cap, &copy, failure, clock.now()).await {
            // Au bail échu, la copie est trouvée dans le dossier et la ligne se clôt.
            tracing::warn!(%error, "issue d'une copie dans « Envoyés » non écrite, reprise au bail échu");
        }
    }
    Ok(report)
}

/// Barème de l'outbox, puis son dernier délai (`sweep` y met fin). Mot de passe refusé : tout de suite le dernier délai, un
/// compte se verrouille vite.
fn retry_after(code: &str, attempts: u32) -> Duration {
    let [first @ .., last] = limits::OUTBOX_BACKOFF_SECS;
    let index = usize::try_from(attempts.saturating_sub(1)).unwrap_or(usize::MAX);
    let step = first.get(index).copied().filter(|_| code != sent_copy::IMAP_AUTH);
    Duration::from_secs(step.unwrap_or(last))
}

/// Dépose `raw` dans la boîte, avec sa session de ce passage. `mailbox` absente : désactivée entre-temps.
async fn deposit<L, F>(
    sources: &mut BTreeMap<String, L>,
    connect: &F,
    mailbox: Option<&MailboxConfig>,
    id: &SentMessageId,
    raw: &[u8],
) -> Result<Deposited, SourceError>
where
    L: SentDeposit + Send,
    F: Fn(&MailboxConfig) -> Result<L, SourceError>,
{
    let mailbox = mailbox.ok_or(SourceError::Unavailable)?;
    let key = mailbox.id.to_string();
    let mut source = match sources.remove(&key) {
        Some(source) => source,
        None => connect(mailbox)?,
    };
    let deposited = source.deposit_sent(id, raw).await?;
    sources.insert(key, source);
    Ok(deposited)
}

/// L'email tel qu'il est parti, et son `Message-ID` : mêmes données, même heure, même destinataire. Son empreinte doit être
/// celle notée avant l'envoi ; sinon (nom de l'agent changé, clé de réponse remplacée, nouvelle version de la mise en page
/// entre-temps…) rien n'est déposé : une copie fausse serait pire que pas de copie.
async fn recompose<B: BlobStore + Clone + Send + 'static>(
    pool: &PgPool,
    signer: &dyn ReplySigner,
    prefix: &ConversationPrefix,
    blobs: Option<&B>,
    copy: &ClaimedCopy,
) -> Result<(SentMessageId, Vec<u8>), Failure> {
    let gone = Failure { code: "compose_failed", retry: false };
    // Une donnée illisible ne changera pas ; une base gênée, si.
    let unread = |error: RepoError| Failure { retry: !matches!(error, RepoError::Corrupt), ..gone };
    let handover = copy.handover.as_ref().ok_or(gone)?;
    let context = {
        let mut conn = pool.acquire().await.map_err(|error| unread(error.into()))?;
        send::sent_context(&mut conn, &handover.sent).await.map_err(unread)?
    };
    let mut context = context.ok_or(gone)?;
    context.recipient = Some(handover.recipient.clone());
    cite_as_sent(blobs, &mut context).await;
    let files = read_files(blobs, &context.files).await.map_err(|error| match error {
        FileError::Missing => Failure { code: "attachment_missing", retry: false },
        FileError::Unavailable => Failure { code: "attachment_unavailable", retry: true },
    })?;
    let attached: Vec<ReplyAttachment<'_>> =
        files.iter().map(|(name, kind, content)| ReplyAttachment { name, kind: *kind, content }).collect();
    let id = SentMessageId::parse(&format!("<{}@{}>", handover.sent.message_id, context.mailbox.reply_domain));
    let mail = prepare(&context, &handover.sent, signer, prefix, &attached, handover.handed_at);
    match (id, mail) {
        (Ok(id), Ok(mail)) if store::blobs::sha256(&mail.raw) == handover.raw_sha256 => Ok((id, mail.raw)),
        _ => Err(gone),
    }
}
