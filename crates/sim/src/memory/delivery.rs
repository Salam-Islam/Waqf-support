//! Livraison de l'outbox de `MemoryRepo` : annonces (`store::notices`, `jobs::notices`) et réponses publiques
//! (`store::reply`, `store::send`, `jobs::outbox`). Règles réécrites ici à partir d'EMAIL §4.4 et §4.5, sans appeler le
//! vrai code : `tests/postgres.rs` compare les deux ligne à ligne sur un vrai PostgreSQL.

use domain::conversation::{Actor, ConversationStatus, Trigger};
use domain::decide::{Decided, Event};
use domain::ports::SendFailure;
use domain::reply::CancelWindow;
use domain::role::Role;
use domain::{AgentId, ConversationId, MessageId, Timestamp, limits};
use store::conversation::{Change, Committed, OutboxKind, RepoError};

use super::{AgentState, MemoryRepo, Tables, UNIQUE_VIOLATION, database};

/// Une ligne d'outbox écrite : son genre, sa clé d'idempotence, ce dont elle parle, l'instant de sa mise en file et où en
/// est sa livraison (P2-T1b).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outboxed {
    pub kind: OutboxKind,
    pub key: String,
    pub subject: Subject,
    pub queued_at: Timestamp,
    pub delivery: Delivery,
    /// Son dernier essai a trouvé le mot de passe de la boîte refusé.
    pub refused: Option<Refused>,
    /// Son dernier essai a été refusé définitivement (5xx), à cette heure (annonce gardée, P2-T40a6).
    pub rejected_at: Option<Timestamp>,
    pub sent_at: Option<Timestamp>,
}

/// Mot de passe refusé : essais comptés sur la ligne, et l'heure du prochain (que toute la boîte attend).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refused {
    tries: u32,
    next: Timestamp,
}

/// Ce dont parle une ligne d'outbox. `Other` : ligne sans règle de lecteur (tests du dépôt), toujours à envoyer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subject {
    Assigned {
        agent: AgentId,
        conversation: ConversationId,
    },
    /// Annonce d'une réponse en échec définitif, à `agent` (P2-T31).
    ReplyFailed {
        agent: AgentId,
    },
    Reply(MessageId),
    Other,
}

/// Livraison d'une ligne d'outbox : réservée avec un bail, envoyée, rendue pour plus tard, abandonnée avant tout envoi,
/// ou close. Une ligne réservée dont le bail expire n'est jamais renvoyée : elle finit « résultat inconnu », avec une
/// alerte (annonce) ou devant l'équipe (réponse).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    Queued {
        attempts: u32,
        not_before: Timestamp,
    },
    /// `not_before` : l'heure où elle était prête, qui garde sa place dans la file.
    Claimed {
        attempts: u32,
        not_before: Timestamp,
        lease_until: Timestamp,
    },
    Sent,
    Cancelled,
    Dead(DeadReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeadReason {
    Permanent,
    Exhausted,
    Unknown,
}

/// Une ligne réservée : sa clé et le numéro de la tentative (pour ne clore que sa propre réservation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub key: String,
    pub attempts: u32,
}

/// Ce qu'un balayage des annonces a clos (`lost`, bail échu) ou abandonné (trop ancienne, lecteur qui n'a plus à la
/// recevoir), comme `store::notices::Swept`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Swept {
    pub lost: u32,
    pub stale: u32,
    pub ineligible: u32,
}

/// Une réponse publique et où elle en est (`messages.delivery`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reply {
    pub conversation: ConversationId,
    pub author: AgentId,
    pub state: ReplyState,
    /// Place de sa mise en file dans le journal : ce qui la suit est entré depuis.
    queued_event: usize,
    /// Place de sa dernière mise en file, renvoi compris.
    last_queued: usize,
    /// Fin du délai d'annulation.
    due: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplyState {
    Queued,
    Sent,
    Failed,
    Cancelled,
}

/// Délai de relance après `attempts` essais ; `None` : c'était le dernier.
fn backoff(attempts: u32) -> Option<u64> {
    let index = usize::try_from(attempts.saturating_sub(1)).unwrap_or(usize::MAX);
    limits::OUTBOX_BACKOFF_SECS.get(index).copied()
}

fn after(now: Timestamp, secs: u64) -> Result<Timestamp, RepoError> {
    now.checked_add(std::time::Duration::from_secs(secs)).map_err(|_| RepoError::Corrupt)
}

/// La boîte d'envoi elle-même est inutilisable : rien n'est parti vers personne.
fn unreachable(failure: SendFailure) -> bool {
    failure.mailbox_down()
}

/// Où en est la ligne après cet échec (le mot de passe refusé a sa règle, `after_refusal`). Annonce : une boîte inutilisable (421 compris) la rend sans compter l'essai, un autre refus temporaire la fait attendre au dernier délai du barème, sans fin (P2-T40a). Réponse : l'essai
/// compte, mais une boîte inutilisable (injoignable, 421, chiffrement refusé) la fait attendre jusqu'à
/// `OUTBOX_HOLD_MAX`.
fn after_failure(item: &Outboxed, attempts: u32, failure: SendFailure, now: Timestamp) -> Result<Delivery, RepoError> {
    let first = limits::OUTBOX_BACKOFF_SECS.first().copied().unwrap_or_default();
    let last = limits::OUTBOX_BACKOFF_SECS.last().copied().unwrap_or_default();
    if item.kind == OutboxKind::NotifyAgent && unreachable(failure) {
        return Ok(Delivery::Queued { attempts: attempts.saturating_sub(1), not_before: after(now, first)? });
    }
    let dead = match failure {
        SendFailure::Permanent { .. } => return Ok(Delivery::Dead(DeadReason::Permanent)),
        SendFailure::Unknown => return Ok(Delivery::Dead(DeadReason::Unknown)),
        _ => Delivery::Dead(DeadReason::Exhausted),
    };
    if item.kind == OutboxKind::NotifyAgent {
        let kept = attempts.min(limits::OUTBOX_MAX_ATTEMPTS.saturating_sub(2));
        return Ok(Delivery::Queued { attempts: kept, not_before: after(now, backoff(attempts).unwrap_or(last))? });
    }
    if let Some(delay) = backoff(attempts) {
        return Ok(Delivery::Queued { attempts, not_before: after(now, delay)? });
    }
    let waited = now.duration_since(item.queued_at).unwrap_or_default();
    let held = unreachable(failure) && waited < limits::OUTBOX_HOLD_MAX;
    // La ligne attend encore : un essai lui est rendu pour rester réservable.
    let attempts = limits::OUTBOX_MAX_ATTEMPTS.saturating_sub(1);
    Ok(if held { Delivery::Queued { attempts, not_before: after(now, last)? } } else { dead })
}

/// Annonce refusée définitivement : elle attend `NOTICE_REFUSED_RETRY`, car le refus peut viser l'expéditeur. `works` : la
/// boîte a envoyé autre chose depuis le refus précédent (`None` : pas de refus juste avant). Seul ce cas compte, et le dernier
/// compté la clôt (P2-T40a6).
fn after_rejection(attempts: u32, works: Option<bool>, now: Timestamp) -> Result<Delivery, RepoError> {
    let attempts = match works {
        Some(true) if attempts >= limits::OUTBOX_MAX_ATTEMPTS => return Ok(Delivery::Dead(DeadReason::Permanent)),
        Some(true) => attempts,
        Some(false) => attempts.saturating_sub(1),
        None => 0,
    };
    Ok(Delivery::Queued { attempts, not_before: after(now, limits::NOTICE_REFUSED_RETRY.as_secs())? })
}

/// Mot de passe refusé après `attempts` essais de cette ligne et `others` d'une autre de la boîte : le barème compte pour
/// toute la boîte et finit à un essai par heure. Une réponse qui attend depuis `OUTBOX_HOLD_MAX` est close, mais retient
/// encore la boîte une heure ; une annonce n'est jamais close ici. Deux essais restent toujours à qui attend.
fn after_refusal(
    item: &Outboxed,
    attempts: u32,
    others: u32,
    now: Timestamp,
) -> Result<(Delivery, Option<Refused>), RepoError> {
    let last = limits::OUTBOX_BACKOFF_SECS.last().copied().unwrap_or_default();
    let shared = attempts.max(others.saturating_add(1));
    let waited = now.duration_since(item.queued_at).unwrap_or_default();
    let delay = backoff(shared);
    let late = item.kind == OutboxKind::SendEmail && waited >= limits::OUTBOX_HOLD_MAX;
    if late && delay.is_none() {
        let next = after(now, last)?;
        return Ok((Delivery::Dead(DeadReason::Exhausted), Some(Refused { tries: attempts, next })));
    }
    let next = after(now, delay.unwrap_or(last))?;
    let shown = shared.min(limits::OUTBOX_MAX_ATTEMPTS.saturating_sub(2));
    // Une réponse garde ses propres essais s'ils sont plus nombreux, un de moins que la fin au plus.
    let own = attempts.min(limits::OUTBOX_MAX_ATTEMPTS.saturating_sub(1));
    let tries = if item.kind == OutboxKind::SendEmail { own.max(shown) } else { shown };
    Ok((Delivery::Queued { attempts: tries, not_before: next }, Some(Refused { tries, next })))
}

impl Tables {
    /// L'annonce a-t-elle encore un lecteur ? Une assignation ne part qu'à l'agent qui a toujours la demande et peut
    /// la traiter.
    fn wanted(&self, subject: Subject) -> bool {
        match subject {
            Subject::Assigned { agent, conversation } => {
                let active = self.can_warn(agent);
                let row = self.conversations.get(&conversation);
                active
                    && row.is_some_and(|row| {
                        let status = row.conversation.status();
                        row.conversation.assignee() == Some(agent)
                            && !matches!(
                                status,
                                ConversationStatus::Resolved { .. }
                                    | ConversationStatus::Closed { .. }
                                    | ConversationStatus::Spam { .. }
                            )
                    })
            }
            Subject::ReplyFailed { agent } => self.can_warn(agent),
            Subject::Reply(_) | Subject::Other => true,
        }
    }

    fn can_warn(&self, agent: AgentId) -> bool {
        matches!(self.agents.get(&agent), Some((role, AgentState::Active)) if *role != Role::Viewer)
    }

    /// Une seule annonce par réponse en échec : à son auteur, sinon à l'agent assigné (`store::conversation`).
    fn warn_failed(&mut self, reply: Reply, message: MessageId, now: Timestamp) -> Result<(), RepoError> {
        let assignee = self.conversations.get(&reply.conversation).and_then(|row| row.conversation.assignee());
        let Some(agent) = [Some(reply.author), assignee].into_iter().flatten().find(|a| self.can_warn(*a)) else {
            return Ok(());
        };
        let key = format!("conversation_reply_failed:{message}");
        if self.outbox.iter().all(|o| o.key != key) {
            let subject = Subject::ReplyFailed { agent };
            let row = self.outbox_row(&[], OutboxKind::NotifyAgent, subject, &key, now)?;
            self.outbox.push(row);
        }
        Ok(())
    }

    /// Le refus en cours du mot de passe de la boîte : essais de la ligne qui en compte le plus, et s'il faut encore
    /// attendre l'heure ou l'issue du prochain. Réponses et annonces le partagent, une seule boîte dans la simulation. Une
    /// ligne close après un refus compte encore, une heure au-delà de l'essai suivant. `except` : la ligne qui vient
    /// d'essayer.
    fn refusal(&self, except: Option<&str>, now: Timestamp) -> Option<(u32, bool)> {
        let last = limits::OUTBOX_BACKOFF_SECS.last().copied().unwrap_or_default();
        let rows = self.outbox.iter().filter(|o| Some(o.key.as_str()) != except);
        let counted = rows.filter_map(|o| {
            let refused = o.refused?;
            match o.delivery {
                Delivery::Claimed { attempts, .. } => Some((attempts, true)),
                Delivery::Queued { attempts, not_before } => Some((attempts, not_before > now)),
                Delivery::Cancelled | Delivery::Dead(_) => {
                    let ends = after(refused.next, last).ok()?;
                    (ends > now).then_some((refused.tries, refused.next > now))
                }
                Delivery::Sent => None,
            }
        });
        counted.reduce(|(tries, waits), (more, also)| (tries.max(more), waits || also))
    }

    /// Avec `notice_keep_hours` = 24, que le vrai dépôt reçoit aussi dans la simulation : sans limite, le réel réunirait les
    /// avis en retard dans un résumé, que ce modèle ne connaît pas (`store/tests/late_notices.rs` le vérifie).
    fn too_old(item: &Outboxed, now: Timestamp) -> bool {
        // Une assignation peut attendre le résumé quotidien de l'agent (P2-T12d) : elle vieillit moins vite.
        let max = match item.subject {
            Subject::Assigned { .. } => limits::NOTICE_LATE_AFTER,
            _ => limits::NOTICE_MAX_AGE,
        };
        item.kind == OutboxKind::NotifyAgent && now.duration_since(item.queued_at).is_some_and(|age| age >= max)
    }

    /// Quelque chose attend l'équipe depuis la mise en file de `reply` : un message du client, ou l'échec d'une autre
    /// réponse qui n'est toujours pas partie. `reply` est encore en file : son propre échec passé ne compte donc pas.
    fn needs_team_since(&self, reply: Reply) -> bool {
        self.events.iter().skip(reply.queued_event.saturating_add(1)).any(|(id, event, _)| {
            *id == reply.conversation
                && match event {
                    Event::MessageReceived => true,
                    Event::PublicReplyFailed { message: other } => {
                        self.replies.get(other).is_some_and(|r| r.state == ReplyState::Failed)
                    }
                    _ => false,
                }
        })
    }

    /// Un agent a choisi un statut après la dernière mise en file de `reply`, et rien ne l'a changé ensuite.
    fn status_chosen_since(&self, reply: Reply) -> bool {
        let mut since = self.events.iter().skip(reply.last_queued);
        let last = since.rfind(|(id, e, _)| *id == reply.conversation && matches!(e, Event::StatusChanged { .. }));
        last.is_some_and(|(_, _, by)| matches!(by, Actor::Agent(_)))
    }

    /// La réponse `message`, en file, change d'état ; le fait s'écrit dans la demande.
    fn reply_ends(&mut self, message: MessageId, state: ReplyState, now: Timestamp) -> Result<(), RepoError> {
        let reply = *self.replies.get(&message).ok_or(RepoError::NotFound)?;
        if reply.state != ReplyState::Queued {
            return Ok(());
        }
        let id = reply.conversation;
        match state {
            ReplyState::Sent if self.needs_team_since(reply) || self.status_chosen_since(reply) => {
                self.system_events(id, vec![Event::PublicReplySent { message }], now)?;
            }
            ReplyState::Sent => self.fact(id, Event::PublicReplySent { message }, Trigger::PublicReplySent, now)?,
            ReplyState::Failed => {
                self.fact(id, Event::PublicReplyFailed { message }, Trigger::PublicReplyFailed, now)?;
                self.warn_failed(reply, message, now)?;
            }
            ReplyState::Queued | ReplyState::Cancelled => {}
        }
        self.replies.insert(message, Reply { state, ..reply });
        Ok(())
    }
}

impl MemoryRepo {
    /// Réserve pour `OUTBOX_LEASE_SECS` la ligne prête du genre `kind` attendue depuis le plus longtemps ; d'abord la
    /// réponse au mot de passe refusé, qui essaie pour les autres. Rien tant que le prochain essai n'est pas dû.
    pub fn claim(&self, kind: OutboxKind, now: Timestamp) -> Result<Option<Claim>, RepoError> {
        let lease_until = after(now, limits::OUTBOX_LEASE_SECS)?;
        self.transaction(|tables| {
            if tables.refusal(None, now).is_some_and(|(_, waiting)| waiting) {
                return Ok(None);
            }
            let ready = tables.outbox.iter().enumerate().filter_map(|(index, o)| match o.delivery {
                Delivery::Queued { not_before, .. }
                    if o.kind == kind && not_before <= now && !Tables::too_old(o, now) && tables.wanted(o.subject) =>
                {
                    Some((o.refused.is_none() || kind == OutboxKind::NotifyAgent, not_before, index))
                }
                _ => None,
            });
            let Some((_, _, index)) = ready.min() else { return Ok(None) };
            let Some(item) = tables.outbox.get_mut(index) else { return Err(RepoError::Corrupt) };
            let Delivery::Queued { attempts, not_before } = item.delivery else { return Err(RepoError::Corrupt) };
            let attempts = attempts.saturating_add(1);
            item.delivery = Delivery::Claimed { attempts, not_before, lease_until };
            Ok(Some(Claim { key: item.key.clone(), attempts }))
        })
    }

    /// Note l'issue d'une réservation encore tenue ; `false` si elle a été balayée entre-temps (rien ne change).
    /// Échec passager : rendue après le délai de `OUTBOX_BACKOFF_SECS` ; une réponse est close après `OUTBOX_MAX_ATTEMPTS` essais. Une
    /// réponse partie met la demande « en attente », en échec elle la rouvre, dans la même écriture.
    pub fn finish(&self, claim: &Claim, result: Result<(), SendFailure>, now: Timestamp) -> Result<bool, RepoError> {
        self.transaction(|tables| {
            let held = tables.outbox.iter().position(|o| {
                o.key == claim.key
                    && matches!(o.delivery, Delivery::Claimed { attempts, .. } if attempts == claim.attempts)
            });
            let others = tables.refusal(Some(&claim.key), now).map_or(0, |(tries, _)| tries);
            let since = held.and_then(|index| tables.outbox.get(index)?.rejected_at);
            let works = since.map(|since| tables.outbox.iter().any(|o| o.sent_at.is_some_and(|at| at > since)));
            let Some(item) = held.and_then(|index| tables.outbox.get_mut(index)) else { return Ok(false) };
            let rejected = item.kind == OutboxKind::NotifyAgent && matches!(result, Err(SendFailure::Permanent { .. }));
            item.rejected_at = rejected.then_some(now);
            item.sent_at = result.is_ok().then_some(now);
            (item.delivery, item.refused) = match result {
                Err(_) if rejected => (after_rejection(claim.attempts, works, now)?, None),
                Ok(()) => (Delivery::Sent, None),
                Err(SendFailure::Auth { .. }) => after_refusal(item, claim.attempts, others, now)?,
                Err(failure) => (after_failure(item, claim.attempts, failure, now)?, None),
            };
            match (item.subject, item.delivery) {
                (Subject::Reply(message), Delivery::Sent) => tables.reply_ends(message, ReplyState::Sent, now)?,
                (Subject::Reply(message), Delivery::Dead(_)) => tables.reply_ends(message, ReplyState::Failed, now)?,
                _ => {}
            }
            Ok(true)
        })
    }

    /// Le mot de passe vient d'être refusé : réserve les réponses qui attendent depuis `OUTBOX_HOLD_MAX`, la plus ancienne
    /// d'abord ; `give_up` met fin à chacune. Rend leurs clés.
    pub fn claim_overdue(&self, now: Timestamp) -> Result<Vec<String>, RepoError> {
        let lease_until = after(now, limits::OUTBOX_LEASE_SECS)?;
        self.transaction(|tables| {
            let mut overdue = Vec::new();
            for item in tables.outbox.iter_mut().filter(|o| o.kind == OutboxKind::SendEmail) {
                let waited = now.duration_since(item.queued_at).unwrap_or_default();
                if let Delivery::Queued { attempts, not_before } = item.delivery
                    && waited >= limits::OUTBOX_HOLD_MAX
                {
                    item.delivery = Delivery::Claimed { attempts, not_before, lease_until };
                    overdue.push((item.queued_at, item.key.clone()));
                }
            }
            overdue.sort_by_key(|(queued_at, _)| *queued_at);
            Ok(overdue.into_iter().map(|(_, key)| key).collect())
        })
    }

    /// Clôt sans l'envoyer une réponse rendue par `claim_overdue` : elle est en échec, la demande revient devant l'équipe.
    pub fn give_up(&self, key: &str, now: Timestamp) -> Result<(), RepoError> {
        self.end_as(key, DeadReason::Exhausted, now)
    }

    /// Balayage des annonces : une réservation dont le bail a expiré finit « résultat inconnu », jamais renvoyée ; une
    /// annonce trop ancienne (`too_old`), ou sans lecteur, est abandonnée.
    pub fn sweep(&self, now: Timestamp) -> Result<Swept, RepoError> {
        self.transaction(|tables| {
            let mut swept = Swept::default();
            for index in 0..tables.outbox.len() {
                let Some(item) = tables.outbox.get(index).filter(|o| o.kind == OutboxKind::NotifyAgent) else {
                    continue;
                };
                let (delivery, count) = match item.delivery {
                    Delivery::Claimed { lease_until, .. } if lease_until <= now => {
                        (Delivery::Dead(DeadReason::Unknown), &mut swept.lost)
                    }
                    Delivery::Queued { .. } if Tables::too_old(item, now) => (Delivery::Cancelled, &mut swept.stale),
                    Delivery::Queued { .. } if !tables.wanted(item.subject) => {
                        (Delivery::Cancelled, &mut swept.ineligible)
                    }
                    _ => continue,
                };
                *count = count.saturating_add(1);
                if let Some(item) = tables.outbox.get_mut(index) {
                    if delivery == Delivery::Dead(DeadReason::Unknown) {
                        item.refused = None;
                    }
                    item.delivery = delivery;
                }
            }
            Ok(swept)
        })
    }

    /// Réponses dont le bail a expiré, celle prête depuis le plus longtemps d'abord : leur clé.
    pub fn lost_replies(&self, now: Timestamp) -> Vec<String> {
        let tables = self.lock();
        let mut lost: Vec<(Timestamp, &str)> = tables
            .outbox
            .iter()
            .filter_map(|o| match o.delivery {
                Delivery::Claimed { not_before, lease_until, .. }
                    if o.kind == OutboxKind::SendEmail && lease_until <= now =>
                {
                    Some((not_before, o.key.as_str()))
                }
                _ => None,
            })
            .collect();
        // Tri stable : à égalité, l'ordre de mise en file.
        lost.sort_by_key(|(not_before, _)| *not_before);
        lost.into_iter().map(|(_, key)| key.to_owned()).collect()
    }

    /// Clôt une réponse rendue par `lost_replies` : résultat inconnu, la demande revient devant l'équipe.
    pub fn end_lost(&self, key: &str, now: Timestamp) -> Result<(), RepoError> {
        self.end_as(key, DeadReason::Unknown, now)
    }

    fn end_as(&self, key: &str, reason: DeadReason, now: Timestamp) -> Result<(), RepoError> {
        self.transaction(|tables| {
            let Some(item) = tables.outbox.iter_mut().find(|o| o.key == key) else { return Err(RepoError::NotFound) };
            // Close sans essai au moment du refus : elle retient la boîte comme celle qui vient d'essayer.
            item.refused = match (reason, item.delivery) {
                (DeadReason::Exhausted, Delivery::Claimed { attempts, .. }) => {
                    let last = limits::OUTBOX_BACKOFF_SECS.last().copied().unwrap_or_default();
                    Some(Refused { tries: attempts, next: after(now, last)? })
                }
                _ => None,
            };
            item.delivery = Delivery::Dead(reason);
            match item.subject {
                Subject::Reply(message) => tables.reply_ends(message, ReplyState::Failed, now),
                Subject::Assigned { .. } | Subject::ReplyFailed { .. } | Subject::Other => Ok(()),
            }
        })
    }

    /// Met en file la réponse décidée (`SendPublicReply`) : l'événement, la ligne d'outbox et le message, ensemble. Elle
    /// ne part pas avant la fin du délai `cancel`.
    pub fn queue_reply(&self, decided: &Decided, cancel: CancelWindow, now: Timestamp) -> Result<Committed, RepoError> {
        let [Event::PublicReplyQueued { author, message }] = decided.events() else {
            return Err(RepoError::Unsupported);
        };
        let expected = decided.expected_version().ok_or(RepoError::Unsupported)?;
        let due = after(now, cancel.secs())?;
        self.transaction(|tables| {
            let row = tables.conversations.get(&decided.conversation()).ok_or(RepoError::NotFound)?;
            if row.conversation.version() != expected {
                return Err(RepoError::StaleVersion);
            }
            if tables.replies.contains_key(message) {
                return Err(database(UNIQUE_VIOLATION));
            }
            let key = format!("send_email:{message}");
            let mut item = tables.outbox_row(&[], OutboxKind::SendEmail, Subject::Reply(*message), &key, now)?;
            item.queued_at = due;
            item.delivery = Delivery::Queued { attempts: 0, not_before: due };
            tables.fits(3)?;
            let queued_event = tables.events.len();
            let committed = tables.write(&Change { decided, now, outbox: &[], audit: None }, expected)?;
            tables.outbox.push(item);
            let (conversation, author) = (decided.conversation(), *author);
            let last_queued = tables.events.len();
            let reply = Reply { conversation, author, state: ReplyState::Queued, queued_event, last_queued, due };
            tables.replies.insert(*message, reply);
            Ok(committed)
        })
    }

    /// Renvoi demandé par un agent, seulement après un résultat inconnu : une ligne de plus, au plus `REPLY_RESEND_MAX`.
    pub fn resend_reply(&self, message: MessageId, now: Timestamp) -> Result<(), RepoError> {
        self.transaction(|tables| {
            let reply = *tables.replies.get(&message).ok_or(RepoError::NotResendable)?;
            let rows: Vec<Delivery> =
                tables.outbox.iter().filter(|o| o.subject == Subject::Reply(message)).map(|o| o.delivery).collect();
            let unknown = rows.last() == Some(&Delivery::Dead(DeadReason::Unknown));
            let max = usize::try_from(limits::REPLY_RESEND_MAX).unwrap_or(usize::MAX);
            if reply.state != ReplyState::Failed || !unknown || rows.len() > max {
                return Err(RepoError::NotResendable);
            }
            let key = format!("send_email:{message}:{}", rows.len());
            let item = tables.outbox_row(&[], OutboxKind::SendEmail, Subject::Reply(message), &key, now)?;
            tables.fits(1)?;
            tables.outbox.push(item);
            let last_queued = tables.events.len();
            tables.replies.insert(message, Reply { state: ReplyState::Queued, last_queued, ..reply });
            Ok(())
        })
    }

    /// Annule une réponse en file : seulement son auteur, avant la fin du délai et avant toute réservation.
    pub fn cancel_reply(&self, author: AgentId, message: MessageId, now: Timestamp) -> Result<(), RepoError> {
        self.transaction(|tables| {
            let reply = tables.replies.get_mut(&message).ok_or(RepoError::NotCancellable)?;
            let item = tables.outbox.iter_mut().rfind(|o| o.subject == Subject::Reply(message));
            let item = item.ok_or(RepoError::NotCancellable)?;
            let untouched = matches!(item.delivery, Delivery::Queued { attempts: 0, .. });
            if reply.author != author || !untouched || now >= reply.due {
                return Err(RepoError::NotCancellable);
            }
            reply.state = ReplyState::Cancelled;
            item.delivery = Delivery::Cancelled;
            Ok(())
        })
    }

    pub fn replies(&self) -> Vec<(MessageId, Reply)> {
        self.lock().replies.iter().map(|(id, reply)| (*id, *reply)).collect()
    }
}
