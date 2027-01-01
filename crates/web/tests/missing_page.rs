//! Adresse inconnue (P1-T22j, SPEC AC-NAV-4) : une page qui le dit et ramène à l'accueil, au lieu de la page blanche du
//! navigateur. Seule une page demandée par un navigateur est remplacée : un script garde sa réponse vide.
use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::Timestamp;
use sqlx::PgPool;
use store::sessions;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, HelpCenter, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;
const HTML: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";

fn app(pool: &PgPool) -> R<Router> {
    app_with(pool, HelpCenter::Off)
}

/// Centre d'aide public, rapports et journal d'audit servis par la même réserve de connexions.
fn app_reports(pool: &PgPool) -> R<Router> {
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    let options = web::Options { reports: Some(pool.clone()), help: HelpCenter::Public, ..web::Options::default() };
    Ok(web::router_with_options(settings()?, pool.clone(), clock, options)?)
}

fn app_with(pool: &PgPool, help: HelpCenter) -> R<Router> {
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router_with_help(settings()?, pool.clone(), clock, help)?)
}

fn settings() -> R<Settings> {
    Ok(Settings {
        public_origin: PublicOrigin::parse(ORIGIN)?,
        client_ip: ClientIpSource::parse("proxy", &PublicOrigin::parse(ORIGIN)?)?,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: domain::response::AllowedLinks::parse(&["example.org/aide"])?,
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    })
}

/// Réponse complète : code, `Cache-Control`, présence d'un cookie posé, corps.
async fn get(app: &Router, uri: &str, headers: &[(&str, &str)]) -> R<(StatusCode, String, bool, String)> {
    let mut request = Request::get(uri);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let res = app.clone().oneshot(request.body(Body::empty())?).await?;
    let cache = res.headers().get(header::CACHE_CONTROL).map(|v| v.to_str().map(str::to_owned)).transpose()?;
    let (status, cookie) = (res.status(), res.headers().contains_key(header::SET_COOKIE));
    let policy = res.headers().get(header::CONTENT_SECURITY_POLICY).is_some();
    assert!(policy, "{uri} : en-têtes de sécurité");
    let body = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    Ok((status, cache.unwrap_or_default(), cookie, body))
}

async fn signed_in(pool: &PgPool) -> R<String> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'Aicha', 'agent') RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, domain::AgentId::parse(&id)?, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok(format!("__Host-sid={}", token.as_str()))
}

#[tokio::test]
async fn ac_p1_t22_unknown_address_says_so_and_leads_home() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    for (language, title, back) in [
        ("fr", "Page introuvable", "Aller à l&#39;accueil"),
        ("en", "Page not found", "Go to the home page"),
        ("ar", "الصفحة غير موجودة", "الانتقال إلى الصفحة الرئيسية"),
    ] {
        let headers = [("accept", HTML), ("accept-language", language)];
        let (status, cache, cookie, html) = get(&app, "/nulle/part/ici/du/tout", &headers).await?;
        assert_eq!((status, cache.as_str(), cookie), (StatusCode::NOT_FOUND, "no-store", false));
        assert!(html.contains(&format!("<h1>{title}</h1>")), "{html}");
        assert!(html.contains(&format!("<html lang=\"{language}\"")) && html.contains("name=\"robots\""), "{html}");
        assert!(html.contains("<a href=\"/\">") && html.contains(back), "{html}");
        assert!(!html.contains("<script"), "{html}");
    }
    // Un script, une image ou un échange htmx : la réponse reste vide.
    for headers in [vec![], vec![("accept", "*/*")], vec![("accept", HTML), ("hx-request", "true")]] {
        let (status, _, _, body) = get(&app, "/nulle/part/ici/du/tout", &headers).await?;
        assert_eq!((status, body.as_str()), (StatusCode::NOT_FOUND, ""), "{headers:?}");
    }
    // Une page trouvée n'est jamais remplacée.
    let (status, _, _, html) = get(&app, "/login", &[("accept", HTML), ("accept-language", "fr")]).await?;
    assert!(status == StatusCode::OK && !html.contains("Page introuvable"), "{html}");
    // Une réponse vide qui n'est pas un 404 non plus : la redirection vers la connexion reste une redirection.
    let (status, _, _, body) = get(&app, "/inbox", &[("accept", HTML)]).await?;
    assert_eq!((status, body.as_str()), (StatusCode::SEE_OTHER, ""));
    Ok(())
}

/// Centre d'aide en ligne (P1-T22o) : une adresse dont le premier mot n'est pas une langue n'est pas la sienne ; la même page,
/// dans la langue du navigateur, avec le lien vers l'accueil. Une langue garde la page du centre d'aide.
#[tokio::test]
async fn ac_p1_t22_unknown_address_with_help_center_on() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_with(&pool, HelpCenter::Public)?;
    let headers = [("accept", HTML), ("accept-language", "fr"), ("x-waqf-client-ip", "192.0.2.1")];
    for uri in ["/nexiste", "/nexiste/pas", "/nexiste/pas/ici", "/nexiste/search", "/FR"] {
        let (status, _, cookie, html) = get(&app, uri, &headers).await?;
        assert_eq!((status, cookie), (StatusCode::NOT_FOUND, false), "{uri}");
        assert!(html.contains("<html lang=\"fr\"") && html.contains("Aller à l&#39;accueil"), "{uri} {html}");
    }
    let (status, _, _, html) = get(&app, "/ar/x", &headers).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(html.contains("<html lang=\"ar\"") && !html.contains("<a href=\"/\">"), "{html}");
    Ok(())
}

/// La page ne dit rien de plus que le 404 : la même pour une demande inconnue et pour un écran sans le droit.
#[tokio::test]
async fn ac_p1_t22_unknown_address_reveals_nothing() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let cookie = signed_in(&pool).await?;
    let headers = [("accept", HTML), ("accept-language", "fr"), ("cookie", cookie.as_str())];
    let unknown = get(&app, "/c/WS-999", &headers).await?;
    assert_eq!(unknown.0, StatusCode::NOT_FOUND);
    assert!(unknown.3.contains("Page introuvable") && !unknown.3.contains("Aicha"), "{}", unknown.3);
    // Le même contenu pour un visiteur sans session, tous en-têtes compris.
    let mut seen = Vec::new();
    for who in [&headers[..], &headers[..2]] {
        let mut request = Request::get("/nulle/part/ici/du/tout");
        for (name, value) in who {
            request = request.header(*name, *value);
        }
        seen.push(app.clone().oneshot(request.body(Body::empty())?).await?.headers().clone());
    }
    assert_eq!(seen.first(), seen.last());
    for hidden in ["/admin/settings", "/admin/catalogue", "/nulle/part/ici/du/tout"] {
        assert_eq!(get(&app, hidden, &headers).await?, unknown, "{hidden}");
    }
    Ok(())
}

/// Droit refusé (AC-NAV-5) : la page le dit, dans la langue du navigateur ; un script garde sa réponse vide.
#[tokio::test]
async fn ac_p1_t22_refused_screen_says_so_instead_of_blank_page() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let cookie = signed_in(&pool).await?;
    sqlx::query("UPDATE agents SET role = 'viewer'").execute(&pool).await?;
    let file = "/c/WS-1/a/00000000-0000-4000-8000-000000000000";
    for (language, title) in [("fr", "Accès refusé"), ("en", "Access denied"), ("ar", "الدخول غير مسموح")]
    {
        let headers = [("accept", HTML), ("accept-language", language), ("cookie", cookie.as_str())];
        let (status, cache, set, html) = get(&app, file, &headers).await?;
        assert_eq!((status, cache.as_str(), set), (StatusCode::FORBIDDEN, "no-store", false));
        assert!(html.contains(&format!("<h1>{title}</h1>")), "{html}");
        assert!(html.contains(&format!("<html lang=\"{language}\"")) && html.contains("<a href=\"/\">"), "{html}");
        assert!(!html.contains("<script") && !html.contains("Aicha"), "{html}");
    }
    for headers in
        [&[("cookie", cookie.as_str())][..], &[("accept", HTML), ("hx-request", "true"), ("cookie", cookie.as_str())]]
    {
        let (status, _, _, body) = get(&app, file, headers).await?;
        assert_eq!((status, body.as_str()), (StatusCode::FORBIDDEN, ""), "{headers:?}");
    }
    // Un envoi refusé par la protection CSRF n'est pas un droit manquant : la page ne le remplace pas.
    let post = Request::post("/c/WS-1/note").header("accept", HTML).header("cookie", cookie.as_str());
    let res = app.clone().oneshot(post.body(Body::empty())?).await?;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(to_bytes(res.into_body(), 1 << 16).await?.len(), 0);
    Ok(())
}

/// P2-T56b : toutes les connexions à la base sont prises trop longtemps. Une lecture dit « page indisponible » (503,
/// quand revenir), dans la langue du navigateur ; un envoi garde son 500, et une vraie panne aussi.
#[tokio::test]
async fn ac_p2_t56_a_crowded_database_is_a_503_that_says_when_to_come_back() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let cookie = signed_in(&pool).await?;
    let narrow = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_millis(50))
        .connect_with((*pool.connect_options()).clone())
        .await?;
    let app = app(&narrow)?;
    let ask = async |method: &str, uri: &str, headers: &[(&str, &str)]| -> R<(StatusCode, Option<String>, String)> {
        let mut request = Request::builder().method(method).uri(uri).header(header::COOKIE, &cookie);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let res = app.clone().oneshot(request.body(Body::empty())?).await?;
        let retry = res.headers().get(header::RETRY_AFTER).map(|v| v.to_str().map(str::to_owned)).transpose()?;
        let status = res.status();
        Ok((status, retry, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
    };
    let held = narrow.acquire().await?;
    let five = Some("5".to_owned());
    for (language, title) in [
        ("fr", "Page indisponible pour le moment"),
        ("en", "Page unavailable right now"),
        ("ar", "الصفحة غير متاحة حاليا"),
    ] {
        for uri in ["/inbox", "/c/WS-1", "/bot"] {
            let (status, retry, html) = ask("GET", uri, &[("accept", HTML), ("accept-language", language)]).await?;
            assert_eq!((status, &retry), (StatusCode::SERVICE_UNAVAILABLE, &five), "{uri}");
            assert!(html.contains(&format!("<h1>{title}</h1>")) && html.contains("<a href=\"\">"), "{html}");
        }
    }
    // Échange htmx : le même refus, sans page.
    let quiet = ask("GET", "/inbox", &[("accept", HTML), ("hx-request", "true")]).await?;
    assert_eq!(quiet, (StatusCode::SERVICE_UNAVAILABLE, five, String::new()));
    // Un envoi a pu commencer : il ne dit pas « réessayez ».
    let sent = ask("POST", "/logout", &[("origin", ORIGIN), ("sec-fetch-site", "same-origin")]).await?;
    assert!(sent.0 != StatusCode::SERVICE_UNAVAILABLE && sent.1.is_none(), "{sent:?}");
    drop(held);
    assert_eq!(ask("GET", "/inbox", &[("accept", HTML)]).await?.0, StatusCode::OK, "la place revient seule");
    narrow.close().await;
    let broken = ask("GET", "/inbox", &[("accept", HTML)]).await?;
    assert_eq!((broken.0, broken.1), (StatusCode::INTERNAL_SERVER_ERROR, None), "une panne reste une panne");
    Ok(())
}

/// P2-T56b : la session a eu sa connexion, la page n'a pas la suivante. Chaque écran le dit, quel que soit le module de
/// `store` qui l'attendait.
#[tokio::test]
async fn ac_p2_t56_a_page_that_lacks_its_second_connection_is_a_503_too() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let cookie = signed_in(&pool).await?;
    // Un propriétaire ouvre des écrans que l'agent ne voit pas.
    sqlx::query("UPDATE agents SET role = 'owner'").execute(&pool).await?;
    let member: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('b@example.org', 'Bilal', 'agent')
         RETURNING '/admin/team/' || id",
    )
    .fetch_one(&pool)
    .await?;
    for (uri, served) in [
        ("/inbox", 1),
        ("/inbox", 2),
        ("/kb", 1),
        ("/kb", 2),
        ("/responses", 1),
        ("/responses", 2),
        ("/admin/catalogue", 1),
        ("/admin/audit", 1),
        ("/admin/audit/export", 1),
        ("/reports", 1),
        (&member, 1),
    ] {
        // Après `served` connexions rendues, la suivante n'arrive jamais à temps.
        let left = Arc::new(AtomicI32::new(served));
        let narrow = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(std::time::Duration::from_millis(500))
            .before_acquire(move |_, _| {
                let free = left.fetch_sub(1, Ordering::SeqCst) > 0;
                Box::pin(async move {
                    if !free {
                        std::future::pending::<()>().await;
                    }
                    Ok(true)
                })
            })
            .connect_with((*pool.connect_options()).clone())
            .await?;
        let (status, ..) = get(&app_reports(&narrow)?, uri, &[("accept", HTML), ("cookie", &cookie)]).await?;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri} après {served} connexion(s)");
        assert_eq!(
            get(&app_reports(&pool)?, uri, &[("accept", HTML), ("cookie", &cookie)]).await?.0,
            StatusCode::OK,
            "{uri}"
        );
    }
    Ok(())
}

/// P2-T56b : une base arrêtée finit, dans sqlx, par la même attente trop longue qu'une base pleine. La page ne parle donc
/// pas d'affluence comme d'un fait.
#[tokio::test]
async fn ac_p2_t56_a_stopped_database_is_not_called_a_crowd() -> R<()> {
    let port = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let stopped = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(300))
        .connect_lazy(&format!("postgres://app_rw@127.0.0.1:{port}/waqf"))?;
    let (token, _) = new_session_token()?;
    let cookie = format!("__Host-sid={}", token.as_str());
    let (status, _, _, html) =
        get(&app(&stopped)?, "/inbox", &[("accept", HTML), ("accept-language", "fr"), ("cookie", &cookie)]).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(html.contains("<h1>Page indisponible pour le moment</h1>"), "{html}");
    Ok(())
}
