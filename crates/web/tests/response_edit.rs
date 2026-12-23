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
        r#"href="?lang=ar""#,
        r#"href="?lang=en""#,
        r#"href="/responses""#,
    ] {
        assert!(html.contains(expected), "{expected} absent : {html}");
    }
    assert!(html.contains(r#"rows="5" lang="fr" dir="auto">Voir [l&#39;aide]"#), "le français à sa place : {html}");
    let ar = get(&app, &format!("{page}?lang=ar"), &agent).await?.1;
    assert!(ar.contains(r#"rows="5" lang="ar" dir="rtl"></textarea>"#), "l'arabe n'a pas encore de texte : {ar}");
    // Une autre langue déjà écrite a son propre onglet, une seule fois, et n'est plus à ajouter.
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, source_fr_revision, author_id, created_at)
         SELECT id, 'de', 1, 'Deutsch', 1, owner_id, now() FROM responses",
    )
    .execute(&pool)
    .await?;
    let html = get(&app, &page, &agent).await?.1;
    assert_eq!(html.matches(r#"href="?lang=de""#).count(), 1, "{html}");
    let (fr, de) = (html.find(r#"href="?lang=fr""#), html.find(r#"href="?lang=de" aria-current="page""#));
    assert!(fr.is_some() && fr < de && html.contains(">Deutsch</textarea>"), "l'original d'abord : {html}");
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
    assert_eq!((code, location), (StatusCode::OK, Some(format!("/responses/{id}?lang=fr"))));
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
    assert!(!html.contains(">à revoir</span>"), "traduction à jour, rien à revoir : {html}");
    assert!(section_of(&html, "ar")?.contains(">Arabe</h2>") && html.contains("Réservée aux agents"), "{html}");
    assert_eq!(post(&app, &target, &agent, &revise("fr", "2", "", "Encore revu"), true).await?.0, StatusCode::OK);
    let html = get(&app, &format!("/responses/{id}"), &agent).await?.1;
    assert!(
        html.contains(">à revoir</span>") && html.contains("Texte revu</span>"),
        "ce que l'original disait : {html}"
    );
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
    assert!(html.contains("archivée") && html.contains(r#">Archivée</span>"#), "{html}");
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
    let (ar, fr) = (section(&app, &page, "ar", &editor).await?, section(&app, &page, "fr", &editor).await?);
    assert!(!ar.contains(r#"name="source""#), "l'original ne cite rien : {ar}");
    assert!(fr.contains(r#"name="source" value="2""#), "le français cite l'arabe 2 : {fr}");
    assert!(fr.contains("الأذان.</span>"), "le français est à revoir, l'arabe 1 disait autre chose : {fr}");
    let html = get(&app, &page, &editor).await?.1;
    assert_eq!(tab_state(&html, "ar")?, "original");
    assert_eq!(tab_state(&html, "fr")?, "à revoir");
    let sent = revise("fr", "1", "2", "L'adhan à l'heure.");
    assert_eq!(post(&app, &format!("{page}/revise"), &editor, &sent, true).await?.0, StatusCode::OK);
    let rows = revisions(&pool, &id).await?;
    assert_eq!(rows.last().map(|r| (r.0.as_str(), r.1, r.3)), Some(("fr", 2, Some(2))));
    assert_eq!(tab_state(&get(&app, &page, &editor).await?.1, "fr")?, "à jour");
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
    assert_eq!((tab_state(&html, "en")?, tab_state(&html, "de")?), ("à revoir".to_owned(), "à revoir".to_owned()));
    assert_eq!(tab_state(&html, "ar")?, "original");
    Ok(())
}

fn section_of(html: &str, code: &str) -> R<String> {
    let start = html.find(&format!(r#"aria-labelledby="lang-{code}""#)).ok_or("section")?;
    let rest = html.get(start..).ok_or("section")?;
    Ok(rest.get(..rest.find("</section>").ok_or("fin")?).ok_or("section")?.to_owned())
}

/// La section d'une langue, ouverte par son onglet.
async fn section(app: &Router, page: &str, code: &str, who: &Agent) -> R<String> {
    section_of(&get(app, &format!("{page}?lang={code}"), who).await?.1, code)
}

/// L'état écrit sur l'onglet d'une langue.
fn tab_state(html: &str, code: &str) -> R<String> {
    let rest = html.split(&format!("<a href=\"?lang={code}\"")).nth(1).ok_or_else(|| format!("{code} : {html}"))?;
    let state = rest.split("</span></a>").next().and_then(|tab| tab.rsplit('>').next()).ok_or("état")?;
    Ok(state.to_owned())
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
    let ar = section(&app, &page, "ar", &agent).await?;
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
    let fr = section(&app, &page, "fr", &agent).await?;
    assert!(!fr.contains("passage-"), "l'original n'a pas de passages à revoir : {fr}");
    // Valider le premier passage : même texte, nouvelle révision, seul ce passage change de source.
    let validate = gesture("ar", "1", "3", "common", "0", "validate", "");
    let (code, location, _) = post(&app, &target, &agent, &validate, true).await?;
    assert_eq!((code, location), (StatusCode::OK, Some(format!("/responses/{id}?lang=ar"))));
    let sources: (String, Vec<String>, Vec<String>) = sqlx::query_as(
        "SELECT body, body_sources, email_sources FROM response_revisions WHERE lang = 'ar' AND revision = 2",
    )
    .fetch_one(&pool)
    .await?;
    let expected =
        ("مرحبا.\n\nافتحوا الإعدادات.".to_owned(), vec!["Bonjour !".to_owned(), "Ouvrez les réglages.".to_owned()]);
    assert_eq!((sources.0, sources.1, sources.2.len()), (expected.0, expected.1, 0));
    // Encore un passage à traduire : la langue reste à revoir.
    let html = get(&app, &page, &agent).await?.1;
    let ar = section_of(&html, "ar")?;
    assert!(tab_state(&html, "ar")? == "à revoir" && !ar.contains("passage-review"), "{html}");
    assert!(ar.contains(">À traduire</p>") && ar.contains(r#"aria-describedby="passage-ar-common-2""#), "{ar}");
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
    let html = get(&app, &page, &agent).await?.1;
    let ar = section_of(&html, "ar")?;
    assert!(!ar.contains("passage-review") && !ar.contains("passage-translate"), "{ar}");
    assert_eq!(tab_state(&html, "ar")?, "à jour");
    // Un autre agent voit les passages, sans geste ; il ne peut pas les faire.
    let other = signed_in(&app, &pool, "c@example.org", "agent").await?;
    let fr2 = "Bonjour !\n\nOuvrez l'écran.\n\nMerci.";
    assert_eq!(post(&app, &revise_to, &agent, &revise("fr", "3", "", fr2), true).await?.0, StatusCode::OK);
    let ar = section(&app, &page, "ar", &other).await?;
    assert!(ar.contains("passage-review") && !ar.contains("passage-form"), "{ar}");
    let sent = gesture("ar", "3", "4", "common", "1", "validate", "");
    assert_eq!(post(&app, &target, &other, &sent, true).await?.0, StatusCode::FORBIDDEN);
    // L'original perd son dernier paragraphe : la traduction du passage est à retirer, et le geste la retire.
    let fr3 = "Bonjour !\n\nOuvrez l'écran.";
    assert_eq!(post(&app, &revise_to, &agent, &revise("fr", "4", "", fr3), true).await?.0, StatusCode::OK);
    let ar = section(&app, &page, "ar", &agent).await?;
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
    let html = get(&app, &page, &agent).await?.1;
    let ar = section_of(&html, "ar")?;
    assert_eq!(tab_state(&html, "ar")?, "à revoir");
    assert_eq!(count(&ar), (1, 1), "{ar}");
    // Même texte, titre seul : rien n'est relu.
    let titled = format!("{}&title=%D8%A7", revise("ar", "2", "3", "مرحبا.\n\nافتحوا الشاشة."));
    assert_eq!(post(&app, &target, &agent, &titled, true).await?.0, StatusCode::OK);
    let ar = section_of(&get(&app, &page, &agent).await?.1, "ar")?;
    assert_eq!(count(&ar), (1, 1), "{ar}");
    let all = revise("ar", "3", "3", "أهلا.\n\nافتحوا شاشتكم.");
    assert_eq!(post(&app, &target, &agent, &all, true).await?.0, StatusCode::OK);
    let html = get(&app, &page, &agent).await?.1;
    let ar = section_of(&html, "ar")?;
    assert_eq!(tab_state(&html, "ar")?, "à jour");
    assert!(!ar.contains("passage-review"), "{ar}");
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
    let ar = section(&app, &page, "ar", &agent).await?;
    assert!(ar.contains("passage-review") && !ar.contains("L&#39;original disait"), "{ar}");
    // Le second traduit, puis paragraphes de l'original échangés : un passage déplacé est à revoir, sans « l'original
    // disait » (il traduit le même texte).
    let write = gesture("ar", "2", "3", "common", "1", "write", "اثنان.");
    assert_eq!(post(&app, &target, &agent, &write, true).await?.0, StatusCode::OK);
    assert!(!section(&app, &page, "ar", &agent).await?.contains("passage-review"));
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
    for (lang, offered) in [("en", true), ("ar", false), ("fr", false)] {
        assert_eq!(section(&app, &page, lang, &agent).await?.contains("/origin\""), offered, "{lang}");
    }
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
    assert_eq!((code, location), (StatusCode::OK, Some(format!("{page}?lang=en"))));
    let origin: String = sqlx::query_scalar("SELECT source_lang FROM responses").fetch_one(&pool).await?;
    assert_eq!(origin, "en");
    let title: String = sqlx::query_scalar("SELECT title FROM responses").fetch_one(&pool).await?;
    assert_eq!(title, "Change the time");
    assert_eq!(tab_state(&get(&app, &page, &agent).await?.1, "en")?, "original");
    let fr = section(&app, &page, "fr", &agent).await?;
    assert!(fr.contains("/origin"), "l'ancien original est une traduction à jour : {fr}");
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
    let sw = section(&app, &page, "sw", &agent).await?;
    assert!(section(&app, &page, "fr", &agent).await?.contains("/origin") && !sw.contains("/origin"), "{sw}");
    // Ajouter une langue : celles de l'outil qui n'ont pas d'onglet ; section vide de l'allemand ; code hors liste ignoré.
    let html = get(&app, &page, &agent).await?.1;
    let offered = |html: &str| -> Vec<String> {
        let menu = html.split("Ajouter une langue\">").nth(1).and_then(|m| m.split("</details>").next());
        let links = menu.unwrap_or_default().split("href=\"?lang=").skip(1).filter_map(|l| l.split('"').next());
        links.map(str::to_owned).collect()
    };
    assert_eq!(offered(&html), ["de", "es", "it", "nl", "pt", "tr"], "{html}");
    let added = get(&app, &format!("{page}?lang=de"), &agent).await?.1;
    assert!(section_of(&added, "de")?.contains(r#"name="lang" value="de""#), "{added}");
    assert!(!offered(&added).contains(&"de".to_owned()) && tab_state(&added, "de")? == "à écrire", "{added}");
    let ignored = get(&app, &format!("{page}?lang=xx"), &agent).await?.1;
    assert!(section_of(&ignored, "xx").is_err() && section_of(&ignored, "ar").is_ok(), "{ignored}");
    let read_only = get(&app, &format!("{page}?lang=de"), &other).await?.1;
    assert!(offered(&read_only).is_empty() && section_of(&read_only, "de").is_err(), "sans droit : {read_only}");
    Ok(())
}

/// P1-T22d : une seule langue à la fois, choisie par des onglets qui disent son état ; d'office, la traduction à revoir ;
/// un enregistrement ou un refus revient à la langue touchée, et l'onglet « À revoir » de la liste est gardé.
#[tokio::test]
async fn ac_p1_t22_response_shows_one_language() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "b@example.org", "agent").await?;
    create(&app, &agent, "Changer l'heure", "agents").await?;
    let id = id_of(&pool, "Changer l'heure").await?;
    let (page, revise_to) = (format!("/responses/{id}"), format!("/responses/{id}/revise"));
    let sections = |html: &str| html.matches(r#"aria-labelledby="lang-"#).count();
    let html = get(&app, &page, &agent).await?.1;
    assert!(section_of(&html, "fr").is_ok() && sections(&html) == 1, "seule langue : l'original : {html}");
    for sent in [revise("ar", "", "1", "نص"), revise("en", "", "1", "Text"), revise("fr", "1", "", "Neuf")] {
        let lang = if sent.contains("lang=ar") {
            "ar"
        } else if sent.contains("lang=en") {
            "en"
        } else {
            "fr"
        };
        let (code, location, _) = post(&app, &revise_to, &agent, &sent, true).await?;
        assert_eq!((code, location), (StatusCode::OK, Some(format!("{page}?lang={lang}"))));
    }
    assert_eq!(post(&app, &revise_to, &agent, &revise("en", "1", "2", "New"), true).await?.0, StatusCode::OK);
    let html = get(&app, &page, &agent).await?.1;
    assert!(section_of(&html, "ar").is_ok() && sections(&html) == 1, "la traduction à revoir d'abord : {html}");
    let tabs = html.split(r#"<nav class="langues""#).nth(1).and_then(|r| r.split("</nav>").next()).ok_or("onglets")?;
    let at = |needle: &str| tabs.find(needle).ok_or_else(|| format!("{needle} absent : {tabs}"));
    let (fr, ar, en) = (at("?lang=fr\"")?, at("?lang=ar\" aria-current=\"page\"")?, at("?lang=en\"")?);
    assert!(fr < ar && ar < en, "l'original d'abord : {tabs}");
    assert_eq!((tabs.matches("à revoir").count(), tabs.matches("à jour").count()), (1, 1), "{tabs}");
    assert!(tabs.contains(">original</span>") && tabs.contains("?lang=de\""), "{tabs}");
    // Les traductions suivent l'ordre de l'outil, pas l'alphabet des codes ; un texte refusé revient dans son passage.
    create(&app, &agent, "Deux passages", "agents").await?;
    let other = format!("/responses/{}", id_of(&pool, "Deux passages").await?);
    let to = format!("{other}/revise");
    let two = |lang, expected, source| revise(lang, expected, source, "Un.\n\nDeux.");
    for sent in [two("fr", "1", ""), two("de", "", "2"), two("en", "", "2")] {
        assert_eq!(post(&app, &to, &agent, &sent, true).await?.0, StatusCode::OK);
    }
    let seen = get(&app, &other, &agent).await?.1;
    let place = |lang: &str| seen.find(&format!("href=\"?lang={lang}\"")).ok_or("onglet absent");
    assert!(place("fr")? < place("en")? && place("en")? < place("de")?, "{seen}");
    let long = gesture("en", "1", "2", "common", "1", "write", "Refusé.\n\nIci.");
    let seen = post(&app, &format!("{other}/passage"), &agent, &long, true).await?.2;
    let (second, back) = (seen.find("id=\"passage-en-common-1\""), seen.find("Refusé.\n\nIci.</textarea>"));
    assert!(second.is_some() && back > second, "{seen}");
    // L'édition du texte entier est repliée quand un texte existe ; une langue neuve l'ouvre, à côté de l'original.
    assert!(!section_of(&html, "ar")?.contains("<details class=\"repli\" open"), "{html}");
    let added = section_of(&get(&app, &format!("{page}?lang=de"), &agent).await?.1, "de")?;
    assert!(added.contains("<details class=\"repli\" open") && added.contains(">Neuf</div>"), "{added}");
    // Un refus rouvre la langue, l'édition ouverte, avec la saisie.
    let (code, _, html) = post(&app, &revise_to, &agent, &revise("en", "1", "2", "Perdu ?"), true).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    let en = section_of(&html, "en")?;
    assert!(en.contains("<details class=\"repli\" open") && en.contains(">Perdu ?</textarea>"), "{en}");
    // Un passage refusé garde sa saisie, dans son champ tant que rien n'a bougé, sinon sous le message.
    let target = format!("{page}/passage");
    let two = gesture("ar", "1", "2", "common", "0", "write", "أ.\n\nب.");
    let (_, _, html) = post(&app, &target, &agent, &two, true).await?;
    assert!(section_of(&html, "ar")?.contains("أ.\n\nب.</textarea>"), "{html}");
    let old = gesture("ar", "1", "1", "common", "0", "write", "نص آخر");
    let (code, _, html) = post(&app, &target, &agent, &old, true).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    let ar = section_of(&html, "ar")?;
    assert!(ar.contains(">نص آخر</div>") && !ar.contains("نص آخر</textarea>"), "{ar}");
    // La gestion et l'enregistrement gardent la langue et l'onglet de la liste, jamais une valeur recopiée.
    for (query, kept) in [("?view=late&lang=en", "?lang=en&view=late"), ("?view=%3Cb%3E&lang=zzzzzzzzzzzz", "")] {
        let req = Request::post(format!("{page}/manage"))
            .header(header::COOKIE, &agent.cookies)
            .header(header::ORIGIN, ORIGIN)
            .header("HX-CSRF", &agent.token)
            .header("HX-Current-URL", format!("{ORIGIN}{page}{query}"))
            .body(Body::from("action=verify"))?;
        let res = app.clone().oneshot(req).await?;
        assert_eq!(res.headers()["HX-Redirect"], format!("{page}{kept}"));
    }
    // Archivée pendant la saisie : plus de champ, le texte reste à l'écran pour être recopié ; sans rien d'inventé.
    let manage = format!("{page}/manage");
    assert_eq!(post(&app, &manage, &agent, "action=archive", true).await?.0, StatusCode::OK);
    let late = gesture("ar", "1", "2", "common", "0", "write", "نص متأخر");
    let (code, _, html) = post(&app, &target, &agent, &late, true).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    let ar = section_of(&html, "ar")?;
    assert!(ar.contains(">نص متأخر</div>") && !ar.contains("<textarea"), "{ar}");
    assert_eq!(post(&app, &manage, &agent, "action=restore", true).await?.0, StatusCode::OK);
    // Un geste du menu refusé n'ouvre pas la zone des réglages ; un réglage refusé, si.
    let open = "id=\"gestion\" open";
    let (_, _, html) = post(&app, &manage, &agent, "action=actions&assign=inconnu", true).await?;
    assert!(html.contains(open), "{html}");
    sqlx::query("UPDATE responses SET scope = 'public'").execute(&pool).await?;
    let (code, _, html) = post(&app, &manage, &agent, "action=verify", true).await?;
    assert!(code == StatusCode::FORBIDDEN && !html.contains(open), "{code} {html}");
    Ok(())
}
