//! Page `/responses/{id}` (P1-T12c2, BOT §5) : une réponse, la dernière révision de chaque langue, et pour qui peut la
//! modifier un formulaire par langue (français, arabe, anglais, puis les autres langues déjà écrites). Une modification
//! part de la révision lue : si quelqu'un a écrit entre-temps, elle est refusée, la saisie reste à l'écran à côté du
//! texte en vigueur. Une traduction note la révision du français qu'elle traduit ; elle est signalée « à revoir » quand
//! le français a changé depuis.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::response::{ResponseScope, Translation};
use domain::{Locale, ResponseId};
use store::responses::{self, Editor, ResponseState, ResponsesError, Revise};

use crate::admin_tags::field;
use crate::conversation_page::LANGUAGES;
use crate::responses_page::{internal, rights, translation};
use crate::{AppState, assets, i18n, no_store, render, with_csrf};

/// Une langue de la page : son texte en vigueur, et la saisie refusée s'il y en a une.
struct Block {
    code: String,
    name: String,
    revision: Option<u32>,
    /// Texte commun et texte d'email en vigueur, sous la forme où on les écrit.
    body: String,
    email: String,
    /// Traduction faite sur une révision du français plus ancienne que la dernière : (celle-là, la dernière).
    stale: Option<(u32, u32)>,
    refused: Option<Refused>,
}

struct Refused {
    error: (&'static str, &'static str),
    body: String,
    email: String,
}

#[derive(Template)]
#[template(path = "response_edit.html")]
struct EditPage<'a> {
    tr: i18n::Tr<'a>,
    csrf_token: String,
    id: String,
    title: String,
    public: bool,
    official: bool,
    archived: bool,
    can_edit: bool,
    fr_revision: Option<u32>,
    blocks: Vec<Block>,
}

fn written(translation: &Translation) -> (String, String) {
    (translation.common().authored(), translation.email().map(|e| e.authored()).unwrap_or_default())
}

/// La page, avec la saisie refusée d'une langue (`lang`) s'il y en a une.
async fn show(
    state: &AppState,
    headers: &HeaderMap,
    id: ResponseId,
    status: StatusCode,
    refused: Option<(String, Refused)>,
) -> Response {
    let (reply, kb) = match rights(state, headers).await {
        Ok(rights) => rights,
        Err(res) => return *res,
    };
    let read = async { responses::get(&mut *state.pool.acquire().await.map_err(ResponsesError::from)?, id).await };
    let response = match read.await {
        Ok(response) => response,
        Err(ResponsesError::UnknownResponse) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return internal(&error),
    };
    let editor = kb.as_ref().map_or(Editor::Agent(&reply), Editor::Kb);
    let fr_revision = response.revisions.iter().find(|r| r.lang.as_str() == "fr").map(|r| r.revision);
    let first: Vec<String> = LANGUAGES.iter().take(3).map(|(code, _)| (*code).to_owned()).collect();
    let others = response.revisions.iter().map(|r| r.lang.as_str().to_owned()).filter(|c| !first.contains(c));
    let codes: Vec<String> = first.clone().into_iter().chain(others).collect();
    let mut refused = refused;
    let blocks = codes
        .into_iter()
        .map(|code| {
            let current = response.revisions.iter().find(|r| r.lang.as_str() == code);
            let (body, email) = current.map(|r| written(&r.translation)).unwrap_or_default();
            let stale = current.and_then(|r| r.source_fr_revision).zip(fr_revision).filter(|(from, now)| from < now);
            let name =
                LANGUAGES.iter().find(|(c, _)| *c == code).map_or_else(|| code.clone(), |(_, n)| (*n).to_owned());
            let refused = refused.take_if(|(lang, _)| *lang == code).map(|(_, r)| r);
            Block { code, name, revision: current.map(|r| r.revision), body, email, stale, refused }
        })
        .collect();
    let can_edit =
        response.state == ResponseState::Active && editor.may_edit(response.scope, response.official, response.owner);
    let mut res = with_csrf(state, headers, |tr, csrf_token| {
        render(&EditPage {
            tr,
            csrf_token,
            id: response.id.as_uuid().hyphenated().to_string(),
            title: response.title.as_str().to_owned(),
            public: response.scope == ResponseScope::Public,
            official: response.official,
            archived: response.state == ResponseState::Archived,
            can_edit,
            fr_revision,
            blocks,
        })
    });
    if res.status().is_success() {
        *res.status_mut() = status;
    }
    res
}

pub(crate) async fn page(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let Ok(id) = ResponseId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    show(&state, &headers, id, StatusCode::OK, None).await
}

/// Numéro de révision d'un champ caché : vide = aucun.
fn number(form: &[u8], name: &str) -> Result<Option<u32>, ()> {
    let value = field(form, name);
    if value.is_empty() { Ok(None) } else { value.parse().map(Some).map_err(|_| ()) }
}

pub(crate) async fn revise(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: Bytes,
) -> Response {
    let (reply, kb) = match rights(&state, &headers).await {
        Ok(rights) => rights,
        Err(res) => return *res,
    };
    let Ok(id) = ResponseId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    // Langues proposées par la page seulement (au plus `LANGUAGES`, sous `RESPONSE_LANGUAGES_MAX`).
    let code = field(&form, "lang");
    let known = LANGUAGES.iter().any(|(c, _)| *c == code);
    let (true, Ok(lang), Ok(expected), Ok(source)) =
        (known, Locale::parse(&code), number(&form, "expected"), number(&form, "source"))
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let (body, email) = (field(&form, "body"), field(&form, "email"));
    let refuse = |status, error| {
        let refused = Refused { error, body: body.clone(), email: email.clone() };
        show(&state, &headers, id, status, Some((lang.as_str().to_owned(), refused)))
    };
    let translation = match translation(&state, &body, &email) {
        Ok(translation) => translation,
        Err(error) => return refuse(StatusCode::UNPROCESSABLE_ENTITY, error).await,
    };
    let change = Revise { lang, expected, translation, source_fr_revision: source };
    let editor = kb.as_ref().map_or(Editor::Agent(&reply), Editor::Kb);
    let done = async {
        let mut conn = state.pool.acquire().await.map_err(ResponsesError::from)?;
        responses::revise(&mut conn, editor, id, &change, state.clock.now()).await
    };
    let conflict = |key| refuse(StatusCode::CONFLICT, ("responses-field-body", key));
    match done.await {
        Ok(_) => no_store([("HX-Redirect", format!("/responses/{}", id.as_uuid().hyphenated()))].into_response()),
        Err(ResponsesError::Denied) => refuse(StatusCode::FORBIDDEN, ("", "responses-error-edit-denied")).await,
        Err(ResponsesError::Conflict | ResponsesError::Busy) => conflict("responses-error-conflict").await,
        Err(ResponsesError::Source) => conflict("responses-error-source").await,
        Err(ResponsesError::Archived) => refuse(StatusCode::CONFLICT, ("", "responses-error-archived")).await,
        Err(ResponsesError::UnknownResponse) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => internal(&error),
    }
}
