//! P2-T1c3 : comptes et jetons. Les gestes de l'équipe, des propriétaires et des accès, joués par le vrai `store` et
//! croisés à chaque ordre SQL (`cross_odd`) : chaque fin est celle d'un des deux ordres en série. En plus, à chaque fois :
//! un propriétaire actif reste (INV-8) ; un compte désactivé n'a plus de session, et ses demandes sont rendues au passage
//! des échéances ; aucun jeton n'est lisible en base (INV-9).

use domain::audit::IpHash;
use domain::authz::{CanManageTeam, can_manage_team};
use domain::{DisplayName, EmailAddress};
use store::invitations::{self, InvitationError, TokenHash};
use store::owners::{self, OwnerError};
use store::recovery::{self, RecoveryCodeHash, RecoveryLogin};
use store::sessions::{self, SessionHash};
use store::team::{self, TeamError};
use store::{access_reset, agents};

use super::interleave::{Act, Held, Met};
use super::*;

/// Les trois comptes de ces croisements, remis à neuf avant chacun : propriétaire, administrateur, agent.
const OWNER: u64 = 11;
const ADMIN: u64 = 12;
const WORKER: u64 = 13;

/// Un geste d'accès, avec tout ce qu'il relit lui-même.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// `app owner-remove` pour ce compte.
    Leave(u64),
    /// Le propriétaire fait de l'administrateur un simple agent.
    DemoteAdmin,
    DisableAdmin,
    /// L'administrateur désactive l'agent, ou en fait un lecteur.
    DisableWorker,
    DemoteWorker,
    /// Une demande est confiée à l'agent.
    AssignWorker,
    /// L'agent, connecté, répond.
    WorkerReplies,
    /// L'agent entre par un code de sa feuille.
    Recover,
    /// `app agent-reset` pour l'agent.
    ResetWorker,
    /// L'invité suit le lien envoyé par l'administrateur ; `AcceptLate` : à l'instant où il expire.
    Accept,
    AcceptLate,
    RevokeInvitation,
}

fn seat(n: u64) -> Result<EmailAddress, Error> {
    Ok(EmailAddress::parse(&format!("a{n}@example.org"))?)
}

fn team_of(n: u64, role: Role) -> Result<CanManageTeam, Error> {
    Ok(can_manage_team(&active_principal(agent(n)?, role)?)?)
}

/// `false` : refusé par une règle ; `Err` : la base ou une ligne illisible.
fn ruled(done: Result<(), TeamError>) -> Result<bool, Error> {
    match done {
        Ok(()) => Ok(true),
        Err(TeamError::Stale | TeamError::Refused(_) | TeamError::NotFound | TeamError::Disabled) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Les jetons d'un croisement, tirés de son numéro : seuls leurs porteurs les connaissent.
#[derive(Clone)]
struct Secrets {
    invitation: [u8; 32],
    code: [u8; limits::RECOVERY_CODE_BYTES],
    session: [u8; 32],
    link: [u8; limits::RECOVERY_CODE_BYTES],
}

impl Secrets {
    fn new(n: u64) -> Result<Self, Error> {
        let draw = |what: &str| *store::blobs::sha256(format!("{what} {n}").as_bytes()).as_bytes();
        let short = |what: &str| draw(what).first_chunk().copied().ok_or("code trop court");
        Ok(Self {
            invitation: draw("invitation"),
            session: draw("session"),
            code: short("code")?,
            link: short("lien")?,
        })
    }

    /// Session ouverte par le code : une par processus.
    fn recovered(&self, who: Who) -> [u8; 32] {
        self.session.map(|byte| byte ^ if who == Who::Host { 1 } else { 2 })
    }

    fn in_hex(&self) -> Vec<String> {
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let entered = [self.recovered(Who::Host), self.recovered(Who::Guest)];
        let mut all = vec![hex(&self.invitation), hex(&self.code), hex(&self.session), hex(&self.link)];
        all.extend(entered.iter().map(|session| hex(session)));
        all
    }
}

/// Où et quand se joue un croisement.
#[derive(Clone)]
struct Place {
    conversation: ConversationId,
    secrets: Secrets,
    /// L'adresse invitée, et l'identifiant du compte que chaque processus créerait.
    invited: EmailAddress,
    joins: [AgentId; 2],
    now: Timestamp,
    fault: Fault,
}

/// Le défaut `BlindLeave` : compte les autres propriétaires, puis écrit, sans verrou. Juste en série.
async fn leave_blindly(pool: &PgPool, email: &EmailAddress) -> Result<bool, Error> {
    let others: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM agents WHERE role = 'owner' AND disabled_at IS NULL AND email <> $1::citext",
    )
    .bind(email.as_str())
    .fetch_one(pool)
    .await?;
    if others > 0 {
        sqlx::query("UPDATE agents SET role = 'admin' WHERE email = $1::citext")
            .bind(email.as_str())
            .execute(pool)
            .await?;
    }
    Ok(others > 0)
}

async fn perform(pool: &PgPool, step: Step, who: Who, at: &Place) -> Result<bool, Error> {
    let now = at.now;
    let repo = PgRepo::new(pool.clone());
    let (worker, admin) = (agent(WORKER)?, agent(ADMIN)?);
    match step {
        Step::Leave(n) if at.fault == Fault::BlindLeave => leave_blindly(pool, &seat(n)?).await,
        Step::Leave(n) => match owners::remove(&mut *pool.acquire().await?, &seat(n)?, now).await {
            Ok(_) => Ok(true),
            Err(OwnerError::LastOwner | OwnerError::NotOwner) => Ok(false),
            Err(error) => Err(error.into()),
        },
        Step::DemoteAdmin => {
            let cap = team_of(OWNER, Role::Owner)?;
            ruled(team::set_role(&mut *pool.acquire().await?, &cap, admin, Role::Agent, now).await)
        }
        Step::DisableAdmin => {
            let cap = team_of(OWNER, Role::Owner)?;
            ruled(team::set_disabled(&mut *pool.acquire().await?, &cap, admin, true, now).await)
        }
        Step::DisableWorker => {
            let cap = team_of(ADMIN, Role::Admin)?;
            ruled(team::set_disabled(&mut *pool.acquire().await?, &cap, worker, true, now).await)
        }
        Step::DemoteWorker => {
            let cap = team_of(ADMIN, Role::Admin)?;
            ruled(team::set_role(&mut *pool.acquire().await?, &cap, worker, Role::Viewer, now).await)
        }
        Step::RevokeInvitation => {
            let cap = team_of(ADMIN, Role::Admin)?;
            ruled(team::revoke_invitation(&mut *pool.acquire().await?, &cap, &at.invited, now).await)
        }
        Step::AssignWorker => {
            let seen = repo.load(at.conversation).await?.ok_or("demande absente")?;
            let cap = can_assign(&active_principal(agent(OWNER)?, Role::Owner)?)?;
            let decided = decide(&State::Opened(Box::new(seen)), Command::Assign { cap, agent: worker }, now)?;
            match repo.commit(Change { decided: &decided, now, outbox: &[], audit: None }).await {
                Ok(_) => Ok(true),
                Err(RepoError::AssigneeUnavailable) => Ok(false),
                Err(error) => Err(error.into()),
            }
        }
        Step::WorkerReplies => {
            // Comme la page : la session d'abord, la réponse ensuite.
            let session = SessionHash::of_token(&at.secrets.session);
            if sessions::find(&mut *pool.acquire().await?, &session, now).await?.is_none() {
                return Ok(false);
            }
            let message = reply::new_message_id(pool).await?;
            let seen = repo.load(at.conversation).await?.ok_or("demande absente")?;
            let cap = can_reply(&active_principal(worker, Role::Agent)?)?;
            let command = Command::SendPublicReply { cap, expected: seen.version(), message };
            let decided = decide(&State::Opened(Box::new(seen)), command, now)?;
            let (body, actions) = (ReplyBody::parse("Salam, c'est corrigé.")?, MacroActions::none());
            let cancel = CancelWindow::default();
            let queued = QueuedReply { decided: &decided, body: &body, now, actions: &actions, cancel, files: &[] };
            reply::queue_public_reply(pool, queued).await?;
            Ok(true)
        }
        Step::Recover => {
            let mut tx = pool.begin().await?;
            let new_session = &SessionHash::of_token(&at.secrets.recovered(who));
            let (email, code) = (&seat(WORKER)?, &RecoveryCodeHash::of_code(&at.secrets.code));
            let login =
                RecoveryLogin { email, code, new_session, old_session: None, ip_hash: IpHash::from_bytes([7; 32]) };
            let entered = recovery::consume(&mut tx, login, now).await?;
            tx.commit().await?;
            Ok(entered.is_some())
        }
        Step::ResetWorker => {
            let link = RecoveryCodeHash::of_code(&at.secrets.link);
            access_reset::reset(&mut *pool.acquire().await?, &seat(WORKER)?, &link, now).await?;
            Ok(true)
        }
        Step::Accept | Step::AcceptLate => {
            let late = if step == Step::Accept { Duration::ZERO } else { Duration::from_micros(1) };
            let now = now.checked_add(late)?;
            let mut tx = pool.begin().await?;
            match invitations::accept(&mut tx, &TokenHash::of_token(&at.secrets.invitation), now).await {
                Ok(accepted) => {
                    let [first, second] = at.joins;
                    let id = if who == Who::Host { first } else { second };
                    let (name, passkey) = (DisplayName::parse("Invité")?, id.as_uuid().to_string());
                    agents::create_with_passkey(&mut tx, accepted, id, &name, passkey.as_bytes(), "{}", now).await?;
                    tx.commit().await?;
                    Ok(true)
                }
                Err(
                    InvitationError::Unknown
                    | InvitationError::AlreadyUsed
                    | InvitationError::Expired
                    | InvitationError::Revoked,
                ) => {
                    tx.rollback().await?;
                    Ok(false)
                }
                Err(error) => Err(error.into()),
            }
        }
    }
}

impl Life {
    /// Comptes, sessions, codes et invitation remis à neuf ; les annonces précédentes, sans intérêt ici, effacées.
    async fn furnish(&mut self, conversation: ConversationId, steps: [Step; 2]) -> Result<Place, Error> {
        self.next += 3;
        let secrets = Secrets::new(self.next)?;
        let two_owners = steps.iter().any(|step| matches!(step, Step::Leave(_)));
        let mut tx = self.admin.begin().await?;
        for (n, role) in [(OWNER, "owner"), (ADMIN, if two_owners { "owner" } else { "admin" }), (WORKER, "agent")] {
            sqlx::query(
                "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, $2, 'Agent', $3::agent_role)
                 ON CONFLICT (id) DO UPDATE SET role = excluded.role, disabled_at = NULL",
            )
            .bind(agent(n)?.to_string())
            .bind(seat(n)?.as_str())
            .bind(role)
            .execute(&mut *tx)
            .await?;
        }
        for old in [
            "DELETE FROM sessions",
            "DELETE FROM agent_recovery_codes",
            "DELETE FROM agent_invitations",
            "DELETE FROM outbox WHERE kind = 'notify_agent'",
            "UPDATE conversations SET assignee_id = NULL",
        ] {
            sqlx::query(old).execute(&mut *tx).await?;
        }
        sqlx::query("INSERT INTO agent_recovery_codes (agent_id, code_hash) VALUES ($1::uuid, sha256($2))")
            .bind(agent(WORKER)?.to_string())
            .bind(secrets.code.as_slice())
            .execute(&mut *tx)
            .await?;
        sessions::create(&mut tx, &SessionHash::of_token(&secrets.session), agent(WORKER)?, self.now).await?;
        let invited = EmailAddress::parse(&format!("i{}@example.org", self.next))?;
        // Son dernier instant utile est maintenant.
        let sent = self.now.checked_add(Duration::from_micros(1))?.checked_sub(limits::INVITATION_VALIDITY)?;
        let link = TokenHash::of_token(&secrets.invitation);
        invitations::create(&mut tx, &link, &invited, Role::Agent, agent(ADMIN)?, sent).await?;
        tx.commit().await?;
        let joins = [agent(1_000 + self.next)?, agent(1_001 + self.next)?];
        Ok(Place { conversation, secrets, invited, joins, now: self.now, fault: self.fault })
    }

    /// Croise deux gestes d'accès sur des comptes neufs ; rend leur fin, sans identifiant propre à ce croisement.
    pub(super) async fn cross_access(
        &mut self,
        rival: &Process,
        conversation: ConversationId,
        steps: [Step; 2],
        held: Held,
        statement: u32,
    ) -> Result<(Met, String), Error> {
        let at = self.furnish(conversation, steps).await?;
        let before: i64 =
            sqlx::query_scalar("SELECT coalesce(max(seq), 0) FROM audit.audit_log").fetch_one(&self.admin).await?;
        let [first, second] = self.pools(rival, held);
        let [one, two] = steps;
        let acts: [Act<'_>; 2] =
            [Box::pin(perform(first, one, Who::Host, &at)), Box::pin(perform(second, two, Who::Guest, &at))];
        let (met, done) = self.cross_acts(rival, acts, held, statement).await?;
        let end = self.access_end(&at, before).await.map_err(|e| format!("{met:?}, {done:?} : {e}"))?;
        Ok((met, format!("acceptés : {done:?} ; {end}")))
    }

    async fn access_end(&self, at: &Place, before: i64) -> Result<String, Error> {
        let worker = agent(WORKER)?.to_string();
        // Le passage des échéances rend les demandes d'un compte qui ne peut plus les traiter.
        let released = timers::release_pass(&PgRepo::new(self.admin.clone()), at.now, limits::WAKE_BATCH_MAX).await?;
        if released.failed > 0 {
            return Err("une demande n'a pas pu être rendue".into());
        }
        let (owned, usable, held, open): (bool, bool, bool, i64) = sqlx::query_as(
            "SELECT EXISTS (SELECT 1 FROM agents WHERE role = 'owner' AND disabled_at IS NULL),
                    disabled_at IS NULL,
                    EXISTS (SELECT 1 FROM conversations WHERE assignee_id = a.id),
                    (SELECT count(*) FROM sessions WHERE agent_id = a.id AND revoked_at IS NULL)
             FROM agents a WHERE id = $1::uuid",
        )
        .bind(&worker)
        .fetch_one(&self.admin)
        .await?;
        if !owned {
            return Err("INV-8 : plus aucun propriétaire actif".into());
        }
        if !usable && (held || open > 0) {
            return Err(format!("compte désactivé : demande gardée {held}, sessions ouvertes {open}").into());
        }
        self.no_token_stored(&at.secrets).await?;
        let (accounts, joined, codes, replies): (Vec<String>, i64, i64, i64) = sqlx::query_as(
            "SELECT ARRAY(SELECT id || ' ' || role || ' ' || (disabled_at IS NULL) FROM agents
                          WHERE id = ANY($1::text[]::uuid[]) ORDER BY id),
                    (SELECT count(*) FROM agents WHERE email = $2::citext),
                    (SELECT count(*) FROM agent_recovery_codes WHERE used_at IS NULL),
                    (SELECT count(*) FROM messages WHERE kind = 'public_reply' AND author_agent_id = $3::uuid
                        AND created_at = 'epoch'::timestamptz + $4 * interval '1 microsecond')",
        )
        .bind(vec![agent(OWNER)?.to_string(), agent(ADMIN)?.to_string(), worker.clone()])
        .bind(at.invited.as_str())
        .bind(&worker)
        .bind(at.now.as_unix_micros())
        .fetch_one(&self.admin)
        .await?;
        let (journal, notices): (Vec<String>, Vec<String>) = sqlx::query_as(
            "SELECT ARRAY(SELECT action FROM audit.audit_log WHERE seq > $1 ORDER BY seq),
                    ARRAY(SELECT concat_ws(' ', payload->>'template', payload->>'agent_id') FROM outbox
                          WHERE kind = 'notify_agent' ORDER BY 1)",
        )
        .bind(before)
        .fetch_one(&self.admin)
        .await?;
        Ok(format!(
            "comptes {accounts:?}, arrivés {joined}, codes {codes}, sessions {open}, demande gardée {held}, \
             réponses {replies}, journal {journal:?}, annonces {notices:?}"
        ))
    }

    /// INV-9 : ni lien, ni code, ni session en clair dans les tables où ils passent.
    async fn no_token_stored(&self, secrets: &Secrets) -> Result<(), Error> {
        let found: Option<String> = sqlx::query_scalar(
            "SELECT place FROM (SELECT 'sessions' AS place, s::text AS line FROM sessions s
                UNION ALL SELECT 'agent_invitations', i::text FROM agent_invitations i
                UNION ALL SELECT 'agent_recovery_codes', c::text FROM agent_recovery_codes c
                UNION ALL SELECT 'outbox', o::text FROM outbox o
                UNION ALL SELECT 'audit_log', l::text FROM audit.audit_log l) stored
             WHERE EXISTS (SELECT 1 FROM unnest($1::text[]) token WHERE strpos(line, token) > 0) LIMIT 1",
        )
        .bind(secrets.in_hex())
        .fetch_optional(&self.admin)
        .await?;
        found.map_or(Ok(()), |place| Err(format!("INV-9 : un jeton en clair dans {place}").into()))
    }

    /// Un compte change par le vrai `store::team`, au nom de l'administrateur : réactivé d'abord (un compte désactivé
    /// garde son rôle), puis le rôle, puis désactivé. Le modèle ne connaît pas les annonces : elles sont retirées.
    pub(super) async fn team_acts(&mut self, id: AgentId, role: Role, state: AgentState) -> Result<(), Error> {
        let (old_role, old_state) = *self.team.get(&id).ok_or("compte inconnu")?;
        let cap = can_manage_team(&active_principal(agent(1)?, Role::Admin)?)?;
        let session = SessionHash::of_token(&Secrets::new(self.outcome.statements)?.session);
        let mut tx = self.admin.begin().await?;
        sqlx::query("DELETE FROM sessions").execute(&mut *tx).await?;
        sessions::create(&mut tx, &session, id, self.now).await?;
        tx.commit().await?;
        // Ce geste ne meurt pas en chemin (une seule transaction ; croisé ailleurs).
        self.process.gate.arm(None);
        let mut conn = self.process.pool.acquire().await?;
        if old_state == AgentState::Disabled {
            team::set_disabled(&mut conn, &cap, id, false, self.now).await?;
        }
        if old_role != role {
            team::set_role(&mut conn, &cap, id, role, self.now).await?;
        }
        if state == AgentState::Disabled {
            team::set_disabled(&mut conn, &cap, id, true, self.now).await?;
            if sessions::find(&mut conn, &session, self.now).await?.is_some() {
                return Err(format!("{id} désactivé, session encore utilisable").into());
            }
        }
        drop(conn);
        sqlx::query("DELETE FROM outbox WHERE kind = 'notify_agent' AND payload->>'template' LIKE 'team%'")
            .execute(&self.admin)
            .await?;
        let admins: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM agents WHERE role IN ('admin', 'owner') AND disabled_at IS NULL)",
        )
        .fetch_one(&self.admin)
        .await?;
        if admins { Ok(()) } else { Err("INV-8 : plus aucun administrateur actif".into()) }
    }
}
