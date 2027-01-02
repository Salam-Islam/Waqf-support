//! Historique d'un article (P4-T1g2, SPEC F-KB-2) : `GET /kb/{id}/history` liste les versions publiées,
//! `GET /kb/{id}/history/{numéro}` montre ce qui a changé, par rapport à la précédente, à une autre version (`?with=2`) ou à
//! la copie de travail (`?with=draft`). Lecture seule, réservée comme l'éditeur (D13).

use std::cmp::Ordering;
use std::sync::Arc;

use askama::Template;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::article::{ArticleText, ArticleVersion};
use domain::article_info::{ArticleInfo, Codes, Validity};
use domain::text_diff::{DiffLine, DiffPart, diff, hunks};
use domain::{ArticleId, Timestamp, limits};
use store::articles::{self, Article, ArticlesError, History, Link, Published};
use tokio::sync::Semaphore;

use crate::admin_team::day;
use crate::help_center::{Editor, internal};
use crate::inbox::Nav;
use crate::{AppState, assets, i18n, render, with_nav};

/// L'article dont on lit l'historique, et le sens d'écriture de sa langue.
struct About {
    id: String,
    lang: String,
    dir: &'static str,
    title: String,
}

fn about(id: ArticleId, article: &Article) -> About {
    About {
        id: id.as_uuid().hyphenated().to_string(),
        lang: article.locale.as_str().to_owned(),
        dir: if article.locale.is_rtl() { "rtl" } else { "ltr" },
        title: article.text.title.as_str().to_owned(),
    }
}

/// Une version publiée dans la liste ; `date` : `AAAA-MM-JJ`.
struct Line {
    number: i32,
    date: String,
    author: String,
    reviewer: Option<String>,
    title: String,
    live: bool,
    source: Option<i32>,
}

#[derive(Template)]
#[template(path = "help_history.html")]
struct ListPage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    a: About,
    lines: Vec<Line>,
    unreadable: usize,
    /// Faux sur la première page seulement.
    older: bool,
    next: Option<i32>,
}

/// Ce à quoi la version demandée est comparée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum With {
    Previous,
    Draft,
    Version(ArticleVersion),
}

/// Une ligne de la différence.
enum Row {
    Same(String),
    Added(String),
    Removed(String),
    Hidden(usize),
}

/// Une métadonnée changée : son libellé, avant, après.
struct Change {
    label: &'static str,
    before: String,
    after: String,
}

/// La différence des textes : les lignes montrées, et le nombre de celles qui ne tiennent pas sur la page.
struct Lines {
    rows: Vec<Row>,
    cut: usize,
}

struct Compared {
    /// (avant, après), s'il a changé ; `avant` absent : la première version.
    title: Option<(Option<String>, String)>,
    changes: Vec<Change>,
    lines: Lines,
}

/// Ce que la page montre à la place, ou en guise, de la différence.
enum Shown {
    Compared(Compared),
    /// Une des deux versions ne se lit pas.
    Broken,
    /// Toutes les places de calcul sont prises.
    Busy,
}

#[derive(Template)]
#[template(path = "help_compare.html")]
struct ComparePage<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    a: About,
    number: i32,
    /// La phrase qui dit ce qui est comparé.
    heading: String,
    /// (valeur, libellé, choisi) du choix « comparer avec ».
    choices: Vec<(String, String, bool)>,
    shown: Shown,
}

/// La page rendue ; 429 quand la comparaison est à redemander.
fn answer(page: &ComparePage<'_>) -> Response {
    let mut res = render(page);
    if matches!(page.shown, Shown::Busy) && res.status().is_success() {
        *res.status_mut() = StatusCode::TOO_MANY_REQUESTS;
    }
    res
}

/// La valeur du paramètre `name` de l'adresse, s'il y est.
pub(crate) fn parameter(query: Option<&str>, name: &str) -> Option<String> {
    let pairs = url::form_urlencoded::parse(query.unwrap_or_default().as_bytes());
    pairs.into_iter().find(|(key, _)| key == name).map(|(_, value)| value.into_owned())
}

fn version_number(text: &str) -> Option<ArticleVersion> {
    text.parse().ok().and_then(|n| ArticleVersion::new(n).ok())
}

fn not_found() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

fn failed(error: &ArticlesError) -> Response {
    match error {
        ArticlesError::UnknownArticle => not_found(),
        error => internal(error),
    }
}

async fn read_list(
    state: &AppState,
    id: ArticleId,
    before: Option<ArticleVersion>,
) -> Result<(Article, History), ArticlesError> {
    let mut conn = state.pool.acquire().await?;
    let article = articles::get(&mut conn, id).await?;
    Ok((article, articles::versions(&mut conn, id, before).await?))
}

pub(crate) async fn list(
    State(state): State<AppState>,
    editor: Editor,
    headers: HeaderMap,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    let Ok(id) = ArticleId::parse(&id) else { return not_found() };
    let before = match parameter(query.as_deref(), "before").map(|text| version_number(&text)) {
        None => None,
        Some(Some(before)) => Some(before),
        Some(None) => return not_found(),
    };
    let (article, history) = match read_list(&state, id, before).await {
        Ok(read) => read,
        Err(error) => return failed(&error),
    };
    let lines = history.versions.into_iter().map(|v| Line {
        number: v.number.get(),
        date: day(v.published_at),
        author: v.author.name,
        reviewer: v.reviewed_by.map(|person| person.name),
        title: v.title.as_str().to_owned(),
        live: v.live,
        source: v.source.map(ArticleVersion::get),
    });
    let lines = lines.collect();
    with_nav(&state, &headers, &editor.principal, "/kb", |tr, csrf_token, nav| {
        let next = history.next.map(ArticleVersion::get);
        let (unreadable, older) = (history.unreadable, before.is_some());
        render(&ListPage { a: about(id, &article), lines, unreadable, older, next, nav, csrf_token, tr })
    })
    .await
}

/// Un texte, ses métadonnées et, pour une traduction, la version de l'original.
struct Side {
    text: ArticleText,
    info: ArticleInfo,
    source: Option<ArticleVersion>,
}

fn side(published: Published) -> Side {
    Side { text: published.text, info: published.info, source: published.source }
}

fn working_copy(article: &Article) -> Side {
    let source = match article.link {
        Link::Original | Link::Pending { .. } => None,
        Link::Translation { source, .. } => Some(source),
    };
    Side { text: article.text.clone(), info: article.info.clone(), source }
}

struct Read {
    article: Article,
    /// Dernier numéro publié, pour la liste de choix.
    latest: i32,
    /// (ancien, nouveau) ; `None` : une ligne abîmée.
    sides: Option<(Option<Side>, Side)>,
}

/// La version demandée et ce à quoi on la compare ; `None` : un numéro qui n'existe pas.
async fn read_sides(
    state: &AppState,
    id: ArticleId,
    number: ArticleVersion,
    with: With,
) -> Result<Option<Read>, ArticlesError> {
    let mut conn = state.pool.acquire().await?;
    let article = articles::get(&mut conn, id).await?;
    let latest = articles::latest(&mut conn, id).await?.map_or(number, |latest| latest.max(number)).get();
    let other = match with {
        With::Previous => version_number(&(number.get() - 1).to_string()),
        With::Version(other) => Some(other),
        With::Draft => None,
    };
    let mut found = Vec::new();
    for wanted in [Some(number), other].into_iter().flatten() {
        match articles::version(&mut conn, id, wanted).await {
            Ok(Some(published)) => found.push(side(published)),
            Ok(None) => return Ok(None),
            Err(ArticlesError::Corrupt) => return Ok(Some(Read { article, latest, sides: None })),
            Err(error) => return Err(error),
        }
    }
    let mut found = found.into_iter();
    let (Some(this), other) = (found.next(), found.next()) else { return Ok(None) };
    // De l'ancien au nouveau : la copie de travail et un numéro plus grand viennent après.
    let sides = match with {
        With::Draft => (Some(this), working_copy(&article)),
        With::Previous => (other, this),
        With::Version(v) => match (v.cmp(&number), other) {
            (Ordering::Greater, Some(other)) => (Some(this), other),
            (_, other) => (other, this),
        },
    };
    Ok(Some(Read { article, latest, sides: Some(sides) }))
}

fn codes(tr: &i18n::Tr<'_>, codes: &Codes, all: &str) -> String {
    if codes.as_slice().is_empty() { tr.msg(all) } else { codes.as_slice().join(", ") }
}

/// `other` : l'autre période ; une borne du même jour mais d'une autre heure est dite avec son heure.
fn period(tr: &i18n::Tr<'_>, validity: Validity, other: Validity) -> String {
    let said = |key: &str, at: Option<Timestamp>, other: Option<Timestamp>| {
        at.map(|at| {
            let mut text = format!("{} {}", tr.msg(key), tr.day(&day(at)));
            if other.is_some_and(|other| other != at && day(other) == day(at)) {
                let minutes = at.as_unix_micros().rem_euclid(86_400_000_000) / 60_000_000;
                text = format!("{text} {:02}:{:02} UTC", minutes / 60, minutes % 60);
            }
            text
        })
    };
    let from = said("kb-history-from", validity.from(), other.from());
    let until = said("kb-history-until", validity.until(), other.until());
    let bounds: Vec<String> = from.into_iter().chain(until).collect();
    if bounds.is_empty() { tr.msg("kb-history-always") } else { bounds.join(" ") }
}

/// Les réglages dont la valeur diffère, chacun en mots.
fn changes(tr: &i18n::Tr<'_>, old: &Side, new: &Side) -> Vec<Change> {
    let authority = |side: &Side| tr.msg(&format!("kb-authority-{}", side.info.authority.as_str()));
    let range =
        |side: &Side| side.info.app_range.map_or_else(|| tr.msg("kb-history-all-versions"), |range| range.to_string());
    let source = |side: &Side| {
        side.source.map_or_else(|| tr.msg("kb-history-no-source"), |n| tr.with("kb-history-source", n.get()))
    };
    let mut changes = Vec::new();
    let mut add = |differs: bool, label, before: String, after: String| {
        if differs {
            changes.push(Change { label, before, after });
        }
    };
    let (a, b) = (&old.info, &new.info);
    add(a.authority != b.authority, "kb-history-authority", authority(old), authority(new));
    let products = |info| codes(tr, info, "kb-history-all-products");
    add(a.products != b.products, "kb-history-products", products(&a.products), products(&b.products));
    let platforms = |info| codes(tr, info, "kb-history-all-platforms");
    add(a.platforms != b.platforms, "kb-history-platforms", platforms(&a.platforms), platforms(&b.platforms));
    add(a.app_range != b.app_range, "kb-history-app-versions", range(old), range(new));
    let (before, after) = (period(tr, a.validity, b.validity), period(tr, b.validity, a.validity));
    add(a.validity != b.validity, "kb-history-period", before, after);
    add(old.source != new.source, "kb-history-translation", source(old), source(new));
    changes
}

fn lines(old: &str, new: &str) -> Lines {
    let mut parts = hunks(diff(old, new), limits::ARTICLE_DIFF_CONTEXT_LINES);
    // Rien de changé : aucune ligne à montrer, ni même le nombre de lignes cachées.
    if matches!(parts.as_slice(), [DiffPart::Hidden(_)]) {
        return Lines { rows: Vec::new(), cut: 0 };
    }
    let rest = parts.split_off(parts.len().min(limits::ARTICLE_DIFF_ROWS_MAX));
    let count = |part| match part {
        DiffPart::Line(_) => 1,
        DiffPart::Hidden(count) => count,
    };
    let row = |part| match part {
        DiffPart::Line(DiffLine::Same(text)) => Row::Same(text),
        DiffPart::Line(DiffLine::Added(text)) => Row::Added(text),
        DiffPart::Line(DiffLine::Removed(text)) => Row::Removed(text),
        DiffPart::Hidden(count) => Row::Hidden(count),
    };
    Lines { rows: parts.into_iter().map(row).collect(), cut: rest.into_iter().map(count).sum() }
}

/// La différence des textes, hors du fil des requêtes et dans les mêmes places que les aperçus ; `Err` : statut.
async fn compute(slots: &Arc<Semaphore>, old: String, new: String) -> Result<Lines, StatusCode> {
    let Ok(slot) = Arc::clone(slots).try_acquire_owned() else { return Err(StatusCode::TOO_MANY_REQUESTS) };
    let done = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        lines(&old, &new)
    });
    done.await.map_err(|error| {
        tracing::error!(%error, "comparaison d'un article interrompue");
        StatusCode::INTERNAL_SERVER_ERROR
    })
}

/// Le choix « comparer avec » : la précédente, la copie de travail, puis les autres versions.
fn choices(tr: &i18n::Tr<'_>, latest: i32, number: i32, with: With) -> Vec<(String, String, bool)> {
    let mut choices = vec![
        (String::new(), tr.msg("kb-history-with-previous"), with == With::Previous),
        ("draft".to_owned(), tr.msg("kb-history-with-draft"), with == With::Draft),
    ];
    let chosen = |n| matches!(with, With::Version(v) if v.get() == n);
    let others = (1..=latest).rev().filter(|n| *n != number);
    choices.extend(others.map(|n| (n.to_string(), format!("{} {n}", tr.msg("kb-history-version")), chosen(n))));
    choices
}

/// La phrase qui dit ce qui est comparé, dans le sens du temps.
fn heading(tr: &i18n::Tr<'_>, number: i32, with: With) -> String {
    let (key, from, to) = match with {
        With::Draft => ("kb-history-to-draft", number, number),
        With::Version(other) => ("kb-history-between", number.min(other.get()), number.max(other.get())),
        With::Previous if number == 1 => ("kb-history-first", number, number),
        With::Previous => ("kb-history-between", number - 1, number),
    };
    tr.msg(key).replace("%1", &from.to_string()).replace("%2", &to.to_string())
}

pub(crate) async fn compare(
    State(state): State<AppState>,
    editor: Editor,
    headers: HeaderMap,
    Path((id, number)): Path<(String, String)>,
    RawQuery(query): RawQuery,
) -> Response {
    let (Ok(id), Some(number)) = (ArticleId::parse(&id), version_number(&number)) else { return not_found() };
    let with = match parameter(query.as_deref(), "with").as_deref() {
        None | Some("") => With::Previous,
        Some("draft") => With::Draft,
        Some(other) => match version_number(other) {
            Some(other) => With::Version(other),
            None => return not_found(),
        },
    };
    if with == With::Version(number) {
        return not_found();
    }
    let read = match read_sides(&state, id, number, with).await {
        Ok(Some(read)) => read,
        Ok(None) => return not_found(),
        Err(error) => return failed(&error),
    };
    // `Err(true)` : places prises ; `Err(false)` : version abîmée.
    let computed = match read.sides {
        None => Err(false),
        Some((old, new)) => {
            let body = old.as_ref().map_or_else(String::new, |old| old.text.body.as_str().to_owned());
            match compute(&state.kb_previews, body, new.text.body.as_str().to_owned()).await {
                Ok(lines) => Ok((old, new, lines)),
                Err(StatusCode::TOO_MANY_REQUESTS) => Err(true),
                Err(status) => return status.into_response(),
            }
        }
    };
    with_nav(&state, &headers, &editor.principal, "/kb", |tr, csrf_token, nav| {
        let shown = match computed {
            Err(true) => Shown::Busy,
            Err(false) => Shown::Broken,
            Ok((old, new, lines)) => {
                let changes = old.as_ref().map_or_else(Vec::new, |old| changes(&tr, old, &new));
                let old = old.map(|old| old.text.title.as_str().to_owned());
                let new = new.text.title.as_str().to_owned();
                let title = (old.as_deref() != Some(new.as_str())).then_some((old, new));
                Shown::Compared(Compared { title, changes, lines })
            }
        };
        let number = number.get();
        let (heading, choices) = (heading(&tr, number, with), choices(&tr, read.latest, number, with));
        answer(&ComparePage { a: about(id, &read.article), number, heading, choices, shown, nav, csrf_token, tr })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Toutes les places prises : refus tout de suite, et une place rendue sert au suivant.
    #[tokio::test]
    async fn ac_p4_t1g_compare_bounded() -> Result<(), Box<dyn std::error::Error>> {
        let slots = Arc::new(Semaphore::new(1));
        let held = slots.acquire().await?;
        let refused = compute(&slots, "a".to_owned(), "b".to_owned()).await;
        assert_eq!(refused.err(), Some(StatusCode::TOO_MANY_REQUESTS));
        drop(held);
        for _ in 0..2 {
            assert!(
                compute(&slots, "a".to_owned(), "b".to_owned()).await.is_ok_and(|l| l.rows.len() == 2 && l.cut == 0)
            );
        }
        Ok(())
    }
    /// Comparaison à redemander : la page est rendue, l'alerte dite, le statut 429 gardé.
    #[test]
    fn ac_p4_t1g_compare_busy_says_so() -> Result<(), Box<dyn std::error::Error>> {
        let i18n = i18n::I18n::load()?;
        let none = String::new;
        let nav = Nav {
            rail: Vec::new(),
            views: Vec::new(),
            actions: Vec::new(),
            here: "/kb",
            tools: Vec::new(),
            settings: false,
            setup: None,
            agent_id: none(),
            agent: none(),
            agent_initial: none(),
            speaks: false,
            availability: None,
        };
        let a = About { id: none(), lang: "fr".to_owned(), dir: "ltr", title: none() };
        let tr = i18n.negotiate(&HeaderMap::new());
        let page = ComparePage {
            tr,
            nav,
            csrf_token: none(),
            a,
            number: 1,
            heading: none(),
            choices: Vec::new(),
            shown: Shown::Busy,
        };
        assert_eq!(answer(&page).status(), StatusCode::TOO_MANY_REQUESTS);
        let html = page.render()?;
        let said = r#"<p role="alert" class="form-error">Plusieurs comparaisons sont en cours ; réessayez dans un instant.</p>"#;
        assert!(html.contains(said), "{html}");
        let other = ComparePage { shown: Shown::Broken, ..page };
        assert_eq!(answer(&other).status(), StatusCode::OK);
        Ok(())
    }

    /// Le reste d'une longue différence est compté, lignes cachées comprises.
    #[test]
    fn ac_p4_t1g_compare_counts_every_cut_line() {
        let added = vec!["a"; limits::ARTICLE_DIFF_ROWS_MAX + 1].join("\n");
        let tail = "\nb".repeat(10);
        let shown = lines(tail.trim_start(), &format!("{added}{tail}"));
        assert_eq!((shown.rows.len(), shown.cut), (limits::ARTICLE_DIFF_ROWS_MAX, 11));
    }
}
