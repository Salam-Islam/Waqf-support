//! P1-T12c1 : page `/responses` (bibliothèque de réponses : liste et création). Données inventées, domaines example.*.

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

async fn responses(pool: &PgPool) -> R<Vec<(String, String, bool, String)>> {
    Ok(sqlx::query_as("SELECT r.title, r.scope, r.official, a.email FROM responses r JOIN agents a ON a.id = r.owner_id ORDER BY r.title")
        .fetch_all(pool)
        .await?)
}

fn form(pairs: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new()).extend_pairs(pairs).finish()
}

#[tokio::test]
async fn ac_p1_t12_responses_page_lists_library() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "b@example.org", "agent").await?;
    let created = form(&[("title", "Changer l'heure"), ("scope", "agents"), ("body", "Allez dans les réglages.")]);
    assert_eq!(post(&app, "/responses", &agent, &created, true).await?.0, StatusCode::OK);
    let (code, html) = get(&app, "/responses", &agent).await?;
    assert_eq!(code, StatusCode::OK);
    for expected in ["<bdi>Changer l&#39;heure</bdi>", "Français seulement", r#"href="/responses/new""#] {
        assert!(html.contains(expected), "{expected} absent : {html}");
    }
    assert!(!html.contains(r#"name="body""#), "la création a sa page : {html}");
    // Un agent ne voit pas le choix « publique » ; la boîte de réception mène à la page.
    let (code, new) = get(&app, "/responses/new", &agent).await?;
    assert_eq!(code, StatusCode::OK);
    assert!(new.contains(r#"name="body""#) && new.contains("Réservée aux agents"), "{new}");
    assert!(!new.contains(r#"value="public""#), "{new}");
    assert!(get(&app, "/inbox", &agent).await?.1.contains(r#"href="/responses""#));
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    for page in ["/responses", "/responses/new"] {
        assert_eq!(get(&app, page, &viewer).await?.0, StatusCode::NOT_FOUND, "{page}");
    }
    assert_eq!(post(&app, "/responses", &viewer, &created, true).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(responses(&pool).await?.len(), 1, "l'observateur n'écrit rien");
    assert!(!get(&app, "/inbox", &viewer).await?.1.contains(r#"href="/responses""#));
    let res = app.clone().oneshot(Request::get("/responses").body(Body::empty())?).await?;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    // Base illisible : 500, jamais une page vide.
    sqlx::query("ALTER TABLE responses RENAME TO responses_hors_service").execute(&pool).await?;
    assert_eq!(get(&app, "/responses", &agent).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t12_responses_create_rights() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "b@example.org", "agent").await?;
    let public = form(&[("title", "Publique"), ("scope", "public"), ("body", "Texte")]);
    let (code, _, html) = post(&app, "/responses", &agent, &public, true).await?;
    assert_eq!(code, StatusCode::FORBIDDEN);
    assert!(html.contains(r#"role="alert""#) && html.contains(r#"value="Publique""#), "{html}");
    assert!(html.contains(r#"value="agents" checked"#), "une portée reste choisie : {html}");
    assert_eq!(
        post(&app, "/responses", &agent, &form(&[("title", "Sans jeton"), ("body", "x")]), false).await?.0,
        StatusCode::FORBIDDEN
    );
    assert!(responses(&pool).await?.is_empty());
    let mine = form(&[("title", "La mienne"), ("scope", "agents"), ("body", "Texte")]);
    let (code, location, _) = post(&app, "/responses", &agent, &mine, true).await?;
    let id: String =
        sqlx::query_scalar("SELECT id::text FROM responses WHERE title = 'La mienne'").fetch_one(&pool).await?;
    assert_eq!((code, location), (StatusCode::OK, Some(format!("/responses/{id}"))), "la réponse créée s'ouvre");
    let editor = signed_in(&app, &pool, "k@example.org", "kb_editor").await?;
    assert!(get(&app, "/responses/new", &editor).await?.1.contains(r#"value="public""#));
    let official = form(&[
        ("title", "Procédure"),
        ("scope", "public"),
        ("body", "Voir [l'aide](https://example.org/aide/heure)."),
        ("email", "Bonjour {{contact.prenom}},"),
    ]);
    assert_eq!(post(&app, "/responses", &editor, &official, true).await?.0, StatusCode::OK);
    let admin = signed_in(&app, &pool, "a@example.org", "admin").await?;
    let by_admin = form(&[("title", "Admin"), ("scope", "public"), ("body", "Texte")]);
    assert_eq!(post(&app, "/responses", &admin, &by_admin, true).await?.0, StatusCode::OK);
    assert_eq!(
        responses(&pool).await?,
        [
            ("Admin".to_owned(), "public".to_owned(), false, "a@example.org".to_owned()),
            ("La mienne".to_owned(), "agents".to_owned(), false, "b@example.org".to_owned()),
            ("Procédure".to_owned(), "public".to_owned(), false, "k@example.org".to_owned()),
        ]
    );
    Ok(())
}

/// Un refus dit quel champ et pourquoi, et réaffiche toute la saisie (échappée) ; rien n'est enregistré.
#[tokio::test]
async fn ac_p1_t12_responses_refusal_keeps_input() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "b@example.org", "agent").await?;
    let cases = [
        (("", "Texte", ""), "Titre : de 1 à 80"),
        ((&"t".repeat(81), "Texte", ""), "Titre : de 1 à 80"),
        (("T", "Voir [ici](https://example.com/x)", ""), "Texte : lien"),
        (("T", "Appelez le 0612345678", ""), "Texte : adresse web"),
        (("T", "Bonjour {{contact.prenom}}", ""), "Texte : variable"),
        (("T", "Texte", "Bonjour {{inconnue}}"), "Texte de l&#39;email (facultatif) : variable"),
        (("T", "", ""), "Texte : texte vide"),
    ];
    for ((title, body, email), message) in cases {
        let sent = form(&[("title", title), ("scope", "agents"), ("body", body), ("email", email)]);
        let (code, _, html) = post(&app, "/responses", &agent, &sent, true).await?;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert!(html.contains(message), "{message} absent : {html}");
        let kept = html.contains(&format!(">{}</textarea>", body.replace('\'', "&#39;"))) || body.is_empty();
        assert!(kept, "saisie perdue : {html}");
    }
    let hostile = form(&[("title", "<script>x</script>"), ("body", "<b>x</b> 0612345678")]);
    let html = post(&app, "/responses", &agent, &hostile, true).await?.2;
    assert!(!html.contains("<script>x") && html.contains("&#60;b&#62;x&#60;/b&#62;"), "{html}");
    let huge = form(&[("title", "T"), ("body", &"x".repeat(97 * 1024))]);
    assert_eq!(post(&app, "/responses", &agent, &huge, true).await?.0, StatusCode::PAYLOAD_TOO_LARGE);
    assert!(responses(&pool).await?.is_empty());
    Ok(())
}

async fn team_origin(pool: &PgPool) -> R<String> {
    Ok(sqlx::query_scalar("SELECT responses_source_lang FROM team_settings").fetch_one(pool).await?)
}

/// ADR 0022 : la langue d'origine de l'équipe se règle sur la page (qui gère les réponses partagées), s'applique aux
/// nouvelles réponses seulement, et se journalise ; une langue hors de la liste de l'outil est refusée.
#[tokio::test]
async fn ac_p1_t21_team_origin_setting() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "b@example.org", "agent").await?;
    let editor = signed_in(&app, &pool, "k@example.org", "kb_editor").await?;
    assert_eq!(team_origin(&pool).await?, "fr", "français au départ");
    let html = get(&app, "/responses/new", &agent).await?.1;
    assert!(!html.contains(r#"action="/responses/settings""#), "un agent ne voit pas le réglage : {html}");
    assert!(html.contains(r#"value="fr" selected>"#), "l'original part du français : {html}");
    let english = form(&[("lang", "en")]);
    assert_eq!(post(&app, "/responses/settings", &agent, &english, true).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(post(&app, "/responses/settings", &editor, &english, false).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(team_origin(&pool).await?, "fr");
    for wrong in ["xx", "", "EN", "en-GB"] {
        let sent = form(&[("lang", wrong)]);
        assert_eq!(
            post(&app, "/responses/settings", &editor, &sent, true).await?.0,
            StatusCode::BAD_REQUEST,
            "{wrong}"
        );
    }
    let html = get(&app, "/responses/new", &editor).await?.1;
    assert!(html.contains(r#"action="/responses/settings""#), "{html}");
    let (code, location, _) = post(&app, "/responses/settings", &editor, &english, true).await?;
    assert_eq!((code, location.as_deref()), (StatusCode::OK, Some("/responses/new")));
    assert_eq!(team_origin(&pool).await?, "en");
    let html = get(&app, "/responses/new", &agent).await?.1;
    assert!(html.contains(r#"value="en" selected>"#), "le formulaire part de l'anglais : {html}");
    let audit: Vec<String> =
        sqlx::query_scalar("SELECT action FROM audit.audit_log WHERE action LIKE 'responses.%' ORDER BY seq")
            .fetch_all(&pool)
            .await?;
    assert_eq!(audit, ["responses.source_lang_changed"]);
    // Même valeur : rien n'est écrit ni journalisé.
    assert_eq!(post(&app, "/responses/settings", &editor, &english, true).await?.0, StatusCode::OK);
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit.audit_log WHERE action = 'responses.source_lang_changed'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(count, 1);
    Ok(())
}

/// ADR 0022 : la personne qui crée une réponse choisit la langue de l'original (par défaut celle de l'équipe) ; les
/// réponses déjà là ne changent pas quand le réglage change.
#[tokio::test]
async fn ac_p1_t21_create_with_origin() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "b@example.org", "agent").await?;
    let editor = signed_in(&app, &pool, "k@example.org", "kb_editor").await?;
    let before = form(&[("title", "Avant"), ("scope", "agents"), ("body", "Texte")]);
    assert_eq!(post(&app, "/responses", &agent, &before, true).await?.0, StatusCode::OK);
    assert_eq!(post(&app, "/responses/settings", &editor, &form(&[("lang", "en")]), true).await?.0, StatusCode::OK);
    let default = form(&[("title", "Défaut"), ("scope", "agents"), ("body", "Text")]);
    assert_eq!(post(&app, "/responses", &agent, &default, true).await?.0, StatusCode::OK);
    let arabic = form(&[("title", "Arabe"), ("scope", "agents"), ("origin", "ar"), ("body", "نص")]);
    assert_eq!(post(&app, "/responses", &agent, &arabic, true).await?.0, StatusCode::OK);
    let wrong = form(&[("title", "Faux"), ("scope", "agents"), ("origin", "xx"), ("body", "Texte")]);
    let (code, _, html) = post(&app, "/responses", &agent, &wrong, true).await?;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains(r#"role="alert""#) && html.contains(r#"value="Faux""#), "{html}");
    assert!(html.contains(r#"value="en" selected>"#), "le choix repart de la langue de l'équipe : {html}");
    let origins: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT r.title, r.source_lang, v.lang FROM responses r JOIN response_revisions v ON v.response_id = r.id
         ORDER BY r.title",
    )
    .fetch_all(&pool)
    .await?;
    let row = |t: &str, o: &str| (t.to_owned(), o.to_owned(), o.to_owned());
    assert_eq!(origins, [row("Arabe", "ar"), row("Avant", "fr"), row("Défaut", "en")]);
    // Un refus garde la langue choisie.
    let refused = form(&[("title", ""), ("scope", "agents"), ("origin", "ar"), ("body", "نص")]);
    let html = post(&app, "/responses", &agent, &refused, true).await?.2;
    assert!(html.contains(r#"value="ar" selected>"#), "{html}");
    Ok(())
}

/// ADR 0022 : un texte de plus de `RESPONSE_PASSAGES_MAX` paragraphes est refusé, en le disant ; rien n'est créé.
#[tokio::test]
async fn ac_p1_t21_create_refuses_too_many_paragraphs() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "b@example.org", "agent").await?;
    let body = (1..=21).map(|i| format!("Paragraphe {i}.")).collect::<Vec<_>>().join("\n\n");
    let sent = form(&[("title", "Longue"), ("scope", "agents"), ("body", &body)]);
    let (code, _, html) = post(&app, "/responses", &agent, &sent, true).await?;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("plus de 20 paragraphes"), "{html}");
    assert!(responses(&pool).await?.is_empty());
    Ok(())
}

/// Ajoute une révision `lang` au texte de la réponse `title` ; `source` : révision du français traduite.
async fn revision(pool: &PgPool, title: &str, lang: &str, revision: i32, body: &str, source: Option<i32>) -> R<()> {
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, source_fr_revision, author_id, created_at)
         SELECT id, $2, $3, $4, $5, owner_id, now() FROM responses WHERE title = $1",
    )
    .bind(title)
    .bind(lang)
    .bind(revision)
    .bind(body)
    .bind(source)
    .execute(pool)
    .await?;
    Ok(())
}

/// Le morceau de page de la ligne qui montre `title`.
fn line<'a>(html: &'a str, title: &str) -> Result<&'a str, String> {
    let found = html.split("<li class=\"conversation\"").skip(1).find(|f| f.contains(&format!("<bdi>{title}</bdi>")));
    found.and_then(|f| f.split("</li>").next()).ok_or_else(|| format!("{title} absente : {html}"))
}

/// P1-T22d (DIRECTION §2) : la liste dit en mots l'état de chaque réponse, dans la langue de l'agent ; l'onglet
/// « À revoir » ne garde que les réponses actives dont une traduction est en retard, et chaque onglet dit son nombre.
#[tokio::test]
async fn ac_p1_t22_responses_list_tells_state_in_words() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "b@example.org", "agent").await?;
    for title in ["À jour", "Arabe en retard", "Deux en retard", "Rangée", "Seule"] {
        let sent = form(&[("title", title), ("scope", "agents"), ("body", "Un.")]);
        assert_eq!(post(&app, "/responses", &agent, &sent, true).await?.0, StatusCode::OK);
    }
    for title in ["À jour", "Arabe en retard", "Deux en retard", "Rangée"] {
        revision(&pool, title, "ar", 1, "واحد.", Some(1)).await?;
        revision(&pool, title, "en", 1, "One.", Some(1)).await?;
    }
    for title in ["Arabe en retard", "Deux en retard", "Rangée"] {
        revision(&pool, title, "fr", 2, "Deux.", None).await?;
    }
    revision(&pool, "Arabe en retard", "en", 2, "Two.", Some(2)).await?;
    sqlx::query("UPDATE response_revisions SET title = 'محدّث' WHERE lang = 'ar' AND response_id = (SELECT id FROM responses WHERE title = 'À jour')")
        .execute(&pool)
        .await?;
    sqlx::query("UPDATE responses SET archived_at = now() WHERE title = 'Rangée'").execute(&pool).await?;
    sqlx::query("UPDATE responses SET scope = 'public', official = true, after_action = true WHERE title = 'Seule'")
        .execute(&pool)
        .await?;
    let html = get(&app, "/responses", &agent).await?.1;
    for (title, words) in [
        ("À jour", vec![]),
        ("Arabe en retard", vec!["Arabe à revoir"]),
        ("Deux en retard", vec!["2 langues à revoir"]),
        ("Rangée", vec!["Archivée"]),
        ("Seule", vec!["Français seulement", "Procédure officielle", "Après action", "Publique"]),
    ] {
        let line = line(&html, title)?;
        assert!(words.iter().all(|word| line.contains(&format!(">{word}</span>"))), "{title} : {line}");
        assert_eq!(line.matches("class=\"mark").count(), words.len(), "rien de plus : {line}");
    }
    let tab = |html: &str, id: &str| -> R<String> {
        let rest = html.split(&format!("<a id=\"{id}\"")).nth(1).ok_or("onglet absent")?;
        Ok(rest.split("</a>").next().unwrap_or_default().to_owned())
    };
    let (all, late) = (tab(&html, "tab-all")?, tab(&html, "tab-late")?);
    assert!(all.contains("aria-current=\"page\"") && all.contains("<span class=\"count\">5</span>"), "{all}");
    assert!(!late.contains("aria-current") && late.contains("<span class=\"count\">2</span>"), "{late}");
    let html = get(&app, "/responses?view=late", &agent).await?.1;
    assert!(tab(&html, "tab-late")?.contains("aria-current=\"page\""), "{html}");
    assert_eq!(html.matches("<li class=\"conversation\"").count(), 2, "{html}");
    assert!(line(&html, "Arabe en retard")?.contains("?view=late\""), "la réponse ouverte garde l'onglet : {html}");
    assert!(line(&html, "Deux en retard").is_ok(), "les deux à revoir : {html}");
    assert_eq!(get(&app, "/responses?view=autre", &agent).await?.0, StatusCode::NOT_FOUND);
    // En arabe : le titre arabe s'il existe, sinon celui de l'original avec sa langue.
    let arabic = Agent { cookies: format!("{}; __Host-waqf-lang=ar", agent.cookies), token: agent.token.clone() };
    let html = get(&app, "/responses", &arabic).await?.1;
    assert!(!line(&html, "محدّث")?.contains("class=\"mark"), "rien à faire, rien à lire : {html}");
    assert!(line(&html, "Arabe en retard")?.contains(">العربية للمراجعة</span>"), "{html}");
    assert!(line(&html, "Seule")?.contains("lang=\"fr\""), "{html}");
    let id: String =
        sqlx::query_scalar("SELECT id::text FROM responses WHERE title = 'À jour'").fetch_one(&pool).await?;
    let html = get(&app, &format!("/responses/{id}"), &arabic).await?.1;
    assert!(html.contains("<h1><bdi>محدّث</bdi></h1>"), "le même titre sur la réponse ouverte : {html}");
    // Une langue de l'outil manque, même remplacée par une autre : la ligne dit combien sont à jour.
    for (change, words) in [
        ("UPDATE response_revisions SET lang = 'de'", "3 langues à jour"),
        ("DELETE FROM response_revisions", "2 langues à jour"),
    ] {
        let from = if change.starts_with("UPDATE") { "en" } else { "de" };
        sqlx::query(sqlx::AssertSqlSafe(format!("{change} WHERE lang = $2 AND response_id = $1::uuid")))
            .bind(&id)
            .bind(from)
            .execute(&pool)
            .await?;
        assert!(
            line(&get(&app, "/responses", &agent).await?.1, "À jour")?.contains(&format!(">{words}</span>")),
            "{words}"
        );
    }
    Ok(())
}

/// P1-T22d : la navigation des demandes est aussi sur les pages des réponses types, avec ses comptes, la liste repliable
/// et la palette ; l'entrée « Réponses types » est marquée. Relue par le temps réel, la page ne prolonge pas la session.
#[tokio::test]
async fn ac_p1_t22_responses_share_the_navigation() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "b@example.org", "agent").await?;
    let sent = form(&[("title", "Une"), ("scope", "agents"), ("body", "Texte")]);
    assert_eq!(post(&app, "/responses", &agent, &sent, true).await?.0, StatusCode::OK);
    sqlx::query(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id)
         INSERT INTO conversations (contact_id, channel, subject, status, status_since)
         SELECT id, 'email', 'libre', 'open', now() FROM c",
    )
    .execute(&pool)
    .await?;
    let id: String = sqlx::query_scalar("SELECT id::text FROM responses").fetch_one(&pool).await?;
    for page in ["/responses".to_owned(), "/responses/new".to_owned(), format!("/responses/{id}")] {
        let html = get(&app, &page, &agent).await?.1;
        // Seule, la liste ne se replie pas : l'aide ne propose « [ » qu'à côté de quelque chose.
        let key = |key: &str| html.contains(&format!(r#"<kbd dir="ltr">{key}</kbd>"#));
        assert!(key("j") && key("[") == (page != "/responses"), "{page} : {html}");
        for expected in [
            r#"<a class="rail-lien" href="/responses" aria-current="true">"#,
            r#"id="volet-fold" aria-expanded="true" aria-controls="liste""#,
            r#"id="liste""#,
            r#"id="palette""#,
            r#"id="shortcuts-help""#,
            r#"<main id="main">"#,
        ] {
            assert_eq!(html.matches(expected).count(), 1, "{page} : {expected} : {html}");
        }
        let free =
            html.split("<a id=\"view-unassigned\"").nth(1).and_then(|r| r.split("</a>").next()).ok_or("libres")?;
        assert!(free.contains("<span class=\"count\">1</span>") && !free.contains("aria-current"), "{free}");
        assert_eq!(html.matches("<h1").count(), 1, "{page} : un seul titre");
        assert!(line(&html, "Une")?.starts_with(" aria-current=\"true\"") == page.ends_with(&id), "{page} : {html}");
        // Chaque commande de la palette désigne un élément de la page, ou une adresse.
        for target in html.split("data-target=\"#").skip(1).filter_map(|r| r.split('"').next()) {
            assert!(html.contains(&format!("id=\"{target}\"")), "{page} : {target} absent");
        }
    }
    assert!(!get(&app, "/inbox", &agent).await?.1.contains(r#"href="/responses" aria-current"#));
    let seen = async || {
        sqlx::query_scalar::<_, i64>("SELECT (extract(epoch FROM last_seen_at) * 1000000)::bigint FROM sessions")
            .fetch_one(&pool)
            .await
    };
    sqlx::query("UPDATE sessions SET last_seen_at = last_seen_at - interval '10 minutes'").execute(&pool).await?;
    let before = seen().await?;
    let req = Request::get("/responses").header(header::COOKIE, &agent.cookies).header("X-Waqf-Background", "1");
    assert_eq!(app.clone().oneshot(req.body(Body::empty())?).await?.status(), StatusCode::OK);
    assert_eq!(seen().await?, before, "relecture de fond : la session ne bouge pas");
    get(&app, "/responses", &agent).await?;
    assert!(seen().await? > before);
    Ok(())
}

/// AC-MACRO-10 : à la lecture, le gras, les liens et les listes s'affichent mis en forme ; les marques restent dans les
/// champs de saisie, et une balise tapée dans le texte reste du texte.
#[tokio::test]
async fn ac_p1_t22_response_read_with_its_formatting() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "b@example.org", "agent").await?;
    let body = "Ouvrez les **réglages** <b>ici</b>, puis [la page](https://example.org/aide).\n\n1. Ouvrir\n2. Fermer";
    let email = "Détail **long**\n\n- un\n- deux";
    let created = form(&[("title", "Heure"), ("scope", "agents"), ("body", body), ("email", email)]);
    assert_eq!(post(&app, "/responses", &agent, &created, true).await?.0, StatusCode::OK);
    let id: String = sqlx::query_scalar("SELECT id::text FROM responses").fetch_one(&pool).await?;
    // Sans les champs de saisie, où les marques restent ce qu'on tape.
    let read = |html: String| {
        let mut parts = html.split("<textarea");
        let mut out = parts.next().unwrap_or_default().to_owned();
        out.extend(parts.filter_map(|p| p.split_once("</textarea>").map(|(_, rest)| rest.to_owned())));
        out
    };
    let original = read(get(&app, &format!("/responses/{id}?lang=fr"), &agent).await?.1);
    for shown in [
        "<strong>réglages</strong>",
        "<strong>long</strong>",
        "href=\"https://example.org/aide\"",
        ">la page</bdi></a>",
    ] {
        assert!(original.contains(shown), "{shown} absent : {original}");
    }
    assert!(original.contains("<ol") && original.contains("<li>Ouvrir</li>") && original.contains("<li>un</li>"));
    assert!(original.contains("&#60;b&#62;ici") && !original.contains("<b>ici"), "{original}");
    assert!(!original.contains("**") && !original.contains("](https"), "{original}");
    // La comparaison d'une traduction : l'original et la traduction sont mis en forme eux aussi.
    let english =
        form(&[("lang", "en"), ("source", "1"), ("expected", ""), ("body", "Open the **settings**."), ("email", "")]);
    assert_eq!(post(&app, &format!("/responses/{id}/revise"), &agent, &english, true).await?.0, StatusCode::OK);
    let compared = read(get(&app, &format!("/responses/{id}?lang=en"), &agent).await?.1);
    assert!(compared.contains("passage-original"), "{compared}");
    assert!(compared.contains("<strong>réglages</strong>") && compared.contains("<strong>settings</strong>"));
    assert!(!compared.contains("**"), "{compared}");
    // Qui compare doit voir où mène un lien, pas seulement son libellé.
    assert!(compared.contains("<bdi dir=\"ltr\">https://example.org/aide</bdi>"), "{compared}");
    Ok(())
}

/// P2-T37c : les sites réglés à l'écran remplacent ceux du serveur, sans redémarrer.
#[tokio::test]
async fn ac_p2_t37_responses_follow_the_links_of_the_screen() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let editor = signed_in(&app, &pool, "redaction@example.org", "admin").await?;
    let text =
        |host: &str| form(&[("title", host), ("scope", "agents"), ("body", &format!("[Voir](https://{host}/aide)"))]);
    let send =
        async |host: &str| -> R<StatusCode> { Ok(post(&app, "/responses", &editor, &text(host), true).await?.0) };
    let refused = StatusCode::UNPROCESSABLE_ENTITY;
    assert_eq!(send("neuf.example.org").await?, refused);
    assert_ne!(send("example.org").await?, refused);
    sqlx::query("UPDATE service_settings SET links_version = 1, allowed_links = '{neuf.example.org/}'")
        .execute(&pool)
        .await?;
    assert_ne!(send("neuf.example.org").await?, refused);
    assert_eq!(send("example.org").await?, refused);
    assert_eq!(responses(&pool).await?.len(), 2);
    // La page des sites dit combien de réponses en citeront un hors de la liste.
    sqlx::query("UPDATE agents SET role = 'owner'").execute(&pool).await?;
    let html = get(&app, "/admin/links/confirm?links=example.org", &editor).await?.1;
    assert!(html.contains(r#"id="reponses-dehors""#) && html.contains("1 réponse type citera"), "{html}");
    assert!(get(&app, "/admin/links/confirm?links=", &editor).await?.1.contains("2 réponses types citeront"));
    Ok(())
}
