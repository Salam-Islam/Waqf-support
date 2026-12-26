//! P5-T16c : l'écran « Listes » (`/bot/lists`), sur une vraie base. Textes et adresses inventés.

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

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;
const PAGE: &str = "/bot/lists";
const IDEAS: &str = "0190a8f0-0000-7000-8000-0000000000d1";
const WORDS: &str = "0190a8f0-0000-7000-8000-0000000000d2";
const DARK: &str = "0190a8f0-0000-7000-8000-0000000000e1";
const NIGHT: &str = "0190a8f0-0000-7000-8000-0000000000e2";
const ASR: &str = "0190a8f0-0000-7000-8000-0000000000e3";

struct Site {
    app: Router,
    pool: PgPool,
    admin: String,
    agent: String,
    viewer: String,
    _db: testkit::db::TestDb,
}

async fn signed_in(pool: &PgPool, role: &str) -> R<String> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1 || '@example.org', $1, $1::agent_role) RETURNING id::text",
    )
    .bind(role)
    .fetch_one(pool)
    .await?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, AgentId::parse(&id)?, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok(format!("__Host-sid={}", token.as_str()))
}

/// Deux listes, et trois entrées : deux idées et un mot, chacune avec un texte (question 2) et une adresse (question 3).
async fn site() -> R<Site> {
    let (pool, db) = testkit::db::fresh().await?;
    testkit::bot::raw_asking(&pool).await?;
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
    let app = web::router(settings, pool.clone(), Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?)))?;
    sqlx::query(
        "INSERT INTO bot_lists (id, name, created_at) VALUES ($1::uuid, 'Idées <b>', now()), ($2::uuid, 'Mots', now())",
    )
    .bind(IDEAS)
    .bind(WORDS)
    .execute(&pool)
    .await?;
    for (id, list, said, minute) in [
        (DARK, IDEAS, "Un <i>thème</i> sombre", 1),
        (NIGHT, IDEAS, "Mode nuit", 2),
        (ASR, WORDS, "« Asr » mal écrit", 3),
    ] {
        sqlx::query(
            "INSERT INTO bot_list_entries (id, list_id, bot_version, bot_at, locale, created_at, status_since)
             SELECT $1::uuid, $2::uuid, 1, '1.4.0', 'fr', t, t
             FROM (SELECT '2026-11-30 10:00Z'::timestamptz + $3 * interval '1 minute' AS t) AS sent",
        )
        .bind(id)
        .bind(list)
        .bind(minute)
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO bot_list_answers (entry_id, rank, question, is_email, value)
             VALUES ($1::uuid, 1, 2, false, $2), ($1::uuid, 2, 3, true, 'p' || $3 || '@example.net')",
        )
        .bind(id)
        .bind(said)
        .bind(minute)
        .execute(&pool)
        .await?;
    }
    let (admin, agent) = (signed_in(&pool, "admin").await?, signed_in(&pool, "agent").await?);
    let viewer = signed_in(&pool, "viewer").await?;
    Ok(Site { app, pool, admin, agent, viewer, _db: db })
}

impl Site {
    async fn send(&self, req: Request<Body>) -> R<(StatusCode, String)> {
        let res = self.app.clone().oneshot(req).await?;
        let status = res.status();
        if let Some(to) = res.headers().get("HX-Redirect") {
            return Ok((status, to.to_str()?.to_owned()));
        }
        Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
    }

    async fn get(&self, path: &str, who: &str) -> R<(StatusCode, String)> {
        self.send(Request::get(path).header(header::COOKIE, who).body(Body::empty())?).await
    }
}

/// Un observateur ne voit rien ; un agent lit.
#[tokio::test]
async fn ac_p5_t16_lists_screen_needs_rights() -> R {
    let site = site().await?;
    assert_eq!(site.get(PAGE, &site.viewer).await?.0, StatusCode::NOT_FOUND);
    for who in [&site.agent, &site.admin] {
        assert_eq!(site.get(PAGE, who).await?.0, StatusCode::OK);
    }
    assert!(site.get("/bot", &site.agent).await?.1.contains(r#"href="/bot/lists""#));
    assert!(!site.get("/bot", &site.viewer).await?.1.contains(r#"href="/bot/lists""#));
    Ok(())
}

#[tokio::test]
async fn ac_p5_t16_lists_screen_filters_and_searches() -> R {
    let site = site().await?;
    let (_, all) = site.get(PAGE, &site.agent).await?;
    let place = |text: &str| all.find(text);
    assert!(
        place("« Asr »").is_some()
            && place("« Asr »") < place("Mode nuit")
            && place("Mode nuit") < place("Un &#60;i&#62;thème"),
        "{all}"
    );
    assert!(all.contains("Votre &#60;prénom&#62; ?") && all.contains("p1@example.net"), "{all}");
    assert!(all.contains("Idées &#60;b&#62;</bdi> · 2 nouvelles") && all.contains("Mots</bdi> · 1 nouvelle"), "{all}");
    assert!(all.contains(r#"datetime="2026-11-30T10:03Z""#) && all.contains("Français"));
    assert!(!all.contains("<i>thème"));
    for (query, shown) in [
        (format!("?list={IDEAS}"), [true, true, false]),
        ("?q=theme".to_owned(), [true, false, false]),
        ("?q=p3%40example.net".to_owned(), [false, false, true]),
        (format!("?list={IDEAS}&q=p3"), [false, false, false]),
        ("?status=done".to_owned(), [false, false, false]),
        ("?status=new&q=&list=".to_owned(), [true, true, true]),
    ] {
        let (status, html) = site.get(&format!("{PAGE}{query}"), &site.agent).await?;
        let seen = [DARK, NIGHT, ASR].map(|id| html.contains(&format!(r#"id="entree-{id}""#)));
        assert_eq!((status, seen), (StatusCode::OK, shown), "{query}");
        assert_eq!(html.contains("Aucune entrée ne correspond."), shown == [false; 3], "{query}");
        for (code, said) in [("new", "Nouvelle"), ("done", "Faite")] {
            let chosen = query.contains(&format!("status={code}"));
            assert_eq!(html.contains(&format!(r#"value="{code}" selected>{said}"#)), chosen, "{query}");
        }
    }
    // Les liens gardent la recherche ; trop longue, elle ne montre pas tout.
    let html = site.get(&format!("{PAGE}?q=a%26b&status=new"), &site.agent).await?.1;
    assert!(html.contains(&format!("/bot/lists?list={IDEAS}&#38;status=new&#38;q=a%26b")), "{html}");
    let html = site.get(&format!("{PAGE}?q={}", "a".repeat(101)), &site.agent).await?.1;
    assert!(html.contains(r#"id="lists-long""#) && !html.contains("entree-"), "{html}");
    for wrong in ["?list=x", "?status=x", "?after=x", "?list=0190a8f0-0000-7000-8000-000000000999"] {
        assert_eq!(site.get(&format!("{PAGE}{wrong}"), &site.agent).await?.0, StatusCode::NOT_FOUND, "{wrong}");
    }
    for language in ["fr", "en", "ar"] {
        let html = site.get(PAGE, &format!("{}; __Host-waqf-lang={language}", site.admin)).await?.1;
        assert!(!html.contains(">lists-") && !html.contains("\"lists-"), "clé non traduite, {language}");
    }
    // Archivée, une liste reste dans la navigation tant qu'elle a des nouvelles, ou si elle est ouverte.
    sqlx::query("UPDATE bot_lists SET archived_at = now() WHERE id = $1::uuid").bind(WORDS).execute(&site.pool).await?;
    let listed = |html: &str| html.contains("Mots</bdi> (archivée)");
    assert!(listed(&site.get(PAGE, &site.agent).await?.1));
    sqlx::query("UPDATE bot_list_entries SET status = 'done' WHERE id = $1::uuid")
        .bind(ASR)
        .execute(&site.pool)
        .await?;
    assert!(!listed(&site.get(PAGE, &site.agent).await?.1));
    assert!(listed(&site.get(&format!("{PAGE}?list={WORDS}"), &site.agent).await?.1));
    // Note et doublon rangé : l'entrée gardée dit combien, et la recherche montre aussi le doublon.
    sqlx::query("UPDATE bot_list_entries SET merged_into = $2::uuid WHERE id = $1::uuid")
        .bind(NIGHT)
        .bind(DARK)
        .execute(&site.pool)
        .await?;
    sqlx::query("UPDATE bot_list_entries SET note = '<b> vu', status = 'done' WHERE id = $1::uuid")
        .bind(DARK)
        .execute(&site.pool)
        .await?;
    let html = site.get(PAGE, &site.agent).await?.1;
    assert!(
        html.contains("envoyée 2 fois") && html.contains("&#60;b&#62; vu</span>") && html.contains(">Faite</span>"),
        "{html}"
    );
    assert!(!html.contains(NIGHT) && !html.contains("Doublon"), "{html}");
    let html = site.get(&format!("{PAGE}?q=nuit"), &site.agent).await?.1;
    assert!(html.contains(NIGHT) && html.contains("Doublon d’une autre entrée"), "{html}");
    // Aucune entrée, aucune liste : on le dit. Base illisible : une erreur.
    sqlx::query("DELETE FROM bot_list_entries").execute(&site.pool).await?;
    assert!(site.get(PAGE, &site.agent).await?.1.contains("encore rien envoyé"));
    sqlx::query("DELETE FROM bot_lists").execute(&site.pool).await?;
    assert!(site.get(PAGE, &site.agent).await?.1.contains("Aucune liste pour l’instant."));
    sqlx::query("ALTER TABLE bot_lists RENAME TO bot_lists_gone").execute(&site.pool).await?;
    assert_eq!(site.get(PAGE, &site.agent).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}

#[tokio::test]
async fn ac_p5_t16_lists_screen_pages() -> R {
    let site = site().await?;
    sqlx::query(
        "INSERT INTO bot_list_entries (list_id, bot_version, bot_at, locale, created_at, status_since)
         SELECT $1::uuid, 1, '1.4.0', 'fr', '2026-11-30 11:00Z', now() FROM generate_series(1, 48)",
    )
    .bind(IDEAS)
    .execute(&site.pool)
    .await?;
    let (_, first) = site.get(&format!("{PAGE}?status=new"), &site.agent).await?;
    assert_eq!(first.matches(r#"id="entree-"#).count(), 50);
    let older =
        first.split(r#"class="button" href=""#).nth(1).and_then(|rest| rest.split('"').next()).ok_or("suite")?;
    let older = older.replace("&#38;", "&");
    assert!(older.starts_with("/bot/lists?status=new&after="), "{older}");
    let (_, second) = site.get(&older, &site.agent).await?;
    assert_eq!(second.matches(r#"id="entree-"#).count(), 1);
    assert!(second.contains(&format!("entree-{DARK}")));
    assert!(
        second.contains(r#"class="button" href="/bot/lists?status=new""#) && !second.contains("after="),
        "{second}"
    );
    Ok(())
}
