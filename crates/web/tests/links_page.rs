//! P2-T37c : page `/admin/links`, les sites autorisés réglés par le propriétaire, avec sa clé. Données inventées, domaines `example.*`.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use data_encoding::BASE64URL_NOPAD;
use domain::Timestamp;
use sqlx::PgPool;
use store::sessions::{ReauthPurpose, ReauthTokenHash};
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
/// 30 novembre 2026.
const NOW: i64 = 1_796_000_000_000_000;
const TOKEN: [u8; 32] = [7; 32];
const PAGE: &str = "/admin/links";
const CONFIRM: &str = "/admin/links/confirm";
const NEW: &str = "/admin/links/confirm?links=www.example.org%2Faide%0D%0Ahttps%3A%2F%2Fvideos.example.net";

fn settings() -> R<Settings> {
    Ok(Settings {
        public_origin: PublicOrigin::parse(ORIGIN)?,
        client_ip: ClientIpSource::parse("proxy", &PublicOrigin::parse(ORIGIN)?)?,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: domain::response::AllowedLinks::parse(&["serveur.example.org/aide"])?,
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    })
}

fn app(pool: &PgPool) -> R<Router> {
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router_with_reports(settings()?, pool.clone(), clock, pool.clone())?)
}

/// Session complète d'un compte de ce rôle, ouverte à NOW.
async fn account(pool: &PgPool, role: &str, seed: u8) -> R<String> {
    sqlx::query(
        "WITH a AS (INSERT INTO agents (email, display_name, role, created_at)
                    VALUES ($3 || '@example.org', $3, $3::agent_role, '2026-01-01') RETURNING id)
         INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind)
         SELECT sha256($1), id, t, t, t + interval '7 days', 'full' FROM a, to_timestamp($2 / 1000000) AS t",
    )
    .bind([seed; 32].as_slice())
    .bind(NOW)
    .bind(role)
    .execute(pool)
    .await?;
    Ok(format!("__Host-sid={}", BASE64URL_NOPAD.encode(&[seed; 32])))
}

/// La personne vient de toucher sa clé pour les réglages sensibles.
async fn key(pool: &PgPool) -> R {
    sqlx::query("UPDATE sessions SET reauth_at = to_timestamp($1::bigint / 1000000), reauth_token_hash = $2")
        .bind(NOW)
        .bind(ReauthTokenHash::of(&TOKEN, ReauthPurpose::SensitiveSettings).as_bytes().as_slice())
        .execute(pool)
        .await?;
    Ok(())
}

async fn get(app: &Router, path: &str, who: &str) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(Request::get(path).header(header::COOKIE, who).body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Ce que le script envoie une fois la clé touchée (`token`).
async fn save(app: &Router, who: &str, (version, links): (i64, &str), token: bool) -> R<StatusCode> {
    let res = app.clone().oneshot(Request::get("/login").header(header::COOKIE, who).body(Body::empty())?).await?;
    let cookie = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let mut req = Request::post(CONFIRM)
        .header(header::COOKIE, format!("{cookie}; {who}"))
        .header("HX-CSRF", after.split('"').next().ok_or("jeton mal formé")?)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json");
    if token {
        req = req.header("X-Waqf-Reauth", BASE64URL_NOPAD.encode(&TOKEN));
    }
    let body = format!(r#"{{"version":"{version}","links":"{links}"}}"#);
    Ok(app.clone().oneshot(req.body(Body::from(body))?).await?.status())
}

async fn stored(pool: &PgPool) -> R<(i64, Option<Vec<String>>)> {
    Ok(sqlx::query_as("SELECT links_version, allowed_links FROM service_settings").fetch_one(pool).await?)
}

/// D17 et D20 : un agent ne voit rien ; un administrateur lit ; un propriétaire change. Dans les trois langues.
#[tokio::test]
async fn ac_p2_t37_links_read_by_admins_changed_by_owners() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    for (seed, role) in [(1, "viewer"), (2, "agent")] {
        let who = account(&pool, role, seed).await?;
        key(&pool).await?;
        for path in [PAGE, NEW] {
            assert_eq!(get(&app, path, &who).await?.0, StatusCode::NOT_FOUND, "{role} {path}");
        }
        assert_eq!(save(&app, &who, (0, "www.example.org/"), true).await?, StatusCode::NOT_FOUND, "{role}");
    }
    let admin = account(&pool, "admin", 3).await?;
    let (status, html) = get(&app, PAGE, &admin).await?;
    assert_eq!(status, StatusCode::OK);
    for said in ["Seul un propriétaire", " readonly>", ">\nserveur.example.org/aide</textarea>"] {
        assert!(html.contains(said), "{said} : {html}");
    }
    assert!(!html.contains("Voir l&#39;effet"), "{html}");
    let (_, home) = get(&app, "/admin?q=autorises", &admin).await?;
    assert!(home.contains(r#"href="/admin/links""#) && home.contains("1 en service"), "{home}");
    key(&pool).await?;
    assert_eq!(get(&app, NEW, &admin).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(save(&app, &admin, (0, "www.example.org/"), true).await?, StatusCode::NOT_FOUND);
    let owner = account(&pool, "owner", 4).await?;
    let (_, html) = get(&app, PAGE, &owner).await?;
    assert!(!html.contains(" readonly>") && html.contains("Voir l&#39;effet"), "{html}");
    for (lang, title) in [("fr", "Sites autorisés"), ("en", "Allowed sites"), ("ar", "المواقع المسموح بها")]
    {
        for path in [PAGE, NEW, "/admin/links/confirm?links=%3F", "/admin/links/confirm?links=serveur.example.org/aide"]
        {
            let (_, html) = get(&app, path, &format!("{owner}; __Host-waqf-lang={lang}")).await?;
            assert!(!html.contains(">links-"), "clé non traduite, {lang} : {html}");
            assert!(path != PAGE || html.contains(&format!("<h1>{title}</h1>")), "{lang} : {html}");
        }
    }
    assert_eq!(stored(&pool).await?, (0, None));
    Ok(())
}

/// Voir l'effet, toucher sa clé, enregistrer ; l'écran des réponses suit sans redémarrer. Saisie refusée gardée, page périmée et
/// signature réutilisée refusées.
#[tokio::test]
async fn ac_p2_t37_links_changed_with_the_key() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    let (status, html) =
        get(&app, "/admin/links/confirm?links=www.example.org%0Ahttp%3A%2F%2Fexample.net", &owner).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    for said in [
        "Adresse refusée : ",
        "http://example.net",
        ">\nwww.example.org\nhttp://example.net</textarea>",
        r#"aria-invalid="true""#,
    ] {
        assert!(html.contains(said), "{said} : {html}");
    }
    let (_, html) = get(&app, "/admin/links/confirm?links=serveur.example.org/aide", &owner).await?;
    assert!(html.contains("La liste reste la même") && html.contains(r#"id="settings-links""#), "{html}");
    let (_, html) = get(&app, NEW, &owner).await?;
    let part = |id: &str| -> R<String> {
        Ok(html
            .split_once(&format!(r#"<ul id="{id}">"#))
            .ok_or("liste absente")?
            .1
            .split("</ul>")
            .next()
            .unwrap_or_default()
            .to_owned())
    };
    let (added, removed) = (part("liens-ajoutes")?, part("liens-retires")?);
    assert!(added.contains(">www.example.org/aide<") && added.contains(">videos.example.net/<"), "{added}");
    assert_eq!((added.matches("<li>").count(), removed.matches("<li>").count()), (2, 1));
    assert!(removed.contains(">serveur.example.org/aide<"), "{removed}");
    for said in
        [r#"data-purpose="sensitive_settings""#, r#"name="links" value="videos.example.net/ www.example.org/aide""#]
    {
        assert!(html.contains(said), "{said} : {html}");
    }
    assert!(!html.contains(r#"id="bot-arrete""#) && !html.contains(r#"id="reponses-dehors""#), "{html}");
    let new = "www.example.org/aide videos.example.net/";
    assert_eq!(save(&app, &owner, (0, new), false).await?, StatusCode::UNAUTHORIZED);
    key(&pool).await?;
    assert_eq!(save(&app, &owner, (0, "http://example.net"), true).await?, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(save(&app, &owner, (5, new), true).await?, StatusCode::CONFLICT);
    assert_eq!(save(&app, &owner, (0, new), true).await?, StatusCode::NO_CONTENT);
    assert_eq!(save(&app, &owner, (1, "example.org"), true).await?, StatusCode::UNAUTHORIZED, "usage unique");
    let kept = vec!["videos.example.net/".to_owned(), "www.example.org/aide".to_owned()];
    assert_eq!(stored(&pool).await?, (1, Some(kept)));
    let (_, html) = get(&app, "/admin/links?saved=1", &owner).await?;
    assert!(html.contains("Réglages enregistrés.") && html.contains("www.example.org/aide</textarea>"), "{html}");
    // L'ordre des lignes ne compte pas.
    assert!(get(&app, NEW, &owner).await?.1.contains("Aucun changement"));
    // Un collègue a enregistré depuis l'ouverture de la page : dit, et la saisie reste.
    assert!(html.contains(r#"name="version" value="1""#), "{html}");
    let (status, html) = get(&app, "/admin/links/confirm?version=0&links=neuf.example.org", &owner).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        html.contains("Un collègue a changé la liste") && html.contains(">\nneuf.example.org</textarea>"),
        "{html}"
    );
    assert_eq!(get(&app, "/admin/links/confirm?version=1&links=neuf.example.org", &owner).await?.0, StatusCode::OK);
    let (_, html) = get(&app, "/admin/audit", &owner).await?;
    assert!(html.contains("sites autorisés") && html.contains("ajoutés") && html.contains("retirés"), "{html}");
    // Compte changé il y a peu, délai de sécurité coché : dit dès la page de confirmation, puis refusé.
    testkit::bot::delay(&pool, 24, "risky").await?;
    sqlx::query("UPDATE agents SET security_changed_at = to_timestamp($1::bigint / 1000000)")
        .bind(NOW)
        .execute(&pool)
        .await?;
    let (_, html) = get(&app, "/admin/links/confirm?links=", &owner).await?;
    assert!(!html.contains(r#"id="settings-links""#) && html.contains("UTC</time>"), "{html}");
    key(&pool).await?;
    assert_eq!(save(&app, &owner, (1, ""), true).await?, StatusCode::CONFLICT);
    assert_eq!(stored(&pool).await?.0, 1);
    Ok(())
}
