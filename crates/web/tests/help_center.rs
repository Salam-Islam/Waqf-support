//! P4-T1f1 : éditeur du centre d'aide (`/kb`) : liste, nouvel article, écriture, aperçu. Données inventées, `example.*`.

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

/// Titre, texte, révision et source citée en base.
async fn stored(pool: &PgPool, id: ArticleId) -> R<(String, String, i64, Option<i32>)> {
    let sql = "SELECT title, body_md, revision, source_version FROM articles WHERE id = $1::uuid";
    Ok(sqlx::query_as(sql).bind(id.as_uuid().to_string()).fetch_one(pool).await?)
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
        for page in ["/kb/new", "/kb/collections", "/kb/preview", &format!("/kb/{NOBODY}")] {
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

    // Une collection illisible : ses articles sont comptés aussi, et s'ouvrent encore.
    sqlx::query("UPDATE kb_collections SET titles = '{\"fr\": \"\"}' WHERE slug = 'debuter'").execute(&pool).await?;
    let (code, html) = writer.get("/kb").await?;
    assert_eq!(code, StatusCode::OK);
    assert!(html.contains("3 articles illisibles") && !html.contains("Changer l’heure (2)"), "{html}");
    assert_eq!(writer.get(&page_of(clock)).await?.0, StatusCode::OK);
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
    for (title, slug, message) in [
        ("", "debuter", "Titre en français :</strong> "),
        ("Débuter", "Dé buter", "Adresse de la collection :</strong> "),
    ] {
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
    let (code, _, html) = publisher.post("/kb/collections", &sent).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    let taken = r#"data-invalid="kb-collection-slug" tabindex="-1" autofocus><strong>Adresse de la collection :</strong> un autre article"#;
    assert!(html.contains(taken), "{html}");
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
        html.contains("article est archivé") && !html.contains(r#"id="kb-message""#) && html.contains("Neuf.</div>"),
        "{html}"
    );
    assert!(!html.contains("<textarea") && !html.contains(r#"hx-post="/kb/"#), "{html}");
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
