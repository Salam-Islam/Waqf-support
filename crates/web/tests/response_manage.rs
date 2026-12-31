//! P1-T12c3 : gérer une réponse depuis sa page : archiver, restaurer, marquer vérifiée, transférer le responsable,
//! changer la portée et la marque officielle. Données inventées, domaines example.*.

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
    id: String,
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
    Ok(Agent { id, cookies: format!("{csrf}; {session}"), token })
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

async fn row(pool: &PgPool, id: &str) -> R<(String, String, bool, bool, i64)> {
    Ok(sqlx::query_as(
        "SELECT owner_id::text, scope, official, archived_at IS NOT NULL,
                (extract(epoch FROM verified_at) * 1000000)::bigint FROM responses WHERE id = $1::uuid",
    )
    .bind(id)
    .fetch_one(pool)
    .await?)
}

async fn actions(pool: &PgPool, id: &str) -> R<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT action FROM audit.audit_log WHERE target = 'response:' || $1 AND action <> 'response.created' ORDER BY seq",
    )
    .bind(id)
    .fetch_all(pool)
    .await?)
}

fn manage(action: &str) -> String {
    form(&[("action", action)])
}

#[tokio::test]
async fn ac_p1_t12_response_manage_archive_restore_verify() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = signed_in(&app, &pool, "aicha@example.org", "agent").await?;
    create(&app, &owner, "Mot de passe oublié", "agents").await?;
    let id = id_of(&pool, "Mot de passe oublié").await?;
    let (page, target) = (format!("/responses/{id}"), format!("/responses/{id}/manage"));
    sqlx::query("UPDATE responses SET verified_at = '2026-01-02T03:04:05Z' WHERE id = $1::uuid")
        .bind(&id)
        .execute(&pool)
        .await?;
    let html = get(&app, &page, &owner).await?.1;
    assert!(
        html.contains("Responsable : <bdi>AICHA</bdi>")
            && html.contains("Vérifiée le <time datetime=\"2026-01-02\">2 janvier 2026<"),
        "{html}"
    );
    assert!(html.contains("Marquer vérifiée") && html.contains("Archiver") && !html.contains("Restaurer"), "{html}");
    assert!(!html.contains(r#"name="owner""#) && !html.contains(r#"value="scope""#), "gestes du rédacteur : {html}");
    // Sans jeton CSRF : rien ne change.
    assert_eq!(post(&app, &target, &owner, &manage("verify"), false).await?.0, StatusCode::FORBIDDEN);
    let (code, location, _) = post(&app, &target, &owner, &manage("verify"), true).await?;
    assert_eq!((code, location), (StatusCode::OK, Some(page.clone())));
    assert_eq!(row(&pool, &id).await?.4, NOW);
    assert!(get(&app, &page, &owner).await?.1.contains(r#"datetime="2026-11-30""#));
    assert_eq!(post(&app, &target, &owner, &manage("archive"), true).await?.0, StatusCode::OK);
    assert!(row(&pool, &id).await?.3, "archivée");
    let html = get(&app, &page, &owner).await?.1;
    assert!(
        html.contains("Restaurer") && !html.contains("Marquer vérifiée") && !html.contains(r#"value="archive""#),
        "{html}"
    );
    let (code, _, html) = post(&app, &target, &owner, &manage("verify"), true).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("restaurez-la"), "{html}");
    assert_eq!(post(&app, &target, &owner, &manage("restore"), true).await?.0, StatusCode::OK);
    assert!(!row(&pool, &id).await?.3, "restaurée");
    assert_eq!(actions(&pool, &id).await?, ["response.verified", "response.archived", "response.restored"]);
    // Un collègue lit, sans aucun geste, et ses envois sont refusés.
    let colleague = signed_in(&app, &pool, "samir@example.org", "agent").await?;
    let html = get(&app, &page, &colleague).await?.1;
    assert!(html.contains("Responsable : <bdi>AICHA</bdi>") && !html.contains(r#"name="action""#), "{html}");
    let (code, _, html) = post(&app, &target, &colleague, &manage("archive"), true).await?;
    assert_eq!(code, StatusCode::FORBIDDEN);
    assert!(html.contains("seuls les rédacteurs modifient"), "{html}");
    assert!(!row(&pool, &id).await?.3);
    assert_eq!(post(&app, &target, &owner, &manage("supprimer"), true).await?.0, StatusCode::BAD_REQUEST);
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    assert_eq!(post(&app, &target, &viewer, &manage("archive"), true).await?.0, StatusCode::NOT_FOUND);
    let unknown = "/responses/00000000-0000-4000-8000-000000000000/manage";
    assert_eq!(post(&app, unknown, &owner, &manage("archive"), true).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(actions(&pool, &id).await?.len(), 3);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t12_response_manage_owner_and_scope() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    // Un administrateur : la réponse réservée aux agents d'un collègue ne s'ouvre pas à un autre rédacteur.
    let editor = signed_in(&app, &pool, "karim@example.org", "admin").await?;
    let owner = signed_in(&app, &pool, "aicha@example.org", "agent").await?;
    let next = signed_in(&app, &pool, "samir@example.org", "agent").await?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    create(&app, &owner, "Changer d'adresse", "agents").await?;
    let id = id_of(&pool, "Changer d'adresse").await?;
    let (page, target) = (format!("/responses/{id}"), format!("/responses/{id}/manage"));
    // Le responsable n'a ni transfert ni portée : refusés s'il les envoie quand même.
    let transfer = |to: &str| form(&[("action", "owner"), ("owner", to)]);
    let (code, _, html) = post(&app, &target, &owner, &transfer(&next.id), true).await?;
    assert_eq!(code, StatusCode::FORBIDDEN);
    assert!(html.contains("seuls les rédacteurs transfèrent"), "{html}");
    let public = form(&[("action", "scope"), ("scope", "public"), ("official", "on")]);
    assert_eq!(post(&app, &target, &owner, &public, true).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(row(&pool, &id).await?.0, owner.id);
    // Le rédacteur voit les comptes qui peuvent tenir une réponse, le responsable actuel choisi.
    let html = get(&app, &page, &editor).await?.1;
    assert!(html.contains(&format!(r#"<option value="{}" dir="auto" selected>AICHA</option>"#, owner.id)), "{html}");
    assert!(
        html.contains(&format!(r#"<option value="{}" dir="auto">SAMIR</option>"#, next.id))
            && !html.contains(">V</option>")
            && !html.contains(r#"<option value="" selected>"#),
        "{html}"
    );
    assert!(html.contains(r#"name="official""#) && html.contains("Transférer"), "{html}");
    let (code, _, html) = post(&app, &target, &editor, &transfer(&viewer.id), true).await?;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("ce compte ne peut pas tenir"), "{html}");
    assert_eq!(post(&app, &target, &editor, &transfer("pas-un-id"), true).await?.0, StatusCode::BAD_REQUEST);
    assert_eq!(post(&app, &target, &editor, &transfer(""), true).await?.0, StatusCode::BAD_REQUEST);
    // Compte désactivé : refusé comme cible ; responsable désactivé : le choix part d'une option vide.
    let gone = signed_in(&app, &pool, "omar@example.org", "agent").await?;
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid").bind(&gone.id).execute(&pool).await?;
    assert_eq!(post(&app, &target, &editor, &transfer(&gone.id), true).await?.0, StatusCode::UNPROCESSABLE_ENTITY);
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid").bind(&owner.id).execute(&pool).await?;
    let html = get(&app, &page, &editor).await?.1;
    assert!(html.contains(r#"<option value="" selected></option>"#) && !html.contains(" selected>AICHA"), "{html}");
    sqlx::query("UPDATE agents SET disabled_at = NULL WHERE id = $1::uuid").bind(&owner.id).execute(&pool).await?;
    assert_eq!(post(&app, &target, &editor, &transfer(&next.id), true).await?.0, StatusCode::OK);
    assert_eq!(row(&pool, &id).await?.0, next.id);
    assert!(get(&app, &page, &editor).await?.1.contains("Responsable : <bdi>SAMIR</bdi>"));
    let bad = form(&[("action", "scope"), ("scope", "tous")]);
    assert_eq!(post(&app, &target, &editor, &bad, true).await?.0, StatusCode::BAD_REQUEST);
    // Quelqu'un tient la réponse verrouillée : refus « réessayez », rien n'est écrit.
    let mut held = pool.begin().await?;
    sqlx::query("SELECT 1 FROM responses WHERE id = $1::uuid FOR UPDATE").bind(&id).execute(&mut *held).await?;
    let (code, _, html) = post(&app, &target, &editor, &public, true).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("réessayez"), "{html}");
    held.rollback().await?;
    assert_eq!(post(&app, &target, &editor, &public, true).await?.0, StatusCode::OK);
    let (_, scope, official, ..) = row(&pool, &id).await?;
    assert_eq!((scope.as_str(), official), ("public", true));
    let html = get(&app, &page, &editor).await?.1;
    assert!(html.contains(r#"value="public" checked"#) && html.contains(r#"name="official" checked"#), "{html}");
    // « Après action » : marquée, dite en tête de page, puis démarquée avec la portée suivante.
    assert!(!html.contains(r#"name="after_action" checked"#), "{html}");
    let after = form(&[("action", "scope"), ("scope", "public"), ("official", "on"), ("after_action", "on")]);
    assert_eq!(post(&app, &target, &next, &after, true).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(post(&app, &target, &editor, &after, true).await?.0, StatusCode::OK);
    let html = get(&app, &page, &editor).await?.1;
    assert!(html.contains(r#"name="after_action" checked"#), "{html}");
    assert!(html.contains(r#"<span class="mark mark-status">Après action</span>"#), "{html}");
    // Une page ouverte avant la marque, renvoyée telle quelle, la laisse ; la décocher la retire.
    assert_eq!(post(&app, &target, &editor, &public, true).await?.0, StatusCode::OK);
    let html = get(&app, &page, &editor).await?.1;
    assert!(html.contains(r#"name="after_action_seen" value="on""#), "{html}");
    let off = form(&[("action", "scope"), ("scope", "public"), ("official", "on"), ("after_action_seen", "on")]);
    assert_eq!(post(&app, &target, &editor, &off, true).await?.0, StatusCode::OK);
    assert!(!get(&app, &page, &editor).await?.1.contains("after_action_seen"));
    // Devenue publique, le responsable lui-même ne l'archive plus ; décocher « officielle » repasse par le rédacteur.
    assert_eq!(post(&app, &target, &next, &manage("archive"), true).await?.0, StatusCode::FORBIDDEN);
    let agents = form(&[("action", "scope"), ("scope", "agents")]);
    assert_eq!(post(&app, &target, &editor, &agents, true).await?.0, StatusCode::OK);
    let (_, scope, official, ..) = row(&pool, &id).await?;
    assert_eq!((scope.as_str(), official), ("agents", false));
    assert_eq!(post(&app, &target, &editor, &manage("archive"), true).await?.0, StatusCode::OK);
    let html = get(&app, &page, &editor).await?.1;
    assert!(!html.contains(r#"name="owner""#) && html.contains("Restaurer"), "archivée : seulement restaurer : {html}");
    let (code, _, html) = post(&app, &target, &editor, &transfer(&owner.id), true).await?;
    assert_eq!(code, StatusCode::CONFLICT);
    assert!(html.contains("restaurez-la"), "{html}");
    assert_eq!(
        actions(&pool, &id).await?,
        [
            "response.owner_changed",
            "response.scope_changed",
            "response.scope_changed",
            "response.scope_changed",
            "response.scope_changed",
            "response.scope_changed",
            "response.archived"
        ]
    );
    Ok(())
}

/// Actions d'une macro (P1-T12e) : la page offre à qui peut modifier la réponse les étiquettes actives, l'assignation
/// (à soi ou à un agent) et le statut après l'envoi ; l'enregistrement est relu sur la page et audité ; une valeur hors
/// liste est refusée sans rien écrire ; un autre agent ne voit pas le formulaire et son envoi est refusé.
#[tokio::test]
async fn ac_p1_t12_macro_actions_edited_on_page() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = signed_in(&app, &pool, "aicha@example.org", "agent").await?;
    let other = signed_in(&app, &pool, "samir@example.org", "agent").await?;
    let tag: String = sqlx::query_scalar(
        "INSERT INTO tags (slug, label, color) VALUES ('ecran', '{\"fr\":\"Écran\",\"ar\":\"شاشة\",\"en\":\"Screen\"}', '#336699')
         RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO tags (slug, label, color, archived_at)
         VALUES ('ancien', '{\"fr\":\"Ancien\",\"ar\":\"قديم\",\"en\":\"Old\"}', '#336699', now())",
    )
    .execute(&pool)
    .await?;
    create(&app, &owner, "Écran noir", "agents").await?;
    let id = id_of(&pool, "Écran noir").await?;
    let (page, target) = (format!("/responses/{id}"), format!("/responses/{id}/manage"));
    let (_, html) = get(&app, &page, &owner).await?;
    let section = html.split("id=\"macro-actions\"").nth(1).ok_or("section des actions")?;
    assert!(section.contains(&format!("name=\"tag\" value=\"{tag}\"")), "{section}");
    assert!(section.contains("Écran") && !section.contains("Ancien"), "étiquettes actives seulement : {section}");
    assert!(!section.contains("indisponible"), "rien d'indisponible : {section}");
    assert!(section.contains("value=\"me\"") && section.contains(&format!("value=\"{}\"", other.id)), "{section}");
    assert!(section.contains("value=\"resolve\"") && section.contains("value=\"snooze:3600\""), "{section}");
    let save = form(&[("action", "actions"), ("tag", &tag), ("assign", "me"), ("status", "snooze:86400")]);
    let (code, location, _) = post(&app, &target, &owner, &save, true).await?;
    assert_eq!((code, location.as_deref()), (StatusCode::OK, Some(page.as_str())));
    let stored: (Vec<String>, Option<String>, Option<String>) =
        sqlx::query_as("SELECT action_tags::text[], action_assign, action_status FROM responses WHERE id = $1::uuid")
            .bind(&id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stored, (vec![tag.clone()], Some("me".to_owned()), Some("snooze:86400".to_owned())));
    let (_, html) = get(&app, &page, &owner).await?;
    let section = html.split("id=\"macro-actions\"").nth(1).ok_or("section des actions")?;
    assert!(section.contains(&format!("value=\"{tag}\" checked")), "{section}");
    assert!(
        section.contains("value=\"me\" selected") && section.contains("value=\"snooze:86400\" selected"),
        "{section}"
    );
    // P2-T40a : le choix suit les durées réglées ; celle que la réponse porte déjà reste choisie, à la fin s'il le faut.
    let mut conn = pool.acquire().await?;
    sqlx::raw_sql(
        "UPDATE service_settings SET pauses_version = 9, pause_usual_hours = 48, pause_2_hours = 2, pause_3_hours = 0",
    )
    .execute(&mut *conn)
    .await?;
    let admin = signed_in(&app, &pool, "admin@example.org", "admin").await?;
    assert_eq!(get(&app, "/admin", &admin).await?.0, StatusCode::OK, "la page des réglages relit la base");
    let (_, html) = get(&app, &page, &owner).await?;
    let section = html.split("id=\"macro-actions\"").nth(1).ok_or("section des actions")?;
    let durations: Vec<&str> = section
        .split("<option value=\"snooze:")
        .skip(1)
        .filter_map(|o| o.split_once("</option>").map(|(o, _)| o))
        .collect();
    let wanted = ["7200\">Mettre en pause pendant 2 heures", "172800\">Mettre en pause pendant 2 jours"];
    assert_eq!(durations.get(..2), Some(&wanted[..]), "{durations:?}");
    assert_eq!(durations.last(), Some(&"86400\" selected>Mettre en pause pendant 1 jour"), "{durations:?}");
    assert_eq!(durations.len(), 5, "{durations:?}");
    assert_eq!(post(&app, &target, &owner, &save, true).await?.0, StatusCode::OK, "elle s'enregistre encore");
    // Étiquette archivée et compte désactivé après l'enregistrement : toujours montrés, choisis et marqués
    // indisponibles ; les enregistrer de nouveau est refusé (422) au lieu de les effacer sans le dire.
    let gone = signed_in(&app, &pool, "nour@example.org", "agent").await?;
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid").bind(&gone.id).execute(&pool).await?;
    sqlx::query("UPDATE tags SET archived_at = now() WHERE id = $1::uuid").bind(&tag).execute(&pool).await?;
    sqlx::query("UPDATE responses SET action_assign = $2 WHERE id = $1::uuid")
        .bind(&id)
        .bind(&gone.id)
        .execute(&pool)
        .await?;
    let (_, html) = get(&app, &page, &owner).await?;
    let section = html.split("id=\"macro-actions\"").nth(1).ok_or("section des actions")?;
    assert!(
        section.contains(&format!("value=\"{tag}\" checked"))
            && section.contains("<span dir=\"auto\">Écran</span> (indisponible, à retirer)"),
        "{section}"
    );
    assert!(
        section.contains(&format!("value=\"{}\" selected dir=\"auto\">indisponible, à retirer", gone.id)),
        "{section}"
    );
    let (code, _, html) =
        post(&app, &target, &owner, &form(&[("action", "actions"), ("assign", &gone.id)]), true).await?;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("compte indisponible"), "{html}");
    sqlx::query("UPDATE tags SET archived_at = NULL WHERE id = $1::uuid").bind(&tag).execute(&pool).await?;
    // Valeur hors liste : 422, rien n'a changé. Aucune action : tout est retiré (champs vides).
    let bad = form(&[("action", "actions"), ("status", "spam")]);
    assert_eq!(post(&app, &target, &owner, &bad, true).await?.0, StatusCode::UNPROCESSABLE_ENTITY);
    let (code, _, html) = post(
        &app,
        &target,
        &owner,
        &form(&[("action", "actions"), ("tag", "0190a8f0-0000-7000-8000-0000000000ff")]),
        true,
    )
    .await?;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("étiquette"), "{html}");
    let none = form(&[("action", "actions"), ("assign", ""), ("status", "")]);
    assert_eq!(post(&app, &target, &owner, &none, true).await?.0, StatusCode::OK);
    let cleared: (i32, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT cardinality(action_tags), action_assign, action_status FROM responses WHERE id = $1::uuid",
    )
    .bind(&id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(cleared, (0, None, None));
    // Un autre agent : ni formulaire, ni écriture.
    let (_, html) = get(&app, &page, &other).await?;
    assert!(!html.contains("id=\"macro-actions\""), "{html}");
    assert_eq!(post(&app, &target, &other, &save, true).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(actions(&pool, &id).await?, ["response.actions_changed"; 3]);
    Ok(())
}

/// Décision du 23 déc. 2026 : avec le seul droit « modifier le bot » (D10), la réponse réservée aux agents d'un collègue
/// se lit sans aucun formulaire et chaque envoi est refusé ; un administrateur la gère.
#[tokio::test]
async fn ac_p1_t12_colleague_agent_only_response_has_no_forms() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = signed_in(&app, &pool, "aicha@example.org", "agent").await?;
    create(&app, &owner, "La sienne", "agents").await?;
    let id = id_of(&pool, "La sienne").await?;
    let (page, target) = (format!("/responses/{id}"), format!("/responses/{id}/manage"));
    let bot = signed_in(&app, &pool, "karim@example.org", "agent").await?;
    sqlx::query("INSERT INTO agent_grants (agent_id, grant_name, granted_at) VALUES ($1::uuid, 'bot_edit', now())")
        .bind(&bot.id)
        .execute(&pool)
        .await?;
    let before = row(&pool, &id).await?;
    let html = get(&app, &page, &bot).await?.1;
    for gesture in [r#"name="action""#, r#"name="body""#, r#"name="owner""#] {
        assert!(!html.contains(gesture), "{gesture} : {html}");
    }
    let sent = [
        manage("archive"),
        manage("verify"),
        form(&[("action", "owner"), ("owner", &bot.id)]),
        form(&[("action", "scope"), ("scope", "public")]),
    ];
    for body in sent {
        assert_eq!(post(&app, &target, &bot, &body, true).await?.0, StatusCode::FORBIDDEN, "{body}");
    }
    let revise = form(&[("lang", "fr"), ("expected", "1"), ("body", "Réécrite")]);
    assert_eq!(post(&app, &format!("{page}/revise"), &bot, &revise, true).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(row(&pool, &id).await?, before);
    assert!(actions(&pool, &id).await?.is_empty());
    let admin = signed_in(&app, &pool, "nadia@example.org", "admin").await?;
    assert!(get(&app, &page, &admin).await?.1.contains(r#"name="owner""#));
    assert_eq!(post(&app, &target, &admin, &manage("archive"), true).await?.0, StatusCode::OK);
    Ok(())
}

/// P4-T3c : une réponse reprise d'un ancien outil se voit dans « À revoir », se modifie, et ne sert qu'une fois mise en
/// service.
#[tokio::test]
async fn ac_p4_t3_response_to_review_is_put_in_service() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = signed_in(&app, &pool, "aicha@example.org", "agent").await?;
    create(&app, &owner, "Écran noir", "agents").await?;
    let id = id_of(&pool, "Écran noir").await?;
    sqlx::query("UPDATE responses SET to_review = true, archived_at = now() WHERE id = $1::uuid")
        .bind(&id)
        .execute(&pool)
        .await?;
    let (page, target) = (format!("/responses/{id}"), format!("/responses/{id}/manage"));
    let html = get(&app, &page, &owner).await?.1;
    assert_eq!(html.matches("À relire").count(), 2, "dans la liste et sur la page : {html}");
    assert!(html.contains("Mettre en service") && html.contains("Modifier") && html.contains(r#"value="archive""#));
    assert!(!html.contains("Marquer vérifiée") && !html.contains("Restaurer") && !html.contains("Archivée"), "{html}");
    assert!(!html.contains("Vérifiée le") && !html.contains("<time"), "personne ne l'a relue : {html}");
    let late = get(&app, "/responses?view=late", &owner).await?.1;
    assert!(late.contains("Écran noir") && late.contains(r#"À revoir <span class="count">1</span>"#), "{late}");
    // Un collègue sait pourquoi elle ne sert pas, sans pouvoir la mettre en service.
    let colleague = signed_in(&app, &pool, "samir@example.org", "agent").await?;
    let html = get(&app, &page, &colleague).await?.1;
    assert!(html.contains("ancien outil") && !html.contains("Mettre en service"), "{html}");
    let done = "Réponse en service";
    let told = format!("{page}?done=service");
    assert!(!get(&app, &told, &owner).await?.1.contains(done), "pas encore en service");
    let (code, location, _) = post(&app, &target, &owner, &manage("restore"), true).await?;
    assert_eq!((code, location), (StatusCode::OK, Some(told.clone())));
    let html = get(&app, &told, &owner).await?.1;
    assert!(!html.contains("À relire") && html.contains("Marquer vérifiée"), "{html}");
    assert!(html.contains(&format!(r#"<p role="status" class="fait">{done}"#)), "{html}");
    assert!(!get(&app, &page, &owner).await?.1.contains(done), "seulement à l'adresse d'après le geste");
    assert_eq!(row(&pool, &id).await?.4, NOW);
    assert_eq!(actions(&pool, &id).await?, ["response.reviewed"]);
    assert!(get(&app, "/responses?view=late", &owner).await?.1.contains(r#"À revoir <span class="count">0</span>"#));
    Ok(())
}
