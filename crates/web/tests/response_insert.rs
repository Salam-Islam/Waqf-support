//! P1-T12d2 : insérer une réponse dans une demande. La route rend le texte dans la langue du contact (repli
//! signalé), variables remplacées, et liste les réponses actives pour la palette. Données inventées, domaines example.*.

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
    let name = email.split('@').next().unwrap_or("x").to_uppercase();
    let id: String = sqlx::query_scalar(
        "WITH a AS (INSERT INTO agents (email, display_name, role)
                    VALUES ($1, $2, (CASE WHEN $3::text = 'kb_editor' THEN 'agent' ELSE $3::text END)::agent_role)
                    RETURNING id),
              -- Ancien rôle `kb_editor` : un agent avec ses quatre droits en plus (migration 0050).
              g AS (INSERT INTO agent_grants (agent_id, grant_name, granted_at)
                    SELECT a.id, n::agent_grant, now()
                    FROM a, unnest(ARRAY['bot_edit', 'bot_publish', 'kb_edit', 'kb_publish']) AS n
                    WHERE $3::text = 'kb_editor')
         SELECT id::text FROM a",
    )
    .bind(email)
    .bind(&name)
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

/// Demande d'un contact (`name`), dans la langue `lang` ; renvoie son numéro affiché.
async fn conversation(pool: &PgPool, name: Option<&str>, lang: Option<&str>) -> R<String> {
    conversation_on(pool, name, lang, "email").await
}

async fn conversation_on(pool: &PgPool, name: Option<&str>, lang: Option<&str>, channel: &str) -> R<String> {
    let number: i64 = sqlx::query_scalar(
        "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
                    VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support')
                    ON CONFLICT (address) DO UPDATE SET address = EXCLUDED.address RETURNING id),
              c AS (INSERT INTO contacts (display_name) VALUES ($1) RETURNING id)
         INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since, language)
         SELECT c.id, b.id, $3::conv_channel, 'Horaires', 'open', now(), $2 FROM c, b RETURNING number",
    )
    .bind(name)
    .bind(lang)
    .bind(channel)
    .fetch_one(pool)
    .await?;
    Ok(format!("WS-{number}"))
}

fn revise(lang: &str, expected: &str, source: &str, body: &str, email: &str) -> String {
    form(&[("lang", lang), ("expected", expected), ("source", source), ("body", body), ("email", email)])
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

fn json(body: &str) -> R<serde_json::Value> {
    Ok(serde_json::from_str(body)?)
}

#[tokio::test]
async fn ac_p1_t12_insert_in_contact_language() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let editor = signed_in(&app, &pool, "karim@example.org", "kb_editor").await?;
    create(&app, &editor, "Horaires", "public").await?;
    let id = id_of(&pool, "Horaires").await?;
    let email = "Bonjour {{contact.prenom}}, ici {{agent.prenom}} ({{conversation.numero}}).";
    let target = format!("/responses/{id}/revise");
    assert_eq!(
        post(&app, &target, &editor, &revise("fr", "1", "", "Voir l'aide.", email), true).await?.0,
        StatusCode::OK
    );
    assert_eq!(
        post(&app, &target, &editor, &revise("ar", "", "2", "انظر المساعدة.", ""), true).await?.0,
        StatusCode::OK
    );
    let arabic = conversation(&pool, Some("Yusuf Ben Ali"), Some("ar")).await?;
    let (code, body) = get(&app, &format!("/c/{arabic}/responses/{id}"), &editor).await?;
    assert_eq!(code, StatusCode::OK, "{body}");
    let got = json(&body)?;
    assert_eq!(got["lang"], "ar");
    assert_eq!(got["fallback"], false);
    assert_eq!(got["text"], "انظر المساعدة.");
    // Langue sans texte : repli sur le français (pas d'anglais), signalé ; le texte d'email est choisi s'il existe.
    let german = conversation(&pool, Some("Yusuf Ben Ali"), Some("de")).await?;
    let got = json(&get(&app, &format!("/c/{german}/responses/{id}"), &editor).await?.1)?;
    assert_eq!(got["lang"], "fr");
    assert_eq!(got["fallback"], true);
    assert_eq!(got["text"], format!("Bonjour Yusuf, ici KARIM ({german})."));
    assert_eq!(got["empty"], serde_json::json!([]));
    // Contact sans nom ni langue : variable vide signalée, repli.
    let unknown = conversation(&pool, None, None).await?;
    let got = json(&get(&app, &format!("/c/{unknown}/responses/{id}"), &editor).await?.1)?;
    assert_eq!(
        (got["fallback"].clone(), got["empty"].clone()),
        (serde_json::json!(true), serde_json::json!(["contact.prenom"]))
    );
    assert_eq!(got["text"], format!("Bonjour , ici KARIM ({unknown})."));
    // Un nom affiché qui n'est pas un prénom (adresse, sigle, chiffres) : variable vide, signalée.
    for name in ["nadia@example.org", "M. Dupont", "Ali2 Ben", "A"] {
        let number = conversation(&pool, Some(name), Some("fr")).await?;
        let got = json(&get(&app, &format!("/c/{number}/responses/{id}"), &editor).await?.1)?;
        assert_eq!(got["empty"], serde_json::json!(["contact.prenom"]), "{name}");
    }
    // Demande du widget : le texte commun, sans formule d'email.
    let widget = conversation_on(&pool, Some("Yusuf"), Some("fr"), "widget").await?;
    let got = json(&get(&app, &format!("/c/{widget}/responses/{id}"), &editor).await?.1)?;
    assert_eq!(
        (got["text"].clone(), got["fallback"].clone()),
        (serde_json::json!("Voir l'aide."), serde_json::json!(false))
    );
    // Repli sur l'anglais quand il existe.
    assert_eq!(
        post(&app, &target, &editor, &revise("en", "", "2", "See the help page.", ""), true).await?.0,
        StatusCode::OK
    );
    let got = json(&get(&app, &format!("/c/{german}/responses/{id}"), &editor).await?.1)?;
    assert_eq!((got["lang"].clone(), got["fallback"].clone()), (serde_json::json!("en"), serde_json::json!(true)));
    Ok(())
}

/// AC-MACRO-11 : l'organisation choisit la langue proposée quand celle de la demande est inconnue.
#[tokio::test]
async fn ac_p1_t22_unknown_language_setting() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let editor = signed_in(&app, &pool, "karim@example.org", "kb_editor").await?;
    let agent = signed_in(&app, &pool, "aicha@example.org", "agent").await?;
    create(&app, &editor, "Horaires", "public").await?;
    let id = id_of(&pool, "Horaires").await?;
    let target = format!("/responses/{id}/revise");
    assert_eq!(post(&app, &target, &editor, &revise("en", "", "1", "See help.", ""), true).await?.0, StatusCode::OK);
    let unknown = conversation(&pool, None, None).await?;
    let insert = format!("/c/{unknown}/responses/{id}");
    let list = format!("/c/{unknown}/responses");
    // Sans choix : l'anglais, comme avant.
    assert_eq!(json(&get(&app, &insert, &agent).await?.1)?["lang"], "en");
    let setting = form(&[("unknown", "fr")]);
    assert_eq!(post(&app, "/responses/settings", &agent, &setting, true).await?.0, StatusCode::FORBIDDEN);
    for wrong in ["xx", "FR", "fr-FR"] {
        let sent = form(&[("unknown", wrong)]);
        assert_eq!(
            post(&app, "/responses/settings", &editor, &sent, true).await?.0,
            StatusCode::BAD_REQUEST,
            "{wrong}"
        );
    }
    assert_eq!(post(&app, "/responses/settings", &editor, &setting, true).await?.0, StatusCode::OK);
    let got = json(&get(&app, &insert, &agent).await?.1)?;
    assert_eq!((got["lang"].clone(), got["fallback"].clone()), (serde_json::json!("fr"), serde_json::json!(true)));
    assert_eq!(json(&get(&app, &list, &agent).await?.1)?["rows"][0]["pick"], "fr");
    // La langue d'origine des nouvelles réponses n'a pas bougé, et la page montre le choix.
    let page = get(&app, "/responses/new", &editor).await?.1;
    let chosen = page.split("name=\"unknown\"").nth(1).ok_or("réglage absent")?;
    let chosen = chosen.split("</select>").next().unwrap_or_default();
    assert!(chosen.contains("value=\"fr\" selected"), "{chosen}");
    let origin: String = sqlx::query_scalar("SELECT responses_source_lang FROM team_settings").fetch_one(&pool).await?;
    assert_eq!(origin, "fr");
    // Une fois, et seulement quand la valeur change, au journal.
    assert_eq!(post(&app, "/responses/settings", &editor, &setting, true).await?.0, StatusCode::OK);
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit.audit_log WHERE action = 'responses.unknown_lang_changed'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(count, 1);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t12_insert_list_and_refusals() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "aicha@example.org", "agent").await?;
    create(&app, &agent, "Zakat", "agents").await?;
    create(&app, &agent, "Adhan", "agents").await?;
    create(&app, &agent, "Ancienne", "agents").await?;
    let old = id_of(&pool, "Ancienne").await?;
    sqlx::query("UPDATE responses SET archived_at = now() WHERE id = $1::uuid").bind(&old).execute(&pool).await?;
    let number = conversation(&pool, Some("Nadia"), Some("fr")).await?;
    // La palette : réponses actives seulement, par titre.
    let (code, body) = get(&app, &format!("/c/{number}/responses"), &agent).await?;
    assert_eq!(code, StatusCode::OK, "{body}");
    let listed = json(&body)?;
    assert_eq!(listed["truncated"], false);
    let titles: Vec<String> = listed["rows"]
        .as_array()
        .ok_or("liste")?
        .iter()
        .filter_map(|r| r["title"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(titles, ["Adhan", "Zakat"]);
    assert_eq!(get(&app, &format!("/c/{number}/responses/{old}"), &agent).await?.0, StatusCode::CONFLICT);
    // Reprise d'un ancien outil et pas encore relue (P4-T3c) : pareil.
    sqlx::query("UPDATE responses SET to_review = true WHERE id = $1::uuid").bind(&old).execute(&pool).await?;
    assert_eq!(get(&app, &format!("/c/{number}/responses/{old}"), &agent).await?.0, StatusCode::CONFLICT);
    let missing = "00000000-0000-4000-8000-000000000000";
    assert_eq!(get(&app, &format!("/c/{number}/responses/{missing}"), &agent).await?.0, StatusCode::NOT_FOUND);
    let zakat = id_of(&pool, "Zakat").await?;
    assert_eq!(get(&app, &format!("/c/WS-999999/responses/{zakat}"), &agent).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(get(&app, &format!("/c/{number}/responses/pas-un-id"), &agent).await?.0, StatusCode::NOT_FOUND);
    // Rien n'est gardé en cache ; sans session, la connexion est demandée.
    for uri in [format!("/c/{number}/responses"), format!("/c/{number}/responses/{zakat}")] {
        let res =
            app.clone().oneshot(Request::get(&uri).header(header::COOKIE, &agent.cookies).body(Body::empty())?).await?;
        assert_eq!(res.headers().get(header::CACHE_CONTROL).and_then(|v| v.to_str().ok()), Some("no-store"), "{uri}");
        let anonymous = app.clone().oneshot(Request::get(&uri).body(Body::empty())?).await?;
        assert_eq!(anonymous.status(), StatusCode::SEE_OTHER, "{uri}");
    }
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    assert_eq!(get(&app, &format!("/c/{number}/responses"), &viewer).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(get(&app, &format!("/c/{number}/responses/{zakat}"), &viewer).await?.0, StatusCode::NOT_FOUND);
    Ok(())
}

/// La palette d'une demande propose les réponses à qui peut répondre (P1-T12d3) : la page porte l'adresse de la liste,
/// ses libellés traduits et la zone qui avertit après une insertion ; un observateur n'a ni l'une ni l'autre.
#[tokio::test]
async fn ac_p1_t12_palette_offers_responses() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "aicha@example.org", "agent").await?;
    let number = conversation(&pool, Some("Nadia"), Some("ar")).await?;
    let (code, page) = get(&app, &format!("/c/{number}"), &agent).await?;
    assert_eq!(code, StatusCode::OK);
    assert!(
        page.contains(&format!("<template id=\"palette-responses\" data-list=\"/c/{number}/responses\"")),
        "{page}"
    );
    assert!(page.contains("id=\"palette-responses-title\""), "{page}");
    assert!(page.contains("id=\"reply-insert-note\""), "{page}");
    assert!(page.contains("aria-describedby=\"reply-recipient address-alert reply-insert-note\""), "{page}");
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let (code, page) = get(&app, &format!("/c/{number}"), &viewer).await?;
    assert_eq!(code, StatusCode::OK);
    assert!(!page.contains("palette-responses"), "{page}");
    assert!(!page.contains("reply-insert-note"), "{page}");
    Ok(())
}

/// Actions d'une macro (P1-T12e4) : l'insertion les renvoie, libellées dans la langue de l'agent, pour les montrer
/// sous le champ de réponse ; une étiquette archivée ou un compte qui n'est plus assignable sont omis (l'envoi les
/// refuserait), une réponse sans action renvoie une liste vide.
#[tokio::test]
async fn ac_p1_t12_insert_returns_macro_actions() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "aicha@example.org", "agent").await?;
    signed_in(&app, &pool, "omar@example.org", "agent").await?;
    let other_id: String =
        sqlx::query_scalar("SELECT id::text FROM agents WHERE email = 'omar@example.org'").fetch_one(&pool).await?;
    let gone_id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role, disabled_at) VALUES ('ancien@example.org', 'ANCIEN', 'agent', now())
         RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let tag: String = sqlx::query_scalar(
        "INSERT INTO tags (slug, label, color) VALUES ('ecran', '{\"fr\":\"Écran\",\"ar\":\"شاشة\",\"en\":\"Screen\"}', '#336699')
         RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let old: String = sqlx::query_scalar(
        "INSERT INTO tags (slug, label, color, archived_at)
         VALUES ('ancien', '{\"fr\":\"Ancien\",\"ar\":\"قديم\",\"en\":\"Old\"}', '#336699', now()) RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    create(&app, &agent, "Écran noir", "agents").await?;
    let id = id_of(&pool, "Écran noir").await?;
    let number = conversation(&pool, Some("Yusuf"), Some("fr")).await?;
    let uri = format!("/c/{number}/responses/{id}");
    // Sans action : liste vide.
    let got = json(&get(&app, &uri, &agent).await?.1)?;
    assert_eq!(got["actions"], serde_json::json!([]));
    let set =
        "UPDATE responses SET action_tags = $2::uuid[], action_assign = $3, action_status = $4 WHERE id = $1::uuid";
    sqlx::query(set)
        .bind(&id)
        .bind(vec![tag.clone(), old.clone()])
        .bind("me")
        .bind("snooze:86400")
        .execute(&pool)
        .await?;
    let got = json(&get(&app, &uri, &agent).await?.1)?;
    assert_eq!(
        got["actions"],
        serde_json::json!([
            { "name": "macro_tag", "value": tag, "label": "Écran" },
            { "name": "macro_assign", "value": "me", "label": "moi" },
            { "name": "macro_status", "value": "snooze:86400", "label": "Mettre en pause pendant 1 jour" },
        ])
    );
    // Un autre agent, la résolution ; libellés en arabe pour un agent arabophone.
    sqlx::query(set).bind(&id).bind(vec![tag.clone()]).bind(&other_id).bind("resolve").execute(&pool).await?;
    let res = app
        .clone()
        .oneshot(
            Request::get(&uri)
                .header(header::COOKIE, &agent.cookies)
                .header(header::ACCEPT_LANGUAGE, "ar")
                .body(Body::empty())?,
        )
        .await?;
    let got = json(&String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?)?;
    assert_eq!(got["actions"][0]["label"], "شاشة");
    assert_eq!(got["actions"][1], serde_json::json!({ "name": "macro_assign", "value": other_id, "label": "OMAR" }));
    assert_eq!(
        got["actions"][2],
        serde_json::json!({ "name": "macro_status", "value": "resolve", "label": "إنهاء الطلب" })
    );
    assert_eq!(got["actions"].as_array().map(Vec::len), Some(3));
    // Compte désactivé : l'assignation est omise.
    sqlx::query(set).bind(&id).bind(Vec::<String>::new()).bind(&gone_id).bind(None::<String>).execute(&pool).await?;
    let got = json(&get(&app, &uri, &agent).await?.1)?;
    assert_eq!(got["actions"], serde_json::json!([]));
    Ok(())
}

/// P1-T21d (CIBLE §7) : une réponse type insérée est une proposition ; ses gestes « Modifier » et « Écarter » sont juste
/// sous le champ, cachés tant que rien n'est proposé (le navigateur les montre, test `ac_p1_t21_inserted_response_is_proposed`).
/// Ce sont des boutons à trait : le seul bouton plein reste « Envoyer à ». Un observateur n'en a pas.
#[tokio::test]
async fn ac_p1_t21_proposal_gestures_under_field() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "aicha@example.org", "agent").await?;
    let number = conversation(&pool, Some("Nadia"), Some("ar")).await?;
    let (_, page) = get(&app, &format!("/c/{number}"), &agent).await?;
    let (_, after) = page.split_once("<textarea id=\"reply-body\"").ok_or("champ absent")?;
    let (_, after) = after.split_once("</textarea>\n").ok_or("fin du champ")?;
    let (gestures, _) = after.split_once("</p>").ok_or("fin des gestes")?;
    assert_eq!(
        gestures,
        "<p class=\"prop-gestes\" id=\"prop-gestes\" data-morph-keep=\"hidden\" hidden data-note=\"Réponse proposée : Modifier ou Écarter\"><button type=\"button\" class=\"btn-2\" id=\"prop-edit\">Modifier</button> <button type=\"button\" class=\"btn-2\" id=\"prop-discard\">Écarter</button>",
        "{after}"
    );
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let (_, page) = get(&app, &format!("/c/{number}"), &viewer).await?;
    assert!(!page.contains("prop-gestes"), "{page}");
    Ok(())
}

/// Écran 08 (P1-T21f1, CIBLE §8) : la liste de la palette donne, pour chaque réponse, ses langues dans l'ordre de l'outil,
/// celles dont la traduction est à revoir (l'original a changé depuis), et la langue choisie d'office pour ce contact.
#[tokio::test]
async fn ac_p1_t21_insert_list_offers_languages() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let editor = signed_in(&app, &pool, "karim@example.org", "kb_editor").await?;
    create(&app, &editor, "Horaires", "public").await?;
    create(&app, &editor, "Adhan", "public").await?;
    let id = id_of(&pool, "Horaires").await?;
    let target = format!("/responses/{id}/revise");
    for (lang, expected, source, body) in [
        ("en", "", "1", "See the help page."),
        ("ar", "", "1", "انظر المساعدة."),
        ("fr", "1", "", "Voir l'aide, page des horaires."),
        ("en", "1", "2", "See the prayer times help page."),
    ] {
        let sent = revise(lang, expected, source, body, "");
        assert_eq!(post(&app, &target, &editor, &sent, true).await?.0, StatusCode::OK, "{lang} {expected}");
    }
    let arabic = conversation(&pool, Some("Yusuf"), Some("ar")).await?;
    let listed = json(&get(&app, &format!("/c/{arabic}/responses"), &editor).await?.1)?;
    let rows = listed["rows"].as_array().ok_or("liste")?;
    let horaires = rows.iter().find(|r| r["title"] == "Horaires").ok_or("Horaires")?;
    assert_eq!(
        horaires["langs"],
        serde_json::json!([
            { "code": "fr", "late": false },
            { "code": "ar", "late": true },
            { "code": "en", "late": false },
        ])
    );
    assert_eq!(
        (horaires["pick"].clone(), horaires["fallback"].clone()),
        (serde_json::json!("ar"), serde_json::json!(false))
    );
    // Le français seul : choisi d'office, en repli, pour un contact arabe.
    let adhan = rows.iter().find(|r| r["title"] == "Adhan").ok_or("Adhan")?;
    assert_eq!(adhan["langs"], serde_json::json!([{ "code": "fr", "late": false }]));
    assert_eq!((adhan["pick"].clone(), adhan["fallback"].clone()), (serde_json::json!("fr"), serde_json::json!(true)));
    // Langue inconnue : l'anglais, en repli.
    let unknown = conversation(&pool, Some("Nadia"), None).await?;
    let listed = json(&get(&app, &format!("/c/{unknown}/responses"), &editor).await?.1)?;
    let horaires = listed["rows"].as_array().ok_or("liste")?.iter().find(|r| r["title"] == "Horaires").ok_or("H")?;
    assert_eq!(
        (horaires["pick"].clone(), horaires["fallback"].clone()),
        (serde_json::json!("en"), serde_json::json!(true))
    );
    Ok(())
}

/// L'agent prend une autre langue que celle choisie d'office (`?lang=`) : pas de repli annoncé, mais une traduction à
/// revoir est signalée (`late`). Une langue que la réponse n'a pas, ou mal écrite, est refusée.
#[tokio::test]
async fn ac_p1_t21_insert_in_chosen_language() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let editor = signed_in(&app, &pool, "karim@example.org", "kb_editor").await?;
    create(&app, &editor, "Horaires", "public").await?;
    let id = id_of(&pool, "Horaires").await?;
    let target = format!("/responses/{id}/revise");
    for (lang, expected, source, body) in [("ar", "", "1", "انظر المساعدة."), ("fr", "1", "", "Voir l'aide.")]
    {
        let sent = revise(lang, expected, source, body, "");
        assert_eq!(post(&app, &target, &editor, &sent, true).await?.0, StatusCode::OK, "{lang}");
    }
    let french = conversation_on(&pool, Some("Nadia"), Some("fr"), "widget").await?;
    let got = json(&get(&app, &format!("/c/{french}/responses/{id}?lang=ar"), &editor).await?.1)?;
    assert_eq!(
        (got["lang"].clone(), got["fallback"].clone(), got["late"].clone(), got["text"].clone()),
        (
            serde_json::json!("ar"),
            serde_json::json!(false),
            serde_json::json!(true),
            serde_json::json!("انظر المساعدة.")
        )
    );
    // Sans choix : la langue du contact, à jour.
    let got = json(&get(&app, &format!("/c/{french}/responses/{id}"), &editor).await?.1)?;
    assert_eq!(
        (got["lang"].clone(), got["late"].clone(), got["text"].clone()),
        (serde_json::json!("fr"), serde_json::json!(false), serde_json::json!("Voir l'aide."))
    );
    // Choisir la langue du contact n'est pas un repli, même si elle n'est pas la sienne.
    let german = conversation_on(&pool, Some("Nadia"), Some("de"), "widget").await?;
    let got = json(&get(&app, &format!("/c/{german}/responses/{id}?lang=fr"), &editor).await?.1)?;
    assert_eq!((got["lang"].clone(), got["fallback"].clone()), (serde_json::json!("fr"), serde_json::json!(false)));
    // Une traduction faite sur le dernier français n'est pas à revoir.
    let sent = revise("en", "", "2", "See the help page.", "");
    assert_eq!(post(&app, &target, &editor, &sent, true).await?.0, StatusCode::OK);
    let got = json(&get(&app, &format!("/c/{french}/responses/{id}?lang=en"), &editor).await?.1)?;
    assert_eq!((got["lang"].clone(), got["late"].clone()), (serde_json::json!("en"), serde_json::json!(false)));
    for wrong in ["it", "xx-yy-zz", "", "fr&lang=fr", "fr-CA", "FR"] {
        let (code, body) = get(&app, &format!("/c/{french}/responses/{id}?lang={wrong}"), &editor).await?;
        assert_eq!(code, StatusCode::NOT_FOUND, "{wrong} {body}");
    }
    Ok(())
}

/// ADR 0022 : le dernier repli est la langue d'origine de la réponse, et « à revoir » se mesure à l'original.
#[tokio::test]
async fn ac_p1_t21_insert_falls_back_to_origin() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let editor = signed_in(&app, &pool, "karim@example.org", "kb_editor").await?;
    let id = arabic_original(&pool).await?;
    let german = conversation_on(&pool, Some("Nadia"), Some("de"), "widget").await?;
    let listed = json(&get(&app, &format!("/c/{german}/responses"), &editor).await?.1)?;
    let adhan = listed["rows"].as_array().ok_or("liste")?.iter().find(|r| r["title"] == "Adhan").ok_or("Adhan")?;
    assert_eq!(adhan["langs"], serde_json::json!([{ "code": "fr", "late": true }, { "code": "ar", "late": false }]));
    assert_eq!((adhan["pick"].clone(), adhan["fallback"].clone()), (serde_json::json!("ar"), serde_json::json!(true)));
    let got = json(&get(&app, &format!("/c/{german}/responses/{id}"), &editor).await?.1)?;
    assert_eq!(
        (got["lang"].clone(), got["fallback"].clone(), got["late"].clone()),
        (serde_json::json!("ar"), serde_json::json!(true), serde_json::json!(false))
    );
    let got = json(&get(&app, &format!("/c/{german}/responses/{id}?lang=fr"), &editor).await?.1)?;
    assert_eq!((got["lang"].clone(), got["late"].clone()), (serde_json::json!("fr"), serde_json::json!(true)));
    Ok(())
}

/// P1-T22j : un repli dit pourquoi. Langue de la demande inconnue : `unknown`, pour ne pas annoncer « pas de traduction
/// dans la langue de la demande » ; langue connue sans traduction, langue trouvée ou choisie par l'agent : non.
#[tokio::test]
async fn ac_p1_t22_fallback_tells_an_unknown_language() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let editor = signed_in(&app, &pool, "karim@example.org", "kb_editor").await?;
    create(&app, &editor, "Adhan", "public").await?;
    let id = id_of(&pool, "Adhan").await?;
    for (language, chosen, fallback, unknown) in [
        (None, "", true, true),
        (None, "?lang=fr", false, false),
        (Some("de"), "", true, false),
        (Some("fr"), "", false, false),
    ] {
        let number = conversation(&pool, Some("Nadia"), language).await?;
        let got = json(&get(&app, &format!("/c/{number}/responses/{id}{chosen}"), &editor).await?.1)?;
        assert_eq!(
            (got["fallback"].clone(), got["unknown"].clone()),
            (serde_json::json!(fallback), serde_json::json!(unknown)),
            "{language:?} {chosen}"
        );
    }
    let number = conversation(&pool, Some("Nadia"), None).await?;
    let (_, page) = get(&app, &format!("/c/{number}"), &editor).await?;
    assert!(page.contains("data-unknown=\"Langue de la demande inconnue. Langue du texte inséré :\""), "{page}");
    Ok(())
}

/// P1-T21f5 (ADR 0022 point 7) : le titre d'une traduction s'écrit sur la page de la réponse ; la liste d'insertion
/// donne le titre de la langue de l'interface s'il existe (sinon celui de l'original, avec sa langue) et tous les
/// titres, pour chercher dans chacun ; un titre mal formé est refusé et la saisie reste à l'écran.
#[tokio::test]
async fn ac_p1_t21_titles_per_language_in_list() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let editor = signed_in(&app, &pool, "karim@example.org", "kb_editor").await?;
    create(&app, &editor, "Horaires", "public").await?;
    let id = id_of(&pool, "Horaires").await?;
    let target = format!("/responses/{id}/revise");
    let titled = |lang: &str, title: &str, body: &str| {
        form(&[("lang", lang), ("expected", ""), ("source", "1"), ("title", title), ("body", body), ("email", "")])
    };
    let (code, _, html) = post(&app, &target, &editor, &titled("en", "two\tparts", "See."), true).await?;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains(r#"value="two	parts""#) && html.contains(r#"role="alert""#), "{html}");
    assert!(html.contains("de 1 à 80 caractères, sur une seule ligne."), "{html}");
    for sent in [titled("en", " Prayer times ", "See."), titled("ar", "", "انظر.")] {
        assert_eq!(post(&app, &target, &editor, &sent, true).await?.0, StatusCode::OK, "{sent}");
    }
    let titles: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT lang, title FROM response_revisions WHERE lang <> 'fr' ORDER BY lang")
            .fetch_all(&pool)
            .await?;
    assert_eq!(titles, [("ar".to_owned(), None), ("en".to_owned(), Some("Prayer times".to_owned()))]);
    let page = get(&app, &format!("/responses/{id}?lang=en"), &editor).await?.1;
    assert!(page.contains(r#"value="Prayer times""#), "{page}");
    let number = conversation(&pool, Some("Yusuf"), Some("ar")).await?;
    let list = format!("/c/{number}/responses");
    // Interface en français : le titre de l'original ; tous les titres pour la recherche.
    let listed = json(&get(&app, &list, &editor).await?.1)?;
    let row = listed["rows"].as_array().and_then(|rows| rows.first()).ok_or("ligne")?;
    assert_eq!(
        (row["title"].clone(), row["title_lang"].clone()),
        (serde_json::json!("Horaires"), serde_json::json!("fr"))
    );
    assert_eq!(row["titles"], serde_json::json!(["Horaires", "Prayer times"]));
    // Interface en anglais : le titre anglais.
    let request = Request::get(&list)
        .header(header::COOKIE, &editor.cookies)
        .header(header::ACCEPT_LANGUAGE, "en")
        .body(Body::empty())?;
    let res = app.clone().oneshot(request).await?;
    let listed = json(&String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?)?;
    let row = listed["rows"].as_array().and_then(|rows| rows.first()).ok_or("ligne")?;
    assert_eq!(
        (row["title"].clone(), row["title_lang"].clone()),
        (serde_json::json!("Prayer times"), serde_json::json!("en"))
    );
    Ok(())
}

/// P2-T6c (F-REPORT-3.2, AC-REPORT-6) : l'insertion dit quelle réponse et quelle langue, jamais le texte.
#[tokio::test]
async fn ac_p2_t6c_response_use_recorded_without_text() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let editor = signed_in(&app, &pool, "karim@example.org", "kb_editor").await?;
    let viewer = signed_in(&app, &pool, "lina@example.org", "viewer").await?;
    create(&app, &editor, "Horaires", "public").await?;
    let id = id_of(&pool, "Horaires").await?;
    let number = conversation(&pool, Some("Yusuf"), Some("fr")).await?;
    let target = format!("/c/{number}/responses/{id}/inserted");
    let recorded = || async {
        sqlx::query_as::<_, (String, String)>(
            "SELECT payload::text, actor_kind FROM conversation_events WHERE type = 'ResponseInserted' ORDER BY id",
        )
        .fetch_all(&pool)
        .await
    };
    // Lire le texte pour le relire n'écrit rien ; sans jeton CSRF, sans droit ou dans une langue absente non plus.
    assert_eq!(get(&app, &format!("/c/{number}/responses/{id}"), &editor).await?.0, StatusCode::OK);
    assert_eq!(post(&app, &target, &editor, "lang=fr", false).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(post(&app, &target, &viewer, "lang=fr", true).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(post(&app, &target, &editor, "lang=de", true).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(post(&app, &target, &editor, "", true).await?.0, StatusCode::BAD_REQUEST);
    assert_eq!(recorded().await?, vec![]);
    let version = || sqlx::query_scalar::<_, i64>("SELECT version::bigint FROM conversations").fetch_one(&pool);
    let before = version().await?;
    for _ in 0..2 {
        assert_eq!(post(&app, &target, &editor, "lang=fr", true).await?.0, StatusCode::NO_CONTENT);
    }
    let rows = recorded().await?;
    assert_eq!(rows.len(), 2);
    for (payload, actor) in rows {
        assert_eq!(json(&payload)?, serde_json::json!({ "response_id": id, "language": "fr" }));
        assert_eq!(actor, "agent");
    }
    // La demande ne change pas : une réponse en cours d'écriture ne devient pas périmée.
    assert_eq!(version().await?, before);
    Ok(())
}
