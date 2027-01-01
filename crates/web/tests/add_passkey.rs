//! P0-T8b3b2 : ajout d'une passkey à son compte, avec la session « recovery », ou une session complète ré-authentifiée
//! (P0-T8b4c, `authn::can_add_passkey`).
//! La signature de l'authentificateur est couverte par l'E2E Chromium (`ac_p0_t8b_recovery_code_to_new_passkey_e2e`) ;
//! ici, une création sans attestation, que personne ne signe, suffit à suivre l'ajout jusqu'au bout.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use data_encoding::BASE64URL_NOPAD;
use domain::{Timestamp, limits};
use serde_json::Value;
use sqlx::PgPool;
use store::sessions::{ReauthPurpose, ReauthTokenHash};
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;
type Reply = (StatusCode, HeaderMap, String);

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;
const PASSKEY: &str = include_str!("fixtures/passkey.json");
const CRED_ID: &str = "uZcVDBVS68E_MtAgeQpElJxldF_6cY9sSvbWqx_qRh8wiu42lyRBRmh5yFeD_r9k130dMbFHBHI9RTFgdJQIzQ";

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
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router(settings, pool.clone(), clock)?)
}

async fn send(app: &Router, req: Request<Body>) -> R<Reply> {
    let res = app.clone().oneshot(req).await?;
    let (parts, body) = res.into_parts();
    let body = to_bytes(body, 1 << 20).await?;
    Ok((parts.status, parts.headers, String::from_utf8_lossy(&body).into_owned()))
}

/// Agent avec `passkeys` passkeys (la première est la passkey de test) et une session du genre `kind`, ouverte à NOW ;
/// renvoie le cookie de session.
async fn agent_with_session(pool: &PgPool, passkeys: u8, kind: &str) -> R<String> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'Aïcha', 'agent') RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    for n in 0..passkeys {
        let cred = if n == 0 { BASE64URL_NOPAD.decode(CRED_ID.as_bytes())? } else { vec![n; 16] };
        sqlx::query(
            "INSERT INTO agent_passkeys (credential_id, agent_id, passkey_json, label) VALUES ($1, $2::uuid, $3::jsonb, 'P')",
        )
        .bind(cred)
        .bind(&id)
        .bind(PASSKEY)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        "INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind)
         VALUES (sha256($1), $2::uuid, to_timestamp($3 / 1000000), to_timestamp($3 / 1000000),
                 to_timestamp($3 / 1000000) + interval '15 minutes', $4)",
    )
    .bind([4u8; 32].as_slice())
    .bind(&id)
    .bind(NOW)
    .bind(kind)
    .execute(pool)
    .await?;
    Ok(format!("__Host-sid={}", BASE64URL_NOPAD.encode(&[4; 32])))
}

/// Cookie et jeton CSRF (page de connexion), lié à la session donnée (P0-T8b4b).
async fn csrf(app: &Router, session: &str) -> R<(String, String)> {
    let (_, headers, html) =
        send(app, Request::get("/login").header(header::COOKIE, session).body(Body::empty())?).await?;
    let cookie = headers.get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    Ok((cookie, after.split('"').next().ok_or("jeton mal formé")?.to_owned()))
}

async fn page(app: &Router, session: &str) -> R<Reply> {
    send(app, Request::get("/passkeys/new").header(header::COOKIE, session).body(Body::empty())?).await
}

async fn options(app: &Router, session: &str, csrf: &(String, String)) -> R<Reply> {
    let req = Request::post("/passkeys/new/options")
        .header(header::COOKIE, format!("{}; {session}", csrf.0))
        .header("HX-CSRF", &csrf.1)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{}"))?;
    send(app, req).await
}

#[tokio::test]
async fn ac_p0_t8b_add_passkey_needs_session() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let csrf_none = csrf(&app, "__Host-sid=").await?;
    let (status, headers, _) = page(&app, "__Host-sid=").await?;
    assert_eq!(
        (status, &headers[header::LOCATION]),
        (StatusCode::SEE_OTHER, &"/login?next=%2Fpasskeys%2Fnew".parse::<header::HeaderValue>()?)
    );
    assert_eq!(options(&app, "__Host-sid=", &csrf_none).await?.0, StatusCode::UNAUTHORIZED, "sans session");

    let session = agent_with_session(&pool, 1, "recovery").await?;
    let csrf = csrf(&app, &session).await?;
    let (status, headers, html) = page(&app, &session).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"id="enrol""#), "{html}");
    assert_eq!(headers.get(header::CACHE_CONTROL).map(|v| v.as_bytes()), Some(b"no-store".as_slice()));
    let (status, _, body) = options(&app, &session, &csrf).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let options_json: Value = serde_json::from_str(&body)?;
    assert_eq!(options_json["publicKey"]["excludeCredentials"][0]["id"], CRED_ID, "pas deux fois la même passkey");

    // Demande de l'architecte (relecture de #48) : une session complète n'ajoute rien sans ré-authentification récente
    // (P0-T8b4c), sinon une session volée ajouterait la passkey de l'attaquant. La page propose de la faire.
    sqlx::query("UPDATE sessions SET kind = 'full', expires_at = created_at + interval '7 days'")
        .execute(&pool)
        .await?;
    // Relecture de sécurité de P0 (H1) : le jeton ne vit que dans la page, la confirmation est toujours demandée d'abord.
    let (status, _, html) = page(&app, &session).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"id="reauth""#) && html.contains(r#"id="enrol" hidden"#), "{html}");
    assert!(html.contains(r#"data-purpose="add_passkey""#), "{html}");
    assert_eq!(
        options(&app, &session, &csrf).await?.0,
        StatusCode::UNAUTHORIZED,
        "session complète sans ré-authentification"
    );

    // Ré-authentifiée il y a moins de 5 min : l'ajout est ouvert ; plus ancienne : refusé.
    reauthenticated(&pool, ReauthPurpose::AddPasskey).await?;
    let (_, _, html) = page(&app, &session).await?;
    assert!(html.contains(r#"id="reauth""#), "toujours la confirmation d'abord : {html}");
    assert_eq!(options(&app, &session, &csrf).await?.0, StatusCode::OK);
    sqlx::query("UPDATE sessions SET reauth_at = reauth_at - interval '5 minutes'").execute(&pool).await?;
    assert_eq!(options(&app, &session, &csrf).await?.0, StatusCode::UNAUTHORIZED, "ré-authentification expirée");
    Ok(())
}

async fn reauth(app: &Router, path: &str, session: &str, body: &str) -> R<Reply> {
    with_token(app, path, session, body, None).await
}

/// Requête sensible, avec le jeton de ré-authentification `token` (en-tête `X-Waqf-Reauth`) s'il est donné.
async fn with_token(app: &Router, path: &str, session: &str, body: &str, token: Option<&[u8; 32]>) -> R<Reply> {
    let csrf = csrf(app, session).await?;
    let mut req = Request::post(path)
        .header(header::COOKIE, format!("{}; {session}", csrf.0))
        .header("HX-CSRF", &csrf.1)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(token) = token {
        req = req.header("X-Waqf-Reauth", BASE64URL_NOPAD.encode(token));
    }
    send(app, req.body(Body::from(body.to_owned()))?).await
}

const REAUTH_TOKEN: [u8; 32] = [7; 32];

/// État laissé par une ré-authentification réussie à NOW (jeton `REAUTH_TOKEN` pour `purpose`), posé directement en base.
async fn reauthenticated(pool: &PgPool, purpose: ReauthPurpose) -> R<()> {
    sqlx::query("UPDATE sessions SET reauth_at = to_timestamp($1::bigint / 1000000), reauth_token_hash = $2")
        .bind(NOW)
        .bind(ReauthTokenHash::of(&REAUTH_TOKEN, purpose).as_bytes().as_slice())
        .execute(pool)
        .await?;
    Ok(())
}

const PURPOSE: &str = r#"{"purpose":"add_passkey"}"#;

/// Ré-authentification (P0-T8b4c) : réservée à une session complète ; le défi est rangé sous l'empreinte de la session
/// courante, si bien qu'une autre session (même du même agent) ne peut pas répondre à sa place.
#[tokio::test]
async fn ac_p0_t8b_reauth_challenge_bound_to_session() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    assert_eq!(
        reauth(&app, "/reauth/options", "__Host-sid=", PURPOSE).await?.0,
        StatusCode::UNAUTHORIZED,
        "sans session"
    );
    let session = agent_with_session(&pool, 1, "recovery").await?;
    assert_eq!(
        reauth(&app, "/reauth/options", &session, PURPOSE).await?.0,
        StatusCode::UNAUTHORIZED,
        "session recovery"
    );

    sqlx::query("UPDATE sessions SET kind = 'full', expires_at = created_at + interval '7 days'")
        .execute(&pool)
        .await?;
    let (status, headers, body) = reauth(&app, "/reauth/options", &session, PURPOSE).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(headers.get(header::CACHE_CONTROL).map(|v| v.as_bytes()), Some(b"no-store".as_slice()));
    let challenge: Value = serde_json::from_str(&body)?;
    assert_eq!(challenge["publicKey"]["allowCredentials"][0]["id"], CRED_ID, "passkeys de l'agent de la session");

    // L'export (P2-T8b6) et l'effacement (P2-T8b) d'une personne disent laquelle : le jeton ne vaudra que pour elle.
    for (contact, expected) in [
        ("", StatusCode::UNPROCESSABLE_ENTITY),
        (r#","contact":"x""#, StatusCode::UNPROCESSABLE_ENTITY),
        (r#","contact":"0190a8f0-0000-7000-8000-0000000000c1""#, StatusCode::OK),
    ] {
        for purpose in ["export_person", "erase_person"] {
            let asked = format!(r#"{{"purpose":"{purpose}"{contact}}}"#);
            assert_eq!(reauth(&app, "/reauth/options", &session, &asked).await?.0, expected, "{asked}");
        }
    }

    // Seconde session du même agent : pas de défi en cours pour elle.
    sqlx::query(
        "INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at)
         SELECT sha256($1), agent_id, created_at, last_seen_at, expires_at FROM sessions",
    )
    .bind([5u8; 32].as_slice())
    .execute(&pool)
    .await?;
    let other = format!("__Host-sid={}", BASE64URL_NOPAD.encode(&[5; 32]));
    let credential = include_str!("fixtures/assertion.json");
    assert_eq!(reauth(&app, "/reauth", &other, credential).await?.0, StatusCode::UNAUTHORIZED, "autre session");
    // Signature qui ne répond pas au défi : refus, et le défi est consommé (une seule tentative).
    assert_eq!(reauth(&app, "/reauth", &session, credential).await?.0, StatusCode::UNAUTHORIZED, "mauvaise signature");
    let reauthenticated: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sessions WHERE reauth_at IS NOT NULL").fetch_one(&pool).await?;
    assert_eq!(reauthenticated, 0);
    Ok(())
}

/// Demande de l'architecte : l'ajout respecte `limits::PASSKEYS_PER_AGENT_MAX` dès les options (puis en base), en
/// session complète.
#[tokio::test]
async fn ac_p0_t8b_add_passkey_limit() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let session = agent_with_session(&pool, u8::try_from(limits::PASSKEYS_PER_AGENT_MAX)?, "full").await?;
    // Session complète ré-authentifiée à l'instant (seul cas où elle peut ajouter une passkey).
    sqlx::query(
        "UPDATE sessions SET reauth_at = to_timestamp($1 / 1000000), reauth_token_hash = sha256('\\x01'::bytea)",
    )
    .bind(NOW)
    .execute(&pool)
    .await?;
    let (status, _, _) = options(&app, &session, &csrf(&app, &session).await?).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    Ok(())
}

/// Audit du 9 déc. 2026 (relecture du lot 3) : un voleur qui remplit le compte de passkeys ne bloque pas la
/// récupération. En session « recovery », les options sont données même au maximum (les autres seront retirées).
#[tokio::test]
async fn ac_p0_t8b_recovery_add_passkey_with_full_account() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let session = agent_with_session(&pool, u8::try_from(limits::PASSKEYS_PER_AGENT_MAX)?, "recovery").await?;
    let (status, _, sent) = options(&app, &session, &csrf(&app, &session).await?).await?;
    assert_eq!(status, StatusCode::OK);
    // Jusqu'au bout, sans rien cocher : l'ajout passe et la clé neuve reste seule.
    let answer = created(&pool, &sent, [99; 16]).await?;
    let (status, _, body) = with_token(&app, "/passkeys/new/passkey", &session, &answer, None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let left: Vec<Vec<u8>> = sqlx::query_scalar("SELECT credential_id FROM agent_passkeys").fetch_all(&pool).await?;
    assert_eq!(left, [vec![99; 16]]);
    Ok(())
}

/// Nouveaux codes de récupération (P0-T8b4c2) : session complète ré-authentifiée seulement, une fois par
/// ré-authentification ; les codes ne sont montrés qu'une fois (`no-store`).
#[tokio::test]
async fn ac_p0_t8b_regenerate_codes_needs_reauth() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (status, headers, _) =
        send(&app, Request::get("/recovery-codes").header(header::COOKIE, "__Host-sid=").body(Body::empty())?).await?;
    assert_eq!(
        (status, &headers[header::LOCATION]),
        (StatusCode::SEE_OTHER, &"/login?next=%2Frecovery-codes".parse::<header::HeaderValue>()?)
    );
    assert_eq!(reauth(&app, "/recovery-codes", "__Host-sid=", "{}").await?.0, StatusCode::UNAUTHORIZED);

    let session = agent_with_session(&pool, 1, "full").await?;
    sqlx::query("UPDATE sessions SET expires_at = created_at + interval '7 days'").execute(&pool).await?;
    let page = |session: String| Request::get("/recovery-codes").header(header::COOKIE, session).body(Body::empty());
    let (status, _, html) = send(&app, page(session.clone())?).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"id="reauth""#) && html.contains(r#"id="codes" hidden"#), "{html}");
    assert!(html.contains(r#"data-purpose="renew_codes""#), "{html}");
    let renew = |token| with_token(&app, "/recovery-codes", &session, "{}", token);
    assert_eq!(renew(Some(&REAUTH_TOKEN)).await?.0, StatusCode::UNAUTHORIZED, "sans ré-authentification");

    reauthenticated(&pool, ReauthPurpose::RenewCodes).await?;
    let (status, headers, body) = renew(Some(&REAUTH_TOKEN)).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(headers.get(header::CACHE_CONTROL).map(|v| v.as_bytes()), Some(b"no-store".as_slice()));
    let shown: Value = serde_json::from_str(&body)?;
    assert_eq!(shown["recovery_codes"].as_array().map(Vec::len), Some(limits::RECOVERY_CODE_COUNT));
    assert_eq!(renew(Some(&REAUTH_TOKEN)).await?.0, StatusCode::UNAUTHORIZED, "déjà consommée");
    Ok(())
}

/// Relecture de sécurité de P0 (H1) : un cookie de session copié ne suffit pas à profiter d'une ré-authentification
/// faite par la victime ; il faut le jeton à usage unique remis à la seule page qui l'a faite, pour cette action.
#[tokio::test]
async fn ac_p0_t8b_reauth_not_usable_from_copied_cookie() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let session = agent_with_session(&pool, 1, "full").await?;
    sqlx::query("UPDATE sessions SET expires_at = created_at + interval '7 days'").execute(&pool).await?;
    reauthenticated(&pool, ReauthPurpose::RenewCodes).await?;
    let renew = |token| with_token(&app, "/recovery-codes", &session, "{}", token);
    assert_eq!(renew(None).await?.0, StatusCode::UNAUTHORIZED, "cookie seul");
    assert_eq!(renew(Some(&[8; 32])).await?.0, StatusCode::UNAUTHORIZED, "jeton deviné");
    reauthenticated(&pool, ReauthPurpose::AddPasskey).await?;
    assert_eq!(renew(Some(&REAUTH_TOKEN)).await?.0, StatusCode::UNAUTHORIZED, "jeton d'une autre action");
    let still: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sessions WHERE reauth_at IS NOT NULL").fetch_one(&pool).await?;
    assert_eq!(still, 1, "rien de consommé par les refus");
    Ok(())
}

/// Relecture de sécurité de P0 (M3) : liste des passkeys, et retrait derrière une ré-authentification pour cette action ;
/// jamais la dernière ; les autres sessions de l'agent tombent (un voleur de la passkey a pu en ouvrir).
#[tokio::test]
async fn ac_p0_t8b_passkeys_list_and_remove_needs_reauth() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let list = |session: String| Request::get("/passkeys").header(header::COOKIE, session).body(Body::empty());
    let (status, headers, _) = send(&app, list("__Host-sid=".to_owned())?).await?;
    assert_eq!(
        (status, &headers[header::LOCATION]),
        (StatusCode::SEE_OTHER, &"/login?next=%2Fpasskeys".parse::<header::HeaderValue>()?)
    );

    let session = agent_with_session(&pool, 2, "full").await?;
    sqlx::query("UPDATE sessions SET expires_at = created_at + interval '7 days'").execute(&pool).await?;
    let (status, _, html) = send(&app, list(session.clone())?).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"data-purpose="remove_passkey""#), "{html}");
    assert!(html.contains(&format!(r#"data-remove="{CRED_ID}""#)), "{html}");

    sqlx::query(
        "INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at)
         SELECT sha256($1), agent_id, created_at, last_seen_at, expires_at FROM sessions",
    )
    .bind([5u8; 32].as_slice())
    .execute(&pool)
    .await?;
    let body = format!(r#"{{"credential_id":"{CRED_ID}"}}"#);
    let remove = |token| with_token(&app, "/passkeys/remove", &session, &body, token);
    assert_eq!(remove(Some(&REAUTH_TOKEN)).await?.0, StatusCode::UNAUTHORIZED, "sans ré-authentification");
    reauthenticated(&pool, ReauthPurpose::AddPasskey).await?;
    assert_eq!(remove(Some(&REAUTH_TOKEN)).await?.0, StatusCode::UNAUTHORIZED, "jeton d'une autre action");
    reauthenticated(&pool, ReauthPurpose::RemovePasskey).await?;
    assert_eq!(remove(Some(&REAUTH_TOKEN)).await?.0, StatusCode::OK);
    let (passkeys, open): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM agent_passkeys), (SELECT count(*) FROM sessions WHERE revoked_at IS NULL)",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((passkeys, open), (1, 1), "passkey retirée, autre session révoquée");

    let last: String =
        sqlx::query_scalar("SELECT encode(credential_id, 'base64') FROM agent_passkeys").fetch_one(&pool).await?;
    let last = BASE64URL_NOPAD.encode(&data_encoding::BASE64.decode(last.as_bytes())?);
    reauthenticated(&pool, ReauthPurpose::RemovePasskey).await?;
    let body = format!(r#"{{"credential_id":"{last}"}}"#);
    let (status, _, _) = with_token(&app, "/passkeys/remove", &session, &body, Some(&REAUTH_TOKEN)).await?;
    assert_eq!(status, StatusCode::CONFLICT, "jamais la dernière");
    Ok(())
}

/// Audit du 22 déc. 2026 (D1) : le retrait ferme les autres sessions avant d'écrire au journal, comme une déconnexion.
/// Une déconnexion en cours, qui tient sa session puis veut le journal, ne finit donc pas en interblocage.
#[tokio::test]
async fn ac_p2_t21b_passkey_removal_closes_sessions_before_the_journal() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let session = agent_with_session(&pool, 2, "full").await?;
    sqlx::query(
        "INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at)
         SELECT sha256($1), agent_id, created_at, last_seen_at, created_at + interval '7 days' FROM sessions",
    )
    .bind([5u8; 32].as_slice())
    .execute(&pool)
    .await?;
    sqlx::query("UPDATE sessions SET expires_at = created_at + interval '7 days'").execute(&pool).await?;
    reauthenticated(&pool, ReauthPurpose::RemovePasskey).await?;
    let mut logout = pool.begin().await?;
    sqlx::query("SELECT 1 FROM sessions WHERE id_hash = sha256($1) FOR UPDATE")
        .bind([5u8; 32].as_slice())
        .execute(&mut *logout)
        .await?;
    let body = format!(r#"{{"credential_id":"{CRED_ID}"}}"#);
    let remove = with_token(&app, "/passkeys/remove", &session, &body, Some(&REAUTH_TOKEN));
    let journal = async {
        let waiting = "SELECT 1 FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'";
        while sqlx::query(waiting).fetch_optional(&pool).await?.is_none() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        sqlx::query("SELECT 1 FROM audit.chain_lock FOR UPDATE NOWAIT").execute(&mut *logout).await?;
        logout.commit().await
    };
    let limit = std::time::Duration::from_secs(20);
    let (removed, journal) = tokio::join!(remove, tokio::time::timeout(limit, journal));
    journal?.map_err(|error| format!("le retrait tient déjà le journal : {error}"))?;
    assert_eq!(removed?.0, StatusCode::OK);
    Ok(())
}

/// Relecture de P2-T21b : confirmation expirée et session finie sont deux 401 différents, que la page dit autrement.
#[tokio::test]
async fn ac_p2_t21b_expired_reauth_is_not_an_ended_session() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let session = agent_with_session(&pool, 1, "full").await?;
    for (cookie, named) in [(session.as_str(), None), ("__Host-sid=", Some("session"))] {
        let (status, headers, _) = options(&app, cookie, &csrf(&app, cookie).await?).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(headers.get("x-waqf-refused").and_then(|v| v.to_str().ok()), named, "{cookie}");
    }
    Ok(())
}

/// Une réponse d'authentificateur sans défi en cours, ou qui ne se vérifie pas, est refusée et n'ajoute rien.
#[tokio::test]
async fn ac_p0_t8b_add_passkey_refuses_unverified_answer() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let session = agent_with_session(&pool, 1, "recovery").await?;
    let csrf = csrf(&app, &session).await?;
    let fake = r#"{"id":"AA","rawId":"AA","type":"public-key","extensions":{},"response":{"attestationObject":"AA","clientDataJSON":"AA"}}"#;
    let finish = "/passkeys/new/passkey";
    assert_eq!(with_token(&app, finish, &session, fake, None).await?.0, StatusCode::BAD_REQUEST, "aucun défi");
    assert_eq!(options(&app, &session, &csrf).await?.0, StatusCode::OK);
    assert_eq!(with_token(&app, finish, &session, fake, None).await?.0, StatusCode::BAD_REQUEST, "réponse fausse");
    let passkeys: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_passkeys").fetch_one(&pool).await?;
    assert_eq!(passkeys, 1);
    Ok(())
}

/// Réponse d'un authentificateur neuf (attestation « none », clé publique : point de base de P-256) au défi de `options`.
async fn created(pool: &PgPool, options: &str, id: [u8; 16]) -> R<String> {
    const X: &[u8] = b"6B17D1F2E12C4247F8BCE6E563A440F277037D812DEB33A0F4A13945D898C296";
    const Y: &[u8] = b"4FE342E2FE1A7F9B8EE7EB4A7C0F9E162BCE33576B315ECECBB6406837BF51F5";
    let options: Value = serde_json::from_str(options)?;
    let challenge = options.pointer("/publicKey/challenge").and_then(Value::as_str).ok_or("défi")?;
    let site: Vec<u8> = sqlx::query_scalar("SELECT sha256('support.example.org')").fetch_one(pool).await?;
    let (x, y) = (data_encoding::HEXUPPER.decode(X)?, data_encoding::HEXUPPER.decode(Y)?);
    // Présence, vérification de la personne et clé jointe ; compteur et modèle à zéro.
    let key: [&[u8]; 4] = [&[0xA5, 1, 2, 3, 0x26, 0x20, 1, 0x21, 0x58, 32], &x, &[0x22, 0x58, 32], &y];
    let data = [site.as_slice(), &[0x45], &[0; 20], &[0, 16], &id, &key.concat()].concat();
    let len = u8::try_from(data.len())?;
    let object = [b"\xA3cfmtdnonegattStmt\xA0hauthData\x58".as_slice(), &[len], &data].concat();
    let client = serde_json::json!({ "type": "webauthn.create", "challenge": challenge, "origin": ORIGIN }).to_string();
    let id = BASE64URL_NOPAD.encode(&id);
    Ok(serde_json::json!({
        "id": id, "rawId": id, "type": "public-key", "extensions": {},
        "response": {
            "attestationObject": BASE64URL_NOPAD.encode(&object),
            "clientDataJSON": BASE64URL_NOPAD.encode(client.as_bytes()),
        },
    })
    .to_string())
}

/// Une session « recovery » qui ajoute sa passkey devient complète, sous un nouveau jeton ; une session complète garde le
/// sien, avec une ré-authentification qui ne sert qu'une fois.
#[tokio::test]
async fn ac_p0_t8b_verified_answer_adds_the_passkey() -> R<()> {
    let finish = "/passkeys/new/passkey";
    for kind in ["recovery", "full"] {
        let (pool, _db) = testkit::db::fresh().await?;
        let app = app(&pool)?;
        let session = agent_with_session(&pool, 1, kind).await?;
        let proof = (kind == "full").then_some(REAUTH_TOKEN);
        if proof.is_some() {
            reauthenticated(&pool, ReauthPurpose::AddPasskey).await?;
        }
        let (status, _, sent) = options(&app, &session, &csrf(&app, &session).await?).await?;
        assert_eq!(status, StatusCode::OK);
        let answer = created(&pool, &sent, [9; 16]).await?;
        let (status, headers, body) = with_token(&app, finish, &session, &answer, proof.as_ref()).await?;
        assert_eq!(status, StatusCode::OK, "{kind} : {body}");
        let count = "SELECT count(*) FROM agent_passkeys";
        assert_eq!(sqlx::query_scalar::<_, i64>(count).fetch_one(&pool).await?, 2, "{kind}");
        assert_eq!(headers.contains_key(header::SET_COOKIE), kind == "recovery");
        let live = "SELECT array_agg(kind::text || ' ' || (id_hash = sha256($1))::text) FROM sessions WHERE revoked_at IS NULL";
        let live: Vec<String> = sqlx::query_scalar(live).bind([4u8; 32].as_slice()).fetch_one(&pool).await?;
        assert_eq!(live, [if kind == "recovery" { "full false" } else { "full true" }]);
        let again = with_token(&app, finish, &session, &answer, proof.as_ref()).await?.0;
        assert_ne!(again, StatusCode::OK, "{kind} : une seule fois");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p1_t22_passkey_default_name_read_on_the_page() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let session = agent_with_session(&pool, 1, "full").await?;
    sqlx::query("UPDATE sessions SET expires_at = created_at + interval '7 days'").execute(&pool).await?;
    sqlx::query("UPDATE agent_passkeys SET label = 'Passkey 1'").execute(&pool).await?;
    for (lang, name) in [("fr", "Passkey 1 ·"), ("ar", "مفتاح المرور 1 ·")] {
        let cookie = format!("{session}; __Host-waqf-lang={lang}");
        let list = Request::get("/passkeys").header(header::COOKIE, cookie).body(Body::empty())?;
        let (status, _, html) = send(&app, list).await?;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains(name), "{html}");
    }
    Ok(())
}
