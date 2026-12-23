//! P1-T12c2 : page d'une réponse (`/responses/{id}`) : la lire, la modifier, la traduire. Données inventées, domaines example.*.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::Timestamp;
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
        allowed_links: domain::response::AllowedLinks::parse(&["example.org/aide"])?,
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    };
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router(settings, pool.clone(), clock)?)
}

/// Session d'un agent de rôle `role` : cookie de session et de CSRF, jeton CSRF.
struct Agent {
    cookies: String,
    token: String,
}

async fn signed_in(app: &Router, pool: &PgPool, email: &str, role: &str) -> R<Agent> {
    let id: String = sqlx::query_scalar(
        "WITH a AS (INSERT INTO agents (email, display_name, role)
                    VALUES ($1, 'Aïcha', (CASE WHEN $2::text = 'kb_editor' THEN 'agent' ELSE $2::text END)::agent_role)
                    RETURNING id),
              -- Ancien rôle `kb_editor` : un agent avec ses quatre droits en plus (migration 0050).
              g AS (INSERT INTO agent_grants (agent_id, grant_name, granted_at)
                    SELECT a.id, n::agent_grant, now()
                    FROM a, unnest(ARRAY['bot_edit', 'bot_publish', 'kb_edit', 'kb_publish']) AS n
                    WHERE $2::text = 'kb_editor')
         SELECT id::text FROM a",
    )
    .bind(email)
    .bind(role)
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
    Ok(Agent { cookies: format!("{csrf}; {session}"), token })
}

async fn get(app: &Router, uri: &str, who: &Agent) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(Request::get(uri).header(header::COOKIE, &who.cookies).body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// POST tel que l'envoie htmx, avec ou sans jeton CSRF ; renvoie le code, l'en-tête `Location` et le corps.
async fn post(app: &Router, uri: &str, who: &Agent, form: &str, csrf: bool) -> R<(StatusCode, Option<String>, String)> {
    let mut req = Request::post(uri)
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8");
    if csrf {
        req = req.header("HX-CSRF", &who.token);
    }
    let res = app.clone().oneshot(req.body(Body::from(form.to_owned()))?).await?;
    let status = res.status();
    let location = res.headers().get("HX-Redirect").and_then(|v| v.to_str().ok()).map(str::to_owned);
    Ok((status, location, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

fn form(pairs: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new()).extend_pairs(pairs).finish()
}

async fn create(app: &Router, who: &Agent, title: &str, scope: &str) -> R<()> {
    let sent = form(&[("title", title), ("scope", scope), ("body", "Voir [l'aide](https://example.org/aide/heure).")]);
    assert_eq!(post(app, "/responses", who, &sent, true).await?.0, StatusCode::OK);
    Ok(())
}

async fn id_of(pool: &PgPool, title: &str) -> R<String> {
    Ok(sqlx::query_scalar("SELECT id::text FROM responses WHERE title = $1").bind(title).fetch_one(pool).await?)
}

async fn revisions(pool: &PgPool, id: &str) -> R<Vec<(String, i32, String, Option<i32>)>> {
    Ok(sqlx::query_as(
        "SELECT lang, revision, body, coalesce(origin_revision, source_fr_revision) FROM response_revisions WHERE response_id = $1::uuid ORDER BY lang, revision",
    )
    .bind(id)
    .fetch_all(pool)
    .await?)
}

/// Réponse « Adhan » écrite d'abord en arabe (ADR 0022) : arabe 1, français qui traduit l'arabe 1, puis arabe 2.
async fn arabic_original(pool: &PgPool) -> R<String> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO responses (title, scope, owner_id, verified_at, created_at, source_lang)
         SELECT 'Adhan', 'public', id, now(), now(), 'ar' FROM agents ORDER BY created_at LIMIT 1 RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, origin_lang, origin_revision, author_id, created_at)
         SELECT $1::uuid, v.lang, v.revision, v.body, v.source_lang, v.source_revision, r.owner_id, now()
         FROM responses r, (VALUES ('ar', 1, 'الأذان.', NULL, NULL::int), ('fr', 1, 'L''adhan.', 'ar', 1),
                                 ('ar', 2, 'الأذان في وقته.', NULL, NULL)) AS v(lang, revision, body, source_lang, source_revision)
         WHERE r.id = $1::uuid",
    )
    .bind(&id)
    .execute(pool)
    .await?;
    Ok(id)
}

fn revise(lang: &str, expected: &str, source: &str, body: &str) -> String {
    form(&[("lang", lang), ("expected", expected), ("source", source), ("body", body), ("email", "")])
}

#[tokio::test]
async fn ac_p1_t12_response_page_shows_languages() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "b@example.org", "agent").await?;
    create(&app, &agent, "Changer l'heure", "agents").await?;
    let id = id_of(&pool, "Changer l'heure").await?;
    let page = format!("/responses/{id}");
    assert!(
        get(&app, "/responses", &agent).await?.1.contains(&format!(r#"href="{page}""#)),
        "la liste mène à la réponse"
    );
    let (code, html) = get(&app, &page, &agent).await?;
    assert_eq!(code, StatusCode::OK);
    for expected in [
        "<h1><bdi>Changer l&#39;heure</bdi></h1>",
        "Voir [l&#39;aide](https://example.org/aide/heure).</textarea>",
        r#"lang="ar""#,
        r#"name="lang" value="en""#,
        r#"href="/responses""#,
    ] {
        assert!(html.contains(expected), "{expected} absent : {html}");
    }
    assert!(html.contains(r#"rows="5" lang="fr" dir="auto">Voir [l&#39;aide]"#), "le français à sa place : {html}");
    assert!(html.contains(r#"rows="5" lang="ar" dir="rtl"></textarea>"#), "l'arabe n'a pas encore de texte : {html}");
    // Une autre langue déjà écrite a sa propre section, une seule fois, après les trois premières.
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, source_fr_revision, author_id, created_at)
         SELECT id, 'de', 1, 'Deutsch', 1, owner_id, now() FROM responses",
    )
    .execute(&pool)
    .await?;
    let html = get(&app, &page, &agent).await?.1;
    let count = |needle: &str| html.matches(needle).count();
    // Un formulaire de texte par langue ; l'allemand, traduction à jour, porte aussi « Faire de cette langue l'original ».
    assert_eq!((count(r#"name="lang" value="fr""#), count(r#"name="lang" value="de""#)), (1, 2), "{html}");
    assert!(html.contains(">Deutsch</textarea>") && html.find("value=\"en\"") < html.find("value=\"de\""), "{html}");
    for missing in ["/responses/00000000-0000-7000-8000-000000000000", "/responses/pas-un-id"] {
        assert_eq!(get(&app, missing, &agent).await?.0, StatusCode::NOT_FOUND, "{missing}");
    }
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    assert_eq!(get(&app, &page, &viewer).await?.0, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t12_response_revise_and_translate() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "b@example.org", "agent").await?;
    create(&app, &agent, "Changer l'heure", "agents").await?;
    let id = id_of(&pool, "Changer l'heure").await?;
    let target = format!("/responses/{id}/revise");
    let (code, location, _) = post(&app, &target, &agent, &revise("fr", "1", "", "Texte revu"), true).await?;
    assert_eq!((code, location), (StatusCode::OK, Some(format!("/responses/{id}"))));
    // Une deuxième personne partie de la révision 1 : refus, sa saisie reste à l'écran.
    let (code, _, html) = post(&app, &target, &agent, &revise("fr", "1", "", "Autre texte"), true).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains(r#"role="alert""#) && html.contains(">Autre texte</textarea>"), "{html}");
    assert!(html.contains("Texte revu"), "le texte en vigueur est montré aussi : {html}");
    let (code, _, html) = post(&app, &target, &agent, &revise("ar", "", "1", "نص قديم"), true).await?;
    assert_eq!(code, StatusCode::CONFLICT, "traduction d'un français périmé");
    assert!(html.contains("l&#39;original a changé entre-temps") && html.contains("نص قديم</textarea>"), "{html}");
    assert_eq!(post(&app, &target, &agent, &revise("xx", "", "2", "x"), true).await?.0, StatusCode::BAD_REQUEST);
    assert_eq!(post(&app, &target, &agent, &revise("ar", "", "2", "نص الرد"), true).await?.0, StatusCode::OK);
    let html = get(&app, &format!("/responses/{id}"), &agent).await?.1;
    assert!(!html.contains("l&#39;original a changé"), "traduction à jour, rien à revoir : {html}");
    assert!(html.contains(r#"lang="ar">العربية</h2>"#) && html.contains("Réservée aux agents"), "{html}");
    assert_eq!(post(&app, &target, &agent, &revise("fr", "2", "", "Encore revu"), true).await?.0, StatusCode::OK);
    let html = get(&app, &format!("/responses/{id}"), &agent).await?.1;
    assert!(html.contains("l&#39;original a changé") && html.contains("(2 → 3)"), "traduction à revoir : {html}");
    let (code, _, html) = post(&app, &target, &agent, &revise("en", "", "3", "Call {{contact.prenom}}"), true).await?;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        html.contains(r#"lang="en" dir="auto">Call {{contact.prenom}}</textarea>"#),
        "saisie dans sa langue : {html}"
    );
    assert_eq!(html.matches(r#"role="alert""#).count(), 1, "{html}");
    assert_eq!(
        revisions(&pool, &id).await?,
        [
            ("ar".to_owned(), 1, "نص الرد".to_owned(), Some(2)),
            ("fr".to_owned(), 1, "Voir [l'aide](lien:1).".to_owned(), None),
            ("fr".to_owned(), 2, "Texte revu".to_owned(), None),
            ("fr".to_owned(), 3, "Encore revu".to_owned(), None),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn ac_p1_t12_response_edit_rights() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let editor = signed_in(&app, &pool, "k@example.org", "kb_editor").await?;
    let agent = signed_in(&app, &pool, "b@example.org", "agent").await?;
    create(&app, &editor, "Publique", "public").await?;
    let id = id_of(&pool, "Publique").await?;
    let target = format!("/responses/{id}/revise");
    let html = get(&app, &format!("/responses/{id}"), &agent).await?.1;
    assert!(!html.contains(r#"name="body""#), "l'agent lit sans formulaire : {html}");
    assert!(html.contains("Publique") && !html.contains("Archivée"), "{html}");
    let (code, _, html) = post(&app, &target, &agent, &revise("fr", "1", "", "Ma saisie"), true).await?;
    assert_eq!(code, StatusCode::FORBIDDEN);
    assert!(html.contains("seuls les rédacteurs") && html.contains("Ma saisie"), "message et saisie : {html}");
    assert!(!html.contains("Texte : seuls"), "pas de nom de champ devant : {html}");
    assert_eq!(post(&app, &target, &editor, &revise("fr", "1", "", "x"), false).await?.0, StatusCode::FORBIDDEN);
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    assert_eq!(post(&app, &target, &viewer, &revise("fr", "1", "", "x"), true).await?.0, StatusCode::NOT_FOUND);
    // La réponse « agents » d'un collègue : lecture seule, écriture refusée.
    let colleague = signed_in(&app, &pool, "c@example.org", "agent").await?;
    create(&app, &colleague, "La sienne", "agents").await?;
    let theirs = id_of(&pool, "La sienne").await?;
    assert!(!get(&app, &format!("/responses/{theirs}"), &agent).await?.1.contains(r#"name="body""#));
    let other = format!("/responses/{theirs}/revise");
    assert_eq!(post(&app, &other, &agent, &revise("fr", "1", "", "x"), true).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(revisions(&pool, &theirs).await?.len(), 1);
    assert!(get(&app, &format!("/responses/{id}"), &editor).await?.1.contains(r#"name="body""#));
    sqlx::query("UPDATE responses SET archived_at = now() WHERE id = $1::uuid").bind(&id).execute(&pool).await?;
    let (code, _, html) = post(&app, &target, &editor, &revise("fr", "1", "", "x"), true).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("archivée") && html.contains(r#"<span class="badge">Archivée</span>"#), "{html}");
    assert_eq!(revisions(&pool, &id).await?.len(), 1);
    Ok(())
}

/// ADR 0022 : la page suit la langue d'origine de la réponse. L'original n'envoie aucune source ; une traduction, même
/// française, cite la dernière révision de l'original et est « à revoir » quand il a changé.
#[tokio::test]
async fn ac_p1_t21_edit_page_follows_origin() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let editor = signed_in(&app, &pool, "karim@example.org", "kb_editor").await?;
    let id = arabic_original(&pool).await?;
    let page = format!("/responses/{id}");
    let html = get(&app, &page, &editor).await?.1;
    let (ar, fr) = (section_of(&html, "ar")?, section_of(&html, "fr")?);
    assert!(!ar.contains(r#"name="source""#), "l'original ne cite rien : {ar}");
    assert!(ar.contains(">Original</"), "l'original est nommé : {ar}");
    assert!(!fr.contains(">Original</"), "{fr}");
    assert!(fr.contains(r#"name="source" value="2""#), "le français cite l'arabe 2 : {fr}");
    assert!(fr.contains("(1 → 2)"), "le français est à revoir : {fr}");
    assert!(!ar.contains("(1 → 2)") && !ar.contains("badge-warn"), "{ar}");
    let sent = revise("fr", "1", "2", "L'adhan à l'heure.");
    assert_eq!(post(&app, &format!("{page}/revise"), &editor, &sent, true).await?.0, StatusCode::OK);
    let rows = revisions(&pool, &id).await?;
    assert_eq!(rows.last().map(|r| (r.0.as_str(), r.1, r.3)), Some(("fr", 2, Some(2))));
    assert!(!section_of(&get(&app, &page, &editor).await?.1, "fr")?.contains("badge-warn"));
    // Une traduction sans source (écrite par la version précédente pendant un retour arrière) est à revoir, comme dans
    // la liste ; l'original ne l'est jamais.
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, author_id, created_at)
         SELECT id, 'en', 1, 'The adhan.', owner_id, now() FROM responses",
    )
    .execute(&pool)
    .await?;
    // Une traduction d'un autre original que l'actuel (ici, du français 1) est à revoir depuis le début.
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, origin_lang, origin_revision, author_id, created_at)
         SELECT id, 'de', 1, 'Der Adhan.', 'fr', 1, owner_id, now() FROM responses",
    )
    .execute(&pool)
    .await?;
    let html = get(&app, &page, &editor).await?.1;
    assert!(section_of(&html, "en")?.contains("(0 → 2)"), "{html}");
    assert!(section_of(&html, "de")?.contains("(0 → 2)"), "{html}");
    assert!(!section_of(&html, "ar")?.contains("badge-warn"), "{html}");
    Ok(())
}

fn section_of(html: &str, code: &str) -> R<String> {
    let start = html.find(&format!(r#"aria-labelledby="lang-{code}""#)).ok_or("section")?;
    let rest = html.get(start..).ok_or("section")?;
    Ok(rest.get(..rest.find("</section>").ok_or("fin")?).ok_or("section")?.to_owned())
}

fn gesture(lang: &str, expected: &str, source: &str, part: &str, at: &str, action: &str, text: &str) -> String {
    form(&[
        ("lang", lang),
        ("expected", expected),
        ("source", source),
        ("part", part),
        ("at", at),
        ("action", action),
        ("text", text),
    ])
}

/// P1-T21f4 (écran 10, ADR 0022 point 6) : la fiche montre chaque passage d'une traduction face à l'original avec son
/// état ; valider ou écrire un passage ne change que lui ; refus d'une lecture périmée, d'un passage de deux paragraphes,
/// d'un geste mal formé ; seul qui peut modifier la réponse voit et fait les gestes.
#[tokio::test]
async fn ac_p1_t21_passage_gestures_on_response_page() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "b@example.org", "agent").await?;
    create(&app, &agent, "Changer l'heure", "agents").await?;
    let id = id_of(&pool, "Changer l'heure").await?;
    let (page, target) = (format!("/responses/{id}"), format!("/responses/{id}/passage"));
    let revise_to = format!("/responses/{id}/revise");
    for sent in [
        revise("fr", "1", "", "Bonjour.\n\nOuvrez les réglages."),
        revise("ar", "", "2", "مرحبا.\n\nافتحوا الإعدادات."),
        revise("fr", "2", "", "Bonjour !\n\nOuvrez les réglages.\n\nMerci."),
    ] {
        assert_eq!(post(&app, &revise_to, &agent, &sent, true).await?.0, StatusCode::OK);
    }
    let html = get(&app, &page, &agent).await?.1;
    let ar = section_of(&html, "ar")?;
    for expected in [
        r#"class="passage passage-review""#,
        r#"class="passage passage-ok""#,
        r#"class="passage passage-translate""#,
        "L&#39;original disait :",
        r#"<span lang="fr" dir="auto">Bonjour.</span>"#,
        r#"name="action" value="validate""#,
    ] {
        assert!(ar.contains(expected), "{expected} absent : {ar}");
    }
    assert!(!section_of(&html, "fr")?.contains("passage-"), "l'original n'a pas de passages à revoir : {html}");
    // Valider le premier passage : même texte, nouvelle révision, seul ce passage change de source.
    let validate = gesture("ar", "1", "3", "common", "0", "validate", "");
    let (code, location, _) = post(&app, &target, &agent, &validate, true).await?;
    assert_eq!((code, location), (StatusCode::OK, Some(format!("/responses/{id}"))));
    let sources: (String, Vec<String>, Vec<String>) = sqlx::query_as(
        "SELECT body, body_sources, email_sources FROM response_revisions WHERE lang = 'ar' AND revision = 2",
    )
    .fetch_one(&pool)
    .await?;
    let expected =
        ("مرحبا.\n\nافتحوا الإعدادات.".to_owned(), vec!["Bonjour !".to_owned(), "Ouvrez les réglages.".to_owned()]);
    assert_eq!((sources.0, sources.1, sources.2.len()), (expected.0, expected.1, 0));
    // Encore un passage à traduire : à revoir, sans numéros de révision égaux qui ne diraient rien.
    let ar = section_of(&get(&app, &page, &agent).await?.1, "ar")?;
    assert!(ar.contains("badge-warn") && !ar.contains("(3 → 3)") && !ar.contains("passage-review"), "{ar}");
    assert!(ar.contains("des passages restent") && ar.contains(r#"aria-describedby="passage-ar-common-2""#), "{ar}");
    // Même geste sur la révision lue avant : refus ; original changé depuis la lecture : refus.
    for (sent, key) in [
        (validate.clone(), "quelqu&#39;un a enregistré"),
        (gesture("ar", "2", "2", "common", "0", "validate", ""), "l&#39;original a changé"),
    ] {
        let (code, _, html) = post(&app, &target, &agent, &sent, true).await?;
        assert_eq!(code, StatusCode::CONFLICT);
        assert!(html.contains(r#"role="alert""#) && html.contains(key), "{key} : {html}");
    }
    // Deux paragraphes pour un passage : refus avec le message ; rien n'est écrit.
    let two = gesture("ar", "2", "3", "common", "2", "write", "شكرا.\n\nمع السلامة.");
    let (code, _, html) = post(&app, &target, &agent, &two, true).await?;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("un seul paragraphe"), "{html}");
    // Gestes mal formés : refus sans écrire.
    for sent in [
        gesture("ar", "2", "3", "common", "0", "effacer", ""),
        gesture("ar", "2", "3", "sujet", "0", "validate", ""),
        gesture("ar", "2", "3", "common", "9", "validate", ""),
        gesture("ar", "2", "3", "common", "2", "validate", ""),
        gesture("ar", "2", "3", "common", "x", "validate", ""),
        gesture("ar", "", "3", "common", "0", "validate", ""),
        gesture("xx", "2", "3", "common", "0", "validate", ""),
        gesture("fr", "3", "3", "common", "0", "validate", ""),
    ] {
        assert_eq!(post(&app, &target, &agent, &sent, true).await?.0, StatusCode::BAD_REQUEST, "{sent}");
    }
    assert_eq!(post(&app, &target, &agent, &validate, false).await?.0, StatusCode::FORBIDDEN);
    // Traduire le passage nouveau : la langue est validée, plus rien à revoir sur la page.
    let write = gesture("ar", "2", "3", "common", "2", "write", "شكرا.");
    assert_eq!(post(&app, &target, &agent, &write, true).await?.0, StatusCode::OK);
    let body: String = sqlx::query_scalar("SELECT body FROM response_revisions WHERE lang = 'ar' AND revision = 3")
        .fetch_one(&pool)
        .await?;
    assert_eq!(body, "مرحبا.\n\nافتحوا الإعدادات.\n\nشكرا.");
    let ar = section_of(&get(&app, &page, &agent).await?.1, "ar")?;
    assert!(!ar.contains("passage-review") && !ar.contains("passage-translate") && !ar.contains("badge-warn"), "{ar}");
    // Un autre agent voit les passages, sans geste ; il ne peut pas les faire.
    let other = signed_in(&app, &pool, "c@example.org", "agent").await?;
    let fr2 = "Bonjour !\n\nOuvrez l'écran.\n\nMerci.";
    assert_eq!(post(&app, &revise_to, &agent, &revise("fr", "3", "", fr2), true).await?.0, StatusCode::OK);
    let ar = section_of(&get(&app, &page, &other).await?.1, "ar")?;
    assert!(ar.contains("passage-review") && !ar.contains("passage-form"), "{ar}");
    let sent = gesture("ar", "3", "4", "common", "1", "validate", "");
    assert_eq!(post(&app, &target, &other, &sent, true).await?.0, StatusCode::FORBIDDEN);
    // L'original perd son dernier paragraphe : la traduction du passage est à retirer, et le geste la retire.
    let fr3 = "Bonjour !\n\nOuvrez l'écran.";
    assert_eq!(post(&app, &revise_to, &agent, &revise("fr", "4", "", fr3), true).await?.0, StatusCode::OK);
    let ar = section_of(&get(&app, &page, &agent).await?.1, "ar")?;
    assert!(ar.contains(r#"class="passage passage-orphan""#) && ar.contains(r#"name="action" value="remove""#), "{ar}");
    let remove = gesture("ar", "3", "5", "common", "2", "remove", "");
    assert_eq!(post(&app, &target, &agent, &remove, true).await?.0, StatusCode::OK);
    let body: String = sqlx::query_scalar("SELECT body FROM response_revisions WHERE lang = 'ar' AND revision = 4")
        .fetch_one(&pool)
        .await?;
    assert_eq!(body, "مرحبا.\n\nافتحوا الإعدادات.");
    Ok(())
}

/// Audit du 22 déc. 2026 : corriger un passage (ou le titre) par le formulaire de toute la langue ne déclare pas à jour
/// les autres passages, que l'original a changés depuis. Réécrire tout le texte remet la langue à jour.
#[tokio::test]
async fn ac_p1_t21_whole_form_keeps_untouched_passages_to_review() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "b@example.org", "agent").await?;
    create(&app, &agent, "Changer l'heure", "agents").await?;
    let id = id_of(&pool, "Changer l'heure").await?;
    let (page, target) = (format!("/responses/{id}"), format!("/responses/{id}/revise"));
    for sent in [
        revise("fr", "1", "", "Bonjour.\n\nOuvrez les réglages."),
        revise("ar", "", "2", "مرحبا.\n\nافتحوا الإعدادات."),
        revise("fr", "2", "", "Bonjour !\n\nOuvrez l'écran."),
        // Seul le second passage est réécrit.
        revise("ar", "1", "3", "مرحبا.\n\nافتحوا الشاشة."),
    ] {
        assert_eq!(post(&app, &target, &agent, &sent, true).await?.0, StatusCode::OK);
    }
    let count = |html: &str| (html.matches("passage-review").count(), html.matches("passage-ok").count());
    let ar = section_of(&get(&app, &page, &agent).await?.1, "ar")?;
    assert!(ar.contains("badge-warn"), "{ar}");
    assert_eq!(count(&ar), (1, 1), "{ar}");
    // Même texte, titre seul : rien n'est relu.
    let titled = format!("{}&title=%D8%A7", revise("ar", "2", "3", "مرحبا.\n\nافتحوا الشاشة."));
    assert_eq!(post(&app, &target, &agent, &titled, true).await?.0, StatusCode::OK);
    let ar = section_of(&get(&app, &page, &agent).await?.1, "ar")?;
    assert_eq!(count(&ar), (1, 1), "{ar}");
    let all = revise("ar", "3", "3", "أهلا.\n\nافتحوا شاشتكم.");
    assert_eq!(post(&app, &target, &agent, &all, true).await?.0, StatusCode::OK);
    let ar = section_of(&get(&app, &page, &agent).await?.1, "ar")?;
    assert!(!ar.contains("badge-warn") && !ar.contains("passage-review"), "{ar}");
    Ok(())
}

/// P1-T21f4a, suite : un passage du texte d'email se traduit comme les autres ; « l'original disait » ne paraît ni pour
/// un passage seulement déplacé ni pour une source inconnue.
#[tokio::test]
async fn ac_p1_t21_passage_email_and_known_sources() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "b@example.org", "agent").await?;
    create(&app, &agent, "Changer l'heure", "agents").await?;
    let id = id_of(&pool, "Changer l'heure").await?;
    let (page, target) = (format!("/responses/{id}"), format!("/responses/{id}/passage"));
    let revise_to = format!("/responses/{id}/revise");
    let with_email = |lang: &str, expected: &str, source: &str, body: &str, email: &str| {
        form(&[("lang", lang), ("expected", expected), ("source", source), ("body", body), ("email", email)])
    };
    for sent in [
        with_email("fr", "1", "", "Un.", "Bonjour {{contact.prenom}},"),
        with_email("ar", "", "2", "واحد.\n\nاثنان.", ""),
        with_email("en", "", "2", "One.", ""),
        with_email("fr", "2", "", "Un !\n\nDeux.", "Bonjour {{contact.prenom}},"),
    ] {
        assert_eq!(post(&app, &revise_to, &agent, &sent, true).await?.0, StatusCode::OK, "{sent}");
    }
    // Texte d'email à traduire : le geste l'écrit.
    let email = gesture("en", "1", "3", "email", "0", "write", "Hello {{contact.prenom}},");
    assert_eq!(post(&app, &target, &agent, &email, true).await?.0, StatusCode::OK);
    let saved: Option<String> =
        sqlx::query_scalar("SELECT email_body FROM response_revisions WHERE lang = 'en' AND revision = 2")
            .fetch_one(&pool)
            .await?;
    assert_eq!(saved.as_deref(), Some("Hello {{contact.prenom}},"));
    // Arabe : « اثنان. » n'avait pas de source connue ; après validation du premier, elle reste inconnue (vide).
    let validate = gesture("ar", "1", "3", "common", "0", "validate", "");
    assert_eq!(post(&app, &target, &agent, &validate, true).await?.0, StatusCode::OK);
    let ar = section_of(&get(&app, &page, &agent).await?.1, "ar")?;
    assert!(ar.contains("passage-review") && !ar.contains("L&#39;original disait"), "{ar}");
    // Le second traduit, puis paragraphes de l'original échangés : un passage déplacé est à revoir, sans « l'original
    // disait » (il traduit le même texte).
    let write = gesture("ar", "2", "3", "common", "1", "write", "اثنان.");
    assert_eq!(post(&app, &target, &agent, &write, true).await?.0, StatusCode::OK);
    assert!(!section_of(&get(&app, &page, &agent).await?.1, "ar")?.contains("passage-review"));
    let swapped = with_email("fr", "3", "", "Deux.\n\nUn !", "Bonjour {{contact.prenom}},");
    assert_eq!(post(&app, &revise_to, &agent, &swapped, true).await?.0, StatusCode::OK);
    let html = get(&app, &page, &agent).await?.1;
    let ar = section_of(&html, "ar")?;
    assert!(ar.contains("passage-review") && !ar.contains("L&#39;original disait"), "{ar}");
    Ok(())
}

/// P1-T21f4b (ADR 0022 point 2) : « Faire de cette langue l'original » n'est offert qu'à une traduction à jour et à qui
/// peut modifier la réponse ; le geste change l'original ; refus d'une traduction à revoir ou d'une lecture périmée ;
/// « Ajouter une langue » ouvre la section d'une langue de la liste de l'outil seulement.
#[tokio::test]
async fn ac_p1_t21_change_origin_and_add_language() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "b@example.org", "agent").await?;
    create(&app, &agent, "Changer l'heure", "agents").await?;
    let id = id_of(&pool, "Changer l'heure").await?;
    let (page, target) = (format!("/responses/{id}"), format!("/responses/{id}/origin"));
    let revise_to = format!("/responses/{id}/revise");
    for sent in [revise("en", "", "1", "See [help](https://example.org/aide/heure)."), revise("ar", "", "1", "انظر.")]
    {
        assert_eq!(post(&app, &revise_to, &agent, &sent, true).await?.0, StatusCode::OK);
    }
    let fr2 = revise("fr", "1", "", "Voir [l'aide](https://example.org/aide/heure).\n\nMerci.");
    assert_eq!(post(&app, &revise_to, &agent, &fr2, true).await?.0, StatusCode::OK);
    let sent = revise("en", "1", "2", "See [help](https://example.org/aide/heure).\n\nThanks.");
    assert_eq!(post(&app, &revise_to, &agent, &sent, true).await?.0, StatusCode::OK);
    // L'anglais, à jour, porte le geste ; l'arabe, à revoir, et le français, original, non.
    let html = get(&app, &page, &agent).await?.1;
    assert!(
        section_of(&html, "en")?.contains(r#"action="/responses/"#) && section_of(&html, "en")?.contains("/origin")
    );
    assert!(!section_of(&html, "ar")?.contains("/origin") && !section_of(&html, "fr")?.contains("/origin"), "{html}");
    let to = |lang: &str, expected: &str, source: &str| {
        form(&[("lang", lang), ("expected", expected), ("source", source), ("title", "Change the time")])
    };
    let (code, _, html) = post(&app, &target, &agent, &to("ar", "1", "2"), true).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("entièrement à jour"), "{html}");
    assert_eq!(post(&app, &target, &agent, &to("en", "1", "2"), true).await?.0, StatusCode::CONFLICT);
    for bad in [to("xx", "2", "2"), to("en", "", "2"), to("en", "2", "")] {
        assert_eq!(post(&app, &target, &agent, &bad, true).await?.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    assert_eq!(post(&app, &target, &agent, &to("en", "2", "2"), false).await?.0, StatusCode::FORBIDDEN);
    let other = signed_in(&app, &pool, "c@example.org", "agent").await?;
    assert_eq!(post(&app, &target, &other, &to("en", "2", "2"), true).await?.0, StatusCode::FORBIDDEN);
    // Sans titre dans la nouvelle langue : refus, avec le message.
    let untitled = form(&[("lang", "en"), ("expected", "2"), ("source", "2"), ("title", " ")]);
    let (code, _, html) = post(&app, &target, &agent, &untitled, true).await?;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("titre de la réponse dans cette langue"), "{html}");
    let (code, location, _) = post(&app, &target, &agent, &to("en", "2", "2"), true).await?;
    assert_eq!((code, location), (StatusCode::OK, Some(page.clone())));
    let origin: String = sqlx::query_scalar("SELECT source_lang FROM responses").fetch_one(&pool).await?;
    assert_eq!(origin, "en");
    let title: String = sqlx::query_scalar("SELECT title FROM responses").fetch_one(&pool).await?;
    assert_eq!(title, "Change the time");
    let html = get(&app, &page, &agent).await?.1;
    assert!(section_of(&html, "en")?.contains("responses-origin") || section_of(&html, "en")?.contains("Original"));
    assert!(section_of(&html, "fr")?.contains("/origin"), "l'ancien original est une traduction à jour : {html}");
    // Une traduction à jour dans une langue hors de la liste de la page ne porte pas le geste.
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, email_body, email_links, \
         source_fr_revision, origin_lang, origin_revision, body_sources, email_sources, author_id, created_at) \
         SELECT response_id, 'sw', 1, body, body_links, email_body, email_links, source_fr_revision, origin_lang, \
         origin_revision, body_sources, email_sources, author_id, created_at FROM response_revisions \
         WHERE lang = 'fr' ORDER BY revision DESC LIMIT 1",
    )
    .execute(&pool)
    .await?;
    let html = get(&app, &page, &agent).await?.1;
    assert!(section_of(&html, "fr")?.contains("/origin") && !section_of(&html, "sw")?.contains("/origin"), "{html}");
    // Ajouter une langue : choix parmi celles qui n'ont pas de section ; section vide de l'allemand ; code hors liste ignoré.
    assert!(
        html.contains(r#"<select name="add">"#) && html.contains(r#"<option value="de" lang="de">Deutsch</option>"#)
    );
    assert!(!html.contains(r#"<option value="fr""#), "{html}");
    let added = get(&app, &format!("{page}?add=de"), &agent).await?.1;
    assert!(section_of(&added, "de")?.contains(r#"name="lang" value="de""#), "{added}");
    assert!(!added.contains(r#"<option value="de""#), "{added}");
    let ignored = get(&app, &format!("{page}?add=xx"), &agent).await?.1;
    assert!(section_of(&ignored, "xx").is_err());
    assert!(!get(&app, &page, &other).await?.1.contains(r#"<select name="add">"#), "sans droit, pas de choix");
    Ok(())
}
