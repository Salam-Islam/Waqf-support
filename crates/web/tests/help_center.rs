//! P4-T1f1 : éditeur du centre d'aide (`/kb`) : liste, nouvel article, écriture, aperçu. Données inventées, `example.*`.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::article::{ArticleBody, ArticleSlug, ArticleText, ArticleTitle, ArticleVersion, EditStep, PublishStep};
use domain::authz::{can_edit_help_center, can_publish_help_center};
use domain::bot::graph::{BlockId, BlockKind};
use domain::rights::{Extra, Extras};
use domain::{AgentId, ArticleId, CollectionId, Locale, Role, Timestamp, limits};
use sqlx::PgPool;
use store::articles::{self, NewArticle, Place};
use store::sessions;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR-invente";
const NOBODY: &str = "018f0000-0000-7000-8000-000000000001";

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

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
    Ok(web::router(settings, pool.clone(), Arc::new(FakeClock::new(now()?)))?)
}

/// Un agent connecté, avec ses droits en plus ; il lit et écrit par HTTP comme htmx.
struct Agent {
    app: Router,
    id: AgentId,
    cookies: String,
    token: String,
}

/// Code, `HX-Redirect` ou `HX-Retarget`, corps.
type Answer = (StatusCode, Option<String>, String);

impl Agent {
    async fn new(pool: &PgPool, email: &str, role: &str, extras: &[&str]) -> R<Self> {
        let app = app(pool)?;
        let id: String = sqlx::query_scalar(
            "WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ($1, 'Aïcha', $2::agent_role) RETURNING id),
                  g AS (INSERT INTO agent_grants (agent_id, grant_name, granted_at)
                        SELECT a.id, n::agent_grant, now() FROM a, unnest($3::text[]) AS n)
             SELECT id::text FROM a",
        )
        .bind(email)
        .bind(role)
        .bind(extras.iter().map(|e| (*e).to_owned()).collect::<Vec<_>>())
        .fetch_one(pool)
        .await?;
        let id = AgentId::parse(&id)?;
        let (token, hash) = new_session_token()?;
        let mut tx = pool.begin().await?;
        sessions::create(&mut tx, &hash, id, now()?).await?;
        tx.commit().await?;
        let session = format!("__Host-sid={}", token.as_str());
        let page = Request::get("/inbox").header(header::COOKIE, &session).body(Body::empty())?;
        let res = app.clone().oneshot(page).await?;
        let csrf = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
        let csrf = csrf.split(';').next().ok_or("cookie vide")?.to_owned();
        let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
        let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
        let token = after.split('"').next().ok_or("jeton mal formé")?.to_owned();
        Ok(Self { app, id, cookies: format!("{csrf}; {session}"), token })
    }

    /// Rédactrice : D13 seul.
    async fn writer(pool: &PgPool) -> R<Self> {
        Self::new(pool, "w@example.org", "agent", &["kb_edit"]).await
    }

    async fn send(&self, req: axum::http::request::Builder, body: Body) -> R<Answer> {
        let res = self.app.clone().oneshot(req.header(header::COOKIE, &self.cookies).body(body)?).await?;
        let status = res.status();
        let to = res.headers().get("HX-Redirect").or_else(|| res.headers().get("HX-Retarget"));
        let to = to.and_then(|v| v.to_str().ok()).map(str::to_owned);
        Ok((status, to, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
    }

    async fn get(&self, uri: &str) -> R<(StatusCode, String)> {
        let (status, _, html) = self.send(Request::get(uri), Body::empty()).await?;
        Ok((status, html))
    }

    async fn get_in(&self, uri: &str, lang: &str) -> R<String> {
        Ok(self.send(Request::get(uri).header(header::ACCEPT_LANGUAGE, lang), Body::empty()).await?.2)
    }

    /// Un geste depuis la page de l'article : la révision, le texte et les informations affichés partent avec lui.
    async fn step(&self, id: ArticleId, step: &str, shown: (i64, &str, &str), confirmed: bool) -> R<Answer> {
        let expected = shown.0.to_string();
        let info = panel(&self.get(&page_of(id)).await?.1);
        let mut sent = vec![("lang", "fr"), ("title", shown.1), ("body", shown.2), ("expected", expected.as_str())];
        sent.extend(info.iter().map(|(name, value)| match name.as_str() {
            "info_expected" => ("info_expected", expected.as_str()),
            name => (name, value.as_str()),
        }));
        sent.extend(confirmed.then_some(("confirmed", "1")));
        self.post(&format!("{}/step/{step}", page_of(id)), &sent).await
    }

    /// Une image envoyée comme par l'éditeur : corps brut, sans son nom.
    async fn image(&self, body: Body) -> R<Answer> {
        let req = Request::post("/kb/images")
            .header(header::ORIGIN, ORIGIN)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header("HX-CSRF", &self.token);
        self.send(req, body).await
    }

    async fn post(&self, uri: &str, pairs: &[(&str, &str)]) -> R<Answer> {
        let form = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(pairs).finish();
        let req = Request::post(uri)
            .header(header::ORIGIN, ORIGIN)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
            .header("HX-CSRF", &self.token);
        self.send(req, Body::from(form)).await
    }
}

async fn collection(pool: &PgPool, slug: &str, titles: &str) -> R<CollectionId> {
    let sql = "INSERT INTO kb_collections (slug, titles, position)
               VALUES ($1, $2::jsonb, (SELECT coalesce(max(position), 0) + 1 FROM kb_collections)) RETURNING id::text";
    let id: String = sqlx::query_scalar(sql).bind(slug).bind(titles).fetch_one(pool).await?;
    Ok(CollectionId::parse(&id)?)
}

/// Écrit en base au nom de `who` (tous les droits du centre d'aide), hors des écrans de ce lot.
struct Desk<'a> {
    pool: &'a PgPool,
    who: AgentId,
}

impl Desk<'_> {
    fn principal(&self) -> R<domain::authz::Principal> {
        let extras = Extras::from_list(&[Extra::EditHelpCenter, Extra::PublishHelpCenter]);
        Ok(testkit::active_principal_with(self.who, Role::Agent, extras)?)
    }

    async fn create(&self, place: Place, lang: &str, slug: &str, title: &str) -> R<ArticleId> {
        let text = ArticleText { title: ArticleTitle::parse(title)?, body: ArticleBody::parse("Texte.")? };
        let new = NewArticle { place, locale: Locale::parse(lang)?, slug: ArticleSlug::parse(slug)?, text };
        let mut conn = self.pool.acquire().await?;
        Ok(articles::create(&mut conn, &can_edit_help_center(&self.principal()?)?, &new, now()?).await?)
    }

    async fn submit(&self, id: ArticleId) -> R {
        let mut conn = self.pool.acquire().await?;
        let at = (id, articles::get(&mut conn, id).await?.revision);
        articles::edit_step(&mut conn, &can_edit_help_center(&self.principal()?)?, at, EditStep::Submit, now()?)
            .await?;
        Ok(())
    }

    async fn publish(&self, id: ArticleId) -> R<ArticleVersion> {
        self.submit(id).await?;
        let mut conn = self.pool.acquire().await?;
        let at = (id, articles::get(&mut conn, id).await?.revision);
        Ok(articles::publish(&mut conn, &can_publish_help_center(&self.principal()?)?, at, now()?).await?)
    }

    async fn revise(&self, id: ArticleId, title: &str) -> R {
        let mut conn = self.pool.acquire().await?;
        let at = (id, articles::get(&mut conn, id).await?.revision);
        let text = ArticleText { title: ArticleTitle::parse(title)?, body: ArticleBody::parse("Corrigé.")? };
        articles::revise(&mut conn, &can_edit_help_center(&self.principal()?)?, at, &text, None, now()?).await?;
        Ok(())
    }

    async fn step(&self, id: ArticleId, step: PublishStep) -> R {
        let mut conn = self.pool.acquire().await?;
        let at = (id, articles::get(&mut conn, id).await?.revision);
        articles::publish_step(&mut conn, &can_publish_help_center(&self.principal()?)?, at, step, now()?).await?;
        Ok(())
    }
}

/// Titre, texte, révision et source citée en base.
async fn stored(pool: &PgPool, id: ArticleId) -> R<(String, String, i64, Option<i32>)> {
    let sql = "SELECT title, body_md, revision, source_version FROM articles WHERE id = $1::uuid";
    Ok(sqlx::query_as(sql).bind(id.as_uuid().to_string()).fetch_one(pool).await?)
}

/// Les champs du panneau des informations, tels qu'un navigateur les enverrait ; aucun sur un article archivé.
fn panel(html: &str) -> Vec<(String, String)> {
    let inside = html.split(r#"id="kb-info""#).nth(1).and_then(|rest| rest.split("</details>").next()).unwrap_or("");
    let named = inside.split(r#" name=""#).skip(1).filter_map(|part| {
        let (name, rest) = part.split_once('"')?;
        let tag = rest.split('>').next()?;
        let of = |text: &str| text.split(r#"value=""#).nth(1).and_then(|v| v.split('"').next()).map(str::to_owned);
        let chosen = || {
            let select = rest.split("</select>").next()?;
            select.split("<option ").find(|option| option.split('>').next().is_some_and(|o| o.ends_with(" selected")))
        };
        let value = of(tag).or_else(|| chosen().and_then(of))?;
        Some((name.to_owned(), value))
    });
    named.collect()
}

fn page_of(id: ArticleId) -> String {
    format!("/kb/{}", id.as_uuid().hyphenated())
}

/// Le morceau de liste (`<li>` d'un article) qui porte ce texte.
fn line<'a>(html: &'a str, text: &str) -> R<&'a str> {
    let found = html.split(r#"<li class="article">"#).skip(1).find(|part| part.contains(text));
    Ok(found.ok_or_else(|| format!("{text} absent : {html}"))?)
}

/// D13 ouvre l'éditeur et son entrée dans la navigation ; sans lui, les pages n'existent pas.
#[tokio::test]
async fn ac_p4_t1f_editor_needs_its_right() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let writer = Agent::writer(&pool).await?;
    let (code, html) = writer.get("/kb").await?;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains(r#"href="/kb" aria-current="true""#), "{html}");
    assert!(html.contains("Aucun article pour l&#39;instant") && html.contains(r#"href="/kb/new""#), "{html}");
    assert!(writer.get("/inbox").await?.1.contains(r#"href="/kb""#));
    let admin = Agent::new(&pool, "a@example.org", "admin", &[]).await?;
    assert_eq!(admin.get("/kb").await?.0, StatusCode::OK);
    for (email, role) in [("b@example.org", "agent"), ("v@example.org", "viewer")] {
        let other = Agent::new(&pool, email, role, &[]).await?;
        assert!(!other.get("/inbox").await?.1.contains(r#"href="/kb""#), "{role}");
        for page in ["/kb".to_owned(), "/kb/new".to_owned(), format!("/kb/{NOBODY}")] {
            assert_eq!(other.get(&page).await?.0, StatusCode::NOT_FOUND, "{role} {page}");
        }
        for page in
            ["/kb/new", "/kb/collections", "/kb/preview", &format!("/kb/{NOBODY}"), &format!("/kb/{NOBODY}/info")]
        {
            assert_eq!(other.post(page, &[("body", "x"), ("lang", "fr")]).await?.0, StatusCode::NOT_FOUND, "{page}");
        }
    }
    for page in [format!("/kb/{NOBODY}"), "/kb/abc".to_owned()] {
        assert_eq!(writer.get(&page).await?.0, StatusCode::NOT_FOUND, "{page}");
        let sent = [("expected", "1"), ("title", "T"), ("body", "x")];
        assert_eq!(writer.post(&page, &sent).await?.0, StatusCode::NOT_FOUND, "{page}");
    }
    // Base illisible : 500, jamais une liste vide.
    sqlx::query("ALTER TABLE articles RENAME TO articles_hors_service").execute(&pool).await?;
    for page in ["/kb".to_owned(), format!("/kb/{NOBODY}")] {
        assert_eq!(writer.get(&page).await?.0, StatusCode::INTERNAL_SERVER_ERROR, "{page}");
    }
    Ok(())
}

/// Les langues d'un article sur une ligne, rangées par collection, chaque état en mots.
#[tokio::test]
async fn ac_p4_t1f_list_by_collection_with_states() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let writer = Agent::writer(&pool).await?;
    // Le geste public relit le droit en base.
    let publisher = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let desk = Desk { pool: &pool, who: publisher.id };
    let start = collection(&pool, "debuter", r#"{"fr": "Débuter", "ar": "البداية"}"#).await?;
    let screens = collection(&pool, "ecrans", r#"{"fr": "Écrans"}"#).await?;
    let on_screen = desk.create(Place::Original(screens), "fr", "ecran-noir", "Écran noir").await?;
    let clock = desk.create(Place::Original(start), "fr", "heure", "Changer l’heure").await?;
    let source = desk.publish(clock).await?;
    let arabic = desk.create(Place::Translation { of: clock, source }, "ar", "heure", "تغيير الساعة").await?;

    let (_, html) = writer.get("/kb").await?;
    assert!(html.find("Débuter") < html.find("Écrans"), "ordre des collections : {html}");
    let row = line(&html, "Changer l’heure")?;
    assert!(row.contains(&page_of(clock)) && row.contains(&page_of(arabic)), "une ligne par article : {row}");
    assert!(row.contains("Français") && row.contains("Arabe"), "{row}");
    assert!(row.contains(">En ligne<") && row.contains(">Brouillon<") && !row.contains("À mettre à jour"), "{row}");
    assert!(line(&html, "Écran noir")?.contains(">Brouillon<"));
    let in_arabic = writer.get_in("/kb", "ar").await?;
    assert!(in_arabic.contains("البداية") && !in_arabic.contains("Débuter"), "{in_arabic}");
    let row = line(&in_arabic, "تغيير الساعة")?;
    assert!(row.contains(r#"class="article-nom"><bdi>تغيير الساعة"#), "titre dans la langue de l'agent : {row}");
    assert!(html.contains(r#"class="article-nom"><bdi>Changer l’heure"#), "{html}");

    // Original corrigé, pas encore republié : la version en ligne reste, la traduction est encore juste.
    desk.revise(clock, "Changer l’heure (2)").await?;
    let html = writer.get("/kb").await?.1;
    let row = line(&html, "Changer l’heure (2)")?;
    assert!(row.contains(">En ligne avec modifications non publiées<") && !row.contains("À mettre à jour"), "{row}");
    desk.submit(clock).await?;
    let html = writer.get("/kb").await?.1;
    assert!(line(&html, "Changer l’heure (2)")?.contains(">En ligne, modifications en relecture<"), "{html}");
    // Republié : la traduction est en retard. Archivée, elle n'attend plus rien.
    let mut conn = pool.acquire().await?;
    let at = (clock, articles::get(&mut conn, clock).await?.revision);
    articles::publish(&mut conn, &can_publish_help_center(&desk.principal()?)?, at, now()?).await?;
    assert!(line(&writer.get("/kb").await?.1, "Changer l’heure (2)")?.contains("À mettre à jour"));
    desk.step(arabic, PublishStep::Archive).await?;
    let html = writer.get("/kb").await?.1;
    let row = line(&html, "Changer l’heure (2)")?;
    assert!(row.contains(">Archivé<") && !row.contains("À mettre à jour"), "{row}");
    desk.step(arabic, PublishStep::Restore).await?;
    desk.step(clock, PublishStep::Unpublish).await?;
    assert!(line(&writer.get("/kb").await?.1, "Changer l’heure (2)")?.contains("Original retiré"));

    // Une ligne abîmée est comptée, les autres restent.
    assert!(!html.contains("illisible"), "{html}");
    sqlx::query("UPDATE articles SET title = ' abîmé' WHERE id = $1::uuid")
        .bind(on_screen.as_uuid().to_string())
        .execute(&pool)
        .await?;
    let html = writer.get("/kb").await?.1;
    assert!(html.contains("1 article illisible") && html.contains("Changer l’heure (2)"), "{html}");
    assert!(!html.contains("Écrans"), "une collection sans article lisible n'a pas de titre : {html}");

    // Une collection illisible : ses articles sont comptés aussi, et s'ouvrent encore.
    sqlx::query("UPDATE kb_collections SET titles = '{\"fr\": \"\"}' WHERE slug = 'debuter'").execute(&pool).await?;
    let (code, html) = writer.get("/kb").await?;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains("3 articles illisibles") && !html.contains("Changer l’heure (2)"), "{html}");
    assert_eq!(writer.get(&page_of(clock)).await?.0, StatusCode::OK);
    Ok(())
}

/// Aucun article sans collection : c'est dit, et qui peut publier (D14) va en créer une, page par page.
#[tokio::test]
async fn ac_p4_t1f_first_collection() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let writer = Agent::writer(&pool).await?;
    let html = writer.get("/kb/new").await?.1;
    assert!(html.contains("Aucune collection") && html.contains("Demandez à une personne"), "{html}");
    assert!(!html.contains(r#"hx-post="/kb/new""#) && !html.contains("/kb/collections"), "{html}");
    assert!(!writer.get("/kb").await?.1.contains("/kb/collections"));
    let sent = [("title", "Débuter"), ("slug", "debuter")];
    assert_eq!(writer.get("/kb/collections").await?.0, StatusCode::FORBIDDEN);
    for page in ["", &format!("/{NOBODY}/titles"), &format!("/{NOBODY}/move/up")] {
        assert_eq!(writer.post(&format!("/kb/collections{page}"), &sent).await?.0, StatusCode::FORBIDDEN, "{page}");
    }

    let publisher = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    for page in ["/kb", "/kb/new"] {
        let html = publisher.get(page).await?.1;
        assert!(html.contains(r#"href="/kb/collections""#) && !html.contains("Demandez à une personne"), "{html}");
    }
    let (code, html) = publisher.get("/kb/collections").await?;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains("Aucune collection") && html.contains(r#"hx-post="/kb/collections""#), "{html}");
    assert!(!html.contains("aria-invalid"), "{html}");
    for (title, slug, message) in [
        ("", "debuter", "Titre en français :</strong> "),
        ("Débuter", "Dé buter", "Adresse de la collection :</strong> "),
    ] {
        let (code, _, html) = publisher.post("/kb/collections", &[("title", title), ("slug", slug)]).await?;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(html.contains(message) && html.matches(r#"aria-invalid="true""#).count() == 1, "{message} : {html}");
        assert!(
            html.contains(&format!(r#"value="{title}""#)) && html.contains(&format!(r#"value="{slug}""#)),
            "{html}"
        );
    }
    let (code, _, html) = publisher.post("/kb/collections", &sent).await?;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains("Collection créée.") && html.contains("<bdi>Débuter</bdi>"), "{html}");
    let (code, _, html) = publisher.post("/kb/collections", &sent).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("autofocus><strong>Adresse de la collection :</strong> un autre article"), "{html}");
    assert!(html.contains(r#"value="debuter""#), "la saisie reste : {html}");
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT slug, titles::text FROM kb_collections").fetch_all(&pool).await?;
    assert_eq!(rows, [("debuter".to_owned(), r#"{"fr": "Débuter"}"#.to_owned())]);
    let html = writer.get("/kb/new").await?.1;
    assert!(html.contains(r#"hx-post="/kb/new""#) && html.contains("Débuter</option>"), "{html}");
    assert!(!html.contains("Aucune collection"), "{html}");
    let long = publisher.post("/kb/collections", &[("title", &"x".repeat(5_000)), ("slug", "a")]).await?;
    assert_eq!(long.0, StatusCode::PAYLOAD_TOO_LARGE);
    // D14 sans D13 n'existe pas (`Access::new`) : posé en base, il n'ouvre rien et ne crée rien.
    sqlx::query("DELETE FROM agent_grants WHERE grant_name = 'kb_edit' AND agent_id = $1::uuid")
        .bind(publisher.id.to_string())
        .execute(&pool)
        .await?;
    let (code, to, _) = publisher.post("/kb/collections", &[("title", "Écrans"), ("slug", "ecrans")]).await?;
    assert_eq!((code, to), (StatusCode::UNAUTHORIZED, None));
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM kb_collections").fetch_one(&pool).await?;
    assert_eq!(count, 1);
    Ok(())
}

/// Titres et ordre des collections, en base.
async fn shelves(pool: &PgPool) -> R<Vec<(String, String, i64)>> {
    let sql = "SELECT slug, titles::text, revision FROM kb_collections ORDER BY position";
    Ok(sqlx::query_as(sql).fetch_all(pool).await?)
}

/// Renommer par langue depuis la révision lue, monter et descendre d'une place en gardant le focus sur le bouton.
#[tokio::test]
async fn ac_p4_t1f_collections_renamed_and_ordered() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let a = collection(&pool, "a", r#"{"fr": "Débuter", "ja": "はじめに"}"#).await?.as_uuid().to_string();
    let b = collection(&pool, "b", r#"{"fr": "Écrans"}"#).await?.as_uuid().to_string();
    let c = collection(&pool, "c", r#"{"ar": "الصوت"}"#).await?.as_uuid().to_string();
    let titles = |id: &str| format!("/kb/collections/{id}/titles");
    let long = "é".repeat(limits::ARTICLE_TITLE_MAX_CHARS + 1);
    for (sent, kept) in [
        (vec![("expected", "0"), ("title-fr", "Écrans"), ("title-ar", long.as_str())], long.as_str()),
        (vec![("expected", "0"), ("title-fr", " "), ("title-ar", "")], " "),
    ] {
        let (code, _, html) = who.post(&titles(&b), &sent).await?;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(html.contains("</strong> de 1 à 150") && html.contains(&format!(r#"value="{kept}""#)), "{html}");
        assert_eq!(html.matches(r#"<details class="repli" open>"#).count(), 1, "{html}");
        // La langue du titre refusé est dite, et son champ marqué.
        let wrong = html.contains("Titre (Arabe) :") && html.contains(r#"dir="rtl" aria-invalid="true""#);
        assert_eq!(wrong, kept == long, "{html}");
        assert_eq!(html.matches("aria-invalid").count(), usize::from(wrong), "{html}");
    }
    let sent = [("expected", "0"), ("title-fr", ""), ("title-ar", "البداية"), ("title-en", "Start"), ("title-xx", "?")];
    let (code, _, html) = who.post(&titles(&a), &sent).await?;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains("Titres enregistrés.") && html.contains(r#"dir="rtl" value="البداية""#), "{html}");
    // Une langue que l'écran ne propose pas garde son titre.
    let stored: serde_json::Value = serde_json::from_str(&shelves(&pool).await?[0].1)?;
    assert_eq!(stored, serde_json::json!({"ar": "البداية", "en": "Start", "ja": "はじめに"}));
    let (code, _, html) = who.post(&titles(&a), &[("expected", "0"), ("title-fr", "Autre")]).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    // La saisie reste, face aux titres en vigueur ; un second envoi part de la révision relue.
    assert!(html.contains("a changé ces titres") && html.contains(r#"value="Autre""#), "{html}");
    assert!(
        html.contains(r#"<bdi lang="en">Start</bdi>"#) && html.contains(r#"<bdi lang="ja">はじめに</bdi>"#),
        "{html}"
    );
    // Chaque titre saisi revient dans son champ, pas dans celui d'une autre langue.
    assert!(html.contains(r#"lang="fr" dir="ltr" value="Autre""#), "{html}");
    assert_eq!(html.matches(r#"value="Autre""#).count(), 1, "{html}");
    assert!(html.contains(r#"name="expected" value="1""#), "{html}");
    let mut other = pool.begin().await?;
    sqlx::query("SELECT 1 FROM kb_collections FOR UPDATE").execute(&mut *other).await?;
    let (code, _, html) = who.post(&titles(&a), &[("expected", "1"), ("title-fr", "Autre")]).await?;
    drop(other);
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("en train d&#39;enregistrer") && html.contains(r#"value="Autre""#), "{html}");
    assert!(!html.contains("Titres en vigueur"), "{html}");
    assert_eq!(who.post(&titles("x"), &sent).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(who.post(&titles(&a), &[("title-fr", "Autre")]).await?.0, StatusCode::BAD_REQUEST);
    let unknown = "01900000-0000-7000-8000-000000000000";
    assert_eq!(who.post(&titles(unknown), &sent).await?.0, StatusCode::CONFLICT);

    let html = who.get("/kb/collections").await?.1;
    for (id, up, down) in [(&a, true, false), (&b, false, false), (&c, false, true)] {
        let edge = |way: &str| html.contains(&format!(r#"id="{way}-{id}" aria-describedby="name-{id}" disabled"#));
        assert_eq!((edge("up"), edge("down")), (up, down), "{html}");
    }
    let all = |ids: [&String; 3]| ids.map(String::as_str).join(" ");
    assert!(html.contains(&format!(r#"id="kb-order" name="order" value="{}""#, all([&a, &b, &c]))), "{html}");
    for (seen, id, way, order, focused) in [
        ([&a, &b, &c], &c, "up", "acb", "up"),
        ([&a, &c, &b], &c, "up", "cab", "down"),
        ([&c, &a, &b], &c, "up", "cab", "down"),
        ([&c, &a, &b], &a, "down", "cba", "up"),
    ] {
        let (code, _, html) = who.post(&format!("/kb/collections/{id}/move/{way}"), &[("order", &all(seen))]).await?;
        assert_eq!(code, StatusCode::OK);
        let now: String = shelves(&pool).await?.into_iter().map(|(slug, ..)| slug).collect();
        assert_eq!(now, order);
        let button = html.split(&format!(r#"id="{focused}-{id}""#)).nth(1).and_then(|rest| rest.split('>').next());
        assert!(button.is_some_and(|b| b.contains("autofocus") && !b.contains("disabled")), "{html}");
        assert_eq!(html.matches("autofocus").count(), 1, "{html}");
    }
    // Un collègue a rangé depuis : rien ne bouge, l'ordre en vigueur est montré.
    let (code, _, html) = who.post(&format!("/kb/collections/{b}/move/up"), &[("order", &all([&a, &b, &c]))]).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("a changé les collections") && html.contains(&all([&c, &b, &a])), "{html}");
    let kept: String = shelves(&pool).await?.into_iter().map(|(slug, ..)| slug).collect();
    assert_eq!(kept, "cba");
    let order = all([&c, &b, &a]);
    for (page, order, code) in [
        (format!("{a}/move/left"), order.as_str(), 404),
        ("x/move/up".to_owned(), order.as_str(), 404),
        (format!("{unknown}/move/up"), order.as_str(), 409),
        (format!("{a}/move/up"), "x", 400),
        (format!("{a}/move/up"), "", 409),
    ] {
        let (status, ..) = who.post(&format!("/kb/collections/{page}"), &[("order", order)]).await?;
        assert_eq!(status.as_u16(), code, "{page} {order}");
    }
    Ok(())
}

/// Métadonnées en base : autorité, produits, plateformes, versions, jours de validité.
async fn info(pool: &PgPool, id: ArticleId) -> R<(String, Vec<String>, Vec<String>, Option<String>, String, String)> {
    let sql = "SELECT authority::text, products, platforms, app_version_range,
                      coalesce(to_char(valid_from AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), ''),
                      coalesce(to_char(valid_until AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), '')
               FROM articles WHERE id = $1::uuid";
    Ok(sqlx::query_as(sql).bind(id.as_uuid().to_string()).fetch_one(pool).await?)
}

/// Le panneau enregistre les métadonnées depuis la révision lue, sans toucher au texte ; l'article est à relire.
#[tokio::test]
async fn ac_p4_t1f_article_info_saved() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let desk = Desk { pool: &pool, who: who.id };
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let id = desk.create(Place::Original(shelf), "fr", "heure", "Titre").await?;
    desk.publish(id).await?;
    let page = format!("{}/info", page_of(id));
    let at = stored(&pool, id).await?.2.to_string();
    let good = [
        ("info_expected", at.as_str()),
        ("expected", at.as_str()),
        ("authority", "official"),
        ("products", "tv, ecran-mural،tv"),
        ("platforms", ""),
        ("app_from", " 6.2"),
        ("app_before", "7"),
        ("valid_from", "2026-12-01"),
        ("valid_to", "2026-12-31"),
    ];
    let with = |name: &str, value: &'static str| good.map(|(n, v)| if n == name { (n, value) } else { (n, v) });
    for (sent, message) in [
        (with("authority", "x"), "Qui garantit cet article :</strong> choisissez"),
        (with("products", "Télé"), "Produits :</strong> 10 codes"),
        (with("platforms", "a b c d e f g h i j k"), "Plateformes :</strong> 10 codes"),
        (with("app_from", "8"), "Versions de l&#39;application :</strong> écrivez"),
        (
            with("valid_to", "2026-11-30"),
            "Période de validité :</strong> le dernier jour ne peut pas être avant le premier, ou date hors limites",
        ),
    ] {
        let (code, _, html) = who.post(&page, &sent).await?;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY, "{message}");
        assert!(html.contains(message) && html.contains(r#"data-invalid="kb-field-"#), "{message} absent : {html}");
        assert!(!html.contains("hx-swap-oob"), "{html}");
    }
    let (code, _, html) = who.post(&page, &with("info_expected", "0")).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("Rouvrir"), "{html}");
    assert_eq!(who.post(&page, &good[1..]).await?.0, StatusCode::BAD_REQUEST);
    assert_eq!(who.post(&page, &with("expected", "")).await?.0, StatusCode::BAD_REQUEST);
    assert_eq!(who.post(&format!("/kb/{NOBODY}/info"), &good).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(info(&pool, id).await?.0, "team", "rien n'est écrit");

    let (code, _, html) = who.post(&page, &good).await?;
    assert_eq!(code, StatusCode::OK);
    let next = stored(&pool, id).await?.2;
    assert!(html.contains("Enregistré.") && html.contains(&format!(r#"name="expected" value="{next}""#)), "{html}");
    assert!(
        html.contains("/step/submit\"") && !html.contains("<textarea"),
        "le texte reste, les gestes suivent : {html}"
    );
    let codes = vec!["ecran-mural".to_owned(), "tv".to_owned()];
    let expected = ("official", codes, Vec::new(), Some(">=6.2,<7"), "2026-12-01 00:00", "2027-01-01 00:00");
    let (authority, products, platforms, range, from, until) = info(&pool, id).await?;
    let got = (authority.as_str(), products, platforms, range.as_deref(), from.as_str(), until.as_str());
    assert_eq!(got, expected);
    // La page rend ce qui est enregistré, chaque borne seule comprise.
    let html = who.get(&page_of(id)).await?.1;
    for part in [
        r#"value="official" selected"#,
        r#"value="ecran-mural, tv""#,
        r#"name="valid_from" data-field="kb-field-validity" aria-describedby="valid-help" value="2026-12-01""#,
        r#"name="valid_to" data-field="kb-field-validity" aria-describedby="valid-help" value="2026-12-31""#,
    ] {
        assert!(html.contains(part), "{part} absent : {html}");
    }
    for (from, before, range) in
        [("6.2", "7", Some(">=6.2,<7")), ("6", "", Some(">=6")), ("", "7.1", Some("<7.1")), ("", "", None)]
    {
        let at = stored(&pool, id).await?.2.to_string();
        let sent = [
            ("info_expected", at.as_str()),
            ("expected", at.as_str()),
            ("authority", "team"),
            ("app_from", from),
            ("app_before", before),
        ];
        assert_eq!(who.post(&page, &sent).await?.0, StatusCode::OK);
        assert_eq!(info(&pool, id).await?.3.as_deref(), range);
        let html = who.get(&page_of(id)).await?.1;
        for (name, value) in [("app_from", from), ("app_before", before)] {
            let shown = html.split(&format!(r#"name="{name}""#)).nth(1).and_then(|rest| rest.split('>').next());
            assert!(shown.is_some_and(|s| s.ends_with(&format!(r#"value="{value}""#))), "{name} {value} : {html}");
        }
        assert!(html.contains(r#"value="team" selected"#), "{html}");
    }
    Ok(())
}

/// L'adresse et la collection changent tant que l'article n'a jamais été publié, même dépublié depuis.
#[tokio::test]
async fn ac_p4_t1f_address_moves_before_first_publication() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let desk = Desk { pool: &pool, who: who.id };
    let start = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let screens = collection(&pool, "ecrans", r#"{"fr": "Écrans"}"#).await?.as_uuid().to_string();
    let id = desk.create(Place::Original(start), "fr", "heure", "Titre").await?;
    desk.create(Place::Original(start), "fr", "prise", "Autre").await?;
    let page = format!("{}/place", page_of(id));
    let html = who.get(&page_of(id)).await?.1;
    assert!(
        html.contains(&format!(r#"hx-post="{page}""#)) && html.contains(&format!(r#"value="{screens}""#)),
        "{html}"
    );
    assert!(html.contains(&format!(r#"value="{}" lang="fr" dir="auto" selected"#, start.as_uuid())), "{html}");
    let unknown = "01900000-0000-7000-8000-000000000000";
    for (at, collection, slug, code, message) in [
        ("0", "", "a", 422, "Collection :</strong> choisissez"),
        ("0", unknown, "a", 422, "Collection :</strong> choisissez"),
        ("0", screens.as_str(), "É", 422, "Adresse de la page :</strong> minuscules"),
        ("0", screens.as_str(), "prise", 409, "Adresse de la page :</strong> un autre article"),
        ("7", screens.as_str(), "a", 409, "Rouvrir"),
    ] {
        let sent = [("info_expected", at), ("expected", at), ("collection", collection), ("slug", slug)];
        let (status, _, html) = who.post(&page, &sent).await?;
        assert_eq!(status.as_u16(), code, "{message}");
        assert!(html.contains(message), "{message} absent : {html}");
    }
    let sent = |at: &'static str| {
        [("info_expected", at), ("expected", at), ("collection", screens.as_str()), ("slug", "a-l-heure")]
    };
    let (code, _, html) = who.post(&page, &sent("0")).await?;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains("Écrans") && html.contains("a-l-heure") && html.contains(r#"value="1""#), "{html}");
    assert_eq!(who.post(&page, &sent("0")[1..]).await?.0, StatusCode::BAD_REQUEST);
    assert_eq!(who.post(&format!("/kb/{NOBODY}/place"), &sent("0")).await?.0, StatusCode::NOT_FOUND);

    let source = desk.publish(id).await?;
    desk.step(id, PublishStep::Unpublish).await?;
    assert!(!who.get(&page_of(id)).await?.1.contains("/place\""), "déjà publié une fois");
    let at = stored(&pool, id).await?.2.to_string();
    let (code, _, html) = who
        .post(&page, &[("info_expected", &at), ("expected", &at), ("collection", screens.as_str()), ("slug", "autre")])
        .await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("a déjà été publié"), "{html}");
    // Une traduction garde la collection de son original.
    let arabic = desk.create(Place::Translation { of: id, source }, "ar", "heure", "الساعة").await?;
    let html = who.get(&page_of(arabic)).await?.1;
    let kept = format!(r#"<input type="hidden" name="collection" data-field="kb-field-collection" value="{screens}">"#);
    assert!(html.contains(&kept) && !html.contains(r#"<select name="collection""#), "{html}");
    let page = format!("{}/place", page_of(arabic));
    assert_eq!(who.post(&page, &sent("0")).await?.0, StatusCode::OK);
    Ok(())
}

/// Créer mène à l'article ; un refus dit quel champ et pourquoi, et rend toute la saisie.
#[tokio::test]
async fn ac_p4_t1f_create_article() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let writer = Agent::writer(&pool).await?;
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?.as_uuid().to_string();
    let html = writer.get("/kb/new").await?.1;
    assert!(html.contains(r#"<option lang="ar" dir="rtl" value="ar">العربية</option>"#), "{html}");
    assert!(html.contains(r#"<option lang="fr" dir="ltr" value="fr">Français</option>"#), "{html}");
    let good =
        [("collection", shelf.as_str()), ("lang", "ar"), ("slug", "heure"), ("title", "الساعة"), ("body", "# نص\n\nx")];
    let with = |name: &str, value: &'static str| good.map(|(n, v)| if n == name { (n, value) } else { (n, v) });
    let marks: &str = Box::leak("é".repeat(151).into_boxed_str());
    for (sent, message) in [
        (with("collection", ""), "Collection :</strong> choisissez"),
        (with("lang", ""), "Langue :</strong> choisissez"),
        (with("lang", "ja"), "Langue :</strong> choisissez"),
        (with("slug", "À l'heure"), "Adresse de la page :</strong> minuscules"),
        (with("title", marks), "Titre :</strong> de 1 à 150"),
        (with("body", " \n"), "Texte :</strong> écrivez"),
        (with("body", "a\u{202E}b"), "Texte :</strong> caractère invisible"),
    ] {
        let (code, _, html) = writer.post("/kb/new", &sent).await?;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY, "{message}");
        assert!(html.contains(message), "{message} absent : {html}");
        for (name, value) in sent.iter().filter(|(name, _)| ["slug", "title"].contains(name)) {
            assert!(html.contains(&format!(r#"value="{}""#, value.replace('\'', "&#39;"))), "{name} perdu : {html}");
        }
        assert!(html.contains(&format!(">\n{}</textarea>", sent[4].1)), "texte perdu : {html}");
        assert_eq!(html.contains(r#"value="ar" selected"#), sent[1].1 == "ar", "{html}");
        assert_eq!(
            html.contains(r#"<textarea name="body" data-field="kb-field-body" required rows="18" lang="ar" dir="rtl""#),
            sent[1].1 == "ar",
            "{html}"
        );
    }
    let unknown = writer.post("/kb/new", &with("collection", NOBODY)).await?;
    assert_eq!(unknown.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(unknown.2.contains("Collection :</strong> choisissez"), "{}", unknown.2);
    let (code, to, _) = writer.post("/kb/new", &good).await?;
    let id: String = sqlx::query_scalar("SELECT id::text FROM articles").fetch_one(&pool).await?;
    assert_eq!((code, to), (StatusCode::OK, Some(format!("/kb/{id}"))));
    assert_eq!(stored(&pool, ArticleId::parse(&id)?).await?, ("الساعة".to_owned(), "# نص\n\nx".to_owned(), 0, None));
    let (code, _, html) = writer.post("/kb/new", &good).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("Adresse de la page :</strong> un autre article"), "{html}");
    Ok(())
}

/// Le plus long texte admis passe, encodé comme le fait un navigateur (`\r\n`), et un octet de trop est refusé avec la
/// saisie ; au-delà du formulaire, 413.
#[tokio::test]
async fn ac_p4_t1f_longest_text_fits() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let writer = Agent::writer(&pool).await?;
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?.as_uuid().to_string();
    let lines = "\r\n".repeat(limits::ARTICLE_BODY_MAX_BYTES - 1);
    let title = "ش".repeat(limits::ARTICLE_TITLE_MAX_CHARS);
    let fields = |body| {
        [
            ("collection", shelf.clone()),
            ("lang", "ar".into()),
            ("slug", "a".into()),
            ("title", title.clone()),
            ("body", body),
        ]
    };
    let send = async |body: String| {
        let fields = fields(body);
        writer.post("/kb/new", &fields.each_ref().map(|(n, v)| (*n, v.as_str()))).await
    };
    let (code, _, html) = send(format!("{lines}xy")).await?;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("trop long (64 Kio au plus"), "{}", html.len());
    assert_eq!(send("%".repeat(limits::ARTICLE_FORM_MAX_BYTES / 3)).await?.0, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(send(format!("{lines}x")).await?.0, StatusCode::OK);
    Ok(())
}

/// Enregistrer depuis la révision lue ; une révision dépassée n'écrase rien et rend la saisie.
#[tokio::test]
async fn ac_p4_t1f_save_and_conflict() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let writer = Agent::writer(&pool).await?;
    let desk = Desk { pool: &pool, who: writer.id };
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let id = desk.create(Place::Original(shelf), "fr", "heure", "L’heure").await?;
    let page = page_of(id);
    let html = writer.get(&page).await?.1;
    for part in [
        "<bdi>L’heure</bdi>",
        "Français",
        "Débuter",
        ">Brouillon<",
        r#"name="expected" value="0""#,
        ">\nTexte.</textarea>",
        r#"lang="fr" dir="ltr""#,
    ] {
        assert!(html.contains(part), "{part} absent : {html}");
    }
    assert!(html.contains(r#"id="kb-leaves" hidden>"#), "déjà un brouillon : {html}");
    let sent = |expected, body| [("expected", expected), ("title", "Le temps"), ("body", body)];
    let (code, to, html) = writer.post(&page, &sent("0", "Deux.")).await?;
    assert_eq!((code, to), (StatusCode::OK, None));
    assert!(html.contains("Enregistré.") && html.contains(r#"name="expected" value="1""#), "{html}");
    // Le champ n'est jamais renvoyé : curseur, annulation et aperçu restent.
    assert!(html.contains(r#"id="kb-head" hx-swap-oob="true""#) && html.contains("<bdi>Le temps</bdi>"), "{html}");
    assert!(html.contains(r#"<div id="kb-other" hx-swap-oob="true"></div>"#) && !html.contains("<html"), "{html}");
    assert!(!html.contains("<textarea") && !html.contains(r#"id="kb-preview"#), "{html}");
    assert_eq!(stored(&pool, id).await?, ("Le temps".to_owned(), "Deux.".to_owned(), 1, None));

    let (code, _, html) = writer.post(&page, &sent("0", "Trois.")).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("quelqu&#39;un a enregistré") && !html.contains("<textarea"), "{html}");
    assert!(html.contains("Deux.</div>"), "le texte en vigueur est à côté : {html}");
    assert!(html.contains(r#"name="expected" value="1""#), "un second envoi, en connaissance de cause : {html}");
    assert_eq!(stored(&pool, id).await?.1, "Deux.", "rien n'est écrasé");

    // Un texte refusé garde la révision lue : corrigé, il n'écrase pas ce qu'un collègue a enregistré entre-temps.
    let (code, _, html) = writer.post(&page, &sent("0", "")).await?;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("Texte :</strong> écrivez") && html.contains(r#"name="expected" value="0""#), "{html}");
    assert!(html.contains(r#"data-invalid="kb-field-body""#), "{html}");
    assert!(!html.contains(r#"id="kb-other""#), "le texte d'un conflit déjà montré reste à l'écran : {html}");
    let (code, _, html) = writer.post(&page, &[("expected", "1"), ("title", ""), ("body", "Trois.")]).await?;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("Titre :</strong> de 1 à 150"), "{html}");
    for expected in ["", "-1", "x"] {
        assert_eq!(writer.post(&page, &sent(expected, "x")).await?.0, StatusCode::BAD_REQUEST, "{expected}");
    }

    // Occupé : verrou tenu ailleurs ; la révision lue reste.
    let mut other = pool.begin().await?;
    sqlx::query("SELECT 1 FROM articles FOR UPDATE").execute(&mut *other).await?;
    let (code, _, html) = writer.post(&page, &sent("1", "Trois.")).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("en train d&#39;enregistrer") && html.contains(r#"name="expected" value="1""#), "{html}");
    assert!(!html.contains("Deux.</div>"), "{html}");
    drop(other);
    Ok(())
}

/// Corriger un article en ligne : c'est dit avant, et la version en ligne reste. Archivé : lecture seule, saisie rendue.
#[tokio::test]
async fn ac_p4_t1f_live_and_archived_articles() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let desk = Desk { pool: &pool, who: who.id };
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let id = desk.create(Place::Original(shelf), "fr", "heure", "L’heure").await?;
    desk.publish(id).await?;
    let page = page_of(id);
    let html = who.get(&page).await?.1;
    assert!(
        html.contains(">En ligne<")
            && html.contains(r#"id="kb-leaves">Enregistrer fait repasser l&#39;article en brouillon"#),
        "{html}"
    );
    let revision = stored(&pool, id).await?.2;
    let sent = |expected: i64| [("expected", expected.to_string()), ("title", "T".into()), ("body", "Neuf.".into())];
    let send = async |expected: i64| {
        let sent = sent(expected);
        who.post(&page, &sent.each_ref().map(|(n, v)| (*n, v.as_str()))).await
    };
    let html = send(revision).await?.2;
    assert!(html.contains(">En ligne avec modifications non publiées<"), "{html}");
    desk.step(id, PublishStep::Archive).await?;
    let html = who.get(&page).await?.1;
    assert!(
        html.contains("article est archivé") && html.contains("/step/restore") && html.contains("Neuf.</div>"),
        "{html}"
    );
    assert!(!html.contains("<textarea") && !html.contains(&format!(r#"hx-post="{page}""#)), "{html}");
    let revision = stored(&pool, id).await?.2;
    for expected in [revision, revision - 1] {
        let (code, _, html) =
            who.post(&page, &[("expected", &expected.to_string()), ("title", "T"), ("body", "Perdu ?")]).await?;
        assert_eq!(code, StatusCode::CONFLICT);
        assert!(html.contains("form-error") && html.contains(">Archivé<"), "{html}");
        assert!(!html.contains("<textarea"), "la saisie reste dans le champ, à recopier : {html}");
    }
    assert_eq!(stored(&pool, id).await?.1, "Neuf.");
    Ok(())
}

/// Une traduction se modifie dans son sens d'écriture et garde la version de l'original qu'elle citait.
#[tokio::test]
async fn ac_p4_t1f_translation_keeps_its_source() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let desk = Desk { pool: &pool, who: who.id };
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let original = desk.create(Place::Original(shelf), "fr", "heure", "L’heure").await?;
    let source = desk.publish(original).await?;
    let id = desk.create(Place::Translation { of: original, source }, "ar", "heure", "الساعة").await?;
    desk.revise(original, "L’heure exacte").await?;
    desk.publish(original).await?;
    let html = who.get(&page_of(id)).await?.1;
    assert!(html.contains(r#"lang="ar" dir="rtl""#) && html.contains("À mettre à jour"), "{html}");
    let sent = [("expected", "0"), ("title", "الساعة"), ("body", "نص")];
    assert_eq!(who.post(&page_of(id), &sent).await?.0, StatusCode::OK);
    assert_eq!(stored(&pool, id).await?, ("الساعة".to_owned(), "نص".to_owned(), 1, Some(1)));
    Ok(())
}

/// Un original en français, publié une fois, dont le texte contient du HTML.
async fn published_original(desk: &Desk<'_>, shelf: CollectionId) -> R<(ArticleId, ArticleVersion)> {
    let id = desk.create(Place::Original(shelf), "fr", "heure", "L’heure <b>").await?;
    Ok((id, desk.publish(id).await?))
}

/// La page d'un article mène à ses autres langues, avec leur état, et propose celles qui manquent.
#[tokio::test]
async fn ac_p4_t1f_languages_listed_and_offered() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let desk = Desk { pool: &pool, who: who.id };
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let id = desk.create(Place::Original(shelf), "fr", "heure", "L’heure").await?;
    let offer = format!(r#"<form method="get" action="{}/translate""#, page_of(id));
    let html = who.get(&page_of(id)).await?.1;
    assert!(html.contains("Publiez d&#39;abord cet article") && !html.contains(&offer), "{html}");
    assert_eq!(who.get(&format!("{}/translate?lang=ar", page_of(id))).await?.0, StatusCode::NOT_FOUND);

    let source = desk.publish(id).await?;
    let html = who.get(&page_of(id)).await?.1;
    assert!(html.contains(&offer) && !html.contains("Publiez d&#39;abord cet article"), "{html}");
    assert!(html.contains(r#"<option value="ar">"#) && !html.contains(r#"<option value="fr">"#), "{html}");

    let arabic = desk.create(Place::Translation { of: id, source }, "ar", "heure", "الساعة").await?;
    desk.revise(id, "L’heure exacte").await?;
    desk.publish(id).await?;
    let html = who.get(&page_of(id)).await?.1;
    let others = html.split(r#"id="kb-languages""#).nth(1).ok_or("pas de langues")?;
    let others = others.split("</section>").next().ok_or("section ouverte")?;
    assert!(others.contains(&format!(r#"<a href="{}">Arabe</a>"#, page_of(arabic))), "{others}");
    assert!(others.contains("Brouillon") && others.contains("À mettre à jour"), "{others}");
    assert!(!others.contains(r#"<option value="ar">"#), "{others}");
    // Depuis la traduction : l'original d'abord, et la suite se traduit toujours de lui.
    let html = who.get(&page_of(arabic)).await?.1;
    assert!(html.contains(&format!(r#"<a href="{}">Français</a>"#, page_of(id))) && html.contains(&offer), "{html}");
    assert_eq!(who.get(&format!("{}/translate?lang=en", page_of(arabic))).await?.0, StatusCode::NOT_FOUND);

    // Une langue illisible ne ferme pas la page : elle le dit.
    let title = |t: &'static str| sqlx::query("UPDATE articles SET title = $1 WHERE id = $2::uuid").bind(t);
    title(" bord ").bind(arabic.as_uuid().to_string()).execute(&pool).await?;
    let (code, html) = who.get(&page_of(id)).await?;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains("Une langue de cet article") && !html.contains(&offer), "{html}");
    title("الساعة").bind(arabic.as_uuid().to_string()).execute(&pool).await?;

    // Seul le texte publié de l'original ne se lit pas : la page de la traduction le dit et garde sa saisie.
    sqlx::query("UPDATE article_versions SET title = ' bord ' WHERE number = 2").execute(&pool).await?;
    let html = who.get(&page_of(arabic)).await?.1;
    assert!(
        html.contains("Une langue de cet article") && html.contains("<textarea") && html.contains(&offer),
        "{html}"
    );
    assert!(!who.get(&page_of(id)).await?.1.contains("Une langue de cet article"));
    sqlx::query("UPDATE article_versions SET title = 'Rétabli' WHERE number = 2").execute(&pool).await?;

    // Original archivé : plus rien à traduire.
    desk.step(id, PublishStep::Archive).await?;
    let html = who.get(&page_of(id)).await?.1;
    assert!(html.contains(&page_of(arabic)) && !html.contains(&offer), "{html}");
    let never = desk.create(Place::Original(shelf), "fr", "son", "Le son").await?;
    desk.step(never, PublishStep::Archive).await?;
    assert!(!who.get(&page_of(never)).await?.1.contains("kb-languages"));
    for id in [id, never] {
        assert_eq!(who.get(&format!("{}/translate?lang=en", page_of(id))).await?.0, StatusCode::NOT_FOUND);
    }
    Ok(())
}

/// Une traduction naît face à l'original publié, chaque côté dans sa langue ; un refus garde la saisie.
#[tokio::test]
async fn ac_p4_t1f_translation_written_beside_the_original() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let desk = Desk { pool: &pool, who: who.id };
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let (original, _) = published_original(&desk, shelf).await?;
    let page = format!("{}/translate", page_of(original));
    let (code, html) = who.get(&format!("{page}?lang=ar")).await?;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains("Nouvelle traduction : Arabe"), "{html}");
    assert!(html.contains(r#"<div class="response-text" lang="fr" dir="ltr">Texte.</div>"#), "{html}");
    assert!(html.contains("L’heure &#60;b&#62;") && !html.contains("L’heure <b>"), "jamais du HTML : {html}");
    assert!(html.contains(r#"rows="18" lang="ar" dir="rtl""#), "{html}");
    assert!(html.contains(r#"name="source" value="1""#), "{html}");
    let slug = html.split(r#"<input name="slug""#).nth(1).and_then(|rest| rest.split('>').next()).unwrap_or("");
    assert!(slug.ends_with(r#"value="heure""#), "adresse de l'original proposée : {slug}");
    for wrong in ["", "?lang=", "?lang=fr-FR", "?lang=xx"] {
        assert_eq!(who.get(&format!("{page}{wrong}")).await?.0, StatusCode::NOT_FOUND, "{wrong}");
    }
    let send = |lang, source, slug, title| {
        [("lang", lang), ("source", source), ("slug", slug), ("title", title), ("body", "نص <i>")]
    };
    for (sent, status, said) in [
        (send("ar", "1", "Non !", "الساعة"), 422, "minuscules sans accent"),
        (send("ar", "1", "heure", ""), 422, "de 1 à 150"),
        (send("fr", "1", "heure-2", "الساعة"), 409, "existe déjà dans cette langue"),
        (send("ar", "2", "heure", "الساعة"), 409, "original a changé"),
    ] {
        let (code, to, html) = who.post(&page, &sent).await?;
        assert_eq!((code.as_u16(), to), (status, None), "{said}");
        assert!(html.contains(said) && html.contains("نص &#60;i&#62;</textarea>"), "{said} : {html}");
        // Déjà traduit : le refus mène à cette traduction, et à elle seule.
        let there = format!(r#"<a href="{}">Ouvrir la traduction"#, page_of(original));
        assert_eq!(html.contains(&there), said.starts_with("existe"), "{said} : {html}");
        assert!(!html.contains("a changé depuis cette traduction"), "{said} : {html}");
    }
    assert_eq!(who.post(&page, &send("xx", "1", "heure", "الساعة")).await?.0, StatusCode::NOT_FOUND);
    for source in ["", "0", "x"] {
        let code = who.post(&page, &send("ar", source, "heure", "الساعة")).await?.0;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{source}");
    }
    // L'original est publié de nouveau pendant l'écriture : dit, le nouveau texte est montré, le second envoi le suit.
    desk.revise(original, "L’heure exacte").await?;
    desk.publish(original).await?;
    // Un autre refus d'abord : la page garde la version lue, l'envoi suivant ne passe pas pour une traduction de la 2.
    let (code, _, html) = who.post(&page, &send("ar", "1", "Non !", "الساعة")).await?;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains(r#"name="source" value="1""#) && html.contains("qui suit la version 1"), "{html}");
    let (code, _, html) = who.post(&page, &send("ar", "1", "heure", "الساعة")).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("Corrigé.") && html.contains(r#"name="source" value="2""#), "{html}");
    // La version lue en écrivant reste connue, même après un autre refus : elle seule donne les différences.
    let diff = format!(r#"href="{}/history/2?with=1""#, page_of(original));
    assert!(html.contains(&diff) && html.contains(r#"name="since" value="1""#), "{html}");
    let mut again = send("ar", "2", "Non !", "الساعة").to_vec();
    again.push(("since", "1"));
    let (code, _, html) = who.post(&page, &again).await?;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains(&diff) && html.contains(r#"name="since" value="1""#), "{html}");
    let (code, to, _) = who.post(&page, &send("ar", "2", "heure", "الساعة")).await?;
    assert_eq!(code, StatusCode::OK);
    let id = ArticleId::parse(to.ok_or("pas d'adresse")?.trim_start_matches("/kb/"))?;
    assert_eq!(stored(&pool, id).await?, ("الساعة".to_owned(), "نص <i>".to_owned(), 0, Some(2)));
    // La langue existe : son adresse d'écriture mène à elle.
    let res = who.send(Request::get(format!("{page}?lang=ar")), Body::empty()).await?;
    assert_eq!(res.0, StatusCode::SEE_OTHER);
    // La page de la traduction garde l'original à côté de la saisie ; celle de l'original n'en a pas.
    let html = who.get(&page_of(id)).await?.1;
    assert!(html.contains(r#"<div class="response-text" lang="fr" dir="ltr">Corrigé.</div>"#), "{html}");
    assert!(html.contains(r#"rows="18" lang="ar" dir="rtl""#), "{html}");
    assert!(!who.get(&page_of(original)).await?.1.contains(r#"class="response-text""#));
    // Archivé entre-temps ; puis sans droit ; puis des adresses qui n'existent pas.
    desk.step(original, PublishStep::Archive).await?;
    let (code, _, html) = who.post(&page, &send("en", "2", "time", "Time")).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("archivé entre-temps"), "{html}");
    let viewer = Agent::new(&pool, "v@example.org", "viewer", &[]).await?;
    assert_eq!(viewer.get(&format!("{page}?lang=en")).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(viewer.post(&page, &send("en", "2", "time", "Time")).await?.0, StatusCode::NOT_FOUND);
    for place in
        [format!("/kb/{NOBODY}/translate"), "/kb/abc/translate".to_owned(), format!("{}/translate", page_of(id))]
    {
        assert_eq!(who.get(&format!("{place}?lang=en")).await?.0, StatusCode::NOT_FOUND, "{place}");
        assert_eq!(who.post(&place, &send("en", "2", "time", "Time")).await?.0, StatusCode::NOT_FOUND, "{place}");
    }
    Ok(())
}

/// « Traduction à jour » : dit par une personne, sur la version de l'original qu'elle a vue, jamais par un enregistrement.
#[tokio::test]
async fn ac_p4_t1f_translation_declared_up_to_date() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let desk = Desk { pool: &pool, who: who.id };
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let (original, source) = published_original(&desk, shelf).await?;
    let id = desk.create(Place::Translation { of: original, source }, "ar", "heure", "الساعة").await?;
    desk.publish(id).await?;
    let button = format!("{}/step/up-to-date", page_of(id));
    assert!(!who.get(&page_of(id)).await?.1.contains(&button));
    desk.revise(original, "L’heure exacte").await?;
    desk.publish(original).await?;
    let html = who.get(&page_of(id)).await?.1;
    assert!(html.contains(&button) && html.contains(r#"{"original_version":"2"}"#), "{html}");
    assert!(html.contains("qui suit la version 1"), "{html}");
    let diff = format!("{}/history/2?with=1", page_of(original));
    assert!(html.contains(&format!(r#"href="{diff}""#)), "{html}");
    let (code, html) = who.get(&diff).await?;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains("L’heure exacte</ins>") && html.contains("Texte.</del>"), "{html}");

    // Enregistrer ne la déclare pas à jour.
    let at = stored(&pool, id).await?.2.to_string();
    let sent = [("expected", at.as_str()), ("title", "الساعة"), ("body", "نص")];
    assert_eq!(who.post(&page_of(id), &sent).await?.0, StatusCode::OK);
    assert_eq!(stored(&pool, id).await?.3, Some(1));
    let html = who.get(&page_of(id)).await?.1;
    assert!(html.contains(&button));

    let info = panel(&html);
    let declare = async |expected: i64, body: &str, seen: Option<&str>| {
        let expected = expected.to_string();
        let mut sent = vec![("lang", "ar"), ("title", "الساعة"), ("body", body), ("expected", expected.as_str())];
        sent.extend(info.iter().map(|(name, value)| match name.as_str() {
            "info_expected" => ("info_expected", expected.as_str()),
            name => (name, value.as_str()),
        }));
        // Comme le navigateur : en dernier, après tous les champs de la page.
        sent.extend(seen.map(|seen| ("original_version", seen)));
        who.post(&button, &sent).await
    };
    let at = stored(&pool, id).await?.2;
    assert_eq!(declare(at, "نص", None).await?.0, StatusCode::BAD_REQUEST);
    let (code, _, html) = declare(at, "نص آخر", Some("2")).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("Enregistrez-le d&#39;abord"), "{html}");
    assert_eq!(declare(at - 1, "نص", Some("2")).await?.0, StatusCode::CONFLICT);
    // L'original change encore : la version vue n'est plus la dernière.
    desk.revise(original, "L’heure juste").await?;
    desk.publish(original).await?;
    let (code, _, html) = declare(at, "نص", Some("2")).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("original a encore changé"), "{html}");
    assert!(html.contains(&format!(r#"<a href="{}">Rouvrir"#, page_of(id))), "{html}");
    assert_eq!(stored(&pool, id).await?.2, at, "rien n'est écrit");

    let (code, _, html) = declare(at, "نص", Some("3")).await?;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains("suit la dernière version de l&#39;original"), "{html}");
    assert!(!html.contains(&button) && !html.contains("À mettre à jour"), "{html}");
    assert_eq!(stored(&pool, id).await?, ("الساعة".to_owned(), "نص".to_owned(), at + 1, Some(3)));
    // La version en ligne ne bouge pas : la copie de travail est à relire.
    assert_eq!(status(&pool, id).await?, ("draft".to_owned(), Some(1)));

    // Dépublié après avoir changé : les deux se disent, et la traduction peut encore être mise à jour.
    let withdrawn = async || -> R<bool> { Ok(who.get("/kb").await?.1.contains("Original retiré")) };
    assert!(!withdrawn().await?);
    desk.revise(original, "Midi").await?;
    desk.publish(original).await?;
    desk.step(original, PublishStep::Unpublish).await?;
    let html = who.get(&page_of(id)).await?.1;
    assert!(html.contains("qui suit la version 3") && html.contains(&button), "{html}");
    assert!(withdrawn().await?);
    assert_eq!(declare(at + 1, "نص", Some("4")).await?.0, StatusCode::OK);
    let html = who.get(&page_of(id)).await?.1;
    assert!(!html.contains("qui suit la version") && !html.contains(&button), "{html}");
    assert!(withdrawn().await?, "à jour, mais l'original reste retiré");

    // Un article archivé ne se déclare pas à jour, et sa page n'a pas de bouton.
    desk.revise(original, "Heure").await?;
    desk.publish(original).await?;
    desk.step(id, PublishStep::Archive).await?;
    assert!(!who.get(&page_of(id)).await?.1.contains(&button));
    assert_eq!(declare(at + 3, "نص", Some("5")).await?.0, StatusCode::CONFLICT);
    Ok(())
}

/// Jamais publiée, une traduction porte aussi son adresse : le geste envoie le plus grand nombre de champs, et il passe.
#[tokio::test]
async fn ac_p4_t1f_unpublished_translation_declared_up_to_date() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let desk = Desk { pool: &pool, who: who.id };
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let (original, source) = published_original(&desk, shelf).await?;
    let id = desk.create(Place::Translation { of: original, source }, "ar", "heure", "الساعة").await?;
    desk.revise(original, "L’heure exacte").await?;
    desk.publish(original).await?;
    let info = panel(&who.get(&page_of(id)).await?.1);
    let mut sent = vec![("lang", "ar"), ("title", "الساعة"), ("body", "Texte."), ("expected", "0")];
    sent.extend(info.iter().map(|(name, value)| (name.as_str(), value.as_str())));
    sent.push(("original_version", "2"));
    assert_eq!(sent.len(), limits::ARTICLE_FORM_MAX_FIELDS, "{sent:?}");
    let (code, _, html) = who.post(&format!("{}/step/up-to-date", page_of(id)), &sent).await?;
    assert_eq!(code, StatusCode::OK, "{html}");
    assert_eq!(stored(&pool, id).await?.3, Some(2));
    Ok(())
}

/// Reprise d'un ancien outil (P4-T3a), une traduction dit ce qui lui manque : l'original à publier d'abord, puis la
/// comparaison à dire faite ; elle ne se publie qu'ensuite. Corriger son texte ne la dit pas comparée.
#[tokio::test]
async fn ac_p4_t3_imported_translation_says_what_it_waits_for() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let desk = Desk { pool: &pool, who: who.id };
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let original = desk.create(Place::Original(shelf), "fr", "heure", "Heure").await?;
    let id: String = sqlx::query_scalar(
        "INSERT INTO articles (collection_id, translation_group, locale, slug, title, body_md, author_id, updated_at, import_key)
         SELECT collection_id, id, 'ar', slug, 'الساعة', 'نص', author_id, updated_at, '12' FROM articles RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let id = ArticleId::parse(&id)?;
    let button = format!("{}/step/up-to-date", page_of(id));
    let html = who.get(&page_of(id)).await?.1;
    for said in ["À comparer à l&#39;original", "Publiez d&#39;abord l&#39;original"] {
        assert!(html.contains(said), "{said} : {html}");
    }
    assert!(!html.contains(&button) && !html.contains("role=\"alert\" class=\"form-error\""), "{html}");
    assert!(line(&who.get("/kb").await?.1, &page_of(id))?.contains("À comparer à l&#39;original"));

    let saved = who.post(&page_of(id), &[("title", "الساعة"), ("body", "نص ثان"), ("expected", "0")]).await?;
    assert_eq!((saved.0, stored(&pool, id).await?.3), (StatusCode::OK, None), "{}", saved.2);
    desk.submit(id).await?;
    let html = who.get(&page_of(id)).await?.1;
    assert!(
        !html.contains("/step/publish") && html.contains("Avant d&#39;être publiée, cette traduction est à comparer"),
        "{html}"
    );
    let (code, _, html) = who.step(id, "publish", (2, "الساعة", "نص ثان"), false).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("comparez d&#39;abord cette traduction"), "{html}");

    desk.publish(original).await?;
    let html = who.get(&page_of(id)).await?.1;
    assert!(html.contains(&button) && html.contains("Cette traduction vient d&#39;un ancien outil"), "{html}");
    assert!(!html.contains("Publiez d&#39;abord"), "{html}");
    let info = panel(&html);
    // Publié mais illisible, l'original manque à la comparaison : la page le dit.
    for (title, said) in [(" bord ", true), ("Heure", false)] {
        sqlx::query("UPDATE article_versions SET title = $1").bind(title).execute(&pool).await?;
        assert_eq!(who.get(&page_of(id)).await?.1.contains("Une langue de cet article"), said);
    }
    let mut sent = vec![("title", "الساعة"), ("body", "نص ثان"), ("expected", "2"), ("original_version", "1")];
    sent.extend(info.iter().map(|(name, value)| (name.as_str(), value.as_str())));
    let (code, _, html) = who.post(&button, &sent).await?;
    assert_eq!((code, stored(&pool, id).await?.3), (StatusCode::OK, Some(1)), "{html}");
    let html = who.get(&page_of(id)).await?.1;
    assert!(!html.contains(&button) && !html.contains("À comparer"), "{html}");
    desk.publish(id).await?;
    Ok(())
}

/// L'aperçu rend la saisie sans rien enregistrer, nettoyée, dans la langue de l'article ; un refus se dit en clair.
#[tokio::test]
async fn ac_p4_t1f_preview_of_typed_text() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let writer = Agent::writer(&pool).await?;
    let ask = async |lang: &str, body: &str| writer.post("/kb/preview", &[("lang", lang), ("body", body)]).await;
    let (code, _, html) = ask("ar", "# عنوان\n\n**نص** <script>alert(1)</script> [x](javascript:alert(1))").await?;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains(r#"<div lang="ar" dir="rtl">"#) && html.contains("<strong>نص</strong>"), "{html}");
    assert!(html.contains("&lt;script&gt;") && !html.contains("<script") && !html.contains("javascript:"), "{html}");
    assert!(html.contains("n&#39;enregistre rien") && !html.contains("<html"), "un morceau de page : {html}");
    let heavy = "&".repeat(limits::ARTICLE_BODY_MAX_BYTES);
    let picture = |n: usize| format!("![écran](/media/018f0000-0000-7000-8000-{n:012})\n");
    let pictures: String = (0..=limits::ARTICLE_IMAGES_MAX).map(picture).collect();
    for (body, message) in [
        (" ".to_owned(), "écrivez"),
        ("x".repeat(limits::ARTICLE_BODY_MAX_BYTES + 1), "trop long"),
        (format!("{}x", "> ".repeat(limits::ARTICLE_HTML_MAX_DEPTH + 1)), "trop imbriqué"),
        (heavy, "trop lourd"),
        (pictures, "trop d&#39;images"),
    ] {
        let (code, _, html) = ask("fr", &body).await?;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY, "{message}");
        assert!(
            html.contains(r#"<p class="form-error"><strong>Texte :</strong> "#) && html.contains(message),
            "{message} absent : {html}"
        );
    }
    let (code, _, html) = ask("", "x").await?;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("<strong>Langue :</strong> choisissez une langue"), "{html}");
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM articles").fetch_one(&pool).await?;
    assert_eq!(count, 0);
    Ok(())
}

/// Seuls entrent dans une page sans échappement le HTML nettoyé par `kb::article_html` (aperçu, page publique) et les
/// données structurées, dont `<`, `>` et `&` sont codés (`ac_p4_t2_json_ld_cannot_leave_its_tag`).
#[test]
fn ac_p4_t1f_only_cleaned_html_unescaped() -> R {
    let mut code = String::new();
    for file in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src"))? {
        code.push_str(&std::fs::read_to_string(file?.path())?);
    }
    assert_eq!(code.matches("HtmlSafe for").count(), 3);
    assert_eq!(code.matches("HtmlSafe for Shown {}").count(), 2);
    assert!(code.contains("struct Shown(ArticleHtml);") && code.contains("struct Shown(Arc<Kept>);"));
    assert!(code.contains("html: ArticleHtml,") && code.contains("HtmlSafe for JsonLd {}"));
    let mut read = 0;
    for file in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/templates"))? {
        let path = file?.path();
        let template = std::fs::read_to_string(&path)?.replace(char::is_whitespace, "");
        assert!(!template.contains("|safe") && !template.contains("autoescapefalse"), "{}", path.display());
        read += 1;
    }
    assert!(read > 20, "les gabarits ont été lus : {read}");
    Ok(())
}

/// État et version que voit le public, en base.
async fn status(pool: &PgPool, id: ArticleId) -> R<(String, Option<i32>)> {
    let sql = "SELECT status::text, live_version FROM articles WHERE id = $1::uuid";
    Ok(sqlx::query_as(sql).bind(id.as_uuid().to_string()).fetch_one(pool).await?)
}

/// Un article en brouillon au texte donné, enregistré par HTTP ; rend sa révision.
async fn written(desk: &Desk<'_>, who: &Agent, shelf: CollectionId, slug: &str, body: &str) -> R<(ArticleId, i64)> {
    let id = desk.create(Place::Original(shelf), "fr", slug, "Titre").await?;
    let sent = [("expected", "0"), ("title", "Titre"), ("body", body)];
    assert_eq!(who.post(&page_of(id), &sent).await?.0, StatusCode::OK);
    Ok((id, stored(desk.pool, id).await?.2))
}

const ALL_STEPS: [&str; 7] = ["submit", "send-back", "publish", "confirm", "unpublish", "archive", "restore"];

/// Chaque geste × droit × état : la page n'offre que les gestes permis, et le serveur refuse les autres quand même.
#[tokio::test]
async fn ac_p4_t1f_each_step_by_right_and_state() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let writer = Agent::writer(&pool).await?;
    let publisher = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let desk = Desk { pool: &pool, who: publisher.id };
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    // Gestes de D13, puis ceux qu'ajoute D14, avec l'état obtenu.
    type Moves = &'static [(&'static str, &'static str, Option<i32>)];
    let table: [(&str, Moves, Moves); 6] = [
        ("draft", &[("submit", "review", None)], &[("archive", "archived", None)]),
        (
            "live-draft",
            &[("submit", "review", Some(1))],
            &[("unpublish", "draft", None), ("archive", "archived", None)],
        ),
        (
            "review",
            &[("send-back", "draft", None)],
            &[("publish", "published", Some(1)), ("archive", "archived", None)],
        ),
        (
            "live-review",
            &[("send-back", "draft", Some(1))],
            &[("publish", "published", Some(2)), ("unpublish", "draft", None), ("archive", "archived", None)],
        ),
        (
            "published",
            &[("confirm", "published", Some(1))],
            &[("unpublish", "draft", None), ("archive", "archived", None)],
        ),
        ("archived", &[], &[("restore", "draft", None)]),
    ];
    let mut n = 0;
    for (state, edit, public) in table {
        for step in ALL_STEPS {
            for (who, may_publish) in [(&writer, false), (&publisher, true)] {
                n += 1;
                let id = desk.create(Place::Original(shelf), "fr", &format!("a-{n}"), "Titre").await?;
                if ["live-draft", "live-review", "published"].contains(&state) {
                    desk.publish(id).await?;
                }
                if ["live-draft", "live-review"].contains(&state) {
                    desk.revise(id, "Titre").await?;
                }
                if state.ends_with("review") {
                    desk.submit(id).await?;
                }
                if state == "archived" {
                    desk.step(id, PublishStep::Archive).await?;
                }
                let case = format!("{state} {step} {may_publish}");
                let before = status(&pool, id).await?;
                let allowed = |name: &str| {
                    let found = |moves: Moves| moves.iter().find(|m| m.0 == name).copied();
                    found(edit).or_else(|| found(public).filter(|_| may_publish))
                };
                let html = who.get(&page_of(id)).await?.1;
                let offered = html.contains(&format!("/step/{step}\""));
                assert_eq!(offered, allowed(step).is_some(), "{case} : {html}");
                assert!(html.matches(r#"class="btn""#).count() <= 1, "un seul bouton plein, {case} : {html}");
                let waits = html.contains("En attente d&#39;une personne");
                assert_eq!(waits, !may_publish && state.ends_with("review"), "{case}");
                let (title, body, revision, _) = stored(&pool, id).await?;
                let (code, to, html) = who.step(id, step, (revision, &title, &body), true).await?;
                if let Some((_, status_after, live)) = allowed(step) {
                    assert_eq!((code, to.as_deref()), (StatusCode::OK, Some("#main")), "{case} : {html}");
                    assert_eq!(status(&pool, id).await?, (status_after.to_owned(), live), "{case}");
                    assert!(html.contains(r#"<p role="status" tabindex="-1" autofocus>"#), "{case} : {html}");
                } else {
                    let public = ["publish", "unpublish", "archive", "restore"].contains(&step);
                    let expected = if public && !may_publish { StatusCode::FORBIDDEN } else { StatusCode::CONFLICT };
                    assert_eq!((code, to), (expected, None), "{case} : {html}");
                    assert!(html.contains("Rien n&#39;a été fait") && !html.contains("<html"), "{case} : {html}");
                    assert_eq!(status(&pool, id).await?, before, "{case}");
                    assert_eq!(stored(&pool, id).await?.2, revision, "{case}");
                }
            }
        }
    }
    Ok(())
}

/// Le texte affiché est celui qui est enregistré, à la révision lue ; sinon rien n'est fait.
#[tokio::test]
async fn ac_p4_t1f_step_acts_on_the_text_shown() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let desk = Desk { pool: &pool, who: who.id };
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let (id, at) = written(&desk, &who, shelf, "heure", "Un.\n\nDeux.").await?;
    for (title, body) in [("Titre", "Un."), ("Autre", "Un.\n\nDeux."), ("", "Un.\n\nDeux."), ("Titre", "")] {
        let (code, to, html) = who.step(id, "submit", (at, title, body), false).await?;
        assert_eq!((code, to), (StatusCode::CONFLICT, None));
        assert!(html.contains("Enregistrez-le d&#39;abord") && !html.contains("Rouvrir"), "{html}");
    }
    let (code, _, html) = who.step(id, "submit", (at - 1, "Titre", "Un.\n\nDeux."), false).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains(&format!(r#"<a href="{}">Rouvrir"#, page_of(id))), "{html}");
    assert_eq!(status(&pool, id).await?.0, "draft");
    // Comme l'envoie un navigateur.
    let sent = "Un.\r\n\r\nDeux.";
    assert_eq!(who.step(id, "submit", (at, "Titre", sent), false).await?.0, StatusCode::OK);
    // Un collègue corrige pendant la relecture : l'ancien texte n'est pas publié, le nouveau non plus.
    let read = stored(&pool, id).await?.2;
    desk.revise(id, "Titre").await?;
    desk.submit(id).await?;
    let (code, _, html) = who.step(id, "publish", (read, "Titre", sent), true).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("Rouvrir l&#39;article"), "le changement du collègue d'abord : {html}");
    let now = stored(&pool, id).await?.2;
    assert_eq!(who.step(id, "publish", (now, "Titre", sent), true).await?.0, StatusCode::CONFLICT);
    assert_eq!(status(&pool, id).await?, ("review".to_owned(), None));
    // Occupé : verrou tenu ailleurs.
    let mut other = pool.begin().await?;
    sqlx::query("SELECT 1 FROM articles FOR UPDATE").execute(&mut *other).await?;
    let (code, _, html) = who.step(id, "publish", (now, "Titre", "Corrigé."), false).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("en train d&#39;agir"), "{html}");
    drop(other);
    assert_eq!(who.step(id, "publish", (now, "Titre", "Corrigé."), false).await?.0, StatusCode::OK);
    let shown: Vec<(String,)> = sqlx::query_as("SELECT body_md FROM article_versions").fetch_all(&pool).await?;
    assert_eq!(shown, [("Corrigé.".to_owned(),)]);

    // Adresses et révisions mal formées.
    let sent = [("expected", "1"), ("title", "T"), ("body", "x")];
    for page in
        [format!("{}/step/delete", page_of(id)), format!("/kb/{NOBODY}/step/submit"), "/kb/abc/step/submit".into()]
    {
        assert_eq!(who.post(&page, &sent).await?.0, StatusCode::NOT_FOUND, "{page}");
    }
    let page = format!("{}/step/archive", page_of(id));
    assert_eq!(who.post(&page, &[("title", "T"), ("body", "x")]).await?.0, StatusCode::BAD_REQUEST);
    let viewer = Agent::new(&pool, "v@example.org", "viewer", &[]).await?;
    assert_eq!(viewer.post(&page, &sent).await?.0, StatusCode::NOT_FOUND);
    Ok(())
}

/// Retirer ou rendre un article dit d'abord ce que verra le public ; sans confirmation, rien n'est fait.
#[tokio::test]
async fn ac_p4_t1f_public_steps_ask_first() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let desk = Desk { pool: &pool, who: who.id };
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let id = desk.create(Place::Original(shelf), "fr", "heure", "Titre").await?;
    let ask = async |step: &str, message: &str| -> R {
        let (title, body, at, _) = stored(&pool, id).await?;
        let before = status(&pool, id).await?;
        let (code, to, html) = who.step(id, step, (at, &title, &body), false).await?;
        assert_eq!((code, to), (StatusCode::OK, None));
        assert!(html.contains(message) && html.contains(r#"hx-vals='{"confirmed":"1"}'"#), "{html}");
        assert!(html.contains(&format!("/step/{step}\"")), "{html}");
        assert_eq!(status(&pool, id).await?, before);
        assert_eq!(who.step(id, step, (at, &title, &body), true).await?.0, StatusCode::OK);
        Ok(())
    };
    ask("archive", "Le public ne voit pas cet article").await?;
    ask("restore", "L&#39;article redevient un brouillon").await?;
    desk.publish(id).await?;
    ask("unpublish", "Le public ne verra plus cet article").await?;
    desk.publish(id).await?;
    ask("archive", "Le public ne verra plus cet article").await?;
    assert_eq!(status(&pool, id).await?, ("archived".to_owned(), None));
    Ok(())
}

/// P5-T15g : dépublier ou archiver une page que le bot montre le dit avant ; une autre page, ou un autre geste, non.
#[tokio::test]
async fn ac_p5_t15_hiding_an_article_says_the_bot_shows_it() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let desk = Desk { pool: &pool, who: who.id };
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let shown = desk.create(Place::Original(shelf), "fr", "heure", "Titre").await?;
    let other = desk.create(Place::Original(shelf), "fr", "autre", "Autre").await?;
    desk.publish(shown).await?;
    desk.publish(other).await?;
    let next = |n| BlockId::new(n).map(Some);
    let plan = testkit::bot::single_flow(vec![
        BlockKind::Start { next: next(2)? },
        BlockKind::Article { article: shown, next: next(3)? },
        BlockKind::Team,
    ])?;
    let texts = kb::bot_format::write_graph_plan(plan.graph())?;
    sqlx::query(
        "INSERT INTO bot_versions (number, origin, languages, texts, content_digest, record_digest, created_at)
         VALUES (1, 'first', '{fr}', $1, sha256('a'), sha256('b'), now())",
    )
    .bind(String::from_utf8(texts)?)
    .execute(&pool)
    .await?;
    sqlx::query("UPDATE bot_live SET version = 1").execute(&pool).await?;
    for (id, step, says) in
        [(shown, "unpublish", true), (shown, "archive", true), (other, "unpublish", false), (other, "archive", false)]
    {
        let (title, body, at, _) = stored(&pool, id).await?;
        let (code, _, html) = who.step(id, step, (at, &title, &body), false).await?;
        assert_eq!(code, StatusCode::OK);
        assert!(html.contains("Le public ne verra plus cet article"), "{html}");
        assert_eq!(html.contains("Le parcours du bot cite aussi cette page"), says, "{step} : {html}");
    }
    // Retirée quand même, si la personne confirme.
    let (title, body, at, _) = stored(&pool, shown).await?;
    assert_eq!(who.step(shown, "unpublish", (at, &title, &body), true).await?.0, StatusCode::OK);
    assert_eq!(status(&pool, shown).await?, ("draft".to_owned(), None));
    Ok(())
}

/// Avant de publier, le texte enregistré est rendu : ce qui est écarté se confirme, une image pas prête ou un texte qui
/// ne se rend pas bloque. L'aperçu dit la même chose.
#[tokio::test]
async fn ac_p4_t1f_publish_checks_the_rendering() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let desk = Desk { pool: &pool, who: who.id };
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let ready: String = sqlx::query_scalar(
        "INSERT INTO article_images (source, author_id, created_at) VALUES ('\\x01', $1::uuid, now()) RETURNING id::text",
    )
    .bind(who.id.to_string())
    .fetch_one(&pool)
    .await?;
    let image = format!("![](/media/{ready})");
    let body = format!("[le <site>](http://example.org) ![photo](https://example.org/a.png) {image}");
    let (id, at) = written(&desk, &who, shelf, "heure", &body).await?;
    let publish = async |at: i64, confirmed: bool| who.step(id, "publish", (at, "Titre", &body), confirmed).await;
    assert_eq!(who.step(id, "submit", (at, "Titre", &body), false).await?.0, StatusCode::OK);
    let at = at + 1;
    // L'image attend sa copie : bloqué, même confirmé.
    for confirmed in [false, true] {
        let (code, _, html) = publish(at, confirmed).await?;
        assert_eq!(code, StatusCode::CONFLICT);
        assert!(html.contains("ne peut pas être publié") && !html.contains("confirmed"), "{html}");
        // Le bouton de confirmation n'est plus là : le message reçoit le focus.
        assert_eq!(html.contains(r#"tabindex="-1" autofocus"#), confirmed, "{html}");
    }
    let preview = async || who.post("/kb/preview", &[("lang", "fr"), ("body", &body)]).await;
    let (code, _, html) = preview().await?;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains("ne peut pas être publié"), "{html}");
    sqlx::query("UPDATE article_images SET state = 'ready', source = NULL, png = '\\x01', width = 1, height = 1, settled_at = now()")
        .execute(&pool)
        .await?;
    let lost = [
        "Lien refusé, seul son texte reste : <bdi>le &#60;site&#62;</bdi>".to_owned(),
        "Image qui ne vient pas de l&#39;outil, seul son texte reste : <bdi>photo</bdi>".to_owned(),
        format!("Image sans texte de remplacement : <bdi>/media/{ready}</bdi>"),
    ];
    let html = preview().await?.2;
    assert!(!html.contains("ne peut pas être publié") && lost.iter().all(|l| html.contains(l)), "{html}");
    let (code, to, html) = publish(at, false).await?;
    assert_eq!((code, to), (StatusCode::OK, None));
    assert!(html.contains("Publier quand même") && lost.iter().all(|l| html.contains(l)), "{html}");
    assert_eq!(status(&pool, id).await?.0, "review");
    let (code, _, html) = publish(at, true).await?;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains("ce texte que voit le public"), "{html}");
    assert_eq!(status(&pool, id).await?, ("published".to_owned(), Some(1)));

    // Un texte sans rien d'écarté se publie sans question, et l'aperçu ne dit rien de plus.
    let html = who.post("/kb/preview", &[("lang", "fr"), ("body", "Bien.")]).await?.2;
    assert!(!html.contains("ne s&#39;afficheront pas") && !html.contains("ne peut pas être publié"), "{html}");
    for (count, more) in [(limits::ARTICLE_DROPPED_MAX, false), (limits::ARTICLE_DROPPED_MAX + 1, true)] {
        let body = "[a](x) ".repeat(count);
        let html = who.post("/kb/preview", &[("lang", "fr"), ("body", &body)]).await?.2;
        assert_eq!(html.contains("Et d&#39;autres encore"), more, "{html}");
        let (id, at) = written(&desk, &who, shelf, &format!("liens-{count}"), &body).await?;
        desk.submit(id).await?;
        let html = who.step(id, "publish", (at + 1, "Titre", &body), false).await?.2;
        assert_eq!(html.contains("Et d&#39;autres encore"), more, "{html}");
    }
    // Ni un texte qui ne se rend pas, ni une image inconnue.
    let too_many =
        (0..=limits::ARTICLE_IMAGES_MAX).map(|n| format!("![a](/media/{n:08}-0000-4000-8000-000000000000) "));
    for (slug, body, status, message) in [
        ("lourd", "&".repeat(limits::ARTICLE_BODY_MAX_BYTES), 422, "trop lourd"),
        ("images", too_many.collect(), 422, "20 au plus"),
        ("inconnue", "![a](/media/01900000-0000-7000-8000-000000000000)".to_owned(), 409, "ne peut pas être publié"),
    ] {
        let (id, at) = written(&desk, &who, shelf, slug, &body).await?;
        desk.submit(id).await?;
        let (code, _, html) = who.step(id, "publish", (at + 1, "Titre", &body), true).await?;
        assert_eq!(code.as_u16(), status, "{slug} : {html}");
        assert!(html.contains(message), "{slug} : {html}");
    }
    let versions: i64 = sqlx::query_scalar("SELECT count(*) FROM article_versions").fetch_one(&pool).await?;
    assert_eq!(versions, 1);
    Ok(())
}

/// Un enregistrement change les gestes offerts, sans toucher au champ.
#[tokio::test]
async fn ac_p4_t1f_saving_refreshes_the_steps() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let desk = Desk { pool: &pool, who: who.id };
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let id = desk.create(Place::Original(shelf), "fr", "heure", "Titre").await?;
    desk.submit(id).await?;
    assert!(who.get(&page_of(id)).await?.1.contains("/step/publish\""));
    let (_, _, html) = who.post(&page_of(id), &[("expected", "1"), ("title", "Titre"), ("body", "Neuf.")]).await?;
    assert!(html.contains(r#"id="kb-steps" hx-swap-oob="true""#), "{html}");
    assert!(html.contains("/step/submit\"") && !html.contains("/step/publish\""), "{html}");
    Ok(())
}

/// Un collègue change les informations pendant que j'écris : mon texte est refusé, le panneau revient à jour, et rien de ce
/// qu'il a enregistré n'est écrasé sans être dit.
#[tokio::test]
async fn ac_p4_t1f_colleague_changes_the_information() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let me = Agent::writer(&pool).await?;
    let colleague = Agent::new(&pool, "c@example.org", "agent", &["kb_edit"]).await?;
    let desk = Desk { pool: &pool, who: me.id };
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let id = desk.create(Place::Original(shelf), "fr", "heure", "Titre").await?;
    let (page, info_page) = (page_of(id), format!("{}/info", page_of(id)));
    let mine = panel(&me.get(&page).await?.1);
    let names: Vec<&str> = mine.iter().map(|(name, _)| name.as_str()).collect();
    let fields = ["authority", "products", "platforms", "app_from", "app_before", "valid_from", "valid_to"];
    let place = ["collection", "slug"];
    assert_eq!(names, [&fields[..], &["info_expected", "info_read"], &place].concat());
    let value = |panel: &[(String, String)], name: &str| {
        panel.iter().find(|(n, _)| n == name).map(|(_, value)| value.clone()).unwrap_or_default()
    };
    let save = async |who: &Agent, panel: &[(String, String)], expected: &str, products: &str| {
        let mut sent: Vec<(&str, &str)> = vec![("expected", expected)];
        sent.extend(panel.iter().map(|(n, v)| (n.as_str(), if n == "products" { products } else { v })));
        who.post(&info_page, &sent).await
    };
    let write = async |panel: &[(String, String)], expected: &str, body: &str| {
        let (at, read) = (value(panel, "info_expected"), value(panel, "info_read"));
        let sent = [("expected", expected), ("title", "Titre"), ("body", body)];
        me.post(&page, &[&sent[..], &[("info_expected", &at), ("info_read", &read)]].concat()).await
    };

    // Le collègue n'a changé que le texte : le mien est refusé, mes informations restent, à la révision relue.
    desk.revise(id, "Titre").await?;
    let (code, _, html) = write(&mine, "0", "Le mien.").await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains(r#"id="kb-info-expected" name="info_expected" value="1" hx-swap-oob="true""#), "{html}");
    assert!(!html.contains(r#"id="kb-info""#) && !html.contains("ont changé aussi"), "{html}");

    // Il change les informations : dit, et le panneau revient ouvert, avec les siennes.
    let mine = panel(&me.get(&page).await?.1);
    assert_eq!(save(&colleague, &mine, "1", "tv").await?.0, StatusCode::OK);
    let (code, _, html) = write(&mine, "1", "Le mien.").await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("ont changé aussi") && html.contains(r#"id="kb-info" hx-swap-oob="true" open>"#), "{html}");
    let fresh = panel(&html);
    assert_eq!((value(&fresh, "products"), value(&fresh, "info_expected")), ("tv".to_owned(), "2".to_owned()));
    // L'ancien panneau ne peut rien écraser ; celui qui vient d'arriver, si.
    let (code, _, html) = save(&me, &mine, "2", "").await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains(r#"id="kb-info-problem""#) && !html.contains(r#"id="kb-problem""#), "{html}");
    assert_eq!(info(&pool, id).await?.1, ["tv"]);
    // Le second envoi du texte, en connaissance de cause, garde les informations du collègue.
    let (code, _, html) = write(&fresh, "2", "Le mien.").await?;
    assert_eq!(code, StatusCode::OK, "{html}");
    assert_eq!((stored(&pool, id).await?.1.as_str(), info(&pool, id).await?.1), ("Le mien.", vec!["tv".to_owned()]));
    Ok(())
}

/// Le panneau a sa révision : l'enregistrer fait suivre celle du texte seulement si elle était la même, et un vieux texte
/// rendu par l'onglet ne fait pas tourner en rond.
#[tokio::test]
async fn ac_p4_t1f_information_and_text_keep_their_own_revision() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::writer(&pool).await?;
    let desk = Desk { pool: &pool, who: who.id };
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let id = desk.create(Place::Original(shelf), "fr", "heure", "Titre").await?;
    desk.revise(id, "Titre").await?;
    let page = format!("{}/info", page_of(id));
    let text_at = |html: &str| {
        html.split(r#"name="expected" value=""#).nth(1).and_then(|v| v.split('"').next()).map(str::to_owned)
    };
    for (info_expected, expected, after) in [("1", "1", "2"), ("2", "0", "0")] {
        let sent = [("info_expected", info_expected), ("expected", expected), ("authority", "team")];
        let (code, _, html) = who.post(&page, &sent).await?;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(text_at(&html).as_deref(), Some(after), "{html}");
        let next = stored(&pool, id).await?.2;
        assert!(html.contains(&format!(r#"name="info_expected" value="{next}""#)), "{html}");
    }
    // Page à jour, texte plus ancien : l'enregistrer d'abord (son conflit sera dit), sans lien qui rouvrirait la même page.
    let at = stored(&pool, id).await?.2.to_string();
    let sent = [("expected", "1"), ("title", "Titre"), ("body", "Vieux"), ("info_expected", at.as_str())];
    let (code, _, html) = who.post(&format!("{}/step/submit", page_of(id)), &sent).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("Enregistrez-le d&#39;abord") && !html.contains("Rouvrir"), "{html}");
    Ok(())
}

/// La révision rendue est celle de cet enregistrement, même si un collègue écrit aussitôt après.
#[tokio::test]
async fn ac_p4_t1f_saved_revision_is_its_own() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::writer(&pool).await?;
    let desk = Desk { pool: &pool, who: who.id };
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let id = desk.create(Place::Original(shelf), "fr", "heure", "Titre").await?;
    // Joue le collègue : au COMMIT de la révision 1, il écrit la 2.
    for sql in [
        "CREATE FUNCTION collegue() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
           UPDATE articles SET revision = 2 WHERE id = NEW.id; RETURN NULL; END $$",
        "CREATE CONSTRAINT TRIGGER collegue AFTER UPDATE ON articles DEFERRABLE INITIALLY DEFERRED
           FOR EACH ROW WHEN (NEW.revision = 1) EXECUTE FUNCTION collegue()",
    ] {
        sqlx::query(sql).execute(&pool).await?;
    }
    let sent = [("expected", "0"), ("title", "Titre"), ("body", "Neuf.")];
    let (code, _, html) = who.post(&page_of(id), &sent).await?;
    assert_eq!(code, StatusCode::OK);
    assert!(stored(&pool, id).await?.2 > 1, "le collègue a écrit");
    assert!(html.contains(r#"name="expected" value="1""#), "{html}");
    // Ses informations n'ont pas été lues : un conflit suivant rendra le panneau.
    assert!(
        html.contains(r#"name="info_expected" value="1""#) && html.contains(r#"name="info_read" value="""#),
        "{html}"
    );
    Ok(())
}

/// Un geste avec des informations changées et pas enregistrées est refusé, comme pour le texte.
#[tokio::test]
async fn ac_p4_t1f_step_acts_on_the_information_shown() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let desk = Desk { pool: &pool, who: who.id };
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let other = collection(&pool, "son", r#"{"fr": "Son"}"#).await?.as_uuid().to_string();
    let id = desk.create(Place::Original(shelf), "fr", "heure", "Titre").await?;
    let step = async |name: &str, changed: (&str, &str)| -> R<(StatusCode, String)> {
        let fields = panel(&who.get(&page_of(id)).await?.1);
        let at = stored(&pool, id).await?.2.to_string();
        let mut sent = vec![("lang", "fr"), ("title", "Titre"), ("body", "Texte."), ("expected", at.as_str())];
        sent.extend(fields.iter().map(|(n, v)| (n.as_str(), if n == changed.0 { changed.1 } else { v })));
        sent.push(("confirmed", "1"));
        let (code, _, html) = who.post(&format!("{}/step/{name}", page_of(id)), &sent).await?;
        Ok((code, html))
    };
    for changed in [
        ("authority", "official"),
        ("products", "tv"),
        ("platforms", "Télé"),
        ("app_from", "6"),
        ("app_before", "7"),
        ("valid_from", "2026-12-01"),
        ("valid_to", "2026-12-31"),
        ("collection", other.as_str()),
        ("slug", "autre"),
        ("slug", ""),
    ] {
        let (code, html) = step("submit", changed).await?;
        assert_eq!(code, StatusCode::CONFLICT, "{changed:?}");
        assert!(
            html.contains("changées sans être enregistrées") && !html.contains("Rouvrir</a>"),
            "{changed:?} {html}"
        );
        assert_eq!(status(&pool, id).await?.0, "draft", "{changed:?}");
    }
    // Une écriture différente des mêmes informations n'est pas un changement.
    assert_eq!(step("submit", ("products", " , ")).await?.0, StatusCode::OK);
    desk.step(id, PublishStep::Archive).await?;
    // La page archivée n'a ni texte ni informations à envoyer.
    let html = who.get(&page_of(id)).await?.1;
    assert!(panel(&html).is_empty() && !html.contains(r#"name="title""#) && !html.contains(r#"name="body""#), "{html}");
    let at = stored(&pool, id).await?.2.to_string();
    let page = format!("{}/step/restore", page_of(id));
    let (code, to, html) = who.post(&page, &[("expected", &at)]).await?;
    assert_eq!((code, to), (StatusCode::OK, None));
    assert!(html.contains("/step/restore\"") && status(&pool, id).await?.0 == "archived", "{html}");
    assert_eq!(who.post(&page, &[("expected", &at), ("confirmed", "1")]).await?.0, StatusCode::OK);
    assert_eq!(status(&pool, id).await?.0, "draft");
    Ok(())
}

/// Sur un article en ligne ou en relecture, le panneau dit que l'enregistrer le remet en brouillon.
#[tokio::test]
async fn ac_p4_t1f_information_says_back_to_draft() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let desk = Desk { pool: &pool, who: who.id };
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let id = desk.create(Place::Original(shelf), "fr", "heure", "Titre").await?;
    let hidden = r#"id="kb-info-leaves" hidden>"#;
    assert!(who.get(&page_of(id)).await?.1.contains(hidden));
    desk.publish(id).await?;
    let html = who.get(&page_of(id)).await?.1;
    assert!(html.contains(r#"id="kb-info-leaves">Enregistrer dans ce panneau"#), "{html}");
    let at = stored(&pool, id).await?.2.to_string();
    let sent = [("expected", at.as_str()), ("title", "Titre"), ("body", "Neuf."), ("info_expected", at.as_str())];
    let html = who.post(&page_of(id), &sent).await?.2;
    assert!(html.contains(r#"id="kb-info-leaves" hx-swap-oob="true" hidden>"#), "{html}");
    Ok(())
}

/// Les images gardées : état et poids.
async fn images(pool: &PgPool) -> R<Vec<(String, Option<i32>)>> {
    let sql = "SELECT state::text, octet_length(source) FROM article_images ORDER BY id";
    Ok(sqlx::query_as(sql).fetch_all(pool).await?)
}

/// Une image envoyée depuis l'éditeur (D13) reçoit son adresse, puis dit où en est sa copie ; un fichier qui n'est pas une
/// image, quoi qu'en dise l'envoi, une page d'un autre site ou un compte sans droit : refusés, rien n'est gardé.
#[tokio::test]
async fn ac_p4_t1f_image_sent_from_the_editor() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::writer(&pool).await?;
    collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let html = who.get("/kb/new").await?.1;
    assert!(html.contains(r#"data-upload="/kb/images" data-max-bytes="10485760""#), "{html}");

    // Le type vient des octets, jamais de l'annonce.
    for content in [&b""[..], b"<svg xmlns='http://www.w3.org/2000/svg'/>", b"%PDF-1.7 invente", b"GIF"] {
        let req = Request::post("/kb/images")
            .header(header::ORIGIN, ORIGIN)
            .header(header::CONTENT_TYPE, "image/png")
            .header("HX-CSRF", &who.token);
        assert_eq!(who.send(req, Body::from(content)).await?.0, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    // Page d'un autre site, puis jeton absent.
    for (origin, token) in [("https://ailleurs.example.org", who.token.as_str()), (ORIGIN, "")] {
        let req = Request::post("/kb/images").header(header::ORIGIN, origin).header("HX-CSRF", token);
        assert_eq!(who.send(req, Body::from(PNG)).await?.0, StatusCode::FORBIDDEN, "{origin}");
    }
    let viewer = Agent::new(&pool, "v@example.org", "viewer", &[]).await?;
    assert_eq!(viewer.image(Body::from(PNG)).await?.0, StatusCode::NOT_FOUND);
    // Session effacée du serveur, jeton CSRF encore valable : c'est bien la session qui refuse.
    let nobody = Agent::new(&pool, "n@example.org", "agent", &["kb_edit"]).await?;
    sqlx::query("DELETE FROM sessions WHERE agent_id = $1::uuid")
        .bind(nobody.id.as_uuid().to_string())
        .execute(&pool)
        .await?;
    assert_eq!(nobody.image(Body::from(PNG)).await?.0, StatusCode::UNAUTHORIZED);
    assert_eq!(nobody.get(&format!("/kb/images/{NOBODY}")).await?.0, StatusCode::UNAUTHORIZED);
    assert_eq!(images(&pool).await?, []);

    let (code, _, address) = who.image(Body::from(PNG)).await?;
    assert_eq!(code, StatusCode::CREATED);
    let id = address.strip_prefix("/media/").ok_or_else(|| format!("adresse : {address}"))?.to_owned();
    assert_eq!(images(&pool).await?, [("pending".to_owned(), Some(i32::try_from(PNG.len())?))]);
    let state = format!("/kb/images/{id}");
    assert_eq!(who.get(&state).await?, (StatusCode::OK, "pending".to_owned()));
    assert_eq!(viewer.get(&state).await?.0, StatusCode::NOT_FOUND);
    for unknown in [NOBODY, "abc"] {
        assert_eq!(who.get(&format!("/kb/images/{unknown}")).await?.0, StatusCode::NOT_FOUND, "{unknown}");
    }
    sqlx::query("UPDATE article_images SET state = 'ready', source = NULL, png = '\\x01', width = 1, height = 1, settled_at = now()")
        .execute(&pool)
        .await?;
    assert_eq!(who.get(&state).await?.1, "ready");
    for refusal in ["too_heavy", "unreadable"] {
        let (_, _, address) = who.image(Body::from(PNG)).await?;
        sqlx::query("UPDATE article_images SET state = 'refused', source = NULL, refusal = $1::article_image_refusal, settled_at = now() WHERE state = 'pending'")
            .bind(refusal)
            .execute(&pool)
            .await?;
        assert_eq!(who.get(&address.replace("/media/", "/kb/images/")).await?.1, refusal);
    }
    sqlx::query("ALTER TABLE article_images RENAME TO images_hors_service").execute(&pool).await?;
    assert_eq!(who.get(&state).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(who.image(Body::from(PNG)).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}

/// P5-T15f : qui modifie le bot (D10) envoie une image, suit sa copie et la revoit, sans entrer dans le centre d'aide.
#[tokio::test]
async fn ac_p5_t15_image_sent_by_a_bot_editor() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::new(&pool, "b@example.org", "agent", &["bot_edit"]).await?;
    assert_eq!(who.get("/kb").await?.0, StatusCode::NOT_FOUND);
    let (code, _, address) = who.image(Body::from(PNG)).await?;
    assert_eq!(code, StatusCode::CREATED);
    assert_eq!(who.get(&address.replace("/media/", "/kb/images/")).await?, (StatusCode::OK, "pending".to_owned()));
    assert_eq!(who.get(&address).await?.0, StatusCode::NOT_FOUND, "pas encore de copie");
    sqlx::query(
        "UPDATE article_images SET state = 'ready', source = NULL, png = $1, width = 1, height = 1, settled_at = now()",
    )
    .bind(b"\x89PNG\r\n\x1a\n".as_slice())
    .execute(&pool)
    .await?;
    let req = Request::get(&address).header(header::COOKIE, &who.cookies).body(Body::empty())?;
    assert_eq!(who.app.clone().oneshot(req).await?.status(), StatusCode::OK);
    let other = Agent::new(&pool, "o@example.org", "agent", &[]).await?;
    assert_eq!(other.image(Body::from(PNG)).await?.0, StatusCode::NOT_FOUND);
    let req = Request::get(&address).header(header::COOKIE, &other.cookies).body(Body::empty())?;
    assert_eq!(other.app.clone().oneshot(req).await?.status(), StatusCode::NOT_FOUND);
    Ok(())
}

/// L'état d'une image est relu par la page seule : ces lectures ne repoussent pas la fin de session pour inactivité.
#[tokio::test]
async fn ac_p4_t1f_image_progress_does_not_keep_session_alive() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::writer(&pool).await?;
    let state = who.image(Body::from(PNG)).await?.2.replace("/media/", "/kb/images/");
    // Dernière activité il y a une heure, à l'heure de l'application.
    sqlx::query("UPDATE sessions SET last_seen_at = last_seen_at - interval '1 hour'").execute(&pool).await?;
    let seen = || {
        sqlx::query_scalar::<_, i64>("SELECT (extract(epoch FROM last_seen_at) * 1000000)::bigint FROM sessions")
            .fetch_one(&pool)
    };
    let before = seen().await?;
    assert_eq!(who.get(&state).await?, (StatusCode::OK, "pending".to_owned()));
    assert_eq!(seen().await?, before, "lecture de fond : pas une activité");
    assert_eq!(who.get("/kb").await?.0, StatusCode::OK);
    assert!(seen().await? > before, "ouvrir une page compte");
    Ok(())
}

/// Bornes d'un envoi : le poids se compte pendant la lecture, même sans longueur annoncée ; trop d'images gardées, trop
/// d'envois à la fois ou un verrou tenu se disent chacun par leur code.
#[tokio::test]
async fn ac_p4_t1f_image_upload_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let who = Agent::writer(&pool).await?;
    let max = limits::ARTICLE_IMAGE_MAX_BYTES;
    let weighing = |bytes: usize| [PNG, &vec![0; bytes - PNG.len()]].concat();
    // Sans fin : seule une borne tenue pendant l'envoi l'arrête.
    let endless = futures_util::stream::repeat_with(|| Ok::<_, std::io::Error>(vec![0u8; 1 << 16]));
    assert_eq!(who.image(Body::from_stream(endless)).await?.0, StatusCode::PAYLOAD_TOO_LARGE);
    let whole = futures_util::stream::iter([Ok::<_, std::io::Error>(weighing(max + 1))]);
    assert_eq!(who.image(Body::from_stream(whole)).await?.0, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(images(&pool).await?, []);
    assert_eq!(who.image(Body::from(weighing(max))).await?.0, StatusCode::CREATED);

    // Trois envois commencés prennent les places. Un coupé en route, deux figés : ils les rendent, sans rien ranger.
    let mut stuck = Vec::new();
    for _ in 0..limits::REPLY_FILE_UPLOADS_MAX {
        let (parts, arriving) = tokio::sync::mpsc::channel::<std::io::Result<Vec<u8>>>(1);
        let body = futures_util::stream::unfold(arriving, |mut arriving| async move {
            arriving.recv().await.map(|part| (part, arriving))
        });
        let req = Request::post("/kb/images")
            .header(header::COOKIE, &who.cookies)
            .header(header::ORIGIN, ORIGIN)
            .header("HX-CSRF", &who.token)
            .body(Body::from_stream(body))?;
        let running = tokio::spawn(who.app.clone().oneshot(req));
        parts.send(Ok(PNG.to_vec())).await?;
        parts.send(Ok(vec![0])).await?;
        drop(parts.reserve().await?);
        stuck.push((parts, running));
    }
    // Même application, donc mêmes places.
    assert_eq!(who.image(Body::from(PNG)).await?.0, StatusCode::TOO_MANY_REQUESTS);
    let (cut, ended) = stuck.pop().ok_or("aucun envoi")?;
    cut.send(Err(std::io::ErrorKind::ConnectionReset.into())).await?;
    assert_ne!(ended.await??.status(), StatusCode::CREATED);
    assert_eq!(who.image(Body::from(PNG)).await?.0, StatusCode::CREATED, "place de l'envoi coupé rendue");
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(3_600)).await;
    tokio::time::resume();
    for (parts, running) in stuck {
        let ended = tokio::time::timeout(std::time::Duration::from_secs(5), running).await;
        assert_eq!(ended.map_err(|_| "envoi figé toujours en cours")???.status(), StatusCode::REQUEST_TIMEOUT);
        drop(parts);
    }
    assert_eq!(images(&pool).await?.len(), 2, "un envoi incomplet n'est jamais rangé");

    // Verrou des créations tenu ailleurs.
    let mut other = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(x'77735f6b6200'::bigint)").execute(&mut *other).await?;
    assert_eq!(who.image(Body::from(PNG)).await?.0, StatusCode::TOO_MANY_REQUESTS);
    drop(other);

    sqlx::query(
        "INSERT INTO article_images (source, author_id, created_at)
         SELECT '\\x01', $1::uuid, now() FROM generate_series(1, $2 - (SELECT count(*) FROM article_images))",
    )
    .bind(who.id.to_string())
    .bind(i64::try_from(limits::ARTICLE_IMAGES_STORED_USUAL)?)
    .execute(&pool)
    .await?;
    let full = who.image(Body::from(PNG)).await?;
    assert_eq!((full.0, full.2), (StatusCode::CONFLICT, String::new()));
    // P2-T58 : de la place en tout, mais plus pour cette personne : le script reçoit la raison.
    sqlx::query("DELETE FROM article_images WHERE id IN (SELECT id FROM article_images LIMIT 890)")
        .execute(&pool)
        .await?;
    let full = who.image(Body::from(PNG)).await?;
    assert_eq!((full.0, full.2), (StatusCode::CONFLICT, "person".to_owned()));
    Ok(())
}

/// P4-T5 (F-KB-3, F-KB-4) : la liste signale les articles en ligne à relire et compte ce qui attend.
#[tokio::test]
async fn ac_p4_t5_list_flags_what_waits_for_review() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let writer = Agent::writer(&pool).await?;
    let publisher = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let desk = Desk { pool: &pool, who: publisher.id };
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let (clock, source) = published_original(&desk, shelf).await?;
    let arabic = desk.create(Place::Translation { of: clock, source }, "ar", "heure", "تغيير الساعة").await?;
    desk.publish(arabic).await?;

    let html = writer.get("/kb").await?.1;
    assert!(!html.contains("À relire") && !html.contains("à relire"), "{html}");
    // Sept mois plus tôt pour la traduction seule : une relecture attendue.
    sqlx::query(
        "UPDATE articles SET last_reviewed_at = to_timestamp(0) + $2 * interval '1 microsecond' WHERE id = $1::uuid",
    )
    .bind(arabic.as_uuid().to_string())
    .bind(NOW - 213 * 86_400_000_000)
    .execute(&pool)
    .await?;
    let html = writer.get("/kb").await?.1;
    assert!(html.contains(">À relire<") && html.contains("1 article à relire"), "{html}");
    assert!(!html.contains("à mettre à jour"), "{html}");
    let in_arabic = writer.get_in("/kb", "ar").await?;
    assert!(in_arabic.contains(">للمراجعة<"), "{in_arabic}");
    // L'original republié : la traduction est aussi en retard, les deux comptes sont dits.
    desk.revise(clock, "L’heure (2)").await?;
    desk.submit(clock).await?;
    let mut conn = pool.acquire().await?;
    let seen = (clock, articles::get(&mut conn, clock).await?.revision);
    articles::publish(&mut conn, &can_publish_help_center(&desk.principal()?)?, seen, now()?).await?;
    let html = writer.get("/kb").await?.1;
    assert!(html.contains("1 traduction à mettre à jour"), "{html}");
    Ok(())
}

/// P4-T4a : préparer (D13), publier et clore (D14) un bulletin depuis l'écran ; 404 sans droit.
#[tokio::test]
async fn ac_p4_t4_screen_create_publish_close() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let plain = Agent::new(&pool, "a@example.org", "agent", &[]).await?;
    assert_eq!(plain.get("/kb/bulletins").await?.0, StatusCode::NOT_FOUND);
    let writer = Agent::writer(&pool).await?;
    let publisher = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;

    let sent = [("severity", "3"), ("hours", "24"), ("title-fr", "Écran noir"), ("message-fr", "Nous cherchons.")];
    let (status, _, html) = writer.post("/kb/bulletins", &sent).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Écran noir") && html.contains("Brouillon créé."), "{html}");
    let id: String = sqlx::query_scalar("SELECT id::text FROM bulletins").fetch_one(&pool).await?;

    // Le formulaire tel que le navigateur l'envoie : toutes les langues, puis les trois autres champs.
    let names: Vec<String> = ["fr", "ar", "en", "es", "de", "tr", "ur", "id", "it"]
        .iter()
        .flat_map(|lang| ["title", "message", "workaround"].map(|field| format!("{field}-{lang}")))
        .collect();
    let mut full: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "")).collect();
    full.extend([("severity", "2"), ("hours", "0"), ("symptoms", "son")]);
    full.iter_mut().filter(|(n, _)| n.ends_with("-it")).for_each(|(_, v)| *v = "Guasto");
    assert_eq!(writer.post("/kb/bulletins", &full).await?.0, StatusCode::OK);
    let kept: i64 =
        sqlx::query_scalar("SELECT count(*) FROM bulletin_texts WHERE locale = 'it'").fetch_one(&pool).await?;
    assert_eq!(kept, 1);
    sqlx::query("DELETE FROM bulletin_texts WHERE locale = 'it'").execute(&pool).await?;
    sqlx::query("DELETE FROM bulletins WHERE lasts_hours IS NULL").execute(&pool).await?;

    // Refus : la saisie reste, rien n'est écrit.
    let (status, _, html) =
        writer.post("/kb/bulletins", &[("severity", "3"), ("hours", "24"), ("title-ar", "عطل")]).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("عطل"));

    // D13 sans D14 : ni bouton ni geste.
    let publish = format!("/kb/bulletins/{id}/publish");
    let step = [("expected", "0"), ("phase", "investigating")];
    assert!(!writer.get("/kb/bulletins").await?.1.contains(&publish));
    assert_eq!(writer.post(&publish, &step).await?.0, StatusCode::FORBIDDEN);

    assert_eq!(publisher.post(&publish, &step).await?.0, StatusCode::OK);
    assert_eq!(publisher.post(&publish, &step).await?.0, StatusCode::CONFLICT);
    let close = format!("/kb/bulletins/{id}/resolve");
    assert_eq!(publisher.post(&close, &[("expected", "1")]).await?.0, StatusCode::OK);
    let status: String = sqlx::query_scalar("SELECT status::text FROM bulletins").fetch_one(&pool).await?;
    assert_eq!(status, "resolved");
    Ok(())
}

/// P4-T4a : ce que l'écran montre avant et après la publication, et ce qu'il garde d'une saisie refusée.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p4_t4_screen_shows_texts_phase_and_refusals(pool: PgPool) -> R {
    let publisher = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let (status, html) = publisher.get("/kb/bulletins").await?;
    assert_eq!(status, StatusCode::OK);
    // La langue de l'écran d'abord ; les autres repliées, et ouvertes dès qu'elles portent un texte (P1-T22s, P1-T27).
    let folded = |html: &str| html.split_once(r#"<details class="plus" id="autres-langues""#).map(|p| p.0.to_owned());
    let first = folded(&html).ok_or("repli absent")?;
    for (lang, before) in [("fr", true), ("ar", false), ("en", false), ("es", false), ("it", false)] {
        assert_eq!(first.contains(&format!(r#"name="message-{lang}""#)), before, "{lang} : {html}");
        assert!(html.contains(&format!(r#"name="message-{lang}""#)), "{lang} : {html}");
    }
    // Un bulletin est du texte simple partout où il se lit : le formulaire le dit (P1-T22za).
    assert!(html.contains("s’affichent tels quels"), "{html}");
    let sent = [("severity", "2"), ("hours", "6"), ("title-it", "Guasto")];
    let (_, _, typed) = publisher.post("/kb/bulletins", &sent).await?;
    assert!(
        folded(&typed).is_some_and(|p| p.contains(r#"value="Guasto""#)),
        "une saisie n'est jamais repliée : {typed}"
    );

    // Titre manquant : dit à l'écran, et chaque champ garde sa saisie.
    let sent = [("severity", "2"), ("hours", "6"), ("message-fr", "Sans titre."), ("title-ar", "عطل")];
    let (status, _, html) = publisher.post("/kb/bulletins", &sent).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains(">Sans titre.</textarea>"), "{html}");
    assert!(html.contains(r#"<option value="6" selected>"#) && !html.contains(r#"<option value="24" selected>"#));
    assert!(html.contains(r#"<option value="2" selected>"#) && !html.contains(r#"<option value="1" selected>"#));
    assert!(html.contains(r#"lang="ar" dir="rtl" value="عطل""#), "{html}");

    let sent = [
        ("severity", "2"),
        ("hours", "6"),
        ("title-fr", "Panne"),
        ("message-fr", "Texte français."),
        ("title-ar", "عطل"),
        ("message-ar", "نص عربي"),
    ];
    let (_, _, html) = publisher.post("/kb/bulletins", &sent).await?;
    assert_eq!(html.matches("Texte français.").count(), 1, "{html}");
    assert!(html.contains("Autres langues") && html.contains("نص عربي"), "{html}");
    assert!(html.contains(r#"lang="fr" dir="ltr"><bdi>Panne</bdi></span>"#), "{html}");
    assert!(html.contains(r#"<li class="entree"><span class="article-nom">"#), "les textes l'un sous l'autre : {html}");
    assert!(html.contains(r#"/publish" hx-post"#) && !html.contains(r#"/advance" hx-post"#), "{html}");
    assert!(html.contains("Durée prévue après publication : 6 heures"), "{html}");

    let id: String = sqlx::query_scalar("SELECT id::text FROM bulletins").fetch_one(&pool).await?;
    let uri = format!("/kb/bulletins/{id}/publish");
    let (_, _, html) = publisher.post(&uri, &[("expected", "0"), ("phase", "identified")]).await?;
    assert!(html.contains(r#"<option value="identified" selected>"#), "{html}");
    assert!(!html.contains("Durée prévue après publication : 6 heures"), "{html}");
    assert!(html.contains(r#"/advance" hx-post"#) && !html.contains(r#"/publish" hx-post"#), "{html}");
    let uri = format!("/kb/bulletins/{id}/advance");
    let (status, _, html) = publisher.post(&uri, &[("expected", "1"), ("phase", "monitoring")]).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(
        html.contains("Bulletin mis à jour.") && html.contains(r#"<option value="monitoring" selected>"#),
        "{html}"
    );
    Ok(())
}

/// P4-T4e : corriger un brouillon (D13), puis un bulletin en ligne (D14 en plus) ; un conflit garde la saisie et montre
/// la version en vigueur ; clos, il ne se corrige plus.
#[tokio::test]
async fn ac_p4_t4_screen_corrects_a_bulletin() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let plain = Agent::new(&pool, "a@example.org", "agent", &[]).await?;
    let writer = Agent::writer(&pool).await?;
    let publisher = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let sent = [
        ("severity", "3"),
        ("hours", "6"),
        ("symptoms", "son, image"),
        ("title-fr", "Pane"),
        ("message-fr", "Nous cherchons."),
        ("title-ar", "عطل"),
        ("message-ar", "نبحث"),
        ("workaround-ar", "انتظروا"),
    ];
    writer.post("/kb/bulletins", &sent).await?;
    let id: String = sqlx::query_scalar("SELECT id::text FROM bulletins").fetch_one(&pool).await?;
    let uri = format!("/kb/bulletins/{id}");
    let link = format!(r#"href="{uri}""#);
    let save = format!(r#"action="{uri}""#);

    // Le formulaire porte ce qui est enregistré.
    assert!(writer.get("/kb/bulletins").await?.1.contains(&link));
    let (status, html) = writer.get(&uri).await?;
    assert_eq!(status, StatusCode::OK);
    for kept in [
        r#"value="Pane""#,
        ">Nous cherchons.</textarea>",
        r#"lang="ar" dir="rtl" value="عطل""#,
        ">انتظروا</textarea>",
        r#"<option value="3" selected>"#,
        r#"<option value="6" selected>"#,
        r#"value="son, image""#,
        r#"name="expected" value="0""#,
        save.as_str(),
    ] {
        assert!(html.contains(kept), "{kept} : {html}");
    }
    assert!(!html.contains("moins d’une minute"), "brouillon : rien n'est public");
    assert_eq!(plain.get(&uri).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(writer.get("/kb/bulletins/0190a8f0-0000-7000-8000-0000000000ff").await?.0, StatusCode::NOT_FOUND);
    assert_eq!(writer.get("/kb/bulletins/x").await?.0, StatusCode::NOT_FOUND);
    assert_eq!(writer.post("/kb/bulletins/x", &[("expected", "0")]).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(writer.post(&uri, &[("severity", "1")]).await?.0, StatusCode::BAD_REQUEST);

    // Refus : la saisie et la révision lue restent.
    let bad = [("expected", "0"), ("severity", "1"), ("hours", "24"), ("message-fr", "Sans titre.")];
    let (status, _, html) = writer.post(&uri, &bad).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains(">Sans titre.</textarea>") && html.contains(r#"name="expected" value="0""#), "{html}");
    assert!(!html.contains("Version enregistrée"), "{html}");

    // Corrigé ; la langue vidée est retirée.
    let good = [
        ("expected", "0"),
        ("severity", "1"),
        ("hours", "24"),
        ("title-fr", "Panne"),
        ("message-fr", "Nous cherchons."),
    ];
    let (status, _, html) = writer.post(&uri, &good).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Bulletin corrigé.") && html.contains(r#"name="expected" value="1""#), "{html}");
    assert!(html.contains(r#"value="Panne""#) && !html.contains("عطل"), "{html}");

    // Conflit : ma saisie reste, l'autre version est montrée, et je peux enregistrer en connaissance de cause.
    let mine = [
        ("expected", "0"),
        ("severity", "4"),
        ("hours", "24"),
        ("symptoms", "gel"),
        ("title-fr", "Ma version"),
        ("message-fr", "Mon texte."),
    ];
    let (status, _, html) = writer.post(&uri, &mine).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains(r#"value="Ma version""#) && html.contains("Version enregistrée"), "{html}");
    assert!(html.contains("<strong>Panne</strong>") && html.contains(r#"name="expected" value="1""#), "{html}");

    assert!(html.contains("Durée prévue après publication : 1 jour"), "la durée enregistrée se compare aussi : {html}");
    let again: Vec<_> = mine.iter().map(|&(n, v)| if n == "expected" { (n, "1") } else { (n, v) }).collect();
    assert_eq!(writer.post(&uri, &again).await?.0, StatusCode::OK);
    let title: String = sqlx::query_scalar("SELECT title FROM bulletin_texts").fetch_one(&pool).await?;
    assert_eq!(title, "Ma version");

    // En ligne : D13 seul lit, sans bouton ; D14 corrige, prévenu que le public le voit.
    let step = [("expected", "2"), ("phase", "investigating")];
    assert_eq!(publisher.post(&format!("{uri}/publish"), &step).await?.0, StatusCode::OK);
    assert!(!writer.get("/kb/bulletins").await?.1.contains(&link));
    let html = writer.get(&uri).await?.1;
    assert!(!html.contains(&save) && html.contains("ne pouvez pas le corriger"), "{html}");
    // Publié pendant qu'il écrivait : rien ne passe, la raison est dite, la saisie se copie.
    let (status, _, html) = writer.post(&uri, &again).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    for said in ["Pas enregistré. Votre saisie", "ne pouvez pas le corriger", "Mon texte.", "Gravité 4 sur 4", "gel"]
    {
        assert!(html.contains(said), "{said} : {html}");
    }
    let live = [
        ("expected", "3"),
        ("severity", "2"),
        ("hours", "24"),
        ("title-fr", "Panne du son"),
        ("message-fr", "Trouvé."),
    ];
    let (status, _, html) = writer.post(&uri, &live).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(html.contains("Panne du son"), "la saisie refusée se relit encore : {html}");
    assert!(publisher.get("/kb/bulletins").await?.1.contains(&link));
    let html = publisher.get(&uri).await?.1;
    assert!(html.contains("moins d’une minute") && !html.contains(r#"<select name="hours""#), "{html}");
    let (status, _, html) = publisher.post(&uri, &live).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    let title: String = sqlx::query_scalar("SELECT title FROM bulletin_texts").fetch_one(&pool).await?;
    assert_eq!(title, "Panne du son");

    // Clos : plus de correction, et la page le dit.
    assert_eq!(publisher.post(&format!("{uri}/resolve"), &[("expected", "4")]).await?.0, StatusCode::OK);
    assert!(!publisher.get("/kb/bulletins").await?.1.contains(&link));
    let late = [("expected", "5"), ("severity", "2"), ("hours", "24"), ("title-fr", "Tard"), ("message-fr", "Tard.")];
    let (status, _, html) = publisher.post(&uri, &late).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(!html.contains(&save) && html.contains("ne se corrige plus") && html.contains("Tard."), "{html}");
    // Une saisie incomplète aussi : la page dit pourquoi elle n'a plus de bouton.
    let (status, _, html) = publisher.post(&uri, &[("expected", "5"), ("message-fr", "Tard.")]).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("ne se corrige plus") && html.contains("Pas enregistré."), "{html}");
    Ok(())
}

/// P4-T4f : les produits d'un bulletin se cochent à la création et à la correction, et l'équipe les lit ; un produit retiré
/// reste s'il y était, sinon il est refusé et la saisie reste.
#[tokio::test]
async fn ac_p4_t4_screen_chooses_products() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let writer = Agent::writer(&pool).await?;
    let (_, html) = writer.get("/kb/bulletins").await?;
    assert!(!html.contains(r#"name="product""#), "catalogue vide : rien à cocher");

    let [clock, screen, old] = ["1", "2", "3"].map(|n| format!("0190a8f0-0000-7000-8000-0000000000e{n}"));
    sqlx::query(
        "INSERT INTO catalogue_items (id, kind, slug, label_fr, label_ar, label_en, position, retired) VALUES
           ($1::uuid, 'product', 'horloge', 'Horloge & co', 'ساعة', 'Clock', 2, false),
           ($2::uuid, 'product', 'ecran', 'Écran', 'شاشة', 'Screen', 1, false),
           ($3::uuid, 'product', 'ancien', 'Ancien', 'قديم', 'Old', 3, true),
           (uuidv7(), 'theme', 'panne', 'Thème panne', 'عطل', 'Outage', 1, false)",
    )
    .bind(&clock)
    .bind(&screen)
    .bind(&old)
    .execute(&pool)
    .await?;
    let ticked = |id: &str| format!(r#"name="product" value="{id}" checked"#);
    let offered = |id: &str| format!(r#"name="product" value="{id}""#);
    let (_, html) = writer.get("/kb/bulletins").await?;
    assert!(html.contains(&offered(&clock)) && html.contains(&offered(&screen)), "{html}");
    assert!(!html.contains(&offered(&old)) && !html.contains("Thème panne"), "{html}");
    assert!(!html.contains(&ticked(&clock)) && !html.contains("Produits concernés :"), "{html}");

    // Le formulaire entier, tel que le navigateur l'envoie : les cases viennent après tous les autres champs.
    let names: Vec<String> = ["fr", "ar", "en", "es", "de", "tr", "nl", "pt", "it"]
        .iter()
        .flat_map(|lang| ["title", "message", "workaround"].map(|field| format!("{field}-{lang}")))
        .collect();
    let mut sent: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "")).collect();
    sent.iter_mut().filter(|(n, _)| *n == "title-fr" || *n == "message-fr").for_each(|(_, v)| *v = "Panne");
    sent.extend([("severity", "2"), ("hours", "24"), ("symptoms", "")]);
    // Autant de cases qu'un grand catalogue : la dernière est lue aussi.
    sent.extend([("product", clock.as_str()); 40]);
    sent.push(("product", &screen));
    let (status, _, html) = writer.post("/kb/bulletins", &sent).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    let line = "Produits concernés : <bdi>Écran</bdi>, <bdi>Horloge &#38; co</bdi>";
    assert!(html.contains(line), "dans l'ordre du catalogue : {html}");
    assert!(!html.contains(&ticked(&clock)), "le formulaire repart vide : {html}");

    // La correction porte les produits enregistrés, même celui qui a été retiré depuis.
    sqlx::query("UPDATE catalogue_items SET retired = true WHERE slug = 'ecran'").execute(&pool).await?;
    let id: String = sqlx::query_scalar("SELECT id::text FROM bulletins").fetch_one(&pool).await?;
    let uri = format!("/kb/bulletins/{id}");
    let (_, html) = writer.get(&uri).await?;
    assert!(html.contains(&ticked(&clock)) && html.contains(&ticked(&screen)), "{html}");
    assert_eq!(html.matches("(retiré)").count(), 1, "{html}");
    let base = [("severity", "2"), ("hours", "24"), ("title-fr", "Panne"), ("message-fr", "Panne")];
    let with = |expected: &'static str, products: &[&str]| -> Vec<(&str, String)> {
        let base = base.iter().map(|&(n, v)| (n, v.to_owned()));
        let products = products.iter().map(|id| ("product", (*id).to_owned()));
        std::iter::once(("expected", expected.to_owned())).chain(base).chain(products).collect()
    };
    let post = async |fields: Vec<(&str, String)>| {
        let fields: Vec<(&str, &str)> = fields.iter().map(|(n, v)| (*n, v.as_str())).collect();
        writer.post(&uri, &fields).await
    };
    let (status, _, html) = post(with("0", &[&screen])).await?;
    assert_eq!(status, StatusCode::OK, "retiré mais déjà là : gardé. {html}");
    assert!(html.contains(&ticked(&screen)) && !html.contains(&ticked(&clock)), "{html}");

    // Un produit retiré qui n'y était pas, ou un identifiant illisible : refusé, la saisie reste cochée.
    for bad in [old.as_str(), "x"] {
        let (status, _, html) = post(with("1", &[&clock, bad])).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
        assert!(html.contains("n’est plus au catalogue") && html.contains(&ticked(&clock)), "{html}");
        assert!(!html.contains(&ticked(&screen)), "décoché par la personne : {html}");
        assert_eq!(html.contains(&ticked(&old)), bad == old, "{html}");
    }

    // Conflit : les produits enregistrés sont montrés face à la saisie. Puis plus aucun produit.
    let (status, _, html) = post(with("0", &[&clock])).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains("Produits concernés : <bdi>Écran</bdi>") && html.contains(&ticked(&clock)), "{html}");
    let (status, _, html) = post(with("1", &[])).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(!html.contains(&ticked(&screen)) && !html.contains(&offered(&screen)), "{html}");
    assert!(!html.contains("Produits concernés : aucun"), "{html}");
    let (status, _, html) = post(with("1", &[&clock])).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains("Produits concernés : aucun"), "l'écart est dit : {html}");

    // Clos par ailleurs : la saisie se copie encore, produits compris.
    sqlx::query("UPDATE bulletins SET status = 'resolved', published_at = now(), resolved_at = now()")
        .execute(&pool)
        .await?;
    let (_, _, html) = post(with("2", &[&clock])).await?;
    assert!(html.contains("Produits concernés : <bdi>Horloge &#38; co</bdi>"), "{html}");

    // Catalogue abîmé : la liste s'ouvre encore ; la correction s'arrête, sinon elle effacerait les produits.
    sqlx::query("ALTER TABLE catalogue_items DROP CONSTRAINT catalogue_items_label_fr_check").execute(&pool).await?;
    sqlx::query("UPDATE catalogue_items SET label_fr = '' WHERE slug = 'panne'").execute(&pool).await?;
    assert_eq!(writer.get("/kb/bulletins").await?.0, StatusCode::OK);
    assert_eq!(writer.get(&uri).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}

/// Droit d'écrire retiré pendant l'envoi : rien d'écrit, et le refus parle d'écrire, pas de publier (AC-RBAC-6-4).
#[tokio::test]
async fn ac_p2_t39_writing_refused_says_which_right_is_lost() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let writer = Agent::writer(&pool).await?;
    let desk = Desk { pool: &pool, who: writer.id };
    let shelf = collection(&pool, "debuter", r#"{"fr": "Débuter"}"#).await?;
    let (id, revision) = written(&desk, &writer, shelf, "a", "Texte").await?;
    let said = "vous n'avez plus le droit de modifier le centre d'aide".replace('\'', "&#39;");
    let bulletin = [("severity", "3"), ("hours", "24"), ("title-fr", "Écran noir"), ("message-fr", "Nous cherchons.")];
    let removal = lost(&pool).await?;
    let (sent, committed) = tokio::join!(writer.post("/kb/bulletins", &bulletin), release(&pool, removal));
    committed?;
    let (code, _, html) = sent?;
    assert_eq!(code, StatusCode::FORBIDDEN);
    assert!(html.contains(&said) && html.contains("Écran noir"), "{html}");

    sqlx::query("UPDATE agents SET role = 'agent'").execute(&pool).await?;
    let removal = lost(&pool).await?;
    let (sent, committed) =
        tokio::join!(writer.step(id, "submit", (revision, "Titre", "Texte"), false), release(&pool, removal));
    committed?;
    let (code, _, html) = sent?;
    assert_eq!(code, StatusCode::FORBIDDEN);
    assert!(html.contains(&said), "{html}");
    assert_eq!(status(&pool, id).await?.0, "draft");
    // Un geste public, lui, parle de publier.
    sqlx::query("UPDATE agents SET role = 'agent'").execute(&pool).await?;
    let (code, _, html) = writer.step(id, "publish", (revision, "Titre", "Texte"), true).await?;
    assert_eq!(code, StatusCode::FORBIDDEN);
    assert!(html.contains("pas le droit de publier") && !html.contains(&said), "{html}");
    let bulletins: i64 = sqlx::query_scalar("SELECT count(*) FROM bulletins").fetch_one(&pool).await?;
    assert_eq!(bulletins, 0);
    Ok(())
}

/// Un retrait de rôle en cours, pas encore validé.
async fn lost(pool: &PgPool) -> R<sqlx::Transaction<'static, sqlx::Postgres>> {
    let mut removal = pool.begin().await?;
    sqlx::query("UPDATE agents SET role = 'viewer'").execute(&mut *removal).await?;
    Ok(removal)
}

/// Valide `removal` quand le geste l'attend, et pas avant : la base montre l'attente.
async fn release(pool: &PgPool, removal: sqlx::Transaction<'static, sqlx::Postgres>) -> R {
    testkit::db::wait_for_locks(pool, 1).await?;
    Ok(removal.commit().await?)
}
