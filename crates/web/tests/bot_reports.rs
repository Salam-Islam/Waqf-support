//! P5-T5d (F-BOT-8, BOT §13) : signalements du bot et la vue « À faire », sur une vraie base. Textes inventés.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};

use domain::{AgentId, Timestamp};
use sqlx::PgPool;
use store::sessions;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const NOW: i64 = 1_796_000_000_000_000;
const ORIGIN: &str = "https://support.example.org";

fn app(pool: &PgPool) -> R<Router> {
    let origin = PublicOrigin::parse(ORIGIN)?;
    let settings = Settings {
        client_ip: ClientIpSource::parse("proxy", &origin)?,
        public_origin: origin,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: domain::response::AllowedLinks::default(),
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    };
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router_with_bot(settings, pool.clone(), clock, None, (web::BotSource::Off, None))?)
}

/// Identifiant et cookie de session.
async fn signed_in(pool: &PgPool, role: &str, name: &str) -> R<(AgentId, String)> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($2 || '@example.org', $2, $1::agent_role) RETURNING id::text",
    )
    .bind(role)
    .bind(name)
    .fetch_one(pool)
    .await?;
    let agent = AgentId::parse(&id)?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, agent, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok((agent, format!("__Host-sid={}", token.as_str())))
}

async fn get(app: &Router, uri: &str, cookie: &str) -> R<(StatusCode, String)> {
    let req = Request::get(uri).header(header::COOKIE, cookie).header(header::ACCEPT_LANGUAGE, "fr");
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Statut, `HX-Redirect` et page.
async fn post(app: &Router, path: &str, cookie: &str, form: &[(&str, &str)]) -> R<(StatusCode, String, String)> {
    let res = app.clone().oneshot(Request::get("/login").header(header::COOKIE, cookie).body(Body::empty())?).await?;
    let seed = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let seed = seed.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let req = Request::post(path)
        .header(header::COOKIE, format!("{seed}; {cookie}"))
        .header("HX-CSRF", after.split('"').next().ok_or("jeton mal formé")?)
        .header(header::ORIGIN, ORIGIN)
        .header(header::ACCEPT_LANGUAGE, "fr")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    let body = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(form).finish();
    let res = app.clone().oneshot(req.body(Body::from(body))?).await?;
    let to = res.headers().get("HX-Redirect").map(|to| to.to_str().map(str::to_owned)).transpose()?;
    let status = res.status();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    Ok((status, to.unwrap_or_default(), html))
}

/// Début, message en deux langues avec balisage, boutons en français, équipe. `text` : le message en français.
fn plan(text: &str) -> String {
    format!(
        r#"{{"format":3,"flows":[{{"id":1,"name":"Accueil","kind":"default","blocks":[
        {{"id":1,"type":"start","next":2}},
        {{"id":2,"type":"message","text":{{"fr":"{text}","ar":"أهلا"}},"next":3}},
        {{"id":3,"type":"buttons","text":{{"fr":"Quel souci ?"}},"buttons":[{{"label":{{"fr":"Mot de passe"}},"next":4}},{{"label":{{"fr":"Autre"}},"next":4}}]}},
        {{"id":4,"type":"team"}}]}}],"responses":[]}}"#
    )
}

async fn draft(pool: &PgPool, author: AgentId, plan: &str) -> R {
    sqlx::query(
        "INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at)
         VALUES (1, 3, 0, 9, 2, $1, $2::uuid, now()) ON CONFLICT (id) DO UPDATE SET plan = excluded.plan",
    )
    .bind(plan)
    .bind(author.to_string())
    .execute(pool)
    .await?;
    Ok(())
}

async fn stored(pool: &PgPool) -> R<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT concat_ws('|', block, coalesce(version::text, '-'), reason, coalesce(lang, '-'), coalesce(comment, '-'), coalesce(outcome, '-'))
         FROM bot_reports ORDER BY id",
    )
    .fetch_all(pool)
    .await?)
}

/// Un signalement du bloc `block`, reçu à l'heure de l'horloge d'essai ; rend son adresse.
async fn reported(pool: &PgPool, author: AgentId, block: i64, reason: &str, comment: Option<&str>) -> R<String> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO bot_reports (block, reason, lang, comment, author_id, created_at)
         VALUES ($1, $2, CASE WHEN $2 = 'translation' THEN 'ar' END, $3, $4::uuid, '2026-11-30 08:05Z') RETURNING id::text",
    )
    .bind(block)
    .bind(reason)
    .bind(comment)
    .bind(author.to_string())
    .fetch_one(pool)
    .await?;
    Ok(format!("/bot/reports/{id}"))
}

/// L'équipe lit le signalement ; un rédacteur dit une fois ce qu'il en a fait, et l'auteur le lit.
#[tokio::test]
async fn ac_p5_t5_todo_from_the_report_to_its_answer() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, aicha) = signed_in(&pool, "agent", "Aïcha <b>").await?;
    let (_, admin) = signed_in(&pool, "admin", "Samira").await?;
    draft(&pool, agent, &plan("Bienvenue <i>ici</i>.")).await?;
    let (_, html) = get(&app, "/bot", &aicha).await?;
    assert!(html.contains(r#"<a href="/bot/todo">À faire</a>"#), "{html}");
    let (status, html) = get(&app, "/bot/todo", &aicha).await?;
    assert!(status == StatusCode::OK && html.contains("Aucun signalement n’attend de réponse."), "{html}");

    let path = reported(&pool, agent, 2, "translation", Some("Il manque <b>la suite</b>.")).await?;
    let (_, html) = get(&app, "/bot/todo", &aicha).await?;
    for shown in [
        "<p><b>La traduction est fausse : Arabe</b></p>",
        "<bdi>Il manque &#60;b&#62;la suite&#60;/b&#62;.</bdi>",
        "<bdi>Aïcha &#60;b&#62;</bdi>",
        r#"datetime="2026-11-30T08:05Z">2026-11-30 08:05 UTC</time>"#,
        r##"<a href="/bot?flow=1#ouvrir-2"><bdi>Message : Bienvenue &#60;i&#62;ici&#60;/i&#62;.</bdi></a>"##,
    ] {
        assert!(html.contains(shown), "{shown} : {html}");
    }
    assert!(
        !html.contains("Suite donnée") && !html.contains("Aucun signalement"),
        "sans D10, on lit seulement : {html}"
    );
    let (_, html) = get(&app, "/bot/todo", &admin).await?;
    assert!(html.contains("Suite donnée") && html.contains(&format!(r#"hx-post="{path}""#)), "{html}");
    assert!(!html.contains("Signalement classé."), "{html}");

    let (status, _, html) = post(&app, &path, &admin, &[("outcome", "")]).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("Choisissez la suite donnée."), "{html}");
    let (status, to, _) = post(&app, &path, &admin, &[("outcome", "up_to_date")]).await?;
    assert_eq!((status, to.as_str()), (StatusCode::OK, "/bot/todo?done=1"));
    let (_, html) = get(&app, &to, &admin).await?;
    assert!(html.contains(r#"<p role="status" tabindex="-1" autofocus>Signalement classé."#), "{html}");
    let (status, _, html) = post(&app, &path, &admin, &[("outcome", "fixed")]).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains("Ce signalement est déjà traité.") && html.contains("Aucun signalement n’attend"), "{html}");
    assert_eq!(stored(&pool).await?, ["2|-|translation|ar|Il manque <b>la suite</b>.|up_to_date"]);

    let (_, html) = get(&app, "/bot/todo", &aicha).await?;
    assert!(html.contains("Réponses à vos signalements") && html.contains("Écarté : déjà à jour"), "{html}");
    assert!(html.contains("<bdi>Samira</bdi>"), "{html}");
    let (_, html) = get(&app, "/bot/todo", &admin).await?;
    assert!(!html.contains("Réponses à vos signalements"), "à son auteur seulement");
    Ok(())
}

/// Chaque signalement nomme son bloc tel qu'il est aujourd'hui : titre de la réponse citée, ou bloc retiré depuis.
#[tokio::test]
async fn ac_p5_t5_todo_names_the_block_of_today() -> R {
    const ANSWER: &str = "0190a8f0-0000-7000-8000-00000000000a";
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent", "Aïcha").await?;
    sqlx::query(
        "INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at)
         VALUES ($1::uuid, 'Retrouver son accès', 'public', $2::uuid, now(), now())",
    )
    .bind(ANSWER)
    .bind(agent.to_string())
    .execute(&pool)
    .await?;
    let team = r#"{"id":4,"type":"team"}"#;
    let answer = format!(r#"{{"id":4,"type":"answer","response":"{ANSWER}"}}"#);
    draft(&pool, agent, &plan("Bonjour.").replace(team, &answer)).await?;
    reported(&pool, agent, 4, "outdated", None).await?;
    reported(&pool, agent, 8, "no_answer", None).await?;
    let (_, html) = get(&app, "/bot/todo", &cookie).await?;
    assert!(html.contains("Retrouver son accès</bdi></a>") && html.contains("Le texte est faux ou dépassé"), "{html}");
    assert_eq!(html.matches("Ce bloc n’est plus dans le bot en préparation.").count(), 1, "{html}");
    assert!(html.contains("Le bot aurait dû répondre à la question"), "{html}");
    Ok(())
}

/// D8 lit, D10 classe ; une panne ne passe jamais pour un geste réussi.
#[tokio::test]
async fn ac_p5_t5_todo_needs_the_right() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent", "Aïcha").await?;
    let (_, viewer) = signed_in(&pool, "viewer", "Vue").await?;
    let (_, admin) = signed_in(&pool, "admin", "Samira").await?;
    let path = reported(&pool, agent, 2, "outdated", None).await?;
    let fixed = [("outcome", "fixed")];
    assert_eq!(get(&app, "/bot/todo", &viewer).await?.0, StatusCode::NOT_FOUND);
    for (path, who) in [(path.as_str(), &viewer), (path.as_str(), &cookie), ("/bot/reports/x", &admin)] {
        assert_eq!(post(&app, path, who, &fixed).await?.0, StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(stored(&pool).await?, ["2|-|outdated|-|-|-"]);
    sqlx::query("ALTER TABLE bot_reports DROP COLUMN settled_at").execute(&pool).await?;
    assert_eq!(post(&app, &path, &admin, &fixed).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}
