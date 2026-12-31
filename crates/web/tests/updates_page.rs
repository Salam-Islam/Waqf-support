//! P2-T52b : page `/admin/updates`, les mises à jour réglées par le propriétaire, avec sa clé. Données inventées, domaines `example.*`.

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
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings, Version};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
/// 30 novembre 2026.
const NOW: i64 = 1_796_000_000_000_000;
const TOKEN: [u8; 32] = [7; 32];
const PAGE: &str = "/admin/updates";
const CONFIRM: &str = "/admin/updates/confirm";
const EVERY: &str = "/admin/updates/confirm?updates_mode=every&updates_hour=4";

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

/// L'application, qui porte la version `running`.
fn app(pool: &PgPool, running: &str) -> R<Router> {
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    let options =
        web::Options { version: Version::parse(running)?, reports: Some(pool.clone()), ..web::Options::default() };
    Ok(web::router_with_options(settings()?, pool.clone(), clock, options)?)
}

/// La même, dans un cluster, avec les versions d'une copie du dépôt.
fn in_cluster(pool: &PgPool, running: &str) -> R<Router> {
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    let options = web::Options {
        version: Version::parse(running)?,
        cluster: Some(web::Cluster::new("support", "waqf-secrets")?),
        source: web::Source::parse("ghcr.io/autre-asso/support")?,
        ..web::Options::default()
    };
    Ok(web::router_with_options(settings()?, pool.clone(), clock, options)?)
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
async fn save(app: &Router, who: &str, (version, mode, hour): (i64, &str, &str), token: bool) -> R<StatusCode> {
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
    let body = format!(r#"{{"version":"{version}","updates_mode":"{mode}","updates_hour":"{hour}"}}"#);
    Ok(app.clone().oneshot(req.body(Body::from(body))?).await?.status())
}

async fn stored(pool: &PgPool) -> R<(i64, String, i32)> {
    let sql = "SELECT updates_version, updates_mode, updates_hour FROM service_settings";
    Ok(sqlx::query_as(sql).fetch_one(pool).await?)
}

/// D17 et D20 : un agent ne voit rien ; un administrateur lit ; un propriétaire change. Dans les trois langues.
#[tokio::test]
async fn ac_p2_t52_updates_read_by_admins_changed_by_owners() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, "0.9.0")?;
    for (seed, role) in [(1, "viewer"), (2, "agent")] {
        let who = account(&pool, role, seed).await?;
        key(&pool).await?;
        for path in [PAGE, EVERY] {
            assert_eq!(get(&app, path, &who).await?.0, StatusCode::NOT_FOUND, "{role} {path}");
        }
        assert_eq!(save(&app, &who, (0, "every", "4"), true).await?, StatusCode::NOT_FOUND, "{role}");
    }
    let admin = account(&pool, "admin", 3).await?;
    let (status, html) = get(&app, PAGE, &admin).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        html.contains("Seul un propriétaire") && html.contains(r#"value="tell" required checked disabled"#),
        "{html}"
    );
    assert_eq!((html.matches(" disabled").count(), html.contains("Voir l&#39;effet")), (5, false), "{html}");
    let (_, home) = get(&app, "/admin?q=mises", &admin).await?;
    assert!(home.contains(r#"href="/admin/updates""#) && home.contains("Prévenir seulement"), "{home}");
    key(&pool).await?;
    assert_eq!(get(&app, EVERY, &admin).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(save(&app, &admin, (0, "every", "4"), true).await?, StatusCode::NOT_FOUND);
    let owner = account(&pool, "owner", 4).await?;
    for (lang, title) in [("fr", "Mises à jour"), ("en", "Updates"), ("ar", "التحديثات")] {
        for path in [PAGE, EVERY] {
            let (_, html) = get(&app, path, &format!("{owner}; __Host-waqf-lang={lang}")).await?;
            assert!(!html.contains(">updates-") && !html.contains("setting-up"), "clé non traduite, {lang} : {html}");
            assert!(path == EVERY || html.contains(&format!("<h1>{title}</h1>")), "{lang} : {html}");
        }
    }
    assert_eq!(stored(&pool).await?, (0, "tell".to_owned(), 3));
    Ok(())
}

/// La page de confirmation dit ce que le choix change, puis la clé l'enregistre ; page périmée et valeurs inconnues refusées.
#[tokio::test]
async fn ac_p2_t52_updates_changed_with_the_key() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, "0.9.0")?;
    let owner = account(&pool, "owner", 1).await?;
    let (status, html) = get(&app, EVERY, &owner).await?;
    assert_eq!(status, StatusCode::OK);
    for said in [
        "<td>Prévenir seulement</td><td>Installer toutes les versions</td>",
        "<td>03:00</td><td>04:00</td>",
        "Chaque version s’installe seule",
        r#"data-purpose="sensitive_settings""#,
        r#"name="updates_mode" value="every""#,
        r#"name="updates_hour" value="4""#,
    ] {
        assert!(html.contains(said), "{said} : {html}");
    }
    assert_eq!(save(&app, &owner, (0, "every", "4"), false).await?, StatusCode::UNAUTHORIZED);
    key(&pool).await?;
    for wrong in [(0, "every", "24"), (0, "all", "4"), (0, "every", "")] {
        assert_eq!(save(&app, &owner, wrong, true).await?, StatusCode::UNPROCESSABLE_ENTITY, "{wrong:?}");
    }
    assert_eq!(save(&app, &owner, (5, "every", "4"), true).await?, StatusCode::CONFLICT);
    assert_eq!(save(&app, &owner, (0, "every", "4"), true).await?, StatusCode::NO_CONTENT);
    assert_eq!(save(&app, &owner, (1, "tell", "4"), true).await?, StatusCode::UNAUTHORIZED, "usage unique");
    assert_eq!(stored(&pool).await?, (1, "every".to_owned(), 4));
    let (_, html) = get(&app, "/admin/updates?saved=1", &owner).await?;
    assert!(html.contains(r#"<p role="status" class="fait">Réglages enregistrés."#), "{html}");
    assert!(html.contains(r#"value="every" required checked"#), "{html}");
    assert!(get(&app, EVERY, &owner).await?.1.contains("Aucun changement"));
    let (status, html) = get(&app, &format!("{CONFIRM}?updates_mode=frozen&updates_hour=24"), &owner).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("Valeur hors des limites : Heure de la vérification"), "{html}");
    assert!(
        html.contains(r#"value="24""#) && html.contains(r#"value="frozen" required checked"#),
        "saisie gardée : {html}"
    );
    assert!(
        html.contains(r#"<p role="alert" id="reglage-erreur""#) && html.contains(r#"aria-invalid="true""#),
        "{html}"
    );
    let (status, _) = get(&app, &format!("{CONFIRM}?updates_mode=all&updates_hour=4"), &owner).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (_, html) = get(&app, "/admin/audit", &owner).await?;
    for said in ["heure des mises à jour", "installer toutes les versions"] {
        assert!(html.contains(said), "{said} : {html}");
    }
    Ok(())
}

/// La page dit la version qui attend, si elle corrige une faille, si elle demande un geste, et quand le serveur a vérifié.
#[tokio::test]
async fn ac_p2_t52_waiting_version_shown() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let owner = account(&pool, "owner", 1).await?;
    let old = app(&pool, "0.9.0+0123456789ab")?;
    let (_, html) = get(&old, PAGE, &owner).await?;
    assert!(html.contains("n’a encore jamais vérifié") && !html.contains("update.sh"), "{html}");
    let found = async |hours: i64, version: Option<&str>, flaw: bool, by_hand: bool| {
        sqlx::query(
            "UPDATE service_settings SET updates_checked_at = to_timestamp($1::bigint / 1000000) - $2 * interval '1 hour',
               updates_found = $3, updates_security = CASE WHEN $3 IS NOT NULL THEN $4 END,
               updates_by_hand = CASE WHEN $3 IS NOT NULL THEN $5 END",
        )
        .bind(NOW)
        .bind(hours)
        .bind(version.map(str::to_owned))
        .bind(flaw)
        .bind(by_hand)
        .execute(&pool)
        .await
    };
    found(50, None, false, false).await?;
    let (_, html) = get(&old, PAGE, &owner).await?;
    assert!(html.contains("Aucune version plus récente. Dernière vérification"), "{html}");
    found(51, None, false, false).await?;
    let (_, html) = get(&old, PAGE, &owner).await?;
    assert!(html.contains("Le serveur ne vérifie plus") && !html.contains("Aucune version plus récente"), "{html}");

    let (flaw, by_hand) = ("Elle corrige une faille", "Elle ne s’installera pas seule");
    for (security, hand) in [(false, false), (true, false), (false, true)] {
        found(1, Some("0.10.0"), security, hand).await?;
        let (_, html) = get(&old, PAGE, &owner).await?;
        let plain = html.replace(['\u{2068}', '\u{2069}'], "");
        assert!(plain.contains("La version 0.10.0 est disponible") && html.contains("update.sh"), "{html}");
        assert!(html.contains(r#"href="https://github.com/salam-islam/waqf-support/releases/tag/v0.10.0""#), "{html}");
        assert_eq!((html.contains(flaw), html.contains(by_hand)), (security, hand), "{html}");
        assert!(!html.contains("Aucune version plus récente"), "{html}");
    }
    let (_, home) = get(&old, "/admin?q=mises", &owner).await?;
    assert!(home.replace(['\u{2068}', '\u{2069}'], "").contains("La version 0.10.0 est disponible"), "{home}");
    // Installée à la main depuis : elle n'attend plus. Une image de développement n'a pas de numéro à comparer.
    for (running, waits) in
        [("0.10.0", false), ("0.10.0+0123456789ab", false), ("1.0.0", false), ("0.9.9", true), ("", true)]
    {
        let (_, html) = get(&app(&pool, running)?, PAGE, &owner).await?;
        assert_eq!(html.contains(r#"id="en-attente""#), waits, "{running} : {html}");
    }
    Ok(())
}

/// P2-T53e : dans un cluster, la page prévient et mène au guide ; elle ne propose ni commande de machine, ni installation automatique.
#[tokio::test]
async fn ac_p2_t53_updates_page_in_a_cluster() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let owner = account(&pool, "owner", 1).await?;
    let app = in_cluster(&pool, "0.9.0")?;
    // Choix venu d'une machine, par une copie : il vaut « prévenir ».
    sqlx::query("UPDATE service_settings SET updates_mode = 'every', updates_hour = 5").execute(&pool).await?;
    let (_, html) = get(&app, PAGE, &owner).await?;
    assert!(
        html.contains("Rien ne s’y installe seul") && html.contains("éteinte dans les réglages du chart"),
        "{html}"
    );
    assert!(html.contains(r#"value="tell" required checked"#) && html.contains(r#"value="frozen" required"#), "{html}");
    assert!(!html.contains(r#"value="every""#) && !html.contains(r#"value="security""#), "{html}");
    assert!(html.contains(r#"<input type="hidden" name="updates_hour" value="5">"#), "{html}");
    assert_eq!(html.matches(r#"name="updates_hour""#).count(), 1, "{html}");
    let (_, home) = get(&app, "/admin?q=mises", &owner).await?;
    assert!(home.contains("Prévenir seulement"), "{home}");
    sqlx::query(
        "UPDATE service_settings SET updates_checked_at = to_timestamp($1::bigint / 1000000), updates_found = '0.10.0',
           updates_security = true, updates_by_hand = true",
    )
    .bind(NOW)
    .execute(&pool)
    .await?;
    for lang in ["fr", "en", "ar"] {
        let (_, html) = get(&app, PAGE, &format!("{owner}; __Host-waqf-lang={lang}")).await?;
        for link in ["releases/tag/v0.10.0", "blob/v0.10.0/docs/KUBERNETES.md"] {
            assert!(html.contains(&format!(r#"href="https://github.com/autre-asso/support/{link}""#)), "{html}");
        }
        assert!(!html.contains("update.sh") && !html.contains(">updates-") && !html.contains("salam-islam"), "{html}");
    }
    let (_, html) = get(&app, PAGE, &owner).await?;
    assert!(html.contains("Elle corrige une faille") && !html.contains("Elle ne s’installera pas seule"), "{html}");

    let confirm = |mode: &str| format!("{CONFIRM}?updates_mode={mode}&updates_hour=5");
    for mode in ["every", "security"] {
        assert_eq!(get(&app, &confirm(mode), &owner).await?.0, StatusCode::UNPROCESSABLE_ENTITY, "{mode}");
        key(&pool).await?;
        assert_eq!(save(&app, &owner, (0, mode, "5"), true).await?, StatusCode::UNPROCESSABLE_ENTITY, "{mode}");
    }
    assert!(get(&app, &confirm("tell"), &owner).await?.1.contains("Aucun changement"));
    let (_, html) = get(&app, &confirm("frozen"), &owner).await?;
    assert!(html.contains("<td>Garder la version actuelle</td>") && !html.contains("<td>05:00</td>"), "{html}");
    assert_eq!(save(&app, &owner, (0, "frozen", "5"), true).await?, StatusCode::NO_CONTENT);
    assert_eq!(stored(&pool).await?, (1, "frozen".to_owned(), 5));
    Ok(())
}
