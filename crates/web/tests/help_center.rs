//! P4-T1f1 : éditeur du centre d'aide (`/kb`) : liste et nouvel article. Données inventées, `example.*`.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::article::{ArticleBody, ArticleSlug, ArticleText, ArticleTitle, ArticleVersion, EditStep, PublishStep};
use domain::authz::{can_edit_help_center, can_publish_help_center};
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
const NOBODY: &str = "00000000-0000-0000-0000-000000000000";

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

/// Code, `HX-Redirect`, corps.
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
        let to = res.headers().get("HX-Redirect").and_then(|v| v.to_str().ok()).map(str::to_owned);
        Ok((status, to, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
    }

    async fn get(&self, uri: &str) -> R<(StatusCode, String)> {
        let (status, _, html) = self.send(Request::get(uri), Body::empty()).await?;
        Ok((status, html))
    }

    async fn get_in(&self, uri: &str, lang: &str) -> R<String> {
        Ok(self.send(Request::get(uri).header(header::ACCEPT_LANGUAGE, lang), Body::empty()).await?.2)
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
        for page in ["/kb", "/kb/new"] {
            assert_eq!(other.get(page).await?.0, StatusCode::NOT_FOUND, "{role} {page}");
        }
        for page in ["/kb/new", "/kb/collections"] {
            assert_eq!(other.post(page, &[("body", "x"), ("lang", "fr")]).await?.0, StatusCode::NOT_FOUND, "{page}");
        }
    }
    // Base illisible : 500, jamais une liste vide.
    sqlx::query("ALTER TABLE articles RENAME TO articles_hors_service").execute(&pool).await?;
    assert_eq!(writer.get("/kb").await?.0, StatusCode::INTERNAL_SERVER_ERROR);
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
    assert!(row.contains("Français") && row.contains("Arabe"), "une ligne par article : {row}");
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
    assert!(line(&writer.get("/kb").await?.1, "Changer l’heure (2)")?.contains(">En relecture<"));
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
    Ok(())
}

/// Aucun article sans collection : c'est dit, et qui peut publier (D14) en crée une sur place.
#[tokio::test]
async fn ac_p4_t1f_first_collection() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let writer = Agent::writer(&pool).await?;
    let html = writer.get("/kb/new").await?.1;
    assert!(html.contains("Aucune collection") && html.contains("Demandez à une personne"), "{html}");
    assert!(!html.contains(r#"hx-post="/kb/new""#) && !html.contains(r#"hx-post="/kb/collections""#), "{html}");
    let sent = [("title", "Débuter"), ("slug", "debuter")];
    assert_eq!(writer.post("/kb/collections", &sent).await?.0, StatusCode::FORBIDDEN);

    let publisher = Agent::new(&pool, "p@example.org", "agent", &["kb_edit", "kb_publish"]).await?;
    let html = publisher.get("/kb/new").await?.1;
    assert!(html.contains(r#"hx-post="/kb/collections""#) && !html.contains("Demandez à une personne"), "{html}");
    for (title, slug, message) in
        [("", "debuter", "Titre en français : "), ("Débuter", "Dé buter", "Adresse de la collection : ")]
    {
        let (code, _, html) = publisher.post("/kb/collections", &[("title", title), ("slug", slug)]).await?;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(html.contains(message), "{message} absent : {html}");
        assert!(
            html.contains(&format!(r#"value="{title}""#)) && html.contains(&format!(r#"value="{slug}""#)),
            "{html}"
        );
    }
    let (code, to, _) = publisher.post("/kb/collections", &sent).await?;
    assert_eq!((code, to.as_deref()), (StatusCode::OK, Some("/kb/new")));
    assert_eq!(publisher.post("/kb/collections", &sent).await?.0, StatusCode::CONFLICT, "adresse déjà prise");
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT slug, titles::text FROM kb_collections").fetch_all(&pool).await?;
    assert_eq!(rows, [("debuter".to_owned(), r#"{"fr": "Débuter"}"#.to_owned())]);
    let html = writer.get("/kb/new").await?.1;
    assert!(html.contains(r#"hx-post="/kb/new""#) && html.contains("Débuter</option>"), "{html}");
    assert!(!html.contains("Aucune collection"), "{html}");
    let long = publisher.post("/kb/collections", &[("title", &"x".repeat(5_000)), ("slug", "a")]).await?;
    assert_eq!(long.0, StatusCode::PAYLOAD_TOO_LARGE);
    Ok(())
}

/// Créer ramène à la liste ; un refus dit quel champ et pourquoi, et rend toute la saisie.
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
        (with("collection", ""), "Collection : choisissez"),
        (with("lang", ""), "Langue : choisissez"),
        (with("lang", "ja"), "Langue : choisissez"),
        (with("slug", "À l'heure"), "Adresse de la page : minuscules"),
        (with("title", marks), "Titre : de 1 à 150"),
        (with("body", " \n"), "Texte : écrivez"),
        (with("body", "a\u{202E}b"), "Texte : caractère invisible"),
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
            html.contains(r#"<textarea name="body" required rows="18" lang="ar" dir="rtl""#),
            sent[1].1 == "ar",
            "{html}"
        );
    }
    let unknown = writer.post("/kb/new", &with("collection", NOBODY)).await?;
    assert_eq!(unknown.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(unknown.2.contains("Collection : choisissez"), "{}", unknown.2);
    let (code, to, _) = writer.post("/kb/new", &good).await?;
    assert_eq!((code, to), (StatusCode::OK, Some("/kb".to_owned())));
    let written: (String, String) = sqlx::query_as("SELECT title, body_md FROM articles").fetch_one(&pool).await?;
    assert_eq!(written, ("الساعة".to_owned(), "# نص\n\nx".to_owned()));
    assert!(line(&writer.get("/kb").await?.1, "الساعة")?.contains(">Brouillon<"));
    let (code, _, html) = writer.post("/kb/new", &good).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("Adresse de la page : un autre article"), "{html}");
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
