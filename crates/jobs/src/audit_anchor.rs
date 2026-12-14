//! Empreinte de l'audit hors serveur (P2-T18) : une fois par jour, le numéro et l'empreinte de la dernière ligne du
//! journal d'audit partent par email vers une adresse que le serveur ne peut pas réécrire. Si quelqu'un retouche ou
//! raccourcit ensuite le journal, il ne correspond plus aux emails reçus.
//!
//! Le journal se lit avec le rôle `app_ro` (pool `ro`) : l'application n'a pas ce droit avec son rôle d'écriture, et
//! n'en reçoit aucun de plus. L'envoi ne passe pas par l'outbox : l'empreinte n'est inscrite au relevé qu'après un
//! envoi réussi, un envoi raté est retenté au passage suivant, et un doublon est sans effet.

use domain::EmailAddress;
use domain::limits::AUDIT_ANCHOR_PERIOD;
use domain::ports::{Clock, OutboundMail, OutgoingMail, SendFailure};
use domain::timestamp::Timestamp;
use sqlx::PgPool;
use store::audit_anchor::Head;
use store::conversation::RepoError;
use store::send::MailboxSmtp;

/// Bilan d'un passage.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pass {
    /// Empreintes du relevé que le journal ne porte pas à l'identique : journal retouché, ou relevé faussé. Zéro ne
    /// prouve pas que le journal est intact : seule la comparaison avec les emails reçus le dit.
    pub missing: u32,
    pub sent: bool,
    /// Un envoi était dû et n'est pas parti (aucune boîte activée, secret refusé, serveur injoignable ou qui refuse).
    pub send_failed: bool,
}

/// Faut-il envoyer ? Sans envoi précédent, ou une période entière après le dernier.
pub fn due(last_sent: Option<Timestamp>, now: Timestamp) -> bool {
    last_sent.is_none_or(|last| now.duration_since(last).is_some_and(|elapsed| elapsed >= AUDIT_ANCHOR_PERIOD))
}

/// Un passage : contrôle des empreintes déjà parties, puis envoi de la tête du journal s'il est dû.
pub async fn pass<S, F, C>(rw: &PgPool, ro: &PgPool, open: F, to: &EmailAddress, clock: &C) -> Result<Pass, RepoError>
where
    S: OutboundMail,
    F: Fn(&MailboxSmtp) -> Result<S, SendFailure>,
    C: Clock,
{
    let now = clock.now();
    let mut done = Pass { missing: store::audit_anchor::missing(ro).await?, ..Pass::default() };
    if !due(store::audit_anchor::last_sent(rw, now).await?, now) {
        return Ok(done);
    }
    let Some(head) = store::audit_anchor::head(ro).await? else { return Ok(done) };
    // L'empreinte part par la première boîte activée.
    let sender = store::canary::watched(rw, now).await?.into_iter().next().map(|watched| watched.smtp);
    match send(&open, sender.as_ref(), to, &head, now).await {
        Ok(()) => {
            if let Err(error) = store::audit_anchor::record(rw, &head, now).await {
                tracing::error!(%error, "empreinte d'audit partie mais non inscrite : elle repartira au passage suivant");
                return Err(error);
            }
            done.sent = true;
        }
        Err(code) => {
            tracing::warn!(code, "empreinte d'audit non envoyée : nouvel essai au passage suivant");
            done.send_failed = true;
        }
    }
    Ok(done)
}

/// Compose et remet l'email ; en cas d'échec, un code sans donnée personnelle.
async fn send<S, F>(
    open: &F,
    smtp: Option<&MailboxSmtp>,
    to: &EmailAddress,
    head: &Head,
    now: Timestamp,
) -> Result<(), String>
where
    S: OutboundMail,
    F: Fn(&MailboxSmtp) -> Result<S, SendFailure>,
{
    let smtp = smtp.ok_or_else(|| "no_mailbox".to_owned())?;
    let mailbox = EmailAddress::parse(&smtp.address).map_err(|_| "compose_failed".to_owned())?;
    let composed = mail::compose::audit_anchor(&mailbox, &smtp.reply_domain, to, head.seq, &head.hash, now)
        .map_err(|_| "compose_failed".to_owned())?;
    let sender = open(smtp).map_err(|failure| failure.error_code())?;
    let mail = OutgoingMail { from: mailbox, to: to.clone(), raw: composed.raw };
    sender.send(&mail).await.map_err(|failure| failure.error_code())
}
