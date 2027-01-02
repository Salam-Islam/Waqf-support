//! P1-T21d2 : barre de parole (`POST /parole`) et sa place dans la demande. Données inventées,
//! domaines example.*.

use std::error::Error;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::Timestamp;
use domain::parole_menu::Unread;
use serde_json::json;
use sqlx::PgPool;
use store::sessions;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{
    AiModel, AiPlace, CsrfKey, HearVoice, IpHashKey, Options, PublicOrigin, ReadOrder, Settings, Shared, WriteTold,
};

type R<T> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;

struct NoTasks;

impl domain::ports::TaskHealth for NoTasks {
    fn stalled(&self, _: Timestamp) -> Vec<&'static str> {
        Vec::new()
    }
}

fn app(pool: &PgPool) -> R<Router> {
    app_with(pool, None)
}

fn app_with(pool: &PgPool, ai_orders: Option<ReadOrder>) -> R<Router> {
    app_told(pool, ai_orders, None)
}

fn app_told(pool: &PgPool, ai_orders: Option<ReadOrder>, ai_told: Option<WriteTold>) -> R<Router> {
    app_of(pool, Options { ai_orders, ai_told, ..Options::default() })
}

fn app_of(pool: &PgPool, options: Options) -> R<Router> {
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
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router_with_tasks(settings, pool.clone(), clock, Arc::new(NoTasks), Shared::default(), options)?)
}

/// Session d'un agent de rôle `role` : cookie de session et de CSRF, jeton CSRF.
struct Agent {
    cookies: String,
    token: String,
}

async fn signed_in(app: &Router, pool: &PgPool, email: &str, role: &str) -> R<Agent> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, 'Aïcha', $2::agent_role) RETURNING id::text",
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

/// Conversation ouverte d'un contact joignable, dans une boîte ; renvoie son numéro.
async fn conversation(pool: &PgPool) -> R<i64> {
    Ok(sqlx::query_scalar(
        "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
                    VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support')
                    ON CONFLICT (address) DO UPDATE SET address = EXCLUDED.address RETURNING id),
              c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'nadia@example.net', id FROM c)
         INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
         SELECT c.id, b.id, 'email', 'Écran', 'open', now() FROM c, b RETURNING number",
    )
    .fetch_one(pool)
    .await?)
}

async fn get(app: &Router, uri: &str, who: &Agent) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(Request::get(uri).header(header::COOKIE, &who.cookies).body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// `POST /parole` comme l'envoie la barre, avec ou sans jeton CSRF ; renvoie le statut, l'en-tête Cache-Control et le corps.
async fn say(app: &Router, who: &Agent, form: &str, csrf: bool) -> R<(StatusCode, Option<String>, String)> {
    say_to(app, "/parole", who, form, csrf).await
}

async fn say_to(
    app: &Router,
    uri: &str,
    who: &Agent,
    form: &str,
    csrf: bool,
) -> R<(StatusCode, Option<String>, String)> {
    let mut req = Request::post(uri)
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8");
    if csrf {
        req = req.header("HX-CSRF", &who.token);
    }
    let res = app.clone().oneshot(req.body(Body::from(form.to_owned()))?).await?;
    let status = res.status();
    let cache = res.headers().get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()).map(str::to_owned);
    Ok((status, cache, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

fn texte(text: &str) -> String {
    let text: String = url::form_urlencoded::byte_serialize(text.as_bytes()).collect();
    format!("texte={text}")
}

async fn understood(app: &Router, who: &Agent, text: &str) -> R<serde_json::Value> {
    let (status, cache, body) = say(app, who, &texte(text), true).await?;
    assert_eq!((status, cache.as_deref()), (StatusCode::OK, Some("no-store")), "{text} : {body}");
    Ok(serde_json::from_str(&body)?)
}

/// La barre rend ce que l'interpréteur a compris : aller (tout de suite), agir (après Valider), préparer, refuser.
#[tokio::test]
async fn ac_p1_t21_parole_answers_what_was_understood() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let cases = [
        ("Résoudre", json!({ "kind": "act", "target": "palette-action-resolve" })),
        ("je prends", json!({ "kind": "act", "target": "palette-action-assign-me" })),
        ("répondre", json!({ "kind": "show", "target": "palette-action-reply" })),
        ("priorité", json!({ "kind": "show", "target": "palette-action-priority" })),
        ("libres", json!({ "kind": "show", "target": "palette-view-unassigned" })),
        ("الكل", json!({ "kind": "show", "target": "palette-view-open" })),
        ("réponse type Colis perdu", json!({ "kind": "prepare", "words": "colis perdu" })),
        ("envoyer", json!({ "kind": "refused" })),
        ("bonjour", json!({ "kind": "unknown" })),
        ("mets en pause", json!({ "kind": "act", "target": "palette-action-snooze" })),
        ("mets en pause demain", json!({ "kind": "act", "target": "palette-action-snooze", "timed": true })),
        // Seule la pause a une durée.
        ("résoudre demain", json!({ "kind": "act", "target": "palette-action-resolve" })),
        ("résoudre et reporter", json!({ "kind": "unknown" })),
    ];
    for (text, expected) in cases {
        assert_eq!(understood(&app, &agent, text).await?, expected, "{text}");
    }
    Ok(())
}

/// Le jeton CSRF et la session sont exigés ; un seul champ `texte` ; le corps est borné.
#[tokio::test]
async fn ac_p1_t21_parole_is_guarded() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    assert_eq!(say(&app, &agent, &texte("résoudre"), false).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(say(&app, &agent, "texte=a&texte=b", true).await?.0, StatusCode::BAD_REQUEST);
    assert_eq!(say(&app, &agent, "autre=a", true).await?.0, StatusCode::BAD_REQUEST);
    let big = format!("texte={}", "a".repeat(domain::limits::PAROLE_FORM_MAX_BYTES));
    assert_eq!(say(&app, &agent, &big, true).await?.0, StatusCode::PAYLOAD_TOO_LARGE);
    sqlx::query("DELETE FROM sessions").execute(&pool).await?;
    assert_eq!(say(&app, &agent, &texte("résoudre"), true).await?.0, StatusCode::UNAUTHORIZED);
    Ok(())
}

/// Dans une demande, la barre est en bas de notre moitié, cachée sans script ; chaque geste qu'elle peut nommer y
/// désigne une commande de la palette présente dans la page.
#[tokio::test]
async fn ac_p1_t21_parole_bar_points_at_palette_commands() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let (status, html) = get(&app, &format!("/c/WS-{n}"), &agent).await?;
    assert_eq!(status, StatusCode::OK);
    let barre = html.split("<form class=\"parole\" id=\"parole\" hidden").nth(1).ok_or("pas de barre")?;
    for needed in [
        "<label class=\"visually-hidden\" for=\"parole-texte\">Dire un ordre</label>",
        "id=\"parole-etat\" class=\"parole-etat\" role=\"status\"",
        "id=\"parole-gestes\" class=\"parole-gestes\" hidden",
        "maxlength=\"200\"",
    ] {
        assert!(barre.contains(needed), "{needed} : {barre}");
    }
    for text in ["répondre", "assigner", "je prends", "reporter", "résoudre", "priorité", "langue", "spam", "à moi"]
    {
        let target = understood(&app, &agent, text).await?["target"].as_str().ok_or("pas de cible")?.to_owned();
        assert!(html.contains(&format!("id=\"{target}\"")), "{text} : {target} absent de la page");
    }
    Ok(())
}

/// P1-T22za : la page dit à « Demander » qui a déjà la demande, pour ne pas répondre « personne de ce nom ».
#[tokio::test]
async fn ac_p1_t22_pass_menu_names_the_current_holder() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let page = format!("/c/WS-{}", conversation(&pool).await?);
    assert!(!get(&app, &page, &agent).await?.1.contains("data-holder"), "personne ne l'a encore");
    sqlx::query(
        "WITH s AS (INSERT INTO agents (email, display_name, role) VALUES ('s@example.org', 'Sârah <b>', 'agent') RETURNING id)
         UPDATE conversations SET assignee_id = s.id FROM s",
    )
    .execute(&pool)
    .await?;
    let (_, html) = get(&app, &page, &agent).await?;
    assert!(html.contains(r#"id="triage-assignee" class="btn-3" data-holder="Sârah &#60;b&#62;""#), "{html}");
    Ok(())
}

/// P1-T25a : ouvrir une page, un réglage ou une demande, chercher, passer à un collègue ; une page que la navigation ne
/// propose pas à cette personne n'est pas offerte.
#[tokio::test]
async fn ac_p1_t25_order_goes_where_the_role_may_go() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "ad@example.org", "admin").await?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let go = |href: &str| json!({ "kind": "go", "href": href });
    let everyone = [
        ("ouvre WS-1010", "/c/WS-1010"),
        ("cherche horaires & Lyon", "/search?q=horaires+%26+Lyon"),
        ("cherche", "/search"),
        ("mon compte", "/passkeys"),
    ];
    for (text, href) in everyone {
        assert_eq!(understood(&app, &admin, text).await?, go(href), "{text}");
        assert_eq!(understood(&app, &viewer, text).await?, go(href), "{text}");
    }
    // Un préfixe qui n'est pas celui de l'organisation n'est pas une demande d'ici.
    assert_eq!(understood(&app, &admin, "ouvre ws-1010").await?, go("/c/WS-1010"));
    assert_eq!(understood(&app, &admin, "AB-1010").await?, json!({ "kind": "unknown" }));
    let some = [
        ("équipe", "/admin/team"),
        ("réglages", "/admin"),
        ("réglages étiquettes", "/admin?q=etiquettes"),
        ("ouvre le centre d'aide", "/kb"),
        ("réponses types", "/responses"),
    ];
    for (text, href) in some {
        assert_eq!(understood(&app, &admin, text).await?, go(href), "{text}");
        assert_eq!(understood(&app, &viewer, text).await?, json!({ "kind": "absent" }), "{text}");
        let (status, _) = get(&app, href, &admin).await?;
        assert_eq!(status, StatusCode::OK, "{href}");
    }
    let pass = |words: &str| json!({ "kind": "pass", "words": words });
    assert_eq!(understood(&app, &admin, "passe à Sarah").await?, pass("sarah"));
    assert_eq!(understood(&app, &admin, "passe à l'équipe").await?, pass(""));
    Ok(())
}

/// P1-T25a : « Demander » est sur chaque écran, une fois, avec son bouton ; ses exemples suivent l'écran et le rôle.
#[tokio::test]
async fn ac_p1_t25_order_is_offered_on_every_screen() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "ad@example.org", "admin").await?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let n = conversation(&pool).await?;
    let request = format!("/c/WS-{n}");
    let pages = ["/inbox", "/search", "/responses", "/kb", "/bot", "/admin", "/admin/ai", "/passkeys", &request];
    for page in pages {
        let (status, html) = get(&app, page, &admin).await?;
        assert_eq!(status, StatusCode::OK, "{page}");
        for once in ["id=\"parole-ouvrir\"", "id=\"parole\"", "id=\"parole-texte\"", "id=\"parole-etat\""] {
            assert_eq!(html.matches(once).count(), 1, "{page} : {once}");
        }
        assert_eq!(html.contains(">passe à Sarah<"), page == request, "{page}");
        assert_eq!(html.contains(">résoudre<"), page == request, "{page}");
        assert!(html.contains(">réglages étiquettes<") && html.contains(">cherche horaires Lyon<"), "{page}");
    }
    let (_, html) = get(&app, &request, &viewer).await?;
    assert!(html.contains("id=\"parole-ouvrir\"") && html.contains(">cherche horaires Lyon<"), "observateur");
    for missing in [">passe à Sarah<", ">résoudre<", ">réglages étiquettes<"] {
        assert!(!html.contains(missing), "{missing}");
    }
    Ok(())
}

/// P1-T25b : les tables n'ont rien reconnu ; le modèle choisit une ligne du menu, la page la propose, rien n'est fait. IA éteinte, ou pas le
/// droit de répondre : rien ne lui est demandé.
#[tokio::test]
async fn ac_p1_t25_order_read_by_the_model_only_proposes() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let heard: Arc<Mutex<Vec<String>>> = Arc::default();
    let answer: Arc<Mutex<Result<Option<&str>, Unread>>> = Arc::new(Mutex::new(Ok(None)));
    let (seen, says) = (heard.clone(), answer.clone());
    // Le faux modèle rend la place de la ligne qui contient ces mots.
    let model: ReadOrder = Arc::new(move |menu: Vec<&'static str>, phrase, _| {
        if let Ok(mut seen) = seen.lock() {
            seen.push(phrase);
        }
        let read = says.lock().map_or(Err(Unread::Failed), |says| *says);
        Box::pin(
            async move { read.map(|words| words.and_then(|words| menu.iter().position(|line| line.contains(words)))) },
        )
    });
    let set = |value| answer.lock().map(|mut says| *says = value).map_err(|_| "verrou");
    let app = app_with(&pool, Some(model))?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let asked = async |who: &Agent, text: &str| -> R<serde_json::Value> {
        let (status, cache, body) = say_to(&app, "/parole/ia", who, &texte(text), true).await?;
        assert_eq!((status, cache.as_deref()), (StatusCode::OK, Some("no-store")), "{text} : {body}");
        Ok(serde_json::from_str(&body)?)
    };
    let phrase = "c'est bon pour celle-ci, on passe à autre chose";
    let unknown = json!({ "kind": "unknown" });
    // Éteinte.
    assert_eq!(understood(&app, &agent, phrase).await?, unknown);
    assert_eq!(asked(&agent, phrase).await?, unknown);
    sqlx::query("UPDATE service_settings SET ai_on = true").execute(&pool).await?;
    // Allumée, mais pas pour lire les ordres.
    sqlx::query("UPDATE service_settings SET ai_uses = '{orders:off}'").execute(&pool).await?;
    assert_eq!(understood(&app, &agent, phrase).await?, unknown);
    assert_eq!(asked(&agent, phrase).await?, unknown);
    sqlx::query("UPDATE service_settings SET ai_uses = '{}'").execute(&pool).await?;
    // Allumée : la page l'annonce, puis demande.
    assert_eq!(understood(&app, &agent, phrase).await?, json!({ "kind": "ask" }));
    assert_eq!(understood(&app, &viewer, phrase).await?, unknown);
    assert_eq!(say_to(&app, "/parole/ia", &viewer, &texte(phrase), true).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(heard.lock().map(|h| h.len()).map_err(|_| "verrou")?, 0);
    let guess = |kind: &str, target: &str| json!({ "kind": kind, "target": target, "guess": true, "name": "" });
    set(Ok(Some("marquer résolue")))?;
    assert_eq!(asked(&agent, phrase).await?, guess("act", "palette-action-resolve"));
    set(Ok(Some("que personne n'a prises")))?;
    assert_eq!(asked(&agent, phrase).await?, guess("show", "palette-view-unassigned"));
    set(Ok(Some("réponses types")))?;
    let page = json!({ "kind": "go", "href": "/responses", "guess": true, "name": "Réponses types" });
    assert_eq!(asked(&agent, phrase).await?, page);
    // Une page que la navigation ne lui propose pas, aucune ligne, puis chaque raison de ne pas lire.
    set(Ok(Some("page de l'équipe")))?;
    assert_eq!(asked(&agent, phrase).await?["kind"], "absent");
    set(Ok(None))?;
    assert_eq!(asked(&agent, phrase).await?["kind"], "unknown");
    set(Err(Unread::Off))?;
    assert_eq!(asked(&agent, phrase).await?, unknown);
    for (unread, why) in [(Unread::Budget, "budget"), (Unread::Busy, "busy"), (Unread::Failed, "failed")] {
        set(Err(unread))?;
        assert_eq!(asked(&agent, phrase).await?, json!({ "kind": "unread", "why": why }));
    }
    // « envoyer » est refusé sans que le modèle le lise ; ce que les tables comprennent aussi.
    let before = heard.lock().map(|h| h.len()).map_err(|_| "verrou")?;
    assert_eq!(asked(&agent, "envoie-lui tout ça").await?, json!({ "kind": "refused" }));
    assert_eq!(asked(&agent, "résoudre").await?, json!({ "kind": "act", "target": "palette-action-resolve" }));
    let all = heard.lock().map(|h| h.clone()).map_err(|_| "verrou")?;
    assert_eq!(all.len(), before);
    assert!(all.iter().all(|text| text == phrase));
    // Sans jeton, sans phrase, ou avec deux : refusé comme `/parole`.
    assert_eq!(say_to(&app, "/parole/ia", &agent, &texte(phrase), false).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(say_to(&app, "/parole/ia", &agent, "texte=a&texte=b", true).await?.0, StatusCode::BAD_REQUEST);
    Ok(())
}

/// P1-T25c : le modèle écrit dans la langue de la demande avec les seuls mots dictés ; rien n'est gardé ni envoyé.
#[tokio::test]
async fn ac_p1_t25_told_words_come_back_as_a_text_to_read() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let heard: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let seen = heard.clone();
    let model: WriteTold = Arc::new(move |lang, said, _| {
        let refused = said.contains("don");
        if let Ok(mut seen) = seen.lock() {
            seen.push((lang.as_str().to_owned(), said));
        }
        Box::pin(async move { if refused { Err(Unread::Refused) } else { Ok("تم الإصلاح.".to_owned()) } })
    });
    let app = app_told(&pool, None, Some(model))?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let n = conversation(&pool).await?;
    sqlx::query("UPDATE conversations SET language = 'ar'").execute(&pool).await?;
    let phrase = "dis-lui que c'est réparé";
    let form = |text: &str, number: &str| format!("{}&demande={number}", texte(text));
    let ours = format!("WS-{n}");
    let write = async |who: &Agent, form: &str| say_to(&app, "/parole/ecrire", who, form, true).await;
    let untold = json!({ "kind": "untold" });
    // Éteinte, puis allumée.
    assert_eq!(understood(&app, &agent, phrase).await?, untold);
    assert_eq!(serde_json::from_str::<serde_json::Value>(&write(&agent, &form(phrase, &ours)).await?.2)?, untold);
    sqlx::query("UPDATE service_settings SET ai_on = true").execute(&pool).await?;
    assert_eq!(understood(&app, &agent, phrase).await?, json!({ "kind": "tell" }));
    assert_eq!(understood(&app, &viewer, phrase).await?, untold);
    assert_eq!(write(&viewer, &form(phrase, &ours)).await?.0, StatusCode::FORBIDDEN);
    for bad in [texte(phrase), form("résoudre", &ours), form(phrase, "AB-1")] {
        assert_eq!(write(&agent, &bad).await?.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    assert_eq!(write(&agent, &form(phrase, "WS-999999")).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(heard.lock().map(|h| h.len()).map_err(|_| "verrou")?, 0);
    let (status, cache, body) = write(&agent, &form(phrase, &ours)).await?;
    assert_eq!((status, cache.as_deref()), (StatusCode::OK, Some("no-store")), "{body}");
    assert_eq!(serde_json::from_str::<serde_json::Value>(&body)?, json!({ "kind": "told", "text": "تم الإصلاح." }));
    let body = write(&agent, &form("dis-lui que son don est là", &ours)).await?.2;
    assert_eq!(serde_json::from_str::<serde_json::Value>(&body)?, json!({ "kind": "unread", "why": "refused" }));
    let heard = heard.lock().map(|h| h.clone()).map_err(|_| "verrou")?;
    assert_eq!(heard.first(), Some(&("ar".to_owned(), "c'est réparé".to_owned())));
    // Aucun message écrit, et une demande close n'a pas de réponse à écrire.
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT count(*) FROM messages").fetch_one(&pool).await?, 0);
    sqlx::query("UPDATE conversations SET status = 'spam', status_since = now(), status_by_kind = 'system'")
        .execute(&pool)
        .await?;
    let body = write(&agent, &form(phrase, &ours)).await?.2;
    assert_eq!(serde_json::from_str::<serde_json::Value>(&body)?, json!({ "kind": "absent" }));
    Ok(())
}

/// Un son de `samples` mesures au niveau `level`.
fn wav(samples: usize, level: i16) -> Vec<u8> {
    let bytes = u32::try_from(samples * 2).unwrap_or(0);
    let mut wav = b"RIFF".to_vec();
    wav.extend((bytes + 36).to_le_bytes());
    wav.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data");
    wav.extend(bytes.to_le_bytes());
    wav.extend(level.to_le_bytes().repeat(samples));
    wav
}

type Asked = Arc<Mutex<Vec<(usize, String, String)>>>;

/// Une voix d'essai : rend `said`, et garde la taille du son, la langue et les mots attendus.
fn voice(said: Result<&'static str, Unread>) -> (HearVoice, Asked) {
    let asked = Asked::default();
    let seen = asked.clone();
    let hear: HearVoice = Arc::new(move |clip, lang, hints| {
        if let Ok(mut seen) = seen.lock() {
            seen.push((clip.as_bytes().len(), lang.as_str().to_owned(), hints));
        }
        Box::pin(async move { said.map(str::to_owned) })
    });
    (hear, asked)
}

async fn speak(app: &Router, who: &Agent, sound: Vec<u8>, lang: &str) -> R<(StatusCode, serde_json::Value)> {
    let req = Request::post("/parole/voix")
        .header(header::COOKIE, format!("{}; __Host-waqf-lang={lang}", who.cookies))
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "audio/wav")
        .header("HX-CSRF", &who.token);
    let res = app.clone().oneshot(req.body(Body::from(sound))?).await?;
    let status = res.status();
    if status == StatusCode::OK {
        assert_eq!(res.headers().get(header::CACHE_CONTROL).ok_or("cache")?, "no-store");
    }
    let body = to_bytes(res.into_body(), 1 << 16).await?;
    Ok((status, serde_json::from_slice(&body).unwrap_or_default()))
}

async fn ai_on(pool: &PgPool, uses: &str) -> R<()> {
    sqlx::query("UPDATE service_settings SET ai_on = true, ai_uses = $1::text[]").bind(uses).execute(pool).await?;
    Ok(())
}

/// P1-T25d : la voix revient en texte, rien d'autre ; éteinte, muette, trop longue ou occupée, la page sait pourquoi.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t25_voice_comes_back_as_text(pool: PgPool) -> R<()> {
    let (hear, asked) = voice(Ok(" Passe à\nSarah. "));
    let app = app_of(&pool, Options { voice: Some(hear), ..Options::default() })?;
    let agent = signed_in(&app, &pool, "aicha@example.org", "agent").await?;
    let unheard = |why: &str| json!({ "kind": "unheard", "why": why });
    let sound = || wav(16_000, 900);
    assert_eq!(speak(&app, &agent, sound(), "fr").await?, (StatusCode::OK, unheard("off")), "IA éteinte");
    ai_on(&pool, "{voice:off}").await?;
    assert_eq!(speak(&app, &agent, sound(), "fr").await?.1, unheard("off"), "voix éteinte");
    assert!(asked.lock().map_err(|_| "verrou")?.is_empty(), "éteinte, rien n'est écouté");
    ai_on(&pool, "{orders:off}").await?;
    assert_eq!(speak(&app, &agent, sound(), "ar").await?.1, json!({ "kind": "heard", "text": "Passe à Sarah" }));
    let seen = asked.lock().map_err(|_| "verrou")?.clone();
    let [(bytes, lang, hints)] = seen.as_slice() else { return Err("un seul appel".into()) };
    assert_eq!((*bytes, lang.as_str()), (32_044, "ar"));
    assert!(hints.contains("الروبوت") && hints.starts_with("Aïcha. "), "nos mots et l'équipe : {hints}");
    // Un contact n'est jamais nommé au modèle.
    conversation(&pool).await?;
    speak(&app, &agent, sound(), "fr").await?;
    assert!(asked.lock().map_err(|_| "verrou")?.iter().all(|(_, _, hints)| !hints.contains("Nadia")));
    assert_eq!(speak(&app, &agent, wav(16_000, 10), "fr").await?.1, unheard("silent"));
    assert_eq!(speak(&app, &agent, b"<html>".to_vec(), "fr").await?.0, StatusCode::BAD_REQUEST);
    assert_eq!(speak(&app, &agent, wav(240_001, 900), "fr").await?.0, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(speak(&app, &agent, wav(240_000, 900), "fr").await?.0, StatusCode::OK, "15 secondes passent");
    let long: &'static str = Box::leak("mot ".repeat(60).into_boxed_str());
    for (said, why) in
        [(Ok("[Musique]"), "silent"), (Ok(long), "long"), (Err(Unread::Busy), "busy"), (Err(Unread::Failed), "failed")]
    {
        let app = app_of(&pool, Options { voice: Some(voice(said).0), ..Options::default() })?;
        assert_eq!(speak(&app, &agent, sound(), "fr").await?.1, unheard(why));
    }
    let without = app_of(&pool, Options::default())?;
    assert_eq!(speak(&without, &agent, sound(), "fr").await?.1, unheard("off"), "pas installée");
    Ok(())
}

/// Un lecteur ne parle pas à l'outil, et une page d'ailleurs non plus.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t25_voice_is_for_who_answers(pool: PgPool) -> R<()> {
    let (hear, asked) = voice(Ok("résoudre"));
    let app = app_of(&pool, Options { voice: Some(hear), ..Options::default() })?;
    ai_on(&pool, "{}").await?;
    let viewer = signed_in(&app, &pool, "lecteur@example.org", "viewer").await?;
    assert_eq!(speak(&app, &viewer, wav(16_000, 900), "fr").await?.0, StatusCode::FORBIDDEN);
    assert!(!get(&app, "/inbox", &viewer).await?.1.contains("parole-parler"));
    let mut agent = signed_in(&app, &pool, "aicha@example.org", "agent").await?;
    agent.token = viewer.token;
    assert_eq!(speak(&app, &agent, wav(16_000, 900), "fr").await?.0, StatusCode::FORBIDDEN, "jeton d'un autre");
    assert!(asked.lock().map_err(|_| "verrou")?.is_empty());
    Ok(())
}

async fn policy(app: &Router, uri: &str, cookies: &str) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(Request::get(uri).header(header::COOKIE, cookies).body(Body::empty())?).await?;
    Ok((res.status(), res.headers().get("permissions-policy").ok_or("politique")?.to_str()?.to_owned()))
}

/// Le micro n'est permis qu'aux pages qui portent le bouton : voix installée et allumée, session valide, droit de répondre.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t25_microphone_opens_only_for_the_tool(pool: PgPool) -> R<()> {
    let app = app_of(&pool, Options { voice: Some(voice(Ok("résoudre")).0), ..Options::default() })?;
    let without = app_of(&pool, Options::default())?;
    let agent = signed_in(&app, &pool, "aicha@example.org", "admin").await?;
    let viewer = signed_in(&app, &pool, "lecteur@example.org", "viewer").await?;
    let request = format!("/c/WS-{}", conversation(&pool).await?);
    let response: String = sqlx::query_scalar(
        "WITH r AS (INSERT INTO responses (title, scope, owner_id, source_lang, verified_at, created_at)
                    SELECT 'Horaires', 'public', id, 'fr', now(), now() FROM agents WHERE role = 'admin' RETURNING id, owner_id),
              v AS (INSERT INTO response_revisions (response_id, lang, revision, body, author_id, created_at)
                    SELECT id, 'fr', 1, 'Ouvrez les réglages.', owner_id, now() FROM r)
         SELECT '/responses/' || id FROM r",
    )
    .fetch_one(&pool)
    .await?;
    let screens = ["/inbox", &request, "/responses", "/responses/new", &response, "/passkeys", "/admin/ai"];
    let shut = async |app: &Router, uri: &str, who: &Agent, why: &str| -> R<()> {
        assert!(policy(app, uri, &who.cookies).await?.1.contains("microphone=()"), "{uri}, {why}");
        assert!(!get(app, uri, who).await?.1.contains("parole-parler"), "{uri}, {why}");
        Ok(())
    };
    for uri in screens {
        shut(&app, uri, &agent, "éteinte").await?;
    }
    ai_on(&pool, "{}").await?;
    for uri in screens {
        let (status, open) = policy(&app, uri, &agent.cookies).await?;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(open.contains("microphone=(self)") && open.contains("camera=()"), "{uri} : {open}");
        assert!(get(&app, uri, &agent).await?.1.contains(r#"id="parole-parler" hidden"#), "{uri}");
        shut(&without, uri, &agent, "pas installée").await?;
    }
    for uri in ["/inbox", &request] {
        shut(&app, uri, &viewer, "lecteur").await?;
    }
    for uri in ["/", "/login", "/demo", "/w/v1/form", "/healthz", "/static/waqf-voix.js", "/privacy/fr"] {
        for cookies in ["", &agent.cookies] {
            assert!(policy(&app, uri, cookies).await?.1.contains("microphone=()"), "{uri}, hors de l'outil");
        }
    }
    sqlx::query("UPDATE sessions SET revoked_at = now()").execute(&pool).await?;
    assert!(policy(&app, "/login", &agent.cookies).await?.1.contains("microphone=()"), "session fermée");
    Ok(())
}

/// Sans modèle de texte, la voix s'allume quand même : la page de l'IA ne montre que ce qui est installé.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t25_voice_has_its_own_model(pool: PgPool) -> R<()> {
    let model = || Some(AiModel::new(AiPlace::Ours, |_| 0));
    let hear = || Some(voice(Ok("résoudre")).0);
    let at = |ai, voice| app_of(&pool, Options { ai, voice, ..Options::default() });
    let owner = signed_in(&at(None, None)?, &pool, "proprio@example.org", "owner").await?;
    let on = "/admin/ai/confirm?ai_on=1&ai_calls_a_day=40&ai_fresh_days=30";
    for (app, [drafts, speaks], allowed) in [
        (at(None, None)?, [false, false], StatusCode::UNPROCESSABLE_ENTITY),
        (at(None, hear())?, [false, true], StatusCode::OK),
        (at(model(), None)?, [true, false], StatusCode::OK),
        (at(model(), hear())?, [true, true], StatusCode::OK),
    ] {
        let html = get(&app, "/admin/ai", &owner).await?.1;
        let select = |name: &str| html.contains(&format!(r#"<select name="{name}""#));
        assert_eq!([select("ai_use_drafts"), select("ai_use_voice")], [drafts, speaks]);
        assert_eq!(html.contains("sans-modele"), !drafts && !speaks);
        assert_eq!(html.contains("aucun modèle de voix"), drafts && !speaks);
        assert_eq!(html.contains("/admin/ai/sandbox"), drafts);
        let (status, confirm) = get(&app, on, &owner).await?;
        assert_eq!(status, allowed);
        assert_eq!(confirm.contains("Seule la voix s’allume"), speaks && !drafts);
        assert_eq!(confirm.contains("L’IA lira un message"), drafts);
        assert_eq!(html.contains("propose une réponse d’après"), drafts || !speaks);
    }
    ai_on(&pool, "{}").await?;
    for (app, missing) in [
        (at(None, None)?, true),
        (at(None, hear())?, false),
        (at(model(), None)?, false),
        (at(model(), hear())?, false),
    ] {
        let html = get(&app, "/admin", &owner).await?.1;
        assert_eq!(html.contains("Allumé, mais sans modèle"), missing, "accueil de l'administration");
    }
    Ok(())
}
