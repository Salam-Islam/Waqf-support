//! `sitemap.xml` et `robots.txt` (P4-T2b, SPEC F-HC-1). Le plan du site n'existe qu'en mode `public` ; hors de ce mode,
//! `robots.txt` interdit tout. Aucune adresse de l'outil de l'équipe n'y est nommée.

use std::collections::{BTreeMap, BTreeSet};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::article::ArticleSlug;
use domain::{Locale, limits};
use store::help_public::{self as shelf, Topic};

use crate::admin_team::day;
use crate::help_media::{Peer, failed};
use crate::help_public::{guarded, tagged};
use crate::help_shelf::{List, fresh, keep, shelf_path};
use crate::{AppState, HelpCenter};

const START: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
    "<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\" xmlns:xhtml=\"http://www.w3.org/1999/xhtml\">\n"
);
const END: &str = "</urlset>\n";

/// `GET /robots.txt`.
pub(crate) async fn robots(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let rules = match state.help.mode {
        HelpCenter::Public => {
            format!("User-agent: *\nAllow: /\n\nSitemap: {}/sitemap.xml\n", state.settings.public_origin.as_str())
        }
        HelpCenter::Off | HelpCenter::Preview => "User-agent: *\nDisallow: /\n".to_owned(),
    };
    tagged(&headers, Bytes::from(rules), "text/plain; charset=utf-8")
}

/// `GET /sitemap.xml`.
pub(crate) async fn sitemap(State(state): State<AppState>, headers: HeaderMap, peer: Peer) -> Response {
    if state.help.mode != HelpCenter::Public {
        return StatusCode::NOT_FOUND.into_response();
    }
    guarded(&state, &headers, peer, "", read(&state), |map| tagged(&headers, map, "application/xml")).await
}

async fn read(state: &AppState) -> Result<Bytes, StatusCode> {
    if let Some(map) = fresh(state, &List::Sitemap) {
        return Ok(map);
    }
    let mut reading = state.help.read(&state.pool).await?;
    let now = state.clock.now();
    let topics = shelf::sitemap(&mut reading.conn, now).await;
    drop(reading);
    let topics = topics.map_err(|error| failed(&error))?;
    if topics.is_empty() {
        return Err(StatusCode::NOT_FOUND);
    }
    let map = move |state: &AppState| {
        Ok(written(state.settings.public_origin.as_str(), &topics, limits::HELP_SITEMAP_MAX_BYTES))
    };
    keep(state, List::Sitemap, now, map).await
}

/// Accueils, collections, puis articles tant que le tout tient en `max` octets. Rien à échapper : une langue et une adresse
/// ne portent que des lettres ASCII, des chiffres et des tirets, l'origine est vérifiée au démarrage.
fn written(origin: &str, topics: &[Topic], max: usize) -> String {
    let mut homes: BTreeSet<Locale> = BTreeSet::new();
    let mut shelves: BTreeMap<&str, (&ArticleSlug, BTreeSet<Locale>)> = BTreeMap::new();
    for topic in topics {
        let locales = topic.pages.iter().map(|(page, _)| page.locale);
        homes.extend(locales.clone());
        shelves.entry(topic.collection.as_str()).or_insert((&topic.collection, BTreeSet::new())).1.extend(locales);
    }
    let mut out = START.to_owned();
    let list = |path: &dyn Fn(Locale) -> String, locales: &BTreeSet<Locale>| -> String {
        let pages: Vec<_> = locales.iter().map(|l| (*l, format!("{origin}{}", path(*l)), None)).collect();
        urls(&pages, None)
    };
    out.push_str(&list(&|locale| format!("/{locale}"), &homes));
    for (collection, locales) in shelves.values() {
        out.push_str(&list(&|locale| shelf_path(locale, collection), locales));
    }
    for topic in topics {
        let address = |page: &shelf::Language| {
            format!("{origin}{}/{}", shelf_path(page.locale, &topic.collection), page.slug.as_str())
        };
        let pages: Vec<_> = topic.pages.iter().map(|(p, at)| (p.locale, address(p), Some(day(*at)))).collect();
        let original = topic.pages.iter().find(|(page, _)| page.original).map(|(page, _)| address(page));
        let written = urls(&pages, original.as_deref());
        if out.len() + written.len() + END.len() > max {
            tracing::warn!("sitemap.xml plein : des articles n'y sont pas");
            break;
        }
        out.push_str(&written);
    }
    out.push_str(END);
    out
}

/// Une entrée par langue (langue, adresse, date), chacune avec toutes les langues.
fn urls(pages: &[(Locale, String, Option<String>)], original: Option<&str>) -> String {
    let link = |lang: &str, url: &str| format!("<xhtml:link rel=\"alternate\" hreflang=\"{lang}\" href=\"{url}\"/>\n");
    let mut links: String = pages.iter().map(|(locale, url, _)| link(locale.as_str(), url)).collect();
    links.extend(original.map(|url| link("x-default", url)));
    let entry = |(_, url, updated): &(Locale, String, Option<String>)| {
        let updated = updated.as_ref().map(|day| format!("<lastmod>{day}</lastmod>\n")).unwrap_or_default();
        format!("<url>\n<loc>{url}</loc>\n{updated}{links}</url>\n")
    };
    pages.iter().map(entry).collect()
}

#[cfg(test)]
mod tests {
    use domain::Timestamp;

    use super::*;

    type R = Result<(), Box<dyn std::error::Error>>;

    /// Plein, il reste un XML complet, avec les premiers articles seulement.
    #[test]
    fn ac_p4_t2b_sitemap_bounded_in_bytes() -> R {
        let topic = |slug: &str| -> Result<Topic, Box<dyn std::error::Error>> {
            let page =
                shelf::Language { locale: Locale::parse("fr")?, slug: ArticleSlug::parse(slug)?, original: true };
            Ok(Topic { collection: ArticleSlug::parse("ecran")?, pages: vec![(page, Timestamp::EPOCH)] })
        };
        let topics = [topic("a")?, topic("b")?];
        let whole = written("https://support.example.org", &topics, usize::MAX);
        assert!(whole.contains("/fr/ecran/a</loc>") && whole.contains("/fr/ecran/b</loc>"));
        assert_eq!(written("https://support.example.org", &topics, whole.len()), whole, "juste assez");
        let cut = written("https://support.example.org", &topics, whole.len() - 1);
        assert!(cut.contains("/fr/ecran/a</loc>") && !cut.contains("/fr/ecran/b</loc>") && cut.ends_with(END), "{cut}");
        Ok(())
    }
}
