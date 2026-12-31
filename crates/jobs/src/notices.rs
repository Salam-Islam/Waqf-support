//! Travailleur des annonces par email (P5-T14e, SECURITY §4 G5, SPEC F-AUTH-6, EMAIL §4.5) : réserve une annonce
//! (`store::notices::claim`), compose l'email dans la langue de la personne qui lit (`mail::notice`), l'envoie par la
//! première boîte activée, puis note l'issue. Chaque passage commence par un balayage (`store::notices::sweep`) dont
//! le compte est journalisé en alerte. Sans boîte activée, rien n'est réservé : les annonces attendent. Entre les deux, les résumés quotidiens dont l'heure est venue sont écrits
//! (`store::notices::gather`, P2-T12d). Ni l'adresse ni le contenu ne sont journalisés.

use domain::limits;
use domain::notice::Notice;
use domain::ports::{Clock, OutboundMail, OutgoingMail, SendFailure};
use domain::timestamp::Timestamp;
use domain::tool_name::ToolName;
use domain::{ConversationNumber, ConversationPrefix, EmailAddress, Locale};
use mail::compose::DEFAULT_LOCALE;
use mail::notice::{About, Digest, OutgoingNotice, compose};
use sqlx::PgPool;
use store::conversation::RepoError;
use store::notices::{self, ClaimedNotice};
use store::send::{MailboxSmtp, Refusal};

use crate::outbox::Outcome;
use crate::send_log::{self, Kind};

/// Un passage : une annonce à la fois, jusqu'à `OUTBOX_BATCH_MAX` ou jusqu'à ce qu'il n'y ait plus rien à envoyer.
/// Rend le nombre d'annonces prises en main, quelle qu'en soit l'issue, et l'erreur qui a interrompu le passage.
/// `prefix` : celui des numéros de demande (`WS`), pour le lien d'une mention ou d'une assignation. `stop`, lu avant
/// chaque annonce : l'arrêt demandé n'en commence pas d'autre.
pub async fn run_batch<S, F, C>(
    pool: &PgPool,
    origin: &str,
    prefix: &ConversationPrefix,
    open: F,
    clock: &C,
    stop: impl Fn() -> bool,
) -> (u64, Result<(), RepoError>)
where
    S: OutboundMail,
    F: Fn(&MailboxSmtp) -> Result<S, SendFailure>,
    C: Clock,
{
    // Ce qui ne partira pas se voit : une annonce G5 abandonnée est une alerte (des nombres, aucune donnée personnelle).
    let swept = match notices::sweep(pool, &crate::outbox::send_capability(), clock.now()).await {
        Ok(swept) => swept,
        Err(error) => return (0, Err(error)),
    };
    if swept.alert() {
        tracing::warn!(
            lost = swept.lost,
            exhausted = swept.exhausted,
            stale = swept.stale,
            ineligible = swept.ineligible,
            "annonces qui ne partiront pas"
        );
    }
    if swept.outdated > 0 {
        tracing::info!(outdated = swept.outdated, "avis de demande devenus inutiles avant de partir");
    }
    // Un résumé qui ne s'écrit pas ne retient pas les alertes de sécurité : l'erreur est rendue à la fin du passage.
    let digests = write_digests(pool, clock, &stop).await;
    let mut handled = 0;
    for _ in 0..limits::OUTBOX_BATCH_MAX {
        if stop() {
            break;
        }
        match run_once(pool, origin, prefix, &open, clock.now()).await {
            Ok(Outcome::Idle) => break,
            Ok(_) => handled += 1,
            Err(error) => return (handled, Err(error)),
        }
    }
    (handled, digests)
}

/// La boîte qui peut envoyer maintenant, et le refus passé de son mot de passe. `None` : aucune boîte activée, ou un mot de
/// passe déjà refusé, à une réponse ou à une annonce ; personne n'essaie avant l'heure prévue.
async fn usable(pool: &PgPool, now: Timestamp) -> Result<Option<(MailboxSmtp, Option<Refusal>)>, RepoError> {
    let Some(mailbox) = notices::sender(pool).await? else { return Ok(None) };
    let refusal = store::send::refusal(pool, &mailbox.address, None, now).await?;
    Ok((!refusal.as_ref().is_some_and(|refusal| refusal.waiting)).then_some((mailbox, refusal)))
}

/// Écrit les résumés quotidiens dont l'heure est venue (P2-T12d), si une boîte peut les envoyer : leur contenu est fixé ici.
async fn write_digests<C: Clock>(pool: &PgPool, clock: &C, stop: impl Fn() -> bool) -> Result<(), RepoError> {
    if usable(pool, clock.now()).await?.is_none() {
        return Ok(());
    }
    for _ in 0..limits::DIGEST_BATCH_MAX {
        if stop() || !notices::gather(pool, &crate::outbox::send_capability(), clock.now()).await? {
            break;
        }
    }
    Ok(())
}

/// Une tentative. `open` ouvre l'expéditeur de la boîte (il lit son secret à chaque fois).
pub async fn run_once<S, F>(
    pool: &PgPool,
    origin: &str,
    prefix: &ConversationPrefix,
    open: F,
    now: Timestamp,
) -> Result<Outcome, RepoError>
where
    S: OutboundMail,
    F: Fn(&MailboxSmtp) -> Result<S, SendFailure>,
{
    let cap = crate::outbox::send_capability();
    let Some((mailbox, refusal)) = usable(pool, now).await? else { return Ok(Outcome::Idle) };
    let (tool, _) = store::service_settings::tool_name(pool).await?;
    let Some(claimed) = notices::claim(pool, &cap, now).await? else { return Ok(Outcome::Idle) };
    let mail = match prepare(&mailbox, &claimed, origin, prefix, &tool, now) {
        Ok(mail) => mail,
        Err(code) => {
            tracing::warn!(code, outbox_id = claimed.outbox_id, "annonce abandonnée avant l'envoi");
            notices::finish_failed(pool, &cap, &claimed, code, None, now).await?;
            return Ok(Outcome::Failed);
        }
    };
    let result = send_log::deliver(Kind::Notice, &claimed.outbox_id, claimed.attempts, open(&mailbox), &mail).await;
    let failure = match result {
        // Le vrai expéditeur ne se connecte que dans `send` : une boîte injoignable sort de là, pas de `open`.
        Err(failure) if failure.mailbox_down() => {
            // Rien n'est parti vers personne : l'annonce est rendue sans compter de tentative, et le passage s'arrête
            // (les suivantes trouveraient la même boîte injoignable). Son âge seul borne l'attente (`sweep`).
            let refused = matches!(failure, SendFailure::Auth { .. });
            // Mot de passe refusé : le barème des réponses, compté pour toute la boîte. Sinon, une minute.
            let tries = if refused { claimed.attempts.max(refusal.map_or(1, |refusal| refusal.tries + 1)) } else { 1 };
            let delay = failure.reply_retry_after(tries, std::time::Duration::ZERO).unwrap_or_default();
            notices::release(pool, &cap, &claimed, &failure.error_code(), delay, refused.then_some(tries), now).await?;
            if refused {
                crate::outbox::password_refused(pool, &mailbox.address, failure, now).await?;
            }
            return Ok(Outcome::Idle);
        }
        Ok(()) => {
            // Une base gênée juste après l'envoi laisse la ligne finir « résultat inconnu » au bail échu : une fausse
            // alerte au balayage, jamais un renvoi (choix de simplicité, DECISIONS).
            let recorded = notices::finish_sent(pool, &cap, &claimed, now).await?;
            if recorded {
                return Ok(Outcome::Sent);
            }
            // Le bail avait expiré et le balayage a clos la ligne : elle reste « résultat inconnu ».
            tracing::warn!(outbox_id = %claimed.outbox_id, "annonce envoyée après la fin de sa ligne : résultat inconnu");
            return Ok(Outcome::Failed);
        }
        Err(failure) => failure,
    };
    // Refus temporaire (4xx) : l'annonce attend comme pendant une panne, le barème continue à son dernier délai (P2-T40a,
    // AC-NOTIF-7 et 8) ; seul son âge le borne.
    if matches!(failure, SendFailure::Transient { .. }) {
        // `release` borne le compte rendu : la tentative suivante a toujours un délai.
        let delay = failure.retry_after(claimed.attempts).unwrap_or_default();
        notices::release(pool, &cap, &claimed, &failure.error_code(), delay, Some(claimed.attempts), now).await?;
        return Ok(Outcome::Retry);
    }
    // Refus définitif (5xx) : il peut viser l'expéditeur, donc la boîte. L'annonce attend que la boîte soit corrigée
    // (P2-T40a6) ; seule celle qui est refusée pendant que d'autres partent finit par être close.
    if matches!(failure, SendFailure::Permanent { .. }) {
        return Ok(match notices::refused(pool, &cap, &claimed, &failure.error_code(), now).await? {
            Some(true) => Outcome::Retry,
            Some(false) => {
                tracing::warn!(outbox_id = %claimed.outbox_id, "annonce abandonnée : refusée alors que d'autres emails partent");
                Outcome::Failed
            }
            None => Outcome::Failed,
        });
    }
    notices::finish_failed(pool, &cap, &claimed, &failure.error_code(), None, now).await?;
    Ok(Outcome::Failed)
}

/// Le courriel à envoyer, ou le code d'échec définitif (`outbox.send_error`).
fn prepare(
    mailbox: &MailboxSmtp,
    claimed: &ClaimedNotice,
    origin: &str,
    prefix: &ConversationPrefix,
    tool: &ToolName,
    now: Timestamp,
) -> Result<OutgoingMail, &'static str> {
    const COMPOSE: &str = "compose_failed";
    let to = EmailAddress::parse(&claimed.to).map_err(|_| "no_recipient")?;
    let from = EmailAddress::parse(&mailbox.address).map_err(|_| COMPOSE)?;
    // Les deux langues possibles sont fermées par la base (fr, ar, en) ; le français reste le repli d'une valeur inattendue.
    let locale = Locale::parse(&claimed.locale).or_else(|_| Locale::parse(DEFAULT_LOCALE)).map_err(|_| COMPOSE)?;
    // Numéro illisible : pas de lien, l'annonce n'est pas composée (`compose_failed`).
    let number = |n: i64| Some(ConversationNumber::new(u64::try_from(n).ok()?).ok()?.to_text(prefix));
    let numbers = |all: &[i64]| all.iter().copied().filter_map(number).collect::<Vec<_>>();
    let conversation = claimed.conversation.and_then(number);
    let digest = &claimed.digest;
    let [mentioned, assigned, failed] = [&digest.mentioned, &digest.assigned, &digest.failed].map(|all| numbers(all));
    let about = match (claimed.notice, conversation.as_deref()) {
        (Notice::Digest, _) => {
            About::Digest(Digest { mentioned: &mentioned, assigned: &assigned, failed: &failed, more: digest.more })
        }
        (_, Some(number)) => About::Request(number),
        (_, None) => About::Nothing,
    };
    let notice = OutgoingNotice {
        mailbox: &from,
        reply_domain: &mailbox.reply_domain,
        to: &to,
        outbox_id: &claimed.outbox_id,
        notice: claimed.notice,
        reader: claimed.reader,
        locale: &locale,
        about,
        happened: &claimed.happened,
        origin,
        now,
        tool,
    };
    let composed = compose(&notice).map_err(|_| COMPOSE)?;
    Ok(OutgoingMail { from, to, raw: composed.raw })
}
