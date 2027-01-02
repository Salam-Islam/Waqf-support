//! Barre de parole (P1-T21d2, CIBLE §9) : `POST /parole` reçoit la phrase tapée par l'agent et rend ce que
//! `domain::parole` en a compris, en JSON. Rien n'est fait ici : la page désigne l'élément déjà présent (la commande de
//! la palette du même nom) et, pour un geste qui change la demande, attend « Valider ». Le jeton CSRF est vérifié par la
//! couche commune ; la phrase n'est ni gardée ni écrite dans un journal. Ouvrir une page n'est proposé qu'à qui la navigation
//! la propose ; la page refait son contrôle.

use std::pin::Pin;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::ai_use::AiUse;
use domain::authz::{Principal, can_reply};
use domain::parole::{Gesture, NotUnderstood, Order, Page, interpret, names_a_time};
use domain::parole_menu::{Unread, menu};
use domain::voice::{Clip, ClipError, HeardError, heard};
use domain::{ConversationNumber, Locale, Timestamp};
use serde_json::{Value, json};
use store::conversation::RepoError;
use store::reply::find;
use store::{agents, ai_orders, service_settings};

use crate::admin_home::has_settings;
use crate::inbox::tool_links;
use crate::session::Signed;
use crate::{AppState, no_store};

/// `path`, suivi de `?q=` et des mots cherchés.
fn sought(path: &str, words: &str) -> String {
    let words: String = url::form_urlencoded::byte_serialize(words.as_bytes()).collect();
    format!("{path}?q={words}")
}

fn opens(principal: &Principal, page: Page) -> bool {
    match page {
        Page::Search | Page::Account => true,
        Page::Settings => has_settings(principal),
        page => tool_links(principal).iter().any(|(path, ..)| *path == page.path()),
    }
}

/// La ligne d'un menu fermé que le modèle a choisie pour cette phrase, au plus une.
pub type ReadOrder = Arc<dyn Fn(Vec<&'static str>, String, Timestamp) -> Reading + Send + Sync>;
type Reading = Pin<Box<dyn Future<Output = Result<Option<usize>, Unread>> + Send>>;

/// La réponse que le modèle écrit, dans cette langue, avec les mots dictés (P1-T25c).
pub type WriteTold = Arc<dyn Fn(Locale, String, Timestamp) -> Writing + Send + Sync>;
type Writing = Pin<Box<dyn Future<Output = Result<String, Unread>> + Send>>;

/// Met une voix par écrit, dans cette langue ; les mots attendus sont les nôtres (P1-T25d).
pub type HearVoice = Arc<dyn Fn(Clip, Locale, String) -> Hearing + Send + Sync>;
type Hearing = Pin<Box<dyn Future<Output = Result<String, Unread>> + Send>>;

/// La phrase, une fois et une seule.
fn phrase(form: &[u8]) -> Option<String> {
    once(form, "texte")
}

fn once(form: &[u8], name: &str) -> Option<String> {
    let mut fields = url::form_urlencoded::parse(form).filter(|(key, _)| key == name);
    match (fields.next(), fields.next()) {
        (Some((_, text)), None) => Some(text.into_owned()),
        _ => None,
    }
}

/// Le nom d'une page tel que la navigation l'écrit.
fn title(page: Page) -> &'static str {
    match page {
        Page::Search => "search-submit",
        Page::Responses => "rail-responses",
        Page::Bot => "rail-bot",
        Page::HelpCenter => "rail-kb",
        Page::Team => "rail-team",
        Page::Reports => "rail-reports",
        Page::Settings => "rail-settings",
        Page::Account => "account-title",
    }
}

/// Ce que la page fait de cet ordre, tiré de la phrase `text`.
fn told(state: &AppState, principal: &Principal, order: Result<Order, NotUnderstood>, text: &str) -> Value {
    let go = |page: Page, href: String| {
        if opens(principal, page) { json!({ "kind": "go", "href": href }) } else { json!({ "kind": "absent" }) }
    };
    match order {
        Ok(Order::Go(view)) => json!({ "kind": "show", "target": format!("palette-view-{}", view.as_str()) }),
        // La pause proposée est la durée habituelle : la page dit que le moment demandé est laissé de côté.
        Ok(Order::Do(Gesture::Snooze)) if names_a_time(text) => {
            json!({ "kind": "act", "target": format!("palette-action-{}", Gesture::Snooze.palette_id()), "timed": true })
        }
        Ok(Order::Do(gesture)) => json!({
            "kind": if gesture.changes_request() { "act" } else { "show" },
            "target": format!("palette-action-{}", gesture.palette_id()),
        }),
        Ok(Order::Prepare(words)) => json!({ "kind": "prepare", "words": words }),
        Ok(Order::Open(page)) => go(page, page.path().to_owned()),
        Ok(Order::Setting(words)) => go(Page::Settings, sought(Page::Settings.path(), &words)),
        Ok(Order::Find(words)) => go(Page::Search, sought(Page::Search.path(), &words)),
        // « AB-1010 » n'est pas une demande d'ici.
        Ok(Order::Show { prefix, number }) => {
            let ours = &state.settings.conversation_prefix;
            if prefix.is_some_and(|typed| !typed.eq_ignore_ascii_case(ours.as_str())) {
                json!({ "kind": "unknown" })
            } else {
                json!({ "kind": "go", "href": format!("/c/{}", number.to_text(ours)) })
            }
        }
        Ok(Order::Pass(name)) => json!({ "kind": "pass", "words": name }),
        Ok(Order::PassToTeam) => json!({ "kind": "pass", "words": "" }),
        // Écrire demande l'IA (`understand`) : ici, elle est éteinte, ou la personne ne répond pas aux demandes.
        Ok(Order::Tell(_)) => json!({ "kind": "untold" }),
        Ok(Order::Refused) => json!({ "kind": "refused" }),
        Err(NotUnderstood) => json!({ "kind": "unknown" }),
    }
}

/// Le modèle qui lit cette phrase à la place des tables : l'IA allumée pour cela, pour qui répond aux demandes (le budget du jour est celui des
/// brouillons), et une phrase dont le menu n'est pas vide.
async fn reader(state: &AppState, principal: &Principal, text: &str) -> Option<ReadOrder> {
    let reader = state.ai_orders.clone().filter(|_| !menu(text).is_empty())?;
    lit(state, principal, AiUse::Orders).await.then_some(reader)
}

/// L'IA est allumée pour `of`, et cette personne répond aux demandes.
async fn lit(state: &AppState, principal: &Principal, of: AiUse) -> bool {
    if can_reply(principal).is_err() {
        return false;
    }
    let read = async { service_settings::ai_drafts(&mut *state.pool.acquire().await?).await };
    match read.await {
        Ok((settings, _)) => settings.runs(of),
        Err(error) => {
            tracing::error!(%error, "« Demander » : réglages de l'IA illisibles");
            false
        }
    }
}

pub(crate) async fn understand(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    form: Bytes,
) -> Response {
    let Some(text) = phrase(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let order = interpret(&text);
    let body = if order.is_err() && reader(&state, &principal, &text).await.is_some() {
        // La page dit que l'IA lit, puis le lui demande (`read_by_model`) : le modèle peut prendre une minute.
        json!({ "kind": "ask" })
    } else if matches!(order, Ok(Order::Tell(_)))
        && state.ai_told.is_some()
        && lit(&state, &principal, AiUse::Orders).await
    {
        json!({ "kind": "tell" })
    } else {
        told(&state, &principal, order, &text)
    };
    no_store(Json(body).into_response())
}

/// `POST /parole/ia` (P1-T25b) : la même phrase, lue par le modèle. Tout ce qu'il choisit attend « Valider », même ouvrir une page ; ce que
/// les tables reconnaissent (« envoyer », refusé) ne lui est jamais demandé.
pub(crate) async fn read_by_model(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    if can_reply(&principal).is_err() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(text) = phrase(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    if let Ok(order) = interpret(&text) {
        return no_store(Json(told(&state, &principal, Ok(order), &text)).into_response());
    }
    let Some(read) = reader(&state, &principal, &text).await else {
        return no_store(Json(json!({ "kind": "unknown" })).into_response());
    };
    let menu = menu(&text);
    let lines = menu.iter().map(|(_, line)| *line).collect();
    let body = match read(lines, text.clone(), state.clock.now()).await {
        Ok(chosen) => {
            let order = chosen.and_then(|at| menu.into_iter().nth(at)).map(|(order, _)| order);
            let name = match &order {
                Some(Order::Open(page)) => state.i18n.negotiate(&headers).msg(title(*page)),
                _ => String::new(),
            };
            let mut body = told(&state, &principal, order.ok_or(NotUnderstood), &text);
            if let Some(map) = body.as_object_mut() {
                map.insert("guess".into(), Value::Bool(true));
                map.insert("name".into(), Value::String(name));
            }
            body
        }
        Err(Unread::Off) => json!({ "kind": "unknown" }),
        Err(why) => unread(why),
    };
    no_store(Json(body).into_response())
}

fn unread(why: Unread) -> Value {
    let why = match why {
        Unread::Off => return json!({ "kind": "untold" }),
        Unread::Budget => "budget",
        Unread::Busy => "busy",
        Unread::Failed => "failed",
        Unread::Refused => "refused",
    };
    json!({ "kind": "unread", "why": why })
}

/// `POST /parole/ecrire` (P1-T25c) : « dis-lui que c'est réparé » sur la demande `demande`. Le modèle met ces mots en une réponse, dans la langue
/// de la demande, dont il ne lit rien d'autre. Rien n'est gardé ni envoyé : la page le propose dans le champ, la personne relit et envoie.
pub(crate) async fn write_told(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_reply(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let prefix = &state.settings.conversation_prefix;
    let number = once(&form, "demande").and_then(|number| ConversationNumber::parse(&number, prefix).ok());
    let (Some(text), Some(number)) = (phrase(&form), number) else { return StatusCode::BAD_REQUEST.into_response() };
    let Ok(Order::Tell(said)) = interpret(&text) else { return StatusCode::BAD_REQUEST.into_response() };
    let answer = |body: Value| no_store(Json(body).into_response());
    let Some(write) = state.ai_told.clone() else { return answer(unread(Unread::Off)) };
    if !lit(&state, &principal, AiUse::Orders).await {
        return answer(unread(Unread::Off));
    }
    let language = async {
        let id = find(&state.pool, number).await?.ok_or(RepoError::NotFound)?;
        ai_orders::language(&mut *state.pool.acquire().await?, &cap, id).await
    };
    match language.await {
        Ok(Some(lang)) => answer(match write(lang, said, state.clock.now()).await {
            Ok(text) => json!({ "kind": "told", "text": text }),
            Err(why) => unread(why),
        }),
        Ok(None) => answer(json!({ "kind": "absent" })),
        Err(RepoError::NotFound | RepoError::Erased) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            tracing::error!(%error, "« Demander » : langue de la demande illisible");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// Le bouton « Parler » de « Demander » : la voix installée et allumée, pour qui répond aux demandes.
pub(crate) async fn speaks(state: &AppState, principal: &Principal) -> bool {
    state.voice.is_some() && lit(state, principal, AiUse::Voice).await
}

/// `POST /parole/voix` (P1-T25d, ADR 0021) : une voix de quelques secondes, mise par écrit dans la langue de l'écran. Rien n'est gardé ni
/// journalisé. La page remet le texte à « Demander » comme un ordre tapé, et tout ce qu'il propose attend « Valider ».
pub(crate) async fn hear(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    wav: Bytes,
) -> Response {
    if can_reply(&principal).is_err() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let answer = |body: Value| no_store(Json(body).into_response());
    let silent = |why| json!({ "kind": "unheard", "why": why });
    let clip = match Clip::parse(wav.to_vec()) {
        Ok(clip) => clip,
        Err(ClipError::Silent) => return answer(silent("silent")),
        Err(ClipError::Format | ClipError::TooLong) => return StatusCode::BAD_REQUEST.into_response(),
    };
    let Some(listen) = state.voice.clone() else { return answer(silent("off")) };
    if !lit(&state, &principal, AiUse::Voice).await {
        return answer(silent("off"));
    }
    let tr = state.i18n.negotiate(&headers);
    let Ok(lang) = Locale::parse(tr.lang()) else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
    // Sans ces mots, « bot » s'écrit « beau » (mesuré). Nos ordres à la fin : un modèle qui coupe garde la fin. Les noms de l'équipe
    // restent sur nos serveurs, comme la voix.
    let team = async { agents::assignable(&mut *state.pool.acquire().await?).await };
    let team = team.await.unwrap_or_else(|error| {
        tracing::warn!(%error, "voix : noms de l'équipe illisibles");
        Vec::new()
    });
    let names: Vec<String> = team.into_iter().map(|one| one.display_name).collect();
    let hints = format!("{}. {}", names.join(", "), tr.msg("parole-voice-hints"));
    answer(match listen(clip, lang, hints).await.map(|text| heard(&text)) {
        Ok(Ok(text)) => json!({ "kind": "heard", "text": text }),
        Ok(Err(HeardError::Nothing)) => silent("silent"),
        Ok(Err(HeardError::TooLong)) => silent("long"),
        Err(Unread::Busy) => silent("busy"),
        Err(Unread::Off | Unread::Budget | Unread::Failed | Unread::Refused) => silent("failed"),
    })
}
