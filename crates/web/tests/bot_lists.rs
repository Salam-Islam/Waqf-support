//! P5-T16c : l'écran « Listes » (`/bot/lists`), sur une vraie base. Textes et adresses inventés.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::contact_form::DisposableDomains;
use domain::proof_of_work::Difficulty;
use domain::{AgentId, EmailAddress, Timestamp};
use sqlx::PgPool;
use store::sessions;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{ContactForm, CsrfKey, IpHashKey, PublicOrigin, Settings};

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

fn settings() -> R<Settings> {
    let origin = PublicOrigin::parse(ORIGIN)?;
    Ok(Settings {
        client_ip: ClientIpSource::parse("proxy", &origin)?,
        public_origin: origin,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: domain::response::AllowedLinks::default(),
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    })
}

fn clock() -> R<Arc<FakeClock>> {
    Ok(Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?)))
}

/// Le même site, formulaire de contact ouvert ; sa boîte est `contact@example.org`.
fn with_form(pool: &PgPool) -> R<Router> {
    let form = ContactForm::new(
        ContactForm::origins(&[ORIGIN.to_owned()])?,
        DisposableDomains::default(),
        Difficulty::default(),
        EmailAddress::parse("contact@example.org")?,
        None,
    );
    Ok(web::router_with_contact_form(settings()?, pool.clone(), clock()?, form)?)
}

/// Deux listes, et trois entrées : deux idées et un mot, chacune avec un texte (question 2) et une adresse (question 3).
async fn site() -> R<Site> {
    let (pool, db) = testkit::db::fresh().await?;
    testkit::bot::raw_asking(&pool).await?;
    let app = web::router(settings()?, pool.clone(), clock()?)?;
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

    async fn post(&self, path: &str, who: &str, body: &str) -> R<(StatusCode, String)> {
        let login = Request::get("/login").header(header::COOKIE, who).body(Body::empty())?;
        let res = self.app.clone().oneshot(login).await?;
        let cookie = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
        let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
        let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
        let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
        let csrf = after.split('"').next().ok_or("jeton mal formé")?;
        let req = Request::post(path)
            .header(header::COOKIE, format!("{cookie}; {who}"))
            .header("HX-CSRF", csrf)
            .header(header::ORIGIN, ORIGIN)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        self.send(req.body(Body::from(body.to_owned()))?).await
    }

    /// Un geste de l'agent sur une entrée.
    async fn on(&self, entry: &str, gesture: &str, body: &str) -> R<(StatusCode, String)> {
        self.post(&format!("{PAGE}/entries/{entry}/{gesture}"), &self.agent, body).await
    }

    async fn one(&self, sql: &'static str) -> R<String> {
        Ok(sqlx::query_scalar(sql).fetch_one(&self.pool).await?)
    }
}

fn entry(id: &str) -> String {
    format!("{PAGE}/entries/{id}")
}

/// Un observateur ne voit rien ; un agent lit et traite ; seul qui modifie le bot crée, renomme et archive.
#[tokio::test]
async fn ac_p5_t16_lists_screen_needs_rights() -> R {
    let site = site().await?;
    for path in [PAGE, &entry(DARK)] {
        assert_eq!(site.get(path, &site.viewer).await?.0, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(site.get(path, &site.agent).await?.0, StatusCode::OK, "{path}");
    }
    let status = format!("{}/status", entry(DARK));
    assert_eq!(site.post(&status, &site.viewer, "status=done&revision=0").await?.0, StatusCode::NOT_FOUND);
    for path in [PAGE.to_owned(), format!("{PAGE}/{IDEAS}/rename"), format!("{PAGE}/{IDEAS}/archive")] {
        assert_eq!(site.post(&path, &site.viewer, "name=X").await?.0, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(site.post(&path, &site.agent, "name=X").await?.0, StatusCode::FORBIDDEN, "{path}");
    }
    assert!(site.get("/bot", &site.agent).await?.1.contains(r#"href="/bot/lists""#));
    assert!(!site.get("/bot", &site.viewer).await?.1.contains(r#"href="/bot/lists""#));
    let manage = "Gérer les listes";
    assert!(!site.get(PAGE, &site.agent).await?.1.contains(manage));
    assert!(site.get(PAGE, &site.admin).await?.1.contains(manage));
    let untouched = "SELECT string_agg(status || revision, ' ') FROM bot_list_entries";
    assert_eq!(site.one(untouched).await?, "new0 new0 new0");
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
        for path in [PAGE, &entry(DARK)] {
            let html = site.get(path, &format!("{}; __Host-waqf-lang={language}", site.admin)).await?.1;
            assert!(!html.contains(">lists-") && !html.contains("\"lists-"), "clé non traduite, {language}");
        }
    }
    // Aucune liste : on le dit, et qui peut en créer une voit où.
    sqlx::query("DELETE FROM bot_list_entries").execute(&site.pool).await?;
    assert!(site.get(PAGE, &site.agent).await?.1.contains("encore rien envoyé"));
    sqlx::query("DELETE FROM bot_lists").execute(&site.pool).await?;
    assert!(site.get(PAGE, &site.agent).await?.1.contains("Aucune liste pour l’instant."));
    assert!(site.get(PAGE, &site.admin).await?.1.contains("Créez la première"));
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

/// L'état changé dans la liste : la ligne revient seule, à jour ; une page périmée ne change rien et montre l'entrée telle qu'elle est.
#[tokio::test]
async fn ac_p5_t16_status_changes_in_place() -> R {
    let site = site().await?;
    let pressed = |html: &str, code: &str| html.contains(&format!(r#"value="{code}" aria-pressed="true""#));
    let (status, part) = site.on(DARK, "status", "status=selected&revision=0&row=mixed").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(part.trim_start().starts_with("<li") && pressed(&part, "selected") && !pressed(&part, "new"), "{part}");
    assert!(part.contains(r#"name="revision" value="1""#) && part.contains("Idées &#60;b&#62;"), "{part}");
    let (status, part) = site.on(DARK, "status", "status=done&revision=0&row=one").await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(part.contains(r#"role="alert""#) && pressed(&part, "selected") && !part.contains("Idées"), "{part}");
    let (status, to) = site.on(DARK, "status", "status=done&revision=1").await?;
    assert_eq!((status, to), (StatusCode::OK, entry(DARK)));
    let (status, page) = site.on(DARK, "status", "status=new&revision=1").await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(
        page.contains(r#"id="main""#) && page.contains("Quelqu’un vient de modifier") && pressed(&page, "done"),
        "{page}"
    );
    for (body, path) in [("status=x&revision=2", "status"), ("status=new", "status"), ("revision=2", "autre")] {
        assert_eq!(site.on(DARK, path, body).await?.0, StatusCode::NOT_FOUND, "{path} {body}");
    }
    assert_eq!(site.one("SELECT status || revision FROM bot_list_entries WHERE revision > 0").await?, "done2");
    Ok(())
}

/// La note s'écrit, s'efface, et ne se perd pas quand elle est refusée.
#[tokio::test]
async fn ac_p5_t16_note_kept_when_refused() -> R {
    let site = site().await?;
    assert_eq!(site.on(DARK, "note", "revision=0&note=%3Cb%3E+vu").await?, (StatusCode::OK, entry(DARK)));
    assert!(site.get(&entry(DARK), &site.agent).await?.1.contains("&#60;b&#62; vu</textarea>"));
    assert!(site.get(PAGE, &site.agent).await?.1.contains("&#60;b&#62; vu</span>"));
    let (status, html) = site.on(DARK, "note", "revision=0&note=la+mienne").await?;
    assert_eq!(status, StatusCode::CONFLICT);
    let saved = "Note déjà enregistrée :</b> <span dir=\"auto\">&#60;b&#62; vu</span>";
    assert!(html.contains(saved), "{html}");
    assert!(html.contains("la mienne</textarea>") && html.contains(r#"name="revision" value="1""#), "{html}");
    // Un autre geste refusé la garde aussi.
    let html = site.on(DARK, "status", "status=done&revision=0&note=la+mienne").await?.1;
    assert!(html.contains("la mienne</textarea>") && html.contains(saved), "{html}");
    // Laissée telle que lue, elle laisse voir celle du collègue, même effacée.
    let html = site.on(DARK, "status", "status=done&revision=0&note=ancienne&noted=ancienne").await?.1;
    assert!(html.contains("&#60;b&#62; vu</textarea>") && !html.contains("ancienne"), "{html}");
    let (status, html) = site.on(DARK, "note", &format!("revision=1&note={}", "z".repeat(5_001))).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("zzz</textarea>") && html.contains("trop longue"), "{html}");
    assert_eq!(site.on(DARK, "note", "revision=1&note=+").await?.0, StatusCode::OK);
    assert_eq!(site.one("SELECT count(note)::text FROM bot_list_entries").await?, "0");
    Ok(())
}

/// Un doublon se cherche, se range sous l'entrée gardée et en ressort ; l'entrée supprimée disparaît.
#[tokio::test]
async fn ac_p5_t16_duplicates_grouped_from_the_screen() -> R {
    let site = site().await?;
    let search = |id: &str, words: &str| format!("{}?q={words}", entry(id));
    let html = site.get(&search(NIGHT, "p"), &site.agent).await?.1;
    let offered = |html: &str, id: &str| html.contains(&format!(r#"name="kept" value="{id}""#));
    assert!(offered(&html, DARK) && !offered(&html, NIGHT) && !offered(&html, ASR), "{html}");
    assert!(site.get(&search(NIGHT, "rien"), &site.agent).await?.1.contains("Aucune entrée ne correspond."));
    assert!(site.get(&search(NIGHT, &"a".repeat(101)), &site.agent).await?.1.contains("form-error"));
    let group = format!("revision=0&kept={DARK}&kept_revision=0");
    assert_eq!(site.on(NIGHT, "group", &group).await?, (StatusCode::OK, entry(DARK)));
    let (status, html) = site.on(NIGHT, "group", &group).await?;
    assert!(status == StatusCode::CONFLICT && html.contains("l’une de ces deux entrées"), "{html}");
    let list = site.get(PAGE, &site.agent).await?.1;
    assert!(list.contains("envoyée 2 fois") && !list.contains(NIGHT), "{list}");
    let kept = site.get(&entry(DARK), &site.agent).await?.1;
    assert!(!kept.contains(&format!(r#"href="{}""#, entry(DARK))), "pas de lien vers elle-même : {kept}");
    assert!(kept.contains("Mode nuit") && kept.contains(&format!("{}/ungroup", entry(NIGHT))), "{kept}");
    let night = site.get(&entry(NIGHT), &site.agent).await?.1;
    assert!(night.contains(&format!(r#"href="{}""#, entry(DARK))) && !night.contains("/status\""), "{night}");
    // Rangé, il n'est plus proposé.
    assert!(!offered(&site.get(&search(DARK, "nuit"), &site.agent).await?.1, NIGHT));
    let (status, html) = site.on(NIGHT, "ungroup", &format!("revision=0&back={DARK}")).await?;
    assert!(status == StatusCode::CONFLICT && html.contains(&format!(r#"id="entree-{DARK}""#)), "{html}");
    assert!(!html.contains("l’une de ces deux entrées"), "une seule entrée a changé : {html}");
    let back = format!("revision=1&back={DARK}");
    assert_eq!(site.on(NIGHT, "ungroup", &back).await?, (StatusCode::OK, entry(DARK)));
    assert_eq!(site.on(NIGHT, "delete", "revision=0").await?.0, StatusCode::CONFLICT);
    assert_eq!(site.on(NIGHT, "delete", "revision=2").await?, (StatusCode::OK, PAGE.to_owned()));
    assert_eq!(site.get(&entry(NIGHT), &site.agent).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(site.on(NIGHT, "status", "status=done&revision=2&row=one").await?.0, StatusCode::NOT_FOUND);
    assert_eq!(site.one("SELECT count(*)::text FROM bot_list_entries").await?, "2");
    Ok(())
}

/// Avant d'archiver la liste du bot en ligne, on le dit ; une fois archivée aussi. Une liste presque pleine se voit de toute l'équipe.
#[tokio::test]
async fn ac_p5_t16_live_list_warned_before_archiving() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::bot::raw_listing(&pool).await?;
    let app = web::router(settings()?, pool.clone(), clock()?)?;
    let (admin, agent) = (signed_in(&pool, "admin").await?, signed_in(&pool, "agent").await?);
    let site = Site { app, pool, admin, agent, viewer: String::new(), _db };
    let aside = "0193b5f0-0000-7000-8000-0000000000d2";
    sqlx::query("INSERT INTO bot_lists (id, name, created_at) VALUES ($1::uuid, 'Mots', now())")
        .bind(aside)
        .execute(&site.pool)
        .await?;
    let warned = |html: &str, id: &str, said: &str| html.contains(&format!(r#"id="en-ligne-{id}">{said}"#));
    let html = site.get(PAGE, &site.admin).await?.1;
    assert!(
        warned(&html, testkit::bot::LIST, "La version en ligne du bot range des réponses dans cette liste."),
        "{html}"
    );
    assert_eq!(html.matches("aria-describedby=\"en-ligne-").count(), 1, "{html}");
    assert!(!html.contains(&format!("en-ligne-{aside}")) && !html.contains("resque pleine"), "{html}");
    let archive = format!("{PAGE}/{}/archive", testkit::bot::LIST);
    assert_eq!(site.post(&archive, &site.admin, "").await?.0, StatusCode::OK);
    let html = site.get(PAGE, &site.admin).await?.1;
    let shown = r#"<div class="warnings"><p><bdi>Idées</bdi> : archivée, mais la version en ligne"#;
    assert!(html.contains(shown), "hors du volet replié : {html}");
    assert!(!html.contains("aria-describedby=\"en-ligne-"), "{html}");
    sqlx::query(
        "INSERT INTO bot_list_entries (list_id, bot_version, bot_at, locale, created_at, status_since)
         SELECT $1::uuid, 1, '1.4.0', 'fr', now(), now() FROM generate_series(1, $2)",
    )
    .bind(aside)
    .bind(i32::try_from(domain::limits::BOT_LIST_NEARLY_FULL)?)
    .execute(&site.pool)
    .await?;
    let html = site.get(PAGE, &site.agent).await?.1;
    assert!(html.contains("<bdi>Mots</bdi> : presque pleine, 45000 entrées") && !html.contains("en-ligne-"), "{html}");
    Ok(())
}

#[tokio::test]
async fn ac_p5_t16_lists_managed_from_the_screen() -> R {
    let site = site().await?;
    let on = |gesture: &str| format!("{PAGE}/{WORDS}/{gesture}");
    let (status, to) = site.post(PAGE, &site.admin, "name=Aide").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(to.starts_with("/bot/lists?list=") && site.get(&to, &site.admin).await?.0 == StatusCode::OK, "{to}");
    let (status, html) = site.post(PAGE, &site.admin, "name=AIDE").await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains("porte déjà ce nom") && html.contains(r#"value="AIDE""#), "{html}");
    assert_eq!(site.post(PAGE, &site.admin, "name=+").await?.0, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, html) = site.post(&on("rename"), &site.admin, "name=aide").await?;
    assert_eq!((status, html.matches(r#"value="aide""#).count()), (StatusCode::CONFLICT, 1), "{html}");
    let long = format!("name={}", "n".repeat(61));
    assert_eq!(site.post(&on("rename"), &site.admin, &long).await?.0, StatusCode::UNPROCESSABLE_ENTITY);
    let page = format!("{PAGE}?list={WORDS}");
    for (gesture, body) in [("rename", "name=Corrections"), ("archive", "")] {
        assert_eq!(site.post(&on(gesture), &site.admin, body).await?, (StatusCode::OK, page.clone()), "{gesture}");
    }
    // Archivée : dans la navigation tant qu'elle a des nouvelles, ou ouverte ; ses entrées restent.
    let nav = |html: &str| html.contains("Corrections</bdi> (archivée)");
    assert!(nav(&site.get(PAGE, &site.admin).await?.1));
    assert_eq!(site.on(ASR, "status", "status=done&revision=0").await?.0, StatusCode::OK);
    assert!(!nav(&site.get(PAGE, &site.admin).await?.1));
    let html = site.get(&page, &site.admin).await?.1;
    assert!(nav(&html) && html.contains("« Asr »") && html.contains(&on("restore")), "{html}");
    let taken = site.post(PAGE, &site.admin, "name=Corrections").await?.1;
    let (status, html) = site.post(&on("restore"), &site.admin, "").await?;
    let named = format!(
        r#"id="nom-{WORDS}" name="name" required maxlength="60" autocomplete="off" dir="auto" value="Corrections" aria-describedby"#
    );
    assert!(status == StatusCode::CONFLICT && html.contains(&named), "{html}");
    let taken = taken.split('=').nth(1).ok_or("liste")?;
    assert_eq!(site.post(&format!("{PAGE}/{taken}/archive"), &site.admin, "").await?.0, StatusCode::OK);
    assert_eq!(site.post(&on("restore"), &site.admin, "").await?.0, StatusCode::OK);
    assert_eq!(site.post(&on("autre"), &site.admin, "").await?.0, StatusCode::NOT_FOUND);
    let gone = format!("{PAGE}/0190a8f0-0000-7000-8000-000000000999/archive");
    assert_eq!(site.post(&gone, &site.admin, "").await?.0, StatusCode::NOT_FOUND);
    // Base illisible : une erreur, jamais « aucune liste ».
    sqlx::query("ALTER TABLE bot_lists RENAME TO bot_lists_gone").execute(&site.pool).await?;
    assert_eq!(site.get(PAGE, &site.admin).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}

/// Une case qui commence comme une formule reste du texte ; l'export suit la recherche et se note au journal, sans les mots cherchés.
#[tokio::test]
async fn ac_p5_t16_csv_formula_neutralised() -> R {
    let site = site().await?;
    for (id, said) in [(DARK, "=1+1"), (NIGHT, "\t@SUM(A1)\nsuite \"citée\""), (ASR, "+33")] {
        sqlx::query("UPDATE bot_list_answers SET value = $2 WHERE entry_id = $1::uuid AND NOT is_email")
            .bind(id)
            .bind(said)
            .execute(&site.pool)
            .await?;
    }
    sqlx::query("UPDATE bot_list_entries SET note = '-2' WHERE id = $1::uuid").bind(DARK).execute(&site.pool).await?;
    let csv = format!("{PAGE}/csv");
    assert!(site.get(&format!("{PAGE}?q=%40SUM"), &site.agent).await?.1.contains(&format!("{csv}?q=%40SUM")));
    assert_eq!(site.get(&csv, &site.viewer).await?.0, StatusCode::NOT_FOUND);
    let (status, file) = site.get(&format!("{csv}?list={IDEAS}"), &site.agent).await?;
    let lines = concat!(
        "\u{feff}\"Envoyée le (UTC)\";\"Liste\";\"État\";\"Langue\";\"Texte\";\"Adresse\";\"Note de l’équipe\";\"Nombre d’envois\";\"Doublon rangé\"\r\n",
        "\"2026-11-30 10:02\";\"Idées <b>\";\"Nouvelle\";\"Français\";\"'\t'@SUM(A1)\nsuite \"\"citée\"\"\";\"p2@example.net\";\"\";1;\"\"\r\n",
        "\"2026-11-30 10:01\";\"Idées <b>\";\"Nouvelle\";\"Français\";\"'=1+1\";\"p1@example.net\";\"'-2\";1;\"\"\r\n",
    );
    assert_eq!((status, file.as_str()), (StatusCode::OK, lines));
    let found = site.get(&format!("{csv}?q=p3%40example.net"), &site.agent).await?.1;
    assert!(found.contains("\"'+33\"") && found.lines().count() == 2, "{found}");
    let logged = "SELECT string_agg(details::text || coalesce(target, ''), ' ' ORDER BY seq) FROM audit.audit_log
                  WHERE action = 'bot.lists.exported'";
    let logged = site.one(logged).await?;
    assert!(logged.contains(IDEAS) && !logged.contains("example"), "{logged}");
    assert_eq!(site.get(&format!("{csv}?q={}", "a".repeat(101)), &site.agent).await?.0, StatusCode::NOT_FOUND);
    for _ in 2..domain::limits::REPORT_EXPORT_MAX_PER_WINDOW {
        assert_eq!(site.get(&csv, &site.agent).await?.0, StatusCode::OK);
    }
    assert_eq!(site.get(&csv, &site.agent).await?.0, StatusCode::TOO_MANY_REQUESTS);
    Ok(())
}

/// « En faire une demande » mène à la demande ; sans boîte en service pour le formulaire, on le dit et rien n'est créé.
#[tokio::test]
async fn ac_p5_t16_entry_becomes_a_request_from_the_screen() -> R {
    let mut site = site().await?;
    let button = format!("{}/request", entry(DARK));
    assert!(site.get(&entry(DARK), &site.agent).await?.1.contains(&button));
    assert_eq!(site.post(&button, &site.viewer, "revision=0").await?.0, StatusCode::NOT_FOUND);
    let off = "Aucune boîte email n’est en service";
    let (status, html) = site.on(DARK, "request", "revision=0&note=gardee").await?;
    assert!(status == StatusCode::CONFLICT && html.contains(off) && html.contains("gardee</textarea>"), "{html}");
    site.app = with_form(&site.pool)?;
    let (status, html) = site.on(DARK, "request", "revision=0").await?;
    assert!(status == StatusCode::CONFLICT && html.contains(off), "boîte absente : {html}");
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, plus_addressing)
         VALUES ('contact@example.org', 'reply.example.org', 'imap.example.org', 993, 'smtp.example.org', 587, 'mailbox-a', true)",
    )
    .execute(&site.pool)
    .await?;
    sqlx::query("UPDATE mailboxes SET send_mode = 'live'").execute(&site.pool).await?;
    assert_eq!(site.on(DARK, "request", "revision=7").await?.0, StatusCode::CONFLICT);
    let (status, to) = site.on(DARK, "request", "revision=0").await?;
    assert!(status == StatusCode::OK && to.starts_with("/c/WS-"), "{to}");
    assert_eq!(site.on(DARK, "request", "revision=0").await?.1, to);
    assert_eq!(site.one("SELECT count(*)::text FROM conversations WHERE mailbox_id IS NOT NULL").await?, "1");
    let html = site.get(&entry(DARK), &site.agent).await?.1;
    assert!(html.contains(&format!(r#"href="{to}""#)) && !html.contains(&button), "{html}");
    assert!(site.get(PAGE, &site.agent).await?.1.contains(&format!(r#"href="{to}""#)));
    let (status, html) = site.get(&to, &site.agent).await?;
    assert!(status == StatusCode::OK && html.contains("sombre"), "{html}");
    // Sans adresse, pas de bouton ; forcé, le geste est refusé.
    sqlx::query("DELETE FROM bot_list_answers WHERE is_email").execute(&site.pool).await?;
    assert!(!site.get(&entry(NIGHT), &site.agent).await?.1.contains("/request"));
    let (status, html) = site.on(NIGHT, "request", "revision=0").await?;
    assert!(status == StatusCode::CONFLICT && html.contains("n’a plus d’adresse"), "{html}");
    Ok(())
}
