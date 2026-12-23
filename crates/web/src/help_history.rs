//! Historique d'un article (P4-T1g2, SPEC F-KB-2) : `GET /kb/{id}/history` liste les versions publiées,
//! `GET /kb/{id}/history/{numéro}` montre ce qui a changé, par rapport à la précédente, à une autre version (`?with=2`) ou à
//! la copie de travail (`?with=draft`). Lecture seule, réservée comme l'éditeur (D13).

use std::sync::Arc;

use askama::Template;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::article::{ArticleText, ArticleVersion};
use domain::article_info::{ArticleInfo, Codes};
use domain::text_diff::{DiffLine, DiffPart, diff, hunks};
use domain::{ArticleId, Timestamp, limits};
use store::articles::{self, Article, ArticlesError, History, Published};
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

struct Compared {
    /// (avant, après), s'il a changé ; `avant` absent : la première version.
    title: Option<(Option<String>, String)>,
    changes: Vec<Change>,
    rows: Vec<Row>,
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
    /// `None` : une des deux versions ne se lit pas.
    compared: Option<Compared>,
}

/// La valeur du paramètre `name` de l'adresse, s'il y est.
fn parameter(query: Option<&str>, name: &str) -> Option<String> {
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

/// Un texte et ses métadonnées.
type Side = (ArticleText, ArticleInfo);

fn side(published: Published) -> Side {
    (published.text, published.info)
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
    let history = articles::versions(&mut conn, id, None).await?;
    let latest = history.versions.first().map_or(number, |v| v.number.max(number)).get();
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
        With::Draft => (Some(this), (article.text.clone(), article.info.clone())),
        With::Version(v) if v > number => match other {
            Some(other) => (Some(this), other),
            None => return Ok(None),
        },
        With::Previous | With::Version(_) => (other, this),
    };
    Ok(Some(Read { article, latest, sides: Some(sides) }))
}

fn codes(tr: &i18n::Tr<'_>, codes: &Codes) -> String {
    if codes.as_slice().is_empty() { tr.msg("kb-history-none") } else { codes.as_slice().join(", ") }
}

fn period(tr: &i18n::Tr<'_>, info: &ArticleInfo) -> String {
    let said = |key: &str, at: Timestamp| format!("{} {}", tr.msg(key), tr.day(&day(at)));
    let from = info.validity.from().map(|at| said("kb-history-from", at));
    let until = info.validity.until().map(|at| said("kb-history-until", at));
    let bounds: Vec<String> = from.into_iter().chain(until).collect();
    if bounds.is_empty() { tr.msg("kb-history-always") } else { bounds.join(" ") }
}

/// Les métadonnées qui diffèrent, chacune en mots.
fn changes(tr: &i18n::Tr<'_>, old: &ArticleInfo, new: &ArticleInfo) -> Vec<Change> {
    let said = |info: &ArticleInfo| {
        let range = info.app_range.map_or_else(|| tr.msg("kb-history-all-versions"), |range| range.to_string());
        [
            ("kb-history-authority", tr.msg(&format!("kb-authority-{}", info.authority.as_str()))),
            ("kb-history-products", codes(tr, &info.products)),
            ("kb-history-platforms", codes(tr, &info.platforms)),
            ("kb-history-app-versions", range),
            ("kb-history-period", period(tr, info)),
        ]
    };
    let pairs = said(old).into_iter().zip(said(new));
    let differ = pairs.filter(|((_, before), (_, after))| before != after);
    differ.map(|((label, before), (_, after))| Change { label, before, after }).collect()
}

fn rows(old: &str, new: &str) -> Vec<Row> {
    let parts = hunks(diff(old, new), limits::ARTICLE_DIFF_CONTEXT_LINES);
    // Rien de changé : aucune ligne à montrer, ni même le nombre de lignes cachées.
    if matches!(parts.as_slice(), [DiffPart::Hidden(_)]) {
        return Vec::new();
    }
    let row = |part| match part {
        DiffPart::Line(DiffLine::Same(text)) => Row::Same(text),
        DiffPart::Line(DiffLine::Added(text)) => Row::Added(text),
        DiffPart::Line(DiffLine::Removed(text)) => Row::Removed(text),
        DiffPart::Hidden(count) => Row::Hidden(count),
    };
    parts.into_iter().map(row).collect()
}

/// La différence des textes, hors du fil des requêtes et dans les mêmes places que les aperçus ; `Err` : statut et message.
async fn compute(slots: &Arc<Semaphore>, old: String, new: String) -> Result<Vec<Row>, StatusCode> {
    let Ok(slot) = Arc::clone(slots).try_acquire_owned() else { return Err(StatusCode::TOO_MANY_REQUESTS) };
    let done = tokio::task::spawn_blocking(move || {
        let _slot = slot;
        rows(&old, &new)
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
    let read = match read_sides(&state, id, number, with).await {
        Ok(Some(read)) => read,
        Ok(None) => return not_found(),
        Err(error) => return failed(&error),
    };
    let compared = match read.sides {
        None => None,
        Some((old, new)) => {
            let body = old.as_ref().map_or_else(String::new, |(text, _)| text.body.as_str().to_owned());
            match compute(&state.kb_previews, body, new.0.body.as_str().to_owned()).await {
                Ok(rows) => Some((old, new, rows)),
                Err(status) => return status.into_response(),
            }
        }
    };
    with_nav(&state, &headers, &editor.principal, "/kb", |tr, csrf_token, nav| {
        let compared = compared.map(|(old, new, rows)| {
            let changes = old.as_ref().map_or_else(Vec::new, |(_, info)| changes(&tr, info, &new.1));
            let old = old.map(|(text, _)| text.title.as_str().to_owned());
            let new = new.0.title.as_str().to_owned();
            let title = (old.as_deref() != Some(new.as_str())).then_some((old, new));
            Compared { title, changes, rows }
        });
        let number = number.get();
        let (heading, choices) = (heading(&tr, number, with), choices(&tr, read.latest, number, with));
        render(&ComparePage { a: about(id, &read.article), number, heading, choices, compared, nav, csrf_token, tr })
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
            assert!(compute(&slots, "a".to_owned(), "b".to_owned()).await.is_ok_and(|rows| rows.len() == 2));
        }
        Ok(())
    }
}
