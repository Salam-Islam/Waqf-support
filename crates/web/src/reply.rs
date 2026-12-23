//! Réponse publique saisie sur la page d'une conversation (P1-T9a2) : texte brut, mis en file d'envoi (outbox) ; un
//! `viewer` reçoit 403. Le formulaire porte la version lue : si la conversation a changé depuis, 409, et le brouillon
//! reste dans la zone de texte (seul le message d'état est remplacé). Ce message offre de recharger la page en gardant
//! la réponse saisie (P1-T11d, `waqf-compose.js`). Un collègue qui écrit une réponse à la même demande (présence,
//! P1-T11c) ou une autre demande en cours de la même personne (P1-T15c) fait confirmer l'envoi. Rien du contenu n'est
//! journalisé.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::can_reply;
use domain::conversation::DomainError;
use domain::decide::{Command, State as Conversation, decide};
use domain::history::{OtherForSend, SendWarning, send_warning};
use domain::inbox::neutralize_bidi;
use domain::presence::PresenceKind;
use domain::reply::{ReplyBody, ReplyBodyError};
use domain::response_actions::MacroActions;
use domain::{AgentId, ConversationNumber, Version, limits};
use store::conversation::{PgRepo, RepoError};
use store::inbox::{AddressRequests, address_requests};
use store::presence::{Present, others as present};
use store::reply::{QueuedReply, find, new_message_id, queue_public_reply};

use crate::inbox::{around, conversation_refresh};
use crate::session::Signed;
use crate::{AppState, i18n, no_store, render};

/// Champs `version` et `body`, chacun présent une seule fois, et `confirm` au plus une fois (envoi confirmé malgré un
/// collègue qui écrit ou une autre demande en cours : ce que la question a montré, voir `asked`) ; les champs `macro_*`
/// sont lus par `macro_fields` ; au plus `REPLY_FORM_MAX_FIELDS` champs en tout.
pub(crate) fn fields(form: &[u8]) -> Option<(String, String, Option<String>)> {
    let all: Vec<_> = url::form_urlencoded::parse(form).take(limits::REPLY_FORM_MAX_FIELDS + 1).collect();
    if all.len() > limits::REPLY_FORM_MAX_FIELDS {
        return None;
    }
    let pairs: Vec<_> =
        all.into_iter().filter(|(key, _)| !key.starts_with(MACRO_PREFIX) && key != FILE_FIELD).collect();
    let one = |name: &str| {
        let mut found = pairs.iter().filter(|(key, _)| key == name);
        match (found.next(), found.next()) {
            (Some((_, value)), None) => Some(value.to_string()),
            _ => None,
        }
    };
    let confirmed = match pairs.len() {
        2 => None,
        3 => Some(one("confirm")?),
        _ => return None,
    };
    Some((one("version")?, one("body")?, confirmed))
}

/// Champs des actions d'une macro insérée (P1-T12e2), à côté du texte : `macro_tag` répété, `macro_assign` et
/// `macro_status` une fois au plus. `None` : un champ inconnu ou en double, ou une valeur hors de la liste fermée.
const MACRO_PREFIX: &str = "macro_";

fn macro_fields(form: &[u8]) -> Option<MacroActions> {
    let (mut tags, mut assign, mut status) = (Vec::new(), None, None);
    // Lu après `fields`, qui a refusé un formulaire de plus de `REPLY_FORM_MAX_FIELDS` champs.
    for (key, value) in url::form_urlencoded::parse(form).take(limits::REPLY_FORM_MAX_FIELDS) {
        let slot = match key.as_ref() {
            "macro_tag" => {
                tags.push(value.into_owned());
                continue;
            }
            "macro_assign" => &mut assign,
            "macro_status" => &mut status,
            other if other.starts_with(MACRO_PREFIX) => return None,
            _ => continue,
        };
        if slot.replace(value.into_owned()).is_some() {
            return None;
        }
    }
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    MacroActions::parse(&tags, assign.as_deref(), status.as_deref()).ok()
}

/// Un fichier joint vu sous le champ (P1-T7d2, `reply_files.html`) : son identifiant, un champ par fichier.
const FILE_FIELD: &str = "file";

/// Les fichiers joints que l'agent a vus ; `None` au-delà de `REPLY_FILES_MAX` champs.
fn file_fields(form: &[u8]) -> Option<Vec<String>> {
    let files: Vec<String> = url::form_urlencoded::parse(form)
        .take(limits::REPLY_FORM_MAX_FIELDS)
        .filter(|(key, _)| key == FILE_FIELD)
        .map(|(_, value)| value.into_owned())
        .collect();
    (files.len() <= limits::REPLY_FILES_MAX).then_some(files)
}

/// Version renvoyée par le formulaire : chiffres seulement (ni signe ni espace).
pub(crate) fn version(text: &str) -> Option<Version> {
    let digits = !text.is_empty() && text.len() <= 19 && text.bytes().all(|b| b.is_ascii_digit());
    Version::new(text.parse().ok().filter(|_| digits)?).ok()
}

/// Message d'état traduit, affiché dans `#reply-status`.
fn status(state: &AppState, headers: &HeaderMap, code: StatusCode, id: &str) -> Response {
    no_store((code, state.i18n.negotiate(headers).msg(id)).into_response())
}

/// Collision à l'envoi : la demande a changé depuis l'ouverture de la page.
#[derive(Template)]
#[template(path = "reply_stale.html")]
struct Stale<'a> {
    tr: i18n::Tr<'a>,
}

fn stale(state: &AppState, headers: &HeaderMap) -> Response {
    let mut res = render(&Stale { tr: state.i18n.negotiate(headers) });
    if res.status() == StatusCode::OK {
        *res.status_mut() = StatusCode::CONFLICT;
    }
    no_store(res)
}

/// Une autre demande de la même personne qui fait confirmer l'envoi (P1-T15c).
struct Other {
    number: String,
    /// Raison : clé de traduction ; l'agent assigné seulement pour `AssignedElsewhere`.
    reason: &'static str,
    assignee: Option<String>,
    /// La même personne, par son identifiant (`asked`).
    assignee_id: String,
}

/// Confirmation demandée avant l'envoi : le bouton, dans le formulaire, le renvoie avec `confirm`, ce qu'elle a montré.
#[derive(Template)]
#[template(path = "reply_confirm.html")]
struct Confirm<'a> {
    tr: i18n::Tr<'a>,
    /// Collègues qui écrivent une réponse à cette demande-ci (P1-T11c), noms neutralisés.
    writers: Vec<String>,
    others: Vec<Other>,
    /// Une ligne par raison montrée (`asked`).
    shown: String,
}

/// Les raisons de demander confirmation, une par ligne : « Envoyer quand même » ne vaut que pour celles qu'il renvoie.
/// Les personnes y sont par identifiant : deux collègues peuvent porter le même nom.
fn asked(writers: &[Present], others: &[Other]) -> Vec<String> {
    let writers = writers.iter().map(|writer| format!("writer {}", writer.agent));
    writers.chain(others.iter().map(|o| format!("{} {} {}", o.reason, o.number, o.assignee_id))).collect()
}

/// Les autres demandes en cours de la même personne qui font confirmer l'envoi de `me` (adresse confirmée seulement :
/// une demande d'adresse non confirmée ne révèle rien de la fiche, F-WIDGET-4b).
async fn others_to_confirm(state: &AppState, id: &str, me: AgentId) -> Result<Vec<Other>, RepoError> {
    let mut conn = state.pool.acquire().await?;
    let AddressRequests::Listed { requests, .. } = address_requests(&mut conn, id).await? else {
        return Ok(Vec::new());
    };
    let prefix = &state.settings.conversation_prefix;
    Ok(requests
        .into_iter()
        .filter_map(|r| {
            let other = OtherForSend {
                in_progress: r.in_progress,
                unconfirmed: r.unconfirmed,
                assignee: r.assignee_id,
                reply_queued: r.reply_queued,
            };
            let assignee_id = other.assignee.map(|agent| agent.to_string()).unwrap_or_default();
            let number = ConversationNumber::new(u64::try_from(r.number).ok()?).ok()?.to_text(prefix);
            Some(match send_warning(other, me)? {
                SendWarning::ReplyQueued => {
                    Other { number, reason: "reply-other-queued", assignee: None, assignee_id: String::new() }
                }
                SendWarning::AssignedElsewhere => Other {
                    number,
                    reason: "reply-other-assigned",
                    assignee: Some(neutralize_bidi(r.assignee_name.as_deref().unwrap_or_default())),
                    assignee_id,
                },
            })
        })
        .collect())
}

enum Outcome {
    Stale,
    Confirm(Vec<Present>, Vec<Other>),
    Queued(Version),
    NotFound,
    Refused(StatusCode, &'static str),
}

pub(crate) async fn post(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    Path(number): Path<String>,
    form: Bytes,
) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let Ok(number) = ConversationNumber::parse(&number, prefix) else { return StatusCode::NOT_FOUND.into_response() };
    let Ok(cap) = can_reply(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let Some((expected, body, confirmed)) = fields(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let Some(expected) = version(&expected) else { return StatusCode::BAD_REQUEST.into_response() };
    let body = match ReplyBody::parse(&body) {
        Ok(body) => body,
        Err(ReplyBodyError::Empty) => return status(&state, &headers, StatusCode::UNPROCESSABLE_ENTITY, "reply-empty"),
        Err(ReplyBodyError::TooLong) => {
            return status(&state, &headers, StatusCode::UNPROCESSABLE_ENTITY, "reply-too-long");
        }
    };
    let Some(actions) = macro_fields(&form) else {
        return status(&state, &headers, StatusCode::UNPROCESSABLE_ENTITY, "reply-macro-invalid");
    };
    let Some(files) = file_fields(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let now = state.clock.now();
    let queued = async {
        let Some(id) = find(&state.pool, number).await? else {
            return Ok(Outcome::NotFound);
        };
        let Some(conversation) = PgRepo::new(state.pool.clone()).load(id).await? else { return Ok(Outcome::NotFound) };

        // La réponse est décidée sur cette version ; `queue_public_reply` refuse une version périmée sous le verrou.
        let message = new_message_id(&state.pool).await?;
        let me = cap.agent();
        let command = Command::SendPublicReply { cap, expected, message };
        let decided = match decide(&Conversation::Opened(Box::new(conversation)), command, now) {
            Ok(decided) => decided,
            Err(DomainError::StaleVersion) => return Ok(Outcome::Stale),
            Err(DomainError::ReplyNotAllowed) => return Ok(Outcome::Refused(StatusCode::CONFLICT, "reply-closed")),
            Err(error) => return Err(RepoError::Domain(error)),
        };
        // Après `decide` : une demande fermée ou une page périmée est refusée avant toute question (P1-T15c).
        let writers: Vec<Present> = present(&state.pool, id, me, now)
            .await?
            .into_iter()
            .filter(|p| p.kind == PresenceKind::Composing)
            .collect();
        let others = others_to_confirm(&state, &id.to_string(), me).await?;
        let confirmed = confirmed.unwrap_or_default();
        if asked(&writers, &others).iter().any(|reason| !confirmed.lines().any(|line| line == reason)) {
            return Ok(Outcome::Confirm(writers, others));
        }
        let queued = queue_public_reply(
            &state.pool,
            QueuedReply {
                decided: &decided,
                body: &body,
                now,
                cancel: state.settings.reply_cancel,
                actions: &actions,
                files: &files,
            },
        )
        .await?;
        Ok::<_, RepoError>(Outcome::Queued(queued.version))
    };
    let refused = |code, id| status(&state, &headers, code, id);
    match queued.await {
        // La page est relue sans rechargement (P1-T20) : le champ, le défilement et la vue restent ; « Annuler l'envoi » paraît.
        Ok(Outcome::Queued(version)) => match conversation_refresh(&headers, &number.to_text(prefix)) {
            Some(to) => no_store(([("HX-Location", to)], [around(expected, version)]).into_response()),
            None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        },
        Ok(Outcome::NotFound) => StatusCode::NOT_FOUND.into_response(),
        Ok(Outcome::Refused(code, id)) => refused(code, id),
        Ok(Outcome::Stale) | Err(RepoError::StaleVersion) => stale(&state, &headers),
        Ok(Outcome::Confirm(writers, others)) => {
            let shown = asked(&writers, &others).join("\n");
            let writers = writers.iter().map(|writer| neutralize_bidi(&writer.name)).collect();
            let mut res = render(&Confirm { tr: state.i18n.negotiate(&headers), writers, others, shown });
            if res.status() == StatusCode::OK {
                *res.status_mut() = StatusCode::CONFLICT;
            }
            no_store(res)
        }
        Err(RepoError::NoMailbox) => refused(StatusCode::UNPROCESSABLE_ENTITY, "reply-no-mailbox"),
        Err(RepoError::NoRecipient) => refused(StatusCode::UNPROCESSABLE_ENTITY, "reply-no-recipient"),
        // La liste sous le champ se relit (`waqf-compose.js`) : l'agent voit ce qui partirait avant de renvoyer.
        Err(RepoError::FilesChanged) => refused(StatusCode::CONFLICT, "reply-files-changed"),
        Err(RepoError::FilesTooLarge) => refused(StatusCode::CONFLICT, "reply-files-too-large"),
        Err(error) => {
            tracing::error!(%error, "réponse non mise en file");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
