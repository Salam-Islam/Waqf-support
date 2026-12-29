//! Email canari (P2-T17) : à rythme fixe, chaque boîte activée s'envoie une sonde, et la tâche dit si la dernière sonde
//! qui a eu le temps de revenir est revenue. C'est la preuve de bout en bout que rien ne se perd : envoi, boîte, relève,
//! traitement et base sont traversés par un vrai email.
//!
//! La sonde ne passe pas par l'outbox, exprès : elle est inscrite en base AVANT l'envoi, et un envoi qui échoue ou se
//! perd laisse une sonde « jamais vue », ce qui est exactement ce que le canari doit signaler. Aucune relance, aucun
//! doublon possible (un jeton par sonde). Les journaux ne citent que l'identifiant de la boîte.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use domain::EmailAddress;
use domain::canary::{ProbeToken, due};
use domain::limits::CANARY_POLL_INTERVAL;
use domain::ports::{Clock, OutboundMail, OutgoingMail, SecretRngError, SendFailure};
use domain::timestamp::Timestamp;
use sqlx::PgPool;
use store::conversation::RepoError;
use store::send::MailboxSmtp;

use crate::pass_log::{self, Task};
use crate::reception::Pause;

#[derive(Debug, thiserror::Error)]
pub enum CanaryError {
    #[error(transparent)]
    Store(#[from] RepoError),
    #[error(transparent)]
    Rng(#[from] SecretRngError),
}

/// Bilan d'un passage.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pass {
    /// Sondes remises au serveur d'envoi.
    pub sent: u32,
    /// Sondes inscrites mais pas parties (secret refusé, serveur injoignable ou qui refuse) : elles seront « perdues ».
    pub send_failed: u32,
    /// Sondes dues mais pas inscrites (aléa ou base en panne) : rien ne dira qu'elles manquent, le canari est en panne.
    pub unrecorded: u32,
    /// Boîtes dont la dernière sonde qui a eu son délai n'est pas revenue.
    pub lost: u32,
    pub purged: u64,
}

impl Pass {
    /// Le canari lui-même ne tient plus sa promesse : une sonde due n'a pas pu être inscrite.
    pub fn broken(&self) -> bool {
        self.unrecorded > 0
    }
}

/// Un passage : purge des vieilles sondes, verdict de chaque boîte activée, envoi d'une sonde à celles dont c'est
/// l'heure. `tokens` tire un jeton neuf d'un `SecretRng` ; `open` ouvre l'expéditeur d'une boîte (secret relu à chaque
/// envoi). La panne d'une boîte n'empêche ni le verdict ni la sonde des autres. L'heure est relue avant chaque sonde :
/// un envoi lent ne vieillit pas la sonde de la boîte suivante.
pub async fn pass<S, F, T, C>(pool: &PgPool, open: F, mut tokens: T, clock: &C) -> Result<Pass, CanaryError>
where
    S: OutboundMail,
    F: Fn(&MailboxSmtp) -> Result<S, SendFailure>,
    T: FnMut() -> Result<ProbeToken, SecretRngError>,
    C: Clock,
{
    let start = clock.now();
    let mut done = Pass { purged: store::canary::purge(pool, start).await?, ..Pass::default() };
    // Borné : `watched` rend au plus `MAX_MAILBOXES` boîtes.
    for watched in store::canary::watched(pool, start).await? {
        if watched.lost {
            done.lost += 1;
        }
        if !due(watched.last_sent, start) {
            continue;
        }
        match probe(pool, &open, &mut tokens, &watched, clock.now()).await {
            Ok(Ok(())) => done.sent += 1,
            Ok(Err(code)) => {
                tracing::warn!(mailbox = %watched.mailbox, code, "sonde du canari non envoyée : elle comptera comme perdue");
                done.send_failed += 1;
            }
            Err(error) => {
                tracing::error!(mailbox = %watched.mailbox, %error, "sonde du canari non inscrite : canari en panne");
                done.unrecorded += 1;
            }
        }
    }
    Ok(done)
}

/// Inscrit puis envoie la sonde d'une boîte. Erreur : la sonde n'a pas pu être inscrite. Sinon, l'issue de l'envoi.
async fn probe<S, F, T>(
    pool: &PgPool,
    open: &F,
    tokens: &mut T,
    watched: &store::canary::Watched,
    now: Timestamp,
) -> Result<Result<(), String>, CanaryError>
where
    S: OutboundMail,
    F: Fn(&MailboxSmtp) -> Result<S, SendFailure>,
    T: FnMut() -> Result<ProbeToken, SecretRngError>,
{
    let token = tokens()?;
    let id = store::canary::record_sent(pool, watched.mailbox, &token, now).await?;
    if crate::outbox::password_held(pool, &watched.smtp.address, now).await? {
        return Ok(Err(crate::outbox::PASSWORD_HELD.to_owned()));
    }
    Ok(send(open, &watched.smtp, &id, &token, now).await)
}

/// Compose et remet la sonde ; en cas d'échec, le code sans donnée personnelle (comme `outbox.send_error`).
async fn send<S, F>(open: &F, smtp: &MailboxSmtp, probe: &str, token: &ProbeToken, now: Timestamp) -> Result<(), String>
where
    S: OutboundMail,
    F: Fn(&MailboxSmtp) -> Result<S, SendFailure>,
{
    let mailbox = EmailAddress::parse(&smtp.address).map_err(|_| "compose_failed".to_owned())?;
    let composed = mail::compose::probe(&mailbox, &smtp.reply_domain, probe, token, now)
        .map_err(|_| "compose_failed".to_owned())?;
    let sender = open(smtp).map_err(|failure| failure.error_code())?;
    let mail = OutgoingMail { from: mailbox.clone(), to: mailbox, raw: composed.raw };
    sender.send(&mail).await.map_err(|failure| failure.error_code())
}

/// Faut-il écrire l'alerte au journal ? À la première perte, à chaque changement du nombre de boîtes en perte, puis à
/// chaque nouvelle sonde envoyée tant que la perte dure (un rappel par période, pas une ligne par minute).
pub fn should_alert(now: &Pass, previous_lost: u32) -> bool {
    now.lost > 0 && (now.lost != previous_lost || now.sent + now.send_failed > 0)
}

/// Le canari vient-il de redevenir sain ? (une ligne d'information au journal)
pub fn recovered(now: &Pass, previous_lost: u32) -> bool {
    previous_lost > 0 && now.lost == 0
}

/// Nom rendu par la sonde interne `/tasksz` quand au moins une boîte a perdu sa sonde.
pub const LOST: &str = "canari_perdu";
/// Nom rendu quand le canari lui-même est en panne : passage impossible (base) ou sonde due non inscrite.
pub const BROKEN: &str = "canari_en_panne";

/// Dernier verdict publié par la tâche : nombre de boîtes en perte, et panne du canari lui-même. En mémoire seulement ;
/// si la tâche meurt ou se bloque, c'est son battement qui se tait.
#[derive(Debug, Default)]
pub struct Verdict {
    lost: AtomicU32,
    broken: AtomicBool,
}

impl Verdict {
    pub fn set(&self, lost: u32, broken: bool) {
        self.lost.store(lost, Ordering::Relaxed);
        self.broken.store(broken, Ordering::Relaxed);
    }

    /// Passage impossible : le nombre de boîtes en perte reste le dernier connu.
    pub fn set_broken(&self) {
        self.broken.store(true, Ordering::Relaxed);
    }

    pub fn lost(&self) -> u32 {
        self.lost.load(Ordering::Relaxed)
    }

    pub fn broken(&self) -> bool {
        self.broken.load(Ordering::Relaxed)
    }
}

/// La tâche du canari, tant que `on` : un passage, le verdict publié, une pause de `CANARY_POLL_INTERVAL`, jusqu'à l'arrêt. Un passage
/// impossible (base en panne) est journalisé et publié comme une panne du canari.
pub async fn run<O, S, F, T, C, P>(
    pool: &PgPool,
    on: O,
    open: F,
    mut tokens: T,
    clock: &C,
    verdict: &Verdict,
    pause: &mut P,
) where
    O: Fn() -> bool,
    S: OutboundMail,
    F: Fn(&MailboxSmtp) -> Result<S, SendFailure>,
    T: FnMut() -> Result<ProbeToken, SecretRngError>,
    C: Clock,
    P: Pause,
{
    loop {
        if !on() {
            // Éteint à l'écran (P2-T37b) : plus rien à surveiller.
            verdict.set(0, false);
            if !pause.pause(CANARY_POLL_INTERVAL).await {
                return;
            }
            continue;
        }
        let (timed, done) = pass_log::watch(Task::Canary, pass(pool, &open, &mut tokens, clock)).await;
        match done {
            Ok(done) => {
                if should_alert(&done, verdict.lost()) {
                    tracing::error!(
                        mailboxes = done.lost,
                        "canari perdu : un email envoyé au support n'est pas revenu dans le délai (envoi, boîte, relève ou traitement)"
                    );
                }
                if recovered(&done, verdict.lost()) {
                    tracing::info!("canari revenu : la dernière sonde de chaque boîte est arrivée");
                }
                verdict.set(done.lost, done.broken());
                timed.done(u64::from(done.sent));
            }
            Err(error) => {
                tracing::error!(%error, "canari en panne : passage impossible, nouvel essai");
                verdict.set_broken();
                timed.failed(0);
            }
        }
        if !pause.pause(CANARY_POLL_INTERVAL).await {
            return;
        }
    }
}
