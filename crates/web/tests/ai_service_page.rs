//! P6-T11e2 (ADR 0031) : le service d'IA extérieur sur la page `/admin/ai`. L'essai est un faux ; aucun réseau.
//! Données inventées, domaines `example.*` et noms des services connus.

use std::error::Error;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use data_encoding::BASE64URL_NOPAD;
use domain::{Timestamp, limits};
use sqlx::PgPool;
use store::ai_service::{ServiceKey, Trial};
use store::sessions::{ReauthPurpose, ReauthTokenHash};
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{AiService, CsrfKey, IpHashKey, Options, PublicOrigin, Settings, TrialFailure, TryService};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
/// 30 novembre 2026.
const NOW: i64 = 1_796_000_000_000_000;
const TOKEN: [u8; 32] = [7; 32];
const PAGE: &str = "/admin/ai";
const CONFIRM: &str = "/admin/ai/service/confirm";
const TEST: &str = "/admin/ai/service/test";
const SECRET: &str = "sk-inventee-123";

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

/// Ce que le faux relais a vu, et ce qu'il répond au prochain essai.
#[derive(Default)]
struct Fake {
    seen: Vec<(String, String, String)>,
    next: Option<TrialFailure>,
}

fn app(pool: &PgPool, relay: Option<&Arc<Mutex<Fake>>>) -> R<Router> {
    let trial = relay.cloned().map(|fake| -> TryService {
        Arc::new(move |it: Trial| {
            let result = fake.lock().map_or(Err(TrialFailure::Unreachable), |mut fake| {
                fake.seen.push((it.address.to_string(), it.model.as_str().to_owned(), it.key.expose().to_owned()));
                fake.next.map_or(Ok(()), Err)
            });
            Box::pin(std::future::ready(result))
        })
    });
    let key = Arc::new(ServiceKey::derive_from_hex(&"21".repeat(32))?);
    let options = Options { ai_service: Some(AiService { key, trial }), ..Options::default() };
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router_with_options(settings()?, pool.clone(), clock, options)?)
}

/// Session complète d'un compte de ce rôle, ouverte à NOW.
async fn account(pool: &PgPool, role: &str, seed: u8) -> R<String> {
    sqlx::query(
        "WITH a AS (INSERT INTO agents (email, display_name, role, created_at)
                    VALUES ($3 || '@example.org', $3, $3::agent_role, '2026-01-01') RETURNING id)
         INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind)
         SELECT sha256($1), id, t, t, t + interval '15 minutes', 'full' FROM a, to_timestamp($2 / 1000000) AS t",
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

/// Un POST de la page : statut, raison du refus, texte.
async fn post(app: &Router, path: &str, who: &str, body: &str) -> R<(StatusCode, String, String)> {
    let res = app.clone().oneshot(Request::get("/login").header(header::COOKIE, who).body(Body::empty())?).await?;
    let cookie = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let req = Request::post(path)
        .header(header::COOKIE, format!("{cookie}; {who}"))
        .header("HX-CSRF", after.split('"').next().ok_or("jeton mal formé")?)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json")
        .header("X-Waqf-Reauth", BASE64URL_NOPAD.encode(&TOKEN));
    let res = app.clone().oneshot(req.body(Body::from(body.to_owned()))?).await?;
    let why = res.headers().get("X-Waqf-Refused").map_or(Ok(""), |v| v.to_str())?.to_owned();
    Ok((res.status(), why, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

async fn revision(pool: &PgPool) -> R<String> {
    let read = sqlx::query_scalar("SELECT coalesce((SELECT revision::text FROM ai_service), '')");
    Ok(read.fetch_one(pool).await?)
}

/// Enregistre un service comme le fait le script, la clé d'accès touchée juste avant.
async fn save(app: &Router, pool: &PgPool, who: &str, address: &str, api_key: &str) -> R<(StatusCode, String)> {
    key(pool).await?;
    let version = revision(pool).await?;
    let body = format!(
        r#"{{"version":"{version}","address":"{address}","model":"modele-1","key":"{api_key}","contract":"1","register":"0"}}"#
    );
    let (status, why, _) = post(app, CONFIRM, who, &body).await?;
    Ok((status, why))
}

const MISTRAL: &str = "https://api.eu.mistral.ai/v1";

/// Choisir, confirmer, enregistrer, tester, oublier : la clé d'API n'est demandée qu'à la confirmation et ne revient jamais.
#[tokio::test]
async fn ac_p6_t11_service_chosen_saved_and_tested_on_screen() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let relay = Arc::new(Mutex::new(Fake::default()));
    let app = app(&pool, Some(&relay))?;
    let owner = account(&pool, "owner", 1).await?;
    let (_, html) = get(&app, PAGE, &owner).await?;
    assert!(html.contains(r#"value="mistral">"#), "{html}");
    assert!(!html.contains(r#"type="password""#) && !html.contains("sans-relais") && !html.contains(TEST), "{html}");
    let ask = format!("{CONFIRM}?service=mistral&address=&model=modele-1&contract=1&register=1");
    let (status, html) = get(&app, &ask, &owner).await?;
    assert_eq!(status, StatusCode::OK);
    for said in [
        r#"<bdi class="valeur">rien</bdi></td><td><bdi class="valeur">https://api.eu.mistral.ai/v1</bdi>"#,
        r#"name="contract" value="0""#,
        r#"name="register" value="0""#,
        r#"type="password" name="key""#,
        " required",
        ">api.eu.mistral.ai<",
        r#"data-purpose="sensitive_settings""#,
    ] {
        assert!(html.contains(said), "{said} : {html}");
    }
    // Les conditions, pas encore déclarées, ne changent pas : elles ne sont pas listées.
    assert_eq!(html.matches(r#"<th scope="row">"#).count(), 2, "{html}");
    assert_eq!(revision(&pool).await?, "", "rien n'est enregistré avant la confirmation");
    assert_eq!(save(&app, &pool, &owner, MISTRAL, SECRET).await?.0, StatusCode::NO_CONTENT);
    let (_, html) = get(&app, PAGE, &owner).await?;
    for said in [
        "<bdi>Mistral (EU)</bdi>",
        r#"value="mistral" selected"#,
        "modele-1",
        "Clé enregistrée le 2026-11-30",
        "Pas encore testé",
        TEST,
    ] {
        assert!(html.contains(said), "{said} : {html}");
    }
    assert!(!html.contains(SECRET), "{html}");
    let (status, _, html) = post(&app, TEST, &owner, "").await?;
    assert!(
        status == StatusCode::OK
            && html.contains(r#"class="fait" tabindex="-1" autofocus>Test réussi : service joint"#),
        "{html}"
    );
    assert!(html.contains("Test réussi le 2026-11-30"), "{html}");
    let seen = relay.lock().map_err(|_| "verrou")?.seen.clone();
    assert_eq!(seen, [(MISTRAL.to_owned(), "modele-1".to_owned(), SECRET.to_owned())]);
    // La même adresse garde la clé ; les conditions déclarées comptent alors.
    let (_, html) = get(&app, &ask, &owner).await?;
    assert!(!html.contains(" required"), "{html}");
    for said in [r#"name="contract" value="1""#, r#"name="register" value="1""#] {
        assert!(html.contains(said), "{said} : {html}");
    }
    assert_eq!(save(&app, &pool, &owner, MISTRAL, "").await?.0, StatusCode::NO_CONTENT);
    let sql = "SELECT contract_at IS NOT NULL, register_at IS NOT NULL FROM ai_service";
    let declared: (bool, bool) = sqlx::query_as(sql).fetch_one(&pool).await?;
    assert_eq!(declared, (true, false), "seul le contrat est déclaré");
    // Rien d'autre que la clé à remplacer : pas de tableau vide, la page le dit.
    let same = format!("{CONFIRM}?service=mistral&address=&model=modele-1&contract=1");
    let (_, html) = get(&app, &same, &owner).await?;
    assert!(!html.contains("<table") && html.contains("Rien d’autre ne change"), "{html}");
    let (_, html) = get(&app, &format!("{CONFIRM}?forget=1"), &owner).await?;
    assert!(html.contains(r#"name="forget" value="1""#) && !html.contains(r#"type="password""#), "{html}");
    key(&pool).await?;
    let body = format!(r#"{{"version":"{}","forget":"1"}}"#, revision(&pool).await?);
    assert_eq!(post(&app, CONFIRM, &owner, &body).await?.0, StatusCode::NO_CONTENT);
    assert_eq!(revision(&pool).await?, "");
    let (_, html) = get(&app, &format!("{CONFIRM}?forget=1"), &owner).await?;
    assert!(html.contains("Aucun service n’est enregistré"), "{html}");
    Ok(())
}

/// Une saisie fausse est rendue avec sa raison, sans rien enregistrer ; une clé absente ou mal recopiée a la sienne.
#[tokio::test]
async fn ac_p6_t11_wrong_service_is_explained() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, None)?;
    let owner = account(&pool, "owner", 1).await?;
    for (query, said) in [
        ("service=other&address=http://llm.example.org&model=m", "Adresse refusée"),
        ("service=inconnu&address=https://api.example.org&model=m", "Adresse refusée"),
        ("service=other&address=https://api.example.org/v1&model=", "nom exact du modèle"),
    ] {
        let (status, html) = get(&app, &format!("{CONFIRM}?{query}"), &owner).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{query}");
        assert!(html.contains(said) && html.contains(r#"aria-invalid="true""#), "{query} : {html}");
    }
    let (_, html) = get(&app, &format!("{CONFIRM}?service=other&address=http://a.example.org&model=m"), &owner).await?;
    assert!(html.contains(r#"value="http://a.example.org""#) && html.contains(r#"value="other" selected"#), "{html}");
    for wrong in ["", "deux mots"] {
        let refused = save(&app, &pool, &owner, MISTRAL, wrong).await?;
        assert_eq!(refused, (StatusCode::UNPROCESSABLE_ENTITY, "key".to_owned()), "{wrong}");
    }
    let refused = save(&app, &pool, &owner, "http://api.example.org", SECRET).await?;
    assert_eq!(refused, (StatusCode::UNPROCESSABLE_ENTITY, String::new()));
    assert_eq!(revision(&pool).await?, "");
    // L'adresse, le modèle et la clé les plus longs tiennent dans la demande.
    let address = format!("https://a.example/{}", "a".repeat(limits::AI_ADDRESS_MAX_BYTES - 18));
    let longest = save(&app, &pool, &owner, &address, &"k".repeat(limits::AI_KEY_MAX_BYTES)).await?;
    assert_eq!(longest.0, StatusCode::NO_CONTENT);
    // Une page ouverte avant ce changement ne l'écrase pas.
    key(&pool).await?;
    let stale = format!(r#"{{"version":"","address":"{MISTRAL}","model":"m","key":"{SECRET}"}}"#);
    assert_eq!(post(&app, CONFIRM, &owner, &stale).await?.0, StatusCode::CONFLICT);
    Ok(())
}

/// Sans relais, aucun essai ne part. Un échec dit quoi faire, retire la réussite d'avant, et les essais sont comptés.
#[tokio::test]
async fn ac_p6_t11_failed_test_says_what_to_do() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let relay = Arc::new(Mutex::new(Fake::default()));
    let (without, with) = (app(&pool, None)?, app(&pool, Some(&relay))?);
    let owner = account(&pool, "owner", 1).await?;
    assert!(post(&with, TEST, &owner, "").await?.2.contains("Aucun service n’est enregistré"));
    assert_eq!(save(&without, &pool, &owner, MISTRAL, SECRET).await?.0, StatusCode::NO_CONTENT);
    let (_, html) = get(&without, PAGE, &owner).await?;
    assert!(html.contains("sans-relais") && html.contains(r#"class="button-neutral" disabled"#), "{html}");
    assert!(post(&without, TEST, &owner, "").await?.2.contains("n’est pas installé sur votre serveur"));
    assert!(post(&with, TEST, &owner, "").await?.2.contains("Test réussi le"));
    for (failure, said) in [
        (TrialFailure::NotAllowed, "n’est pas dans sa liste"),
        (TrialFailure::Unreachable, "ne répond pas"),
        (TrialFailure::KeyRefused, "Clé refusée"),
        (TrialFailure::Refused, "refuse la demande"),
        (TrialFailure::TooSlow, "40 secondes. Réessayez"),
        (TrialFailure::BadReply, "vide ou d’un autre format"),
        (TrialFailure::NotSent, "rien n’a été envoyé"),
    ] {
        relay.lock().map_err(|_| "verrou")?.next = Some(failure);
        let (status, _, html) = post(&with, TEST, &owner, "").await?;
        assert_eq!(status, StatusCode::OK, "{failure:?}");
        assert!(html.contains(said) && html.contains(r#"role="alert""#), "{failure:?} : {html}");
        assert!(html.contains("Pas encore testé") && !html.contains(SECRET), "{failure:?}");
    }
    for _ in 8..limits::AI_TESTS_MAX {
        post(&with, TEST, &owner, "").await?;
    }
    assert!(post(&with, TEST, &owner, "").await?.2.contains("Trop de tests"));
    assert_eq!(relay.lock().map_err(|_| "verrou")?.seen.len(), usize::try_from(limits::AI_TESTS_MAX)?);
    Ok(())
}

/// Un compte qui vient de changer (G6, si l'organisation l'a coché) attend pour changer de service, mais peut l'oublier. Une ligne
/// illisible ne ferme pas la page, qui éteint aussi l'IA du serveur.
#[tokio::test]
async fn ac_p6_t11_recently_changed_account_waits() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, None)?;
    let owner = account(&pool, "owner", 1).await?;
    assert_eq!(save(&app, &pool, &owner, MISTRAL, SECRET).await?.0, StatusCode::NO_CONTENT);
    testkit::bot::delay(&pool, 24, "risky").await?;
    sqlx::query("UPDATE agents SET security_changed_at = to_timestamp($1::bigint / 1000000)")
        .bind(NOW)
        .execute(&pool)
        .await?;
    let refused = save(&app, &pool, &owner, "https://api.example.org/v1", SECRET).await?;
    assert_eq!(refused, (StatusCode::CONFLICT, "locked".to_owned()));
    let (_, html) = get(&app, &format!("{CONFIRM}?service=mistral&model=m"), &owner).await?;
    assert!(!html.contains(r#"type="password""#) && html.contains(" UTC</time>"), "{html}");
    let same = format!("{CONFIRM}?service=mistral&model=MODELE&contract=1&register=1");
    let model: String = sqlx::query_scalar("SELECT model FROM ai_service").fetch_one(&pool).await?;
    let (_, html) = get(&app, &same.replace("MODELE", &model), &owner).await?;
    assert!(html.contains(" UTC</time>") && !html.contains("remplacer la clé"), "{html}");
    let (_, html) = get(&app, &format!("{CONFIRM}?forget=1"), &owner).await?;
    assert!(html.contains(r#"name="forget""#), "{html}");
    sqlx::query("UPDATE ai_service SET address = 'https://illisible'").execute(&pool).await?;
    let (status, html) = get(&app, PAGE, &owner).await?;
    assert!(status == StatusCode::OK && !html.contains("choix-service") && html.contains("ai_on"), "{html}");
    Ok(())
}

/// Un administrateur lit la page ; seul un propriétaire choisit, teste ou oublie. Aucune clé de traduction ne manque.
#[tokio::test]
async fn ac_p6_t11_service_only_for_the_owner() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let relay = Arc::new(Mutex::new(Fake::default()));
    let app = app(&pool, Some(&relay))?;
    let owner = account(&pool, "owner", 1).await?;
    assert_eq!(save(&app, &pool, &owner, "https://api.example.org/v1", SECRET).await?.0, StatusCode::NO_CONTENT);
    let admin = account(&pool, "admin", 2).await?;
    let (_, html) = get(&app, PAGE, &admin).await?;
    assert!(html.contains("https://api.example.org/v1") && !html.contains(TEST) && !html.contains("Voir l"), "{html}");
    let ask = format!("{CONFIRM}?service=mistral&model=m");
    assert_eq!(get(&app, &ask, &admin).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(save(&app, &pool, &admin, MISTRAL, SECRET).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(post(&app, TEST, &admin, "").await?.0, StatusCode::NOT_FOUND);
    assert!(relay.lock().map_err(|_| "verrou")?.seen.is_empty());
    for lang in ["fr", "en", "ar"] {
        for path in [PAGE, &ask, &format!("{CONFIRM}?forget=1")] {
            let (_, html) = get(&app, path, &format!("{owner}; __Host-waqf-lang={lang}")).await?;
            assert!(!html.contains(">ai-") && !html.contains("'ai-"), "clé non traduite, {lang} : {html}");
        }
    }
    Ok(())
}

/// Enregistrer, tester et déclarer un service n'allume rien (ADR 0031 §4) : les propositions gardent le modèle du serveur, et sans
/// lui rien ne s'allume. Le choix du service est dans `ai_settings` ; le refus d'un message vers un tiers, dans `ai::llm` (`allowed`).
#[tokio::test]
async fn ac_p6_t11_external_not_turned_on_before_its_conditions() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let relay = Arc::new(Mutex::new(Fake::default()));
    let app = app(&pool, Some(&relay))?;
    let owner = account(&pool, "owner", 1).await?;
    assert_eq!(save(&app, &pool, &owner, MISTRAL, SECRET).await?.0, StatusCode::NO_CONTENT);
    assert_eq!(save(&app, &pool, &owner, MISTRAL, "").await?.0, StatusCode::NO_CONTENT);
    assert!(post(&app, TEST, &owner, "").await?.2.contains("Test réussi le"));
    let (_, html) = get(&app, PAGE, &owner).await?;
    assert!(html.contains("sans-modele"), "{html}");
    let on = "/admin/ai/confirm?ai_on=1&ai_calls_a_day=40&ai_fresh_days=";
    assert_eq!(get(&app, on, &owner).await?.0, StatusCode::UNPROCESSABLE_ENTITY);
    key(&pool).await?;
    let body = r#"{"version":0,"ai_on":1,"ai_calls_a_day":40,"ai_fresh_days":0,"ai_use_drafts":1,"ai_use_translate":1,"ai_use_summary":1,"ai_use_orders":1,"ai_use_voice":1,"ai_use_tags":0}"#;
    assert_eq!(post(&app, "/admin/ai/confirm", &owner, body).await?.0, StatusCode::UNPROCESSABLE_ENTITY);
    Ok(())
}

/// P1-T27d : sans service, son formulaire est rangé sous son nom ; il s'ouvre quand une saisie est refusée ou qu'une condition
/// reste à cocher, et se range une fois tout fait.
#[tokio::test]
async fn ac_p1_t27_service_form_opens_when_it_is_needed() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, Some(&Arc::new(Mutex::new(Fake::default()))))?;
    let owner = account(&pool, "owner", 1).await?;
    let fold = |html: &str| -> R<(bool, String)> {
        let rest = html.split_once(r#"<details id="regler-service" class="plus""#).ok_or("repli absent")?.1;
        let (open, rest) = rest.split_once('>').ok_or("repli")?;
        Ok((open.contains("open"), rest.split_once("</summary>").ok_or("nom")?.0.to_owned()))
    };
    let (open, name) = fold(&get(&app, PAGE, &owner).await?.1)?;
    assert!(!open && name.contains("Enregistrer un service"), "{name}");
    let (_, html) =
        get(&app, "/admin/ai/service/confirm?service=other&address=http://a.example.org&model=m", &owner).await?;
    assert!(fold(&html)?.0, "saisie refusée : {html}");
    save(&app, &pool, &owner, "https://api.example.org/v1", SECRET).await?;
    let (open, name) = fold(&get(&app, PAGE, &owner).await?.1)?;
    assert!(open && name.contains("conditions"), "deux cases à cocher : {name}");
    for (change, open) in [
        ("UPDATE ai_service SET contract_at = now(), contract_by = (SELECT id FROM agents)", true),
        ("UPDATE ai_service SET register_at = now(), register_by = (SELECT id FROM agents)", false),
        ("UPDATE ai_service SET contract_at = NULL, contract_by = NULL", true),
    ] {
        sqlx::query(change).execute(&pool).await?;
        assert_eq!(fold(&get(&app, PAGE, &owner).await?.1)?.0, open, "{change}");
    }
    Ok(())
}
