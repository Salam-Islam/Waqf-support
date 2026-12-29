//! P2-T40c : page `/admin/sessions`, la durée des connexions réglée par le propriétaire, avec sa clé. Données inventées, domaines `example.*`.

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
const PAGE: &str = "/admin/sessions";
const CONFIRM: &str = "/admin/sessions/confirm";
const SHORT: &str = "/admin/sessions/confirm?signed_in_idle_hours=2&signed_in_max_days=3";

fn settings() -> R<Settings> {
    Ok(Settings {
        public_origin: PublicOrigin::parse(ORIGIN)?,
        client_ip: ClientIpSource::parse("proxy", &PublicOrigin::parse(ORIGIN)?)?,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: domain::response::AllowedLinks::default(),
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
async fn save(app: &Router, who: &str, values: [i64; 3], token: bool) -> R<StatusCode> {
    let res = app.clone().oneshot(Request::get("/login").header(header::COOKIE, who).body(Body::empty())?).await?;
    let cookie = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let [version, idle, days] = values;
    let mut req = Request::post(CONFIRM)
        .header(header::COOKIE, format!("{cookie}; {who}"))
        .header("HX-CSRF", after.split('"').next().ok_or("jeton mal formé")?)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json");
    if token {
        req = req.header("X-Waqf-Reauth", BASE64URL_NOPAD.encode(&TOKEN));
    }
    let body = format!(r#"{{"version":{version},"signed_in_idle_hours":{idle},"signed_in_max_days":{days}}}"#);
    Ok(app.clone().oneshot(req.body(Body::from(body))?).await?.status())
}

async fn stored(pool: &PgPool) -> R<(i64, i32, i32)> {
    let sql = "SELECT signed_in_version, signed_in_idle_hours, signed_in_max_days FROM service_settings";
    Ok(sqlx::query_as(sql).fetch_one(pool).await?)
}

/// D17 et D20 : un agent ne voit rien ; un administrateur lit ; un propriétaire change. Dans les trois langues.
#[tokio::test]
async fn ac_p2_t40_sessions_read_by_admins_changed_by_owners() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    for (seed, role) in [(1, "viewer"), (2, "agent")] {
        let who = account(&pool, role, seed).await?;
        key(&pool).await?;
        for path in [PAGE, SHORT] {
            assert_eq!(get(&app, path, &who).await?.0, StatusCode::NOT_FOUND, "{role} {path}");
        }
        assert_eq!(save(&app, &who, [0, 2, 3], true).await?, StatusCode::NOT_FOUND, "{role}");
    }
    let admin = account(&pool, "admin", 3).await?;
    let (status, html) = get(&app, PAGE, &admin).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Seul un propriétaire") && html.contains(r#"value="12""#), "{html}");
    assert_eq!((html.matches(" disabled").count(), html.contains("Voir l&#39;effet")), (2, false), "{html}");
    let (_, home) = get(&app, "/admin?q=connexions", &admin).await?;
    assert!(home.contains(r#"href="/admin/sessions""#) && home.contains("12 heures · 7 jours"), "{home}");
    key(&pool).await?;
    assert_eq!(get(&app, SHORT, &admin).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(save(&app, &admin, [0, 2, 3], true).await?, StatusCode::NOT_FOUND);
    let owner = account(&pool, "owner", 4).await?;
    for (lang, title) in [("fr", "Durée des connexions"), ("en", "How long sign-ins last"), ("ar", "مدة الجلسات")]
    {
        for path in [PAGE, SHORT] {
            let (_, html) = get(&app, path, &format!("{owner}; __Host-waqf-lang={lang}")).await?;
            assert!(
                !html.contains(">sessions-") && !html.contains("setting-session"),
                "clé non traduite, {lang} : {html}"
            );
            assert!(path == SHORT || html.contains(&format!("<h1>{title}</h1>")), "{lang} : {html}");
        }
    }
    assert_eq!(stored(&pool).await?, (0, 12, 7));
    Ok(())
}

/// Raccourcir demande une confirmation, qui compte les connexions arrêtées, puis la clé ; l'effet vaut à la requête suivante, sur
/// ce navigateur aussi. Une page périmée et une durée hors bornes sont refusées.
#[tokio::test]
async fn ac_p2_t40_sessions_shortened_with_the_key() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    let agent = account(&pool, "agent", 2).await?;
    let idle = "UPDATE sessions SET created_at = created_at - interval '3 hours', last_seen_at = last_seen_at - interval '3 hours',
                  expires_at = expires_at - interval '3 hours' WHERE agent_id = (SELECT id FROM agents WHERE role = 'agent')";
    sqlx::query(idle).execute(&pool).await?;
    let (status, html) = get(&app, SHORT, &owner).await?;
    assert_eq!(status, StatusCode::OK);
    for said in [
        "<td>12 heures</td><td>2 heures</td>",
        "<td>7 jours</td><td>3 jours</td>",
        "1 connexion ouverte (peut-être la vôtre) s’arrête",
        r#"data-purpose="sensitive_settings""#,
        r#"name="signed_in_idle_hours" value="2""#,
        r#"name="signed_in_max_days" value="3""#,
    ] {
        assert!(html.contains(said), "{said} : {html}");
    }
    let (_, html) = get(&app, &format!("{CONFIRM}?signed_in_idle_hours=4&signed_in_max_days=7"), &owner).await?;
    assert!(html.contains("Aucune connexion ouverte ne s’arrête"), "{html}");
    assert_eq!(save(&app, &owner, [0, 2, 3], false).await?, StatusCode::UNAUTHORIZED);
    key(&pool).await?;
    assert_eq!(save(&app, &owner, [0, 13, 3], true).await?, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(save(&app, &owner, [5, 2, 3], true).await?, StatusCode::CONFLICT);
    assert_eq!(save(&app, &owner, [0, 2, 3], true).await?, StatusCode::NO_CONTENT);
    assert_eq!(save(&app, &owner, [1, 2, 4], true).await?, StatusCode::UNAUTHORIZED, "usage unique");
    assert_eq!(stored(&pool).await?, (1, 2, 3));
    assert_ne!(get(&app, "/inbox", &agent).await?.0, StatusCode::OK, "connexion arrêtée");
    let (_, html) = get(&app, "/admin/sessions?saved=1", &owner).await?;
    assert!(html.contains(r#"<p role="status" class="fait">Réglages enregistrés."#), "{html}");
    assert!(get(&app, SHORT, &owner).await?.1.contains("Aucun changement"));
    let (status, html) = get(&app, &format!("{CONFIRM}?signed_in_idle_hours=2&signed_in_max_days=8"), &owner).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        html.contains("Valeur hors des limites : Arrêter toute connexion") && html.contains(r#"value="8""#),
        "{html}"
    );
    assert_eq!(html.matches(r#"aria-invalid="true""#).count(), 1, "le champ à corriger");
    assert!(html.contains(r#"<p role="alert" id="reglage-erreur""#), "{html}");
    let (_, html) = get(&app, "/admin/audit", &owner).await?;
    for said in ["connexion inactive arrêtée après", "connexion arrêtée en tout après"] {
        assert!(html.contains(said), "{said} : {html}");
    }
    Ok(())
}
