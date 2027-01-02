//! Sessions d'agent (P0-T8b1, SPEC F-AUTH-4) : seule l'empreinte SHA-256 du jeton est en base (SECURITY §3).
//! La règle d'usage (révocation, 7 jours et 12 h d'inactivité au plus, moins si un propriétaire l'a réglé) est la fonction SQL
//! `session_usable` (migrations 0007 et 0172).

use std::fmt;

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditError, AuditTarget, IpHash};
use domain::authz::{AccountState, Principal};
use domain::rights::Grant;
use domain::role_rights::RoleRights;
use domain::{AgentId, ContactId, Role, Timestamp, TimestampError, limits};
use sha2::{Digest, Sha256};
use sqlx::{Acquire, PgConnection, Postgres, Transaction};

use crate::audit::{self, AuditStoreError};
use crate::bot_exchange::{ExportOf, FileDigest};
use crate::bot_review::ContentDigest;
use crate::passkeys;
use crate::role_rights;

/// Empreinte SHA-256 du jeton de session : on ne peut la construire qu'en hachant un jeton.
#[derive(PartialEq, Eq)]
pub struct SessionHash([u8; 32]);

impl SessionHash {
    #[must_use]
    pub fn of_token(token: &[u8; 32]) -> Self {
        Self(Sha256::digest(token).into())
    }

    /// Octets de l'empreinte, pour lier un autre jeton à la session (CSRF) ; jamais journalisés.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for SessionHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionHash(<masquée>)")
    }
}

/// Genre de session : `Recovery` (ouverte par un code de récupération, 15 min) ne sert qu'à ajouter une passkey.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKind {
    Full,
    Recovery,
}

/// Agent d'une session utilisable, avec son rôle, l'état de son compte et le genre de session, lus en base.
#[derive(Debug)]
pub struct SessionAgent {
    pub agent: AgentId,
    pub role: Role,
    pub state: AccountState,
    pub kind: SessionKind,
    /// Passkey signée pour cette session depuis moins de `limits::REAUTH_VALIDITY` (et pas encore consommée).
    pub reauthenticated: bool,
    /// Droits en plus de l'agent (P5-T14c1), échus ou non, lus par la même requête : `domain::rights` décide.
    pub grants: Vec<Grant>,
    /// Tableau des droits en vigueur au même instant (P2-T39).
    pub table: RoleRights,
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("instant hors limites")]
    Time(#[from] TimestampError),
    #[error("entrée d'audit invalide")]
    AuditEntry(#[from] AuditError),
    #[error(transparent)]
    Audit(#[from] AuditStoreError),
    #[error("session illisible en base")]
    Corrupt,
    /// Seul le code SQLSTATE est gardé : le détail de PostgreSQL peut citer une valeur.
    #[error("erreur de base de données (SQLSTATE {code:?})")]
    Database { code: Option<String> },
}

impl From<sqlx::Error> for SessionError {
    fn from(error: sqlx::Error) -> Self {
        crate::tally::note_error(&error);
        let code = error.as_database_error().and_then(|e| e.code()).map(|code| code.into_owned());
        SessionError::Database { code }
    }
}

/// Prend le compte `agent`, avant toute session, passkey ou code : le même ordre que sa désactivation, le retrait d'une
/// passkey et la remise à zéro. L'accès attend donc leur fin, puis voit ce qu'elles ont laissé ; ni session dormante, ni
/// interblocage (audit du 22 déc. 2026, S1). `false` : compte absent ou désactivé. `FOR NO KEY UPDATE` laisse passer les
/// écritures qui ne font que citer l'agent (une réponse) ; celles qui relisent son droit (une note) attendent ; c'est le seul verrou du compte dans ces gestes, qui ne
/// montent donc jamais en `FOR UPDATE` en tenant déjà le journal d'audit, que ces écritures attendent.
pub(crate) async fn lock_account(conn: &mut PgConnection, agent: AgentId) -> Result<bool, SessionError> {
    let active = sqlx::query("SELECT 1 FROM agents WHERE id = $1::uuid AND disabled_at IS NULL FOR NO KEY UPDATE")
        .bind(agent.as_uuid().to_string())
        .fetch_optional(conn)
        .await?;
    Ok(active.is_some())
}

/// Ouvre une session de `limits::SESSION_MAX_LIFETIME` pour `agent`. Au-delà de `limits::SESSIONS_PER_AGENT_MAX`
/// sessions ouvertes, les plus anciennes sont révoquées dans la même transaction.
pub async fn create(
    tx: &mut Transaction<'_, Postgres>,
    hash: &SessionHash,
    agent: AgentId,
    now: Timestamp,
) -> Result<(), SessionError> {
    let conn: &mut PgConnection = tx;
    let expires = now.checked_add(limits::SESSION_MAX_LIFETIME)?;
    let keep = i64::try_from(limits::SESSIONS_PER_AGENT_MAX.saturating_sub(1)).map_err(|_| SessionError::Corrupt)?;
    sqlx::query(
        "UPDATE sessions SET revoked_at = to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond'
         WHERE id_hash IN (SELECT id_hash FROM sessions WHERE agent_id = $1::uuid AND revoked_at IS NULL
                           ORDER BY created_at DESC, id_hash OFFSET $3)",
    )
    .bind(agent.as_uuid().to_string())
    .bind(now.as_unix_micros())
    .bind(keep)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at)
         VALUES ($1, $2::uuid, to_timestamp(0) + ($3 / 1000000) * interval '1 second' + ($3 % 1000000) * interval '1 microsecond', to_timestamp(0) + ($3 / 1000000) * interval '1 second' + ($3 % 1000000) * interval '1 microsecond', to_timestamp(0) + ($4 / 1000000) * interval '1 second' + ($4 % 1000000) * interval '1 microsecond')",
    )
    .bind(hash.0.as_slice())
    .bind(agent.as_uuid().to_string())
    .bind(now.as_unix_micros())
    .bind(expires.as_unix_micros())
    .execute(conn)
    .await?;
    Ok(())
}

/// Session « recovery » de `limits::RECOVERY_SESSION_VALIDITY` pour `agent`, après révocation de toutes ses autres
/// sessions (appareil perdu ou code volé), dans la transaction de l'appelant (`recovery::consume`).
pub(crate) async fn create_recovery(
    tx: &mut Transaction<'_, Postgres>,
    hash: &SessionHash,
    agent: AgentId,
    now: Timestamp,
) -> Result<(), SessionError> {
    let conn: &mut PgConnection = tx;
    let expires = now.checked_add(limits::RECOVERY_SESSION_VALIDITY)?;
    sqlx::query(
        "UPDATE sessions SET revoked_at = to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond'
         WHERE agent_id = $1::uuid AND revoked_at IS NULL",
    )
    .bind(agent.as_uuid().to_string())
    .bind(now.as_unix_micros())
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind)
         VALUES ($1, $2::uuid, to_timestamp(0) + ($3 / 1000000) * interval '1 second' + ($3 % 1000000) * interval '1 microsecond', to_timestamp(0) + ($3 / 1000000) * interval '1 second' + ($3 % 1000000) * interval '1 microsecond', to_timestamp(0) + ($4 / 1000000) * interval '1 second' + ($4 % 1000000) * interval '1 microsecond', 'recovery')",
    )
    .bind(hash.0.as_slice())
    .bind(agent.as_uuid().to_string())
    .bind(now.as_unix_micros())
    .bind(expires.as_unix_micros())
    .execute(conn)
    .await?;
    Ok(())
}

/// Après l'ajout d'une passkey : révoque la session « recovery » `old` d'`agent` et toutes ses autres sessions, puis
/// ouvre la session complète `new` (rotation). `false` (rien d'écrit) si `old` n'est pas une session « recovery » ouverte de cet agent.
pub async fn upgrade_recovery(
    tx: &mut Transaction<'_, Postgres>,
    old: &SessionHash,
    new: &SessionHash,
    agent: AgentId,
    now: Timestamp,
) -> Result<bool, SessionError> {
    if !lock_account(tx, agent).await? {
        return Ok(false);
    }
    let revoked = sqlx::query(
        "UPDATE sessions SET revoked_at = to_timestamp(0) + ($3 / 1000000) * interval '1 second' + ($3 % 1000000) * interval '1 microsecond'
         WHERE id_hash = $1 AND agent_id = $2::uuid AND kind = 'recovery' AND revoked_at IS NULL",
    )
    .bind(old.0.as_slice())
    .bind(agent.as_uuid().to_string())
    .bind(now.as_unix_micros())
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if revoked == 0 {
        return Ok(false);
    }
    // Toute autre session du compte est fermée : une passkey perdue ou volée a pu en rouvrir une pendant la récupération.
    sqlx::query(
        "UPDATE sessions SET revoked_at = to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond'
         WHERE agent_id = $1::uuid AND revoked_at IS NULL",
    )
    .bind(agent.as_uuid().to_string())
    .bind(now.as_unix_micros())
    .execute(&mut **tx)
    .await?;
    create(tx, new, agent, now).await?;
    Ok(true)
}

/// Session déjà présente dans ce navigateur, quel que soit son agent : révoquée à la connexion (pas de fixation de
/// session, poste partagé), sans audit de plus que celui de la connexion.
pub(crate) async fn revoke_browser_session(
    tx: &mut Transaction<'_, Postgres>,
    old: Option<&SessionHash>,
    now: Timestamp,
) -> Result<(), SessionError> {
    let Some(old) = old else { return Ok(()) };
    sqlx::query(
        "UPDATE sessions SET revoked_at = to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond'
         WHERE id_hash = $1 AND revoked_at IS NULL",
    )
    .bind(old.0.as_slice())
    .bind(now.as_unix_micros())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Clé d'idempotence d'une alerte tirée de la session (une par connexion), sans révéler son empreinte.
pub(crate) fn alert_key(prefix: &str, session: &SessionHash) -> String {
    let digest = Sha256::digest([prefix.as_bytes(), b":", &session.0].concat());
    format!("{prefix}:{}", data_encoding::HEXLOWER.encode(&digest))
}

/// Ce qui amène la requête : une action de l'agent repousse la fin de session pour inactivité ; une requête que la page
/// envoie seule (battement de présence, P1-T11c) ne la repousse pas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Agent,
    Background,
}

/// Agent de la session si elle est utilisable à `now` ; enregistre l'activité au plus une fois par
/// `limits::SESSION_TOUCH_INTERVAL`, seulement si la session l'est encore et jamais pour un compte désactivé.
pub async fn find(
    conn: &mut PgConnection,
    hash: &SessionHash,
    now: Timestamp,
) -> Result<Option<SessionAgent>, SessionError> {
    find_for(conn, hash, now, Activity::Agent).await
}

/// Comme `find`, mais l'activité n'est enregistrée que pour `Activity::Agent`.
pub async fn find_for(
    conn: &mut PgConnection,
    hash: &SessionHash,
    now: Timestamp,
    activity: Activity,
) -> Result<Option<SessionAgent>, SessionError> {
    type Rights = Option<Vec<String>>;
    type Row = (String, String, bool, i64, String, bool, Vec<String>, Vec<Option<i64>>, Rights, Rights);
    // Le tableau des droits en vigueur (`role_rights`, P2-T39) vient avec la session : une requête de moins par écran.
    let row: Option<Row> = sqlx::query_as(
        "SELECT a.id::text, a.role::text, a.disabled_at IS NOT NULL,
                (extract(epoch FROM s.last_seen_at) * 1000000)::bigint, s.kind,
                coalesce(s.reauth_at > to_timestamp(0) + ($3 / 1000000) * interval '1 second' + ($3 % 1000000) * interval '1 microsecond'
                     AND s.reauth_at <= to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond', false),
                ARRAY(SELECT g.grant_name::text FROM agent_grants g WHERE g.agent_id = a.id ORDER BY g.grant_name),
                ARRAY(SELECT (extract(epoch FROM g.ends_at) * 1000000)::bigint FROM agent_grants g
                      WHERE g.agent_id = a.id ORDER BY g.grant_name),
                CASE WHEN r.next_at <= n.at THEN r.next_agent_rights ELSE r.agent_rights END,
                CASE WHEN r.next_at <= n.at THEN r.next_admin_rights ELSE r.admin_rights END
         FROM sessions s JOIN agents a ON a.id = s.agent_id
              CROSS JOIN (SELECT to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond' AS at) n
              LEFT JOIN role_rights r ON true
         WHERE s.id_hash = $1 AND session_usable(s, to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond')",
    )
    .bind(hash.0.as_slice())
    .bind(now.as_unix_micros())
    .bind(reauth_since(now)?)
    .fetch_optional(&mut *conn)
    .await?;
    let Some((agent, role, disabled, last_seen, kind, reauthenticated, names, ends, agents, admins)) = row else {
        return Ok(None);
    };
    let (agents, admins) = agents.zip(admins).ok_or(SessionError::Corrupt)?;
    let table = role_rights::table(&agents, &admins).map_err(|_| SessionError::Corrupt)?;
    if names.len() != ends.len() {
        return Err(SessionError::Corrupt);
    }
    let grants = names
        .iter()
        .zip(ends)
        .map(|(name, end)| crate::agents::stored_grant(name, end).ok_or(SessionError::Corrupt))
        .collect::<Result<Vec<_>, _>>()?;
    let agent = AgentId::parse(&agent).map_err(|_| SessionError::Corrupt)?;
    let role = Role::parse(&role).ok_or(SessionError::Corrupt)?;
    let kind = match kind.as_str() {
        "full" => SessionKind::Full,
        "recovery" => SessionKind::Recovery,
        _ => return Err(SessionError::Corrupt),
    };
    let state = if disabled { AccountState::Disabled } else { AccountState::Active };
    let idle = now.duration_since(Timestamp::from_unix_micros(last_seen)?);
    let touch = activity == Activity::Agent && state == AccountState::Active;
    if touch && idle.is_some_and(|idle| idle >= limits::SESSION_TOUCH_INTERVAL) {
        // La durée réglée a pu raccourcir depuis la lecture : une session finie ne redevient pas active.
        sqlx::query(
            "WITH n AS (SELECT to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond' AS at)
             UPDATE sessions s SET last_seen_at = n.at FROM n WHERE s.id_hash = $1 AND session_usable(s, n.at)",
        )
            .bind(hash.0.as_slice())
            .bind(now.as_unix_micros())
            .execute(conn)
            .await?;
    }
    Ok(Some(SessionAgent { agent, role, state, kind, reauthenticated, grants, table }))
}

/// Début de la fenêtre de ré-authentification : une signature plus ancienne (ou égale) ne vaut plus.
fn reauth_since(now: Timestamp) -> Result<i64, SessionError> {
    Ok(now.checked_sub(limits::REAUTH_VALIDITY)?.as_unix_micros())
}

/// Action sensible qu'une ré-authentification ouvre : son jeton ne vaut que pour elle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReauthPurpose {
    AddPasskey,
    RenewCodes,
    RemovePasskey,
    /// Un geste de l'écran Équipe (P5-T14d2b) : rôle, droits en plus, désactivation.
    ManageTeam,
    /// Effacement de cette personne, et d'elle seule (P2-T8b, D3).
    ErasePerson(ContactId),
    /// Export des données de cette personne, et d'elle seule (P2-T8b6, D3).
    ExportPerson(ContactId),
    /// Mettre en ligne ce contenu du bot, et lui seul (P5-T3c, AC-BOT-4) : l'empreinte montrée à la relecture.
    BotPublish(ContentDigest),
    /// Donner son accord à ce contenu, mis en ligne par une autre personne (V1).
    BotApprove(ContentDigest),
    /// Remettre en ligne le contenu de cette empreinte.
    BotRollback(ContentDigest),
    /// Mettre en ligne une seule correction : la version en ligne avec elle donne cette empreinte (P5-T6).
    BotFix(ContentDigest),
    /// Retirer un sujet, de même.
    BotWithdraw(ContentDigest),
    /// Relancer le bot sur la version de cette empreinte.
    BotResume(ContentDigest),
    /// Arrêter une deuxième fois en 24 heures le bot, sur la version de cette empreinte (V4).
    BotStop(ContentDigest),
    /// Confirmer cet écart d'un retour arrière, vu à cette révision des changements en attente.
    BotConfirm {
        mark: i64,
        revision: u64,
    },
    /// Importer ce fichier du bot, et lui seul (P5-T3d).
    BotImport(FileDigest),
    /// Exporter les changements en attente, ou cette version.
    BotExport(ExportOf),
    /// Caviarder cette version.
    BotRedact(u64),
    /// Durées de conservation et clôture automatique (P2-T8a, D20).
    SensitiveSettings,
    /// Préparer une copie de toutes les données (P2-T13d, D21).
    ExportEverything,
    /// Exporter le journal d'audit (P2-T24, D21).
    ExportAudit,
    /// Exporter les entrées des listes sans demande (P5-T16).
    ExportLists,
}

/// Empreinte SHA-256 du jeton de ré-authentification et de l'action visée : on ne peut la construire qu'en hachant un
/// jeton pour une action.
#[derive(PartialEq, Eq)]
pub struct ReauthTokenHash([u8; 32]);

impl ReauthTokenHash {
    #[must_use]
    pub fn of(token: &[u8; 32], purpose: ReauthPurpose) -> Self {
        let mut aim = Vec::new();
        let purpose: &[u8] = match purpose {
            ReauthPurpose::AddPasskey => b"waqf:reauth:add_passkey:",
            ReauthPurpose::RenewCodes => b"waqf:reauth:renew_codes:",
            ReauthPurpose::RemovePasskey => b"waqf:reauth:remove_passkey:",
            ReauthPurpose::ManageTeam => b"waqf:reauth:manage_team:",
            ReauthPurpose::ErasePerson(contact) => {
                aim.extend_from_slice(contact.as_uuid().as_bytes());
                b"waqf:reauth:erase_person:"
            }
            ReauthPurpose::ExportPerson(contact) => {
                aim.extend_from_slice(contact.as_uuid().as_bytes());
                b"waqf:reauth:export_person:"
            }
            ReauthPurpose::BotPublish(content) => {
                aim.extend_from_slice(content.as_bytes());
                b"waqf:reauth:bot_publish:"
            }
            ReauthPurpose::BotRollback(content) => {
                aim.extend_from_slice(content.as_bytes());
                b"waqf:reauth:bot_rollback:"
            }
            ReauthPurpose::BotFix(content) => {
                aim.extend_from_slice(content.as_bytes());
                b"waqf:reauth:bot_fix:"
            }
            ReauthPurpose::BotWithdraw(content) => {
                aim.extend_from_slice(content.as_bytes());
                b"waqf:reauth:bot_withdraw:"
            }
            ReauthPurpose::BotResume(content) => {
                aim.extend_from_slice(content.as_bytes());
                b"waqf:reauth:bot_resume:"
            }
            ReauthPurpose::BotApprove(content) => {
                aim.extend_from_slice(content.as_bytes());
                b"waqf:reauth:bot_approve:"
            }
            ReauthPurpose::BotStop(content) => {
                aim.extend_from_slice(content.as_bytes());
                b"waqf:reauth:bot_stop:"
            }
            ReauthPurpose::BotConfirm { mark, revision } => {
                aim.extend_from_slice(&mark.to_be_bytes());
                aim.extend_from_slice(&revision.to_be_bytes());
                b"waqf:reauth:bot_confirm:"
            }
            ReauthPurpose::BotImport(file) => {
                aim.extend_from_slice(file.as_bytes());
                b"waqf:reauth:bot_import:"
            }
            ReauthPurpose::BotExport(of) => {
                match of {
                    ExportOf::Pending => aim.push(0),
                    ExportOf::Version(number) => {
                        aim.push(1);
                        aim.extend_from_slice(&number.to_be_bytes());
                    }
                }
                b"waqf:reauth:bot_export:"
            }
            ReauthPurpose::BotRedact(version) => {
                aim.extend_from_slice(&version.to_be_bytes());
                b"waqf:reauth:bot_redact:"
            }
            ReauthPurpose::SensitiveSettings => b"waqf:reauth:sensitive_settings:",
            ReauthPurpose::ExportEverything => b"waqf:reauth:export_everything:",
            ReauthPurpose::ExportAudit => b"waqf:reauth:export_audit:",
            ReauthPurpose::ExportLists => b"waqf:reauth:export_lists:",
        };
        Self(Sha256::digest([purpose, &aim, token.as_slice()].concat()).into())
    }

    /// Octets de l'empreinte (tests) ; jamais journalisés.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for ReauthTokenHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ReauthTokenHash(<masquée>)")
    }
}

/// Ré-authentification dont la signature de passkey a été vérifiée par l'appelant (webauthn-rs) sur un défi propre à
/// `session`.
pub struct Reauth<'a> {
    pub session: &'a SessionHash,
    /// Session neuve qui remplace `session` (rotation à l'élévation, SECURITY §3).
    pub new_session: &'a SessionHash,
    /// Jeton remis à la page qui a fait la cérémonie, pour l'action visée.
    pub token: &'a ReauthTokenHash,
    /// Agent de la session : la passkey doit être la sienne, vérifié ici, en base.
    pub agent: AgentId,
    pub credential_id: &'a [u8],
    /// Nouvel état de la passkey, seulement s'il a changé.
    pub passkey_json: Option<&'a str>,
}

/// Ré-authentification de la session complète `session` d'`agent` (compte actif), avec une passkey de cet agent :
/// `session` est révoquée et remplacée par `new_session` (même échéance) qui porte `reauth_at` et le jeton ; puis
/// usage de la passkey et audit `agent.reauth`. Un cookie copié meurt ainsi à la ré-authentification. `false` (rien
/// d'écrit, même si la passkey disparaît entre-temps : point de sauvegarde) sinon.
pub async fn reauthenticate(
    tx: &mut Transaction<'_, Postgres>,
    reauth: Reauth<'_>,
    now: Timestamp,
) -> Result<bool, SessionError> {
    let mut step = tx.begin().await?;
    let done = reauthenticate_in(&mut step, reauth, now).await?;
    if done {
        step.commit().await?
    } else {
        step.rollback().await?
    }
    Ok(done)
}

async fn reauthenticate_in(
    tx: &mut Transaction<'_, Postgres>,
    reauth: Reauth<'_>,
    now: Timestamp,
) -> Result<bool, SessionError> {
    if !lock_account(tx, reauth.agent).await? {
        return Ok(false);
    }
    let opened = sqlx::query(
        "WITH old AS (
           UPDATE sessions s SET revoked_at = to_timestamp(0) + ($3 / 1000000) * interval '1 second' + ($3 % 1000000) * interval '1 microsecond'
           WHERE s.id_hash = $1 AND s.agent_id = $2::uuid AND s.kind = 'full'
             AND session_usable(s, to_timestamp(0) + ($3 / 1000000) * interval '1 second' + ($3 % 1000000) * interval '1 microsecond')
             AND EXISTS (SELECT 1 FROM agent_passkeys p JOIN agents a ON a.id = p.agent_id
                         WHERE p.credential_id = $4 AND p.agent_id = s.agent_id AND a.disabled_at IS NULL)
           RETURNING s.agent_id, s.expires_at)
         INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, reauth_at, reauth_token_hash)
         SELECT $5, old.agent_id,
                to_timestamp(0) + ($3 / 1000000) * interval '1 second' + ($3 % 1000000) * interval '1 microsecond',
                to_timestamp(0) + ($3 / 1000000) * interval '1 second' + ($3 % 1000000) * interval '1 microsecond',
                old.expires_at,
                to_timestamp(0) + ($3 / 1000000) * interval '1 second' + ($3 % 1000000) * interval '1 microsecond', $6
         FROM old",
    )
    .bind(reauth.session.0.as_slice())
    .bind(reauth.agent.as_uuid().to_string())
    .bind(now.as_unix_micros())
    .bind(reauth.credential_id)
    .bind(reauth.new_session.0.as_slice())
    .bind(reauth.token.0.as_slice())
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if opened == 0 || !passkeys::record_use(tx, reauth.agent, reauth.credential_id, reauth.passkey_json, now).await? {
        return Ok(false);
    }
    let entry = AuditEntry {
        actor: AuditActor::Agent(reauth.agent),
        action: AuditCode::from_static("agent.reauth")?,
        target: None,
        ip_hash: None,
        details: AuditDetails::new(),
    };
    audit::append(tx, &entry).await?;
    Ok(true)
}

/// Consomme, dans la transaction de l'action sensible, la ré-authentification récente de la session complète
/// `session` d'`agent`, sur présentation de son jeton pour cette action : `reauth_at` et le jeton remis à NULL. `false`
/// (rien d'écrit) si elle manque, a servi, a expiré ou si le jeton ne correspond pas ; l'appelant annule alors l'action.
pub async fn consume_reauth(
    tx: &mut Transaction<'_, Postgres>,
    session: &SessionHash,
    agent: AgentId,
    token: &ReauthTokenHash,
    now: Timestamp,
) -> Result<bool, SessionError> {
    Ok(lock_account(tx, agent).await? && consume_reauth_only(tx, session, agent, token, now).await?)
}

/// Comme `consume_reauth`, sans prendre le compte : pour une action qui verrouille ensuite des demandes, où une
/// assignation tient déjà la demande et attend le compte (`erasure::erase`).
pub(crate) async fn consume_reauth_only(
    tx: &mut Transaction<'_, Postgres>,
    session: &SessionHash,
    agent: AgentId,
    token: &ReauthTokenHash,
    now: Timestamp,
) -> Result<bool, SessionError> {
    let consumed = sqlx::query(
        "UPDATE sessions s SET reauth_at = NULL, reauth_token_hash = NULL
         WHERE s.id_hash = $1 AND s.agent_id = $2::uuid AND s.kind = 'full' AND s.reauth_token_hash = $5
           AND session_usable(s, to_timestamp(0) + ($3 / 1000000) * interval '1 second' + ($3 % 1000000) * interval '1 microsecond')
           AND s.reauth_at > to_timestamp(0) + ($4 / 1000000) * interval '1 second' + ($4 % 1000000) * interval '1 microsecond'
           AND s.reauth_at <= to_timestamp(0) + ($3 / 1000000) * interval '1 second' + ($3 % 1000000) * interval '1 microsecond'",
    )
    .bind(session.0.as_slice())
    .bind(agent.as_uuid().to_string())
    .bind(now.as_unix_micros())
    .bind(reauth_since(now)?)
    .bind(token.0.as_slice())
    .execute(&mut **tx)
    .await?
    .rows_affected();
    Ok(consumed == 1)
}

/// Déconnexion : révoque la session de ce jeton si elle est utilisable, quel que soit son genre (une session
/// « recovery » aussi : poste partagé), et l'inscrit à l'audit dans la même transaction. L'acteur est l'agent de la
/// session, lu en base, jamais pris dans la requête. `false` si rien n'a été révoqué.
pub async fn revoke(
    tx: &mut Transaction<'_, Postgres>,
    hash: &SessionHash,
    now: Timestamp,
) -> Result<bool, SessionError> {
    let conn: &mut PgConnection = tx;
    let agent: Option<String> = sqlx::query_scalar(
        "UPDATE sessions s SET revoked_at = to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond'
         WHERE s.id_hash = $1 AND session_usable(s, to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond')
         RETURNING s.agent_id::text",
    )
    .bind(hash.0.as_slice())
    .bind(now.as_unix_micros())
    .fetch_optional(&mut *conn)
    .await?;
    let Some(agent) = agent else { return Ok(false) };
    let agent = AgentId::parse(&agent).map_err(|_| SessionError::Corrupt)?;
    let entry = AuditEntry {
        actor: AuditActor::Agent(agent),
        action: AuditCode::from_static("agent.logout")?,
        target: None,
        ip_hash: None,
        details: AuditDetails::new(),
    };
    audit::append(conn, &entry).await?;
    Ok(true)
}

/// « Déconnecter mes autres sessions » : révoque toutes les sessions de l'agent de `principal` sauf `current`, prévient
/// l'agent par email (outbox `notify_agent`) si au moins une l'a été, et l'inscrit à l'audit dans la même transaction.
/// Renvoie le nombre de sessions révoquées.
pub async fn revoke_others(
    tx: &mut Transaction<'_, Postgres>,
    current: &SessionHash,
    principal: &Principal,
    now: Timestamp,
) -> Result<u64, SessionError> {
    let conn: &mut PgConnection = tx;
    let revoked = sqlx::query(
        "UPDATE sessions SET revoked_at = to_timestamp(0) + ($3 / 1000000) * interval '1 second' + ($3 % 1000000) * interval '1 microsecond'
         WHERE agent_id = $1::uuid AND id_hash <> $2 AND revoked_at IS NULL",
    )
    .bind(principal.agent().as_uuid().to_string())
    .bind(current.0.as_slice())
    .bind(now.as_unix_micros())
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if revoked > 0 {
        // Une alerte par action : clé tirée de la session courante et de l'instant.
        let key = alert_key("agent.sessions_revoked", current);
        sqlx::query(
            "INSERT INTO outbox (kind, idempotency_key, payload)
             VALUES ('notify_agent', $1, jsonb_build_object('template', 'agent_sessions_revoked', 'agent_id', $2::text, 'about', $2::text))",
        )
        .bind(format!("{key}:{}", now.as_unix_micros()))
        .bind(principal.agent().as_uuid().to_string())
        .execute(&mut *conn)
        .await?;
    }
    let entry = AuditEntry {
        actor: AuditActor::Agent(principal.agent()),
        action: AuditCode::from_static("agent.sessions.revoked_others")?,
        target: None,
        ip_hash: None,
        details: AuditDetails::new(),
    };
    audit::append(conn, &entry).await?;
    Ok(revoked)
}

/// Connexion dont la signature de passkey a été vérifiée par l'appelant (webauthn-rs, compteur de signatures compris).
pub struct Login<'a> {
    /// Agent à qui appartient la passkey : vérifié ici, en base.
    pub agent: AgentId,
    pub credential_id: &'a [u8],
    /// Nouvel état de la passkey, seulement s'il a changé.
    pub passkey_json: Option<&'a str>,
    pub new_session: &'a SessionHash,
    /// Session déjà présente dans ce navigateur : révoquée (pas de fixation de session).
    pub old_session: Option<&'a SessionHash>,
    pub ip_hash: IpHash,
}

#[derive(Debug)]
pub struct LoggedIn {
    /// Moins de 2 passkeys : rappel « ajoutez une 2ᵉ passkey » (SPEC F-AUTH-3, AC-AUTH-5).
    pub remind_second_passkey: bool,
}

/// Enregistre la connexion dans la transaction : usage de la passkey, ancienne session révoquée, nouvelle session,
/// alerte par email (outbox `notify_agent`, F-AUTH-6), puis l'audit `agent.login` en dernier, sans donnée personnelle.
/// `None` (rien d'écrit) si la passkey n'est pas celle d'un agent actif.
pub async fn login(
    tx: &mut Transaction<'_, Postgres>,
    login: Login<'_>,
    now: Timestamp,
) -> Result<Option<LoggedIn>, SessionError> {
    let agent = login.agent;
    if !lock_account(tx, agent).await?
        || !passkeys::record_use(tx, agent, login.credential_id, login.passkey_json, now).await?
    {
        return Ok(None);
    }
    revoke_browser_session(tx, login.old_session, now).await?;
    create(tx, login.new_session, agent, now).await?;
    let conn: &mut PgConnection = tx;
    let passkeys: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_passkeys WHERE agent_id = $1::uuid")
        .bind(agent.as_uuid().to_string())
        .fetch_one(&mut *conn)
        .await?;
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload)
         VALUES ('notify_agent', $1, jsonb_build_object('template', 'agent_login', 'agent_id', $2::text, 'about', $2::text))",
    )
    .bind(alert_key("agent.login", login.new_session))
    .bind(agent.as_uuid().to_string())
    .execute(&mut *conn)
    .await?;
    let entry = AuditEntry {
        actor: AuditActor::Agent(agent),
        action: AuditCode::from_static("agent.login")?,
        target: None,
        ip_hash: Some(login.ip_hash),
        details: AuditDetails::new(),
    };
    audit::append(conn, &entry).await?;
    Ok(Some(LoggedIn { remind_second_passkey: passkeys < 2 }))
}

/// Signature valide mais compteur de signatures en recul (passkey peut-être copiée) : la connexion est refusée par
/// l'appelant, et ce refus inscrit à l'audit au nom du système, avec l'agent visé et l'empreinte de l'IP.
pub async fn counter_regression(conn: &mut PgConnection, agent: AgentId, ip_hash: IpHash) -> Result<(), SessionError> {
    let entry = AuditEntry {
        actor: AuditActor::System,
        action: AuditCode::from_static("agent.login.counter_regression")?,
        target: Some(AuditTarget::new("agent", agent.as_uuid())?),
        ip_hash: Some(ip_hash),
        details: AuditDetails::new(),
    };
    audit::append(conn, &entry).await?;
    Ok(())
}
