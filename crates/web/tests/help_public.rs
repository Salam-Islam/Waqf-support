//! P4-T2a : le centre d'aide public par HTTP. Surtout ce que le public ne doit pas voir. Données inventées.

use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::Response;
use domain::{AgentId, Timestamp, limits};
use futures_util::StreamExt;
use sqlx::PgPool;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, HelpCenter, IpHashKey, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_798_000_000_000_000;
const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000b";
const FRENCH: &str = "0190a8f0-0000-7000-8000-0000000000f1";
const ARABIC: &str = "0190a8f0-0000-7000-8000-0000000000a1";
const IMAGE: &str = "0190a8f0-0000-7000-8000-0000000000e1";
const PAGE: &str = "/fr/ecran/veille";

fn app(pool: &PgPool, help: HelpCenter) -> R<Router> {
    Ok(app_at(pool, help)?.0)
}

/// La même, avec son horloge.
fn app_at(pool: &PgPool, help: HelpCenter) -> R<(Router, Arc<FakeClock>)> {
    let settings = Settings {
        public_origin: PublicOrigin::parse(ORIGIN)?,
        client_ip: ClientIpSource::parse("proxy", &PublicOrigin::parse(ORIGIN)?)?,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: domain::response::AllowedLinks::default(),
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    };
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok((web::router_with_help(settings, pool.clone(), clock.clone(), help)?, clock))
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
    fn html(&self) -> R<&str> {
        Ok(std::str::from_utf8(&self.body)?)
    }
}

async fn get(app: &Router, uri: &str, extra: &[(&str, &str)]) -> R<Reply> {
    let mut req = Request::get(uri).header("x-waqf-client-ip", "192.0.2.1");
    for (name, value) in extra {
        req = req.header(*name, *value);
    }
    let (parts, body) = app.clone().oneshot(req.body(Body::empty())?).await?.into_parts();
    Ok(Reply { status: parts.status, headers: parts.headers, body: read(body).await? })
}

/// Le corps, morceau par morceau : comme sur une connexion, un morceau lu est rendu avant de demander le suivant.
async fn read(body: Body) -> R<Vec<u8>> {
    let (mut stream, mut all) = (body.into_data_stream(), Vec::new());
    while let Some(bytes) = stream.next().await {
        all.extend_from_slice(&bytes?);
    }
    Ok(all)
}

/// Un article et sa version `number`, mise en ligne. `source` : version de l'original pour une traduction.
async fn publish(
    pool: &PgPool,
    id: &str,
    place: (&str, &str),
    text: (&str, &str),
    number: i32,
    source: Option<i32>,
) -> R {
    let (title, body) = text;
    sqlx::query(
        "INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, source_version, author_id, updated_at)
         SELECT $1::uuid, (SELECT id FROM kb_collections), CASE WHEN $6::int IS NULL THEN $1::uuid ELSE $7::uuid END,
                $2, $3, $4, $5, $6, $8::uuid, now() ON CONFLICT (id) DO NOTHING",
    )
    .bind(id)
    .bind(place.0)
    .bind(place.1)
    .bind(title)
    .bind(body)
    .bind(source)
    .bind(FRENCH)
    .bind(AGENT)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO article_versions (article_id, number, title, body_md, source_version, author_id, created_at,
                                       products, platforms, app_version_range, authority)
         VALUES ($1::uuid, $2, $3, $4, $5, $6::uuid, '2026-12-23T23:30:00Z', '{tv}', '{android}', '>=6.2,<7', 'official')",
    )
    .bind(id)
    .bind(number)
    .bind(title)
    .bind(body)
    .bind(source)
    .bind(AGENT)
    .execute(pool)
    .await?;
    sqlx::query("UPDATE articles SET status = 'published', live_version = $2 WHERE id = $1::uuid")
        .bind(id)
        .bind(number)
        .execute(pool)
        .await?;
    Ok(())
}

async fn seed(pool: &PgPool) -> R {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'z@example.org', 'Zaynab', 'agent')",
    )
    .bind(AGENT)
    .execute(pool)
    .await?;
    sqlx::query(r#"INSERT INTO kb_collections (slug, titles) VALUES ('ecran', '{"fr":"L’écran","ar":"الشاشة"}')"#)
        .execute(pool)
        .await?;
    publish(
        pool,
        FRENCH,
        ("fr", "veille"),
        ("L'écran <s'éteint>", "Un \"mot\" & <b>deux</b>.\n\n## Régler\n\nFin."),
        1,
        None,
    )
    .await
}

async fn sql(pool: &PgPool, query: &'static str) -> R {
    sqlx::query(query).execute(pool).await?;
    Ok(())
}

/// Éteint (le défaut) : la même réponse que n'importe quelle adresse absente.
#[tokio::test]
async fn ac_p4_t2_off_answers_nothing() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app(&pool, HelpCenter::default())?;
    for uri in [PAGE, "/fr/ecran/inconnu", "/ZZZZ/a/b", "/fr/ecran/%FF"] {
        let reply = get(&app, uri, &[]).await?;
        assert_eq!((reply.status, reply.body.len()), (StatusCode::NOT_FOUND, 0), "{uri}");
        assert_eq!(reply.header("x-robots-tag"), None, "{uri}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p4_t2_article_page_is_complete_and_escaped() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app(&pool, HelpCenter::Public)?;
    let reply = get(&app, PAGE, &[("host", "evil.example"), ("accept-language", "ar")]).await?;
    let html = reply.html()?;
    assert_eq!(reply.status, StatusCode::OK, "{html}");
    for expected in [
        r#"<html lang="fr" dir="ltr">"#,
        "<h1>L&#39;écran &#60;s&#39;éteint&#62;</h1>",
        r#"<link rel="canonical" href="https://support.example.org/fr/ecran/veille">"#,
        r#"<link rel="alternate" hreflang="fr" href="https://support.example.org/fr/ecran/veille">"#,
        r#"<link rel="alternate" hreflang="x-default" href="https://support.example.org/fr/ecran/veille">"#,
        r#"<meta name="description" content="Un &#34;mot&#34; &#38; deux. Fin.">"#,
        "<bdi>L’écran</bdi>",
        "Mis à jour le 23 décembre 2026",
        r#"<time datetime="2026-12-23">"#,
        "Information officielle",
        "<bdi>tv, android</bdi>",
        "À partir de la version 6.2",
        "Avant la version 7",
        r#"<h2 id="s-régler">Régler</h2>"#,
    ] {
        assert!(html.contains(expected), "{expected} : {html}");
    }
    assert_eq!(html.matches("<h1").count(), 1);
    // Ni nom ni identifiant d'agent, ni outil de l'équipe, ni jeton, ni script qui s'exécute, ni autre origine.
    for absent in [
        "Zaynab",
        AGENT,
        FRENCH,
        "csrf",
        "/login",
        "/inbox",
        ".js",
        "waqf.css",
        "evil.example",
        "noindex",
        "Langues de cette page",
        "en retard",
        "style=",
    ] {
        assert!(!html.contains(absent), "{absent} : {html}");
    }
    assert_eq!(html.matches("<form").count(), 1, "le seul formulaire : l'avis (P4-T2c)");
    assert_eq!(html.matches("<script").count(), 1);
    let json = html.split(r#"<script type="application/ld+json">"#).nth(1).and_then(|s| s.split("</script>").next());
    let json: serde_json::Value = serde_json::from_str(json.ok_or("données structurées")?)?;
    assert_eq!(json["@type"], "Article");
    assert_eq!(json["headline"], "L'écran <s'éteint>");
    assert_eq!(json["inLanguage"], "fr");
    assert_eq!(json["dateModified"], "2026-12-23");
    assert_eq!(json["mainEntityOfPage"], "https://support.example.org/fr/ecran/veille");
    // Aucun cookie ; en cache cinq minutes ; relisible par son ETag ; en-têtes de sécurité de tout l'outil.
    assert_eq!((reply.header("set-cookie"), reply.header("x-robots-tag")), (None, None));
    assert_eq!(reply.header("cache-control"), Some("public, max-age=300"));
    assert!(reply.header("content-security-policy").is_some_and(|csp| csp.contains("script-src 'self'")));
    let tag = reply.header("etag").ok_or("etag")?;
    let again = get(&app, PAGE, &[("if-none-match", tag)]).await?;
    assert_eq!((again.status, again.body.len()), (StatusCode::NOT_MODIFIED, 0));
    // Un cookie, même de session, ne change rien à la page.
    let with_cookie = get(&app, PAGE, &[("cookie", "__Host-sid=x; __Host-waqf-lang=ar")]).await?;
    assert_eq!(with_cookie.body, reply.body);
    // La feuille de style de la page est servie sous son empreinte (`ac_p4_t2_stylesheet_small_and_on_tokens`).
    sql(
        &pool,
        "UPDATE article_versions SET app_version_range = NULL, products = '{}', platforms = '{}', authority = 'team'",
    )
    .await?;
    let plain = get(&app, PAGE, &[]).await?;
    let html = plain.html()?;
    assert!(html.contains("Rédigé par l&#39;équipe du support"), "{html}");
    for absent in ["Information officielle", "Concerne", "version"] {
        assert!(!html.contains(absent), "{absent} : {html}");
    }
    assert_ne!(plain.header("etag"), reply.header("etag"));
    Ok(())
}

/// Traduction arabe : sens, liens entre langues, note de retard ; elle reste en ligne si l'original est retiré.
#[tokio::test]
async fn ac_p4_t2_arabic_page_and_language_links() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    publish(&pool, ARABIC, ("ar", "sukun"), ("سكون الشاشة", "نص"), 1, Some(1)).await?;
    let app = app(&pool, HelpCenter::Public)?;
    let arabic = get(&app, "/ar/ecran/sukun", &[]).await?;
    let html = arabic.html()?;
    for expected in [
        r#"<html lang="ar" dir="rtl">"#,
        r#"<link rel="canonical" href="https://support.example.org/ar/ecran/sukun">"#,
        r#"<link rel="alternate" hreflang="fr" href="https://support.example.org/fr/ecran/veille">"#,
        r#"<link rel="alternate" hreflang="ar" href="https://support.example.org/ar/ecran/sukun">"#,
        r#"<link rel="alternate" hreflang="x-default" href="https://support.example.org/fr/ecran/veille">"#,
        r#"<a href="/fr/ecran/veille" lang="fr" hreflang="fr" dir="ltr">Français</a>"#,
        r#"<a href="/ar/ecran/sukun" lang="ar" hreflang="ar" dir="rtl" aria-current="page">العربية</a>"#,
        "<bdi>الشاشة</bdi>",
        "آخر تحديث: 23 ديسمبر 2026",
    ] {
        assert!(html.contains(expected), "{expected} : {html}");
    }
    let late = "قد تكون هذه الترجمة أقدم";
    assert!(!html.contains(late), "{html}");
    publish(&pool, FRENCH, ("fr", "veille"), ("Autre", "autre"), 2, None).await?;
    assert!(get(&app, "/ar/ecran/sukun", &[]).await?.html()?.contains(late));
    sql(&pool, "UPDATE articles SET live_version = NULL, status = 'draft' WHERE locale = 'fr'").await?;
    let alone = get(&app, "/ar/ecran/sukun", &[]).await?;
    assert_eq!(alone.status, StatusCode::OK);
    assert!(
        !alone.html()?.contains("x-default") && !alone.html()?.contains("/fr/"),
        "l'original retiré n'est pas cité"
    );
    Ok(())
}

/// Une langue où l'outil n'est pas traduit : l'article dans sa langue, les mots autour en anglais, et ils le disent.
#[tokio::test]
async fn ac_p4_t2_language_without_interface() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    publish(&pool, ARABIC, ("fa", "saat"), ("ساعت", "متن"), 1, Some(1)).await?;
    let reply = get(&app(&pool, HelpCenter::Public)?, "/fa/ecran/saat", &[]).await?;
    let html = reply.html()?;
    for expected in [
        r#"<html lang="fa" dir="rtl">"#,
        r#"<ul class="infos" role="list" lang="en" dir="ltr">"#,
        "Updated 23 December 2026",
        r#"dir="rtl" aria-current="page">fa</a>"#,
        r#"<li lang="fr"><a href="/fa/ecran"><bdi>L’écran</bdi></a></li>"#,
        r##"<a class="saut" href="#main" lang="en" dir="ltr">Skip"##,
        r#"<p class="marque" lang="en" dir="ltr">"#,
        r#"<nav aria-label="You are here" lang="en">"#,
        r#"<nav aria-label="Languages of this page" lang="en">"#,
        r#"<li lang="en" dir="ltr"><a href="/fa">Help centre</a></li>"#,
    ] {
        assert!(html.contains(expected), "{expected} : {html}");
    }
    let app = app(&pool, HelpCenter::Public)?;
    let home = get(&app, "/fa", &[]).await?;
    for expected in [r#"<html lang="fa" dir="rtl">"#, r#"<title lang="en" dir="ltr">"#, r#"<h1 lang="en" dir="ltr">"#] {
        assert!(home.html()?.contains(expected), "{expected} : {}", home.html()?);
    }
    let shelf = get(&app, "/fa/ecran", &[]).await?;
    for expected in [r#"<nav aria-label="You are here" lang="en">"#, r#"<li lang="en" dir="ltr"><a href="/fa">"#] {
        assert!(shelf.html()?.contains(expected), "{expected} : {}", shelf.html()?);
    }
    Ok(())
}

/// La page « introuvable » mène au centre d'aide : à l'accueil de sa langue s'il existe, et à celui des autres langues en ligne ;
/// jamais à une page qui n'existe pas. Un mot court qui n'est la langue de rien n'est pas une adresse du centre d'aide.
#[tokio::test]
async fn ac_p1_t22_missing_help_page_leads_to_the_help_center() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let (app, clock) = app_at(&pool, HelpCenter::Public)?;
    let kept = limits::HELP_LISTS_KEPT;
    let home = r#"<a href="/fr">Aller au centre d&#39;aide</a>"#;
    for uri in ["/fr/ecran/inconnu", "/fr/ecran/VEILLE", "/fr/inconnue"] {
        let html = get(&app, uri, &[]).await?;
        assert!(html.html()?.contains(home) && !html.html()?.contains("hreflang"), "{uri} : {}", html.html()?);
    }
    // Pas d'article en arabe : le lien mène au français, écrit dans sa langue.
    let french = r#"<a href="/fr" lang="fr" hreflang="fr" dir="ltr">Français</a>"#;
    for uri in ["/ar", "/ar/ecran/x"] {
        let html = get(&app, uri, &[]).await?;
        assert_eq!(html.status, StatusCode::NOT_FOUND, "{uri}");
        assert!(html.html()?.contains(french) && !html.html()?.contains(r#"href="/ar""#), "{uri} : {}", html.html()?);
    }
    for uri in ["/zz", "/faq", "/app/x", "/zz/ecran/x"] {
        let reply = get(&app, uri, &[]).await?;
        assert_eq!((reply.status, reply.body.len()), (StatusCode::NOT_FOUND, 0), "{uri}");
    }
    // Une langue hors de la liste de l'outil, mais avec un article en ligne, garde la page du centre d'aide.
    publish(&pool, ARABIC, ("fa", "saat"), ("ساعت", "متن"), 1, Some(1)).await?;
    // Les langues sont gardées un moment : une page introuvable ne lit pas la base à chaque fois.
    clock.advance(kept - Duration::from_millis(1))?;
    assert_eq!(get(&app, "/fa/ecran/x", &[]).await?.body.len(), 0);
    clock.advance(Duration::from_millis(1))?;
    let html = get(&app, "/fa/ecran/x", &[]).await?;
    assert!(html.html()?.contains(r#"<a href="/fa">Go to the help centre</a>"#), "{}", html.html()?);
    assert!(html.html()?.contains(french), "{}", html.html()?);
    // Plus aucun article en ligne : aucun lien.
    sql(&pool, "UPDATE articles SET live_version = NULL, status = 'draft'").await?;
    clock.advance(kept)?;
    let html = get(&app, "/fr/ecran/inconnu", &[]).await?;
    assert_eq!(html.status, StatusCode::NOT_FOUND);
    assert!(!html.html()?.contains(r#"<a href="/"#), "{}", html.html()?);
    Ok(())
}

/// Une seule borne de version : l'autre ne s'affiche pas.
#[tokio::test]
async fn ac_p4_t2_one_sided_version_ranges() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app(&pool, HelpCenter::Public)?;
    let (since, before) = ("À partir de la version 6.2", "Avant la version 7");
    for (range, shown, hidden) in [(">=6.2", since, "Avant la version"), ("<7", before, "À partir de la version")] {
        sqlx::query("UPDATE article_versions SET app_version_range = $1").bind(range).execute(&pool).await?;
        let page = get(&app, PAGE, &[]).await?;
        assert!(page.html()?.contains(shown) && !page.html()?.contains(hidden), "{range} : {}", page.html()?);
    }
    Ok(())
}

/// Brouillon, archivé, hors période, inconnu, adresse mal écrite : exactement la même réponse, et rien du brouillon.
#[tokio::test]
async fn ac_p4_t2_hidden_and_unknown_answer_the_same() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app(&pool, HelpCenter::Public)?;
    assert_eq!(get(&app, PAGE, &[]).await?.status, StatusCode::OK, "rendu gardé en mémoire");
    let unknown = get(&app, "/fr/ecran/inconnu", &[]).await?;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    assert_eq!(unknown.header("cache-control"), Some("no-store"));
    let html = unknown.html()?;
    assert!(html.contains(r#"<html lang="fr" dir="ltr">"#) && html.contains("<h1>Page introuvable</h1>"), "{html}");
    assert!(html.contains("noindex") && !html.contains("canonical") && !html.contains("<script"), "{html}");
    let unknown_body = unknown.body.clone();
    for uri in ["/fr/autre/veille", "/fr/ecran/VEILLE", "/fr/ecran/..veille", "/fr/%3Cb%3E/veille"] {
        let reply = get(&app, uri, &[]).await?;
        assert_eq!((reply.status, &reply.body), (StatusCode::NOT_FOUND, &unknown_body), "{uri}");
    }
    for hidden in [
        "UPDATE articles SET live_version = NULL, status = 'draft', title = 'SECRET', body_md = 'SECRET'",
        "UPDATE articles SET status = 'review'",
        "UPDATE articles SET status = 'archived'",
        "UPDATE articles SET status = 'published', live_version = 1",
    ] {
        sql(&pool, hidden).await?;
        if hidden.ends_with("live_version = 1") {
            sql(&pool, "UPDATE article_versions SET valid_until = '2020-01-01Z'").await?;
        }
        // L'inconnue relue au même moment : sans article en ligne, la page n'a plus de lien vers l'accueil.
        let unknown_body = get(&app, "/fr/ecran/inconnu", &[]).await?.body;
        let reply = get(&app, PAGE, &[]).await?;
        assert_eq!((reply.status, &reply.body), (StatusCode::NOT_FOUND, &unknown_body), "{hidden}");
        assert!(!reply.html()?.contains("SECRET"), "{hidden}");
    }
    // Une langue que l'outil ne traduit pas : la page en anglais ; l'arabe en arabe.
    for (uri, tag) in
        [("/ar/ecran/x", r#"<html lang="ar" dir="rtl">"#), ("/tr/ecran/x", r#"<html lang="en" dir="ltr">"#)]
    {
        let reply = get(&app, uri, &[]).await?;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "{uri}");
        assert!(reply.html()?.contains(tag), "{uri} : {}", reply.html()?);
    }
    // Ce qui n'est pas une langue, ou une adresse illisible : le 404 vide de l'outil, que `missing_page` habille pour un
    // navigateur (AC-NAV-4).
    for uri in ["/FR/ecran/veille", "/fr-FR/ecran/veille", "/toolong/ecran/x", "/fr/ecran/%FF"] {
        let reply = get(&app, uri, &[]).await?;
        assert_eq!((reply.status, reply.body.len()), (StatusCode::NOT_FOUND, 0), "{uri}");
    }
    Ok(())
}

/// `preview` : la même page, interdite aux moteurs de recherche par l'en-tête et par la balise.
#[tokio::test]
async fn ac_p4_t2_preview_not_indexed() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app(&pool, HelpCenter::Preview)?;
    for (uri, status) in [(PAGE, StatusCode::OK), ("/fr/ecran/x", StatusCode::NOT_FOUND)] {
        let reply = get(&app, uri, &[]).await?;
        assert_eq!((reply.status, reply.header("x-robots-tag")), (status, Some("noindex, nofollow")), "{uri}");
        assert!(reply.html()?.contains(r#"<meta name="robots" content="noindex, nofollow">"#), "{uri}");
    }
    Ok(())
}

/// Aucune adresse de l'outil n'est cachée par une langue : allumer le centre d'aide ne change la réponse d'aucune route.
#[tokio::test]
async fn ac_p4_t2_tool_routes_keep_priority() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let (off, on) = (app(&pool, HelpCenter::Off)?, app(&pool, HelpCenter::Public)?);
    let source = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs"))?;
    let paths: Vec<String> = source
        .split(".route(")
        .skip(1)
        .filter_map(|r| r.trim_start().strip_prefix('"')?.split('"').next())
        .filter(|path| !path.starts_with("/{lang}") && *path != "/sitemap.xml")
        .map(|path| path.replace("{number}", "WS-1").replace(['{', '}'], ""))
        .collect();
    assert!(paths.len() > 60 && paths.iter().any(|p| p == "/c/WS-1/history"), "{paths:?}");
    for path in &paths {
        let (before, after) = (get(&off, path, &[]).await?, get(&on, path, &[]).await?);
        assert_eq!((before.status, before.header("location")), (after.status, after.header("location")), "{path}");
        assert!(!after.html()?.contains("waqf-aide.css"), "{path}");
    }
    // Une langue tient en 2 ou 3 lettres : aucun article ne peut se ranger sous `/c/…`.
    assert!(domain::Locale::parse("c").is_err());
    Ok(())
}

/// P4-T2d : l'accueil et une collection se décrivent aux moteurs de recherche, comme un article.
#[tokio::test]
async fn ac_p4_t2d_lists_describe_themselves() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let (on, _) = app_at(&pool, HelpCenter::Public)?;
    for (uri, described) in [
        ("/fr", "Les réponses de l&#39;équipe aux questions les plus fréquentes."),
        ("/fr/ecran", "Les réponses de l&#39;équipe sur ce sujet : L’écran."),
    ] {
        let page = get(&on, uri, &[]).await?;
        let html = page.html()?;
        assert!(html.contains(&format!(r#"<meta name="description" content="{described}">"#)), "{html}");
        assert_eq!(html.matches(r#"name="description""#).count(), 1);
    }
    Ok(())
}

/// Accueil et collection : les articles en ligne dans cette langue, et rien d'autre ; vide, la page n'existe pas.
#[tokio::test]
async fn ac_p4_t2_lists_only_live_articles() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let (on, clock) = app_at(&pool, HelpCenter::Public)?;
    let home = get(&on, "/fr", &[]).await?;
    let html = home.html()?;
    for expected in [
        r#"<html lang="fr" dir="ltr">"#,
        r#"<title lang="fr" dir="ltr">Toutes les réponses | Centre d&#39;aide</title>"#,
        r#"<link rel="canonical" href="https://support.example.org/fr">"#,
        r#"<h1 lang="fr" dir="ltr">Centre d&#39;aide</h1>"#,
        r#"<h2 lang="fr"><a href="/fr/ecran"><bdi>L’écran</bdi></a></h2>"#,
        r#"<li><a href="/fr/ecran/veille">L&#39;écran &#60;s&#39;éteint&#62;</a></li>"#,
    ] {
        assert!(html.contains(expected), "{expected} : {html}");
    }
    assert!(!html.contains("Langues de cette page") && !html.contains("<script"), "{html}");
    // L'accueil porte les bulletins (P4-T4b) : gardé 30 s par le navigateur, et non 5 minutes.
    assert_eq!((home.header("set-cookie"), home.header("cache-control")), (None, Some("public, max-age=30")));
    let tag = home.header("etag").ok_or("etag")?;
    assert_eq!(get(&on, "/fr", &[("if-none-match", tag)]).await?.status, StatusCode::NOT_MODIFIED);

    publish(&pool, ARABIC, ("ar", "sukun"), ("سكون", "نص"), 1, Some(1)).await?;
    let shelf = get(&on, "/ar/ecran", &[]).await?;
    let html = shelf.html()?;
    for expected in [
        r#"<html lang="ar" dir="rtl">"#,
        "<title>الشاشة | مركز المساعدة</title>",
        r#"<h1 lang="ar"><bdi>الشاشة</bdi></h1>"#,
        r#"<li lang="ar" dir="rtl"><a href="/ar">مركز المساعدة</a></li>"#,
        r#"<link rel="canonical" href="https://support.example.org/ar/ecran">"#,
        r#"<link rel="alternate" hreflang="fr" href="https://support.example.org/fr/ecran">"#,
        r#"<a href="/fr/ecran" lang="fr" hreflang="fr" dir="ltr">Français</a>"#,
        r#"<li><a href="/ar/ecran/sukun">سكون</a></li>"#,
    ] {
        assert!(html.contains(expected), "{expected} : {html}");
    }
    assert!(!html.contains("éteint"), "le titre d'une autre langue : {html}");
    assert_eq!(html.matches("<h1").count(), 1);
    // Le fil d'Ariane d'un article y mène.
    let article = get(&on, "/ar/ecran/sukun", &[]).await?;
    for link in [r#"<a href="/ar">"#, r#"<a href="/ar/ecran">"#] {
        assert!(article.html()?.contains(link), "{link}");
    }

    sql(&pool, "UPDATE articles SET live_version = NULL, status = 'draft', title = 'SECRET' WHERE locale = 'fr'")
        .await?;
    clock.advance(limits::HELP_LISTS_KEPT)?;
    let unknown = get(&on, "/fr/ecran/inconnu", &[]).await?.body;
    for uri in ["/fr", "/fr/ecran", "/fr/autre", "/fr/ECRAN"] {
        let reply = get(&on, uri, &[]).await?;
        assert_eq!((reply.status, &reply.body), (StatusCode::NOT_FOUND, &unknown), "{uri}");
    }
    for uri in ["/FR", "/toolong", "/%FF", "/de/%FF", "/favicon.ico"] {
        assert_eq!(get(&on, uri, &[]).await?.status, StatusCode::NOT_FOUND, "{uri}");
    }
    let preview = get(&app(&pool, HelpCenter::Preview)?, "/ar", &[]).await?;
    assert!(preview.html()?.contains(r#"content="noindex, nofollow""#) && preview.header("x-robots-tag").is_some());
    for uri in ["/ar", "/ar/ecran"] {
        let off = get(&app(&pool, HelpCenter::Off)?, uri, &[]).await?;
        assert_eq!((off.status, off.body.len()), (StatusCode::NOT_FOUND, 0), "{uri}");
    }
    Ok(())
}

/// Au-delà de la limite par IP : 429 lisible ; une autre IP n'est pas touchée ; sans IP sûre, 400.
#[tokio::test]
async fn ac_p4_t2_pages_limited_per_ip() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app(&pool, HelpCenter::Public)?;
    for _ in 0..limits::HELP_PAGES_MAX_PER_IP {
        assert_eq!(get(&app, "/fr/a/A", &[]).await?.status, StatusCode::NOT_FOUND);
    }
    let limited = get(&app, PAGE, &[]).await?;
    assert_eq!((limited.status, limited.header("retry-after")), (StatusCode::TOO_MANY_REQUESTS, Some("60")));
    assert!(limited.html()?.contains("Page indisponible pour le moment"), "{}", limited.html()?);
    let other = Request::get(PAGE).header("x-waqf-client-ip", "192.0.2.2").body(Body::empty())?;
    assert_eq!(app.clone().oneshot(other).await?.status(), StatusCode::OK);
    let unknown = Request::get(PAGE).body(Body::empty())?;
    assert_eq!(app.clone().oneshot(unknown).await?.status(), StatusCode::BAD_REQUEST);
    Ok(())
}

/// Une limite de plus par réseau : changer d'adresse dans le même réseau ne la contourne pas.
#[tokio::test]
async fn ac_p4_t2_limited_per_network() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app(&pool, HelpCenter::Public)?;
    let ask = async |uri: &str, ip: String| -> R<StatusCode> {
        let req = Request::get(uri).header("x-waqf-client-ip", ip).body(Body::empty())?;
        Ok(app.clone().oneshot(req).await?.status())
    };
    for host in 0..limits::HELP_PAGES_MAX_PER_PREFIX / limits::HELP_PAGES_MAX_PER_IP {
        for _ in 0..limits::HELP_PAGES_MAX_PER_IP {
            assert_eq!(ask("/fr/a/A", format!("198.51.100.{host}")).await?, StatusCode::NOT_FOUND);
        }
    }
    assert_eq!(ask(PAGE, "198.51.100.200".to_owned()).await?, StatusCode::TOO_MANY_REQUESTS, "même réseau");
    assert_eq!(ask(PAGE, "203.0.113.1".to_owned()).await?, StatusCode::OK, "autre réseau");
    let image = format!("/media/{IMAGE}");
    assert_eq!(ask(&image, "198.51.100.200".to_owned()).await?, StatusCode::NOT_FOUND, "les images comptent à part");
    Ok(())
}

const ADDRESSES: [&str; 6] =
    ["/fr", "/fr/ecran", PAGE, "/media/0190a8f0-0000-7000-8000-0000000000e1", "/fr/search?q=mot", "/sitemap.xml"];

/// Une base arrêtée est une panne, jamais une page vide ni introuvable, et rien n'en est gardé.
#[tokio::test]
async fn ac_p4_t2_database_down_is_an_error() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app(&pool, HelpCenter::Public)?;
    pool.close().await;
    for uri in ADDRESSES {
        let reply = get(&app, uri, &[]).await?;
        assert!(reply.status.is_server_error(), "{uri} : {}", reply.status);
        assert_eq!(reply.header("cache-control"), Some("no-store"), "{uri}");
    }
    Ok(())
}

/// Aucune connexion libre à temps : 503, et quand revenir. L'aperçu d'un brouillon aussi, centre d'aide éteint.
#[tokio::test]
async fn ac_p4_t2_busy_database_says_when_to_come_back() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let cookie = session(&pool).await?;
    let one = sqlx::postgres::PgPoolOptions::new().max_connections(1);
    let one = one.acquire_timeout(std::time::Duration::from_millis(50));
    let one = one.connect_with(pool.connect_options().as_ref().clone()).await?;
    let _taken = one.acquire().await?;
    let (on, off) = (app(&one, HelpCenter::Public)?, app(&one, HelpCenter::Off)?);
    for (app, uri) in ADDRESSES.map(|uri| (&on, uri)).into_iter().chain([(&off, ADDRESSES[3])]) {
        let reply = get(app, uri, &[("cookie", &cookie)]).await?;
        assert_eq!(
            (reply.status, reply.header("retry-after"), reply.header("cache-control")),
            (StatusCode::SERVICE_UNAVAILABLE, Some("60"), Some("no-store")),
            "{uri}"
        );
    }
    Ok(())
}

/// Le public n'occupe que `HELP_READS_MAX` connexions, même si la base tarde : le reste va à l'équipe.
#[tokio::test]
async fn ac_p4_t2_public_reads_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let connections = u32::try_from(limits::HELP_READS_MAX + 3)?;
    let wide = sqlx::postgres::PgPoolOptions::new().max_connections(connections);
    let wide = wide.connect_with(pool.connect_options().as_ref().clone()).await?;
    let app = app(&wide, HelpCenter::Public)?;
    let mut lock = pool.begin().await?;
    sqlx::query("LOCK TABLE articles IN ACCESS EXCLUSIVE MODE").execute(&mut *lock).await?;
    let mut waiting = Vec::new();
    for _ in 0..limits::HELP_READS_MAX {
        let app = app.clone();
        waiting
            .push(tokio::spawn(async move { get(&app, PAGE, &[]).await.map(|r| r.status).map_err(|e| e.to_string()) }));
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let patience = limits::HELP_PLACE_WAIT + std::time::Duration::from_secs(5);
    // Ensemble : les lectures admises sont coupées après `HELP_READ_TIMEOUT`.
    let asked = futures_util::future::join_all(ADDRESSES.map(|uri| get(&app, uri, &[])));
    for (uri, refused) in ADDRESSES.into_iter().zip(tokio::time::timeout(patience, asked).await?) {
        let refused = refused?;
        assert_eq!(
            (refused.status, refused.header("retry-after")),
            (StatusCode::SERVICE_UNAVAILABLE, Some("60")),
            "{uri}"
        );
    }
    assert!(wide.size() - u32::try_from(wide.num_idle())? <= u32::try_from(limits::HELP_READS_MAX)?);
    lock.rollback().await?;
    for one in waiting {
        assert_eq!(one.await??, StatusCode::OK, "les lectures admises finissent");
    }
    assert_eq!(get(&app, PAGE, &[]).await?.status, StatusCode::OK, "les places sont rendues");
    Ok(())
}

async fn seed_image(pool: &PgPool, png: &[u8]) -> R {
    sqlx::query(
        "INSERT INTO article_images (id, state, png, width, height, author_id, created_at, settled_at)
         VALUES ($1::uuid, 'ready', $2, 1, 1, $3::uuid, now(), now())",
    )
    .bind(IMAGE)
    .bind(png)
    .bind(AGENT)
    .execute(pool)
    .await?;
    Ok(())
}

/// Image qu'aucune version ne cite.
const DRAFT: &str = "0190a8f0-0000-7000-8000-0000000000e2";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nimage";

/// Cookie de session de l'agent, avec ou sans le droit d'écrire le centre d'aide (D13).
async fn session(pool: &PgPool) -> R<String> {
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    store::sessions::create(&mut tx, &hash, AgentId::parse(AGENT)?, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok(format!("__Host-sid={}", token.as_str()))
}

/// L'image d'une page en ligne est servie à tous, enfermée et peu gardée ; elle disparaît avec la page.
#[tokio::test]
async fn ac_p4_t2_image_public_only_with_its_page() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    seed_image(&pool, PNG).await?;
    let uri = format!("/media/{IMAGE}");
    let public = app(&pool, HelpCenter::Public)?;
    let hidden = get(&public, &uri, &[]).await?;
    assert_eq!((hidden.status, hidden.header("cache-control")), (StatusCode::NOT_FOUND, Some("no-store")));
    sqlx::query("INSERT INTO article_version_images (article_id, number, image_id) VALUES ($1::uuid, 1, $2::uuid)")
        .bind(FRENCH)
        .bind(IMAGE)
        .execute(&pool)
        .await?;
    let shown = get(&public, &uri, &[]).await?;
    assert_eq!((shown.status, shown.body.as_slice()), (StatusCode::OK, PNG));
    for (name, value) in [
        ("content-type", "image/png"),
        ("content-disposition", "inline"),
        ("content-security-policy", "sandbox; default-src 'none'; frame-ancestors 'none'"),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        ("cache-control", "public, max-age=300"),
    ] {
        assert_eq!(shown.header(name), Some(value), "{name}");
    }
    assert_eq!((shown.header("x-robots-tag"), shown.header("set-cookie")), (None, None));
    let tag = shown.header("etag").ok_or("etag")?;
    assert_eq!(get(&public, &uri, &[("if-none-match", tag)]).await?.status, StatusCode::NOT_MODIFIED);
    let preview = get(&app(&pool, HelpCenter::Preview)?, &uri, &[]).await?;
    assert_eq!((preview.status, preview.header("x-robots-tag")), (StatusCode::OK, Some("noindex, nofollow")));
    assert_eq!(get(&app(&pool, HelpCenter::Off)?, &uri, &[]).await?.status, StatusCode::NOT_FOUND, "éteint");
    for odd in [uri.to_uppercase().replace("/MEDIA/", "/media/"), "/media/x".to_owned(), "/media/%FF".to_owned()] {
        assert_eq!(get(&public, &odd, &[]).await?.status, StatusCode::NOT_FOUND, "{odd}");
    }
    sql(&pool, "UPDATE articles SET live_version = NULL, status = 'draft'").await?;
    assert_eq!(get(&public, &uri, &[("if-none-match", tag)]).await?.status, StatusCode::NOT_FOUND, "dépubliée");
    Ok(())
}

/// Un navigateur qui a déjà l'image ne la fait pas relire : 304 même si la copie rangée n'est plus servable.
#[tokio::test]
async fn ac_p4_t2_known_image_not_read_again() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    seed_image(&pool, b"<svg>").await?;
    let uri = format!("/media/{IMAGE}");
    let tag = format!("\"{IMAGE}\"");
    let app = app(&pool, HelpCenter::Preview)?;
    assert_eq!(get(&app, &uri, &[("if-none-match", &tag)]).await?.status, StatusCode::NOT_FOUND, "pas en ligne");
    sql(&pool, "INSERT INTO article_version_images SELECT v.article_id, v.number, i.id FROM article_versions v, article_images i").await?;
    let known = get(&app, &uri, &[("if-none-match", &tag)]).await?;
    assert_eq!((known.status, known.body.len()), (StatusCode::NOT_MODIFIED, 0));
    assert_eq!((known.header("etag"), known.header("x-robots-tag")), (Some(tag.as_str()), Some("noindex, nofollow")));
    Ok(())
}

/// Une image tient sa place jusqu'à la fin de son envoi : `HELP_IMAGES_SENT_MAX_PER_PREFIX` pour un réseau, toutes
/// adresses comprises, `HELP_IMAGES_SENT_MAX` en tout. L'aperçu d'un brouillon a ses propres places. Au-delà, 503.
#[tokio::test]
async fn ac_p4_t2b_image_places_per_network_and_for_the_team() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    seed_image(&pool, PNG).await?;
    let cookie = session(&pool).await?;
    sql(&pool, "INSERT INTO agent_grants (agent_id, grant_name, granted_at) SELECT id, 'kb_edit', now() FROM agents")
        .await?;
    sql(&pool, "INSERT INTO article_version_images SELECT v.article_id, v.number, i.id FROM article_versions v, article_images i").await?;
    let (shown, draft) = (format!("/media/{IMAGE}"), format!("/media/{DRAFT}"));
    sqlx::query(
        "INSERT INTO article_images (id, state, png, width, height, author_id, created_at, settled_at)
         VALUES ($1::uuid, 'ready', $2, 1, 1, $3::uuid, now(), now())",
    )
    .bind(DRAFT)
    .bind(PNG)
    .bind(AGENT)
    .execute(&pool)
    .await?;
    let (off, app) = (app(&pool, HelpCenter::Off)?, app(&pool, HelpCenter::Public)?);
    let ask_of = async |app: &Router, uri: &str, ip: String| -> R<Response> {
        let req = Request::get(uri).header("x-waqf-client-ip", ip).header("cookie", &cookie);
        Ok(app.clone().oneshot(req.body(Body::empty())?).await?)
    };
    let ask = async |uri: &str, ip: String| ask_of(&app, uri, ip).await;
    let refused = |res: &Response| {
        let header = |name: &str| res.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
        (res.status(), header("retry-after"), header("cache-control"))
    };
    let busy = (StatusCode::SERVICE_UNAVAILABLE, Some("60".to_owned()), Some("no-store".to_owned()));
    let mut sending = Vec::new();
    for host in 1..=limits::HELP_IMAGES_SENT_MAX_PER_PREFIX {
        sending.push(ask(&shown, format!("198.51.100.{host}")).await?);
    }
    assert_eq!(refused(&ask(&shown, "198.51.100.200".to_owned()).await?), busy, "réseau plein");
    for n in limits::HELP_IMAGES_SENT_MAX_PER_PREFIX..limits::HELP_IMAGES_SENT_MAX {
        sending.push(ask(&shown, format!("203.0.113.{n}")).await?);
    }
    assert!(sending.iter().all(|res| res.status() == StatusCode::OK));
    assert_eq!(refused(&ask(&shown, "192.0.2.9".to_owned()).await?), busy, "tout le public servi à la fois");
    let tag = format!("\"{IMAGE}\"");
    assert_eq!(get(&app, &shown, &[("if-none-match", &tag)]).await?.status, StatusCode::NOT_MODIFIED);
    assert_eq!(get(&app, PAGE, &[]).await?.status, StatusCode::OK, "les pages n'attendent pas les images");
    // L'équipe, depuis le réseau plein, garde ses places.
    let mut drafts = Vec::new();
    for _ in 0..limits::HELP_DRAFT_IMAGES_SENT_MAX {
        drafts.push(ask(&draft, "198.51.100.1".to_owned()).await?);
    }
    assert!(drafts.iter().all(|res| res.status() == StatusCode::OK));
    assert_eq!(refused(&ask(&draft, "198.51.100.1".to_owned()).await?), busy, "l'équipe aussi a une borne");
    // Une place rendue sert à la suivante.
    // Éteint, l'aperçu a la même borne.
    let mut previews = Vec::new();
    for _ in 0..limits::HELP_DRAFT_IMAGES_SENT_MAX {
        previews.push(ask_of(&off, &draft, "198.51.100.1".to_owned()).await?);
    }
    assert!(previews.iter().all(|res| res.status() == StatusCode::OK));
    assert_eq!(refused(&ask_of(&off, &draft, "198.51.100.1".to_owned()).await?), busy, "éteint");
    for (held, uri) in [(&mut sending, &shown), (&mut drafts, &draft)] {
        assert_eq!(read(held.remove(0).into_body()).await?, PNG);
        assert_eq!(ask(uri, "198.51.100.1".to_owned()).await?.status(), StatusCode::OK, "{uri}");
    }
    Ok(())
}

/// L'image d'un brouillon : pour une session avec D13 seulement, jamais gardée, même centre d'aide éteint.
#[tokio::test]
async fn ac_p4_t2_draft_image_for_editors_only() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    seed_image(&pool, PNG).await?;
    let uri = format!("/media/{IMAGE}");
    let cookie = session(&pool).await?;
    for help in [HelpCenter::Off, HelpCenter::Public] {
        let app = app(&pool, help)?;
        assert_eq!(get(&app, &uri, &[]).await?.status, StatusCode::NOT_FOUND, "sans session");
        assert_eq!(get(&app, &uri, &[("cookie", &cookie)]).await?.status, StatusCode::NOT_FOUND, "sans D13");
    }
    sql(&pool, "INSERT INTO agent_grants (agent_id, grant_name, granted_at) SELECT id, 'kb_edit', now() FROM agents")
        .await?;
    for help in [HelpCenter::Off, HelpCenter::Public] {
        let reply = get(&app(&pool, help)?, &uri, &[("cookie", &cookie)]).await?;
        assert_eq!((reply.status, reply.body.as_slice()), (StatusCode::OK, PNG), "{help:?}");
        assert_eq!(reply.header("cache-control"), Some("no-store"));
        assert_eq!(reply.header("content-type"), Some("image/png"));
        assert_eq!(reply.header("etag"), None);
    }
    Ok(())
}

/// Une copie rangée qui n'est pas un PNG ne part jamais ; les images ont leur propre limite par IP.
#[tokio::test]
async fn ac_p4_t2_image_checked_and_limited() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    seed_image(&pool, b"<svg>").await?;
    sql(&pool, "INSERT INTO article_version_images SELECT v.article_id, v.number, i.id FROM article_versions v, article_images i").await?;
    let app = app(&pool, HelpCenter::Public)?;
    let uri = format!("/media/{IMAGE}");
    let odd = get(&app, &uri, &[]).await?;
    assert_eq!((odd.status, odd.body.len(), odd.header("cache-control")), (StatusCode::NOT_FOUND, 0, Some("no-store")));
    for _ in 1..limits::HELP_IMAGES_MAX_PER_IP {
        get(&app, &uri, &[]).await?;
    }
    assert_eq!(get(&app, &uri, &[]).await?.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(get(&app, PAGE, &[]).await?.status, StatusCode::OK, "les pages comptent à part");
    Ok(())
}

/// Feuille des pages publiques : sous son empreinte, courte, sans adresse ni côté physique, et ses jetons sont ceux de
/// `docs/design/jetons.json`, en clair comme en sombre.
#[tokio::test]
async fn ac_p4_t2_stylesheet_small_and_on_tokens() -> R {
    use sha2::Digest;
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, HelpCenter::Public)?;
    let sheet = get(&app, "/static/waqf-aide.css", &[]).await?;
    assert_eq!((sheet.status, sheet.header("content-type")), (StatusCode::OK, Some("text/css; charset=utf-8")));
    let hash = data_encoding::BASE64.encode(&sha2::Sha384::digest(&sheet.body));
    let tag = format!(r#"<link rel="stylesheet" href="/static/waqf-aide.css" integrity="sha384-{hash}">"#);
    assert!(get(&app, "/fr/a/b", &[]).await?.html()?.contains(&tag), "{tag}");
    let css = sheet.html()?;
    assert!(css.len() < 8 * 1024, "{} octets", css.len());
    for forbidden in ["left", "right", "!important", "url(", "@import", "http", "letter-spacing", "box-shadow", "999px"]
    {
        assert!(!css.contains(forbidden), "{forbidden}");
    }
    let reference = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/design/jetons.json");
    let reference: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(reference)?)?;
    let blocks: Vec<&str> = css.split(":root {").skip(1).filter_map(|rest| rest.split('}').next()).collect();
    assert_eq!(blocks.len(), 2);
    for (theme, block) in ["clair", "sombre"].into_iter().zip(blocks) {
        let declared: Vec<(&str, &str)> =
            block.split(';').filter_map(|line| line.trim().strip_prefix("--")?.split_once(": ")).collect();
        assert!(declared.len() > 8, "{theme}");
        for (name, value) in declared {
            assert_eq!(reference[theme][name].as_str(), Some(value), "{theme} --{name}");
        }
    }
    // Hors des jetons, aucune couleur écrite en dur.
    assert!(!css.rsplit("}\n}\n").next().ok_or("règles")?.contains('#'));
    Ok(())
}

/// Les trois valeurs du réglage, et aucune autre.
#[test]
fn ac_p4_t2_help_center_values() -> R {
    for (value, mode) in [("off", HelpCenter::Off), ("preview", HelpCenter::Preview), ("public", HelpCenter::Public)] {
        assert_eq!((HelpCenter::parse(value), mode.as_str()), (Some(mode), value));
    }
    for bad in ["", "Public", "on"] {
        assert_eq!(HelpCenter::parse(bad), None, "{bad}");
    }
    Ok(())
}

/// Une base arrêtée est une panne : jamais une image vide ni introuvable.
#[tokio::test]
async fn ac_p4_t2_image_error_when_database_down() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, HelpCenter::Public)?;
    pool.close().await;
    let reply = get(&app, &format!("/media/{IMAGE}"), &[]).await?;
    assert_eq!((reply.status, reply.header("cache-control")), (StatusCode::INTERNAL_SERVER_ERROR, Some("no-store")));
    Ok(())
}

/// Recherche : seulement ce qui est en ligne dans cette langue, extrait échappé, jamais gardée ni référencée, même en
/// `public` ; la saisie est rendue échappée.
#[tokio::test]
async fn ac_p4_t2b_search_page() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let on = app(&pool, HelpCenter::Public)?;
    let hit = get(&on, "/fr/search?q=%C3%89CRAN+deux&q=autre", &[]).await?;
    let html = hit.html()?;
    for expected in [
        r#"<html lang="fr" dir="ltr">"#,
        r#"<title lang="fr" dir="ltr">Chercher | Centre d&#39;aide</title>"#,
        r#"<meta name="robots" content="noindex, nofollow">"#,
        r#"<form action="/fr/search" role="search" class="recherche" lang="fr" dir="ltr">"#,
        r#"<input type="search" id="q" name="q" value="ÉCRAN deux" maxlength="100" lang="fr" dir="ltr">"#,
        r#"<a href="/fr/ecran/veille">L&#39;écran &#60;s&#39;éteint&#62;</a>"#,
        "<p>Un &#34;mot&#34; &#38; deux. Fin.</p>",
        r#"<li lang="fr" dir="ltr"><a href="/fr">Centre d&#39;aide</a></li>"#,
    ] {
        assert!(html.contains(expected), "{expected} : {html}");
    }
    assert_eq!(html.matches("<h1").count(), 1);
    for absent in ["canonical", "hreflang", "<script", "csrf", "20 premières", "Aucune réponse"] {
        assert!(!html.contains(absent), "{absent} : {html}");
    }
    assert_eq!(hit.status, StatusCode::OK);
    assert_eq!(
        (hit.header("cache-control"), hit.header("x-robots-tag"), hit.header("etag"), hit.header("set-cookie")),
        (Some("no-store"), Some("noindex, nofollow"), None, None)
    );
    let none = "Aucune réponse ne contient tous ces mots";
    for (uri, shown, message) in [
        ("/fr/search?q=%22%3E%3Cb%3Eabsent", r#"value="&#34;&#62;&#60;b&#62;absent""#, Some(none)),
        ("/fr/search?q=%D9%8E", r#"value="&#1614;""#, Some(none)),
        ("/fr/search", r#"value="""#, None),
        ("/fr/search?q=+", r#"value="""#, None),
        ("/fr/search?x=veille", r#"value="""#, None),
    ] {
        let reply = get(&on, uri, &[]).await?;
        let html = reply.html()?.replace('\u{064E}', "&#1614;");
        assert!(reply.status == StatusCode::OK && html.contains(shown), "{uri} : {html}");
        assert_eq!((html.contains(none), html.contains("/ecran/")), (message.is_some(), false), "{uri}");
    }
    let long = get(&on, &format!("/fr/search?q={}", "a".repeat(5_000)), &[]).await?;
    assert!(long.html()?.contains("100 caractères au plus"), "{}", long.html()?);
    assert!(long.body.len() < 5_000, "la saisie trop longue n'est pas renvoyée entière");
    let whole = "a".repeat(limits::SEARCH_TEXT_MAX_CHARS);
    let spaced = get(&on, &format!("/fr/search?q={}{whole}", "+".repeat(50)), &[]).await?;
    assert!(spaced.html()?.contains(&format!(r#"value="{whole}""#)), "les blancs du bord ne comptent pas");
    let edge = get(&on, &format!("/fr/search?q={}", "a".repeat(limits::SEARCH_TEXT_MAX_CHARS)), &[]).await?;
    assert!(edge.html()?.contains(none));
    Ok(())
}

/// En arabe : sens, et une saisie sans hamza ni voyelles trouve le titre qui en a.
#[tokio::test]
async fn ac_p4_t2b_search_page_in_arabic() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    publish(&pool, ARABIC, ("ar", "awqat"), ("أَوقات الصلاة", "نص"), 1, Some(1)).await?;
    let on = app(&pool, HelpCenter::Preview)?;
    let q: String = url::form_urlencoded::byte_serialize("اوقات الصلاه".as_bytes()).collect();
    let reply = get(&on, &format!("/ar/search?q={q}"), &[]).await?;
    let html = reply.html()?;
    for expected in [
        r#"<html lang="ar" dir="rtl">"#,
        r#"<a href="/ar/ecran/awqat">أَوقات الصلاة</a>"#,
        r#"action="/ar/search""#,
        r#"value="اوقات الصلاه""#,
    ] {
        assert!(html.contains(expected), "{expected} : {html}");
    }
    Ok(())
}

/// Une langue sans article en ligne n'a pas de recherche ; éteint, rien ; la limite est celle des pages.
#[tokio::test]
async fn ac_p4_t2b_search_hidden_and_limited() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let on = app(&pool, HelpCenter::Public)?;
    for uri in ["/ar/search?q=a", "/FR/search?q=a", "/%FF/search?q=a"] {
        assert_eq!(get(&on, uri, &[]).await?.status, StatusCode::NOT_FOUND, "{uri}");
    }
    let off = get(&app(&pool, HelpCenter::Off)?, "/fr/search?q=a", &[]).await?;
    assert_eq!((off.status, off.body.len()), (StatusCode::NOT_FOUND, 0));
    for _ in 3..limits::HELP_PAGES_MAX_PER_IP {
        get(&on, "/fr/a/A", &[]).await?;
    }
    for uri in ["/fr/search?q=a", "/sitemap.xml"] {
        let limited = get(&on, uri, &[]).await?;
        assert_eq!(
            (limited.status, limited.header("retry-after")),
            (StatusCode::TOO_MANY_REQUESTS, Some("60")),
            "{uri}"
        );
        assert_eq!(limited.header("cache-control"), Some("no-store"), "{uri}");
    }
    Ok(())
}

/// Le champ de recherche est sur l'accueil et sur une collection.
#[tokio::test]
async fn ac_p4_t2b_search_field_on_lists() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let on = app(&pool, HelpCenter::Public)?;
    for uri in ["/fr", "/fr/ecran"] {
        let page = get(&on, uri, &[]).await?;
        assert!(page.html()?.contains(r#"<form action="/fr/search" role="search""#), "{uri} : {}", page.html()?);
    }
    Ok(())
}

/// `HELP_SEARCHES_MAX` recherches à la fois : une page et une image sont servies pendant qu'elles durent.
#[tokio::test]
async fn ac_p4_t2b_searches_leave_room_for_pages() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    seed_image(&pool, PNG).await?;
    sql(&pool, "INSERT INTO article_version_images SELECT v.article_id, v.number, i.id FROM article_versions v, article_images i").await?;
    let app = app(&pool, HelpCenter::Public)?;
    // Une normalisation qui attend un verrou : seule la recherche s'en sert.
    sql(
        &pool,
        "CREATE OR REPLACE FUNCTION search_normalize(input text) RETURNS text LANGUAGE plpgsql IMMUTABLE STRICT AS
         $$ BEGIN PERFORM pg_advisory_xact_lock_shared(7); RETURN lower(input); END $$",
    )
    .await?;
    let mut lock = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(7)").execute(&mut *lock).await?;
    let waiting = searches(&app);
    waiting_in_base(&pool, limits::HELP_SEARCHES_MAX).await?;
    for uri in [PAGE.to_owned(), format!("/media/{IMAGE}")] {
        assert_eq!(get(&app, &uri, &[]).await?.status, StatusCode::OK, "{uri}");
    }
    assert_eq!(get(&app, "/fr/search?q=mot", &[]).await?.status, StatusCode::SERVICE_UNAVAILABLE);
    lock.rollback().await?;
    for one in waiting {
        assert_eq!(one.await??, StatusCode::OK);
    }
    Ok(())
}

/// `HELP_SEARCHES_MAX` recherches lancées ensemble.
fn searches(app: &Router) -> Vec<tokio::task::JoinHandle<Result<StatusCode, String>>> {
    let one = |app: Router| async move {
        get(&app, "/fr/search?q=mot", &[]).await.map(|r| r.status).map_err(|e| e.to_string())
    };
    (0..limits::HELP_SEARCHES_MAX).map(|_| tokio::spawn(one(app.clone()))).collect()
}

/// Attend que `count` connexions exactement soient arrêtées sur un verrou.
async fn waiting_in_base(pool: &PgPool, count: usize) -> R {
    let mut used = 0;
    for _ in 0..100 {
        used = sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await?;
        if usize::try_from(used)? == count {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    Err(format!("{used} connexions en attente au lieu de {count}").into())
}

/// Un visiteur parti ne libère pas sa place avant la fin de sa requête : partir et revenir ne contourne pas la borne.
#[tokio::test]
async fn ac_p4_t2b_abandoned_searches_keep_their_places() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app(&pool, HelpCenter::Public)?;
    let mut lock = pool.begin().await?;
    sqlx::query("LOCK TABLE article_versions IN ACCESS EXCLUSIVE MODE").execute(&mut *lock).await?;
    let gone = searches(&app);
    waiting_in_base(&pool, limits::HELP_SEARCHES_MAX).await?;
    for one in gone {
        one.abort();
        assert!(one.await.is_err_and(|error| error.is_cancelled()));
    }
    let patience = limits::HELP_PLACE_WAIT + std::time::Duration::from_secs(1);
    let refused = tokio::time::timeout(patience, get(&app, "/fr/search?q=mot", &[])).await.map_err(|_| "admise")??;
    assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE);
    waiting_in_base(&pool, limits::HELP_SEARCHES_MAX).await?;
    lock.rollback().await?;
    assert_eq!(get(&app, "/fr/search?q=mot", &[]).await?.status, StatusCode::OK, "les places sont rendues");
    Ok(())
}

/// Une lecture publique trop longue est coupée par la base, bien avant les 30 s de l'outil.
#[tokio::test]
async fn ac_p4_t2b_slow_public_read_is_cut() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app(&pool, HelpCenter::Public)?;
    let mut lock = pool.begin().await?;
    sqlx::query("LOCK TABLE article_versions IN ACCESS EXCLUSIVE MODE").execute(&mut *lock).await?;
    let patience = limits::HELP_READ_TIMEOUT + std::time::Duration::from_secs(5);
    let cut = tokio::time::timeout(patience, get(&app, PAGE, &[])).await.map_err(|_| "jamais coupée")??;
    assert_eq!((cut.status, cut.header("cache-control")), (StatusCode::INTERNAL_SERVER_ERROR, Some("no-store")));
    lock.rollback().await?;
    assert_eq!(get(&app, PAGE, &[]).await?.status, StatusCode::OK);
    // La connexion rendue garde le délai de l'outil.
    let kept: Vec<String> =
        futures_util::future::join_all((0..4).map(|_| sqlx::query_scalar("SHOW statement_timeout").fetch_one(&pool)))
            .await
            .into_iter()
            .collect::<Result<_, _>>()?;
    assert!(kept.iter().all(|value| value != "5s"), "{kept:?}");
    Ok(())
}

/// Plan du site : accueils, collections et articles en ligne, chacun avec ses langues ; seulement en `public`.
#[tokio::test]
async fn ac_p4_t2b_sitemap_lists_languages() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (on, clock) = app_at(&pool, HelpCenter::Public)?;
    assert_eq!(get(&on, "/sitemap.xml", &[]).await?.status, StatusCode::NOT_FOUND, "rien en ligne");
    seed(&pool).await?;
    publish(&pool, ARABIC, ("ar", "sukun"), ("سكون", "نص"), 1, Some(1)).await?;
    let map = get(&on, "/sitemap.xml", &[("host", "evil.example")]).await?;
    assert_eq!((map.status, map.header("content-type")), (StatusCode::OK, Some("application/xml")));
    assert_eq!(map.header("cache-control"), Some("public, max-age=300"));
    let xml = map.html()?;
    let url = |loc: &str, more: &str, links: &[(&str, &str)]| {
        let link = |(lang, path): &(&str, &str)| {
            format!("<xhtml:link rel=\"alternate\" hreflang=\"{lang}\" href=\"{ORIGIN}{path}\"/>\n")
        };
        format!("<url>\n<loc>{ORIGIN}{loc}</loc>\n{more}{}</url>\n", links.iter().map(link).collect::<String>())
    };
    let homes = [("ar", "/ar"), ("fr", "/fr")];
    let shelves = [("ar", "/ar/ecran"), ("fr", "/fr/ecran")];
    let pages = [("fr", PAGE), ("ar", "/ar/ecran/sukun"), ("x-default", PAGE)];
    let day = "<lastmod>2026-12-23</lastmod>\n";
    let expected = [
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\" xmlns:xhtml=\"http://www.w3.org/1999/xhtml\">\n",
        &url("/ar", "", &homes),
        &url("/fr", "", &homes),
        &url("/ar/ecran", "", &shelves),
        &url("/fr/ecran", "", &shelves),
        &url(PAGE, day, &pages),
        &url("/ar/ecran/sukun", day, &pages),
        "</urlset>\n",
    ];
    assert_eq!(xml, expected.concat());
    let tag = map.header("etag").ok_or("etag")?;
    assert_eq!(get(&on, "/sitemap.xml", &[("if-none-match", tag)]).await?.status, StatusCode::NOT_MODIFIED);
    for help in [HelpCenter::Off, HelpCenter::Preview] {
        let hidden = get(&app(&pool, help)?, "/sitemap.xml", &[]).await?;
        assert_eq!((hidden.status, hidden.body.len()), (StatusCode::NOT_FOUND, 0), "{help:?}");
    }
    sql(&pool, "UPDATE articles SET live_version = NULL, status = 'draft' WHERE locale = 'fr'").await?;
    clock.advance(limits::HELP_LISTS_KEPT)?;
    let left = get(&on, "/sitemap.xml", &[]).await?;
    assert!(!left.html()?.contains("/fr") && !left.html()?.contains("x-default"), "{}", left.html()?);
    Ok(())
}

/// `robots.txt` : tout interdit hors de `public` ; aucune adresse de l'outil n'y est nommée.
#[tokio::test]
async fn ac_p4_t2b_robots_closed_unless_public() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let closed = "User-agent: *\nDisallow: /\n";
    let open = "User-agent: *\nAllow: /\n\nSitemap: https://support.example.org/sitemap.xml\n";
    for (help, body) in [(HelpCenter::Off, closed), (HelpCenter::Preview, closed), (HelpCenter::Public, open)] {
        let reply = get(&app(&pool, help)?, "/robots.txt", &[]).await?;
        assert_eq!((reply.status, reply.html()?), (StatusCode::OK, body), "{help:?}");
        assert_eq!(reply.header("content-type"), Some("text/plain; charset=utf-8"));
        assert_eq!(reply.header("cache-control"), Some("public, max-age=300"));
    }
    Ok(())
}

/// Accueil, collection et plan du site sont gardés `HELP_LISTS_KEPT` : la base n'est pas relue avant. Une page
/// introuvable n'est jamais gardée.
#[tokio::test]
async fn ac_p4_t2b_lists_kept_a_few_seconds() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let (on, clock) = app_at(&pool, HelpCenter::Public)?;
    let lists = ["/fr", "/fr/ecran", "/sitemap.xml"];
    for uri in lists {
        assert_eq!(get(&on, uri, &[]).await?.status, StatusCode::OK, "{uri}");
    }
    assert_eq!(get(&on, "/ar", &[]).await?.status, StatusCode::NOT_FOUND);
    publish(&pool, ARABIC, ("ar", "sukun"), ("سكون", "نص"), 1, Some(1)).await?;
    assert_eq!(get(&on, "/ar", &[]).await?.status, StatusCode::OK, "un refus n'est pas gardé");
    clock.advance(limits::HELP_LISTS_KEPT - std::time::Duration::from_micros(1))?;
    for uri in lists {
        assert!(!get(&on, uri, &[]).await?.html()?.contains("/ar"), "{uri}");
    }
    clock.advance(std::time::Duration::from_micros(1))?;
    for uri in lists {
        assert!(get(&on, uri, &[]).await?.html()?.contains("/ar"), "{uri}");
    }
    Ok(())
}

// P4-T2c : « Cette page vous a-t-elle aidé ? » (F-HC-3).

const VOTE: &str = "/fr/ecran/veille/avis";
const SENT: [(&str, &str); 2] = [("origin", ORIGIN), ("sec-fetch-site", "same-origin")];

async fn post(app: &Router, uri: &str, ip: &str, extra: &[(&str, &str)], body: &str) -> R<Reply> {
    let mut req = Request::post(uri).header("content-type", "application/x-www-form-urlencoded");
    if !ip.is_empty() {
        req = req.header("x-waqf-client-ip", ip);
    }
    for (name, value) in extra {
        req = req.header(*name, *value);
    }
    let (parts, reply) = app.clone().oneshot(req.body(Body::from(body.to_owned()))?).await?.into_parts();
    Ok(Reply { status: parts.status, headers: parts.headers, body: read(reply).await? })
}

async fn vote(app: &Router, uri: &str, body: &str) -> R<Reply> {
    post(app, uri, "192.0.2.1", &SENT, body).await
}

type Vote = (String, i32, String, bool, Option<String>, i64);

async fn votes(pool: &PgPool) -> R<Vec<Vote>> {
    Ok(sqlx::query_as(
        "SELECT article_id::text, version_number, locale, useful, comment,
                (extract(epoch FROM created_at) * 1000000)::bigint FROM article_feedback ORDER BY id",
    )
    .fetch_all(pool)
    .await?)
}

/// La question est sur la page : un formulaire sans jeton, sans cookie, et sans lien de contact (aucune page de contact).
#[tokio::test]
async fn ac_p4_t2c_article_asks_if_it_helped() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    publish(&pool, ARABIC, ("ar", "sukun"), ("سكون الشاشة", "نص"), 1, Some(1)).await?;
    let app = app(&pool, HelpCenter::Public)?;
    let page = get(&app, PAGE, &[]).await?;
    let html = page.html()?;
    for expected in [
        r#"<form class="avis" method="post" action="/fr/ecran/veille/avis""#,
        "Cette page vous a-t-elle aidé ?",
        r#"<button name="utile" value="oui">Oui</button>"#,
        r#"<button name="utile" value="non">Non</button>"#,
        r#"name="commentaire" rows="3" maxlength="500""#,
        "Nous ne répondons pas ici.",
    ] {
        assert!(html.contains(expected), "{expected} : {html}");
    }
    for absent in ["csrf", r#"type="hidden""#, "contact"] {
        assert!(!html.contains(absent), "{absent} : {html}");
    }
    assert_eq!(page.header("cache-control"), Some("public, max-age=300"));
    assert_eq!(page.header("set-cookie"), None);
    let arabic = get(&app, "/ar/ecran/sukun", &[]).await?;
    assert!(arabic.html()?.contains(r#"action="/ar/ecran/sukun/avis" lang="ar" dir="rtl""#), "{}", arabic.html()?);
    Ok(())
}

/// Un avis est rangé avec la version en ligne, puis redirigé vers un remerciement ni gardé ni référencé.
#[tokio::test]
async fn ac_p4_t2c_vote_stored_then_thanks() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    publish(&pool, FRENCH, ("fr", "veille"), ("Titre", "Texte."), 2, None).await?;
    let app = app(&pool, HelpCenter::Public)?;
    let sent = vote(&app, VOTE, "commentaire=++Merci%0D%0Abeaucoup++&utile=oui").await?;
    assert_eq!((sent.status, sent.header("location")), (StatusCode::SEE_OTHER, Some(VOTE)));
    assert_eq!((sent.header("cache-control"), sent.header("set-cookie")), (Some("no-store"), None));
    assert_eq!(vote(&app, VOTE, "utile=non&commentaire=+++").await?.status, StatusCode::SEE_OTHER);
    let row = |useful, comment: Option<&str>| {
        (FRENCH.to_owned(), 2, "fr".to_owned(), useful, comment.map(str::to_owned), NOW)
    };
    assert_eq!(votes(&pool).await?, [row(true, Some("Merci\nbeaucoup")), row(false, None)]);
    let thanks = get(&app, VOTE, &[]).await?;
    assert_eq!(
        (thanks.status, thanks.header("cache-control"), thanks.header("x-robots-tag"), thanks.header("set-cookie")),
        (StatusCode::OK, Some("no-store"), Some("noindex, nofollow"), None)
    );
    let html = thanks.html()?;
    for expected in ["Merci pour votre avis", r#"<meta name="robots" content="noindex, nofollow">"#, PAGE] {
        assert!(html.contains(expected), "{expected} : {html}");
    }
    Ok(())
}

/// Sans cookie ni jeton, seule l'origine protège : la nôtre, exigée.
#[tokio::test]
async fn ac_p4_t2c_same_origin_required() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app(&pool, HelpCenter::Public)?;
    let refused: [&[(&str, &str)]; 5] = [
        &[],
        &[("sec-fetch-site", "same-origin")],
        &[("origin", "https://evil.example.org")],
        &[("origin", "null")],
        &[("origin", ORIGIN), ("sec-fetch-site", "same-site")],
    ];
    for headers in refused {
        let reply = post(&app, VOTE, "192.0.2.1", headers, "utile=oui").await?;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{headers:?}");
    }
    assert!(votes(&pool).await?.is_empty());
    let old_browser = post(&app, VOTE, "192.0.2.1", &[("origin", ORIGIN)], "utile=oui").await?;
    assert_eq!(old_browser.status, StatusCode::SEE_OTHER);
    Ok(())
}

/// Seulement un article en ligne, centre d'aide allumé.
#[tokio::test]
async fn ac_p4_t2c_only_live_article() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let off = app(&pool, HelpCenter::Off)?;
    for headers in [&SENT[..], &[]] {
        assert_eq!(post(&off, VOTE, "192.0.2.1", headers, "utile=oui").await?.status, StatusCode::NOT_FOUND);
    }
    assert_eq!(get(&off, VOTE, &[]).await?.status, StatusCode::NOT_FOUND);
    let app = app(&pool, HelpCenter::Preview)?;
    for uri in ["/fr/ecran/x/avis", "/fr/autre/veille/avis", "/ar/ecran/veille/avis", "/FR/ecran/veille/avis"] {
        assert_eq!(vote(&app, uri, "utile=oui").await?.status, StatusCode::NOT_FOUND, "{uri}");
    }
    for hide in [
        "UPDATE article_versions SET valid_until = '2026-01-01T00:00:00Z'",
        "UPDATE article_versions SET valid_until = NULL, valid_from = '2099-01-01T00:00:00Z'",
        "UPDATE articles SET status = 'draft', live_version = NULL",
    ] {
        sql(&pool, hide).await?;
        assert_eq!(vote(&app, VOTE, "utile=oui").await?.status, StatusCode::NOT_FOUND, "{hide}");
    }
    assert!(votes(&pool).await?.is_empty());
    Ok(())
}

/// Champs lus en types du domaine, corps borné.
#[tokio::test]
async fn ac_p4_t2c_bad_fields_refused() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app(&pool, HelpCenter::Public)?;
    let long = format!("utile=oui&commentaire={}", "a".repeat(limits::ARTICLE_FEEDBACK_COMMENT_MAX_CHARS + 1));
    for body in ["", "commentaire=a", "utile=peut-etre", long.as_str()] {
        let reply = vote(&app, VOTE, body).await?;
        assert_eq!((reply.status, reply.header("cache-control")), (StatusCode::BAD_REQUEST, Some("no-store")));
        let html = reply.html()?;
        assert!(html.contains("Votre avis n&#39;a pas été enregistré"), "{html}");
        assert!(html.contains("500 caractères au plus"), "{html}");
    }
    let huge = format!("utile=oui&x={}", "a".repeat(limits::ARTICLE_FEEDBACK_FORM_MAX_BYTES));
    assert_eq!(vote(&app, VOTE, &huge).await?.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(votes(&pool).await?.is_empty());
    // Le plus long commentaire admis, dans son écriture la plus lourde.
    let full = format!("utile=oui&commentaire={}", "%F0%9F%8C%99".repeat(limits::ARTICLE_FEEDBACK_COMMENT_MAX_CHARS));
    assert_eq!(vote(&app, VOTE, &full).await?.status, StatusCode::SEE_OTHER);
    // Rien de visible après nettoyage : le vote reste, sans commentaire.
    assert_eq!(vote(&app, VOTE, "utile=non&commentaire=%00%E2%80%AE").await?.status, StatusCode::SEE_OTHER);
    assert_eq!(votes(&pool).await?.last().map(|row| (row.3, row.4.clone())), Some((false, None)));
    Ok(())
}

/// Éteint : la même réponse, jamais gardée, même pour un corps trop grand.
#[tokio::test]
async fn ac_p4_t2c_off_says_nothing_about_size() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app(&pool, HelpCenter::Off)?;
    for size in [1, limits::ARTICLE_FEEDBACK_FORM_MAX_BYTES + 1] {
        let reply = vote(&app, VOTE, &"a".repeat(size)).await?;
        assert_eq!((reply.status, reply.header("cache-control")), (StatusCode::NOT_FOUND, Some("no-store")), "{size}");
    }
    Ok(())
}

/// Un avis que la base ne valide pas, ou qui attend un verrou au-delà de 5 s, est une panne, jamais un remerciement.
#[tokio::test]
async fn ac_p4_t2c_failed_commit_and_locked_table_are_errors() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app(&pool, HelpCenter::Public)?;
    let failed = async |app: &Router| -> R {
        let reply = vote(app, VOTE, "utile=oui").await?;
        assert_eq!(
            (reply.status, reply.header("cache-control"), reply.header("location")),
            (StatusCode::INTERNAL_SERVER_ERROR, Some("no-store"), None)
        );
        Ok(())
    };
    sqlx::raw_sql(
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'non'; END $$;
         CREATE CONSTRAINT TRIGGER at_commit AFTER INSERT ON article_feedback DEFERRABLE INITIALLY DEFERRED
           FOR EACH ROW EXECUTE FUNCTION refuse();",
    )
    .execute(&pool)
    .await?;
    failed(&app).await?;
    sql(&pool, "DROP TRIGGER at_commit ON article_feedback").await?;
    let mut lock = pool.begin().await?;
    sqlx::query("LOCK TABLE article_feedback IN ACCESS EXCLUSIVE MODE").execute(&mut *lock).await?;
    let started = std::time::Instant::now();
    tokio::time::timeout(limits::HELP_READ_TIMEOUT * 3, failed(&app)).await??;
    assert!(started.elapsed() >= limits::HELP_READ_TIMEOUT, "{:?}", started.elapsed());
    lock.rollback().await?;
    assert!(votes(&pool).await?.is_empty());
    Ok(())
}

/// 10 avis par heure et par IP ; la page de refus dit quand revenir.
#[tokio::test]
async fn ac_p4_t2c_limited_per_ip() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let (app, clock) = app_at(&pool, HelpCenter::Public)?;
    for _ in 0..limits::ARTICLE_FEEDBACK_MAX_PER_IP {
        assert_eq!(vote(&app, VOTE, "utile=oui").await?.status, StatusCode::SEE_OTHER);
    }
    let limited = vote(&app, VOTE, "utile=oui").await?;
    assert_eq!((limited.status, limited.header("retry-after")), (StatusCode::TOO_MANY_REQUESTS, Some("3600")));
    assert!(limited.html()?.contains("Trop d&#39;avis"), "{}", limited.html()?);
    assert_eq!(get(&app, PAGE, &[]).await?.status, StatusCode::OK, "lire reste possible");
    let other = post(&app, VOTE, "192.0.2.2", &SENT, "utile=oui").await?;
    assert_eq!(other.status, StatusCode::SEE_OTHER);
    assert_eq!(post(&app, VOTE, "", &SENT, "utile=oui").await?.status, StatusCode::BAD_REQUEST);
    let odd = vote(&app, "/FR/ecran/veille/avis", "utile=oui").await?;
    assert!(odd.html()?.contains(r#"<a href="/">"#), "adresse illisible : retour à l'accueil");
    clock.advance(limits::ARTICLE_FEEDBACK_WINDOW)?;
    assert_eq!(vote(&app, VOTE, "utile=oui").await?.status, StatusCode::SEE_OTHER);
    assert_eq!(votes(&pool).await?.len(), usize::try_from(limits::ARTICLE_FEEDBACK_MAX_PER_IP)? + 2);
    Ok(())
}

/// 100 par réseau : changer d'adresse ne contourne pas la limite.
#[tokio::test]
async fn ac_p4_t2c_limited_per_network() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app(&pool, HelpCenter::Public)?;
    let status = async |ip: String| -> R<StatusCode> { Ok(post(&app, VOTE, &ip, &SENT, "utile=non").await?.status) };
    for host in 0..limits::ARTICLE_FEEDBACK_MAX_PER_PREFIX / limits::ARTICLE_FEEDBACK_MAX_PER_IP {
        for _ in 0..limits::ARTICLE_FEEDBACK_MAX_PER_IP {
            assert_eq!(status(format!("198.51.100.{host}")).await?, StatusCode::SEE_OTHER);
        }
    }
    assert_eq!(status("198.51.100.200".to_owned()).await?, StatusCode::TOO_MANY_REQUESTS, "même réseau");
    assert_eq!(status("203.0.113.1".to_owned()).await?, StatusCode::SEE_OTHER, "autre réseau");
    Ok(())
}

/// Une base arrêtée ou occupée est une panne, jamais un remerciement.
#[tokio::test]
async fn ac_p4_t2c_database_down_is_an_error() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app(&pool, HelpCenter::Public)?;
    pool.close().await;
    let reply = vote(&app, VOTE, "utile=oui").await?;
    assert!(reply.status.is_server_error(), "{}", reply.status);
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    Ok(())
}

/// Dans l'outil (D13) : les totaux de la version en ligne et les 20 derniers commentaires, échappés.
#[tokio::test]
async fn ac_p4_t2c_team_reads_totals_and_comments() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let cookie = session(&pool).await?;
    sql(&pool, "INSERT INTO agent_grants (agent_id, grant_name, granted_at) SELECT id, 'kb_edit', now() FROM agents")
        .await?;
    let app = app(&pool, HelpCenter::Public)?;
    let uri = format!("/kb/{FRENCH}");
    sql(&pool, "DELETE FROM agent_grants").await?;
    assert_eq!(vote(&app, VOTE, "utile=oui&commentaire=motcache").await?.status, StatusCode::SEE_OTHER);
    let denied = get(&app, &uri, &[("cookie", &cookie)]).await?;
    assert_eq!(denied.status, StatusCode::NOT_FOUND, "sans D13");
    assert!(!denied.html()?.contains("motcache"));
    sql(&pool, "DELETE FROM article_feedback").await?;
    sql(&pool, "INSERT INTO agent_grants (agent_id, grant_name, granted_at) SELECT id, 'kb_edit', now() FROM agents")
        .await?;
    let none = get(&app, &uri, &[("cookie", &cookie)]).await?;
    assert!(none.html()?.contains("Aucun commentaire."), "{}", none.html()?);
    assert_eq!(vote(&app, VOTE, "utile=non&commentaire=ancienne-version").await?.status, StatusCode::SEE_OTHER);
    publish(&pool, FRENCH, ("fr", "veille"), ("Titre", "Texte."), 2, None).await?;
    for n in 1..limits::ARTICLE_FEEDBACK_SHOWN {
        let body = format!("utile=oui&commentaire=mot-{n:02}-%3Cb%3E");
        assert_eq!(post(&app, VOTE, &format!("2001:db8:{n}::1"), &SENT, &body).await?.status, StatusCode::SEE_OTHER);
    }
    assert_eq!(vote(&app, VOTE, "utile=non&commentaire=dernier").await?.status, StatusCode::SEE_OTHER);
    let page = get(&app, &uri, &[("cookie", &cookie)]).await?;
    let html = page.html()?;
    let last = format!("mot-{:02}-&#60;b&#62;", limits::ARTICLE_FEEDBACK_SHOWN - 1);
    for expected in ["Oui : 19", "Non : 1", "dernier", "mot-01-", &last, r#"lang="fr""#] {
        assert!(html.contains(expected), "{expected} : {html}");
    }
    assert!(!html.contains("ancienne-version") && !html.contains("-<b>"), "{html}");
    assert!(html.find("dernier") < html.find(&last), "le plus récent d'abord");
    Ok(())
}

/// P4-T4b : un bulletin publié est en tête de l'accueil, gardé 30 s au plus par le navigateur ; échu, il disparaît.
#[tokio::test]
async fn ac_p4_t4_visible_in_widget_within_60s() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app(&pool, HelpCenter::Public)?;
    sql(
        &pool,
        "WITH b AS (INSERT INTO bulletins (severity, status, published_at, created_by, created_at)
                    SELECT 3, 'identified', now(), id, now() FROM agents LIMIT 1 RETURNING id)
         INSERT INTO bulletin_texts (bulletin_id, locale, title, message) SELECT id, 'fr', 'Panne en cours', 'Patientez.' FROM b",
    )
    .await?;
    let reply = get(&app, "/fr", &[]).await?;
    assert!(reply.html()?.contains("Panne en cours"));
    assert_eq!(reply.header("cache-control"), Some("public, max-age=30"));
    // Une langue sans article montre le bulletin ; une adresse qui n'est pas une langue proposée reste absente.
    assert_eq!(get(&app, "/de", &[]).await?.status, StatusCode::OK);
    assert_eq!(get(&app, "/zz", &[]).await?.status, StatusCode::NOT_FOUND);
    // Échu, il disparaît (mémoire neuve : un autre serveur).
    sql(&pool, "UPDATE bulletins SET ends_at = now() - interval '10 years'").await?;
    let fresh = self::app(&pool, HelpCenter::Public)?;
    assert!(!get(&fresh, "/fr", &[]).await?.html()?.contains("Panne en cours"));
    Ok(())
}

/// P4-T4b : le bulletin se lit dans la langue de la page, sinon en français.
#[tokio::test]
async fn ac_p4_t4_bulletin_in_the_language_of_the_page() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let app = app(&pool, HelpCenter::Public)?;
    sql(
        &pool,
        "WITH b AS (INSERT INTO bulletins (severity, status, published_at, created_by, created_at)
                    SELECT 2, 'monitoring', now(), id, now() FROM agents LIMIT 1 RETURNING id)
         INSERT INTO bulletin_texts (bulletin_id, locale, title, message)
         SELECT b.id, t.l, t.title, 'x' FROM b, (VALUES ('ar', 'عطل'), ('fr', 'Panne')) AS t (l, title)",
    )
    .await?;
    for (uri, shown, hidden) in [("/fr", "Panne", "عطل"), ("/ar", "عطل", "Panne"), ("/en", "Panne", "عطل")] {
        let html = get(&app, uri, &[]).await?.html()?.to_owned();
        assert!(html.contains(shown) && !html.contains(hidden), "{uri} : {html}");
    }
    Ok(())
}

/// F-HC-4 : l'adresse d'un article dans l'ancien outil mène à sa page, quelle que soit sa forme ; tant que l'article n'est
/// pas en ligne, ou centre d'aide éteint, elle est introuvable comme une autre.
#[tokio::test]
async fn ac_p4_t3_old_address_redirects() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::query(
        "INSERT INTO redirects (from_path, article_id) SELECT path, $1::uuid
         FROM unnest(ARRAY['/fr/articles/12-écran', '/articles/12', '/12', '/fr/a/b/c/12', '/fr/ecran/veille']) AS path",
    )
    .bind(FRENCH)
    .execute(&pool)
    .await?;
    let public = app(&pool, HelpCenter::Public)?;
    let old = ["/fr/articles/12-%C3%A9cran", "/fr/articles/12-%C3%A9cran/", "/articles/12", "/12?x=1", "/fr/a/b/c/12"];
    for from in old {
        let reply = get(&public, from, &[]).await?;
        assert_eq!((reply.status, reply.header("location")), (StatusCode::MOVED_PERMANENTLY, Some(PAGE)), "{from}");
        assert_eq!((reply.header("cache-control"), reply.header("x-robots-tag")), (Some("no-store"), None), "{from}");
    }
    // Une page qui existe passe toujours avant.
    assert_eq!(get(&public, PAGE, &[]).await?.status, StatusCode::OK);
    for unknown in ["/fr/articles/13", "/articles/13", "/fr/a/b/c/13", "/fr/articles/12-%C3%A9cran-2"] {
        assert_eq!(get(&public, unknown, &[]).await?.status, StatusCode::NOT_FOUND, "{unknown}");
    }
    // Seule une lecture est redirigée, `HEAD` compris.
    for from in ["/fr/a/b/c/12", "/articles/12"] {
        for (method, moved) in [("HEAD", true), ("POST", false)] {
            let sent = Request::builder().method(method).uri(from).header("x-waqf-client-ip", "192.0.2.1");
            let status = public.clone().oneshot(sent.body(Body::empty())?).await?.status();
            assert_eq!(status == StatusCode::MOVED_PERMANENTLY, moved, "{method} {from} : {status}");
        }
    }
    let preview = get(&app(&pool, HelpCenter::Preview)?, "/articles/12", &[]).await?;
    assert_eq!(
        (preview.status, preview.header("x-robots-tag")),
        (StatusCode::MOVED_PERMANENTLY, Some("noindex, nofollow"))
    );
    for hidden in [
        "UPDATE article_versions SET valid_until = '2026-01-01T00:00:00Z', valid_from = NULL",
        "UPDATE article_versions SET valid_until = NULL, valid_from = '2030-01-01T00:00:00Z'",
        "UPDATE articles SET status = 'draft', live_version = NULL",
    ] {
        sql(&pool, hidden).await?;
        for from in old {
            assert_eq!(get(&public, from, &[]).await?.status, StatusCode::NOT_FOUND, "{from} : {hidden}");
        }
    }
    let off = app(&pool, HelpCenter::Off)?;
    for from in old {
        assert_eq!(get(&off, from, &[]).await?.status, StatusCode::NOT_FOUND, "{from}");
    }
    Ok(())
}

/// Une adresse que rien ne connaît compte dans la limite par IP, et une base en panne se dit.
#[tokio::test]
async fn ac_p4_t3_old_addresses_limited_and_honest() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let public = app(&pool, HelpCenter::Public)?;
    let mut last = StatusCode::NOT_FOUND;
    for n in 0..=1_000 {
        last = get(&public, "/a/b/c/d", &[]).await?.status;
        if last != StatusCode::NOT_FOUND {
            assert!(n > 10, "trop tôt : {n}");
            break;
        }
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
    let broken = app(&pool, HelpCenter::Public)?;
    pool.close().await;
    assert!(get(&broken, "/a/b/c/d", &[]).await?.status.is_server_error());
    Ok(())
}

/// P1-T22q : dans une langue où seul un bulletin est en ligne, l'accueil n'offre pas une recherche qui n'aurait pas de page.
#[tokio::test]
async fn ac_p1_t22_no_search_field_without_an_article() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sql(
        &pool,
        "WITH b AS (INSERT INTO bulletins (severity, status, published_at, created_by, created_at)
                    SELECT 2, 'monitoring', now(), id, now() FROM agents LIMIT 1 RETURNING id)
         INSERT INTO bulletin_texts (bulletin_id, locale, title, message) SELECT b.id, 'ar', 'عطل', 'x' FROM b",
    )
    .await?;
    let app = app(&pool, HelpCenter::Public)?;
    for (uri, searchable) in [("/ar", false), ("/fr", true)] {
        let html = get(&app, uri, &[]).await?.html()?.to_owned();
        assert!(html.contains("عطل"), "{uri} : {html}");
        assert_eq!(html.contains(r#"role="search""#), searchable, "{uri} : {html}");
    }
    Ok(())
}

/// P1-T22za : dans une langue où seul un bulletin est en ligne, l'accueil mène aux langues qui ont des articles, et se nomme parmi elles.
#[tokio::test]
async fn ac_p1_t22_bulletin_alone_leads_to_other_languages() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sql(
        &pool,
        "WITH b AS (INSERT INTO bulletins (severity, status, published_at, created_by, created_at)
                    SELECT 2, 'monitoring', now(), id, now() FROM agents LIMIT 1 RETURNING id)
         INSERT INTO bulletin_texts (bulletin_id, locale, title, message) SELECT b.id, 'ar', 'عطل', 'x' FROM b",
    )
    .await?;
    let (on, clock) = app_at(&pool, HelpCenter::Public)?;
    let html = get(&on, "/ar", &[]).await?.html()?.to_owned();
    assert!(html.contains(r#"<li><a href="/fr" lang="fr""#), "{html}");
    assert!(html.contains(r#"<li><a href="/ar" lang="ar" hreflang="ar" dir="rtl" aria-current="page""#), "{html}");
    // Aucun article nulle part : aucune autre langue où mener.
    sql(&pool, "UPDATE articles SET live_version = NULL, status = 'draft'").await?;
    clock.advance(limits::HELP_LISTS_KEPT)?;
    let html = get(&on, "/ar", &[]).await?.html()?.to_owned();
    assert!(html.contains("عطل") && !html.contains(r#"class="langues""#) && !html.contains("hreflang"), "{html}");
    Ok(())
}

/// P4-T6 : l'accueil montre cinq titres par rayon, puis un lien vers tous, qui dit combien ; à cinq, pas de lien.
#[tokio::test]
async fn ac_p4_t6_home_shows_five_titles_then_all() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    for n in 2..=limits::HELP_HOME_ARTICLES_MAX {
        let id = format!("0190a8f0-0000-7000-8000-0000000001{n:02}");
        publish(&pool, &id, ("fr", &format!("page-{n}")), (&format!("Page {n}"), "Fin."), 1, None).await?;
    }
    let (on, clock) = app_at(&pool, HelpCenter::Public)?;
    let html = get(&on, "/fr", &[]).await?;
    assert_eq!(html.html()?.matches("<li><a href=\"/fr/ecran/").count(), limits::HELP_HOME_ARTICLES_MAX);
    assert!(!html.html()?.contains("Tous les articles"), "{}", html.html()?);

    publish(&pool, "0190a8f0-0000-7000-8000-000000000199", ("fr", "derniere"), ("Dernière", "Fin."), 1, None).await?;
    clock.advance(limits::HELP_LISTS_KEPT)?;
    let html = get(&on, "/fr", &[]).await?;
    assert_eq!(html.html()?.matches("<li><a href=\"/fr/ecran/").count(), limits::HELP_HOME_ARTICLES_MAX);
    assert!(html.html()?.contains("Tous les articles (6)"), "{}", html.html()?);
    let shelf = get(&on, "/fr/ecran", &[]).await?;
    assert_eq!(shelf.html()?.matches("<li><a href=\"/fr/ecran/").count(), limits::HELP_HOME_ARTICLES_MAX + 1);
    Ok(())
}

/// P4-T6 : sous un article, Oui et Non se voient, le commentaire se déplie ; la date de mise à jour vient après le texte.
#[tokio::test]
async fn ac_p4_t6_comment_folded_and_date_after_the_text() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let page = get(&app(&pool, HelpCenter::Public)?, PAGE, &[]).await?;
    let html = page.html()?;
    let at = |text: &str| html.find(text).ok_or_else(|| format!("{text} : {html}"));
    assert!(at("</article>")? < at("Mis à jour le")?);
    assert!(at("<details>")? < at("name=\"commentaire\"")? && at("name=\"commentaire\"")? < at("</details>")?);
    assert!(at("</details>")? < at("value=\"oui\"")?);
    Ok(())
}
