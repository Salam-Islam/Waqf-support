//! P1-T21e2 : gestes en lot de la page « Demandes » (SPEC F-SEARCH-3, CIBLE écran 09). Données inventées, domaines
//! example.*.
use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::{Timestamp, limits};
use sqlx::PgPool;
use store::sessions;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;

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

/// Session d'un agent : cookies de session et de CSRF, jeton de la page.
struct Agent {
    cookies: String,
    token: String,
    id: String,
}

async fn signed_in(app: &Router, pool: &PgPool, email: &str, role: &str) -> R<Agent> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, $3, $2::agent_role) RETURNING id::text",
    )
    .bind(email)
    .bind(role)
    .bind(email.split('@').next().unwrap_or_default())
    .fetch_one(pool)
    .await?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, domain::AgentId::parse(&id)?, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    let session = format!("__Host-sid={}", token.as_str());
    let res = app.clone().oneshot(Request::get("/inbox").header(header::COOKIE, &session).body(Body::empty())?).await?;
    let csrf = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let csrf = csrf.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let token = after.split('"').next().ok_or("jeton mal formé")?.to_owned();
    Ok(Agent { cookies: format!("{csrf}; {session}"), token, id })
}

/// Une demande ouverte d'un contact nouveau ; renvoie son numéro.
async fn conv(pool: &PgPool, name: &str, subject: &str) -> R<i64> {
    Ok(sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ($1) RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT lower($1) || '@example.net', id FROM c)
         INSERT INTO conversations (contact_id, channel, subject, status, status_since, updated_at)
         SELECT c.id, 'email', $2, 'open', now(), to_timestamp($3::bigint) FROM c RETURNING number",
    )
    .bind(name)
    .bind(subject)
    .bind(NOW / 1_000_000 - 600)
    .fetch_one(pool)
    .await?)
}

async fn tag(pool: &PgPool, slug: &str, fr: &str) -> R<String> {
    Ok(sqlx::query_scalar(
        "INSERT INTO tags (slug, label, color)
         VALUES ($1, jsonb_build_object('fr', $2::text, 'ar', 'وسم ' || $2::text, 'en', $2::text), '#2e7d32')
         RETURNING id::text",
    )
    .bind(slug)
    .bind(fr)
    .fetch_one(pool)
    .await?)
}

async fn put(pool: &PgPool, n: i64, tag: &str) -> R<()> {
    sqlx::query(
        "INSERT INTO conversation_tags (conversation_id, tag_id) SELECT id, $2::uuid FROM conversations WHERE number = $1",
    )
    .bind(n)
    .bind(tag)
    .execute(pool)
    .await?;
    Ok(())
}

/// Version, étiquettes et personne assignée d'une demande.
async fn state(pool: &PgPool, n: i64) -> R<(i64, Vec<String>, Option<String>)> {
    Ok(sqlx::query_as(
        "SELECT c.version, array(SELECT t.tag_id::text FROM conversation_tags t WHERE t.conversation_id = c.id
                                ORDER BY t.tag_id), c.assignee_id::text
         FROM conversations c WHERE c.number = $1",
    )
    .bind(n)
    .fetch_one(pool)
    .await?)
}

async fn get(app: &Router, uri: &str, who: &Agent) -> R<(StatusCode, String)> {
    let req = Request::get(uri).header(header::ACCEPT_LANGUAGE, "fr").header(header::COOKIE, &who.cookies);
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// `POST /search/bulk` : (statut, `HX-Redirect`, corps).
async fn bulk(app: &Router, who: Option<&Agent>, form: &str, csrf: bool) -> R<(StatusCode, Option<String>, String)> {
    let mut req = Request::post("/search/bulk")
        .header(header::ORIGIN, ORIGIN)
        .header(header::ACCEPT_LANGUAGE, "fr")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8");
    if let Some(who) = who {
        req = req.header(header::COOKIE, &who.cookies);
        if csrf {
            req = req.header("HX-CSRF", &who.token);
        }
    }
    let res = app.clone().oneshot(req.body(Body::from(form.to_owned()))?).await?;
    let status = res.status();
    let to = res.headers().get("HX-Redirect").and_then(|v| v.to_str().ok()).map(str::to_owned);
    let location = res.headers().get(header::LOCATION).and_then(|v| v.to_str().ok()).map(str::to_owned);
    let body = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    Ok((status, to.or(location), body))
}

fn pick(n: i64, version: i64) -> String {
    format!("pick=WS-{n}%3A{version}")
}

#[tokio::test]
async fn ac_p1_t21_bulk_refuses_bad_requests() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "salma@example.org", "agent").await?;
    let viewer = signed_in(&app, &pool, "yanis@example.org", "viewer").await?;
    let gone = signed_in(&app, &pool, "ines@example.org", "agent").await?;
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid").bind(&gone.id).execute(&pool).await?;
    let n = conv(&pool, "Omar", "Écran éteint").await?;
    let affichage = tag(&pool, "affichage", "affichage").await?;
    let old = tag(&pool, "ancienne", "ancienne").await?;
    sqlx::query("UPDATE tags SET archived_at = now() WHERE id = $1::uuid").bind(&old).execute(&pool).await?;
    let search = "q=&by=tag&period=recent";
    let good = format!("{search}&do=tag&tag={affichage}&{}", pick(n, 0));

    // Sans cookie : refusé par la protection CSRF ; session close entre-temps : vers la connexion.
    assert_eq!(bulk(&app, None, &good, false).await?.0, StatusCode::FORBIDDEN);
    let closed = signed_in(&app, &pool, "bilal@example.org", "agent").await?;
    sqlx::query("DELETE FROM sessions WHERE agent_id = $1::uuid").bind(&closed.id).execute(&pool).await?;
    let (status, to, _) = bulk(&app, Some(&closed), &good, true).await?;
    assert_eq!((status, to.as_deref()), (StatusCode::SEE_OTHER, Some("/login")));
    assert_eq!(bulk(&app, Some(&agent), &good, false).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(bulk(&app, Some(&viewer), &good, true).await?.0, StatusCode::FORBIDDEN);

    let (status, _, body) = bulk(&app, Some(&agent), &format!("{search}&do=tag&tag={affichage}"), true).await?;
    assert_eq!((status, body.as_str()), (StatusCode::UNPROCESSABLE_ENTITY, "Cochez au moins une demande."));
    let many: Vec<String> = (1..=i64::try_from(limits::BULK_PICKS_MAX)? + 1).map(|k| pick(k, 0)).collect();
    let (status, _, body) =
        bulk(&app, Some(&agent), &format!("{search}&do=tag&tag={affichage}&{}", many.join("&")), true).await?;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::UNPROCESSABLE_ENTITY, "50 demandes au plus à la fois : décochez-en quelques-unes.")
    );

    // Borne des champs : 5 champs du geste et 53 cases (50 demandes, 3 en double) passent ; un champ de plus, non.
    let mut cases: Vec<String> = (900_000..900_050).map(|k| pick(k, 0)).collect();
    cases.extend((900_000..900_003).map(|k| pick(k, 0)));
    let fields = format!("{search}&do=tag&tag={affichage}&{}", cases.join("&"));
    assert_eq!(fields.split('&').count(), limits::BULK_FORM_MAX_FIELDS);
    assert_eq!(bulk(&app, Some(&agent), &fields, true).await?.0, StatusCode::OK);
    let (status, _, _) = bulk(&app, Some(&agent), &format!("{fields}&{}", pick(900_000, 0)), true).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let affichage_q = format!("do=tag&tag={affichage}&{}", pick(n, 0));
    for bad in [
        format!("{search}&do=tag&tag={affichage}&pick=WS-{n}"),
        format!("{search}&do=tag&tag={affichage}&{}&{}", pick(n, 0), pick(n, 1)),
        format!("{search}&do=untag&tag={affichage}&{}", pick(n, 0)),
        format!("{search}&do=tag&tag=affichage&{}", pick(n, 0)),
        format!("{search}&do=assign&agent=salma&{}", pick(n, 0)),
        format!("{search}&do=tag&{}", pick(n, 0)),
        format!("q=&by=mosque&period=recent&{affichage_q}"),
        format!("q=&by=tag&period=week&{affichage_q}"),
        format!("q=&by=tag&by=tag&period=recent&{affichage_q}"),
        format!("{search}&do=tag&do=tag&tag={affichage}&{}", pick(n, 0)),
        format!("{search}&zzz=1&{affichage_q}"),
    ] {
        assert_eq!(bulk(&app, Some(&agent), &bad, true).await?.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (status, _, body) =
        bulk(&app, Some(&agent), &format!("{search}&do=tag&tag={old}&{}", pick(n, 0)), true).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(body.contains("étiquette"), "{body}");
    let (status, _, _) =
        bulk(&app, Some(&agent), &format!("{search}&do=assign&agent={}&{}", gone.id, pick(n, 0)), true).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _, _) =
        bulk(&app, Some(&agent), &format!("{search}&do=assign&agent={}&{}", viewer.id, pick(n, 0)), true).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    // Rien n'a été écrit.
    assert_eq!(state(&pool, n).await?, (0, Vec::new(), None));
    Ok(())
}

#[tokio::test]
async fn ac_p1_t21_bulk_tag_one_commit_each() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "salma@example.org", "agent").await?;
    let affichage = tag(&pool, "affichage", "affichage").await?;
    let fresh = conv(&pool, "Omar", "Écran éteint").await?;
    let stale = conv(&pool, "Bilal", "Écran noir").await?;
    let tagged = conv(&pool, "Inès", "Écran figé").await?;
    put(&pool, tagged, &affichage).await?;
    // Modifiée par un collègue après l'affichage de la page.
    sqlx::query("UPDATE conversations SET version = 1 WHERE number = $1").bind(stale).execute(&pool).await?;
    let form = format!(
        "q=%C3%A9cran&by=person&period=all&do=tag&tag={affichage}&{}&{}&{}&{}",
        pick(fresh, 0),
        pick(stale, 0),
        pick(tagged, 0),
        pick(fresh, 0)
    );
    let (status, to, _) = bulk(&app, Some(&agent), &form, true).await?;
    assert_eq!(status, StatusCode::OK);
    let to = to.ok_or("pas de HX-Redirect")?;
    assert_eq!(to, "/search?q=%C3%A9cran&by=person&period=all&did=tag&changed=1&same=2");
    assert_eq!(state(&pool, fresh).await?, (1, vec![affichage.clone()], None));
    assert_eq!(state(&pool, stale).await?, (1, Vec::new(), None));
    assert_eq!(state(&pool, tagged).await?, (0, vec![affichage.clone()], None));
    let events: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM conversation_events e JOIN conversations c ON c.id = e.conversation_id WHERE c.number = $1",
    )
    .bind(fresh)
    .fetch_one(&pool)
    .await?;
    assert_eq!(events, 1);
    let (status, html) = get(&app, &to, &agent).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        html.contains(r#"<p id="bulk-result" role="status">Demandes étiquetées : 1 · restées telles quelles : 2</p>"#),
        "{html}"
    );
    // Un compte rendu illisible est refusé comme tout paramètre inconnu.
    for bad in [
        "did=merge&changed=1&same=0",
        "did=tag&changed=51&same=0",
        "did=tag&changed=x&same=0",
        "did=tag&changed=%2B1&same=0",
        "did=tag&changed=&same=0",
        "did=tag&changed=1",
    ] {
        assert_eq!(get(&app, &format!("/search?{bad}"), &agent).await?.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p1_t21_bulk_assign_one_commit_each() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "salma@example.org", "agent").await?;
    let other = signed_in(&app, &pool, "yanis@example.org", "agent").await?;
    let fresh = conv(&pool, "Omar", "Écran éteint").await?;
    let theirs = conv(&pool, "Bilal", "Écran noir").await?;
    let gone = conv(&pool, "Inès", "Écran figé").await?;
    let stale = conv(&pool, "Karim", "Écran sombre").await?;
    sqlx::query("UPDATE conversations SET version = 2 WHERE number = $1").bind(stale).execute(&pool).await?;
    sqlx::query("UPDATE conversations SET assignee_id = $2::uuid WHERE number = $1")
        .bind(theirs)
        .bind(&other.id)
        .execute(&pool)
        .await?;
    sqlx::query("DELETE FROM conversations WHERE number = $1").bind(gone).execute(&pool).await?;
    let form = format!(
        "q=&by=tag&period=recent&do=assign&agent={}&{}&{}&{}&{}",
        other.id,
        pick(fresh, 0),
        pick(theirs, 0),
        pick(gone, 0),
        pick(stale, 1)
    );
    let (status, to, _) = bulk(&app, Some(&agent), &form, true).await?;
    assert_eq!(status, StatusCode::OK);
    let to = to.ok_or("pas de HX-Redirect")?;
    assert_eq!(to, "/search?by=tag&period=recent&did=assign&changed=1&same=3");
    assert_eq!(state(&pool, fresh).await?, (1, Vec::new(), Some(other.id.clone())));
    assert_eq!(state(&pool, theirs).await?, (0, Vec::new(), Some(other.id.clone())));
    assert_eq!(state(&pool, stale).await?, (2, Vec::new(), None));
    let (_, html) = get(&app, &to, &agent).await?;
    assert!(
        html.contains(r#"<p id="bulk-result" role="status">Demandes passées : 1 · restées telles quelles : 3</p>"#),
        "{html}"
    );
    Ok(())
}

#[tokio::test]
async fn ac_p1_t21_bulk_hidden_from_viewer() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "salma@example.org", "agent").await?;
    let viewer = signed_in(&app, &pool, "yanis@example.org", "viewer").await?;
    let affichage = tag(&pool, "affichage", "affichage").await?;
    let boitier = tag(&pool, "boitier", "boîtier").await?;
    let old = tag(&pool, "ancienne", "ancienne").await?;
    sqlx::query("UPDATE tags SET archived_at = now() WHERE id = $1::uuid").bind(&old).execute(&pool).await?;
    let n = conv(&pool, "Omar", "Écran éteint").await?;
    put(&pool, n, &affichage).await?;
    put(&pool, n, &boitier).await?;
    sqlx::query("UPDATE conversations SET version = 4 WHERE number = $1").bind(n).execute(&pool).await?;
    let (_, html) = get(&app, "/search", &viewer).await?;
    assert!(!html.contains(r#"name="pick""#) && !html.contains("/search/bulk"), "{html}");
    let (_, html) = get(&app, "/search", &agent).await?;
    // Une case par ligne, hors du lien, dans chacun des deux groupes de la demande ; seule la première est envoyée.
    let sent = format!(r#"<input type="checkbox" class="pick" name="pick" value="WS-{n}:4""#);
    let twin = format!(r#"<input type="checkbox" class="pick" value="WS-{n}:4""#);
    assert_eq!((html.matches(&sent).count(), html.matches(&twin).count()), (1, 1), "{html}");
    assert!(html.find(&sent) < html.find(&twin), "la case envoyée est la première");
    assert!(html.contains(r#"hx-post="/search/bulk""#));
    // Étiquettes actives seulement ; personnes qui peuvent recevoir des demandes.
    assert!(html.contains(&format!(r#"<option value="{affichage}">affichage</option>"#)));
    assert!(!html.contains(&format!(r#"value="{old}""#)));
    assert!(html.contains(&format!(r#"<option value="{}">salma</option>"#, agent.id)));
    assert!(!html.contains(&format!(r#"<option value="{}">"#, viewer.id)));
    // Les étiquettes restent offertes quel que soit le regroupement, et les titres d'étiquette quel que soit le rôle.
    let (_, html) = get(&app, "/search?by=person", &agent).await?;
    assert!(html.contains(&format!(r#"<option value="{affichage}">affichage</option>"#)));
    let (_, html) = get(&app, "/search", &viewer).await?;
    assert!(html.contains("<bdi>affichage</bdi> · 1"), "{html}");
    Ok(())
}
