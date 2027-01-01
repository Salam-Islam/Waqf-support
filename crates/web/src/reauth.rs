//! Ré-authentification par passkey (P0-T8b4c, SPEC F-AUTH-3) : une session complète signe un défi qui lui est propre
//! (rangé sous l'empreinte de son jeton, repris par elle seule) ; `reauth_at` est alors noté en base, valable
//! `limits::REAUTH_VALIDITY` et consommé par l'action sensible qui suit (`sessions::consume_reauth`).
//! Relecture de sécurité de P0 (H1) : la session est remplacée (nouveau cookie) et un jeton à usage unique, lié à
//! l'action visée, n'est remis qu'à la page qui a fait la cérémonie ; l'action l'envoie dans `X-Waqf-Reauth`.

use std::net::SocketAddr;

use axum::Json;
use axum::extract::connect_info::ConnectInfo;
use axum::extract::{Extension, State};
use axum::http::header::SET_COOKIE;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use data_encoding::{BASE64URL_NOPAD, HEXLOWER};
use domain::ports::SecretRng;
use domain::{AgentId, ContactId};
use serde::Deserialize;
use serde_json::json;
use store::bot_exchange::FileDigest;
use store::bot_review::ContentDigest;
use store::sessions::{self, Reauth, ReauthPurpose, ReauthTokenHash, SessionError};
use webauthn_rs::prelude::{Passkey, PasskeyAuthentication, PublicKeyCredential, WebauthnError};

use crate::client_ip::{client_ip, ip_hash};
use crate::csrf;
use crate::login::{failure, refused, translated};
use crate::os_rng::OsSecretRng;
use crate::session::{Signed, new_session_token, session_cookie};
use crate::{AppState, no_store};

/// En-tête qui porte le jeton de ré-authentification dans la requête sensible.
const TOKEN_HEADER: &str = "x-waqf-reauth";

/// Cérémonie en cours d'une session : agent, action visée, ses passkeys et l'état de webauthn-rs.
pub(crate) struct ReauthState {
    agent: AgentId,
    purpose: ReauthPurpose,
    passkeys: Vec<Passkey>,
    auth: PasskeyAuthentication,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Purpose {
    AddPasskey,
    RenewCodes,
    RemovePasskey,
    ManageTeam,
    SensitiveSettings,
    ErasePerson,
    ExportPerson,
    ExportEverything,
    ExportAudit,
    ExportLists,
    BotStop,
    BotResume,
    BotImport,
    BotExport,
    BotRedact,
    BotPublish,
    BotApprove,
    BotRollback,
    BotFix,
    BotWithdraw,
    BotConfirm,
}

#[derive(Deserialize)]
pub(crate) struct OptionsRequest {
    purpose: Purpose,
    /// La personne visée, pour un geste qui ne vaut que pour elle (`erase_person`, `export_person`).
    contact: Option<String>,
    /// L'empreinte de la version du bot montrée par la page (`bot_stop`, `bot_resume`), celle du contenu relu (`bot_publish`, `bot_approve`, `bot_fix`, `bot_withdraw`) ou à remettre (`bot_rollback`), ou celle du fichier choisi (`bot_import`).
    content: Option<String>,
    /// L'écart à confirmer, et la révision des changements en attente où il a été lu (`bot_confirm`).
    mark: Option<String>,
    revision: Option<String>,
    /// Ce qui s'exporte, `pending` ou un numéro de version (`bot_export`), ou la version dont les textes s'effacent (`bot_redact`).
    version: Option<String>,
}

/// Empreinte du jeton présenté par la requête pour `purpose`, s'il a la bonne forme.
pub(crate) fn presented(headers: &HeaderMap, purpose: ReauthPurpose) -> Option<ReauthTokenHash> {
    token(headers).map(|token| ReauthTokenHash::of(&token, purpose))
}

/// Jeton brut présenté, s'il a la bonne forme : `store` le compare lui-même au geste et au contenu relus en base.
pub(crate) fn token(headers: &HeaderMap) -> Option<[u8; 32]> {
    BASE64URL_NOPAD.decode(headers.get(TOKEN_HEADER)?.as_bytes()).ok()?.try_into().ok()
}

/// Le geste du bot que la clé signe pour ce contenu ; `None` : ce geste n'en a pas.
fn on_content(aim: &Purpose, content: ContentDigest) -> Option<ReauthPurpose> {
    match aim {
        Purpose::BotStop => Some(ReauthPurpose::BotStop(content)),
        Purpose::BotResume => Some(ReauthPurpose::BotResume(content)),
        Purpose::BotPublish => Some(ReauthPurpose::BotPublish(content)),
        Purpose::BotApprove => Some(ReauthPurpose::BotApprove(content)),
        Purpose::BotRollback => Some(ReauthPurpose::BotRollback(content)),
        Purpose::BotFix => Some(ReauthPurpose::BotFix(content)),
        Purpose::BotWithdraw => Some(ReauthPurpose::BotWithdraw(content)),
        _ => None,
    }
}

/// L'export ou l'effacement que la clé signe pour cette version ; `None` : ce geste n'en a pas, ou elle est mal écrite.
fn on_version(aim: &Purpose, version: &str) -> Option<ReauthPurpose> {
    match aim {
        Purpose::BotExport => crate::bot_export::target(version).map(ReauthPurpose::BotExport),
        Purpose::BotRedact => version.parse().ok().map(ReauthPurpose::BotRedact),
        _ => None,
    }
}

pub(crate) async fn options(
    State(state): State<AppState>,
    Signed { session: hash, principal }: Signed,
    headers: HeaderMap,
    Json(req): Json<OptionsRequest>,
) -> Response {
    let purpose = match req.purpose {
        Purpose::AddPasskey => ReauthPurpose::AddPasskey,
        Purpose::RenewCodes => ReauthPurpose::RenewCodes,
        Purpose::RemovePasskey => ReauthPurpose::RemovePasskey,
        Purpose::ManageTeam => ReauthPurpose::ManageTeam,
        Purpose::SensitiveSettings => ReauthPurpose::SensitiveSettings,
        Purpose::ExportEverything => ReauthPurpose::ExportEverything,
        Purpose::ExportAudit => ReauthPurpose::ExportAudit,
        Purpose::ExportLists => ReauthPurpose::ExportLists,
        aim @ (Purpose::ErasePerson | Purpose::ExportPerson) => {
            match (aim, req.contact.map(|id| ContactId::parse(&id))) {
                (Purpose::ErasePerson, Some(Ok(contact))) => ReauthPurpose::ErasePerson(contact),
                (Purpose::ExportPerson, Some(Ok(contact))) => ReauthPurpose::ExportPerson(contact),
                _ => return StatusCode::UNPROCESSABLE_ENTITY.into_response(),
            }
        }
        Purpose::BotImport => {
            let file = req.content.and_then(|hex| HEXLOWER.decode(hex.as_bytes()).ok()?.try_into().ok());
            let Some(file) = file else { return StatusCode::UNPROCESSABLE_ENTITY.into_response() };
            ReauthPurpose::BotImport(FileDigest::claimed(file))
        }
        aim @ (Purpose::BotExport | Purpose::BotRedact) => {
            let signed = req.version.as_deref().and_then(|version| on_version(&aim, version));
            let Some(signed) = signed else { return StatusCode::UNPROCESSABLE_ENTITY.into_response() };
            signed
        }
        Purpose::BotConfirm => {
            let mark = req.mark.and_then(|mark| mark.parse().ok());
            let revision = req.revision.and_then(|revision| revision.parse().ok());
            let (Some(mark), Some(revision)) = (mark, revision) else {
                return StatusCode::UNPROCESSABLE_ENTITY.into_response();
            };
            ReauthPurpose::BotConfirm { mark, revision }
        }
        aim @ (Purpose::BotStop
        | Purpose::BotResume
        | Purpose::BotPublish
        | Purpose::BotApprove
        | Purpose::BotRollback
        | Purpose::BotFix
        | Purpose::BotWithdraw) => {
            let content = req.content.as_deref().map(ContentDigest::parse_hex);
            let signed = content.and_then(Result::ok).and_then(|content| on_content(&aim, content));
            let Some(signed) = signed else { return StatusCode::UNPROCESSABLE_ENTITY.into_response() };
            signed
        }
    };
    let found = async {
        let registrant = store::passkeys::registrant(&mut *state.pool.acquire().await?, principal.agent()).await?;
        Ok::<_, SessionError>(registrant.map(|who| who.passkeys))
    };
    let stored = match found.await {
        Ok(Some(stored)) => stored,
        Ok(None) => return refused(&state, &headers),
        Err(error) => return failure(&error),
    };
    let passkeys = crate::login::readable(&stored);
    let Ok((challenge, auth)) = state.webauthn.start_passkey_authentication(&passkeys) else {
        tracing::error!("webauthn : options de ré-authentification impossibles");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if !state.reauth.put(
        *hash.as_bytes(),
        ReauthState { agent: principal.agent(), purpose, passkeys, auth },
        state.clock.now(),
    ) {
        tracing::warn!("trop de ré-authentifications en cours : demande refusée");
        return translated(&state, &headers, StatusCode::SERVICE_UNAVAILABLE, "login-busy");
    }
    no_store(Json(challenge).into_response())
}

/// Recul du compteur de signatures : même audit qu'à la connexion, avec l'empreinte de l'IP du client.
async fn audit_regression(
    state: &AppState,
    headers: &HeaderMap,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    agent: AgentId,
) {
    let peer = peer.map(|Extension(ConnectInfo(addr))| addr);
    let ip =
        client_ip(&state.settings.client_ip, headers, peer).and_then(|ip| ip_hash(&state.settings.ip_hash_key, ip));
    let Some(ip) = ip else {
        tracing::error!("recul du compteur : IP du client indisponible, audit impossible");
        return;
    };
    let audited = async { sessions::counter_regression(&mut *state.pool.acquire().await?, agent, ip).await };
    if let Err(error) = audited.await {
        tracing::error!(%error, "recul du compteur : audit impossible");
    }
}

pub(crate) async fn finish(
    State(state): State<AppState>,
    Signed { session: hash, principal }: Signed,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(credential): Json<PublicKeyCredential>,
) -> Response {
    let now = state.clock.now();
    // Défi de cette session seulement, retiré dès la première réponse (une seule tentative).
    let Some(ReauthState { agent, purpose, mut passkeys, auth }) = state.reauth.take(hash.as_bytes(), now) else {
        return refused(&state, &headers);
    };
    let result = match state.webauthn.finish_passkey_authentication(&credential, &auth) {
        Ok(result) => result,
        Err(WebauthnError::CredentialPossibleCompromise) => {
            tracing::warn!("compteur de signatures en recul (passkey peut-être copiée) : ré-authentification refusée");
            audit_regression(&state, &headers, peer, agent).await;
            return refused(&state, &headers);
        }
        Err(_) => {
            tracing::warn!("webauthn : ré-authentification refusée");
            return refused(&state, &headers);
        }
    };
    let Some(passkey) = passkeys.iter_mut().find(|p| p.cred_id() == result.cred_id()) else {
        return refused(&state, &headers);
    };
    let changed = passkey.update_credential(&result) == Some(true);
    let passkey_json = if changed { serde_json::to_string(passkey).ok() } else { None };
    if agent != principal.agent() {
        return refused(&state, &headers);
    }
    let mut token = [0; 32];
    let (Ok((cookie, new_session)), Ok(())) = (new_session_token(), OsSecretRng.fill_secret(&mut token)) else {
        tracing::error!("aléa secret indisponible : ré-authentification refusée");
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let token_hash = ReauthTokenHash::of(&token, purpose);
    let reauth = Reauth {
        session: &hash,
        new_session: &new_session,
        token: &token_hash,
        agent,
        credential_id: passkey.cred_id(),
        passkey_json: passkey_json.as_deref(),
    };
    let saved = async {
        let mut tx = state.pool.begin().await?;
        let done = sessions::reauthenticate(&mut tx, reauth, now).await?;
        tx.commit().await?;
        Ok::<_, SessionError>(done)
    };
    let csrf_token = csrf::token_for(&state.settings.csrf_key, &headers, &new_session);
    match (saved.await, csrf_token) {
        // Nouveau cookie de session, et jeton CSRF lié à cette nouvelle session pour la suite de la page.
        (Ok(true), Some(csrf_token)) => no_store(
            (
                [(SET_COOKIE, session_cookie(&cookie))],
                Json(json!({ "reauth_token": BASE64URL_NOPAD.encode(&token), "csrf_token": csrf_token })),
            )
                .into_response(),
        ),
        (Ok(true), None) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        (Ok(false), _) => refused(&state, &headers),
        (Err(error), _) => failure(&error),
    }
}

#[cfg(test)]
mod tests {
    use store::bot_exchange::ExportOf;
    use store::bot_review::ContentDigest;
    use store::sessions::ReauthPurpose;

    use super::{Purpose, on_content, on_version};

    /// Chaque geste du bot a sa propre signature : celle d'un arrêt ne met rien en ligne.
    #[test]
    fn ac_p5_t6_each_bot_gesture_signs_its_own_purpose() -> Result<(), Box<dyn std::error::Error>> {
        let content = ContentDigest::parse_hex(&"ab".repeat(32))?;
        for (aim, signed) in [
            (Purpose::BotStop, Some(ReauthPurpose::BotStop(content))),
            (Purpose::BotResume, Some(ReauthPurpose::BotResume(content))),
            (Purpose::BotPublish, Some(ReauthPurpose::BotPublish(content))),
            (Purpose::BotApprove, Some(ReauthPurpose::BotApprove(content))),
            (Purpose::BotRollback, Some(ReauthPurpose::BotRollback(content))),
            (Purpose::BotFix, Some(ReauthPurpose::BotFix(content))),
            (Purpose::BotWithdraw, Some(ReauthPurpose::BotWithdraw(content))),
            (Purpose::ManageTeam, None),
        ] {
            assert_eq!(on_content(&aim, content), signed);
        }
        Ok(())
    }

    /// Exporter et effacer ne se signent pas l'un pour l'autre.
    #[test]
    fn ac_p5_t3_export_and_redact_sign_their_own_purpose() {
        for (aim, version, signed) in [
            (Purpose::BotExport, "7", Some(ReauthPurpose::BotExport(ExportOf::Version(7)))),
            (Purpose::BotExport, "pending", Some(ReauthPurpose::BotExport(ExportOf::Pending))),
            (Purpose::BotRedact, "7", Some(ReauthPurpose::BotRedact(7))),
            (Purpose::BotRedact, "pending", None),
            (Purpose::ManageTeam, "7", None),
        ] {
            assert_eq!(on_version(&aim, version), signed, "{version}");
        }
    }
}
