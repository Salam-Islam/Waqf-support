//! Travailleur d'envoi des réponses publiques (P1-T9b2b, EMAIL §4) : réserve une ligne `send_email` de l'outbox, relit le
//! message, compose le courriel (`mail::compose`), l'envoie, puis note l'issue. L'adresse du destinataire est relue au
//! moment d'envoyer (même règle que l'écran) et ne figure jamais dans l'outbox. Le passage de la conversation en
//! « en attente » après l'envoi et l'annulation viennent en T9c.

use std::path::Path;

use domain::ConversationPrefix;
use domain::mailbox::SecretName;
use domain::ports::{OutboundMail, OutgoingMail, SendFailure};
use domain::reply::ReplyBody;
use domain::reply_token::ReplySigner;
use domain::timestamp::Timestamp;
use domain::{ConversationId, ConversationNumber, EmailAddress, Locale, MessageId};
use mail::SecretRef;
use mail::compose::{OutgoingReply, compose};
use mail::smtp::{SmtpSender, SmtpSettings};
use sqlx::PgPool;
use store::conversation::RepoError;
use store::send::{self, Claimed, MailboxSmtp, SendContext};

/// Port SMTP du TLS dès la connexion ; tout autre port exige STARTTLS.
const IMPLICIT_TLS_PORT: u16 = 465;

/// Langue d'une réponse quand la conversation n'en a pas (la détection vient plus tard).
const DEFAULT_LOCALE: &str = "fr";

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
}

impl From<sqlx::Error> for OutboxError {
    fn from(error: sqlx::Error) -> Self {
        Self::Store(RepoError::from(error))
    }
}

/// Une tentative d'envoi. `open` ouvre l'expéditeur de la boîte (lit son secret à chaque fois : rotation sans redémarrage).
pub async fn run_once<S, F>(
    pool: &PgPool,
    signer: &dyn ReplySigner,
    prefix: &ConversationPrefix,
    open: F,
    now: Timestamp,
) -> Result<Outcome, OutboxError>
where
    S: OutboundMail,
    F: Fn(&MailboxSmtp) -> Result<S, SendFailure>,
{
    let Some(claimed) = send::claim(pool, now).await? else { return Ok(Outcome::Idle) };
    let context = {
        let mut conn = pool.acquire().await?;
        send::context(&mut conn, &claimed.message_id).await?
    };
    let Some(context) = context else { return end(pool, &claimed, "unknown_result", now).await };
    let mail = match prepare(&context, &claimed, signer, prefix, now) {
        Ok(mail) => mail,
        Err(code) => return end(pool, &claimed, code, now).await,
    };
    let failure = match open(&context.mailbox) {
        Ok(sender) => match sender.send(&mail).await {
            Ok(()) => {
                if send::finish_sent(pool, &claimed, now).await? {
                    return Ok(Outcome::Sent);
                }
                // Le bail avait expiré et un autre travailleur a classé la ligne : le message reste en échec.
                tracing::warn!("réponse envoyée après la fin de sa ligne : résultat inconnu");
                return Ok(Outcome::Failed);
            }
            Err(failure) => failure,
        },
        Err(failure) => failure,
    };
    let retry = failure.retry_after(claimed.attempts);
    tracing::warn!(code = %failure.error_code(), attempts = claimed.attempts, "envoi d'une réponse échoué");
    send::finish_failed(pool, &claimed, &failure.error_code(), retry, now).await?;
    Ok(if retry.is_some() { Outcome::Retry } else { Outcome::Failed })
}

/// Ouvre l'expéditeur SMTP d'une boîte, en relisant son secret à chaque envoi (rotation sans redémarrage). Seuls les
/// secrets `mailbox-…` sont acceptés (`SecretName`) : une boîte ne peut pas désigner `db_password` ou `csrf_key`. Un
/// secret refusé ou illisible est une `SendFailure::Tls` : aucune connexion n'est tentée, et la relance laisse à
/// l'exploitant le temps de corriger.
pub fn smtp_opener(credentials_dir: &Path) -> impl Fn(&MailboxSmtp) -> Result<SmtpSender, SendFailure> + '_ {
    move |mailbox| {
        let name = SecretName::parse(&mailbox.secret_ref).map_err(|_| SendFailure::Tls)?;
        let secret = SecretRef::check(name, credentials_dir).and_then(|r| r.read()).map_err(|_| SendFailure::Tls)?;
        let settings = SmtpSettings {
            host: mailbox.host.clone(),
            port: mailbox.port,
            implicit_tls: mailbox.port == IMPLICIT_TLS_PORT,
            user: mailbox.address.clone(),
            hello_name: mailbox.reply_domain.clone(),
        };
        SmtpSender::connect_tls(&settings, secret.expose(), &[])
    }
}

/// Fin définitive sans envoi.
async fn end(pool: &PgPool, claimed: &Claimed, code: &str, now: Timestamp) -> Result<Outcome, OutboxError> {
    tracing::warn!(code, "réponse abandonnée avant l'envoi");
    send::finish_failed(pool, claimed, code, None, now).await?;
    Ok(Outcome::Failed)
}

/// Le courriel à envoyer, ou le code d'échec définitif (`outbox.send_error`).
fn prepare(
    context: &SendContext,
    claimed: &Claimed,
    signer: &dyn ReplySigner,
    prefix: &ConversationPrefix,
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
        now,
    };
    let composed = compose(&reply, signer).map_err(|_| COMPOSE)?;
    Ok(OutgoingMail { from: mailbox, to, raw: composed.raw })
}
