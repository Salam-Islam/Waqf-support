//! P2-T36b : page `/admin/profiles`, un profil montré avant d'être appliqué. Données inventées, domaines `example.*`.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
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
/// 2026-11-30 00:53:20 UTC.
const NOW: i64 = 1_796_000_000_000_000;
const TOKEN: [u8; 32] = [7; 32];
const PAGE: &str = "/admin/profiles";
const CONFIRM: &str = "/admin/profiles/confirm";

fn app(pool: &PgPool) -> R<Router> {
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
    Ok(web::router(settings, pool.clone(), Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?)))?)
}

/// Session complète d'un compte de ce rôle, dont la sécurité n'a pas changé depuis longtemps.
async fn account(pool: &PgPool, role: &str, seed: u8) -> R<String> {
    sqlx::query(
        "WITH a AS (INSERT INTO agents (email, display_name, role, created_at, security_changed_at)
                    VALUES ($3 || '@example.org', $3, $3::agent_role, '2026-01-01', '2026-01-01') RETURNING id)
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
async fn save(app: &Router, who: &str, [version, routing, profile]: [&str; 3], token: bool) -> R<Response> {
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
    let body = format!(r#"{{"version":"{version}","routing":"{routing}","profile":"{profile}"}}"#);
    Ok(app.clone().oneshot(req.body(Body::from(body))?).await?)
}

async fn stored(pool: &PgPool) -> R<(i64, bool, Option<String>, Option<String>)> {
    let sql = "SELECT bot_version, routing_on, bot_second_person, bot_next_second_person FROM service_settings";
    Ok(sqlx::query_as(sql).fetch_one(pool).await?)
}

/// D17 et D20 : un agent ne voit rien ; un administrateur lit ; un propriétaire choisit. Dans les trois langues.
#[tokio::test]
async fn ac_p2_t36_profiles_read_by_admins_applied_by_owners() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let solo = format!("{CONFIRM}?profile=solo");
    for (seed, role) in [(1, "viewer"), (2, "agent"), (3, "admin")] {
        let who = account(&pool, role, seed).await?;
        key(&pool).await?;
        let expected = if role == "admin" { StatusCode::OK } else { StatusCode::NOT_FOUND };
        let (status, html) = get(&app, PAGE, &who).await?;
        assert_eq!(status, expected, "{role}");
        assert_eq!(get(&app, &solo, &who).await?.0, StatusCode::NOT_FOUND, "{role}");
        assert_eq!(save(&app, &who, ["0", "on", "solo"], true).await?.status(), StatusCode::NOT_FOUND, "{role}");
        if role == "admin" {
            assert!(html.contains("Seul un propriétaire applique un profil"), "{html}");
            assert_eq!((html.matches(" disabled").count(), html.contains("Voir l&#39;effet")), (3, false), "{html}");
        }
    }
    let owner = account(&pool, "owner", 4).await?;
    for lang in ["fr", "en", "ar"] {
        for path in [PAGE, solo.as_str()] {
            let (_, html) = get(&app, path, &format!("{owner}; __Host-waqf-lang={lang}")).await?;
            for key in [">profile", "> profile", ">bot-rules-", ">hub-", ">settings-"] {
                assert!(!html.contains(key), "{key} non traduite, {lang} : {html}");
            }
        }
    }
    let html = get(&app, PAGE, &owner).await?.1;
    assert!(html.contains("<b>Réglages choisis un par un</b>") && !html.contains("required checked"), "{html}");
    assert_eq!((html.matches(r#"type="radio""#).count(), html.contains(" disabled")), (3, false), "{html}");
    for path in [CONFIRM.to_owned(), format!("{CONFIRM}?profile=autre")] {
        let (status, html) = get(&app, &path, &owner).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}");
        assert!(html.contains(r#"role="alert""#) && html.contains("Choisissez un profil."), "{html}");
        assert!(html.contains(r#"aria-describedby="aide-profils erreur-profil""#), "{html}");
    }
    assert_eq!(stored(&pool).await?, (0, true, None, None));
    Ok(())
}

/// L'écran montre avant et après sans rien enregistrer, puis applique avec la clé. Une page périmée est refusée.
#[tokio::test]
async fn ac_p2_t36_profile_shows_before_applying() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    testkit::bot::delay(&pool, 24, "risky").await?;
    let owner = account(&pool, "owner", 1).await?;
    let ask = async |profile: &str| get(&app, &format!("{CONFIRM}?profile={profile}"), &owner).await;
    let risky = "Pour les changements à risque";
    let (status, html) = ask("small-team").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Appliquer le profil « Petite équipe »"), "{html}");
    assert!(html.contains("<td>Allumée</td><td>Coupée</td><td>tout de suite</td>"), "{html}");
    let alone = "Jamais : chacun publie seul";
    assert!(html.contains(&format!("<td>{risky}</td><td>{alone}</td><td>plus tard</td>")), "{html}");
    assert!(html.contains(r#"datetime="2026-12-01T00:54Z">2026-12-01 00:54 UTC"#), "{html}");
    assert!(html.contains("Un profil ne supprime rien") && html.contains("Une personne qui publie seule"), "{html}");
    assert!(!html.contains("Il faudra toujours deux") && !html.contains("celui-ci le remplace"), "{html}");
    assert!(html.contains(r#"data-purpose="sensitive_settings""#) && html.contains(r#"id="settings-profile""#));
    let html = ask("controlled").await?.1;
    assert!(html.contains("<td>Allumée</td><td>Allumée</td><td>pas de changement</td>"), "{html}");
    assert!(html.contains("<td>Pour chaque mise en ligne</td><td>tout de suite</td>"), "{html}");
    assert!(html.contains("Il faudra toujours deux") && !html.contains("commencera à cette heure"), "{html}");
    assert_eq!(
        stored(&pool).await?,
        (0, true, Some("risky".to_owned()), None),
        "rien d'enregistré par la confirmation"
    );

    let small = ["0", "on", "small-team"];
    assert_eq!(save(&app, &owner, small, false).await?.status(), StatusCode::UNAUTHORIZED);
    key(&pool).await?;
    for wrong in [["x", "on", "solo"], ["0", "oui", "solo"], ["0", "on", "Solo"]] {
        assert_eq!(save(&app, &owner, wrong, true).await?.status(), StatusCode::UNPROCESSABLE_ENTITY, "{wrong:?}");
    }
    assert_eq!(save(&app, &owner, small, true).await?.status(), StatusCode::NO_CONTENT);
    let waiting = (1, false, Some("risky".to_owned()), Some("never".to_owned()));
    assert_eq!(stored(&pool).await?, waiting);
    key(&pool).await?;
    let stale = save(&app, &owner, small, true).await?;
    assert_eq!((stale.status(), stale.headers().contains_key("X-Waqf-Refused")), (StatusCode::CONFLICT, false));

    let html = get(&app, &format!("{PAGE}?saved=1"), &owner).await?.1;
    assert!(html.contains("Profil appliqué.") && html.contains("<b>Petite équipe</b>"), "{html}");
    assert!(html.contains(r#"value="small-team" required checked"#), "{html}");
    assert!(html.contains(r#"<a href="/admin/settings#bot">Voir ou annuler</a>"#), "{html}");
    let home = get(&app, "/admin?q=profil", &owner).await?.1;
    assert!(home.contains(r#"href="/admin/profiles""#) && home.contains("<bdi>Petite équipe</bdi>"), "{home}");
    assert!(ask("small-team").await?.1.contains("rien à changer"));
    let html = ask("controlled").await?.1;
    assert!(html.contains("celui-ci le remplace") && html.contains(r#"name="routing" value="off""#), "{html}");
    assert_eq!(stored(&pool).await?, waiting);

    // Le même accord attend déjà : son heure ne bouge pas, et la page ne promet pas une attente de plus.
    sqlx::query("UPDATE service_settings SET routing_on = true, bot_next_at = bot_next_at - interval '23 hours'")
        .execute(&pool)
        .await?;
    let html = ask("small-team").await?.1;
    assert!(html.contains("<td>déjà demandé, à l’heure écrite plus bas</td>"), "{html}");
    assert!(html.contains("2026-11-30 01:54 UTC") && !html.contains("plus tard"), "{html}");
    assert!(!html.contains("celui-ci le remplace") && !html.contains("recevront un email"), "{html}");
    // Un délai plus court attend : le profil le garde, et dit que son attente repart.
    sqlx::query("UPDATE service_settings SET bot_next_lockout_on = true, bot_next_lockout_hours = 2")
        .execute(&pool)
        .await?;
    let html = ask("controlled").await?.1;
    assert!(html.contains("<td>24 heures</td><td>2 heures</td><td>plus tard</td>"), "{html}");
    assert!(html.contains("celui-ci le remplace") && html.contains("recevront un email"), "{html}");
    Ok(())
}

/// P5-T17c : les réglages de départ valent ceux de « Seul » sans que personne l'ait choisi. La page ne le prétend pas, et le
/// choisir s'applique, sinon l'étape du guide de mise en route ne finirait jamais.
#[tokio::test]
async fn ac_p5_t17_untouched_settings_follow_no_profile() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    let solo = format!("{CONFIRM}?profile=solo");
    let now = async || Ok::<_, Box<dyn Error>>(get(&app, PAGE, &owner).await?.1);
    assert!(now().await?.contains("<b>Réglages choisis un par un</b>"));
    let html = get(&app, &solo, &owner).await?.1;
    assert!(html.contains(r#"id="settings-profile""#) && !html.contains("rien à changer"), "{html}");
    assert!(html.contains("recevront un email") && !html.contains("Une personne qui publie seule"), "{html}");
    key(&pool).await?;
    assert_eq!(save(&app, &owner, ["0", "on", "solo"], true).await?.status(), StatusCode::NO_CONTENT);
    assert!(store::first_setup::read(&pool).await?.profile);
    assert_eq!(stored(&pool).await?, (1, true, Some("never".to_owned()), None), "le choix est gardé en base");
    assert!(now().await?.contains("<b>Seul</b>"));
    assert!(get(&app, &solo, &owner).await?.1.contains("rien à changer"));
    // Réglés un par un comme « Seul » : c'est dit, même sans profil appliqué.
    sqlx::query("UPDATE service_settings SET setup_profile = false").execute(&pool).await?;
    assert!(now().await?.contains("<b>Seul</b>"));
    let html = get(&app, &solo, &owner).await?.1;
    assert!(html.contains(r#"id="settings-profile""#) && !html.contains("recevront un email"), "{html}");
    Ok(())
}

/// Un compte qui vient de changer lit la fin de son délai à la place de la clé, sauf si seule la répartition change.
#[tokio::test]
async fn ac_p2_t36_profile_waits_for_a_changed_account() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    testkit::bot::delay(&pool, 24, "risky").await?;
    let owner = account(&pool, "owner", 1).await?;
    let changed = "UPDATE agents SET security_changed_at = to_timestamp($1 / 1000000)";
    sqlx::query(changed).bind(NOW).execute(&pool).await?;
    let html = get(&app, &format!("{CONFIRM}?profile=solo"), &owner).await?.1;
    assert!(html.contains("Votre compte a changé il y a peu") && !html.contains(r#"id="reauth""#), "{html}");
    key(&pool).await?;
    let refused = save(&app, &owner, ["0", "on", "solo"], true).await?;
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert_eq!(refused.headers().get("X-Waqf-Refused").ok_or("raison")?, "locked");

    sqlx::query("UPDATE service_settings SET bot_version = 1, bot_lockout_hours = 24, bot_second_person = 'never', routing_on = false")
        .execute(&pool)
        .await?;
    let html = get(&app, &format!("{CONFIRM}?profile=solo"), &owner).await?.1;
    assert!(html.contains(r#"id="reauth""#) && html.contains(r#"id="settings-profile""#), "{html}");
    key(&pool).await?;
    assert_eq!(save(&app, &owner, ["1", "off", "solo"], true).await?.status(), StatusCode::NO_CONTENT);
    assert_eq!(stored(&pool).await?, (1, true, Some("never".to_owned()), None));

    sqlx::raw_sql("ALTER TABLE service_settings RENAME COLUMN bot_version TO absente").execute(&pool).await?;
    for path in [PAGE.to_owned(), format!("{CONFIRM}?profile=solo")] {
        assert_eq!(get(&app, &path, &owner).await?.0, StatusCode::INTERNAL_SERVER_ERROR, "{path}");
    }
    key(&pool).await?;
    let broken = save(&app, &owner, ["1", "on", "solo"], true).await?;
    assert_eq!(broken.status(), StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}
