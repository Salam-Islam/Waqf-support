//! Changements de l'équipe (P5-T14d1, SPEC §0, F-RBAC-4 et 5) : changer un rôle, donner ou retirer des droits en plus,
//! désactiver ou réactiver un compte. Chaque geste exige `CanManageTeam` (D16) ; l'auteur et la cible sont relus sous
//! verrou dans la transaction (rôle de l'auteur égal à celui de sa session et équipe toujours à lui, sinon `Stale`), puis `rights::may_change`
//! décide (G8 : jamais son propre compte ; G10 : un administrateur ne touche ni aux administrateurs ni aux
//! propriétaires ; aucun propriétaire n'est nommé ni touché ici, G9). Un changement de rôle et une désactivation
//! retirent les droits en plus ; retirer un droit retire ceux qui en dépendent. Chaque changement est écrit au journal
//! (sans adresse) et annoncé à la personne, à chaque administrateur et à chaque propriétaire actifs, dans la même
//! transaction (G5). Un geste qui ne change rien n'écrit rien (sauf la fermeture des sessions, toujours au journal).

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget, AuditValue};
use domain::authz::CanManageTeam;
use domain::rights::{self, Access, Extra, Extras, Grant, GrantError, GrantLength, ManageError, Right, TeamChange};
use domain::{AgentId, EmailAddress, Role, Timestamp};
use sqlx::{Connection, PgConnection, Postgres, Transaction};

use crate::agents::{self, stored_grant};
use crate::audit;
use crate::invitations::{self, ACCEPT_LOCK, InvitationError, TokenHash, role_entry};
use crate::role_rights;

#[derive(Debug, thiserror::Error)]
pub enum TeamError {
    #[error(transparent)]
    Refused(#[from] ManageError),
    #[error(transparent)]
    Grants(#[from] GrantError),
    #[error("compte introuvable")]
    NotFound,
    /// Un droit en plus ne se donne pas à un compte désactivé (il reviendrait à la réactivation).
    #[error("compte désactivé")]
    Disabled,
    /// Le rôle de l'auteur a changé, ou son compte est désactivé, depuis l'ouverture de sa session.
    #[error("vos droits ont changé : rechargez la page")]
    Stale,
    /// L'adresse invitée est déjà celle d'un compte de l'équipe (actif ou désactivé).
    #[error("adresse déjà dans l'équipe")]
    Taken,
    #[error(transparent)]
    Invitation(#[from] InvitationError),
    #[error("base de données ({code:?})")]
    Database { code: Option<String> },
    #[error(transparent)]
    Audit(#[from] audit::AuditStoreError),
    #[error("ligne illisible")]
    Corrupt,
}

impl From<sqlx::Error> for TeamError {
    fn from(error: sqlx::Error) -> Self {
        crate::tally::note_error(&error);
        match error {
            sqlx::Error::Database(e) => TeamError::Database { code: e.code().map(|c| c.into_owned()) },
            _ => TeamError::Database { code: None },
        }
    }
}

/// Invite une personne avec un rôle que l'auteur peut donner (G10 ; ni propriétaire ni `kb_editor`) ; le lien porte
/// le jeton dont `hash` est l'empreinte. Journal : le rôle, jamais l'adresse.
pub async fn invite(
    conn: &mut PgConnection,
    cap: &CanManageTeam,
    hash: &TokenHash,
    email: &EmailAddress,
    role: Role,
    now: Timestamp,
) -> Result<(), TeamError> {
    let mut tx = conn.begin().await?;
    let done = invite_in(&mut tx, cap, hash, email, role, now).await;
    finish(tx, done).await
}

async fn invite_in(
    tx: &mut Transaction<'_, Postgres>,
    cap: &CanManageTeam,
    hash: &TokenHash,
    email: &EmailAddress,
    role: Role,
    now: Timestamp,
) -> Result<(), TeamError> {
    let author = lock(tx, cap, cap.agent(), now).await?.author;
    rights::may_change(cap.agent(), author, &TeamChange::Invite { role })?;
    // Même verrou que l'acceptation : aucun compte ne naît de cette adresse entre le contrôle et la validation.
    sqlx::query("SET LOCAL lock_timeout = '2s'").execute(&mut **tx).await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(ACCEPT_LOCK).execute(&mut **tx).await?;
    // Déjà un compte, ou déjà un lien en attente pour cette adresse (même suspendu : son créateur n'a plus le droit,
    // mais pourrait le retrouver) : un seul à la fois. Le lien du tout premier compte (sans créateur) est mort : il
    // existe déjà un compte.
    let taken: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM agents WHERE email = $1::citext)
             OR EXISTS (SELECT 1 FROM agent_invitations i WHERE i.email = $1::citext
                          AND i.created_by IS NOT NULL AND i.used_at IS NULL
                          AND i.expires_at > to_timestamp(0) + ($2 / 1000000) * interval '1 second'
                                                                   + ($2 % 1000000) * interval '1 microsecond')",
    )
    .bind(email.as_str())
    .bind(now.as_unix_micros())
    .fetch_one(&mut **tx)
    .await?;
    if taken {
        return Err(TeamError::Taken);
    }
    invitations::create(tx, hash, email, role, cap.agent(), now).await?;
    let entry = role_entry(AuditActor::Agent(cap.agent()), "team.invitation.created", None, role)
        .map_err(|_| TeamError::Corrupt)?;
    audit::append(tx, &entry).await?;
    Ok(())
}

/// Invitation encore acceptable, telle que la page d'invitation la montre à qui aurait pu la créer.
#[derive(Debug)]
pub struct OpenInvitation {
    email: String,
    role: Role,
    expires_at: Timestamp,
}

impl OpenInvitation {
    #[must_use]
    pub fn email(&self) -> &str {
        &self.email
    }

    #[must_use]
    pub fn role(&self) -> Role {
        self.role
    }

    #[must_use]
    pub fn expires_at(&self) -> Timestamp {
        self.expires_at
    }
}

/// Rôles avec lesquels l'auteur peut inviter : il ne voit et ne retire que ces invitations-là (G10).
fn invitable(cap: &CanManageTeam) -> Vec<&'static str> {
    Role::ALL
        .into_iter()
        .filter(|role| rights::may_change(cap.agent(), cap.access(), &TeamChange::Invite { role: *role }).is_ok())
        .map(|role| role.as_str())
        .collect()
}

/// Les liens ni utilisés ni expirés que l'auteur aurait pu créer (même suspendus parce que leur créateur a perdu son
/// rôle : ils revivraient s'il le retrouvait), le plus proche de sa fin d'abord, au plus `max` ; `true` si la liste
/// est coupée.
pub async fn open_invitations(
    conn: &mut PgConnection,
    cap: &CanManageTeam,
    max: u16,
    now: Timestamp,
) -> Result<(Vec<OpenInvitation>, bool), TeamError> {
    let rows: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT i.email::text, i.role::text, (extract(epoch FROM i.expires_at) * 1000000)::bigint
         FROM agent_invitations i
         WHERE i.role::text = ANY($1)
           AND i.used_at IS NULL AND i.expires_at > to_timestamp(0) + ($2 / 1000000) * interval '1 second'
                                                     + ($2 % 1000000) * interval '1 microsecond'
         ORDER BY i.expires_at, i.email LIMIT $3",
    )
    .bind(invitable(cap))
    .bind(now.as_unix_micros())
    .bind(i64::from(max) + 1)
    .fetch_all(conn)
    .await?;
    let cut = rows.len() > usize::from(max);
    let open = rows
        .into_iter()
        .take(usize::from(max))
        .map(|(email, role, end)| {
            let role = Role::parse(&role).ok_or(TeamError::Corrupt)?;
            let expires_at = Timestamp::from_unix_micros(end).map_err(|_| TeamError::Corrupt)?;
            Ok(OpenInvitation { email, role, expires_at })
        })
        .collect::<Result<Vec<_>, TeamError>>()?;
    Ok((open, cut))
}

/// Retire les liens en attente (même suspendus) envoyés à cette adresse avec un rôle que l'auteur peut donner ;
/// sinon `NotFound`. Une entrée de journal par lien, avec son rôle et son créateur.
pub async fn revoke_invitation(
    conn: &mut PgConnection,
    cap: &CanManageTeam,
    email: &EmailAddress,
    now: Timestamp,
) -> Result<(), TeamError> {
    let mut tx = conn.begin().await?;
    let done = revoke_invitation_in(&mut tx, cap, email, now).await;
    finish(tx, done).await
}

async fn revoke_invitation_in(
    tx: &mut Transaction<'_, Postgres>,
    cap: &CanManageTeam,
    email: &EmailAddress,
    now: Timestamp,
) -> Result<(), TeamError> {
    lock(tx, cap, cap.agent(), now).await?;
    sqlx::query("SET LOCAL lock_timeout = '2s'").execute(&mut **tx).await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(ACCEPT_LOCK).execute(&mut **tx).await?;
    let gone: Vec<(String, Option<String>)> = sqlx::query_as(
        "DELETE FROM agent_invitations i
         WHERE i.email = $1::citext AND i.role::text = ANY($2)
           AND i.used_at IS NULL AND i.expires_at > to_timestamp(0) + ($3 / 1000000) * interval '1 second'
                                                     + ($3 % 1000000) * interval '1 microsecond'
         RETURNING i.role::text, i.created_by::text",
    )
    .bind(email.as_str())
    .bind(invitable(cap))
    .bind(now.as_unix_micros())
    .fetch_all(&mut **tx)
    .await?;
    if gone.is_empty() {
        return Err(TeamError::NotFound);
    }
    for (role, created_by) in gone {
        let role = Role::parse(&role).ok_or(TeamError::Corrupt)?;
        let mut entry = role_entry(AuditActor::Agent(cap.agent()), "team.invitation.revoked", None, role)
            .map_err(|_| TeamError::Corrupt)?;
        if let Some(by) = created_by.as_deref().and_then(|id| AgentId::parse(id).ok()) {
            let key = AuditCode::from_static("created_by").map_err(|_| TeamError::Corrupt)?;
            entry.details.insert(key, AuditValue::Id(by.as_uuid())).map_err(|_| TeamError::Corrupt)?;
        }
        audit::append(tx, &entry).await?;
    }
    Ok(())
}

pub async fn set_role(
    conn: &mut PgConnection,
    cap: &CanManageTeam,
    target: AgentId,
    to: Role,
    now: Timestamp,
) -> Result<(), TeamError> {
    let mut tx = conn.begin().await?;
    let done = set_role_in(&mut tx, cap, target, to, now).await;
    finish(tx, done).await
}

async fn set_role_in(
    tx: &mut Transaction<'_, Postgres>,
    cap: &CanManageTeam,
    target: AgentId,
    to: Role,
    now: Timestamp,
) -> Result<(), TeamError> {
    let Locked { author, role: from, disabled } = lock(tx, cap, target, now).await?;
    rights::may_change(cap.agent(), author, &TeamChange::SetRole { target, from, to })?;
    // Un compte désactivé garde son rôle : le changer en cachette le rendrait autre à sa réactivation.
    if disabled {
        return Err(TeamError::Disabled);
    }
    sqlx::query("UPDATE agents SET role = $2::agent_role WHERE id = $1::uuid")
        .bind(target.to_string())
        .bind(to.as_str())
        .execute(&mut **tx)
        .await?;
    agents::security_changed(tx, target, now).await?;
    agents::sponsored(tx, target, cap.agent()).await?;
    let mut details = revoked(&drop_grants(tx, target, &Extra::ALL).await?)?;
    details.extend([("from", code(from.as_str())?), ("to", code(to.as_str())?)]);
    // Nommer un administrateur a son annonce à part (demande du propriétaire, 19 déc. 2026).
    let template = if to == Role::Admin { "team_admin_named" } else { "team_role_changed" };
    announce(tx, cap, target, "team.role.changed", template, details, now).await?;
    Ok(())
}

/// Donne ces droits en plus à un agent actif, maintenant ; une liste vide ne fait rien ; un droit déjà donné est remplacé (nouvelle date, nouvelle fin).
/// Les dépendances (D11 exige D10, D14 exige D13) se comptent avec les droits encore actifs.
pub async fn grant(
    conn: &mut PgConnection,
    cap: &CanManageTeam,
    target: AgentId,
    wanted: &[(Extra, GrantLength)],
    now: Timestamp,
) -> Result<(), TeamError> {
    let mut tx = conn.begin().await?;
    let done = grant_in(&mut tx, cap, target, wanted, now).await;
    finish(tx, done).await
}

async fn grant_in(
    tx: &mut Transaction<'_, Postgres>,
    cap: &CanManageTeam,
    target: AgentId,
    wanted: &[(Extra, GrantLength)],
    now: Timestamp,
) -> Result<(), TeamError> {
    let Locked { author, role, disabled } = lock(tx, cap, target, now).await?;
    rights::may_change(cap.agent(), author, &TeamChange::SetExtras { target, role })?;
    if disabled {
        return Err(TeamError::Disabled);
    }
    let mut new = Vec::new();
    for extra in Extra::ALL {
        if let Some((_, length)) = wanted.iter().rev().find(|(e, _)| *e == extra) {
            new.push(Grant::new(extra, now, *length)?);
        }
    }
    if new.iter().any(|grant| !author.may_give(grant.extra())) {
        return Err(TeamError::Refused(ManageError::NotAllowed));
    }
    let held = held(tx, target).await?;
    let all: Vec<Extra> = rights::active_extras(&held, now).iter().chain(new.iter().map(Grant::extra)).collect();
    Access::new(role, Extras::from_list(&all), role_rights::held(tx, now).await.map_err(|_| TeamError::Corrupt)?)?;
    if new.is_empty() {
        return Ok(());
    }
    agents::security_changed(tx, target, now).await?;
    agents::sponsored(tx, target, cap.agent()).await?;
    let extras: Vec<Extra> = new.iter().map(Grant::extra).collect();
    drop_grants(tx, target, &extras).await?;
    let mut details = Vec::new();
    for grant in &new {
        sqlx::query(
            "INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at, ends_at)
             VALUES ($1::uuid, $2::agent_grant, $3::uuid,
                     to_timestamp(0) + ($4 / 1000000) * interval '1 second' + ($4 % 1000000) * interval '1 microsecond',
                     to_timestamp(0) + ($5 / 1000000) * interval '1 second' + ($5 % 1000000) * interval '1 microsecond')",
        )
        .bind(target.to_string())
        .bind(grant.extra().as_str())
        .bind(cap.agent().to_string())
        .bind(now.as_unix_micros())
        .bind(grant.ends_at().map(|end| end.as_unix_micros()))
        .execute(&mut **tx)
        .await?;
        let end = match grant.ends_at() {
            Some(end) => AuditValue::Int(end.as_unix_micros()),
            None => code("none")?,
        };
        details.push((grant.extra().as_str(), end));
    }
    announce(tx, cap, target, "team.rights.granted", "team_rights_changed", details, now).await?;
    Ok(())
}

/// Retire ce droit en plus et ceux qui en dépendent (D10 emporte D11, D13 emporte D14).
pub async fn revoke(
    conn: &mut PgConnection,
    cap: &CanManageTeam,
    target: AgentId,
    extra: Extra,
    now: Timestamp,
) -> Result<(), TeamError> {
    let mut tx = conn.begin().await?;
    let done = revoke_in(&mut tx, cap, target, &[extra], now).await;
    finish(tx, done).await
}

/// Retire `remove` (avec ce qui en dépend) puis coche `give`, tout ou rien : un geste de l'écran Équipe, annoncé
/// au plus une fois pour les retraits et une fois pour les ajouts (G5).
pub async fn change_extras(
    conn: &mut PgConnection,
    cap: &CanManageTeam,
    target: AgentId,
    give: &[(Extra, GrantLength)],
    remove: &[Extra],
    now: Timestamp,
) -> Result<(), TeamError> {
    let mut tx = conn.begin().await?;
    let done = match revoke_in(&mut tx, cap, target, remove, now).await {
        Ok(()) => grant_in(&mut tx, cap, target, give, now).await,
        Err(error) => Err(error),
    };
    finish(tx, done).await
}

async fn revoke_in(
    tx: &mut Transaction<'_, Postgres>,
    cap: &CanManageTeam,
    target: AgentId,
    remove: &[Extra],
    now: Timestamp,
) -> Result<(), TeamError> {
    let Locked { author, role, .. } = lock(tx, cap, target, now).await?;
    rights::may_change(cap.agent(), author, &TeamChange::SetExtras { target, role })?;
    let gone: Vec<Extra> = Extra::ALL
        .into_iter()
        .filter(|e| remove.contains(e) || e.requires().is_some_and(|needed| remove.contains(&needed)))
        .collect();
    let gone = drop_grants(tx, target, &gone).await?;
    if gone.is_empty() {
        return Ok(());
    }
    announce(tx, cap, target, "team.rights.revoked", "team_rights_changed", revoked(&gone)?, now).await?;
    Ok(())
}

/// Désactive (sessions fermées, droits en plus retirés, lien de remise à zéro effacé) ou réactive un compte.
pub async fn set_disabled(
    conn: &mut PgConnection,
    cap: &CanManageTeam,
    target: AgentId,
    disabled: bool,
    now: Timestamp,
) -> Result<(), TeamError> {
    let mut tx = conn.begin().await?;
    let done = set_disabled_in(&mut tx, cap, target, disabled, now).await;
    finish(tx, done).await
}

async fn set_disabled_in(
    tx: &mut Transaction<'_, Postgres>,
    cap: &CanManageTeam,
    target: AgentId,
    disabled: bool,
    now: Timestamp,
) -> Result<(), TeamError> {
    let Locked { author, role, disabled: was } = lock(tx, cap, target, now).await?;
    rights::may_change(cap.agent(), author, &TeamChange::Account { target, role })?;
    if was == disabled {
        return Ok(());
    }
    let at = disabled.then_some(now.as_unix_micros());
    sqlx::query(
        "UPDATE agents
         SET disabled_at = to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond'
         WHERE id = $1::uuid",
    )
    .bind(target.to_string())
    .bind(at)
    .execute(&mut **tx)
    .await?;
    // À la réactivation aussi : une session ouverte pendant la désactivation redeviendrait utilisable.
    revoke_sessions(tx, target, now).await?;
    let (action, template, details) = if disabled {
        crate::recovery::drop_reset(tx, target).await?;
        // Un accord donné avant la désactivation ne revit pas à la réactivation (P5-T3c).
        sqlx::query("DELETE FROM bot_approvals WHERE approver_id = $1::uuid")
            .bind(target.to_string())
            .execute(&mut **tx)
            .await?;
        let gone = drop_grants(tx, target, &Extra::ALL).await?;
        ("team.account.disabled", "team_account_disabled", revoked(&gone)?)
    } else {
        ("team.account.enabled", "team_account_enabled", Vec::new())
    };
    announce(tx, cap, target, action, template, details, now).await?;
    Ok(())
}

/// Révoque toutes les sessions non révoquées de ce compte.
async fn revoke_sessions(
    tx: &mut Transaction<'_, Postgres>,
    target: AgentId,
    now: Timestamp,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE sessions
         SET revoked_at = to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond'
         WHERE agent_id = $1::uuid AND revoked_at IS NULL",
    )
    .bind(target.to_string())
    .bind(now.as_unix_micros())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Ferme toutes les sessions d'un compte (F-AUTH-4), sans toucher à son rôle ni à ses droits en plus. Toujours écrit au
/// journal ; annoncé seulement si une session encore utilisable a été fermée.
pub async fn close_sessions(
    conn: &mut PgConnection,
    cap: &CanManageTeam,
    target: AgentId,
    now: Timestamp,
) -> Result<(), TeamError> {
    let mut tx = conn.begin().await?;
    let done = close_sessions_in(&mut tx, cap, target, now).await;
    finish(tx, done).await
}

async fn close_sessions_in(
    tx: &mut Transaction<'_, Postgres>,
    cap: &CanManageTeam,
    target: AgentId,
    now: Timestamp,
) -> Result<(), TeamError> {
    let Locked { author, role, .. } = lock(tx, cap, target, now).await?;
    rights::may_change(cap.agent(), author, &TeamChange::Account { target, role })?;
    let usable: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM sessions s WHERE s.agent_id = $1::uuid
           AND session_usable(s, to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond'))",
    )
    .bind(target.to_string())
    .bind(now.as_unix_micros())
    .fetch_one(&mut **tx)
    .await?;
    revoke_sessions(tx, target, now).await?;
    let seq = journal(tx, cap, target, "team.sessions.closed", Vec::new()).await?;
    if usable {
        notify(tx, target, "team_sessions_closed", seq, now).await?;
    }
    Ok(())
}

/// Valide la transaction si le geste a réussi ; l'annule tout de suite sinon, pour ne pas garder les verrous tant
/// que la connexion n'est pas rendue.
async fn finish(tx: Transaction<'_, Postgres>, done: Result<(), TeamError>) -> Result<(), TeamError> {
    match done {
        Ok(()) => tx.commit().await?,
        Err(_) => tx.rollback().await?,
    }
    done
}

/// Prend le compte de l'auteur et celui de `target` avant tout autre verrou du geste (sa ré-authentification comprise),
/// dans l'ordre des identifiants : deux personnes qui agissent l'une sur l'autre se suivent, et la seconde est refusée
/// (`Stale`) si la première a changé ses droits. Un compte visé absent se dit au geste lui-même.
pub async fn hold(
    tx: &mut Transaction<'_, Postgres>,
    cap: &CanManageTeam,
    target: AgentId,
    now: Timestamp,
) -> Result<(), TeamError> {
    match lock(tx, cap, target, now).await {
        Ok(_) | Err(TeamError::NotFound) => Ok(()),
        Err(error) => Err(error),
    }
}

/// L'auteur, avec les droits que son rôle donne à cet instant, et la cible.
struct Locked {
    author: Access,
    role: Role,
    disabled: bool,
}

/// Verrouille l'auteur et la cible (dans l'ordre des identifiants, comme `owners::remove`). L'auteur doit être actif, avec
/// le rôle de sa session, et gérer encore l'équipe (D16) selon le tableau des droits relu ici.
async fn lock(
    tx: &mut Transaction<'_, Postgres>,
    cap: &CanManageTeam,
    target: AgentId,
    now: Timestamp,
) -> Result<Locked, TeamError> {
    let ids = vec![cap.agent().to_string(), target.to_string()];
    let rows: Vec<(String, String, bool)> = sqlx::query_as(
        "SELECT id::text, role::text, disabled_at IS NOT NULL FROM agents WHERE id = ANY($1::uuid[]) ORDER BY id
         FOR UPDATE",
    )
    .bind(&ids)
    .fetch_all(&mut **tx)
    .await?;
    let find = |id: AgentId| rows.iter().find(|(row, _, _)| *row == id.to_string());
    match find(cap.agent()) {
        Some((_, role, false)) if Role::parse(role) == Some(cap.role()) => {}
        _ => return Err(TeamError::Stale),
    }
    let table = role_rights::held(tx, now).await.map_err(|_| TeamError::Corrupt)?;
    // Ses droits en plus n'y comptent pas : aucun ne donne D16, et ils ne se donnent pas en cascade (F-RBAC-4).
    let author = Access::new(cap.role(), Extras::EMPTY, table)?;
    if !author.allows(Right::ManageTeam) {
        return Err(TeamError::Stale);
    }
    let (_, role, disabled) = find(target).ok_or(TeamError::NotFound)?;
    Ok(Locked { author, role: Role::parse(role).ok_or(TeamError::Corrupt)?, disabled: *disabled })
}

/// Droits en plus enregistrés pour cet agent, échus compris.
async fn held(tx: &mut Transaction<'_, Postgres>, target: AgentId) -> Result<Vec<Grant>, TeamError> {
    let rows: Vec<(String, Option<i64>)> = sqlx::query_as(
        "SELECT grant_name::text, (extract(epoch FROM ends_at) * 1000000)::bigint FROM agent_grants
         WHERE agent_id = $1::uuid",
    )
    .bind(target.to_string())
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter().map(|(name, end)| stored_grant(&name, end).ok_or(TeamError::Corrupt)).collect()
}

/// Retire ces droits en plus ; rend ceux qui étaient vraiment enregistrés, pour le journal.
async fn drop_grants(
    tx: &mut Transaction<'_, Postgres>,
    target: AgentId,
    extras: &[Extra],
) -> Result<Vec<Extra>, TeamError> {
    let names: Vec<&str> = extras.iter().map(|e| e.as_str()).collect();
    let gone: Vec<String> = sqlx::query_scalar(
        "DELETE FROM agent_grants WHERE agent_id = $1::uuid AND grant_name::text = ANY($2)
         RETURNING grant_name::text",
    )
    .bind(target.to_string())
    .bind(&names)
    .fetch_all(&mut **tx)
    .await?;
    gone.iter().map(|name| Extra::parse(name).ok_or(TeamError::Corrupt)).collect()
}

/// Détails d'audit des droits retirés : un code par droit.
fn revoked(gone: &[Extra]) -> Result<Vec<(&'static str, AuditValue)>, TeamError> {
    gone.iter().map(|e| Ok((e.as_str(), code("revoked")?))).collect()
}

fn code(text: &'static str) -> Result<AuditValue, TeamError> {
    Ok(AuditValue::Code(AuditCode::from_static(text).map_err(|_| TeamError::Corrupt)?))
}

/// Ligne d'audit (auteur, cible, détails sans adresse) et annonce à la personne (même désactivée : elle apprend
/// pourquoi elle ne se connecte plus) et à toute l'administration active.
async fn announce(
    tx: &mut Transaction<'_, Postgres>,
    cap: &CanManageTeam,
    target: AgentId,
    action: &'static str,
    template: &str,
    values: Vec<(&'static str, AuditValue)>,
    now: Timestamp,
) -> Result<(), TeamError> {
    let seq = journal(tx, cap, target, action, values).await?;
    notify(tx, target, template, seq, now).await
}

/// Ligne du journal ; son numéro.
async fn journal(
    tx: &mut Transaction<'_, Postgres>,
    cap: &CanManageTeam,
    target: AgentId,
    action: &'static str,
    values: Vec<(&'static str, AuditValue)>,
) -> Result<i64, TeamError> {
    let corrupt = |_| TeamError::Corrupt;
    let mut details = AuditDetails::new();
    for (key, value) in values {
        details.insert(AuditCode::from_static(key).map_err(corrupt)?, value).map_err(corrupt)?;
    }
    let entry = AuditEntry {
        actor: AuditActor::Agent(cap.agent()),
        action: AuditCode::from_static(action).map_err(corrupt)?,
        target: Some(AuditTarget::new("agent", target.as_uuid()).map_err(corrupt)?),
        ip_hash: None,
        details,
    };
    Ok(audit::append(tx, &entry).await?)
}

/// Annonce, liée à la ligne `seq` du journal : à la personne, aux administrateurs et aux propriétaires actifs.
async fn notify(
    tx: &mut Transaction<'_, Postgres>,
    target: AgentId,
    template: &str,
    seq: i64,
    now: Timestamp,
) -> Result<(), TeamError> {
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload)
         SELECT 'notify_agent', $1 || ':' || $2 || ':' || id,
                jsonb_build_object('template', $1::text, 'agent_id', id::text, 'about', $3::text, 'at_us', $4::bigint)
         FROM agents WHERE id = $3::uuid OR (disabled_at IS NULL AND role IN ('admin', 'owner'))",
    )
    .bind(template)
    .bind(seq)
    .bind(target.to_string())
    .bind(now.as_unix_micros())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Un compte actif, tel que le montre la page « Équipe » (G12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub agent: AgentId,
    pub name: String,
    pub role: Role,
    /// Droits en plus encore actifs, avec leur date de fin.
    pub grants: Vec<Grant>,
    /// Dernière activité d'une de ses sessions.
    pub last_seen: Option<Timestamp>,
}

/// Les comptes actifs, par nom (collation ICU, ADR 0013), au plus `max` (`truncated` s'il y en a plus), et le nombre de propriétaires actifs (G13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Team {
    pub members: Vec<Member>,
    pub truncated: bool,
    pub owners: i64,
}

/// Propriétaires actifs (G13).
pub async fn owners(conn: &mut PgConnection, _cap: &CanManageTeam) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM agents WHERE role = 'owner' AND disabled_at IS NULL").fetch_one(conn).await
}

/// Comptes actifs, leurs droits en plus actifs à `now` et leur dernière activité. Exige `CanManageTeam` (D16).
pub async fn members(
    conn: &mut PgConnection,
    _cap: &CanManageTeam,
    max: u16,
    now: Timestamp,
) -> Result<Team, TeamError> {
    type Row = (String, String, String, Vec<String>, Vec<Option<i64>>, Option<i64>, i64);
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT a.id::text, a.display_name, a.role::text,
                ARRAY(SELECT g.grant_name::text FROM agent_grants g WHERE g.agent_id = a.id ORDER BY g.grant_name),
                ARRAY(SELECT (extract(epoch FROM g.ends_at) * 1000000)::bigint FROM agent_grants g
                      WHERE g.agent_id = a.id ORDER BY g.grant_name),
                (SELECT (extract(epoch FROM max(s.last_seen_at)) * 1000000)::bigint FROM sessions s
                 WHERE s.agent_id = a.id),
                (SELECT count(*) FROM agents o WHERE o.role = 'owner' AND o.disabled_at IS NULL)
         FROM agents a WHERE a.disabled_at IS NULL ORDER BY a.display_name COLLATE \"und-x-icu\", a.id LIMIT $1",
    )
    .bind(i64::from(max) + 1)
    .fetch_all(&mut *conn)
    .await?;
    // Le compte des propriétaires vient de la même requête, donc du même instantané que la liste ; l'auteur, actif, y
    // figure toujours, il y a donc au moins une ligne.
    let owners = rows.first().map_or(0, |row| row.6);
    let truncated = rows.len() > usize::from(max);
    let mut members = Vec::new();
    for (id, name, role, names, ends, seen, _) in rows.into_iter().take(usize::from(max)) {
        if names.len() != ends.len() {
            return Err(TeamError::Corrupt);
        }
        let mut grants = Vec::new();
        for (name, end) in names.iter().zip(ends) {
            let grant = stored_grant(name, end).ok_or(TeamError::Corrupt)?;
            if grant.ends_at().is_none_or(|end| now < end) {
                grants.push(grant);
            }
        }
        members.push(Member {
            agent: AgentId::parse(&id).map_err(|_| TeamError::Corrupt)?,
            name,
            role: Role::parse(&role).ok_or(TeamError::Corrupt)?,
            grants,
            last_seen: seen.map(Timestamp::from_unix_micros).transpose().map_err(|_| TeamError::Corrupt)?,
        });
    }
    Ok(Team { members, truncated, owners })
}
