//! Page `/responses/{id}` (P1-T12c2, BOT §5) : une réponse à côté de la liste, une langue à la fois (P1-T22d), la dernière
//! révision de chacune, et de quoi la modifier pour qui le peut. `?lang=` choisit la langue ; sans lui, la première
//! traduction à revoir, sinon la première traduction, sinon l'original. Une modification part de la révision lue : si
//! quelqu'un a écrit entre-temps, elle est refusée, la saisie reste à l'écran à côté du texte en vigueur. L'original est
//! dans la langue d'origine de la réponse (ADR 0022) ; une traduction note la révision de l'original qu'elle traduit et
//! est signalée « à revoir » quand il a changé depuis. La page montre aussi le responsable et la date de dernière
//! vérification, et offre les gestes de gestion (`response_manage`) à qui peut les faire.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::inbox::utc_date;
use domain::pause::Pauses;
use domain::response::{ResponseScope, ResponseTitle, Translation};
use domain::response_actions::{MacroActions, MacroAssign, MacroStatus};
use domain::response_passage::{self, PassageEdit, PassageRow, PassageState};
use domain::richtext::{Block, Inline, authored_blocks};
use domain::{Locale, ResponseId, limits};
use store::agents::Assignable;
use store::response_images::{self, ResponseImage};
use store::responses::{self, NewOrigin, Response as Stored, ResponseState, ResponsesError, Revise, Revision};
use store::tags::{CatalogueTag, TagState};

use crate::admin_tags::field;
use crate::conversation_page::{LANGUAGES, known_language, tag_label};
use crate::i18n::Tr;
use crate::response_list::{self, Asked, Library, language_name, reopened};
use crate::responses_page::{Rights, internal, permitted, translation};
use crate::triage::spoken_pause;
use crate::{AppState, assets, i18n, render, speaking, with_csrf};

/// Un onglet : une langue et son état en mots (clé de traduction).
struct Tab {
    code: String,
    name: String,
    state: &'static str,
}

/// La langue montrée : son texte en vigueur, et la saisie refusée s'il y en a une.
struct Pane {
    code: String,
    name: String,
    revision: Option<u32>,
    /// L'original de la réponse (langue d'origine) : il ne cite aucune source.
    origin: bool,
    /// Texte commun et texte d'email en vigueur, sous la forme où on les écrit ; titre propre à la langue (vide : aucun).
    body: String,
    email: String,
    title: String,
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
    original: Vec<Block>,
    /// Le texte en vigueur, sous la forme où on l'écrit (son champ), et le même mis en forme pour la lecture.
    translation: String,
    shown: Vec<Block>,
    /// À revoir : le texte de l'original que ce passage traduisait, s'il est connu.
    was: Option<String>,
    /// Nouveau texte refusé, remis dans son champ.
    typed: Option<String>,
}

fn passages(part: &'static str, rows: Vec<PassageRow>) -> impl Iterator<Item = Passage> {
    rows.into_iter().enumerate().map(move |(at, row)| {
        let (kind, state, gestures): (_, _, &[&str]) = match row.state {
            PassageState::UpToDate => ("ok", "", &["write"]),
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
        // Le champ garde le texte tel qu'on l'écrit ; la lecture le montre mis en forme.
        let (original, shown) = (authored_blocks(&original), authored_blocks(&translation));
        Passage {
            part: part.to_owned(),
            at,
            kind: kind.to_owned(),
            state,
            gestures,
            original,
            translation,
            shown,
            was,
            typed: None,
        }
    })
}

/// Passages d'une langue de la page : rien pour l'original ou une langue sans texte.
fn rows_of(response: &Stored, revision: Option<&Revision>) -> Vec<Passage> {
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
    lib: Library,
    /// Agent connecté : ses textes commencés, gardés dans l'onglet, ne reviennent que pour lui.
    writer: String,
    id: String,
    /// Comme dans la liste : le titre dans la langue de l'agent s'il existe, sinon celui de l'original.
    title: String,
    title_lang: Locale,
    public: bool,
    official: bool,
    after_action: bool,
    archived: bool,
    /// Reprise d'un ancien outil, pas encore en service (P4-T3c).
    to_review: bool,
    /// Le bot en ligne la cite : sa macro garde l'ancien texte de cette langue, ou la réponse archivée, jusqu'à la mise en ligne.
    waits: bool,
    /// Mise en service à l'instant : la page le dit.
    in_service: bool,
    can_edit: bool,
    /// Dernière révision de l'original, citée par une traduction.
    origin_revision: Option<u32>,
    /// L'original d'abord, puis les langues dans l'ordre de l'outil.
    tabs: Vec<Tab>,
    b: Pane,
    owner_id: String,
    owner_name: String,
    /// Langue de l'original, pour lire ses passages : code, nom ; son texte commun et son texte d'email.
    origin_code: String,
    origin_name: String,
    original: (Vec<Block>, Vec<Block>),
    /// Langues de la liste de l'outil qui n'ont pas encore d'onglet : (code, nom).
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
    /// Refus d'un geste (clé de traduction) ; `managed` : un réglage de la zone de gestion, qui reste ouverte.
    alert: Option<&'static str>,
    managed: bool,
    /// Texte d'un passage refusé dont la place a pu changer : à recopier, sous le message.
    lost: Option<String>,
    /// Captures d'écran jointes à l'insertion (P1-T21f6).
    images: Vec<ResponseImage>,
    /// Actions de la macro (P1-T12e), pour qui peut modifier la réponse active.
    macro_form: Option<MacroForm>,
}

/// Choix du formulaire des actions : (valeur, libellé, choisi). Les libellés des statuts sont des clés de traduction.
/// Une étiquette archivée ou un agent hors liste déjà enregistrés restent affichés, choisis et marqués indisponibles
/// (dernier champ `false`) : l'enregistrement suivant les refuse au lieu de les effacer sans le dire.
struct MacroForm {
    tags: Vec<(String, String, bool, bool)>,
    assign: Vec<(String, String, bool, bool)>,
    status: Vec<(String, String, bool)>,
}

fn macro_form(
    actions: &MacroActions,
    catalogue: &[CatalogueTag],
    agents: &[Assignable],
    pauses: Pauses,
    tr: &Tr<'_>,
) -> MacroForm {
    let tags = catalogue
        .iter()
        .filter(|t| t.state == TagState::Active || actions.tags().contains(&t.id))
        .map(|t| {
            let chosen = actions.tags().contains(&t.id);
            (t.id.as_uuid().to_string(), tag_label(t, tr.lang()), chosen, t.state == TagState::Active)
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
    let mut choices = pauses.choices();
    // La durée enregistrée reste choisie quand le menu ne la propose plus.
    if let Some(MacroStatus::Snooze(kept)) =
        actions.status().filter(|s| !choices.iter().any(|c| *s == MacroStatus::Snooze(*c)))
    {
        choices.push(kept);
    }
    let choices = choices.into_iter().map(|pause| {
        (
            format!("snooze:{}", pause.duration().as_secs()),
            format!("{} {}", tr.msg("snooze-for"), spoken_pause(tr, pause)),
        )
    });
    let status = std::iter::once(("resolve".to_owned(), tr.msg("action-resolve")))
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

/// Nouveau texte d'un passage refusé : sa place, et les révisions (langue, original) sur lesquelles il a été écrit.
pub(crate) struct Typed {
    part: String,
    at: usize,
    text: String,
    read: (u32, u32),
}

/// Ce qu'une page montre en plus de la réponse : la saisie refusée d'une langue, ou le refus d'un autre geste.
pub(crate) enum Shown {
    /// La langue demandée ; sans texte, sa section vide s'ouvre pour qui peut l'écrire (P1-T21f4b).
    Plain(Option<Locale>),
    /// Comme `Plain`, juste après la mise en service.
    InService(Option<Locale>),
    Refused(Locale, Refused),
    /// Refus sur une langue : clé du message, texte du passage s'il y en a un.
    Alert(Locale, &'static str, Option<Typed>),
    /// Refus d'un geste de gestion ; `true` : un réglage de la zone repliée, qui reste ouverte.
    Managed(&'static str, bool),
}

/// La page, avec ce qui a été refusé s'il y a lieu.
async fn show(
    state: &AppState,
    headers: &HeaderMap,
    rights: &Rights,
    id: ResponseId,
    status: StatusCode,
    shown: Shown,
    late: bool,
) -> Response {
    let managed = matches!(shown, Shown::Managed(_, true));
    let in_service = matches!(shown, Shown::InService(_));
    let (wanted, refused, alert, mut typed) = match shown {
        Shown::Plain(lang) | Shown::InService(lang) => (lang, None, None, None),
        Shown::Refused(lang, refused) => (Some(lang), Some(refused), None, None),
        Shown::Alert(lang, key, typed) => (Some(lang), None, Some(key), typed),
        Shown::Managed(key, _) => (Asked::current(headers).lang, None, Some(key), None),
    };
    let read = async {
        let mut conn = state.pool.acquire().await.map_err(ResponsesError::from)?;
        let response = responses::get(&mut conn, id).await?;
        let used = responses::macro_of(&mut conn, id, &state.settings.allowed_links).await?.0;
        let owner = store::agents::display_name(&mut conn, response.owner).await?.unwrap_or_default();
        // Noms des comptes : choix du responsable (rédacteur) et assignation d'une macro (qui peut la modifier).
        let can_manage = rights.editor().may_edit(response.scope, response.official, response.owner);
        let agents = if can_manage { store::agents::assignable(&mut conn).await? } else { Vec::new() };
        let catalogue = if can_manage {
            store::tags::list(&mut conn).await.map_err(|_| ResponsesError::Corrupt)?
        } else {
            Vec::new()
        };
        let images = response_images::list(&mut conn, id).await?;
        Ok::<_, ResponsesError>((response, used, owner, agents, catalogue, images))
    };
    let (response, used, owner_name, agents, catalogue, images) = match read.await {
        Ok(read) => read,
        Err(ResponsesError::UnknownResponse) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return internal(&error),
    };
    let lib = match response_list::load(state, headers, rights, late, response_list::Beside::Response(id)).await {
        Ok(lib) => lib,
        Err(refused) => return *refused,
    };
    let tr = state.i18n.negotiate(headers);
    let can_manage = rights.editor().may_edit(response.scope, response.official, response.owner);
    let can_edit = response.state != ResponseState::Archived && can_manage;
    let origin = response.source_lang;
    let own = response.revisions.iter().find(|r| r.lang.as_str() == tr.lang());
    let own = own.and_then(|r| r.title.as_ref().map(|title| (r.lang, title)));
    let (title_lang, title) = own.unwrap_or((origin, &response.title));
    let listed = |code: &str| known_language(code).is_some();
    let place = |code: &str| LANGUAGES.iter().position(|(c, _)| *c == code).unwrap_or(LANGUAGES.len());
    let mut revisions: Vec<&Revision> = response.revisions.iter().collect();
    revisions.sort_by_key(|r| (r.lang != origin, place(r.lang.as_str())));
    let translations = || revisions.iter().filter(|r| r.lang != origin);
    let first = translations().find(|r| response.late(r)).or_else(|| translations().next()).map_or(origin, |r| r.lang);
    let written_in = |lang: &Locale| revisions.iter().any(|r| r.lang == *lang);
    let may_open = |lang: &Locale| written_in(lang) || refused.is_some() || (can_edit && listed(lang.as_str()));
    let lang = wanted.filter(may_open).unwrap_or(first);
    let mut tabs: Vec<Tab> = revisions
        .iter()
        .map(|r| Tab {
            code: r.lang.as_str().to_owned(),
            name: language_name(&tr, r.lang.as_str()),
            state: match (r.lang == origin, response.late(r)) {
                (true, _) => "responses-origin",
                (_, true) => "insert-late-mark",
                (_, false) => "responses-tab-up-to-date",
            },
        })
        .collect();
    let code = lang.as_str().to_owned();
    let name = language_name(&tr, &code);
    if !written_in(&lang) {
        tabs.push(Tab { code: code.clone(), name: name.clone(), state: "responses-tab-new" });
    }
    let addable = LANGUAGES.iter().filter(|(code, _)| can_edit && !tabs.iter().any(|t| t.code == *code));
    let addable = addable.map(|(code, _)| ((*code).to_owned(), language_name(&tr, code))).collect();
    let origin_revision = response.original().map(|r| r.revision);
    let (common, long) = response.original().map(|r| written(&r.translation)).unwrap_or_default();
    let original = (authored_blocks(&common), authored_blocks(&long));
    let current = revisions.iter().find(|r| r.lang == lang).copied();
    // Dit sur la langue qui attend, ou sur toutes quand c'est l'archivage.
    let waits = used.state != response.state || used.revisions.iter().find(|r| r.lang == lang) != current;
    let mut passages = rows_of(&response, current);
    let still = current.map(|r| r.revision).zip(origin_revision);
    // Rien n'a bougé depuis la lecture : le texte refusé revient dans son champ. Sans champ (réponse archivée, droit
    // retiré), il reste à recopier.
    if let Some(back) = typed.take_if(|t| can_edit && still == Some(t.read))
        && let Some(row) = passages.iter_mut().find(|p| p.part == back.part && p.at == back.at)
    {
        row.typed = Some(back.text);
    }
    let (body, email) = current.map(|r| written(&r.translation)).unwrap_or_default();
    let b = Pane {
        revision: current.map(|r| r.revision),
        origin: lang == origin,
        body,
        email,
        title: current.and_then(|r| r.title.as_ref()).map(|t| t.as_str().to_owned()).unwrap_or_default(),
        refused,
        may_lead: listed(&code) && lang != origin && current.is_some() && passages.iter().all(|p| p.kind == "ok"),
        passages,
        code,
        name,
    };
    let (year, month, day) = utc_date(response.verified_at.as_unix_micros());
    let speaks = lib.nav.speaks;
    let mut res = with_csrf(state, headers, |tr, csrf_token| {
        let macro_form =
            can_edit.then(|| macro_form(&response.actions, &catalogue, &agents, state.service.get().pauses, &tr));
        render(&EditPage {
            csrf_token,
            lib,
            writer: rights.agent().as_uuid().hyphenated().to_string(),
            id: response.id.as_uuid().hyphenated().to_string(),
            title: title.as_str().to_owned(),
            title_lang,
            public: response.scope == ResponseScope::Public,
            official: response.official,
            after_action: response.after_action,
            archived: response.state == ResponseState::Archived,
            to_review: response.state == ResponseState::ToReview,
            waits,
            in_service: in_service && response.state == ResponseState::Active,
            can_edit,
            origin_revision,
            tabs,
            b,
            owner_listed: agents.iter().any(|a| a.id == response.owner.as_uuid().hyphenated().to_string()),
            owner_id: response.owner.as_uuid().hyphenated().to_string(),
            owner_name,
            origin_name: language_name(&tr, origin.as_str()),
            origin_code: origin.as_str().to_owned(),
            original,
            addable,
            verified: format!("{year:04}-{month:02}-{day:02}"),
            can_manage,
            kb_manage: rights.kb.is_some() && response.state != ResponseState::Archived,
            agents,
            alert,
            images,
            macro_form,
            managed,
            lost: typed.map(|t| t.text),
            tr,
        })
    });
    if res.status().is_success() {
        *res.status_mut() = status;
    }
    speaking(speaks, res)
}

/// `?lang=<code>` : la langue à montrer, ou la section vide d'une langue de la liste de l'outil, pour l'écrire
/// (P1-T21f4b) ; un code hors liste est ignoré. `?view=late` : l'onglet de la liste à côté.
pub(crate) async fn page(
    State(state): State<AppState>,
    rights: Rights,
    headers: HeaderMap,
    Path(id): Path<String>,
    uri: Uri,
) -> Response {
    let Ok(id) = ResponseId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let asked = Asked::of(uri.query().unwrap_or_default());
    let shown = if asked.in_service { Shown::InService(asked.lang) } else { Shown::Plain(asked.lang) };
    show(&state, &headers, &rights, id, StatusCode::OK, shown, asked.late).await
}

/// La page après un refus : l'onglet de la liste reste celui de la page d'où part le geste.
pub(crate) async fn refuse(
    state: &AppState,
    headers: &HeaderMap,
    rights: &Rights,
    id: ResponseId,
    status: StatusCode,
    shown: Shown,
) -> Response {
    show(state, headers, rights, id, status, shown, Asked::current(headers).late).await
}

/// Numéro de révision d'un champ caché : vide = aucun.
fn number(form: &[u8], name: &str) -> Result<Option<u32>, ()> {
    let value = field(form, name);
    if value.is_empty() { Ok(None) } else { value.parse().map(Some).map_err(|_| ()) }
}

pub(crate) async fn revise(
    State(state): State<AppState>,
    rights: Rights,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: Bytes,
) -> Response {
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
        self::refuse(&state, &headers, &rights, id, status, Shown::Refused(lang, refused))
    };
    let links = match permitted(&state).await {
        Ok(links) => links,
        Err(error) => return internal(&error),
    };
    let translation = match translation(&links, &body, &email) {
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
    let done = async {
        let mut conn = state.pool.acquire().await.map_err(ResponsesError::from)?;
        // Lu avant le verrou : si la langue ou l'original changent entre-temps, `expected` et `source` font refuser.
        let passage_sources = responses::get(&mut conn, id).await?.carried_sources(lang, &translation);
        let change = Revise { lang, expected, translation, source_revision: source, passage_sources, title };
        responses::revise(&mut conn, rights.editor(), id, &change, state.clock.now()).await
    };
    let conflict = |key| refuse(StatusCode::CONFLICT, ("responses-field-body", key));
    match done.await {
        Ok(_) => reopened(&headers, id, Some(lang)),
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
    rights: Rights,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: Bytes,
) -> Response {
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
    let alert = |status, key| {
        let typed = match &edit {
            PassageEdit::Write(text) => {
                Some(Typed { part: part.clone(), at, text: text.clone(), read: (expected, source) })
            }
            _ => None,
        };
        refuse(&state, &headers, &rights, id, status, Shown::Alert(lang, key, typed))
    };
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
    let links = match permitted(&state).await {
        Ok(links) => links,
        Err(error) => return internal(&error),
    };
    let translation = match translation(&links, &body, &text_email) {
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
    let done = async {
        let mut conn = state.pool.acquire().await.map_err(ResponsesError::from)?;
        responses::revise(&mut conn, rights.editor(), id, &change, state.clock.now()).await
    };
    match done.await {
        // Sans ancre : une adresse qui ne diffère que par l'ancre ne recharge pas la page.
        Ok(_) => reopened(&headers, id, Some(lang)),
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
    rights: Rights,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: Bytes,
) -> Response {
    let Ok(id) = ResponseId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let code = field(&form, "lang");
    let known = LANGUAGES.iter().any(|(c, _)| *c == code);
    let (true, Ok(lang), Ok(Some(expected)), Ok(Some(source))) =
        (known, Locale::parse(&code), number(&form, "expected"), number(&form, "source"))
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let alert = |status, key| refuse(&state, &headers, &rights, id, status, Shown::Alert(lang, key, None));
    // Titre de la réponse dans sa nouvelle langue d'origine (P1-T21f5) : jamais un titre écrit dans une autre langue.
    let Ok(title) = ResponseTitle::parse(&field(&form, "title")) else {
        return alert(StatusCode::UNPROCESSABLE_ENTITY, "responses-error-origin-title").await;
    };
    let done = async {
        let mut conn = state.pool.acquire().await.map_err(ResponsesError::from)?;
        responses::set_origin(
            &mut conn,
            rights.editor(),
            id,
            &NewOrigin { lang, expected_origin: source, expected, title },
            state.clock.now(),
        )
        .await
    };
    match done.await {
        Ok(()) => reopened(&headers, id, Some(lang)),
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
