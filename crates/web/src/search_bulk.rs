//! Gestes en lot de la page « Demandes » (P1-T21e2, SPEC F-SEARCH-3) : « Étiqueter », « Passer à » et « Lier au
//! bulletin » (P4-T4c) sur les lignes cochées, pour qui peut traiter les demandes (`can_assign`, sinon 403). Chaque demande passe seule par
//! `domain::decide` et `PgRepo::commit`, avec la version que la page montrait : une demande modifiée entre-temps, déjà
//! dans cet état ou disparue reste telle quelle sans bloquer les autres. La réponse renvoie (`HX-Redirect`) sur la même
//! recherche, avec le compte rendu (`did`, `changed`, `same`) que la page affiche.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::can_assign;
use domain::bulletin::BulletinState;
use domain::conversation::DomainError;
use domain::decide::{Command, State as Conversation, decide};
use domain::search::{GroupBy, Period, Pick, PicksError, SearchText, picks};
use domain::{AgentId, BulletinId, TagId, Timestamp, limits};
use store::conversation::{Change, PgRepo, RepoError};
use store::tags::TagState;

use crate::session::Signed;
use crate::{AppState, no_store};

/// Le geste demandé, et sa cible.
#[derive(Clone, Copy)]
enum Gesture {
    Tag(TagId),
    Assign(AgentId),
    /// Lier à un bulletin publié (P4-T4c) ; `None` : retirer du bulletin.
    Bulletin(Option<BulletinId>),
}

impl Gesture {
    /// Nom du geste dans le compte rendu (`?did=`).
    fn as_str(self) -> &'static str {
        match self {
            Self::Tag(_) => "tag",
            Self::Assign(_) => "assign",
            Self::Bulletin(Some(_)) => "bulletin",
            Self::Bulletin(None) => "bulletin-none",
        }
    }
}

/// Le formulaire lu : la recherche d'où vient la page, le geste et les cases cochées (encore en texte).
struct Form {
    text: Option<SearchText>,
    by: GroupBy,
    period: Period,
    gesture: Gesture,
    picks: Vec<String>,
}

enum Refusal {
    Malformed,
    TooMany,
}

/// Chaque champ au plus une fois (sauf `pick`), rien d'inconnu ; `do` dit lequel de `tag`, `agent` ou `bulletin` est attendu.
fn fields(body: &[u8]) -> Result<Form, Refusal> {
    let pairs: Vec<_> = url::form_urlencoded::parse(body).take(limits::BULK_FORM_MAX_FIELDS + 1).collect();
    if pairs.len() > limits::BULK_FORM_MAX_FIELDS {
        return Err(Refusal::TooMany);
    }
    let (mut text, mut by, mut period, mut gesture) = (None, None, None, None);
    let (mut tag, mut agent, mut bulletin) = (None, None, None);
    let mut picks = Vec::new();
    for (key, value) in pairs {
        let value = value.into_owned();
        let slot_was_empty = match key.as_ref() {
            "pick" => {
                picks.push(value);
                true
            }
            "q" => text.replace(value).is_none(),
            "by" => by.replace(value).is_none(),
            "period" => period.replace(value).is_none(),
            "do" => gesture.replace(value).is_none(),
            "tag" => tag.replace(value).is_none(),
            "agent" => agent.replace(value).is_none(),
            "bulletin" => bulletin.replace(value).is_none(),
            _ => false,
        };
        if !slot_was_empty {
            return Err(Refusal::Malformed);
        }
    }
    let gesture = match (gesture.as_deref(), tag, agent, bulletin) {
        (Some("tag"), Some(tag), None, None) => Gesture::Tag(TagId::parse(&tag).map_err(|_| Refusal::Malformed)?),
        (Some("assign"), None, Some(agent), None) => {
            Gesture::Assign(AgentId::parse(&agent).map_err(|_| Refusal::Malformed)?)
        }
        (Some("bulletin"), None, None, Some(id)) if id.is_empty() => Gesture::Bulletin(None),
        (Some("bulletin"), None, None, Some(id)) => {
            Gesture::Bulletin(Some(BulletinId::parse(&id).map_err(|_| Refusal::Malformed)?))
        }
        _ => return Err(Refusal::Malformed),
    };
    Ok(Form {
        text: SearchText::parse(&text.ok_or(Refusal::Malformed)?).map_err(|_| Refusal::Malformed)?,
        by: GroupBy::parse(&by.ok_or(Refusal::Malformed)?).ok_or(Refusal::Malformed)?,
        period: Period::parse(&period.ok_or(Refusal::Malformed)?).ok_or(Refusal::Malformed)?,
        gesture,
        picks,
    })
}

fn message(state: &AppState, headers: &HeaderMap, code: StatusCode, id: &str) -> Response {
    no_store((code, state.i18n.negotiate(headers).msg(id)).into_response())
}

/// La cible existe et peut servir : une étiquette active du catalogue, une personne qui peut recevoir des
/// demandes, un bulletin publié.
async fn target_available(state: &AppState, gesture: Gesture) -> Result<bool, RepoError> {
    let mut conn = state.pool.acquire().await?;
    Ok(match gesture {
        Gesture::Tag(tag) => store::tags::list(&mut conn)
            .await
            .map_err(|_| RepoError::Corrupt)?
            .iter()
            .any(|t| t.id == tag && t.state == TagState::Active),
        Gesture::Assign(agent) => {
            let wanted = agent.to_string();
            store::agents::assignable(&mut conn).await?.iter().any(|a| a.id == wanted)
        }
        Gesture::Bulletin(None) => true,
        Gesture::Bulletin(Some(id)) => store::bulletins::get(&mut conn, id)
            .await
            .map_err(|_| RepoError::Corrupt)?
            .is_some_and(|b| b.state != BulletinState::Draft),
    })
}

/// Une demande : `true` si elle a changé, `false` si elle reste telle quelle (disparue, modifiée entre-temps, déjà dans
/// cet état, au plafond d'étiquettes, cible devenue indisponible dans la transaction).
async fn one(
    state: &AppState,
    repo: &PgRepo,
    principal: &domain::authz::Principal,
    pick: Pick,
    gesture: Gesture,
    now: Timestamp,
) -> Result<bool, RepoError> {
    let Some(id) = store::reply::find(&state.pool, pick.number).await? else { return Ok(false) };
    let Some(conversation) = repo.load(id).await? else { return Ok(false) };
    if conversation.version() != pick.version {
        return Ok(false);
    }
    let cap = can_assign(principal).map_err(|_| RepoError::Corrupt)?;
    let command = match gesture {
        Gesture::Tag(tag) => Command::Tag { cap, tag },
        Gesture::Assign(agent) => Command::Assign { cap, agent },
        Gesture::Bulletin(bulletin) => Command::LinkBulletin { cap, bulletin },
    };
    let decided = match decide(&Conversation::Opened(Box::new(conversation)), command, now) {
        Ok(decided) => decided,
        Err(DomainError::NoChange | DomainError::InvalidTransition | DomainError::TooManyTags) => return Ok(false),
        Err(error) => return Err(RepoError::Domain(error)),
    };
    match repo.commit(Change { decided: &decided, now, outbox: &[], audit: None }).await {
        Ok(_) => Ok(true),
        Err(RepoError::StaleVersion | RepoError::TagUnavailable | RepoError::AssigneeUnavailable) => Ok(false),
        Err(error) => Err(error),
    }
}

pub(crate) async fn post(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if can_assign(&principal).is_err() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let form = match fields(&body) {
        Ok(form) => form,
        Err(Refusal::Malformed) => return StatusCode::BAD_REQUEST.into_response(),
        Err(Refusal::TooMany) => {
            return message(&state, &headers, StatusCode::UNPROCESSABLE_ENTITY, "search-bulk-too-many");
        }
    };
    let picks = match picks(&form.picks, &state.settings.conversation_prefix) {
        Ok(picks) => picks,
        Err(PicksError::Empty) => {
            return message(&state, &headers, StatusCode::UNPROCESSABLE_ENTITY, "search-bulk-none");
        }
        Err(PicksError::TooMany) => {
            return message(&state, &headers, StatusCode::UNPROCESSABLE_ENTITY, "search-bulk-too-many");
        }
        Err(PicksError::Malformed | PicksError::Conflict) => return StatusCode::BAD_REQUEST.into_response(),
    };
    match target_available(&state, form.gesture).await {
        Ok(true) => {}
        Ok(false) => {
            let id = match form.gesture {
                Gesture::Tag(_) => "triage-tag-unavailable",
                Gesture::Assign(_) => "triage-unknown-agent",
                Gesture::Bulletin(_) => "search-bulk-bulletin-gone",
            };
            return message(&state, &headers, StatusCode::CONFLICT, id);
        }
        Err(error) => {
            tracing::error!(%error, "lot : cible illisible");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    }
    let now = state.clock.now();
    let repo = PgRepo::new(state.pool.clone());
    let mut changed = 0_usize;
    for pick in &picks {
        match one(&state, &repo, &principal, *pick, form.gesture, now).await {
            Ok(true) => changed += 1,
            Ok(false) => {}
            Err(error) => {
                // Les demandes déjà changées le restent (un commit chacune) : la page le dit, avec leur nombre.
                tracing::error!(%error, changed, "lot interrompu par la base");
                let text = format!("{} {changed}", state.i18n.negotiate(&headers).msg("search-bulk-stopped"));
                return no_store((StatusCode::INTERNAL_SERVER_ERROR, text).into_response());
            }
        }
    }
    let text = form.text.as_ref().map_or_else(String::new, |t| {
        format!("q={}&", url::form_urlencoded::byte_serialize(t.as_str().as_bytes()).collect::<String>())
    });
    let to = format!(
        "/search?{text}by={}&period={}&did={}&changed={changed}&same={}",
        form.by.as_str(),
        form.period.as_str(),
        form.gesture.as_str(),
        picks.len().saturating_sub(changed)
    );
    match HeaderValue::from_str(&to) {
        Ok(to) => no_store([("HX-Redirect", to)].into_response()),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
