//! Page `/responses/{id}` (P1-T12c2, BOT §5) : une réponse, la dernière révision de chaque langue, et pour qui peut la
//! modifier un formulaire par langue (français, arabe, anglais, puis les autres langues déjà écrites). Une modification
//! part de la révision lue : si quelqu'un a écrit entre-temps, elle est refusée, la saisie reste à l'écran à côté du
//! texte en vigueur. L'original est dans la langue d'origine de la réponse (ADR 0022) ; une traduction note la révision
//! de l'original qu'elle traduit et est signalée « à revoir » quand il a changé depuis. La page montre aussi le responsable et la date de dernière vérification, et offre les
//! gestes de gestion (`response_manage`) à qui peut les faire.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::inbox::utc_date;
use domain::response::{ResponseScope, ResponseTitle, Translation};
use domain::response_actions::{MacroActions, MacroAssign};
use domain::response_passage::{self, PassageEdit, PassageRow, PassageState};
use domain::{Locale, ResponseId};
use store::agents::Assignable;
use store::responses::{self, Editor, NewOrigin, Response as Stored, ResponseState, ResponsesError, Revise};
use store::tags::{CatalogueTag, TagState};

use crate::admin_tags::field;
use crate::conversation_page::{LANGUAGES, tag_label};
use crate::responses_page::{internal, rights, translation};
use crate::{AppState, assets, i18n, no_store, render, with_csrf};

/// Une langue de la page : son texte en vigueur, et la saisie refusée s'il y en a une.
struct Block {
    code: String,
    name: String,
    revision: Option<u32>,
    /// L'original de la réponse (langue d'origine) : il ne cite aucune source.
    origin: bool,
    /// Texte commun et texte d'email en vigueur, sous la forme où on les écrit ; titre propre à la langue (vide : aucun).
    body: String,
    email: String,
    title: String,
    /// Traduction qui ne traduit pas la dernière révision de l'original : (celle qu'elle traduit, la dernière).
    stale: Option<(u32, u32)>,
    refused: Option<Refused>,
    /// Passages d'une traduction face à ceux de l'original (P1-T21f4), texte commun puis texte d'email.
    passages: Vec<Passage>,
    /// Traduction validée passage par passage, d'une langue de la liste de l'outil : elle peut devenir l'original.
    may_lead: bool,
}

/// Une ligne de la comparaison d'une traduction à l'original, avec le geste qu'elle permet.
struct Passage {
    /// `common` ou `email`, et la place de la ligne dans la comparaison de ce texte.
    part: String,
    at: usize,
    /// `ok`, `review`, `translate` ou `orphan` (classe) ; clé de traduction de l'état.
    kind: String,
    state: &'static str,
    /// Gestes permis sur la ligne : `validate`, `write`, `remove`.
    gestures: Vec<String>,
    original: String,
    translation: String,
    /// À revoir : le texte de l'original que ce passage traduisait, s'il est connu.
    was: Option<String>,
}

fn passages(part: &'static str, rows: Vec<PassageRow>) -> impl Iterator<Item = Passage> {
    rows.into_iter().enumerate().map(move |(at, row)| {
        let (kind, state, gestures): (_, _, &[&str]) = match row.state {
            PassageState::UpToDate => ("ok", "responses-passage-ok", &[]),
            PassageState::ToReview => ("review", "responses-passage-review", &["validate", "write"]),
            PassageState::ToTranslate => ("translate", "responses-passage-translate", &["write"]),
            PassageState::Orphan => ("orphan", "responses-passage-orphan", &["remove"]),
        };
        let gestures = gestures.iter().map(|g| (*g).to_owned()).collect();
        // Un passage déplacé traduit le même texte : rien à montrer de plus.
        let was = row
            .source
            .filter(|s| row.state == PassageState::ToReview && !s.is_empty() && Some(s) != row.original.as_ref());
        let (original, translation) = (row.original.unwrap_or_default(), row.translation.unwrap_or_default());
        Passage { part: part.to_owned(), at, kind: kind.to_owned(), state, gestures, original, translation, was }
    })
}

/// Passages d'une langue de la page : rien pour l'original ou une langue sans texte.
fn rows_of(response: &Stored, revision: Option<&responses::Revision>) -> Vec<Passage> {
    let Some((common, email)) = revision.and_then(|r| response.passages(r)) else { return Vec::new() };
    passages("common", common).chain(passages("email", email)).collect()
}

pub(crate) struct Refused {
    error: (&'static str, &'static str),
    body: String,
    email: String,
    title: String,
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
    /// Dernière révision de l'original, citée par une traduction.
    origin_revision: Option<u32>,
    blocks: Vec<Block>,
    owner_id: String,
    owner_name: String,
    /// Langue de l'original, pour lire ses passages.
    origin_code: String,
    /// Langues de la liste de l'outil qui n'ont pas encore de section : (code, nom).
    addable: Vec<(String, String)>,
    /// Dernière vérification, `AAAA-MM-JJ` (UTC).
    verified: String,
    /// Archiver, restaurer, marquer vérifiée : qui peut modifier la réponse, archivée ou non.
    can_manage: bool,
    /// Transférer, changer la portée : rédacteur, réponse non archivée ; comptes qui peuvent tenir une réponse.
    kb_manage: bool,
    agents: Vec<Assignable>,
    /// Le responsable figure dans `agents` ; sinon le choix part d'une option vide (aucun transfert par mégarde).
    owner_listed: bool,
    /// Refus d'un geste de gestion (clé de traduction).
    alert: Option<&'static str>,
    /// Actions de la macro (P1-T12e), pour qui peut modifier la réponse active.
    macro_form: Option<MacroForm>,
}

/// Choix du formulaire des actions : (valeur, libellé, choisi). Les libellés des statuts sont des clés de traduction.
/// Une étiquette archivée ou un agent hors liste déjà enregistrés restent affichés, choisis et marqués indisponibles
/// (dernier champ `false`) : l'enregistrement suivant les refuse au lieu de les effacer sans le dire.
struct MacroForm {
    tags: Vec<(String, String, bool, bool)>,
    assign: Vec<(String, String, bool, bool)>,
    status: Vec<(String, &'static str, bool)>,
}

fn macro_form(actions: &MacroActions, catalogue: &[CatalogueTag], agents: &[Assignable], lang: &str) -> MacroForm {
    let tags = catalogue
        .iter()
        .filter(|t| t.state == TagState::Active || actions.tags().contains(&t.id))
        .map(|t| {
            let chosen = actions.tags().contains(&t.id);
            (t.id.as_uuid().to_string(), tag_label(t, lang), chosen, t.state == TagState::Active)
        })
        .collect();
    let (_, assign, status) = actions.to_parts();
    let assign_choices = agents.iter().map(|a| (a.id.clone(), a.display_name.clone()));
    let mut assign: Vec<_> = std::iter::once(("me".to_owned(), String::new()))
        .chain(assign_choices)
        .map(|(value, label)| {
            let chosen = assign.as_deref() == Some(value.as_str());
            (value, label, chosen, true)
        })
        .collect();
    if let Some(MacroAssign::Agent(stored)) = actions.assign() {
        let stored = stored.as_uuid().to_string();
        if !assign.iter().any(|(value, ..)| *value == stored) {
            assign.push((stored, String::new(), true, false));
        }
    }
    let choices = crate::triage::SNOOZE_CHOICES.iter().map(|(_, secs, label)| (format!("snooze:{secs}"), *label));
    let status = std::iter::once(("resolve".to_owned(), "action-resolve"))
        .chain(choices)
        .map(|(value, label)| {
            let chosen = status.as_deref() == Some(value.as_str());
            (value, label, chosen)
        })
        .collect();
    MacroForm { tags, assign, status }
}

fn written(translation: &Translation) -> (String, String) {
    (translation.common().authored(), translation.email().map(|e| e.authored()).unwrap_or_default())
}

/// Ce qu'une page montre en plus de la réponse : la saisie refusée d'une langue, ou le refus d'un geste de gestion.
pub(crate) enum Shown {
    Plain,
    /// Une langue de la liste de l'outil à ajouter : sa section vide s'affiche (P1-T21f4b).
    Adding(String),
    Refused(String, Refused),
    Alert(&'static str),
}

/// La page, avec ce qui a été refusé s'il y a lieu.
pub(crate) async fn show(
    state: &AppState,
    headers: &HeaderMap,
    id: ResponseId,
    status: StatusCode,
    shown: Shown,
) -> Response {
    let mut adding = None;
    let (refused, alert) = match shown {
        Shown::Plain => (None, None),
        Shown::Adding(code) => {
            adding = Some(code);
            (None, None)
        }
        Shown::Refused(lang, refused) => (Some((lang, refused)), None),
        Shown::Alert(key) => (None, Some(key)),
    };
    let (reply, kb) = match rights(state, headers).await {
        Ok(rights) => rights,
        Err(res) => return *res,
    };
    let read = async {
        let mut conn = state.pool.acquire().await.map_err(ResponsesError::from)?;
        let response = responses::get(&mut conn, id).await?;
        let owner = store::agents::display_name(&mut conn, response.owner).await?.unwrap_or_default();
        // Noms des comptes : choix du responsable (rédacteur) et assignation d'une macro (qui peut la modifier).
        let editor = kb.as_ref().map_or(Editor::Agent(&reply), Editor::Kb);
        let can_manage = editor.may_edit(response.scope, response.official, response.owner);
        let agents = if can_manage { store::agents::assignable(&mut conn).await? } else { Vec::new() };
        let catalogue = if can_manage {
            store::tags::list(&mut conn).await.map_err(|_| ResponsesError::Corrupt)?
        } else {
            Vec::new()
        };
        Ok::<_, ResponsesError>((response, owner, agents, catalogue))
    };
    let (response, owner_name, agents, catalogue) = match read.await {
        Ok(read) => read,
        Err(ResponsesError::UnknownResponse) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return internal(&error),
    };
    let editor = kb.as_ref().map_or(Editor::Agent(&reply), Editor::Kb);
    let origin = response.source_lang;
    let origin_revision = response.revisions.iter().find(|r| r.lang == origin).map(|r| r.revision);
    let first: Vec<String> = LANGUAGES.iter().take(3).map(|(code, _)| (*code).to_owned()).collect();
    let others = response.revisions.iter().map(|r| r.lang.as_str().to_owned()).filter(|c| !first.contains(c));
    let mut codes: Vec<String> = first.clone().into_iter().chain(others).collect();
    // Langue ajoutée, ou saisie refusée dans une langue pas encore écrite : sa section, une fois, à la fin.
    let wanted = adding.into_iter().chain(refused.as_ref().map(|(lang, _)| lang.clone()));
    for code in wanted {
        if LANGUAGES.iter().any(|(c, _)| *c == code) && !codes.contains(&code) {
            codes.push(code);
        }
    }
    let addable: Vec<(String, String)> = LANGUAGES
        .iter()
        .filter(|(code, _)| !codes.iter().any(|c| c == code))
        .map(|(code, name)| ((*code).to_owned(), (*name).to_owned()))
        .collect();
    let mut refused = refused;
    let blocks = codes
        .into_iter()
        .map(|code| {
            let current = response.revisions.iter().find(|r| r.lang.as_str() == code);
            let (body, email) = current.map(|r| written(&r.translation)).unwrap_or_default();
            // Même règle que la liste et l'insertion (`Response::late`) : (révision de l'original traduite, `0` sans
            // source ou d'un autre original ; dernière révision de l'original).
            let cited = |r: &responses::Revision| match r.source {
                Some((lang, from)) if lang == origin => from,
                _ => 0,
            };
            let late = current.filter(|r| response.late(r));
            let stale = late.map(cited).zip(origin_revision);
            let name =
                LANGUAGES.iter().find(|(c, _)| *c == code).map_or_else(|| code.clone(), |(_, n)| (*n).to_owned());
            let refused = refused.take_if(|(lang, _)| *lang == code).map(|(_, r)| r);
            let origin = code == origin.as_str();
            let passages = rows_of(&response, current);
            let listed = LANGUAGES.iter().any(|(c, _)| *c == code);
            let may_lead = listed && !origin && current.is_some() && passages.iter().all(|p| p.kind == "ok");
            let revision = current.map(|r| r.revision);
            let title = current.and_then(|r| r.title.as_ref()).map(|t| t.as_str().to_owned()).unwrap_or_default();
            Block { code, name, revision, origin, body, email, title, stale, refused, passages, may_lead }
        })
        .collect();
    let can_manage = editor.may_edit(response.scope, response.official, response.owner);
    let can_edit = response.state == ResponseState::Active && can_manage;
    let (year, month, day) = utc_date(response.verified_at.as_unix_micros());
    let mut res = with_csrf(state, headers, |tr, csrf_token| {
        let macro_form = can_edit.then(|| macro_form(&response.actions, &catalogue, &agents, tr.lang()));
        render(&EditPage {
            tr,
            csrf_token,
            id: response.id.as_uuid().hyphenated().to_string(),
            title: response.title.as_str().to_owned(),
            public: response.scope == ResponseScope::Public,
            official: response.official,
            archived: response.state == ResponseState::Archived,
            can_edit,
            origin_revision,
            blocks,
            owner_listed: agents.iter().any(|a| a.id == response.owner.as_uuid().hyphenated().to_string()),
            owner_id: response.owner.as_uuid().hyphenated().to_string(),
            owner_name,
            origin_code: origin.as_str().to_owned(),
            addable,
            verified: format!("{year:04}-{month:02}-{day:02}"),
            can_manage,
            kb_manage: kb.is_some() && response.state == ResponseState::Active,
            agents,
            alert,
            macro_form,
        })
    });
    if res.status().is_success() {
        *res.status_mut() = status;
    }
    res
}

/// `?add=<code>` : la section vide d'une langue de la liste de l'outil, pour l'écrire (P1-T21f4b) ; un code hors liste
/// est ignoré.
pub(crate) async fn page(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    uri: Uri,
) -> Response {
    let Ok(id) = ResponseId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let query = uri.query().unwrap_or_default().as_bytes();
    let adding = Some(field(query, "add")).filter(|code| !code.is_empty());
    let shown = adding.map_or(Shown::Plain, Shown::Adding);
    show(&state, &headers, id, StatusCode::OK, shown).await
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
    let (body, email, title) = (field(&form, "body"), field(&form, "email"), field(&form, "title"));
    let refuse = |status, error| {
        let refused = Refused { error, body: body.clone(), email: email.clone(), title: title.clone() };
        show(&state, &headers, id, status, Shown::Refused(lang.as_str().to_owned(), refused))
    };
    let translation = match translation(&state, &body, &email) {
        Ok(translation) => translation,
        Err(error) => return refuse(StatusCode::UNPROCESSABLE_ENTITY, error).await,
    };
    // Titre dans cette langue, facultatif (P1-T21f5) : vide = celui de l'original.
    let title = match title.trim() {
        "" => None,
        written => match ResponseTitle::parse(written) {
            Ok(title) => Some(title),
            Err(_) => {
                return refuse(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    ("responses-field-title-lang", "responses-error-title"),
                )
                .await;
            }
        },
    };
    let change = Revise { lang, expected, translation, source_revision: source, passage_sources: None, title };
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

/// Geste sur un passage d'une traduction (P1-T21f4, ADR 0022 point 6) : valider, écrire (corriger ou traduire) ou
/// retirer la ligne `at` du texte `part`. Une nouvelle révision de la langue garde la source de chaque passage ; seule
/// celle de ce passage change. Refusé si la langue ou l'original ont changé depuis la lecture (`expected`, `source`).
pub(crate) async fn passage(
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
    let code = field(&form, "lang");
    let known = LANGUAGES.iter().any(|(c, _)| *c == code);
    let part = field(&form, "part");
    let edit = match field(&form, "action").as_str() {
        "validate" => PassageEdit::Validate,
        "write" => PassageEdit::Write(field(&form, "text")),
        "remove" => PassageEdit::Remove,
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    let (true, true, Ok(lang), Ok(Some(expected)), Ok(Some(source)), Ok(at)) = (
        known,
        part == "common" || part == "email",
        Locale::parse(&code),
        number(&form, "expected"),
        number(&form, "source"),
        field(&form, "at").parse::<usize>(),
    ) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let alert = |status, key| show(&state, &headers, id, status, Shown::Alert(key));
    if let PassageEdit::Write(text) = &edit
        && response_passage::count(text) != 1
    {
        return alert(StatusCode::UNPROCESSABLE_ENTITY, "responses-error-passage-one").await;
    }
    let read = async {
        let mut conn = state.pool.acquire().await.map_err(ResponsesError::from)?;
        responses::get(&mut conn, id).await
    };
    let response = match read.await {
        Ok(response) => response,
        Err(ResponsesError::UnknownResponse) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return internal(&error),
    };
    let current = response.revisions.iter().find(|r| r.lang == lang);
    let Some(current) = current.filter(|r| r.revision == expected) else {
        return alert(StatusCode::CONFLICT, "responses-error-conflict").await;
    };
    if response.original().map(|r| r.revision) != Some(source) {
        return alert(StatusCode::CONFLICT, "responses-error-source").await;
    }
    let Some((common, email)) = response.passages(current) else { return StatusCode::BAD_REQUEST.into_response() };
    let rows = if part == "common" { common } else { email };
    let Some(done) = response_passage::apply(&rows, at, &edit) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let mut sources = response.passage_sources(current);
    let (mut body, mut text_email) = written(&current.translation);
    let joined = done.passages.join("\n\n");
    if part == "common" {
        (body, sources.common) = (joined, done.sources);
    } else {
        (text_email, sources.email) = (joined, done.sources);
    }
    let translation = match translation(&state, &body, &text_email) {
        Ok(translation) => translation,
        Err((_, key)) => return alert(StatusCode::UNPROCESSABLE_ENTITY, key).await,
    };
    let change = Revise {
        lang,
        expected: Some(expected),
        translation,
        source_revision: Some(source),
        passage_sources: Some(sources),
        title: current.title.clone(),
    };
    let editor = kb.as_ref().map_or(Editor::Agent(&reply), Editor::Kb);
    let done = async {
        let mut conn = state.pool.acquire().await.map_err(ResponsesError::from)?;
        responses::revise(&mut conn, editor, id, &change, state.clock.now()).await
    };
    match done.await {
        Ok(_) => {
            // Sans ancre : une adresse qui ne diffère que par l'ancre ne recharge pas la page.
            no_store([("HX-Redirect", format!("/responses/{}", id.as_uuid().hyphenated()))].into_response())
        }
        Err(ResponsesError::Denied) => alert(StatusCode::FORBIDDEN, "responses-error-edit-denied").await,
        Err(ResponsesError::Conflict | ResponsesError::Busy) => {
            alert(StatusCode::CONFLICT, "responses-error-conflict").await
        }
        Err(ResponsesError::Source) => alert(StatusCode::CONFLICT, "responses-error-source").await,
        Err(ResponsesError::Archived) => alert(StatusCode::CONFLICT, "responses-error-archived").await,
        Err(ResponsesError::UnknownResponse) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => internal(&error),
    }
}

/// Fait d'une traduction entièrement à jour l'original de la réponse (P1-T21f4b, ADR 0022 point 2), sur les révisions
/// lues de cette langue (`expected`) et de l'original (`source`).
pub(crate) async fn origin(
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
    let code = field(&form, "lang");
    let known = LANGUAGES.iter().any(|(c, _)| *c == code);
    let (true, Ok(lang), Ok(Some(expected)), Ok(Some(source))) =
        (known, Locale::parse(&code), number(&form, "expected"), number(&form, "source"))
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let alert = |status, key| show(&state, &headers, id, status, Shown::Alert(key));
    // Titre de la réponse dans sa nouvelle langue d'origine (P1-T21f5) : jamais un titre écrit dans une autre langue.
    let Ok(title) = ResponseTitle::parse(&field(&form, "title")) else {
        return alert(StatusCode::UNPROCESSABLE_ENTITY, "responses-error-origin-title").await;
    };
    let editor = kb.as_ref().map_or(Editor::Agent(&reply), Editor::Kb);
    let done = async {
        let mut conn = state.pool.acquire().await.map_err(ResponsesError::from)?;
        responses::set_origin(
            &mut conn,
            editor,
            id,
            &NewOrigin { lang, expected_origin: source, expected, title },
            state.clock.now(),
        )
        .await
    };
    match done.await {
        Ok(()) => no_store([("HX-Redirect", format!("/responses/{}", id.as_uuid().hyphenated()))].into_response()),
        Err(ResponsesError::Denied) => alert(StatusCode::FORBIDDEN, "responses-error-edit-denied").await,
        Err(ResponsesError::NotUpToDate) => alert(StatusCode::CONFLICT, "responses-error-origin-late").await,
        Err(ResponsesError::Conflict | ResponsesError::Busy | ResponsesError::Source) => {
            alert(StatusCode::CONFLICT, "responses-error-conflict").await
        }
        Err(ResponsesError::Archived) => alert(StatusCode::CONFLICT, "responses-error-archived").await,
        Err(ResponsesError::UnknownResponse) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => internal(&error),
    }
}
