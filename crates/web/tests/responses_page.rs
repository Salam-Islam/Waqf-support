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
    for expected in ["<h1>", "<bdi>Changer l&#39;heure</bdi>", "Réservée aux agents", ">FR<", r#"name="body""#] {
        assert!(html.contains(expected), "{expected} absent : {html}");
    }
    // Un agent ne voit pas le choix « publique » ; la boîte de réception mène à la page.
    assert!(!html.contains(r#"value="public""#));
    assert!(get(&app, "/inbox", &agent).await?.1.contains(r#"href="/responses""#));
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    assert_eq!(get(&app, "/responses", &viewer).await?.0, StatusCode::NOT_FOUND);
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
    assert_eq!((code, location.as_deref()), (StatusCode::OK, Some("/responses")));
    let editor = signed_in(&app, &pool, "k@example.org", "kb_editor").await?;
    assert!(get(&app, "/responses", &editor).await?.1.contains(r#"value="public""#));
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
    let html = get(&app, "/responses", &agent).await?.1;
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
    let html = get(&app, "/responses", &editor).await?.1;
    assert!(html.contains(r#"action="/responses/settings""#), "{html}");
    let (code, location, _) = post(&app, "/responses/settings", &editor, &english, true).await?;
    assert_eq!((code, location.as_deref()), (StatusCode::OK, Some("/responses")));
    assert_eq!(team_origin(&pool).await?, "en");
    let html = get(&app, "/responses", &agent).await?.1;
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
