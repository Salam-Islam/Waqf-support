//! Tâches à échéance : réveil des demandes reportées (P2-T4a), libération des demandes dont l'assigné ne peut plus les
//! traiter (audit du 22 déc. 2026, D-4), auto-résolution et auto-clôture (P2-T4, F-CONV-4).
//! Le domaine décide (`WakeSnoozed`, `AutoResolve`, `AutoClose`, refusées avant l'échéance) ; ici on ne fait que
//! lister les demandes candidates et écrire la décision, comme pour une action d'agent. Rien n'est envoyé.

use domain::ConversationId;
use domain::decide::{Command, State, decide};
use domain::limits;
use domain::ports::Clock;
use domain::sla::{AutoClose, AutoDelays};
use domain::timestamp::Timestamp;
use sqlx::PgPool;
use store::conversation::{Aging, Change, Due, PgRepo, RepoError};
use store::service_settings::Live;

use crate::pass_log::{self, Task};
use crate::reception::Pause;
use crate::supervise::every;

/// Bilan d'un passage.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Woken {
    pub woken: usize,
    /// Demandes que la base refuse de lire ou d'écrire pour une raison qui leur est propre (ligne incohérente, écriture
    /// refusée) : journalisées en erreur, retentées au passage suivant, sans retenir les autres.
    pub failed: usize,
}

/// Bilan d'un passage de la tâche `echeances`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Aged {
    pub resolved: usize,
    pub closed: usize,
    /// Comme `Woken::failed`.
    pub failed: usize,
}

/// Une sorte d'échéance : la commande qui l'applique et les demandes candidates.
#[derive(Debug, Clone, Copy)]
enum Deadline {
    Wake,
    /// Pas une date : l'assigné est désactivé ou observateur.
    Release,
    AutoResolve(AutoDelays),
    AutoClose(AutoDelays),
}

impl Deadline {
    fn command(self) -> Command {
        match self {
            Self::Wake => Command::WakeSnoozed,
            Self::Release => Command::ReleaseAssignee,
            Self::AutoResolve(delays) => Command::AutoResolve { delays },
            Self::AutoClose(delays) => Command::AutoClose { delays },
        }
    }

    /// Une page de candidates. Le seuil (`now` moins le délai) ne fait que présélectionner : `decide` juge.
    async fn candidates(
        self,
        repo: &PgRepo,
        now: Timestamp,
        after: Option<Due>,
        page: u16,
    ) -> Result<Vec<Due>, RepoError> {
        let (status, delay) = match self {
            Self::Wake => return repo.due_snoozed(now, after, page).await,
            Self::Release => {
                let orphaned = repo.orphaned(after.map(|due| due.id), page).await?;
                return Ok(orphaned.into_iter().map(|id| Due { id, until: now }).collect());
            }
            Self::AutoResolve(delays) => (Aging::Pending, delays.resolve_after()),
            Self::AutoClose(delays) => (Aging::Resolved, delays.close_after()),
        };
        // Avant le premier instant représentable plus le délai, aucune demande ne peut être due.
        let Ok(cutoff) = now.checked_sub(delay) else { return Ok(Vec::new()) };
        repo.due_aged(status, cutoff, after, page).await
    }
}

/// Applique l'échéance à une demande. `false` : elle n'existe plus ou n'est plus due (réveillée à la main, client qui a
/// répondu, rouverte, reportée plus loin, message du contact entré sans rouvrir).
async fn apply_one(repo: &PgRepo, id: ConversationId, now: Timestamp, kind: Deadline) -> Result<bool, RepoError> {
    let Some(conversation) = repo.load(id).await? else { return Ok(false) };
    let state = State::Opened(Box::new(conversation));
    let Ok(decided) = decide(&state, kind.command(), now) else { return Ok(false) };
    let change = Change { decided: &decided, now, outbox: &[], audit: None };
    match kind {
        Deadline::Wake | Deadline::Release => repo.commit(change).await.map(|_| true),
        // Un message du contact entré sans rouvrir depuis le début du statut l'emporte (`PgRepo::commit_aged`).
        Deadline::AutoResolve(_) | Deadline::AutoClose(_) => {
            repo.commit_aged(change).await.map(|written| written.is_some())
        }
    }
}

/// Applique les échéances passées à `now`, par pages de `page` au plus, la plus ancienne d'abord. Chaque page repart
/// après la dernière demande de la précédente : une demande qui échoue toujours ne retient donc jamais les suivantes.
/// Au plus `WAKE_PASS_PAGES_MAX` pages par passage ; le reste attend le passage suivant. Base en panne : le passage
/// s'arrête. Agent ou client qui écrit au même moment, ou verrou occupé : son écriture l'emporte (version), et si la
/// demande est encore due le passage suivant la verra.
async fn deadline_pass(repo: &PgRepo, now: Timestamp, page: u16, kind: Deadline) -> Result<Woken, RepoError> {
    paged(repo, now, page, kind, None).await
}

/// Comme `deadline_pass` ; avec `live`, la clôture relit les réglages avant chaque page et s'arrête s'ils l'éteignent.
async fn paged(
    repo: &PgRepo,
    now: Timestamp,
    page: u16,
    mut kind: Deadline,
    live: Option<(&Live, &PgPool)>,
) -> Result<Woken, RepoError> {
    let mut done = Woken::default();
    let mut after = None;
    for _ in 0..limits::WAKE_PASS_PAGES_MAX {
        if let Some((live, pool)) = live {
            let set = live.reload(pool).await?.settings;
            if set.close == AutoClose::Off {
                break;
            }
            kind = Deadline::AutoClose(set.delays);
        }
        let due = kind.candidates(repo, now, after, page).await?;
        for item in &due {
            match apply_one(repo, item.id, now, kind).await {
                Ok(true) => {
                    tracing::info!(conversation = %item.id, ?kind, "échéance appliquée");
                    done.woken += 1;
                }
                Ok(false) => {}
                Err(error) if error.is_outage() => return Err(error),
                Err(error) if matches!(error, RepoError::StaleVersion) || error.is_contention() => {}
                Err(error) => {
                    tracing::error!(%error, conversation = %item.id, ?kind, "échéance non appliquée");
                    done.failed += 1;
                }
            }
        }
        if due.len() < usize::from(page) {
            break;
        }
        after = due.last().copied();
    }
    Ok(done)
}

/// Réveille les demandes reportées dont l'échéance est passée à `now` (`deadline_pass`).
pub async fn wake_pass(repo: &PgRepo, now: Timestamp, page: u16) -> Result<Woken, RepoError> {
    deadline_pass(repo, now, page, Deadline::Wake).await
}

/// Rend à « Non assignées » les demandes encore à traiter d'un compte désactivé ou passé observateur (`deadline_pass`).
/// Une tâche plutôt que le geste de l'équipe : le nombre de demandes n'est pas borné, un message du client peut rouvrir
/// une demande résolue bien plus tard, et un compte peut aussi être fermé par une commande du serveur.
pub async fn release_pass(repo: &PgRepo, now: Timestamp, page: u16) -> Result<Woken, RepoError> {
    deadline_pass(repo, now, page, Deadline::Release).await
}

/// Résout les demandes en attente du client depuis `delays.resolve_after()`, puis, si `close` est allumée, ferme celles
/// résolues depuis `delays.close_after()` (`deadline_pass`, pour chacune).
pub async fn auto_status_pass(
    repo: &PgRepo,
    now: Timestamp,
    page: u16,
    close: AutoClose,
    delays: AutoDelays,
) -> Result<Aged, RepoError> {
    status_pass(repo, now, page, (close, delays), None).await
}

/// Comme `auto_status_pass` ; avec `live`, un « jamais » enregistré pendant le passage arrête la clôture à la page
/// suivante (`paged`) : une demande fermée ne se rouvre pas.
async fn status_pass(
    repo: &PgRepo,
    now: Timestamp,
    page: u16,
    (close, delays): (AutoClose, AutoDelays),
    live: Option<(&Live, &PgPool)>,
) -> Result<Aged, RepoError> {
    let resolved = deadline_pass(repo, now, page, Deadline::AutoResolve(delays)).await?;
    let closed = match close {
        AutoClose::On => paged(repo, now, page, Deadline::AutoClose(delays), live).await?,
        AutoClose::Off => Woken::default(),
    };
    Ok(Aged { resolved: resolved.woken, closed: closed.woken, failed: resolved.failed + closed.failed })
}

/// Tâche `reveil` : un passage de réveil puis de libération par `WAKE_POLL_INTERVAL`, jusqu'à l'arrêt. Une panne de base est journalisée et le passage suivant
/// réessaie : la tâche ne meurt pas pour cela.
pub async fn run<C: Clock, P: Pause>(repo: &PgRepo, clock: &C, pause: &mut P) {
    every(pause, limits::WAKE_POLL_INTERVAL, || async {
        let now = clock.now();
        let (timed, (handled, whole)) = pass_log::watch(Task::Wake, async {
            let woken = match wake_pass(repo, now, limits::WAKE_BATCH_MAX).await {
                Ok(done) => done.woken,
                Err(error) => {
                    tracing::warn!(%error, "réveil des demandes reportées interrompu, nouvel essai au prochain passage");
                    return (0, false);
                }
            };
            match release_pass(repo, now, limits::WAKE_BATCH_MAX).await {
                Ok(done) => (woken + done.woken, true),
                Err(error) => {
                    tracing::warn!(%error, "libération des demandes interrompue, nouvel essai au prochain passage");
                    (woken, false)
                }
            }
        })
        .await;
        if whole { timed.done(pass_log::count(handled)) } else { timed.failed(pass_log::count(handled)) }
    })
    .await;
}

/// Tâche `echeances` : un passage d'auto-résolution (et d'auto-clôture si elle est allumée), puis d'avis « délai proche »
/// (P2-T12a) et de rappels de relecture d'articles (P4-T5), par `WAKE_POLL_INTERVAL`, jusqu'à l'arrêt. Chaque passage relit les réglages (P2-T8a), et de nouveau avant chaque page de clôture ; illisibles, il ne
/// ferme rien. Une panne de base est journalisée et le passage suivant réessaie.
pub async fn run_auto_status<C: Clock, P: Pause>(repo: &PgRepo, pool: &PgPool, live: &Live, clock: &C, pause: &mut P) {
    every(pause, limits::WAKE_POLL_INTERVAL, || async {
        let pass = async {
            let set = live.reload(pool).await?.settings;
            let (now, page) = (clock.now(), limits::WAKE_BATCH_MAX);
            let done = status_pass(repo, now, page, (set.close, set.delays), Some((live, pool))).await?;
            // P2-T12a : les avis « délai proche », avec les objectifs en vigueur.
            let warned = store::notices::warn_sla(pool, &set.sla, now).await?;
            // P4-T5 : le rappel des articles à relire.
            let reminded = store::notices::queue_article_reviews(pool, now, set.reminders.articles_due(now)).await?;
            Ok::<_, RepoError>((done, warned + reminded))
        };
        let (timed, done) = pass_log::watch(Task::Deadlines, pass).await;
        match done {
            Ok((done, warned)) => timed.done(pass_log::count(done.resolved + done.closed).saturating_add(warned)),
            Err(error) => {
                tracing::warn!(%error, "échéances interrompues, nouvel essai au prochain passage");
                timed.failed(0);
            }
        }
    })
    .await;
}
