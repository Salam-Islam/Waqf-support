//! Actions d'une macro insérée (P1-T12e3, décision du propriétaire du 16 déc. 2026) : exécutées quand le travailleur
//! d'envoi a noté la réponse « envoyée » (donc après le délai d'annulation), au nom de son auteur et avec les droits de son compte
//! à cet instant. Étiquettes, puis assignation, puis statut (une demande résolue garde ses étiquettes). Chaque action
//! passe par la même commande qu'à l'écran et s'inscrit au journal de la demande ; une action devenue impossible
//! (compte désactivé, étiquette archivée, agent indisponible, demande déjà résolue) est sautée sans bloquer l'email.
//! La ligne est prise avant les commandes : une panne au milieu perd au pire les actions restantes, jamais ne les double.

use std::time::Duration;

use domain::conversation::DomainError;
use domain::decide::{Command, State, decide};
use domain::response_actions::{MacroAssign, MacroStatus};
use domain::{ConversationId, Timestamp};
use sqlx::PgPool;
use store::conversation::{Change, PgRepo, RepoError};
use store::reply::take_actions;

/// Exécute une fois les actions jointes à la réponse `message`, s'il y en a.
pub async fn apply(pool: &PgPool, message: &str, now: Timestamp) -> Result<(), RepoError> {
    let Some(taken) = take_actions(pool, message, now).await? else { return Ok(()) };
    let principal = {
        let mut conn = pool.acquire().await?;
        authn::for_queued_actions(&mut conn, taken.author).await?
    };
    let Some(actor) = principal else {
        tracing::warn!("actions de macro sautées : compte de l'auteur indisponible");
        return Ok(());
    };
    let actions = &taken.actions;
    let mut commands = Vec::new();
    for tag in actions.tags() {
        commands.push(Kind::Tag(*tag));
    }
    match actions.assign() {
        Some(MacroAssign::Me) => commands.push(Kind::Assign(taken.author)),
        Some(MacroAssign::Agent(agent)) => commands.push(Kind::Assign(agent)),
        None => {}
    }
    match actions.status() {
        Some(MacroStatus::Resolve) => commands.push(Kind::Resolve),
        Some(MacroStatus::Snooze { secs }) => commands.push(Kind::Snooze(secs)),
        None => {}
    }
    let repo = PgRepo::new(pool.clone());
    for kind in commands {
        // Une écriture concurrente (message reçu, collègue) : un seul nouvel essai sur la version relue.
        for _ in 0..2 {
            // Une capacité par commande : elle ne sert qu'une fois.
            let Ok(cap) = actor.can_assign() else {
                tracing::warn!("actions de macro sautées : rôle de l'auteur sans droit de tri");
                return Ok(());
            };
            let command = match kind {
                Kind::Tag(tag) => Command::Tag { cap, tag },
                Kind::Assign(agent) => Command::Assign { cap, agent },
                Kind::Resolve => Command::Resolve { cap },
                Kind::Snooze(secs) => match now.checked_add(Duration::from_secs(secs)) {
                    Ok(until) => Command::Snooze { cap, until },
                    Err(_) => break,
                },
            };
            match run(&repo, taken.conversation, command, now).await? {
                Ran::Stale => {}
                Ran::Done => break,
            }
        }
    }
    Ok(())
}

#[derive(Debug)]
enum Ran {
    Done,
    Stale,
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    Tag(domain::TagId),
    Assign(domain::AgentId),
    Resolve,
    Snooze(u64),
}

/// Une commande sur la version courante ; refusée sans effet (déjà fait, transition impossible, étiquette ou agent
/// indisponible) : sautée et notée, sans contenu.
async fn run(repo: &PgRepo, id: ConversationId, command: Command, now: Timestamp) -> Result<Ran, RepoError> {
    let Some(conversation) = repo.load(id).await? else { return Ok(Ran::Done) };
    let decided = match decide(&State::Opened(Box::new(conversation)), command, now) {
        Ok(decided) => decided,
        Err(DomainError::NoChange | DomainError::InvalidTransition | DomainError::TooManyTags) => {
            tracing::info!("action de macro sans effet, sautée");
            return Ok(Ran::Done);
        }
        Err(error) => return Err(RepoError::Domain(error)),
    };
    match repo.commit(Change { decided: &decided, now, outbox: &[], audit: None }).await {
        Ok(_) => Ok(Ran::Done),
        Err(RepoError::StaleVersion) => Ok(Ran::Stale),
        Err(RepoError::TagUnavailable | RepoError::AssigneeUnavailable) => {
            tracing::info!("action de macro devenue impossible, sautée");
            Ok(Ran::Done)
        }
        Err(error) => Err(error),
    }
}
