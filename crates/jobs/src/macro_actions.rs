//! Actions d'une macro insérée (P1-T12e3, décision du propriétaire du 16 déc. 2026) : exécutées quand le travailleur
//! d'envoi a noté la réponse « envoyée » (donc après le délai d'annulation), au nom de son auteur et avec les droits de son compte
//! à cet instant. Étiquettes, puis assignation, puis statut (une demande résolue garde ses étiquettes). Chaque action
//! passe par la même commande qu'à l'écran et s'inscrit au journal de la demande ; une action devenue impossible
//! (compte désactivé, étiquette archivée, agent indisponible, demande déjà résolue) est sautée sans bloquer l'email. Le
//! statut est sauté aussi quand le client a écrit (même rangé en indésirable), ou qu'un agent a choisi un statut, depuis la mise en file.
//! La ligne est prise avant les commandes : une panne au milieu perd au pire les actions restantes, jamais ne les double.
//! Une réponse partie dont la ligne n'a pas été prise (travailleur arrêté, envoi confirmé par « Envoyés ») est reprise par
//! `catch_up`. Une assignation faite, ou une étiquette retirée, depuis la mise en file n'est pas défaite.

use std::time::Duration;

use domain::conversation::DomainError;
use domain::decide::{Command, State, decide};
use domain::response_actions::{MacroAssign, MacroStatus};
use domain::{ConversationId, MessageId, Timestamp};
use sqlx::PgPool;
use store::conversation::{Change, PgRepo, RepoError};
use store::reply::{assigned_since, take_actions, untagged_since, waiting_actions};

/// Reprend les actions des réponses parties qui ne les ont pas encore exécutées (`store::reply::waiting_actions`). Une ligne
/// gênée n'empêche pas les autres ; une panne de la base arrête le passage.
pub async fn catch_up(pool: &PgPool, now: Timestamp) -> Result<(), RepoError> {
    for message in waiting_actions(pool, now).await? {
        match apply(pool, &message, now).await {
            Err(error) if error.is_outage() => return Err(error),
            Err(error) => tracing::warn!(%error, "actions de macro non exécutées"),
            Ok(()) => {}
        }
    }
    Ok(())
}

/// Exécute une fois les actions jointes à la réponse `message`, s'il y en a.
pub async fn apply(pool: &PgPool, message: &str, now: Timestamp) -> Result<(), RepoError> {
    // Prise et lecture du compte ensemble : si le compte ne se lit pas, la ligne reste à prendre par `catch_up`.
    let mut tx = pool.begin().await?;
    let taken = match take_actions(&mut tx, message, now).await {
        Ok(Some(taken)) => taken,
        Ok(None) => return Ok(()),
        Err(error) => {
            // Forme illisible : close, elle ne se lira jamais.
            if matches!(error, RepoError::Corrupt) {
                tx.commit().await?;
            }
            return Err(error);
        }
    };
    let reply = MessageId::parse(message).map_err(|_| RepoError::Corrupt)?;
    let principal = authn::for_queued_actions(&mut tx, taken.author).await?;
    tx.commit().await?;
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
            match run(pool, &repo, taken.conversation, &reply, command, now).await? {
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
async fn run(
    pool: &PgPool,
    repo: &PgRepo,
    id: ConversationId,
    reply: &MessageId,
    command: Command,
    now: Timestamp,
) -> Result<Ran, RepoError> {
    let changes_status = matches!(command, Command::Resolve { .. } | Command::Snooze { .. });
    let assigns = matches!(command, Command::Assign { .. });
    let tag = if let Command::Tag { tag, .. } = &command { Some(*tag) } else { None };
    let Some(conversation) = repo.load(id).await? else { return Ok(Ran::Done) };
    // Lu après la version : une assignation entrée depuis rend l'écriture périmée, et l'essai suivant la voit.
    if assigns && assigned_since(pool, id, reply).await? {
        tracing::info!("assignation de macro sautée : la demande a été assignée depuis");
        return Ok(Ran::Done);
    }
    if let Some(tag) = tag
        && untagged_since(pool, id, reply, tag).await?
    {
        tracing::info!("étiquette de macro sautée : retirée depuis");
        return Ok(Ran::Done);
    }
    let decided = match decide(&State::Opened(Box::new(conversation)), command, now) {
        Ok(decided) => decided,
        Err(DomainError::NoChange | DomainError::InvalidTransition | DomainError::TooManyTags) => {
            tracing::info!("action de macro sans effet, sautée");
            return Ok(Ran::Done);
        }
        Err(error) => return Err(RepoError::Domain(error)),
    };
    let change = Change { decided: &decided, now, outbox: &[], audit: None };
    let written =
        if changes_status { repo.commit_after_reply(change, reply).await } else { repo.commit(change).await.map(Some) };
    match written {
        Ok(Some(_)) => Ok(Ran::Done),
        Ok(None) => {
            tracing::info!("statut de macro sauté : dépassé depuis la mise en file");
            Ok(Ran::Done)
        }
        Err(RepoError::StaleVersion) => Ok(Ran::Stale),
        Err(RepoError::TagUnavailable | RepoError::AssigneeUnavailable) => {
            tracing::info!("action de macro devenue impossible, sautée");
            Ok(Ran::Done)
        }
        Err(error) => Err(error),
    }
}
