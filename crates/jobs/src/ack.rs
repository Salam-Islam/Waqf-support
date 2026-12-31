//! Travailleur des accusés de réception (P1-T16a, EMAIL §4.2) : réserve un accusé (`store::ack::claim`), le compose dans la
//! langue de la demande (`mail::ack`), avec un lien de suivi si elle vient du formulaire (P3-T1c), l'envoie par
//! la boîte de la demande, puis note l'issue. Lancé seulement si les accusés sont allumés (`auto_ack`). Une issue, quelle qu'elle soit, ne change rien à la demande. Ni l'adresse ni le
//! contenu ne sont journalisés.

use std::sync::atomic::{AtomicI64, Ordering};

use domain::limits;
use domain::ports::{Clock, OutboundMail, OutgoingMail, SecretRngError, SendFailure};
use domain::reply_token::ReplySigner;
use domain::team_hours::TeamHours;
use domain::time_zone::TimeZone;
use domain::timestamp::Timestamp;
use domain::tool_name::ToolName;
use domain::tracking::TrackingToken;
use domain::{ConversationId, ConversationNumber, ConversationPrefix, EmailAddress, Locale};
use mail::ack::{OutgoingAck, compose};
use mail::compose::{DEFAULT_LOCALE, ReplyAddress};
use sqlx::PgPool;
use store::ack::{self, ClaimedAck};
use store::conversation::RepoError;
use store::send::{self, MailboxSmtp};

use crate::outbox::{Outcome, send_capability};
use crate::send_log::{self, Kind};

/// Quand la borne horaire des accusés a été signalée (microsecondes UTC, 0 : jamais), en mémoire seulement : un afflux
/// n'écrit pas une alerte par email.
#[derive(Debug, Default)]
pub struct FloodAlert(AtomicI64);

impl FloodAlert {
    /// Faut-il le signaler ? Une fois par heure au plus.
    pub fn due(&self, now: Timestamp) -> bool {
        let (now, last) = (now.as_unix_micros(), self.0.load(Ordering::Relaxed));
        let due = last == 0 || now.saturating_sub(last) >= 3_600_000_000;
        if due {
            self.0.store(now, Ordering::Relaxed);
        }
        due
    }
}

/// De quoi faire le lien de suivi d'une demande du formulaire : l'origine publique, sans `/` final, et un jeton neuf tiré
/// d'un `SecretRng` à chaque essai (la base n'en garde que l'empreinte : le relire est impossible).
#[derive(Clone, Copy)]
pub struct TrackingLinks<'a> {
    pub origin: &'a str,
    pub tokens: &'a (dyn Fn() -> Result<TrackingToken, SecretRngError> + Sync),
}

/// Un passage : arrête ce qui ne partira plus (bail échu, trop vieux), puis un accusé à la fois, au plus
/// `OUTBOX_BATCH_MAX`. Un échec temporaire arrête le passage : le serveur est sans doute gêné, et un accusé n'a rien
/// d'urgent. `stop`, lu avant chaque accusé : l'arrêt demandé n'en commence pas d'autre.
pub async fn run_batch<S, F, C>(
    pool: &PgPool,
    signer: &dyn ReplySigner,
    prefix: &ConversationPrefix,
    links: &TrackingLinks<'_>,
    open: F,
    clock: &C,
    stop: impl Fn() -> bool,
) -> Result<(), RepoError>
where
    S: OutboundMail,
    F: Fn(&MailboxSmtp) -> Result<S, SendFailure>,
    C: Clock,
{
    let ended = ack::sweep(pool, &send_capability(), limits::ACK_MAX_AGE, clock.now()).await?;
    if ended > 0 {
        tracing::warn!(ended, "accusés de réception qui ne partiront pas");
    }
    for _ in 0..limits::OUTBOX_BATCH_MAX {
        if stop()
            || matches!(run_once(pool, signer, prefix, links, &open, clock).await?, Outcome::Idle | Outcome::Retry)
        {
            break;
        }
    }
    Ok(())
}

/// Signale, une fois par heure au plus, combien d'accusés du formulaire attendent une heure moins chargée (P3-T1d2) : un compte,
/// ni adresse ni domaine.
pub async fn report_deferred(pool: &PgPool, alert: &FloodAlert, now: Timestamp) -> Result<(), RepoError> {
    let deferred = ack::deferred(pool, now).await?;
    if deferred > 0 && alert.due(now) {
        tracing::error!(
            deferred,
            "accusés de réception du formulaire différés : borne de l'heure atteinte, un abus est possible"
        );
    }
    Ok(())
}

/// Une tentative. `open` ouvre l'expéditeur de la boîte (il lit son secret à chaque fois). Une base gênée juste après
/// l'envoi laisse la ligne finir en « résultat inconnu » au bail échu : jamais un second accusé.
pub async fn run_once<S, F>(
    pool: &PgPool,
    signer: &dyn ReplySigner,
    prefix: &ConversationPrefix,
    links: &TrackingLinks<'_>,
    open: F,
    clock: &impl Clock,
) -> Result<Outcome, RepoError>
where
    S: OutboundMail,
    F: Fn(&MailboxSmtp) -> Result<S, SendFailure>,
{
    let (cap, now) = (send_capability(), clock.now());
    let (tool, _) = store::service_settings::tool_name(pool).await?;
    let (hours, _) = store::service_settings::team_hours::team_hours(pool).await?;
    let Some(mut claimed) = ack::claim(pool, &cap, now).await? else { return Ok(Outcome::Idle) };
    // Le jeton ne vit que le temps de cet essai, dans cet email ; sans aléa, l'accusé est abandonné comme s'il ne se
    // composait pas.
    let token = if claimed.form { (links.tokens)().ok() } else { None };
    let link = token.map(|token| token.link(links.origin));
    let composed = if claimed.form && link.is_none() {
        None
    } else {
        prepare(&claimed, link.as_deref(), signer, prefix, (&tool, &hours), now)
    };
    let Some(mail) = composed else {
        tracing::warn!(outbox_id = %claimed.claimed.outbox_id, "accusé de réception abandonné : composition impossible");
        ack::finish(pool, &cap, &claimed, Some(("compose_failed", None)), now).await?;
        return Ok(Outcome::Failed);
    };
    // Jamais d'envoi sans trace. Si elle échoue, rien n'est parti : reprise plus tard, comme après une panne de réseau.
    let traced = {
        let sha = store::blobs::sha256(&mail.raw);
        ack::handed(pool, &cap, &claimed, token.as_ref(), &sha, mail.raw.len(), now).await
    };
    let opened = traced
        .map_err(|error| {
            tracing::error!(%error, outbox_id = %claimed.claimed.outbox_id, "trace de remise non écrite : accusé non envoyé, nouvel essai plus tard");
            SendFailure::Network
        })
        .and_then(|()| open(&claimed.mailbox));
    let (id, attempts) = (&claimed.claimed.outbox_id, claimed.claimed.attempts);
    let sent = send_log::deliver(Kind::Ack, id, attempts, opened, &mail).await;
    // L'envoi peut durer des minutes : l'issue et la reprise partent de sa fin.
    let now = clock.now();
    let Err(failure) = sent else {
        ack::finish(pool, &cap, &claimed, None, now).await?;
        return Ok(Outcome::Sent);
    };
    let code = failure.error_code();
    let retry = if matches!(failure, SendFailure::Auth { .. }) {
        // Le rythme est celui de la boîte, comme pour les réponses ; l'accusé attend au plus `ACK_MAX_AGE`.
        let others = send::refusal(pool, &claimed.mailbox.address, Some(&claimed.claimed.outbox_id), now).await?;
        claimed.claimed.attempts = claimed.claimed.attempts.max(others.map_or(1, |others| others.tries + 1));
        failure.reply_retry_after(claimed.claimed.attempts, std::time::Duration::ZERO)
    } else {
        failure.retry_after(claimed.claimed.attempts)
    };
    ack::finish(pool, &cap, &claimed, Some((&code, retry)), now).await?;
    if matches!(failure, SendFailure::Auth { .. }) {
        crate::outbox::password_refused(pool, &claimed.mailbox.address, failure, now).await?;
    }
    Ok(if retry.is_some() { Outcome::Retry } else { Outcome::Failed })
}

/// Le courriel à envoyer ; `None` si une donnée de la base ne se relit pas. Langue de la demande, sinon celle
/// réglée pour une langue inconnue.
fn prepare(
    ack: &ClaimedAck,
    tracking_link: Option<&str>,
    signer: &dyn ReplySigner,
    prefix: &ConversationPrefix,
    (tool, hours): (&ToolName, &(TeamHours, TimeZone)),
    now: Timestamp,
) -> Option<OutgoingMail> {
    let from = EmailAddress::parse(&ack.mailbox.address).ok()?;
    let to = EmailAddress::parse(&ack.to).ok()?;
    let outgoing = OutgoingAck {
        mailbox: &from,
        reply_domain: &ack.mailbox.reply_domain,
        reply_address: if ack.mailbox.plus_addressing { ReplyAddress::Signed } else { ReplyAddress::Mailbox },
        conversation: &ConversationId::parse(&ack.conversation_id).ok()?,
        number: &ConversationNumber::new(ack.number).ok()?.to_text(prefix),
        to: &to,
        outbox_id: &ack.claimed.outbox_id,
        in_reply_to: ack.in_reply_to.as_deref(),
        references: &ack.references,
        tracking_link,
        locale: &Locale::parse(ack.language.as_deref().unwrap_or(DEFAULT_LOCALE)).ok()?,
        now,
        tool,
        hours,
    };
    let raw = compose(&outgoing, signer).ok()?.raw;
    Some(OutgoingMail { from, to, raw })
}
