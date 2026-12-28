//! P2-T8a : page `/admin/settings` (délais, objectifs, clôture automatique, durées de conservation). Le quotidien
//! s'enregistre d'un geste (D17) ; ce qui ferme ou supprime passe par une confirmation et la clé du propriétaire (D20).
//! Données inventées, domaines example.*.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use data_encoding::BASE64URL_NOPAD;
use domain::Timestamp;
use sqlx::PgPool;
use store::sessions::{ReauthPurpose, ReauthTokenHash};
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;
const TOKEN: [u8; 32] = [7; 32];
const FORM: &str = "application/x-www-form-urlencoded";
const PAGE: &str = "/admin/settings";
const LASTING: &str = "/admin/settings/lasting";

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
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router(settings, pool.clone(), clock)?)
}

/// Compte `email` de rôle `role` ; avec `session`, une session complète ouverte à NOW (jeton `[seed; 32]`).
async fn account(pool: &PgPool, email: &str, role: &str, session: Option<u8>) -> R<(String, String)> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role, created_at) VALUES ($1, $1, $2::agent_role, '2026-01-01')
         RETURNING id::text",
    )
    .bind(email)
    .bind(role)
    .fetch_one(pool)
    .await?;
    let Some(seed) = session else { return Ok((id, String::new())) };
    sqlx::query(
        "INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind)
         VALUES (sha256($1), $2::uuid, to_timestamp($3 / 1000000), to_timestamp($3 / 1000000),
                 to_timestamp($3 / 1000000) + interval '15 minutes', 'full')",
    )
    .bind([seed; 32].as_slice())
    .bind(&id)
    .bind(NOW)
    .execute(pool)
    .await?;
    Ok((id, format!("__Host-sid={}", BASE64URL_NOPAD.encode(&[seed; 32]))))
}

/// État laissé par une ré-authentification réussie à NOW de la session de `email`, pour `purpose`.
async fn reauthenticated(pool: &PgPool, email: &str, purpose: ReauthPurpose) -> R<()> {
    sqlx::query(
        "UPDATE sessions SET reauth_at = to_timestamp($1::bigint / 1000000), reauth_token_hash = $2
         WHERE agent_id = (SELECT id FROM agents WHERE email = $3)",
    )
    .bind(NOW)
    .bind(ReauthTokenHash::of(&TOKEN, purpose).as_bytes().as_slice())
    .bind(email)
    .execute(pool)
    .await?;
    Ok(())
}

async fn send(app: &Router, req: Request<Body>) -> R<(StatusCode, String)> {
    read(app.clone().oneshot(req).await?).await
}

async fn read(res: Response) -> R<(StatusCode, String)> {
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

async fn get(app: &Router, path: &str, session: &str) -> R<(StatusCode, String)> {
    send(app, Request::get(path).header(header::COOKIE, session).body(Body::empty())?).await
}

/// Envoi avec CSRF (JSON si le corps en est) et, si `token`, le jeton de ré-authentification.
async fn post(app: &Router, path: &str, session: &str, body: &str, token: bool) -> R<(StatusCode, String)> {
    read(answer(app, path, session, body, token).await?).await
}

async fn answer(app: &Router, path: &str, session: &str, body: &str, token: bool) -> R<Response> {
    let res = app.clone().oneshot(Request::get("/login").header(header::COOKIE, session).body(Body::empty())?).await?;
    let cookie = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let csrf = after.split('"').next().ok_or("jeton mal formé")?;
    let mut req = Request::post(path)
        .header(header::COOKIE, format!("{cookie}; {session}"))
        .header("HX-CSRF", csrf)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, if body.starts_with('{') { "application/json" } else { FORM });
    if token {
        req = req.header("X-Waqf-Reauth", BASE64URL_NOPAD.encode(&TOKEN));
    }
    Ok(app.clone().oneshot(req.body(Body::from(body.to_owned()))?).await?)
}

/// Formulaire du quotidien : résolution automatique, annulation, puis les mêmes objectifs pour chaque priorité.
fn everyday(version: i64, resolve: &str, cancel: &str, first: u32, resolution: u32) -> String {
    let mut form = format!("version={version}&auto_resolve_hours={resolve}&reply_cancel_secs={cancel}");
    for priority in ["low", "normal", "high", "urgent"] {
        form += &format!("&sla_{priority}_first_hours={first}&sla_{priority}_resolution_hours={resolution}");
    }
    form
}

async fn versions(pool: &PgPool) -> R<(i64, i64)> {
    Ok(sqlx::query_as("SELECT everyday_version, lasting_version FROM service_settings").fetch_one(pool).await?)
}

/// D17 et D20 : un agent ne voit ni la page ni son lien ; un administrateur règle le quotidien et lit le reste ; le
/// propriétaire règle tout. Chaque champ porte ses bornes et la valeur conseillée, dans les trois langues.
#[tokio::test]
async fn ac_p2_t8a_settings_page_by_role() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let lasting = format!("{LASTING}?auto_close_hours=720&raw_days=90&sent_file_days=365");
    let body = r#"{"version":0,"auto_close_hours":720,"raw_days":90,"sent_file_days":365}"#;
    for (seed, role) in [(1, "agent"), (2, "viewer")] {
        let (_, who) = account(&pool, &format!("{role}@example.org"), role, Some(seed)).await?;
        for path in [PAGE, lasting.as_str()] {
            assert_eq!(get(&app, path, &who).await?.0, StatusCode::NOT_FOUND, "{role} {path}");
        }
        assert_eq!(post(&app, PAGE, &who, &everyday(0, "48", "5", 1, 2), false).await?.0, StatusCode::NOT_FOUND);
        assert_eq!(post(&app, LASTING, &who, body, true).await?.0, StatusCode::NOT_FOUND);
        assert_eq!(get(&app, "/admin", &who).await?.0, StatusCode::NOT_FOUND);
    }
    let (_, admin) = account(&pool, "a@example.org", "admin", Some(3)).await?;
    let (status, html) = get(&app, PAGE, &admin).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(get(&app, "/admin", &admin).await?.1.contains(r#"href="/admin/settings#"#), "lien dans les réglages");
    let field = r#"name="auto_resolve_hours" value="168" min="24" max="8760""#;
    assert!(html.contains(field) && html.contains("Conseillé : 720."), "{html}");
    assert!(html.contains("Seul un propriétaire") && !html.contains(r#"class="button-neutral">Voir"#), "{html}");
    assert_eq!(html.matches(" disabled placeholder=").count(), 3);
    assert_eq!(get(&app, &lasting, &admin).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(post(&app, LASTING, &admin, body, true).await?.0, StatusCode::NOT_FOUND);
    let (_, owner) = account(&pool, "o@example.org", "owner", Some(4)).await?;
    for (language, title) in
        [("fr", "Délais et conservation"), ("en", "Delays and retention"), ("ar", "المُهل ومدد الحفظ")]
    {
        let html = get(&app, PAGE, &format!("{owner}; __Host-waqf-lang={language}")).await?.1;
        assert!(html.contains(&format!("<h1>{title}</h1>")), "{language} : {html}");
        assert!(!html.contains("setting-") && !html.contains(">settings-"), "clé non traduite, {language}");
        assert_eq!(html.matches("disabled placeholder").count(), 0);
    }
    assert_eq!(versions(&pool).await?, (0, 0));
    Ok(())
}

/// Le quotidien : enregistré et dit ; une valeur refusée nomme son réglage et garde la saisie ; une page périmée est
/// refusée et montre les valeurs en vigueur. Les écrans suivent sans redémarrer.
#[tokio::test]
async fn ac_p2_t8a_everyday_saved_or_explained() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, admin) = account(&pool, "a@example.org", "admin", Some(1)).await?;
    sqlx::query(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, created_at, status_since)
         SELECT id, 'email', 'open', t, t FROM c, (SELECT to_timestamp($1 / 1000000) - interval '10 hours' AS t) AS at",
    )
    .bind(NOW)
    .execute(&pool)
    .await?;
    let late = async || {
        Ok::<_, Box<dyn Error>>(get(&app, "/inbox?view=unassigned", &admin).await?.1.contains("mark mark-late"))
    };
    assert!(!late().await?, "objectif de 24 heures");

    let (status, html) = post(&app, PAGE, &admin, &everyday(0, "48", "5", 2, 8), false).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"role="status" class="fait">Réglages enregistrés."#), "{html}");
    assert!(html.contains(r#"value="48" min="24""#), "{html}");
    assert!(html.contains(r#"name="version" value="1""#), "{html}");
    assert!(late().await?, "les écrans suivent l'objectif enregistré");
    let (status, html) = post(&app, PAGE, &admin, &everyday(1, "48", "5", 2, 8), false).await?;
    assert_eq!((status, html.contains("Aucun changement")), (StatusCode::OK, true));

    for (form, message, kept) in [
        (everyday(1, "3", "7", 2, 8), "Valeur hors des limites : Résoudre une demande", r#"value="3""#),
        (everyday(1, "48", "", 2, 8), "Valeur hors des limites : Délai pour annuler", r#"value="48""#),
        (everyday(1, "48", "%3Cb", 2, 8), "Valeur hors des limites : Délai pour annuler", r#"value="48""#),
        (everyday(1, "48", "7", 9, 8), "La première réponse ne peut pas venir après la résolution", r#"value="9""#),
    ] {
        let (status, html) = post(&app, PAGE, &admin, &form, false).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{form}");
        assert!(html.contains(message) && html.contains(kept), "{form} : {html}");
        assert_eq!(html.matches(r#"aria-invalid="true""#).count(), 1, "le champ à corriger");
        assert!(!html.contains(r#"value="<b""#), "échappé");
    }
    for stale in [everyday(0, "72", "5", 2, 8), everyday(1, "72", "5", 2, 8).replace("version=1&", "")] {
        let (status, html) = post(&app, PAGE, &admin, &stale, false).await?;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(html.contains(r#"tabindex="-1" autofocus>Un collègue a changé"#), "{html}");
        assert!(html.contains(r#"value="48" min="24""#), "{html}");
    }
    // Un collègue enregistre pendant qu'une saisie est refusée : la page corrigée reste périmée.
    post(&app, PAGE, &admin, &everyday(1, "96", "5", 2, 8), false).await?;
    let html = post(&app, PAGE, &admin, &everyday(1, "3", "5", 2, 8), false).await?.1;
    assert!(html.contains(r#"name="version" value="1""#), "{html}");
    assert_eq!(post(&app, PAGE, &admin, &everyday(1, "72", "5", 2, 8), false).await?.0, StatusCode::CONFLICT);
    assert_eq!(versions(&pool).await?, (2, 0));
    sqlx::raw_sql("ALTER TABLE service_settings RENAME TO absente").execute(&pool).await?;
    assert_eq!(get(&app, PAGE, &admin).await?.0, StatusCode::INTERNAL_SERVER_ERROR, "jamais une page vide");
    Ok(())
}

/// Ce qui ferme ou supprime : la confirmation montre avant, après et le nombre touché, sans rien enregistrer ; il faut
/// la clé, une fois par geste ; une page périmée ou une valeur hors bornes est refusée ; vide veut dire « jamais ».
#[tokio::test]
async fn ac_p2_t8a_lasting_confirmed_with_the_key() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    let app = app(&pool)?;
    let (_, owner) = account(&pool, "o@example.org", "owner", Some(1)).await?;
    sqlx::query(
        "WITH raw AS (UPDATE inbound_emails SET received_at = to_timestamp($1 / 1000000) - interval '91 days'),
              file AS (UPDATE conversations SET status = 'closed', status_by_kind = NULL,
                              status_since = to_timestamp($1 / 1000000) - interval '366 days'
                       WHERE subject = 'nadia-sujet'),
              c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since, status_by_kind)
         SELECT id, 'email', 'resolved', to_timestamp($1 / 1000000) - days * interval '1 day', 'system'
         FROM c, unnest(ARRAY[29, 31, 32, 33]) AS days",
    )
    .bind(NOW)
    .execute(&pool)
    .await?;
    let (status, html) =
        get(&app, &format!("{LASTING}?auto_close_hours=720&raw_days=&sent_file_days=365"), &owner).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("<td>jamais</td><td>720 heures</td><td>3</td>"), "{html}");
    assert!(html.contains("<td>jamais</td><td>jamais</td><td>0</td>"), "{html}");
    assert!(html.contains("<td>jamais</td><td>365 jours</td><td>1</td>"), "{html}");
    assert!(html.contains(r#"data-purpose="sensitive_settings""#) && !html.contains("ne se ferment pas"), "{html}");
    let html = get(&app, &format!("{LASTING}?auto_close_hours=&raw_days=90&sent_file_days=365"), &owner).await?.1;
    assert!(html.contains("<td>jamais</td><td>90 jours</td><td>2</td>"), "{html}");
    assert!(html.contains("les demandes ne se ferment pas"), "{html}");
    // Un jour de plus que l'âge du plus vieux : rien n'est touché.
    let html = get(&app, &format!("{LASTING}?auto_close_hours=&raw_days=92&sent_file_days=367"), &owner).await?.1;
    assert!(html.contains("<td>92 jours</td><td>0</td>") && html.contains("<td>367 jours</td><td>0</td>"), "{html}");
    // « Jamais » partout, jamais enregistré : à confirmer aussi, et rien à signaler sur la clôture.
    let html = get(&app, &format!("{LASTING}?auto_close_hours=&raw_days=&sent_file_days="), &owner).await?.1;
    assert!(html.contains(r#"data-purpose="sensitive_settings""#) && !html.contains("ne se ferment pas"), "{html}");
    let (status, html) =
        get(&app, &format!("{LASTING}?auto_close_hours=720&raw_days=5&sent_file_days="), &owner).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        html.contains("Valeur hors des limites : Supprimer la copie brute") && html.contains(r#"value="5""#),
        "{html}"
    );
    assert_eq!(versions(&pool).await?, (0, 0), "rien n'est enregistré avant la confirmation");

    let body = |version: i64, raw: u32| {
        format!(r#"{{"version":{version},"auto_close_hours":720,"raw_days":{raw},"sent_file_days":365}}"#)
    };
    let save = async |body: String, token| Ok::<_, Box<dyn Error>>(post(&app, LASTING, &owner, &body, token).await?.0);
    let confirmed = || reauthenticated(&pool, "o@example.org", ReauthPurpose::SensitiveSettings);
    assert_eq!(save(body(0, 0), false).await?, StatusCode::UNAUTHORIZED);
    reauthenticated(&pool, "o@example.org", ReauthPurpose::ManageTeam).await?;
    assert_eq!(save(body(0, 0), true).await?, StatusCode::UNAUTHORIZED, "autre geste");
    confirmed().await?;
    assert_eq!(save(body(0, 5), true).await?, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(save(body(7, 0), true).await?, StatusCode::CONFLICT);
    assert_eq!(save(body(0, 0), true).await?, StatusCode::NO_CONTENT);
    assert_eq!(save(body(1, 0), true).await?, StatusCode::UNAUTHORIZED, "usage unique");
    assert_eq!(versions(&pool).await?, (0, 1));
    let html = get(&app, "/admin/settings?saved=1", &owner).await?.1;
    assert!(html.contains("Réglages enregistrés.") && html.contains(r#"value="720""#), "{html}");
    let html = get(&app, &format!("{LASTING}?auto_close_hours=720&raw_days=&sent_file_days=365"), &owner).await?.1;
    assert!(html.contains("Aucun changement"), "{html}");
    Ok(())
}

const SIGNATURE: &str = "/admin/settings/signature";

fn signature(version: i64, fr: &str, ar: &str, en: &str) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .append_pair("signature_version", &version.to_string())
        .append_pair("signature_fr", fr)
        .append_pair("signature_ar", ar)
        .append_pair("signature_en", en)
        .finish()
}

/// P2-T32b : la signature se règle avec le quotidien (D17, administrateur), avec le jeton CSRF.
#[tokio::test]
async fn ac_p2_t32_signature_needs_the_everyday_right() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    for (seed, role) in [(1, "agent"), (2, "viewer")] {
        let (_, who) = account(&pool, &format!("{role}@example.org"), role, Some(seed)).await?;
        let (status, _) = post(&app, SIGNATURE, &who, &signature(0, "x", "", ""), false).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{role}");
    }
    let (_, admin) = account(&pool, "a@example.org", "admin", Some(3)).await?;
    let forged = Request::post(SIGNATURE)
        .header(header::COOKIE, &admin)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, FORM)
        .body(Body::from(signature(0, "x", "", "")))?;
    assert_eq!(send(&app, forged).await?.0, StatusCode::FORBIDDEN);
    let count: i64 = sqlx::query_scalar("SELECT signature_version FROM service_settings").fetch_one(&pool).await?;
    assert_eq!(count, 0);
    Ok(())
}

/// Enregistrée et réaffichée, échappée ; refusée avec la langue en cause et la saisie gardée ; une page périmée est
/// refusée. Les trois langues de l'interface sont traduites.
#[tokio::test]
async fn ac_p2_t32_signature_saved_or_explained() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, admin) = account(&pool, "a@example.org", "admin", Some(1)).await?;
    let new = signature(0, "<b>Équipe</b>\r\n\r\nexample.org", "دعم الوقف", "");
    let (status, html) = post(&app, SIGNATURE, &admin, &new, false).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Réglages enregistrés.") && html.contains(r#"name="signature_version" value="1""#), "{html}");
    assert!(html.contains(">&#60;b&#62;Équipe&#60;/b&#62;\nexample.org</textarea>"), "{html}");
    assert!(html.contains(r#"dir="rtl" lang="ar""#) && html.contains(">دعم الوقف</textarea>"), "{html}");
    let stored: (Option<String>, Option<String>) =
        sqlx::query_as("SELECT signature_ar, signature_en FROM service_settings").fetch_one(&pool).await?;
    assert_eq!(stored, (Some("دعم الوقف".into()), None));

    let long = "x".repeat(301);
    for (form, code, message) in [
        (
            signature(1, "", "1\n2\n3\n4\n5", ""),
            StatusCode::UNPROCESSABLE_ENTITY,
            "4 lignes au plus : Signature en arabe",
        ),
        (
            signature(1, "", "", &long),
            StatusCode::UNPROCESSABLE_ENTITY,
            "300 caractères au plus : Signature en anglais",
        ),
        (
            signature(1, "a\tb", "", ""),
            StatusCode::UNPROCESSABLE_ENTITY,
            "caractère non permis : Signature en français",
        ),
        (signature(0, "autre", "", ""), StatusCode::CONFLICT, "Un collègue a changé"),
        // Version absente : jamais prise pour la version 1, en vigueur ici.
        ("signature_fr=autre".to_owned(), StatusCode::CONFLICT, "Un collègue a changé"),
    ] {
        let (status, html) = post(&app, SIGNATURE, &admin, &form, false).await?;
        assert_eq!(status, code, "{message}");
        assert!(html.contains(message), "{message} : {html}");
    }
    let (_, html) = post(&app, SIGNATURE, &admin, &signature(1, "", "1\n2\n3\n4\n5", ""), false).await?;
    assert!(html.contains("1\n2\n3\n4\n5</textarea>"), "saisie gardée : {html}");
    for language in ["en", "ar"] {
        let html = get(&app, PAGE, &format!("{admin}; __Host-waqf-lang={language}")).await?.1;
        assert!(!html.contains("settings-signature") && !html.contains("setting-signature"), "{language}");
    }
    Ok(())
}

const ROUTING: &str = "/admin/settings/routing";

/// P1-T13d : un administrateur coupe et rallume la répartition ; chaque changement laisse une ligne au journal, un double
/// clic n'en laisse qu'une. Un agent n'y a pas accès, une valeur inconnue est refusée.
#[tokio::test]
async fn ac_p1_t13d_routing_switch_needs_right_and_audited() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let on = async || sqlx::query_scalar::<_, bool>("SELECT routing_on FROM service_settings").fetch_one(&pool).await;
    for (seed, role) in [(1, "agent"), (2, "viewer")] {
        let (_, who) = account(&pool, &format!("{role}@example.org"), role, Some(seed)).await?;
        assert_eq!(post(&app, ROUTING, &who, "routing=off", false).await?.0, StatusCode::NOT_FOUND, "{role}");
    }
    let (_, admin) = account(&pool, "a@example.org", "admin", Some(3)).await?;
    for body in ["", "routing=x", "x=off"] {
        assert_eq!(post(&app, ROUTING, &admin, body, false).await?.0, StatusCode::BAD_REQUEST, "{body}");
    }
    let (_, html) = get(&app, PAGE, &admin).await?;
    assert!(on().await? && html.contains(r#"name="routing" value="off""#), "allumée d'office : {html}");
    let (status, html) = post(&app, ROUTING, &admin, "routing=off", false).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Réglages enregistrés.") && html.contains(r#"name="routing" value="on""#), "{html}");
    assert!(!on().await?);
    assert_eq!(post(&app, ROUTING, &admin, "routing=off", false).await?.0, StatusCode::OK);
    assert_eq!(post(&app, ROUTING, &admin, "routing=on", false).await?.0, StatusCode::OK);
    assert!(on().await?);
    let journal: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws('|', actor_kind, details->>'setting', details->>'to') FROM audit.audit_log
         WHERE action = 'settings.changed' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(journal, ["agent|routing|off", "agent|routing|on"]);
    Ok(())
}

const TEAMS: &str = "/admin/routing/teams";

/// Équipes : nom, version, membres (par adresse), en service ou non.
async fn teams(pool: &PgPool) -> R<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT concat_ws('|', t.name, t.version, t.retired_at IS NULL, (SELECT string_agg(a.email::text, '+' ORDER BY a.email)
                  FROM team_members m JOIN agents a ON a.id = m.agent_id WHERE m.team_id = t.id))
         FROM teams t ORDER BY t.id",
    )
    .fetch_all(pool)
    .await?)
}

/// P2-T25a : seul le droit « réglages » voit la page et change une équipe ; chaque changement laisse une ligne d'audit
/// (des nombres, jamais le nom) ; un enregistrement sans changement, périmé ou refusé n'écrit rien.
#[tokio::test]
async fn ac_p2_t25_team_change_needs_right_and_audited() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = account(&pool, "agent@example.org", "agent", Some(1)).await?;
    let (viewer, viewing) = account(&pool, "viewer@example.org", "viewer", Some(2)).await?;
    let (admin, boss) = account(&pool, "admin@example.org", "admin", Some(3)).await?;
    let new = format!("name=Android+TV&member={agent}&member={admin}");
    for who in [&cookie, &viewing] {
        assert_eq!(get(&app, "/admin/routing", who).await?.0, StatusCode::NOT_FOUND);
        assert_eq!(post(&app, TEAMS, who, &new, false).await?.0, StatusCode::NOT_FOUND);
    }
    assert_eq!(teams(&pool).await?, [""; 0]);
    let created = answer(&app, TEAMS, &boss, &new, false).await?;
    let next = created.headers().get("HX-Redirect").ok_or("la page doit se recharger")?;
    assert_eq!((created.status(), next.to_str()?), (StatusCode::OK, "/admin/routing?saved=1"));
    assert_eq!(teams(&pool).await?, ["Android TV|1|t|admin@example.org+agent@example.org"]);
    let id: String = sqlx::query_scalar("SELECT id::text FROM teams").fetch_one(&pool).await?;
    let page = get(&app, "/admin/routing", &boss).await?.1;
    assert!(page.contains(&format!(r#"value="{agent}" checked"#)) && !page.contains(&viewer), "{page}");
    let saved = "C&#39;est enregistré.";
    assert!(!page.contains(saved) && get(&app, "/admin/routing?saved=1", &boss).await?.1.contains(saved), "{page}");

    let one = format!("{TEAMS}/{id}");
    let retire = format!("{one}/retire");
    for who in [&cookie, &viewing] {
        assert_eq!(post(&app, &one, who, "version=1&name=x", false).await?.0, StatusCode::NOT_FOUND);
        assert_eq!(post(&app, &retire, who, "version=1", false).await?.0, StatusCode::NOT_FOUND);
    }
    let refusals = [
        (TEAMS, "name=android+tv".to_owned(), StatusCode::CONFLICT, "Une équipe porte déjà ce nom."),
        (TEAMS, "name=+".to_owned(), StatusCode::UNPROCESSABLE_ENTITY, "Il faut un nom d&#39;une seule ligne"),
        (TEAMS, format!("name=Autre&member={viewer}"), StatusCode::CONFLICT, "ne traite plus de demandes"),
        (&one, "version=9&name=Autre".to_owned(), StatusCode::CONFLICT, "Voici la version actuelle"),
        (&retire, "version=9".to_owned(), StatusCode::CONFLICT, "Voici la version actuelle"),
        (&one, "name=Autre".to_owned(), StatusCode::CONFLICT, "Voici la version actuelle"),
        (&retire, String::new(), StatusCode::CONFLICT, "Voici la version actuelle"),
    ];
    for (path, body, status, text) in refusals {
        let (got, html) = post(&app, path, &boss, &body, false).await?;
        assert_eq!(got, status, "{body}");
        assert!(html.contains(text), "{body} : {html}");
    }
    // Refus sur une équipe qui existe : son formulaire garde la saisie et la version vue, son titre reste le sien.
    let (_, html) = post(&app, &one, &boss, "version=9&name=+", false).await?;
    assert!(html.contains(r#"name="version" value="9""#) && html.contains("<bdi>Android TV</bdi></h3>"), "{html}");
    assert_eq!(html.matches("Il faut un nom d&#39;une seule ligne").count(), 1, "{html}");
    let known = html.split("Nouvelle équipe").next().ok_or("page")?;
    assert!(known.contains("Il faut un nom d&#39;une seule ligne"), "le refus est dit chez elle : {html}");
    let gone = format!("{TEAMS}/{admin}");
    assert!(post(&app, &gone, &boss, "version=1&name=+", false).await?.1.contains("Voici la version actuelle"));
    assert_eq!(post(&app, TEAMS, &boss, "name=x&member=zz", false).await?.0, StatusCode::BAD_REQUEST);
    let same = format!("version=1&{new}");
    assert_eq!(post(&app, &one, &boss, &same, false).await?.0, StatusCode::OK);
    assert_eq!(teams(&pool).await?, ["Android TV|1|t|admin@example.org+agent@example.org"], "rien de changé");
    let changed = format!("version=1&name=%C3%89crans&member={agent}");
    assert_eq!(post(&app, &one, &boss, &changed, false).await?.0, StatusCode::OK);
    assert_eq!(teams(&pool).await?, ["Écrans|2|t|agent@example.org"]);
    assert_eq!(post(&app, &retire, &boss, "version=2", false).await?.0, StatusCode::OK);
    assert_eq!(post(&app, TEAMS, &boss, "name=%C3%89crans", false).await?.0, StatusCode::OK, "le nom est libre");
    assert_eq!(teams(&pool).await?, ["Écrans|3|f", "Écrans|1|t"]);
    let journal: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws(' ', action, details::text) FROM audit.audit_log WHERE action LIKE 'team.group.%' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    let expected = [
        r#"team.group.created {"added": 2}"#,
        r#"team.group.updated {"added": 0, "removed": 1, "renamed": 1}"#,
        "team.group.retired {}",
        r#"team.group.created {"added": 0}"#,
    ];
    assert_eq!(journal, expected);
    Ok(())
}

/// Au plus `TEAMS_MAX` équipes en service.
#[tokio::test]
async fn ac_p2_t25_teams_are_bounded() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, boss) = account(&pool, "admin@example.org", "admin", Some(1)).await?;
    sqlx::query("INSERT INTO teams (name) SELECT 'e' || n FROM generate_series(1, $1) n")
        .bind(i32::try_from(domain::limits::TEAMS_MAX)? - 1)
        .execute(&pool)
        .await?;
    assert_eq!(post(&app, TEAMS, &boss, "name=derniere", false).await?.0, StatusCode::OK);
    let (status, html) = post(&app, TEAMS, &boss, "name=de+trop", false).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains("Il y a déjà 50 équipes") && html.contains(r#"value="de trop""#), "{html}");
    sqlx::query("ALTER TABLE teams RENAME TO ailleurs").execute(&pool).await?;
    let broken = get(&app, "/admin/routing", &boss).await?.0;
    assert_eq!(broken, StatusCode::INTERNAL_SERVER_ERROR, "jamais une page vide");
    Ok(())
}

const RULES: &str = "/admin/routing/rules";

/// Règles dans l'ordre : nom, version, allumée, critères, destinations.
async fn rules(pool: &PgPool) -> R<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT concat_ws('|', r.name, r.version, r.enabled, coalesce(r.language, '-'), coalesce(r.channel::text, '-'),
                  (SELECT string_agg(coalesce(a.email::text, t.name) || '=' || s.percent, '+' ORDER BY s.id)
                   FROM routing_shares s LEFT JOIN agents a ON a.id = s.agent_id LEFT JOIN teams t ON t.id = s.team_id
                   WHERE s.rule_id = r.id))
         FROM routing_rules r ORDER BY r.position, r.id",
    )
    .fetch_all(pool)
    .await?)
}

async fn rule_id(pool: &PgPool, name: &str) -> R<String> {
    Ok(sqlx::query_scalar("SELECT id::text FROM routing_rules WHERE name = $1").bind(name).fetch_one(pool).await?)
}

/// P1-T13f : seul le droit « réglages » voit et change les règles ; chaque changement laisse une ligne d'audit (codes et
/// identifiants, jamais le nom) ; un envoi périmé ou refusé n'écrit rien et garde la saisie.
#[tokio::test]
async fn ac_p1_t13f_rule_change_needs_right_and_audited() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = account(&pool, "agent@example.org", "agent", Some(1)).await?;
    let (viewer, viewing) = account(&pool, "viewer@example.org", "viewer", Some(2)).await?;
    let (_, boss) = account(&pool, "admin@example.org", "admin", Some(3)).await?;
    let team: String =
        sqlx::query_scalar("INSERT INTO teams (name) VALUES ('Ecrans') RETURNING id::text").fetch_one(&pool).await?;
    let new = format!(
        "name=Arabe&language=ar&channel=email&tag=&to=a:{agent}&percent=50&to=t:{team}&percent=30&to=&percent="
    );
    let new_page = format!("{RULES}/new");
    for who in [&cookie, &viewing] {
        assert_eq!(get(&app, &new_page, who).await?.0, StatusCode::NOT_FOUND);
        assert_eq!(post(&app, RULES, who, &new, false).await?.0, StatusCode::NOT_FOUND);
    }
    let tags: Vec<String> = sqlx::query_scalar(
        "INSERT INTO tags (slug, label, color, archived_at)
         SELECT s, jsonb_build_object('fr', s, 'ar', s, 'en', s), '#2e7d32', CASE s WHEN 'ancienne' THEN now() END
         FROM unnest(ARRAY['ecrans', 'ancienne']) WITH ORDINALITY u (s, n) ORDER BY n RETURNING id::text",
    )
    .fetch_all(&pool)
    .await?;
    let [tag, archived] = tags.as_slice() else { return Err("deux étiquettes".into()) };
    let page = get(&app, &new_page, &boss).await?.1;
    assert!(page.contains(tag.as_str()) && !page.contains(archived.as_str()), "étiquettes en service : {page}");
    assert!(page.contains(&format!("a:{agent}")) && page.contains(&format!("t:{team}")), "{page}");
    assert!(!page.contains(&viewer), "un lecteur ne reçoit pas de demande : {page}");
    assert_eq!(rules(&pool).await?, [""; 0]);
    assert_eq!(post(&app, RULES, &boss, &new, false).await?.0, StatusCode::OK);
    let first = "Arabe|1|t|ar|email|agent@example.org=50+Ecrans=30";
    assert_eq!(rules(&pool).await?, [first]);

    let one = format!("{RULES}/{}", rule_id(&pool, "Arabe").await?);
    let off = format!("{one}/off");
    for who in [&cookie, &viewing] {
        assert_eq!(get(&app, &one, who).await?.0, StatusCode::NOT_FOUND);
        assert_eq!(post(&app, &one, who, &new, false).await?.0, StatusCode::NOT_FOUND);
        assert_eq!(post(&app, &off, who, "version=1", false).await?.0, StatusCode::NOT_FOUND);
    }
    let edit = get(&app, &one, &boss).await?.1;
    for kept in [format!(r#"value="a:{agent}" selected"#), r#"value="ar" selected"#.into(), r#"value="50""#.into()] {
        assert!(edit.contains(&kept), "{kept} : {edit}");
    }
    // Une étiquette archivée, ou une équipe retirée, sort du formulaire, qui le dit.
    let lost = "n&#39;est donc plus dans ce formulaire";
    assert!(!edit.contains(lost), "{edit}");
    for (id, gone) in [(tag, false), (archived, true)] {
        sqlx::query("UPDATE routing_rules SET tag_id = $1::uuid").bind(id).execute(&pool).await?;
        assert_eq!(get(&app, &one, &boss).await?.1.contains(lost), gone, "{id}");
    }
    sqlx::query("UPDATE routing_rules SET tag_id = NULL").execute(&pool).await?;
    sqlx::query("UPDATE teams SET retired_at = now()").execute(&pool).await?;
    let page = get(&app, &one, &boss).await?.1;
    assert!(page.contains(lost) && !page.contains(&format!("t:{team}")), "{page}");
    sqlx::query("UPDATE teams SET retired_at = NULL").execute(&pool).await?;
    let wrong = "Choisissez au moins une destination";
    let refusals = [
        (RULES, format!("name=+&to=a:{agent}&percent=5"), StatusCode::UNPROCESSABLE_ENTITY, "Il faut un nom"),
        (RULES, "name=Saisie".to_owned(), StatusCode::UNPROCESSABLE_ENTITY, wrong),
        (RULES, format!("name=Saisie&to=a:{agent}&percent=101"), StatusCode::UNPROCESSABLE_ENTITY, wrong),
        (RULES, format!("name=Saisie&to=a:{agent}&percent=abc"), StatusCode::UNPROCESSABLE_ENTITY, wrong),
        (
            RULES,
            format!("name=Saisie&to=a:{agent}&percent=60&to=t:{team}&percent=60"),
            StatusCode::UNPROCESSABLE_ENTITY,
            wrong,
        ),
        (RULES, format!("name=Saisie&to=a:{viewer}&percent=5"), StatusCode::CONFLICT, "plus en service"),
        (&one, format!("version=9&{new}"), StatusCode::CONFLICT, "Voici la version actuelle"),
        (&off, "version=9".to_owned(), StatusCode::CONFLICT, "Voici la version actuelle"),
        (&one, new.clone(), StatusCode::CONFLICT, "Voici la version actuelle"),
        (&off, String::new(), StatusCode::CONFLICT, "Voici la version actuelle"),
    ];
    for (path, body, status, text) in refusals {
        let (got, html) = post(&app, path, &boss, &body, false).await?;
        assert_eq!(got, status, "{body}");
        assert!(html.contains(text), "{body} : {html}");
        assert_eq!(html.contains(r#"value="Saisie""#), body.contains("Saisie"), "{body} : {html}");
    }
    for body in ["language=xx", "channel=xx", "tag=xx"] {
        assert_eq!(post(&app, RULES, &boss, body, false).await?.0, StatusCode::BAD_REQUEST, "{body}");
    }
    assert_eq!(post(&app, &format!("{one}/zz"), &boss, "version=1", false).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(rules(&pool).await?, [first], "rien d'écrit");

    let changed = format!("version=1&name=Tout&to=a:{agent}&percent=100");
    assert_eq!(post(&app, &one, &boss, &changed, false).await?.0, StatusCode::OK);
    assert_eq!(post(&app, &off, &boss, "version=2", false).await?.0, StatusCode::OK);
    assert_eq!(rules(&pool).await?, ["Tout|3|f|-|-|agent@example.org=100"]);
    assert_eq!(post(&app, &format!("{one}/on"), &boss, "version=3", false).await?.0, StatusCode::OK);
    assert_eq!(rules(&pool).await?, ["Tout|4|t|-|-|agent@example.org=100"]);
    let journal: Vec<(String, serde_json::Value)> =
        sqlx::query_as("SELECT action, details FROM audit.audit_log WHERE action LIKE 'settings.rule.%' ORDER BY seq")
            .fetch_all(&pool)
            .await?;
    let expected = [
        (
            "settings.rule.created",
            serde_json::json!({"language": "ar", "channel": "email", "to_a": agent, "to_b": team, "percent": 80}),
        ),
        ("settings.rule.updated", serde_json::json!({"to_a": agent, "percent": 100})),
        ("settings.rule.disabled", serde_json::json!({})),
        ("settings.rule.enabled", serde_json::json!({})),
    ];
    assert_eq!(journal, expected.map(|(action, details)| (action.to_owned(), details)));
    Ok(())
}

/// P1-T13f : l'ordre se change d'un cran, d'un bout à l'autre ; « où irait cette demande ? » suit cet ordre, les critères,
/// les règles coupées, les absents et l'interrupteur ; une règle sans destination en service est « à revoir ».
#[tokio::test]
async fn ac_p1_t13f_order_and_trial() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, _) = account(&pool, "agent@example.org", "agent", Some(1)).await?;
    let (_, boss) = account(&pool, "admin@example.org", "admin", Some(2)).await?;
    for (name, filter) in [("Arabe", "language=ar"), ("Formulaire", "channel=widget"), ("Tout", "")] {
        let body = format!("name={name}&{filter}&to=a:{agent}&percent=100");
        assert_eq!(post(&app, RULES, &boss, &body, false).await?.0, StatusCode::OK, "{name}");
    }
    let names = async || -> R<String> {
        Ok(sqlx::query_scalar("SELECT string_agg(name, ' ' ORDER BY position, id) FROM routing_rules")
            .fetch_one(&pool)
            .await?)
    };
    let answer = async |query: &str| -> R<String> {
        let html = get(&app, &format!("/admin/routing?{query}"), &boss).await?.1;
        let text = html.split(r#"<p role="status">"#).nth(1).and_then(|t| t.split("</p>").next());
        Ok(text.ok_or("aucune réponse")?.to_owned())
    };
    let gesture = async |name: &str, end: &str| -> R<StatusCode> {
        let (id, version): (String, i64) =
            sqlx::query_as("SELECT id::text, version FROM routing_rules WHERE name = $1")
                .bind(name)
                .fetch_one(&pool)
                .await?;
        Ok(post(&app, &format!("{RULES}/{id}/{end}"), &boss, &format!("version={version}"), false).await?.0)
    };
    assert_eq!(names().await?, "Arabe Formulaire Tout");
    assert!(answer("channel=widget&language=ar&tag=").await?.contains("Arabe"));
    assert!(answer("channel=widget&language=fr&tag=").await?.contains("Formulaire"));
    assert!(answer("channel=email&language=&tag=").await?.contains("Tout"));
    assert_eq!(gesture("Formulaire", "up").await?, StatusCode::OK);
    assert_eq!(names().await?, "Formulaire Arabe Tout");
    assert!(answer("channel=widget&language=ar&tag=").await?.contains("Formulaire"));
    assert_eq!(gesture("Formulaire", "down").await?, StatusCode::OK);
    assert_eq!(gesture("Formulaire", "down").await?, StatusCode::OK);
    assert_eq!(names().await?, "Arabe Tout Formulaire");
    for (name, end) in [("Arabe", "up"), ("Formulaire", "down")] {
        gesture(name, end).await?;
        assert_eq!(names().await?, "Arabe Tout Formulaire", "déjà au bout");
    }
    // Rangs : la première ne monte pas, la dernière ne descend pas. Des parts de moins de 100 % laissent un reste.
    let html = get(&app, "/admin/routing", &boss).await?.1;
    assert_eq!((html.matches(">Monter<").count(), html.matches(">Descendre<").count()), (2, 2), "{html}");
    let first = html
        .split(r#"<ol class="regles">"#)
        .nth(1)
        .and_then(|list| list.split("</li>\n<li>").next())
        .ok_or("première règle")?;
    assert!(first.contains("Arabe") && !first.contains(">Monter<"), "{first}");
    assert!(!html.contains("Le reste : au hasard"), "{html}");
    sqlx::query("UPDATE routing_shares SET percent = 50").execute(&pool).await?;
    assert_eq!(get(&app, "/admin/routing", &boss).await?.1.matches("Le reste : au hasard").count(), 3);
    assert!(answer("channel=email&language=ar&tag=").await?.contains("le reste allant au hasard"));
    // La personne de la règle est en absence, une autre est là : la règle ne décide pas.
    sqlx::query("UPDATE agents SET available = false WHERE email = 'agent@example.org'").execute(&pool).await?;
    let absent = answer("channel=email&language=ar&tag=").await?;
    assert!(absent.contains("Au hasard, car personne") && absent.contains("Arabe"), "{absent}");
    sqlx::query("UPDATE agents SET available = true").execute(&pool).await?;
    assert_eq!(gesture("Tout", "off").await?, StatusCode::OK);
    assert!(answer("channel=email&language=fr&tag=").await?.contains("Aucune règle ne convient"));

    let review = "À revoir";
    assert!(!get(&app, "/admin/routing", &boss).await?.1.contains(review));
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE email = 'agent@example.org'").execute(&pool).await?;
    let html = get(&app, "/admin/routing", &boss).await?.1;
    assert_eq!(html.matches(review).count(), 3, "{html}");
    assert!(answer("channel=widget&language=ar&tag=").await?.contains("Aucune règle ne convient"));
    sqlx::query("UPDATE agents SET available = false").execute(&pool).await?;
    assert!(answer("channel=email&language=&tag=").await?.contains("Personne n&#39;est présent"));
    assert_eq!(post(&app, ROUTING, &boss, "routing=off", false).await?.0, StatusCode::OK);
    assert!(answer("channel=email&language=&tag=").await?.contains("La répartition est coupée"));
    Ok(())
}

/// P1-T13f : une règle se lit en toutes lettres (critères, destinations, parts), et son formulaire la reprend telle
/// quelle ; l'interrupteur coupé l'emporte sur une règle qui convient.
#[tokio::test]
async fn ac_p1_t13f_rule_is_shown_as_saved() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, _) = account(&pool, "agent@example.org", "agent", Some(1)).await?;
    let (_, boss) = account(&pool, "admin@example.org", "admin", Some(2)).await?;
    let teams: Vec<String> =
        sqlx::query_scalar("INSERT INTO teams (name) VALUES ('Autres'), ('Ecrans') RETURNING id::text")
            .fetch_all(&pool)
            .await?;
    let tags: Vec<String> = sqlx::query_scalar(
        "INSERT INTO tags (slug, label, color)
         SELECT s, jsonb_build_object('fr', s, 'ar', s, 'en', s), '#2e7d32' FROM unnest(ARRAY['autre', 'tv']) s
         RETURNING id::text",
    )
    .fetch_all(&pool)
    .await?;
    let ([_, team], [_, tag]) = (teams.as_slice(), tags.as_slice()) else { return Err("deux de chaque".into()) };
    let body = format!("name=Tele&language=ar&channel=widget&tag={tag}&to=t:{team}&percent=60&to=a:{agent}&percent=40");
    assert_eq!(post(&app, RULES, &boss, &body, false).await?.0, StatusCode::OK);

    let list = get(&app, "/admin/routing", &boss).await?.1;
    let list = list.split(r#"<ol class="regles">"#).nth(1).and_then(|l| l.split("</ol>").next()).ok_or("liste")?;
    for shown in ["<bdi>العربية</bdi>", "<bdi>Formulaire du site</bdi>", "<bdi>tv</bdi>"] {
        assert!(list.contains(shown), "{shown} : {list}");
    }
    let (first, second) = list.split_once("60 %").ok_or("60 %")?;
    assert!(first.contains("<bdi>Ecrans</bdi>") && second.contains("<bdi>agent@example.org</bdi>"), "{list}");

    let form = get(&app, &format!("{RULES}/{}", rule_id(&pool, "Tele").await?), &boss).await?.1;
    let form = form.split(r#"<form class="response-form""#).nth(1).ok_or("formulaire")?;
    let chosen: Vec<&str> = form
        .split("<option value=\"")
        .skip(1)
        .filter_map(|o| o.split_once("\" selected>").filter(|(v, _)| !v.contains('"')))
        .map(|(v, _)| v)
        .collect();
    assert_eq!(chosen, ["ar", "widget", tag, &format!("t:{team}"), &format!("a:{agent}")], "{form}");
    assert!(form.contains(r#"<option value="email">Email</option>"#), "les autres canaux : {form}");

    let trial = format!("/admin/routing?channel=widget&language=ar&tag={tag}");
    assert!(get(&app, &trial, &boss).await?.1.contains("<strong><bdi>Tele</bdi></strong>"));
    assert_eq!(post(&app, ROUTING, &boss, "routing=off", false).await?.0, StatusCode::OK);
    let html = get(&app, &trial, &boss).await?.1;
    assert!(html.contains("La répartition est coupée") && !html.contains("<strong><bdi>Tele"), "{html}");
    Ok(())
}

/// Au plus `ROUTING_RULES_MAX` règles.
#[tokio::test]
async fn ac_p1_t13f_rules_are_bounded() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (admin, boss) = account(&pool, "admin@example.org", "admin", Some(1)).await?;
    sqlx::query("INSERT INTO routing_rules (name, position) SELECT 'r' || n, n FROM generate_series(1, $1) n")
        .bind(i32::try_from(domain::limits::ROUTING_RULES_MAX)? - 1)
        .execute(&pool)
        .await?;
    let body = |name: &str| format!("name={name}&to=a:{admin}&percent=100");
    assert_eq!(post(&app, RULES, &boss, &body("derniere"), false).await?.0, StatusCode::OK);
    let (status, html) = post(&app, RULES, &boss, &body("trop"), false).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains("Il y a déjà 50 règles") && html.contains(r#"value="trop""#), "{html}");
    Ok(())
}
