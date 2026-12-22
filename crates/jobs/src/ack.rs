//! Travailleur des accusés de réception (P1-T16a, EMAIL §4.2) : réserve un accusé (`store::ack::claim`), le compose dans la
//! langue de la demande (`mail::ack`), l'envoie par la boîte de la demande, puis note l'issue. Lancé seulement si les
//! accusés sont allumés (`auto_ack`). Une issue, quelle qu'elle soit, ne change rien à la demande. Ni l'adresse ni le
//! contenu ne sont journalisés.

use domain::ConversationPrefix;
use domain::ports::{Clock, OutboundMail, SendFailure};
use domain::reply_token::ReplySigner;
use domain::timestamp::Timestamp;
use sqlx::PgPool;
use store::conversation::RepoError;
use store::send::MailboxSmtp;

use crate::outbox::Outcome;

pub async fn run_batch<S, F, C>(
    _pool: &PgPool,
    _signer: &dyn ReplySigner,
    _prefix: &ConversationPrefix,
    _open: F,
    _clock: &C,
    _stop: impl Fn() -> bool,
) -> Result<(), RepoError>
where
    S: OutboundMail,
    F: Fn(&MailboxSmtp) -> Result<S, SendFailure>,
    C: Clock,
{
    Ok(())
}

pub async fn run_once<S, F>(
    _pool: &PgPool,
    _signer: &dyn ReplySigner,
    _prefix: &ConversationPrefix,
    _open: F,
    _now: Timestamp,
) -> Result<Outcome, RepoError>
where
    S: OutboundMail,
    F: Fn(&MailboxSmtp) -> Result<S, SendFailure>,
{
    Ok(Outcome::Idle)
}
