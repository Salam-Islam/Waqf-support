//! Insérer une réponse dans une demande (P1-T12d2, SPEC F-MACRO-2 et F-MACRO-3). `GET /c/{number}/responses` liste
//! les réponses actives pour la palette ; `GET /c/{number}/responses/{id}` rend une réponse pour cette demande : la
//! langue du contact, sinon l'anglais, sinon la langue d'origine de la réponse (`fallback` pour l'avertissement), le texte d'email s'il
//! existe, variables remplacées (`empty` : variables restées vides). Rien n'est écrit : l'agent relit le texte dans
//! le champ de réponse avant d'envoyer. `actions` : les actions de la macro (P1-T12e4), champs du formulaire de réponse
//! libellés dans la langue de l'agent, montrés sous le champ et retirables avant l'envoi. `images` : ses captures, que le script joint
//! ensuite une à une (`response_images::join`). Une réponse que cite le bot en ligne garde
//! son texte en ligne, même archivée, jusqu'à la mise en ligne suivante (F-MACRO-4).

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::response::{LanguageChoice, ResponseTitle, Values, choose_language, render};
use domain::response_actions::{MacroActions, MacroAssign, MacroStatus};
use domain::{ConversationNumber, Locale, ResponseId};
use serde_json::{Value, json};
use store::agents::Assignable;
use store::response_images;
use store::responses::{self, InsertContext, ResponseState, ResponsesError, Summary};
use store::tags::{CatalogueTag, TagState};

use crate::conversation_page::{LANGUAGES, tag_label};
use crate::i18n::Tr;
use crate::triage::spoken_pause;

use crate::responses_page::{Rights, internal};
use crate::{AppState, no_store};

/// Prénom d'un nom affiché : son premier mot, s'il ressemble à un prénom. Le nom d'un contact vient de l'en-tête
/// `From`, choisi par l'expéditeur : une adresse, un sigle (« M. ») ou un mot à chiffres ne sont pas un prénom, la
/// variable reste vide et l'agent en est averti.
fn first_name(name: Option<&str>) -> Option<&str> {
    name.and_then(|name| name.split_whitespace().next()).filter(|word| {
        word.chars().filter(|c| c.is_alphabetic()).count() >= 2
            && !word.chars().any(|c| c == '@' || c == '.' || c.is_numeric())
    })
}

/// Actions de la macro en champs du formulaire de réponse (`name`, `value`, `label`). Une étiquette archivée ou un
/// compte qui n'est plus assignable sont omis : l'envoi les refuserait, l'agent ne doit pas les voir en file.
fn queued_actions(
    actions: &MacroActions,
    catalogue: &[CatalogueTag],
    agents: &[Assignable],
    tr: &Tr<'_>,
) -> Vec<Value> {
    let field = |name: &str, value: String, label: String| json!({ "name": name, "value": value, "label": label });
    let (_, assign, status) = actions.to_parts();
    let tags = actions.tags().iter().filter_map(|id| {
        let tag = catalogue.iter().find(|t| t.id == *id && t.state == TagState::Active)?;
        Some(field("macro_tag", tag.id.as_uuid().to_string(), tag_label(tag, tr.lang())))
    });
    let assign = actions.assign().zip(assign).and_then(|(who, value)| {
        let label = match who {
            MacroAssign::Me => tr.msg("macro-actions-queued-me"),
            MacroAssign::Agent(_) => agents.iter().find(|a| a.id == value)?.display_name.clone(),
        };
        Some(field("macro_assign", value, label))
    });
    let status = actions.status().zip(status).map(|(what, value)| {
        let label = match what {
            MacroStatus::Resolve => tr.msg("action-resolve"),
            MacroStatus::Snooze(pause) => format!("{} {}", tr.msg("snooze-for"), spoken_pause(tr, pause)),
        };
        field("macro_status", value, label)
    });
    tags.chain(assign).chain(status).collect()
}

/// Langues d'une réponse dans l'ordre de l'outil (`LANGUAGES`), puis les autres par code ; `late` : traduction à revoir.
fn languages(row: &Summary) -> Vec<Value> {
    let rank = |lang: &Locale| LANGUAGES.iter().position(|(code, _)| *code == lang.as_str()).unwrap_or(LANGUAGES.len());
    let mut langs = row.languages.clone();
    langs.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.as_str().cmp(b.as_str())));
    langs.iter().map(|lang| json!({ "code": lang.as_str(), "late": row.late.contains(lang) })).collect()
}

/// Titre montré à l'agent (ADR 0022 point 7) : celui de la langue de son interface s'il existe, sinon celui de
/// l'original ; avec le code de sa langue.
fn shown_title<'a>(row: &'a Summary, ui: &str) -> (&'a str, &'a str) {
    match row.titles.iter().find(|(lang, _)| lang.as_str() == ui) {
        Some((lang, title)) => (title.as_str(), lang.as_str()),
        None => (row.title.as_str(), row.source_lang.as_str()),
    }
}

/// Langue de la demande, si elle est connue et bien écrite.
fn contact_language(context: &InsertContext) -> Option<Locale> {
    context.language.as_deref().and_then(|code| Locale::parse(code).ok())
}

pub(crate) async fn list(
    State(state): State<AppState>,
    _: Rights,
    headers: HeaderMap,
    Path(number): Path<String>,
) -> Response {
    let ui = state.i18n.negotiate(&headers).lang().to_owned();
    let Ok(number) = ConversationNumber::parse(&number, &state.settings.conversation_prefix) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let read = async {
        let mut conn = state.pool.acquire().await.map_err(ResponsesError::from)?;
        match responses::insert_context(&mut conn, number).await? {
            Some(context) => {
                let unknown = responses::team_unknown_lang(&mut conn).await?;
                responses::macros(&mut conn, &state.settings.allowed_links)
                    .await
                    .map(|listed| Some((context, listed, unknown)))
            }
            None => Ok(None),
        }
    };
    match read.await {
        Ok(Some((context, listed, unknown))) => {
            let wanted = contact_language(&context);
            let rows: Vec<_> = listed
                .rows
                .iter()
                .filter(|row| row.state == ResponseState::Active)
                .map(|row| {
                    // Langue choisie d'office pour ce contact (F-MACRO-3) ; l'agent peut en prendre une autre.
                    let (pick, fallback) =
                        match choose_language(&row.languages, &row.source_lang, wanted.as_ref(), &unknown) {
                            LanguageChoice::Exact(lang) => (Some(lang), false),
                            LanguageChoice::Fallback(lang) => (Some(lang), true),
                            LanguageChoice::Missing => (None, false),
                        };
                    let (title, title_lang) = shown_title(row, &ui);
                    json!({
                        "id": row.id.as_uuid().hyphenated().to_string(),
                        "title": title,
                        "title_lang": title_lang,
                        // Tous les titres, celui de l'original compris : la recherche les lit tous.
                        "titles": std::iter::once(&row.title)
                            .chain(row.titles.iter().map(|(_, t)| t))
                            .map(ResponseTitle::as_str)
                            .collect::<Vec<_>>(),
                        "langs": languages(row),
                        "pick": pick.map(|lang| lang.as_str().to_owned()),
                        "fallback": fallback,
                    })
                })
                .collect();
            no_store(Json(json!({ "rows": rows, "truncated": listed.truncated })).into_response())
        }
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => internal(&error),
    }
}

/// Langue choisie par l'agent dans la palette (`?lang=`, P1-T21f1) : `Ok(None)` sans choix, `Err` si elle est donnée
/// plusieurs fois.
fn chosen(uri: &Uri) -> Result<Option<String>, ()> {
    let mut langs = url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
        .filter(|(key, _)| key == "lang")
        .map(|(_, value)| value.into_owned());
    match (langs.next(), langs.next()) {
        (first, None) => Ok(first),
        (_, Some(_)) => Err(()),
    }
}

pub(crate) async fn insert(
    State(state): State<AppState>,
    rights: Rights,
    headers: HeaderMap,
    Path((number, id)): Path<(String, String)>,
    uri: Uri,
) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let (Ok(number), Ok(id)) = (ConversationNumber::parse(&number, prefix), ResponseId::parse(&id)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let read = async {
        let mut conn = state.pool.acquire().await.map_err(ResponsesError::from)?;
        let Some(context) = responses::insert_context(&mut conn, number).await? else {
            return Err(ResponsesError::UnknownResponse);
        };
        let macro_of = responses::macro_of(&mut conn, id, &state.settings.allowed_links).await?;
        let agent = store::agents::display_name(&mut conn, rights.agent()).await?;
        let catalogue = store::tags::list(&mut conn).await.map_err(|error| {
            tracing::error!(%error, "réponse : catalogue des étiquettes illisible");
            ResponsesError::Corrupt
        })?;
        let agents = store::agents::assignable(&mut conn).await?;
        let unknown = responses::team_unknown_lang(&mut conn).await?;
        let images = response_images::list(&mut conn, id).await?;
        Ok((context, macro_of, agent, catalogue, agents, unknown, images))
    };
    let (context, (response, late), agent, catalogue, agents, unknown, images) = match read.await {
        Ok(read) => read,
        Err(ResponsesError::UnknownResponse) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return internal(&error),
    };
    if response.state != ResponseState::Active {
        return (StatusCode::CONFLICT, Json(json!({ "error": "archived" }))).into_response();
    }
    let Ok(chosen) = chosen(&uri) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let available: Vec<Locale> = response.revisions.iter().map(|r| r.lang).collect();
    let (lang, fallback) = match chosen.as_deref() {
        // Une langue choisie par l'agent n'est pas un repli ; elle doit exister dans la réponse.
        Some(code) => match Locale::parse(code).ok().filter(|lang| lang.as_str() == code && available.contains(lang)) {
            Some(lang) => (lang, false),
            None => return StatusCode::NOT_FOUND.into_response(),
        },
        None => match choose_language(&available, &response.source_lang, contact_language(&context).as_ref(), &unknown)
        {
            LanguageChoice::Exact(lang) => (lang, false),
            LanguageChoice::Fallback(lang) => (lang, true),
            LanguageChoice::Missing => {
                return (StatusCode::CONFLICT, Json(json!({ "error": "missing" }))).into_response();
            }
        },
    };
    let Some(revision) = response.revisions.iter().find(|r| r.lang == lang) else {
        return internal(&ResponsesError::Corrupt);
    };
    // Traduction qui ne traduit pas le texte en vigueur de l'original : « à revoir », dit à l'agent (ADR 0022).
    let late = late.contains(&lang);
    // Demande email : le texte d'email s'il existe (formule de politesse, variables), sinon le texte commun.
    let common = revision.translation.common();
    let text = if context.email { revision.translation.email().unwrap_or(common) } else { common };
    let values =
        Values::new(first_name(context.contact_name.as_deref()), first_name(agent.as_deref()), &number, prefix);
    match render(text, &values) {
        Ok(rendered) => no_store(
            Json(json!({
                "lang": lang.as_str(),
                "fallback": fallback,
                "unknown": fallback && contact_language(&context).is_none(),
                "late": late,
                "text": rendered.text,
                "empty": rendered.empty,
                "actions": queued_actions(&response.actions, &catalogue, &agents, &state.i18n.negotiate(&headers)),
                "images": images.iter().map(|i| json!({ "id": i.id.as_uuid().to_string(), "name": i.name })).collect::<Vec<_>>(),
            }))
            .into_response(),
        ),
        Err(error) => {
            tracing::error!(%error, "réponse : rendu impossible");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// `POST /c/{number}/responses/{id}/inserted` (`lang=`) : le script l'appelle une fois le texte écrit dans le champ
/// (P2-T6c). La lecture seule, elle, n'écrit rien.
pub(crate) async fn inserted(
    State(state): State<AppState>,
    rights: Rights,
    Path((number, id)): Path<(String, String)>,
    form: Bytes,
) -> Response {
    let prefix = &state.settings.conversation_prefix;
    let (Ok(number), Ok(id)) = (ConversationNumber::parse(&number, prefix), ResponseId::parse(&id)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let lang = url::form_urlencoded::parse(&form).find(|(key, _)| key == "lang");
    let Some(lang) = lang.and_then(|(_, value)| Locale::parse(&value).ok()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let write = async {
        let mut conn = state.pool.acquire().await.map_err(ResponsesError::from)?;
        responses::record_insert(&mut conn, rights.reply(), number, id, &lang, state.clock.now()).await
    };
    match write.await {
        Ok(true) => no_store(StatusCode::NO_CONTENT.into_response()),
        Ok(false) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => internal(&error),
    }
}
