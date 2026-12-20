//! Couche d'authentification (P0-T8b) : seul code livré qui crée un `Principal` (PLAN P0-T8b, relecture de la PR #26, H1).
//! Un `Principal` ne vient que d'une session utilisable (`store::sessions`), avec l'état du compte lu en base et passé
//! à `Principal::new` : un compte désactivé n'obtient rien, même si sa session n'a pas été révoquée (F-AUTH-5).
//! Une session « recovery » (code de récupération) n'obtient jamais de `Principal` : seulement `CanAddPasskey`.
//! Une session complète n'obtient `CanAddPasskey` qu'après une ré-authentification récente (P0-T8b4c).

use domain::authz::{AccountState, Principal};
use domain::rights::{self, Extras};
use domain::{AgentId, Timestamp};
use sqlx::PgConnection;
use store::sessions::{self, Activity, SessionError, SessionHash, SessionKind};

/// Agent authentifié par cette session à `now`, ou `None` (session inconnue, révoquée, expirée, inactive depuis 12 h,
/// session « recovery », ou compte désactivé).
pub async fn authenticate(
    conn: &mut PgConnection,
    hash: &SessionHash,
    now: Timestamp,
) -> Result<Option<Principal>, SessionError> {
    authenticate_for(conn, hash, now, Activity::Agent).await
}

/// Comme `authenticate` ; avec `Activity::Background` (requête envoyée seule par la page), l'activité n'est pas
/// enregistrée : la session expire après 12 h sans action de l'agent, même si un onglet reste ouvert.
pub async fn authenticate_for(
    conn: &mut PgConnection,
    hash: &SessionHash,
    now: Timestamp,
    activity: Activity,
) -> Result<Option<Principal>, SessionError> {
    let Some(found) = sessions::find_for(conn, hash, now, activity).await? else { return Ok(None) };
    if found.kind != SessionKind::Full {
        return Ok(None);
    }
    // Droits en plus actifs à `now` (P5-T14c1), relus à chaque requête : un droit retiré ou arrivé à sa fin ne vaut plus.
    let extras = rights::active_extras(&found.grants, now);
    match Principal::new(found.agent, found.role, extras, found.state) {
        Ok(principal) => Ok(Some(principal)),
        Err(denied) => {
            tracing::warn!(%denied, "session refusée");
            Ok(None)
        }
    }
}

/// Droits de l'auteur d'une réponse en file pour exécuter les actions de la macro qu'il y a jointes, à la fin du délai
/// d'annulation (P1-T12e3, décision du propriétaire du 16 déc. 2026). Seule exception à « un `Principal` vient d'une
/// session » : lue sur le compte à cet instant (désactivé ou inconnu : `None`), elle ne sert qu'au travailleur
/// d'envoi pour les actions que l'agent a lui-même mises en file (`jobs::macro_actions`). Rend un `QueuedActor`, qui
/// ne donne que le droit de tri : jamais un `Principal` entier.
pub async fn for_queued_actions(conn: &mut PgConnection, agent: AgentId) -> Result<Option<QueuedActor>, sqlx::Error> {
    let Some((role, state)) = store::agents::account(conn, agent).await? else { return Ok(None) };
    // Seul le droit de tri (D2) en sort : les droits en plus n'y changent rien.
    Ok(Principal::new(agent, role, Extras::EMPTY, state).ok().map(QueuedActor))
}

/// Auteur d'actions de macro en file (P1-T12e3) : seul le droit de tri en sort.
#[derive(Debug)]
pub struct QueuedActor(Principal);

impl QueuedActor {
    /// Une capacité par commande, selon le rôle du compte relu.
    pub fn can_assign(&self) -> Result<domain::authz::CanAssign, domain::authz::Denied> {
        domain::authz::can_assign(&self.0)
    }
}

/// Droit d'ajouter une passkey à son propre compte : seul ce module le crée (champs privés).
#[derive(Debug)]
pub struct CanAddPasskey {
    agent: AgentId,
    kind: SessionKind,
}

impl CanAddPasskey {
    #[must_use]
    pub fn agent(&self) -> AgentId {
        self.agent
    }

    /// `Recovery` : après l'ajout, la session est remplacée par une session complète.
    #[must_use]
    pub fn kind(&self) -> SessionKind {
        self.kind
    }
}

/// Ajout d'une passkey, pour un compte actif : session « recovery », ou session complète ré-authentifiée depuis moins de
/// `limits::REAUTH_VALIDITY` (P0-T8b4c). Une session complète doit ensuite consommer sa ré-authentification
/// (`sessions::consume_reauth`) dans la transaction de l'ajout.
pub async fn can_add_passkey(
    conn: &mut PgConnection,
    hash: &SessionHash,
    now: Timestamp,
) -> Result<Option<CanAddPasskey>, SessionError> {
    let Some(found) = sessions::find(conn, hash, now).await? else { return Ok(None) };
    if found.state != AccountState::Active || (found.kind == SessionKind::Full && !found.reauthenticated) {
        return Ok(None);
    }
    Ok(Some(CanAddPasskey { agent: found.agent, kind: found.kind }))
}
