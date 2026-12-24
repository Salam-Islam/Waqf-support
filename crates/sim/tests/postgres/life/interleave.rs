//! P2-T1c2 : deux processus à la fois. Le premier est retenu devant son n-ième ordre SQL (transaction ouverte, verrous
//! gardés) ; le second joue son geste jusqu'au bout, ou jusqu'à ce que PostgreSQL dise qu'il attend un verrou du premier ;
//! puis le premier reprend. Pour chaque n, l'état final doit être celui d'un ordre en série. Une erreur SQL, interblocage
//! compris, est toujours un échec, même avalée par le code testé.

use std::collections::BTreeSet;
use std::pin::{Pin, pin};

use domain::authz::can_manage_tags;
use store::{bouncing, tags};

use super::*;
use crate::follow::Turn;

/// Nom de session du second processus.
const GUEST: &str = "sim-guest";
/// Relectures au plus avant que le second finisse ou attende un verrou, une par milliseconde.
const MEETING_MAX_POLLS: u32 = 10_000;
/// Durée au plus pour que les deux finissent après la reprise.
const FINISH_MAX: Duration = Duration::from_secs(20);

/// Deux opérations du modèle ; la première est celle qu'on retient.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pair {
    /// Deux agents répondent à la même version.
    TwoReplies,
    ReplyThenMail,
    MailThenReply,
    ReplyThenAssign,
    AssignThenReply,
    /// L'envoi d'une réponse et un message du contact.
    SendThenMail,
    MailThenSend,
    /// L'envoi, et l'annulation demandée juste avant la fin du délai.
    SendThenCancel,
    CancelThenSend,
    /// Deux travailleurs d'envoi, une réponse.
    TwoSenders,
}

/// Comment les deux se sont croisées à un ordre donné.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Met {
    /// La première a fini sans atteindre cet ordre : en série, la seconde après.
    Never,
    /// La seconde a fini pendant que la première était retenue.
    Passed,
    /// La seconde a attendu un verrou de la première.
    Waited,
}

/// Bilan d'une paire : ordres essayés, et combien de fois la seconde est passée ou a attendu.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Meetings {
    pub passed: u32,
    pub waited: u32,
}

impl Meetings {
    fn count(&mut self, met: Met) {
        match met {
            Met::Never => {}
            Met::Passed => self.passed += 1,
            Met::Waited => self.waited += 1,
        }
    }
}

/// Un geste que le modèle ne connaît pas : `true` s'il est accepté.
pub(super) type Act<'a> = Pin<Box<dyn Future<Output = Result<bool, Error>> + 'a>>;

/// Attend que PostgreSQL dise le second bloqué par le premier.
async fn blocked(admin: &PgPool) -> Result<(), Error> {
    for _ in 0..MEETING_MAX_POLLS {
        let waits: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity g JOIN pg_stat_activity h ON h.datname = g.datname
                            WHERE g.datname = current_database() AND g.application_name = $1 AND h.application_name = $2
                              AND h.pid = ANY(pg_blocking_pids(g.pid)))",
        )
        .bind(GUEST)
        .bind(HOST)
        .fetch_one(admin)
        .await?;
        if waits {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    Err("le second processus ne finit pas et n'attend aucun verrou du premier".into())
}

/// Retient `host` devant son n-ième ordre, joue `guest`, reprend `host`.
async fn cross<A, B>(
    admin: &PgPool,
    (host_gate, host): (&Gate, impl Future<Output = Result<A, Error>>),
    (guest_gate, guest): (&Gate, impl Future<Output = Result<B, Error>>),
    statement: u32,
) -> Result<(Met, A, B), Error> {
    host_gate.arm(Some(Kill { statement, fate: Fate::Held }));
    guest_gate.arm(None);
    let (mut host, mut guest) = (pin!(host), pin!(guest));
    let first = tokio::select! {
        biased;
        () = host_gate.dead() => None,
        done = &mut host => Some(done),
    };
    let (met, host, guest) = if let Some(host) = first {
        (Met::Never, host, guest.await)
    } else {
        let early = tokio::select! {
            biased;
            done = &mut guest => Some(done),
            waiting = blocked(admin) => { waiting?; None }
        };
        host_gate.release();
        let finish = async {
            match early {
                Some(guest) => (Met::Passed, host.await, guest),
                None => {
                    let (host, guest) = tokio::join!(host, guest);
                    (Met::Waited, host, guest)
                }
            }
        };
        tokio::time::timeout(FINISH_MAX, finish).await.map_err(|_| "les deux processus ne finissent pas")?
    };
    let refusals = [host_gate.refusals(), guest_gate.refusals()].concat();
    if !refusals.is_empty() {
        return Err(format!("erreurs SQL pendant le croisement : {refusals:?}").into());
    }
    Ok((met, host?, guest?))
}

impl Life {
    /// Une demande ouverte par le contact 1 et un second processus ; le serveur de courrier accepte tout.
    async fn meet(&mut self) -> Result<Process, Error> {
        self.next += 1;
        self.letter(self.next, None, None)?;
        self.settle().await?;
        if let Ok(mut post) = self.post.lock() {
            post.accepts_all = true;
        }
        Process::start(&self.admin, GUEST).await
    }

    /// Joue la paire en retenant la première opération devant chacun de ses ordres SQL, jusqu'à ce qu'elle finisse sans
    /// être retenue.
    pub async fn cross_everywhere(mut self, pair: Pair) -> Result<Meetings, Error> {
        let rival = self.meet().await?;
        let mut meetings = Meetings::default();
        for statement in 1..=SCENE_MAX_STATEMENTS {
            let at = |e: Error| format!("{pair:?}, ordre {statement} : {e}");
            let (host, guest) = self.pair(pair).await.map_err(at)?;
            let met = self.cross_ops(&rival, &host, &guest, statement).await.map_err(at)?;
            self.settle().await.map_err(at)?;
            meetings.count(met);
            if met == Met::Never {
                self.drain().await?;
                return Ok(meetings);
            }
        }
        Err(format!("{pair:?} : pas finie en {SCENE_MAX_STATEMENTS} ordres").into())
    }

    /// Prépare les deux opérations et l'heure lue par chacun.
    async fn pair(&mut self, pair: Pair) -> Result<((Op, Timestamp), (Op, Timestamp)), Error> {
        let id = *self.contacts.keys().next().ok_or("aucune demande")?;
        let with_mail = [Pair::ReplyThenMail, Pair::MailThenReply, Pair::SendThenMail, Pair::MailThenSend];
        if with_mail.contains(&pair) {
            // Le client écrit dans sa demande : relevé, pas encore traité.
            let (from, first) = self.contacts.get(&id).cloned().ok_or("contact inconnu")?;
            self.letter(from, Some(id), Some(first))?;
            self.run_killed(&Op::Fetch, None).await?;
        }
        self.clear(id).await?;
        let (host, guest) = match pair {
            Pair::TwoReplies => {
                let host = self.set(Scene::Queue).await?;
                let expected = self.current(id)?.version();
                let message = reply::new_message_id(&self.admin).await?;
                let cap = can_reply(&active_principal(agent(2)?, Role::Agent)?)?;
                let guest = self.decided(id, Command::SendPublicReply { cap, expected, message })?;
                (host, Op::Queue(guest, CancelWindow::default()))
            }
            Pair::ReplyThenMail => (self.set(Scene::Queue).await?, Op::Process),
            Pair::MailThenReply => (Op::Process, self.set(Scene::Queue).await?),
            Pair::ReplyThenAssign | Pair::AssignThenReply => {
                let queue = self.set(Scene::Queue).await?;
                let cap = can_assign(&active_principal(agent(1)?, Role::Agent)?)?;
                let assign = Op::Gesture(self.decided(id, Command::Assign { cap, agent: agent(2)? })?);
                if pair == Pair::ReplyThenAssign { (queue, assign) } else { (assign, queue) }
            }
            Pair::SendThenMail => (self.set(Scene::Replies).await?, Op::Process),
            Pair::MailThenSend => (Op::Process, self.set(Scene::Replies).await?),
            Pair::TwoSenders => (self.set(Scene::Replies).await?, Op::Replies),
            Pair::SendThenCancel | Pair::CancelThenSend => {
                let send = self.set(Scene::Replies).await?;
                let (message, _) = *self.model.repo.replies().last().ok_or("aucune réponse")?;
                let cancel = Op::Cancel { conversation: id, author: agent(1)?, message };
                // Demandée à la dernière seconde du délai, traitée pendant que l'envoi commence.
                let late = self.now.checked_sub(Duration::from_secs(1))?;
                return Ok(if pair == Pair::SendThenCancel {
                    ((send, self.now), (cancel, late))
                } else {
                    ((cancel, late), (send, self.now))
                });
            }
        };
        Ok(((host, self.now), (guest, self.now)))
    }

    async fn cross_ops(
        &mut self,
        rival: &Process,
        (host, host_now): &(Op, Timestamp),
        (guest, guest_now): &(Op, Timestamp),
        statement: u32,
    ) -> Result<Met, Error> {
        self.clear_post();
        let met = {
            let Self { admin, process, source, disk, post, keys, mailboxes, prefix, fault, .. } = &mut *self;
            let hands = |pool, who, now| Hands { pool, disk, post, who, keys, mailboxes, prefix, now, fault: *fault };
            let first = hands(&process.pool, Who::Host, *host_now);
            let second = hands(&rival.pool, Who::Guest, *guest_now);
            let mut nothing = MemorySource::new(UidValidity::new(7).ok_or("UIDVALIDITY nulle")?);
            let (first, second) = (first.perform(host, source), second.perform(guest, &mut nothing));
            cross(admin, (&process.gate, first), (&rival.gate, second), statement).await?.0
        };
        let real = snapshot::real(&self.admin, &mut self.known).await?;
        self.check(&real)?;
        for op in [host, guest] {
            if let Op::Queue(decided, _) = op
                && real.replies.contains_key(&replied(decided)?.to_string())
            {
                self.accepted(decided)?;
            }
        }
        self.check_ends(&real)?;
        let (first, second) = (self.answers(Who::Host), self.answers(Who::Guest));
        let first = Turn { op: host, now: *host_now, answers: &first };
        let second = Turn { op: guest, now: *guest_now, answers: &second };
        self.model.follow_both(&first, &second, &real).await.map_err(|e| format!("{met:?} : {e}"))?;
        self.learn_contacts()?;
        self.check_recipients(&real).await?;
        Ok(met)
    }
}

/// Deux gestes que le modèle ne connaît pas. Chacun est retenu à son tour devant chaque ordre ; joués sans retenue, ils
/// donnent les deux ordres en série, et tout croisement doit finir comme l'un des deux.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Odd {
    /// Fusionner une étiquette pendant qu'un collègue la pose sur une demande.
    MergeAndTag,
    /// Ou la retire.
    MergeAndUntag,
    /// Remettre une adresse en service pendant qu'un avis de non-remise arrive.
    RetryAndBounce,
    /// Comptes et jetons (P2-T1c3).
    Access(Step, Step),
}

/// Le premier des deux gestes d'une paire hors modèle, ou le second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Held {
    First,
    Second,
}

impl Life {
    pub async fn cross_odd(mut self, pair: Odd) -> Result<Meetings, Error> {
        self.next += 1;
        self.letter(self.next, None, None)?;
        let rival = self.meet().await?;
        let id = *self.contacts.keys().next().ok_or("aucune demande")?;
        // Une réponse partie : c'est elle que l'avis de non-remise cite.
        let send = self.set(Scene::Replies).await?;
        self.run_killed(&send, None).await?;
        let (bounced, _) = *self.model.repo.replies().last().ok_or("aucune réponse")?;
        let (mut meetings, mut serial, mut crossed) = (Meetings::default(), BTreeSet::new(), Vec::new());
        for held in [Held::First, Held::Second] {
            let mut finished = false;
            for statement in 1..=SCENE_MAX_STATEMENTS {
                let at = |e: Error| format!("{pair:?}, {held:?} retenu, ordre {statement} : {e}");
                self.advance(1).await?;
                let (met, end) = match pair {
                    Odd::RetryAndBounce => self.retry_and_bounce(&rival, (id, bounced), held, statement).await,
                    Odd::Access(one, two) => self.cross_access(&rival, id, [one, two], held, statement).await,
                    Odd::MergeAndTag | Odd::MergeAndUntag => self.merge_and_sort(&rival, pair, held, statement).await,
                }
                .map_err(at)?;
                meetings.count(met);
                if met == Met::Never {
                    serial.insert(end);
                    finished = true;
                    break;
                }
                crossed.push((held, statement, met, end));
            }
            if !finished {
                return Err(format!("{pair:?} : pas finie en {SCENE_MAX_STATEMENTS} ordres").into());
            }
        }
        match crossed.iter().find(|(.., end)| !serial.contains(end)) {
            None => Ok(meetings),
            Some(odd) => Err(format!("{pair:?} : {odd:?}\n  en série : {serial:#?}").into()),
        }
    }

    /// Deux transactions qui prennent les mêmes verrous dans l'ordre inverse, et avalent l'erreur.
    pub async fn cross_deadlock(mut self) -> Result<(), Error> {
        let rival = self.meet().await?;
        let locks = |pool: PgPool, order: [i64; 2]| async move {
            let mut tx = pool.begin().await?;
            for key in order {
                drop(sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(key).execute(&mut *tx).await);
            }
            tx.rollback().await?;
            Ok(())
        };
        let (host, guest) = (locks(self.process.pool.clone(), [1, 2]), locks(rival.pool.clone(), [2, 1]));
        // Retenue après BEGIN et son premier verrou.
        cross(&self.admin, (&self.process.gate, host), (&rival.gate, guest), 3).await.map(|_| ())
    }

    /// Croise deux gestes ; rend s'ils ont été acceptés, dans l'ordre de la paire.
    pub(super) async fn cross_acts(
        &self,
        rival: &Process,
        [first, second]: [Act<'_>; 2],
        held: Held,
        statement: u32,
    ) -> Result<(Met, [bool; 2]), Error> {
        let (host, guest) = if held == Held::First { (first, second) } else { (second, first) };
        let (met, host, guest) =
            cross(&self.admin, (&self.process.gate, host), (&rival.gate, guest), statement).await?;
        Ok((met, if held == Held::First { [host, guest] } else { [guest, host] }))
    }

    /// Le bassin de chaque geste : celui qu'on retient passe par le processus principal.
    pub(super) fn pools<'a>(&'a self, rival: &'a Process, held: Held) -> [&'a PgPool; 2] {
        if held == Held::First { [&self.process.pool, &rival.pool] } else { [&rival.pool, &self.process.pool] }
    }

    /// Fusion d'une étiquette neuve, portée par une demande, contre un geste d'agent sur cette étiquette.
    async fn merge_and_sort(
        &mut self,
        rival: &Process,
        pair: Odd,
        held: Held,
        statement: u32,
    ) -> Result<(Met, String), Error> {
        let mut fresh = Vec::new();
        for _ in 0..2 {
            self.next += 1;
            let id: String = sqlx::query_scalar(
                "INSERT INTO tags (slug, label, color)
                 VALUES ($1, '{\"fr\":\"x\",\"ar\":\"x\",\"en\":\"x\"}', '#2e7d32') RETURNING id::text",
            )
            .bind(format!("tag-{}", self.next))
            .fetch_one(&self.admin)
            .await?;
            fresh.push(id);
        }
        let [source, target] = fresh.as_slice() else { return Err("deux étiquettes attendues".into()) };
        let (from, into) = (TagId::parse(source)?, TagId::parse(target)?);
        let ids: Vec<ConversationId> = self.contacts.keys().copied().collect();
        let [bearer, other] = ids.as_slice() else { return Err("deux demandes attendues".into()) };
        sqlx::query("DELETE FROM conversation_tags").execute(&self.admin).await?;
        sqlx::query("INSERT INTO conversation_tags (conversation_id, tag_id) VALUES ($1::uuid, $2::uuid)")
            .bind(bearer.to_string())
            .bind(source)
            .execute(&self.admin)
            .await?;
        let principal = active_principal(agent(1)?, Role::Admin)?;
        let (cap, admin) = (can_assign(&principal)?, can_manage_tags(&principal)?);
        let (on, command) = match pair {
            Odd::MergeAndTag => (other, Command::Tag { cap, tag: from }),
            _ => (bearer, Command::Untag { cap, tag: from }),
        };
        let seen = PgRepo::new(self.admin.clone()).load(*on).await?.ok_or("demande absente")?;
        let decided = decide(&State::Opened(Box::new(seen)), command, self.now)?;
        let versions: Vec<i64> = sqlx::query_scalar("SELECT version FROM tags WHERE id = ANY($1::text[]::uuid[])")
            .bind(&fresh)
            .fetch_all(&self.admin)
            .await?;
        let (version, now) = (*versions.first().ok_or("étiquette absente")?, self.now);
        let [merger, sorter] = self.pools(rival, held);
        let merge: Act<'_> = Box::pin(async move {
            let mut conn = merger.acquire().await?;
            tags::merge(&mut conn, &admin, (from, version), (into, version), now).await?;
            Ok(true)
        });
        let sort: Act<'_> = Box::pin(async move {
            let change = Change { decided: &decided, now, outbox: &[], audit: None };
            match PgRepo::new(sorter.clone()).commit(change).await {
                Ok(_) => Ok(true),
                Err(RepoError::TagUnavailable | RepoError::StaleVersion) => Ok(false),
                Err(error) => Err(error.into()),
            }
        });
        let (met, done) = self.cross_acts(rival, [merge, sort], held, statement).await?;
        let mut end = format!("fusion, geste : {done:?}");
        for id in &ids {
            let (tags, journal): (Vec<String>, Vec<String>) = sqlx::query_as(
                "SELECT ARRAY(SELECT tag_id::text FROM conversation_tags WHERE conversation_id = $1::uuid ORDER BY tag_id),
                        ARRAY(SELECT type || ' ' || (payload->>'tag_id') FROM conversation_events
                              WHERE conversation_id = $1::uuid AND at = 'epoch'::timestamptz + $2 * interval '1 microsecond'
                              ORDER BY id)",
            )
            .bind(id.to_string())
            .bind(now.as_unix_micros())
            .fetch_one(&self.admin)
            .await?;
            if tags.contains(source) {
                return Err(format!("{id} porte encore l'étiquette fusionnée ({met:?})").into());
            }
            end += &format!(" ; porte {tags:?}, journal {journal:?}");
        }
        Ok((met, end.replace(source, "source").replace(target, "cible")))
    }

    /// L'adresse du contact est en échec ; un agent la remet en service, un nouvel avis la remet en échec.
    async fn retry_and_bounce(
        &self,
        rival: &Process,
        (conversation, message): (ConversationId, MessageId),
        held: Held,
        statement: u32,
    ) -> Result<(Met, String), Error> {
        let (since, now) = (self.now.as_unix_micros() - 1, self.now);
        let marked = sqlx::query(
            "UPDATE contact_emails SET status = 'bouncing', bounced_was_verified = true,
                    bounced_at = 'epoch'::timestamptz + $2 * interval '1 microsecond' WHERE email = $1::citext",
        )
        .bind(self.address(conversation)?)
        .bind(since)
        .execute(&self.admin)
        .await?;
        if marked.rows_affected() != 1 {
            return Err("adresse du contact introuvable".into());
        }
        let (id, email) = (conversation.to_string(), self.address(conversation)?);
        let cap = can_reply(&active_principal(agent(1)?, Role::Agent)?)?;
        let [agent, reception] = self.pools(rival, held);
        let (demand, address) = (id.clone(), email.clone());
        let retry: Act<'_> = Box::pin(async move { Ok(bouncing::retry(agent, cap, &demand, &address, since).await?) });
        let bounce: Act<'_> = Box::pin(async move {
            let mut tx = reception.begin().await?;
            bouncing::mark(&mut tx, &id, message, now).await?;
            tx.commit().await?;
            Ok(true)
        });
        let (met, [lifted, _]) = self.cross_acts(rival, [retry, bounce], held, statement).await?;
        let (status, verified, at): (String, bool, Option<i64>) = sqlx::query_as(
            "SELECT status::text, bounced_was_verified, (extract(epoch FROM bounced_at) * 1000000)::bigint
             FROM contact_emails WHERE email = $1::citext",
        )
        .bind(email)
        .fetch_one(&self.admin)
        .await?;
        let which = at.map(|at| if at == since { "ancien" } else { "nouveau" });
        Ok((met, format!("levée : {lifted} ; {status}, vérifiée avant : {verified}, échec : {which:?}")))
    }

    fn address(&self, conversation: ConversationId) -> Result<String, Error> {
        let (contact, _) = self.contacts.get(&conversation).ok_or("contact inconnu")?;
        Ok(format!("c{contact}@example.net"))
    }
}
