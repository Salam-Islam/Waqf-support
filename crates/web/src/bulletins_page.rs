//! Page `/kb/bulletins` (P4-T4a, SPEC F-BULLETIN-1) : préparer un bulletin d'incident (D13), le publier, dire où il en
//! est et le clore (D14). `/kb/bulletins/{id}` le corrige (P4-T4e), avec D14 en plus s'il est en ligne. 404 sans D13, comme le reste du centre d'aide.

use askama::Template;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::can_bulk_reply;
use domain::bulletin::{
    BulletinError, BulletinState, BulletinText, ExpectedHours, Phase, Severity, symptoms as parse_symptoms,
};
use domain::catalogue::CatalogueKind;
use domain::inbox::neutralize_bidi;
use domain::locale::Locale;
use domain::{BulletinId, CatalogueItemId, Timestamp, Version, limits};
use sqlx::PgConnection;
use store::articles::ArticlesError;
use store::bulletins::{self, Bulletin, BulletinsError, NewBulletin, Step};
use store::catalogue::{self, CatalogueItem, CatalogueStoreError};

use crate::admin_bot_rules::{Moment, moment};
use crate::admin_tags::field_among;
use crate::bot_changes::separators;
use crate::conversation_page::{LANGUAGES, label_in};
use crate::help_article::{Refusal, direction, expected_in, invalid, with_status};
use crate::help_center::{Editor, internal};
use crate::inbox::Nav;
use crate::response_list::language_name;
use crate::{AppState, assets, i18n, render, with_nav};

/// Durées proposées, en heures ; 0 : sans fin prévue.
const DURATIONS: [(u32, &str); 6] = [
    (0, "kb-bulletin-open-end"),
    (2, "kb-bulletin-2h"),
    (6, "kb-bulletin-6h"),
    (24, "kb-bulletin-1d"),
    (72, "kb-bulletin-3d"),
    (168, "kb-bulletin-7d"),
];

/// La saisie d'une création ou d'une correction, réaffichée après un refus.
#[derive(Default)]
struct Typed {
    severity: String,
    hours: String,
    symptoms: String,
    /// Langue, titre, message, contournement.
    texts: Vec<(&'static str, [String; 3])>,
    /// Cases cochées, telles qu'envoyées.
    products: Vec<String>,
}

#[derive(Default)]
struct Said {
    done: Option<&'static str>,
    error: Option<Refusal>,
    typed: Typed,
}

struct Field {
    lang: &'static str,
    dir: &'static str,
    language: String,
    title: String,
    message: String,
    workaround: String,
}

/// Les produits concernés, dans la langue de l'écran (`bulletin_products.html`) ; vide : rien n'est dit.
pub(crate) struct Products {
    pub(crate) names: Vec<String>,
    pub(crate) comma: &'static str,
}

/// Une case du formulaire.
struct ProductChoice {
    id: String,
    name: String,
    chosen: bool,
    retired: bool,
}

/// Les champs d'un bulletin (`bulletin_fields.html`), à la création comme à la correction.
struct Form {
    /// La langue de l'écran, et celles qui portent déjà un texte.
    fields: Vec<Field>,
    /// Les autres, repliées.
    others: Vec<Field>,
    severities: [(u8, bool); 4],
    durations: Vec<(u32, &'static str, bool)>,
    symptoms: String,
    /// En ligne : la durée annoncée ne se corrige pas ; elle repart telle quelle.
    fixed_hours: Option<String>,
    /// Les produits en service, et ceux déjà cochés même retirés.
    products: Vec<ProductChoice>,
}

impl Form {
    fn chosen(&self, tr: &i18n::Tr<'_>) -> Products {
        let names = self.products.iter().filter(|p| p.chosen).map(|p| p.name.clone()).collect();
        Products { names, comma: separators(tr).0 }
    }
}

/// Un texte du bulletin : qui publie voit tout ce qui partira.
pub(crate) struct Shown {
    pub(crate) lang: String,
    pub(crate) dir: &'static str,
    pub(crate) title: String,
    pub(crate) message: String,
    pub(crate) workaround: String,
}

struct Row {
    id: String,
    name: Shown,
    others: Vec<Shown>,
    /// Durée prévue d'un brouillon, avancement d'un bulletin en ligne.
    lasts: Option<&'static str>,
    phase: &'static str,
    severity: u8,
    symptoms: String,
    products: Products,
    revision: u64,
    /// Clé de l'état.
    state: &'static str,
    draft: bool,
    live: bool,
    closed: bool,
    /// En ligne et non échu : son avancement peut changer.
    running: bool,
    /// Cette personne peut le corriger.
    correctable: bool,
}

#[derive(Template)]
#[template(path = "bulletins.html")]
struct BulletinsPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    may_publish: bool,
    /// Répondre aux demandes liées à un bulletin clos (D24).
    may_reply: bool,
    rows: Vec<Row>,
    form: Form,
    said: Said,
}

#[derive(Template)]
#[template(path = "bulletin_correct.html")]
struct CorrectPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    id: String,
    expected: u64,
    form: Form,
    error: Option<Refusal>,
    saved: bool,
    live: bool,
    /// Pourquoi rien ne se corrige ici, en clé de traduction : la saisie se lit et se copie, sans bouton.
    blocked: Option<&'static str>,
    /// Après un conflit : ce qui est enregistré, face à la saisie.
    current: Option<Row>,
}

fn state_key(state: BulletinState, now: Timestamp) -> &'static str {
    match state {
        BulletinState::Draft => "kb-state-draft",
        BulletinState::Resolved => "kb-bulletin-resolved",
        BulletinState::Live { .. } if !state.served(now) => "kb-bulletin-expired",
        BulletinState::Live { phase: Phase::Investigating, .. } => "kb-bulletin-investigating",
        BulletinState::Live { phase: Phase::Identified, .. } => "kb-bulletin-identified",
        BulletinState::Live { phase: Phase::Monitoring, .. } => "kb-bulletin-monitoring",
    }
}

fn shown((lang, text): &(Locale, BulletinText)) -> Shown {
    Shown {
        lang: lang.as_str().to_owned(),
        dir: direction(lang.as_str()),
        title: text.title.as_str().to_owned(),
        message: text.message.as_str().to_owned(),
        workaround: text.workaround.as_ref().map(|w| w.as_str().to_owned()).unwrap_or_default(),
    }
}

/// Le texte dans la langue de l'écran, sinon le français, sinon le premier.
fn own<'b>(tr: &i18n::Tr<'_>, bulletin: &'b Bulletin) -> Option<&'b (Locale, BulletinText)> {
    let find = |code: &str| bulletin.texts.iter().find(|(lang, _)| lang.as_str() == code);
    find(tr.lang()).or_else(|| find("fr")).or_else(|| bulletin.texts.first())
}

/// Un incident en cours, en tête de la liste des demandes (F-BULLETIN-2).
pub(crate) struct Incident {
    pub(crate) text: Shown,
    /// Clé de l'avancement.
    pub(crate) phase: &'static str,
    pub(crate) ends: Option<Moment>,
    pub(crate) products: Products,
}

fn products(tr: &i18n::Tr<'_>, bulletin: &Bulletin) -> Products {
    let names = bulletin.products.iter().map(|p| neutralize_bidi(label_in(&p.labels, tr.lang()))).collect();
    Products { names, comma: separators(tr).0 }
}

/// Les produits du catalogue, retirés compris. Illisible, la page de correction s'arrête : sans ses cases, elle les effacerait.
async fn catalogue_products(conn: &mut PgConnection) -> Result<Vec<CatalogueItem>, BulletinsError> {
    let mut items = catalogue::list(conn).await.map_err(|error| match error {
        CatalogueStoreError::Database(error) => BulletinsError::from(error),
        _ => ArticlesError::Corrupt.into(),
    })?;
    items.retain(|item| item.kind == CatalogueKind::Product);
    Ok(items)
}

/// Illisibles, les incidents manquent à l'écran : les demandes restent accessibles.
pub(crate) async fn current(conn: &mut PgConnection, now: Timestamp) -> Vec<Bulletin> {
    let mut served = bulletins::served(conn, now).await.unwrap_or_else(|error| {
        tracing::error!(%error, "bulletins illisibles");
        Vec::new()
    });
    name_products(conn, &mut served).await;
    served
}

/// Illisibles, les produits manquent à l'écran : le bulletin se lit, se publie et se clôt quand même.
async fn name_products(conn: &mut PgConnection, bulletins: &mut [Bulletin]) {
    if let Err(error) = bulletins::name_products(conn, bulletins).await {
        tracing::error!(%error, "produits des bulletins illisibles");
    }
}

pub(crate) fn incidents(tr: &i18n::Tr<'_>, served: &[Bulletin], now: Timestamp) -> Vec<Incident> {
    let incident = |b: &Bulletin| {
        let ends = match b.state {
            BulletinState::Live { ends_at, .. } => ends_at.map(moment),
            BulletinState::Draft | BulletinState::Resolved => None,
        };
        Some(Incident { text: shown(own(tr, b)?), phase: state_key(b.state, now), ends, products: products(tr, b) })
    };
    served.iter().filter_map(incident).collect()
}

pub(crate) fn title(tr: &i18n::Tr<'_>, bulletin: &Bulletin) -> String {
    own(tr, bulletin).map(|(_, text)| text.title.as_str().to_owned()).unwrap_or_default()
}

/// Les bulletins à proposer pour y lier une demande : publiés, en ligne ou clos ; titre et état.
pub(crate) fn choices(tr: &i18n::Tr<'_>, listed: &[Bulletin], now: Timestamp) -> Vec<(String, String)> {
    let published = listed.iter().filter(|b| b.state != BulletinState::Draft);
    let label = |b: &Bulletin| format!("{} ({})", title(tr, b), tr.msg(state_key(b.state, now)));
    published.map(|b| (b.id.as_uuid().to_string(), label(b))).collect()
}

/// Pourquoi cette personne ne peut pas corriger ce bulletin ; `None` : elle le peut.
fn blocked(editor: &Editor, bulletin: BulletinState, now: Timestamp) -> Option<&'static str> {
    match bulletin {
        _ if !bulletin.correctable(now) => Some("kb-bulletin-correct-closed"),
        BulletinState::Live { .. } if editor.publish.is_none() => Some("kb-bulletin-correct-denied"),
        _ => None,
    }
}

fn row(tr: &i18n::Tr<'_>, editor: &Editor, bulletin: &Bulletin, now: Timestamp) -> Option<Row> {
    let name = own(tr, bulletin)?;
    let hours = bulletin.lasts.map_or(0, ExpectedHours::get);
    Some(Row {
        id: bulletin.id.as_uuid().to_string(),
        name: shown(name),
        others: bulletin.texts.iter().filter(|(lang, _)| *lang != name.0).map(shown).collect(),
        lasts: DURATIONS.iter().find(|(h, _)| *h == hours && bulletin.state == BulletinState::Draft).map(|d| d.1),
        phase: match bulletin.state {
            BulletinState::Live { phase, .. } => phase.as_str(),
            _ => "investigating",
        },
        severity: bulletin.severity.get(),
        symptoms: bulletin.symptoms.join(", "),
        products: products(tr, bulletin),
        revision: bulletin.revision.get(),
        state: state_key(bulletin.state, now),
        draft: bulletin.state == BulletinState::Draft,
        live: matches!(bulletin.state, BulletinState::Live { .. }),
        closed: bulletin.state == BulletinState::Resolved,
        running: bulletin.state.served(now),
        correctable: blocked(editor, bulletin.state, now).is_none(),
    })
}

fn form(tr: &i18n::Tr<'_>, typed: &Typed, live: bool, items: &[CatalogueItem]) -> Form {
    let field = |(code, _): (&'static str, &'static str)| {
        let kept = typed.texts.iter().find(|(lang, _)| *lang == code).map(|(_, t)| t.clone());
        let [title, message, workaround] = kept.unwrap_or_default();
        Field { lang: code, dir: direction(code), language: language_name(tr, code), title, message, workaround }
    };
    // Un texte saisi ou enregistré n'est jamais replié : ni lui, ni l'erreur qu'il cause ne se cachent (P1-T27).
    let (fields, others) = LANGUAGES.into_iter().map(field).partition(|f: &Field| {
        f.lang == tr.lang() || [&f.title, &f.message, &f.workaround].iter().any(|text| !text.is_empty())
    });
    let severity = typed.severity.parse().unwrap_or(2);
    let hours = typed.hours.parse().unwrap_or(24);
    let product = |item: &CatalogueItem| {
        let id = item.id.as_uuid().to_string();
        let chosen = typed.products.contains(&id);
        let name = neutralize_bidi(label_in(&item.labels, tr.lang()));
        (chosen || !item.retired).then_some(ProductChoice { id, name, chosen, retired: item.retired })
    };
    Form {
        fields,
        others,
        severities: [1, 2, 3, 4].map(|level| (level, level == severity)),
        durations: DURATIONS.map(|(h, key)| (h, key, h == hours)).to_vec(),
        symptoms: typed.symptoms.clone(),
        fixed_hours: live.then(|| hours.to_string()),
        products: items.iter().filter_map(product).collect(),
    }
}

/// Le bulletin tel qu'enregistré, dans les champs.
fn stored(bulletin: &Bulletin) -> Typed {
    let text = |code: &str| {
        let text = bulletin.texts.iter().find(|(lang, _)| lang.as_str() == code).map(shown)?;
        Some([text.title, text.message, text.workaround])
    };
    Typed {
        severity: bulletin.severity.get().to_string(),
        hours: bulletin.lasts.map_or(0, ExpectedHours::get).to_string(),
        symptoms: bulletin.symptoms.join(", "),
        texts: LANGUAGES.into_iter().filter_map(|(code, _)| Some((code, text(code)?))).collect(),
        products: bulletin.products.iter().map(|p| p.id.as_uuid().to_string()).collect(),
    }
}

async fn show(state: &AppState, headers: &HeaderMap, editor: &Editor, said: Said) -> Response {
    let read = async {
        let mut conn = state.pool.acquire().await.map_err(BulletinsError::from)?;
        let mut listed = bulletins::list(&mut conn, state.clock.now()).await?;
        name_products(&mut conn, &mut listed).await;
        // Sans catalogue, un nouveau bulletin se prépare encore, sans produit.
        let items = catalogue_products(&mut conn).await.unwrap_or_else(|error| {
            tracing::error!(%error, "bulletins : catalogue illisible");
            Vec::new()
        });
        Ok::<_, BulletinsError>((listed, items))
    };
    let (listed, items) = match read.await {
        Ok(read) => read,
        Err(error) => return internal(&error),
    };
    let now = state.clock.now();
    let refused = said.error;
    let page = with_nav(state, headers, &editor.principal, "/kb", |tr, csrf_token, nav| {
        let rows = listed.iter().filter_map(|b| row(&tr, editor, b, now)).collect();
        let form = form(&tr, &said.typed, false, &items);
        let may_publish = editor.publish.is_some();
        let may_reply = can_bulk_reply(&editor.principal).is_ok();
        render(&BulletinsPage { tr, nav, csrf_token, may_publish, may_reply, rows, form, said })
    });
    with_status(page.await, refused)
}

fn refusal(error: &BulletinsError) -> Option<Refusal> {
    Some(match error {
        BulletinsError::Refused(BulletinError::Title) => invalid("", "kb-error-title"),
        BulletinsError::Refused(BulletinError::Text) => invalid("", "kb-bulletin-error-text"),
        BulletinsError::Refused(BulletinError::Symptoms) => invalid("", "kb-bulletin-error-symptoms"),
        BulletinsError::Refused(BulletinError::Products) => invalid("", "kb-bulletin-error-products"),
        BulletinsError::Refused(BulletinError::Severity | BulletinError::Duration) => {
            invalid("", "kb-bulletin-error-text")
        }
        BulletinsError::Refused(BulletinError::State) | BulletinsError::Articles(ArticlesError::Conflict) => {
            (StatusCode::CONFLICT, "", "kb-bulletin-error-conflict")
        }
        BulletinsError::Articles(ArticlesError::Busy) => (StatusCode::CONFLICT, "", "kb-error-busy"),
        BulletinsError::Articles(ArticlesError::TooMany) => (StatusCode::CONFLICT, "", "kb-error-full"),
        BulletinsError::Articles(ArticlesError::Denied) => (StatusCode::FORBIDDEN, "", "kb-error-denied-publish"),
        _ => return None,
    })
}

pub(crate) async fn page(State(state): State<AppState>, editor: Editor, headers: HeaderMap) -> Response {
    show(&state, &headers, &editor, Said::default()).await
}

fn value(form: &[u8], name: &str) -> String {
    field_among(form, name, limits::BULLETIN_FORM_MAX_FIELDS)
}

fn typed(form: &[u8]) -> Typed {
    let text = |code: &str| ["title", "message", "workaround"].map(|name| value(form, &format!("{name}-{code}")));
    Typed {
        severity: value(form, "severity"),
        hours: value(form, "hours"),
        symptoms: value(form, "symptoms"),
        texts: LANGUAGES.into_iter().map(|(code, _)| (code, text(code))).collect(),
        products: url::form_urlencoded::parse(form)
            .take(limits::BULLETIN_FORM_MAX_FIELDS)
            .filter(|(name, _)| name == "product")
            .map(|(_, id)| id.into_owned())
            .collect(),
    }
}

/// Une langue entièrement vide est laissée de côté ; il en faut au moins une.
fn parsed(typed: &Typed) -> Result<NewBulletin, BulletinError> {
    let mut texts = Vec::new();
    for (code, [title, message, workaround]) in &typed.texts {
        if [title, message, workaround].iter().all(|v| v.trim().is_empty()) {
            continue;
        }
        let locale = Locale::parse(code).map_err(|_| BulletinError::Text)?;
        texts.push((locale, BulletinText::parse(title, message, workaround)?));
    }
    if texts.is_empty() {
        return Err(BulletinError::Text);
    }
    let number = |v: &str| v.parse::<i64>().ok();
    let lasts = match number(&typed.hours).ok_or(BulletinError::Duration)? {
        0 => None,
        hours => Some(ExpectedHours::new(hours)?),
    };
    let products = typed.products.iter().map(|id| CatalogueItemId::parse(id)).collect::<Result<_, _>>();
    Ok(NewBulletin {
        severity: Severity::new(number(&typed.severity).ok_or(BulletinError::Severity)?)?,
        symptoms: parse_symptoms(&typed.symptoms)?,
        lasts,
        texts,
        products: products.map_err(|_| BulletinError::Products)?,
    })
}

pub(crate) async fn create(State(state): State<AppState>, editor: Editor, headers: HeaderMap, form: Bytes) -> Response {
    let typed = typed(&form);
    let write = async {
        let new = parsed(&typed)?;
        let mut conn = state.pool.acquire().await?;
        bulletins::create(&mut conn, &editor.edit, &new, state.clock.now()).await
    };
    let said = match write.await {
        Ok(_) => Said { done: Some("kb-bulletin-created"), ..Said::default() },
        Err(error) => match refusal(&error) {
            // Un brouillon n'exige que D13 : c'est lui qui vient d'être retiré.
            Some((StatusCode::FORBIDDEN, field, _)) => {
                let why = (StatusCode::FORBIDDEN, field, "kb-error-denied-write");
                Said { error: Some(why), typed, ..Said::default() }
            }
            Some(why) => Said { error: Some(why), typed, ..Said::default() },
            None => return internal(&error),
        },
    };
    show(&state, &headers, &editor, said).await
}

/// Une correction refusée : la révision qu'elle portait, le refus, la saisie.
type Unsaved = (Version, Refusal, Typed);

/// Un refus, dit d'après l'état du bulletin maintenant ; et la révision d'où partira le prochain envoi.
fn retold((read, why): (Version, Refusal), bulletin: &Bulletin, blocked: bool) -> (Version, Refusal) {
    let (status, _, key) = why;
    match status {
        // Plus rien ne se corrige : la page dit pourquoi, et la saisie se copie encore.
        _ if blocked => (read, (status, "", "kb-bulletin-error-blocked")),
        // Conflit : ce qui est enregistré est montré, un second envoi le remplace en connaissance de cause.
        _ if key == "kb-bulletin-error-conflict" => (bulletin.revision, (status, "", "kb-bulletin-error-edited")),
        // Un brouillon n'exige que D13 : c'est lui qui vient d'être retiré.
        StatusCode::FORBIDDEN if bulletin.state == BulletinState::Draft => {
            (read, (status, "", "kb-error-denied-write"))
        }
        _ => (read, why),
    }
}

/// La page de correction : le bulletin tel qu'enregistré, ou une saisie refusée.
async fn show_one(
    state: &AppState,
    headers: &HeaderMap,
    editor: &Editor,
    id: BulletinId,
    unsaved: Option<Unsaved>,
    saved: bool,
) -> Response {
    let read = async {
        let mut conn = state.pool.acquire().await.map_err(BulletinsError::from)?;
        let bulletin = bulletins::get(&mut conn, id).await?;
        Ok::<_, BulletinsError>((bulletin, catalogue_products(&mut conn).await?))
    };
    let (bulletin, items) = match read.await {
        Ok((Some(bulletin), items)) => (bulletin, items),
        Ok((None, _)) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return internal(&error),
    };
    let now = state.clock.now();
    let blocked = blocked(editor, bulletin.state, now);
    let (expected, error, typed) = match unsaved {
        Some((read, why, typed)) => {
            let (expected, why) = retold((read, why), &bulletin, blocked.is_some());
            (expected, Some(why), typed)
        }
        None => (bulletin.revision, None, stored(&bulletin)),
    };
    let page = with_nav(state, headers, &editor.principal, "/kb", |tr, csrf_token, nav| {
        let conflict = error.is_some_and(|(.., key)| key == "kb-bulletin-error-edited");
        let live = matches!(bulletin.state, BulletinState::Live { .. });
        render(&CorrectPage {
            nav,
            csrf_token,
            id: id.as_uuid().to_string(),
            expected: expected.get(),
            form: form(&tr, &typed, live, &items),
            error,
            saved,
            live,
            blocked,
            current: conflict.then(|| row(&tr, editor, &bulletin, now)).flatten(),
            tr,
        })
    });
    with_status(page.await, error)
}

pub(crate) async fn one(
    State(state): State<AppState>,
    editor: Editor,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let Ok(id) = BulletinId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    show_one(&state, &headers, &editor, id, None, false).await
}

pub(crate) async fn correct(
    State(state): State<AppState>,
    editor: Editor,
    headers: HeaderMap,
    Path(id): Path<String>,
    form: Bytes,
) -> Response {
    let Ok(id) = BulletinId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(expected) = expected_in(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let typed = typed(&form);
    let write = async {
        let new = parsed(&typed)?;
        let mut conn = state.pool.acquire().await?;
        let who = (&editor.edit, editor.publish.as_ref());
        bulletins::correct(&mut conn, who, (id, expected), &new, state.clock.now()).await
    };
    let unsaved = match write.await {
        Ok(()) => None,
        Err(error) => match refusal(&error) {
            Some(why) => Some((expected, why, typed)),
            None => return internal(&error),
        },
    };
    let saved = unsaved.is_none();
    show_one(&state, &headers, &editor, id, unsaved, saved).await
}

/// `publish`, `advance` (avec l'avancement choisi) ou `resolve`.
pub(crate) async fn step(
    State(state): State<AppState>,
    editor: Editor,
    headers: HeaderMap,
    Path((id, step)): Path<(String, String)>,
    form: Bytes,
) -> Response {
    let Some(publish) = &editor.publish else { return StatusCode::FORBIDDEN.into_response() };
    let Ok(id) = BulletinId::parse(&id) else { return StatusCode::NOT_FOUND.into_response() };
    let Some(expected) = expected_in(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let phase = Phase::parse(&value(&form, "phase"));
    let (step, done) = match (step.as_str(), phase) {
        ("publish", Ok(phase)) => (Step::Publish(phase), "kb-bulletin-published"),
        ("advance", Ok(phase)) => (Step::Advance(phase), "kb-bulletin-advanced"),
        ("resolve", _) => (Step::Resolve, "kb-bulletin-closed"),
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    let write = async {
        let mut conn = state.pool.acquire().await?;
        bulletins::step(&mut conn, publish, (id, expected), step, state.clock.now()).await
    };
    let said = match write.await {
        Ok(()) => Said { done: Some(done), ..Said::default() },
        Err(error) => match refusal(&error) {
            Some(why) => Said { error: Some(why), ..Said::default() },
            None => return internal(&error),
        },
    };
    show(&state, &headers, &editor, said).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ac_p4_t4_each_state_has_its_words() -> Result<(), Box<dyn std::error::Error>> {
        let now = Timestamp::from_unix_micros(1_798_000_000_000_000)?;
        let live = |phase| BulletinState::Live { phase, ends_at: None };
        for (state, key) in [
            (BulletinState::Draft, "kb-state-draft"),
            (BulletinState::Resolved, "kb-bulletin-resolved"),
            (BulletinState::Live { phase: Phase::Monitoring, ends_at: Some(now) }, "kb-bulletin-expired"),
            (live(Phase::Investigating), "kb-bulletin-investigating"),
            (live(Phase::Identified), "kb-bulletin-identified"),
            (live(Phase::Monitoring), "kb-bulletin-monitoring"),
        ] {
            assert_eq!(state_key(state, now), key);
        }
        Ok(())
    }

    #[test]
    fn ac_p4_t4_refused_correction_is_said() -> Result<(), Box<dyn std::error::Error>> {
        let draft = Bulletin {
            id: BulletinId::parse("0190a8f0-0000-7000-8000-000000000001")?,
            state: BulletinState::Draft,
            severity: Severity::new(1)?,
            symptoms: Vec::new(),
            lasts: None,
            revision: Version::new(7)?,
            texts: Vec::new(),
            products: Vec::new(),
        };
        let phase = Phase::Identified;
        let live = Bulletin { state: BulletinState::Live { phase, ends_at: None }, ..draft.clone() };
        let conflict = (StatusCode::CONFLICT, "", "kb-bulletin-error-conflict");
        let busy = (StatusCode::CONFLICT, "", "kb-error-busy");
        let denied = (StatusCode::FORBIDDEN, "", "kb-error-denied-publish");
        for (why, bulletin, blocked, revision, key) in [
            (conflict, &draft, false, 7, "kb-bulletin-error-edited"),
            (conflict, &live, true, 2, "kb-bulletin-error-blocked"),
            (busy, &draft, false, 2, "kb-error-busy"),
            (denied, &draft, false, 2, "kb-error-denied-write"),
            (denied, &live, false, 2, "kb-error-denied-publish"),
        ] {
            let (expected, (status, _, said)) = retold((Version::new(2)?, why), bulletin, blocked);
            assert_eq!((expected.get(), status, said), (revision, why.0, key));
        }
        Ok(())
    }

    #[test]
    fn ac_p4_t4_each_refusal_is_said() {
        for (error, said) in [
            (BulletinsError::Refused(BulletinError::Title), (422, "kb-error-title")),
            (BulletinsError::Refused(BulletinError::Symptoms), (422, "kb-bulletin-error-symptoms")),
            (BulletinsError::Articles(ArticlesError::TooMany), (409, "kb-error-full")),
            (BulletinsError::Refused(BulletinError::Products), (422, "kb-bulletin-error-products")),
            (BulletinsError::Refused(BulletinError::Severity), (422, "kb-bulletin-error-text")),
            (BulletinsError::Refused(BulletinError::Duration), (422, "kb-bulletin-error-text")),
            (BulletinsError::Articles(ArticlesError::Busy), (409, "kb-error-busy")),
            (BulletinsError::Articles(ArticlesError::Denied), (403, "kb-error-denied-publish")),
        ] {
            assert_eq!(refusal(&error).map(|(status, _, key)| (status.as_u16(), key)), Some(said), "{error}");
        }
    }
}
