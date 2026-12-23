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

/// Boîtes dont le dossier « Envoyés » est introuvable, déjà signalées : une seule alerte par boîte, jusqu'à ce qu'un dépôt
/// y réussisse (ou au redémarrage). En mémoire seulement.
#[derive(Debug, Default)]
pub struct MissingFolders(Mutex<Vec<MailboxId>>);

impl MissingFolders {
    fn report(&self, mailbox: MailboxId) {
        if let Ok(mut known) = self.0.lock()
            && !known.contains(&mailbox)
        {
            known.push(mailbox);
            tracing::error!(
                boite = %mailbox,
                "dossier « Envoyés » introuvable : copies des réponses non déposées, régler `mailboxes.sent_folder`"
            );
        }
    }

    fn found(&self, mailbox: MailboxId) {
        if let Ok(mut known) = self.0.lock() {
            known.retain(|id| *id != mailbox);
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

/// Pourquoi une copie n'est pas déposée : code de `outbox.send_error`, et un nouvel essai a-t-il un sens ?
struct Failure {
    code: &'static str,
    retry: bool,
}

/// Un passage : abandonne les copies trop vieilles, puis une copie à la fois, au plus `SENT_COPY_BATCH_MAX`. `connect` ouvre la
/// boîte (il lit son secret) ; une session par boîte et par passage. Seule la base arrête un passage.
pub async fn run_batch<L, F, B, C>(
    pool: &PgPool,
    signer: &dyn ReplySigner,
    prefix: &ConversationPrefix,
    blobs: Option<&B>,
    connect: F,
    missing: &MissingFolders,
    clock: &C,
) -> Result<Copied, OutboxError>
where
    L: SentDeposit + Send,
    F: Fn(&MailboxConfig) -> Result<L, SourceError>,
    B: BlobStore + Clone + Send + 'static,
    C: Clock,
{
    let cap = send_capability();
    let ended = sent_copy::sweep(pool, &cap, clock.now()).await?;
    if ended > 0 {
        tracing::warn!(ended, "copies dans « Envoyés » abandonnées : dépôt impossible trop longtemps");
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
        let outcome = match recompose(pool, signer, prefix, blobs, &copy).await? {
            Ok((id, raw)) => deposit(&mut sources, &connect, mailbox, &id, &raw).await.map_err(|error| {
                if error == SourceError::FolderMissing {
                    missing.report(copy.mailbox);
                }
                tracing::warn!(%error, boite = %copy.mailbox, attempts = copy.attempts, "copie dans « Envoyés » non déposée");
                Failure { code: code_of(error), retry: true }
            }),
            Err(failure) => {
                tracing::warn!(code = failure.code, "copie dans « Envoyés » impossible à refaire");
                Err(failure)
            }
        };
        let failure = match outcome {
            Ok(deposited) => {
                missing.found(copy.mailbox);
                match deposited {
                    Deposited::Added => report.added += 1,
                    Deposited::AlreadyThere => report.present += 1,
                }
                None
            }
            Err(failure) => {
                report.failed += 1;
                Some((failure.code, failure.retry.then(|| retry_after(copy.attempts))))
            }
        };
        // Issue non écrite (base gênée) : au bail échu, la copie est trouvée dans le dossier et la ligne se clôt.
        sent_copy::finish(pool, &cap, &copy, failure, clock.now()).await?;
    }
    Ok(report)
}

/// Barème de l'outbox, puis son dernier délai (`sweep` y met fin).
fn retry_after(attempts: u32) -> Duration {
    let [first @ .., last] = limits::OUTBOX_BACKOFF_SECS;
    let index = usize::try_from(attempts.saturating_sub(1)).unwrap_or(usize::MAX);
    Duration::from_secs(first.get(index).copied().unwrap_or(last))
}

fn code_of(error: SourceError) -> &'static str {
    match error {
        SourceError::Unavailable => sent_copy::NETWORK,
        SourceError::AuthFailed | SourceError::SecretUnavailable => sent_copy::IMAP_AUTH,
        SourceError::FolderMissing => sent_copy::FOLDER_MISSING,
        _ => "copy_failed",
    }
}

/// Dépose `raw` dans la boîte, avec sa session de ce passage. Un dépôt plus long que `SENT_COPY_SESSION_MAX` est coupé : le
/// prochain essai cherchera la copie avant d'en déposer une. `mailbox` absente : désactivée entre-temps.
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
    let deposited = tokio::time::timeout(limits::SENT_COPY_SESSION_MAX, source.deposit_sent(id, raw))
        .await
        .unwrap_or(Err(SourceError::Unavailable))?;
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
) -> Result<Result<(SentMessageId, Vec<u8>), Failure>, RepoError> {
    let gone = Failure { code: "compose_failed", retry: false };
    let context = {
        let mut conn = pool.acquire().await?;
        send::sent_context(&mut conn, &copy.sent).await?
    };
    let Some(mut context) = context else { return Ok(Err(gone)) };
    context.recipient = Some(copy.recipient.clone());
    cite_as_sent(blobs, &mut context).await;
    let files = match read_files(blobs, &context.files).await {
        Ok(files) => files,
        Err(FileError::Missing) => return Ok(Err(Failure { code: "attachment_missing", retry: false })),
        Err(FileError::Unavailable) => return Ok(Err(Failure { code: "attachment_unavailable", retry: true })),
    };
    let attached: Vec<ReplyAttachment<'_>> =
        files.iter().map(|(name, kind, content)| ReplyAttachment { name, kind: *kind, content }).collect();
    let id = SentMessageId::parse(&format!("<{}@{}>", copy.sent.message_id, context.mailbox.reply_domain));
    let mail = prepare(&context, &copy.sent, signer, prefix, &attached, copy.handed_at);
    Ok(match (id, mail) {
        (Ok(id), Ok(mail)) if store::blobs::sha256(&mail.raw) == copy.raw_sha256 => Ok((id, mail.raw)),
        _ => Err(gone),
    })
}
