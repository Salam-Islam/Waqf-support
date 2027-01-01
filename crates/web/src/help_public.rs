//! Centre d'aide public (P4-T2a, SPEC F-HC-1) : un article en ligne à `/{lang}/{collection}/{slug}`. Aucun cookie, aucune
//! session, aucun script.
//! Un article caché et un article inconnu ont la même réponse. Le rendu d'une version, immuable, est gardé en mémoire ;
//! sa visibilité est relue en base à chaque requête.

use std::collections::{BTreeSet, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex};

use askama::Template;
use askama::filters::HtmlSafe;
use axum::body::Bytes;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use data_encoding::HEXLOWER;
use domain::article::{ArticleBody, ArticleSlug, ArticleVersion};
use domain::article_info::{AppRange, Authority};
use domain::{ArticleId, Locale, limits};
use kb::article_html::{self, ArticleHtml};
use sha2::{Digest, Sha256};
use store::help_public::{self as shelf, PublicArticle};

use crate::admin_team::day;
use crate::conversation_page::{LANGUAGES, known_language};
use crate::help_media::{Help, Peer, cached, come_back, failed, place, robots};
use crate::{AppState, HelpCenter, assets, i18n, no_store};

pub(crate) type Key = (ArticleId, ArticleVersion);

/// Le rendu d'une version.
pub(crate) struct Kept {
    pub(crate) html: ArticleHtml,
    summary: String,
}

/// Rendus gardés, du plus ancien au plus récent : le plus ancien part quand une borne est dépassée.
pub(crate) struct Cache<K, V> {
    max_pages: usize,
    max_bytes: usize,
    /// Octets d'un rendu.
    size: fn(&V) -> usize,
    kept: Mutex<VecDeque<(K, V)>>,
}

/// Les rendus des versions.
pub(crate) type Rendered = Cache<Key, Arc<Kept>>;

impl<K: PartialEq, V: Clone> Cache<K, V> {
    pub(crate) fn new(size: fn(&V) -> usize) -> Self {
        let (max_pages, max_bytes) = (limits::HELP_CACHE_MAX_PAGES, limits::HELP_CACHE_MAX_BYTES);
        Self { max_pages, max_bytes, size, kept: Mutex::new(VecDeque::new()) }
    }

    /// Un verrou empoisonné (jamais : aucune panique sous le verrou) vaut une mémoire vide.
    pub(crate) fn get(&self, key: &K) -> Option<V> {
        self.kept.lock().ok()?.iter().find(|(k, _)| k == key).map(|(_, page)| page.clone())
    }

    pub(crate) fn keep(&self, key: K, page: V) {
        let Ok(mut kept) = self.kept.lock() else { return };
        kept.retain(|(k, _)| *k != key);
        kept.push_back((key, page));
        let bytes = |kept: &VecDeque<(K, V)>| kept.iter().map(|(_, p)| (self.size)(p)).sum::<usize>();
        while kept.len() > self.max_pages || bytes(&kept) > self.max_bytes {
            kept.pop_front();
        }
    }
}

/// Le rendu de cette version, gardé ou calculé hors du fil des requêtes, `HELP_RENDERS_MAX` à la fois.
async fn rendered(help: &Help, key: Key, body: ArticleBody, locale: Locale) -> Result<Arc<Kept>, StatusCode> {
    if let Some(page) = help.cache.get(&key) {
        return Ok(page);
    }
    let place = place(&help.renders).await?;
    // Calculé par un autre pendant l'attente.
    if let Some(page) = help.cache.get(&key) {
        return Ok(page);
    }
    let cache = Arc::clone(&help.cache);
    // La place et le rangement suivent le calcul, pas la requête : une page fermée ne rend pas la place avant la fin, et
    // son rendu sert au lecteur suivant.
    let done = tokio::task::spawn_blocking(move || {
        let _place = place;
        let html = article_html::render(&body, locale)?.html;
        let summary = kb::summary::summary(&body, limits::HELP_DESCRIPTION_MAX_CHARS);
        let page = Arc::new(Kept { html, summary });
        cache.keep(key, Arc::clone(&page));
        Ok::<_, article_html::RenderError>(page)
    });
    match done.await {
        Ok(Ok(page)) => Ok(page),
        Ok(Err(error)) => Err(failed(&error)),
        Err(error) => Err(failed(&error)),
    }
}

/// HTML d'article, inséré sans échappement : `ArticleHtml` ne sort que de `kb::article_html::render`.
struct Shown(Arc<Kept>);

impl fmt::Display for Shown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.html.as_str())
    }
}

impl HtmlSafe for Shown {}

/// Données structurées dans une balise `<script type="application/ld+json">`, que le navigateur n'exécute pas (la CSP
/// ne s'y applique donc pas). Aucun caractère n'y ferme la balise ni n'y ouvre un commentaire.
struct JsonLd(String);

impl JsonLd {
    fn new(value: &serde_json::Value) -> Self {
        let mut out = String::new();
        for c in value.to_string().chars() {
            match c {
                '<' | '>' | '&' | '\u{2028}' | '\u{2029}' => out.push_str(&format!("\\u{:04x}", u32::from(c))),
                c => out.push(c),
            }
        }
        Self(out)
    }
}

impl fmt::Display for JsonLd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl HtmlSafe for JsonLd {}

/// Un lien vers la même page dans une langue.
pub(crate) struct Other {
    pub(crate) code: String,
    pub(crate) name: String,
    pub(crate) dir: &'static str,
    pub(crate) path: String,
}

impl Other {
    pub(crate) fn new(locale: Locale, path: String) -> Self {
        let known = known_language(locale.as_str());
        let name = known.map_or_else(|| locale.to_string(), |(_, name)| name.to_owned());
        Self { code: locale.to_string(), name, dir: dir(locale), path }
    }
}

#[derive(Template)]
#[template(path = "aide_article.html")]
struct ArticlePage<'a> {
    tr: i18n::Tr<'a>,
    lang: String,
    dir: &'static str,
    noindex: bool,
    origin: &'a str,
    path: String,
    title: String,
    collection: (Locale, String),
    shelf: String,
    languages: Vec<Other>,
    /// L'original, s'il est en ligne.
    original: Option<String>,
    updated: String,
    official: bool,
    concerns: String,
    since: Option<String>,
    before: Option<String>,
    late: bool,
    page: Shown,
    json_ld: JsonLd,
    /// Où écrire à l'équipe, si le formulaire est allumé.
    write: Option<String>,
}

#[derive(Template)]
#[template(path = "aide_absente.html")]
struct MissingPage<'a> {
    tr: i18n::Tr<'a>,
    lang: String,
    dir: &'static str,
    noindex: bool,
    missing: bool,
    /// L'accueil du centre d'aide dans la langue de l'adresse, s'il existe.
    home: Option<String>,
    /// L'accueil dans les autres langues en ligne.
    others: Vec<Other>,
    write: Option<String>,
}

/// Le formulaire dans cette langue, sinon rien : une page d'aide ne doit pas être une impasse (P4-T6).
pub(crate) fn write_to_team(state: &AppState, tr: &i18n::Tr<'_>) -> Option<String> {
    state.desk().map(|_| format!("/w/v1/form?lang={}", tr.lang()))
}

/// Le même ordre de langues sur toutes les pages publiques : celui de l'outil, puis les autres par code.
pub(crate) fn in_order(mut others: Vec<Other>) -> Vec<Other> {
    let rank = |other: &Other| LANGUAGES.iter().position(|(code, _)| *code == other.code);
    others.sort_by_key(|other| rank(other).map_or((LANGUAGES.len(), other.code.clone()), |rank| (rank, String::new())));
    others
}

pub(crate) fn dir(locale: Locale) -> &'static str {
    if locale.is_rtl() { "rtl" } else { "ltr" }
}

/// `GET /{lang}/{collection}/{slug}`.
pub(crate) async fn article(
    State(state): State<AppState>,
    headers: HeaderMap,
    peer: Peer,
    path: Result<Path<(String, String, String)>, PathRejection>,
) -> Response {
    let (lang, collection, slug) = path.map(|Path(parts)| parts).unwrap_or_default();
    let html = async {
        let locale = language(&lang)?;
        let (collection, slug) = (segment(&collection)?, segment(&slug)?);
        let (now, shelf_slug) = (state.clock.now(), collection.clone());
        let found = state.help.read(&state.pool, move |conn| {
            Box::pin(async move { shelf::article(conn, locale, (&shelf_slug, &slug), now).await })
        });
        let article = found.await?.ok_or(StatusCode::NOT_FOUND)?;
        let kept = rendered(&state.help, (article.id, article.version), article.text.body.clone(), locale).await?;
        let page = article_page(&state, locale, &collection, article, kept).render();
        page.map(Tagged::new).map_err(|error| failed(&error))
    };
    answer(&state, &headers, peer, &lang, html).await
}

/// Une page publique gardée par le navigateur, avec son `ETag`.
pub(crate) async fn answer(
    state: &AppState,
    headers: &HeaderMap,
    peer: Peer,
    lang: &str,
    html: impl Future<Output = Result<Tagged, StatusCode>>,
) -> Response {
    let shown = |html| robots(state.help_center(), tagged(headers, html, "text/html; charset=utf-8"));
    guarded(state, headers, peer, lang, html, shown).await
}

/// Un corps et l'`ETag` de son contenu.
#[derive(Clone)]
pub(crate) struct Tagged {
    pub(crate) body: Bytes,
    tag: String,
}

impl Tagged {
    pub(crate) fn new(body: String) -> Self {
        let tag = format!("\"{}\"", HEXLOWER.encode(&Sha256::digest(&body)));
        Self { body: Bytes::from(body), tag }
    }
}

pub(crate) fn tagged(headers: &HeaderMap, page: Tagged, kind: &'static str) -> Response {
    cached(headers, &page.tag, ([(CONTENT_TYPE, kind)], page.body))
}

/// `page` telle que `shown` l'envoie, ou le refus : 404 vide si le centre d'aide est éteint, limite par IP, page d'erreur
/// lisible.
pub(crate) async fn guarded<T>(
    state: &AppState,
    headers: &HeaderMap,
    peer: Peer,
    lang: &str,
    page: impl Future<Output = Result<T, StatusCode>>,
    shown: impl FnOnce(T) -> Response,
) -> Response {
    if state.help_center() == HelpCenter::Off {
        return StatusCode::NOT_FOUND.into_response();
    }
    let served = match state.help.pages.hit(state, headers, peer) {
        Ok(_) => page.await,
        Err(status) => Err(status),
    };
    match served {
        Ok(page) => shown(page),
        // Le premier mot n'est pas une langue connue : l'adresse n'est pas celle du centre d'aide. La page « introuvable »
        // de l'outil répond, dans la langue du navigateur (AC-NAV-4).
        Err(StatusCode::NOT_FOUND) => match missing(state, lang).await {
            Some(page) => robots(state.help_center(), page),
            None => StatusCode::NOT_FOUND.into_response(),
        },
        Err(status) => robots(state.help_center(), refused(state.i18n.of_address(lang), status)),
    }
}

/// La page « introuvable », qui mène aux accueils en ligne. `None` : `lang` n'est ni une langue de l'outil ni celle d'un article en
/// ligne (`/faq`). Base illisible : une langue de l'outil garde la page, sans lien ; pour une autre, `None`.
async fn missing(state: &AppState, lang: &str) -> Option<Response> {
    let locale = language(lang).ok()?;
    let live = online(state).await.unwrap_or_default();
    let here = live.contains(&locale);
    if !here && known_language(lang).is_none() {
        return None;
    }
    let others = live.iter().filter(|other| **other != locale);
    let others = in_order(others.map(|other| Other::new(*other, format!("/{other}"))).collect());
    let tr = state.i18n.of_address(lang);
    let write = write_to_team(state, &tr);
    Some(error_page(tr, StatusCode::NOT_FOUND, here.then(|| format!("/{locale}")), others, write))
}

/// Les langues qui ont un article en ligne.
pub(crate) type Online = Arc<BTreeSet<Locale>>;

/// Gardées `HELP_LISTS_KEPT` : une page introuvable, que n'importe qui peut demander, ne coûte pas une lecture à chaque fois.
async fn online(state: &AppState) -> Result<Online, StatusCode> {
    let now = state.clock.now();
    if let Some((read_at, live)) = state.help.online.get(&())
        // Horloge revenue en arrière (`None`) : relues.
        && now.duration_since(read_at).is_some_and(|age| age < limits::HELP_LISTS_KEPT)
    {
        return Ok(live);
    }
    let live = state.help.read(&state.pool, move |conn| Box::pin(async move { shelf::languages(conn, now).await }));
    let live = Arc::new(live.await?);
    state.help.online.keep((), (now, Arc::clone(&live)));
    Ok(live)
}

/// La langue d'une adresse. Une seule écriture : `FR` ou `fr-FR` n'est pas `fr`.
pub(crate) fn language(lang: &str) -> Result<Locale, StatusCode> {
    Locale::parse(lang).ok().filter(|locale| locale.as_str() == lang).ok_or(StatusCode::NOT_FOUND)
}

pub(crate) fn segment(slug: &str) -> Result<ArticleSlug, StatusCode> {
    ArticleSlug::parse(slug).map_err(|_| StatusCode::NOT_FOUND)
}

fn article_page<'a>(
    state: &'a AppState,
    locale: Locale,
    collection: &ArticleSlug,
    article: PublicArticle,
    kept: Arc<Kept>,
) -> ArticlePage<'a> {
    let tr = state.i18n.of_address(locale.as_str());
    let origin = state.settings.public_origin.as_str();
    let path = |locale: Locale, slug: &ArticleSlug| format!("/{locale}/{}/{}", collection.as_str(), slug.as_str());
    let original = article.languages.iter().find(|l| l.original).map(|l| path(l.locale, &l.slug));
    let here = article.languages.iter().find(|l| l.locale == locale).map(|l| path(l.locale, &l.slug));
    let here = here.unwrap_or_default();
    let languages = article.languages.iter().map(|l| Other::new(l.locale, path(l.locale, &l.slug)));
    let (since, before) = match article.info.app_range {
        None => (None, None),
        Some(AppRange::From(low)) => (Some(low), None),
        Some(AppRange::Before(high)) => (None, Some(high)),
        Some(AppRange::Between(low, high)) => (Some(low), Some(high)),
    };
    let updated = day(article.updated_at);
    let title = article.text.title.as_str().to_owned();
    let json_ld = JsonLd::new(&serde_json::json!({
        "@context": "https://schema.org",
        "@type": "Article",
        "headline": title,
        "description": kept.summary,
        "inLanguage": locale.as_str(),
        "dateModified": updated,
        "mainEntityOfPage": format!("{origin}{here}"),
    }));
    let codes = [article.info.products.as_slice(), article.info.platforms.as_slice()].concat();
    ArticlePage {
        write: write_to_team(state, &tr),
        tr,
        lang: locale.to_string(),
        dir: dir(locale),
        noindex: state.help_center() != HelpCenter::Public,
        origin,
        path: here,
        title,
        collection: (article.collection.0, article.collection.1.as_str().to_owned()),
        shelf: format!("/{locale}/{}", collection.as_str()),
        languages: in_order(languages.collect()),
        original,
        updated,
        official: article.info.authority == Authority::Official,
        concerns: codes.join(", "),
        since: since.map(|v| v.to_string()),
        before: before.map(|v| v.to_string()),
        late: article.late,
        page: Shown(kept),
        json_ld,
    }
}

/// Page d'erreur dans la langue de l'adresse ; un article caché ou inconnu, une adresse mal écrite : la même.
pub(crate) fn refused(tr: i18n::Tr<'_>, status: StatusCode) -> Response {
    error_page(tr, status, None, Vec::new(), None)
}

/// L'article visé n'est plus là : la même page, avec le lien vers l'équipe.
pub(crate) fn gone(state: &AppState, tr: i18n::Tr<'_>) -> Response {
    let write = write_to_team(state, &tr);
    error_page(tr, StatusCode::NOT_FOUND, None, Vec::new(), write)
}

fn error_page(
    tr: i18n::Tr<'_>,
    status: StatusCode,
    home: Option<String>,
    others: Vec<Other>,
    write: Option<String>,
) -> Response {
    let (lang, dir) = (tr.lang().to_owned(), tr.dir());
    let missing = status == StatusCode::NOT_FOUND;
    let mut res = no_store(crate::render(&MissingPage { tr, lang, dir, noindex: true, missing, home, others, write }));
    *res.status_mut() = status;
    come_back(res)
}

#[cfg(test)]
mod tests {
    use axum::http::header::{CACHE_CONTROL, RETRY_AFTER};

    use super::*;

    type R = Result<(), Box<dyn std::error::Error>>;

    /// P4-T6 : français, arabe, anglais, puis les autres par code, quel que soit l'ordre reçu.
    #[test]
    fn ac_p4_t6_languages_keep_the_same_order() -> R {
        let mut others = Vec::new();
        for code in ["tr", "en", "de", "ar", "fr"] {
            others.push(Other::new(Locale::parse(code)?, String::new()));
        }
        let codes: Vec<String> = in_order(others).into_iter().map(|other| other.code).collect();
        assert_eq!(codes, ["fr", "ar", "en", "de", "tr"]);
        Ok(())
    }

    fn kept(body: &str) -> Result<Arc<Kept>, Box<dyn std::error::Error>> {
        let html = article_html::render(&ArticleBody::parse(body)?, Locale::parse("fr")?)?.html;
        Ok(Arc::new(Kept { html, summary: String::new() }))
    }

    fn key(n: i64) -> Result<Key, Box<dyn std::error::Error>> {
        Ok((ArticleId::parse("0190a8f0-0000-7000-8000-00000000000a")?, ArticleVersion::new(n)?))
    }

    /// Le plus ancien part, en nombre comme en octets ; une version ne compte qu'une fois.
    #[test]
    fn ac_p4_t2_cache_bounded_in_pages_and_bytes() -> R {
        let page = kept("x")?;
        let size = page.html.as_str().len();
        let new = || Rendered::new(|page| page.html.as_str().len());
        for cache in [
            Cache { max_pages: 2, max_bytes: 100 * size, ..new() },
            Cache { max_pages: 100, max_bytes: 2 * size, ..new() },
        ] {
            for n in [1, 2, 2] {
                cache.keep(key(n)?, Arc::clone(&page));
            }
            assert!(cache.get(&key(1)?).is_some() && cache.get(&key(2)?).is_some(), "deux tiennent");
            cache.keep(key(3)?, Arc::clone(&page));
            assert!(cache.get(&key(1)?).is_none(), "le plus ancien part");
            assert!(cache.get(&key(2)?).is_some() && cache.get(&key(3)?).is_some());
        }
        Ok(())
    }

    /// Une version gardée n'est plus calculée ; sans place libre, une page attend, puis répond 503.
    #[tokio::test(start_paused = true)]
    async fn ac_p4_t2_renders_bounded_then_kept() -> R {
        let help = Help::new(HelpCenter::Public);
        let (body, locale) = (ArticleBody::parse("un")?, Locale::parse("fr")?);
        let places = u32::try_from(limits::HELP_RENDERS_MAX)?;
        let all = Arc::clone(&help.renders).acquire_many_owned(places).await?;
        assert_eq!(rendered(&help, key(1)?, body.clone(), locale).await.err(), Some(StatusCode::SERVICE_UNAVAILABLE));
        drop(all);
        let first = rendered(&help, key(1)?, body.clone(), locale).await.map_err(|status| status.to_string())?;
        assert_eq!(first.summary, "un");
        let _all = Arc::clone(&help.renders).acquire_many_owned(places).await?;
        let again = rendered(&help, key(1)?, body, locale).await.map_err(|status| status.to_string())?;
        assert!(Arc::ptr_eq(&first, &again));
        Ok(())
    }

    /// Deux lecteurs de la même page neuve : le second attend la place, puis prend le rendu du premier.
    #[tokio::test]
    async fn ac_p4_t2_render_shared_after_waiting() -> R {
        let help = Help::new(HelpCenter::Public);
        let (body, locale) = (ArticleBody::parse("un")?, Locale::parse("fr")?);
        let others = u32::try_from(limits::HELP_RENDERS_MAX - 1)?;
        let _others = Arc::clone(&help.renders).acquire_many_owned(others).await?;
        let one = key(1)?;
        let ask = || rendered(&help, one, body.clone(), locale);
        let (first, second) = tokio::join!(ask(), ask());
        assert!(Arc::ptr_eq(&first.map_err(|s| s.to_string())?, &second.map_err(|s| s.to_string())?));
        Ok(())
    }

    /// Un lecteur parti pendant le calcul ne fait pas perdre le rendu. Le seul fil de calcul est occupé jusqu'à son départ :
    /// sans cela, un petit rendu peut finir avant qu'il parte.
    #[test]
    fn ac_p4_t2_render_kept_when_reader_leaves() -> R {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().max_blocking_threads(1).build()?;
        runtime.block_on(async {
            let (free, busy) = std::sync::mpsc::channel::<()>();
            let blocker = tokio::task::spawn_blocking(move || busy.recv());
            let help = Help::new(HelpCenter::Public);
            tokio::select! {
                biased;
                _ = rendered(&help, key(1)?, ArticleBody::parse("un")?, Locale::parse("fr")?) => return Err("trop tôt".into()),
                () = std::future::ready(()) => {}
            }
            assert!(help.cache.get(&key(1)?).is_none());
            free.send(())?;
            blocker.await??;
            let places = u32::try_from(limits::HELP_RENDERS_MAX)?;
            let _finished = Arc::clone(&help.renders).acquire_many_owned(places).await?;
            assert!(help.cache.get(&key(1)?).is_some());
            Ok(())
        })
    }

    #[test]
    fn ac_p4_t2_json_ld_cannot_leave_its_tag() {
        let json = JsonLd::new(&serde_json::json!({ "a": "</script><!-- & \u{2028}\u{2029} é" }));
        assert_eq!(json.to_string(), r#"{"a":"\u003c/script\u003e\u003c!-- \u0026 \u2028\u2029 é"}"#);
    }

    /// Une panne ou une limite n'est pas une page introuvable, et dit quand revenir.
    #[test]
    fn ac_p4_t2_refusals_say_when_to_come_back() -> R {
        let i18n = i18n::I18n::load()?;
        for (status, retry) in [
            (StatusCode::NOT_FOUND, None),
            (StatusCode::INTERNAL_SERVER_ERROR, None),
            (StatusCode::TOO_MANY_REQUESTS, Some("60")),
            (StatusCode::SERVICE_UNAVAILABLE, Some("60")),
        ] {
            let res = refused(i18n.of_address("fr"), status);
            assert_eq!(res.status(), status);
            assert_eq!(res.headers().get(RETRY_AFTER).and_then(|v| v.to_str().ok()), retry, "{status}");
            assert_eq!(res.headers()[CACHE_CONTROL], "no-store");
        }
        Ok(())
    }
}
