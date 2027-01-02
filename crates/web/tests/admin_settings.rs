//! P2-T8a : page `/admin/settings` (délais, objectifs, clôture automatique, durées de conservation). Le quotidien
//! s'enregistre d'un geste (D17) ; ce qui ferme ou supprime passe par une confirmation et la clé du propriétaire (D20).
//! Données inventées, domaines example.*.

use std::collections::BTreeSet;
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
/// Durées qui valent sans réglage (P2-T40b).
const KEPT: &str = "&received_file_days=90&bot_list_email_months=24&bot_list_settled_months=36&bot_report_days=366&article_feedback_days=180&mailbox_archive_months=24";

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
    let lasting = format!("{LASTING}?auto_close_hours=720&raw_days=90&sent_file_days=365{KEPT}");
    let body = r#"{"version":0,"auto_close_hours":720,"raw_days":90,"sent_file_days":365,"received_file_days":90,"bot_list_email_months":24,"bot_list_settled_months":36,"bot_report_days":366,"article_feedback_days":180,"mailbox_archive_months":24,"anonymise_months":0}"#;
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
    assert!(
        html.contains(field) && html.contains("à 8760. Conseillé : jamais.") && html.contains("Conseillé : 365."),
        "{html}"
    );
    assert!(html.contains("Seul un propriétaire") && !html.contains(r#"class="button-neutral">Voir"#), "{html}");
    let disabled: Vec<&str> = html
        .split("<input ")
        .filter(|field| field.split('>').next().is_some_and(|tag| tag.contains(" disabled")))
        .filter_map(|field| field.split_once("name=\"")?.1.split('"').next())
        .collect();
    let expected: Vec<&str> = ["anonymise_on", "bot_lockout_on", "bot_lockout_hours"]
        .into_iter()
        .chain(domain::service_settings::Lasting::FIELDS.iter().map(|field| field.name))
        .collect();
    assert_eq!(
        BTreeSet::from_iter(disabled),
        BTreeSet::from_iter(expected),
        "ce qui dure et le blocage du bot, rien d'autre"
    );
    assert_eq!(get(&app, &lasting, &admin).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(post(&app, LASTING, &admin, body, true).await?.0, StatusCode::NOT_FOUND);
    let (_, owner) = account(&pool, "o@example.org", "owner", Some(4)).await?;
    for (language, title) in
        [("fr", "Délais et conservation"), ("en", "Delays and retention"), ("ar", "المُهل ومدد الحفظ")]
    {
        let html = get(&app, PAGE, &format!("{owner}; __Host-waqf-lang={language}")).await?.1;
        assert!(html.contains(&format!("<h1>{title}</h1>")), "{language} : {html}");
        assert!(!html.contains("setting-") && !html.contains(">settings-"), "clé non traduite, {language}");
        assert!(!html.contains(" disabled>"), "{language}");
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
        get(&app, &format!("{LASTING}?auto_close_hours=720&raw_days=&sent_file_days=365{KEPT}"), &owner).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("<td>jamais</td><td>720 heures</td><td>3</td>"), "{html}");
    assert!(html.contains("<td>jamais</td><td>365 jours</td><td>1</td>"), "{html}");
    assert!(html.contains(r#"data-purpose="sensitive_settings""#) && !html.contains("ne se ferment pas"), "{html}");
    let html = get(&app, &format!("{LASTING}?auto_close_hours=&raw_days=90&sent_file_days=365{KEPT}"), &owner).await?.1;
    assert!(html.contains("<td>jamais</td><td>90 jours</td><td>2</td>"), "{html}");
    assert!(html.contains("les demandes ne se ferment pas"), "{html}");
    // Un jour de plus que l'âge du plus vieux : rien n'est touché.
    let html = get(&app, &format!("{LASTING}?auto_close_hours=&raw_days=92&sent_file_days=367{KEPT}"), &owner).await?.1;
    assert!(html.contains("<td>92 jours</td><td>0</td>") && html.contains("<td>367 jours</td><td>0</td>"), "{html}");
    // P2-T40b : les autres durées aussi, avant et après, et ce qui partirait.
    sqlx::query("UPDATE messages SET created_at = to_timestamp($1 / 1000000) - interval '40 days'")
        .bind(NOW)
        .execute(&pool)
        .await?;
    let files: i64 =
        sqlx::query_scalar("SELECT count(*) FROM attachments WHERE purged_at IS NULL").fetch_one(&pool).await?;
    assert!(files > 0);
    let shorter = KEPT.replace("file_days=90", "file_days=39").replace("months=24", "months=3");
    let html = get(&app, &format!("{LASTING}?auto_close_hours=&raw_days=&sent_file_days={shorter}"), &owner).await?.1;
    assert!(html.contains(&format!("<td>90 jours</td><td>39 jours</td><td>{files}</td>")), "{html}");
    assert!(html.contains("<td>24 mois</td><td>3 mois</td><td>0</td>"), "{html}");
    // P2-T16 : seul le serveur de messagerie sait combien d'emails seraient rangés ; la page le dit, sans inventer un zéro.
    assert!(html.contains("<td>24 mois</td><td>3 mois</td><td>compté au passage</td>"), "{html}");
    assert!(
        html.contains("Un email rangé n'est pas supprimé") || html.contains("Un email rangé n&#39;est pas supprimé"),
        "{html}"
    );
    let (status, html) = get(
        &app,
        &format!("{LASTING}?auto_close_hours=&raw_days=&sent_file_days={}", KEPT.replace("=180", "=")),
        &owner,
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("Valeur hors des limites : Supprimer un avis"), "{html}");
    // « Jamais » partout, jamais enregistré : à confirmer aussi, et rien à signaler sur la clôture.
    let html = get(&app, &format!("{LASTING}?auto_close_hours=&raw_days=&sent_file_days={KEPT}"), &owner).await?.1;
    assert!(html.contains(r#"data-purpose="sensitive_settings""#) && !html.contains("ne se ferment pas"), "{html}");
    let (status, html) =
        get(&app, &format!("{LASTING}?auto_close_hours=720&raw_days=5&sent_file_days={KEPT}"), &owner).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        html.contains("Valeur hors des limites : Supprimer la copie brute") && html.contains(r#"value="5""#),
        "{html}"
    );
    assert_eq!(versions(&pool).await?, (0, 0), "rien n'est enregistré avant la confirmation");

    let body = |version: i64, raw: u32| {
        format!(
            r#"{{"version":{version},"auto_close_hours":720,"raw_days":{raw},"sent_file_days":365,"received_file_days":60,"bot_list_email_months":12,"bot_list_settled_months":13,"bot_report_days":30,"article_feedback_days":31,"mailbox_archive_months":12,"anonymise_months":18}}"#
        )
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
    // P2-T40b : chaque durée à sa place.
    let kept: (i32, i32, i32, i32, i32, i32, i32) = sqlx::query_as(
        "SELECT received_file_days, bot_list_email_months, bot_list_settled_months, bot_report_days, article_feedback_days,
                mailbox_archive_months, anonymise_months FROM service_settings",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(kept, (60, 12, 13, 30, 31, 12, 18));
    let html = get(&app, "/admin/settings?saved=1", &owner).await?.1;
    assert!(html.contains("Réglages enregistrés.") && html.contains(r#"value="720""#), "{html}");
    let same = "&received_file_days=60&bot_list_email_months=12&bot_list_settled_months=13&bot_report_days=30&article_feedback_days=31&mailbox_archive_months=12&anonymise_on=on&anonymise_months=18";
    let html =
        get(&app, &format!("{LASTING}?auto_close_hours=720&raw_days=&sent_file_days=365{same}"), &owner).await?.1;
    assert!(html.contains("Aucun changement"), "{html}");
    Ok(())
}

/// P2-T8a : la confirmation ne montre que les durées qui changent, avec leurs seules explications, et enregistre toutes les valeurs.
/// Jamais enregistrées et inchangées, elles sont toutes montrées.
#[tokio::test]
async fn ac_p2_t8a_confirmation_shows_only_what_changes() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, owner) = account(&pool, "o@example.org", "owner", Some(1)).await?;
    let ask = async |asked: &str| Ok::<_, Box<dyn Error>>(get(&app, &format!("{LASTING}?{asked}"), &owner).await?.1);
    let rows = |html: &str| html.matches(r#"<tr><th scope="row">"#).count();
    let only = "Seules les durées qui changent";
    let warnings = [
        "Une demande fermée ne se rouvre jamais",
        "est la dernière copie de ses pièces jointes",
        "Un fichier envoyé perd son contenu",
        "Une pièce reçue perd son contenu",
        "pas supprimé : il quitte la réception",
    ];
    let told = |html: &str| warnings.map(|warning| html.contains(warning));
    let html = ask(&format!("auto_close_hours=&raw_days=90&sent_file_days={KEPT}")).await?;
    assert!(rows(&html) == 1 && html.contains("<td>jamais</td><td>90 jours</td>") && html.contains(only), "{html}");
    assert_eq!(told(&html), [false, true, false, false, false], "{html}");
    let form = html.split_once(r#"<form id="settings-lasting""#).ok_or("formulaire")?.1;
    let form = form.split("</form>").next().unwrap_or_default();
    assert_eq!(form.matches(r#"<input type="hidden" name="#).count(), 11, "version et dix durées : {form}");
    let html = ask(&format!("auto_close_hours=720&raw_days=&sent_file_days=365{KEPT}")).await?;
    assert_eq!((rows(&html), told(&html)), (2, [true, false, true, false, false]), "{html}");
    let shorter = KEPT.replace("file_days=90", "file_days=39").replace("archive_months=24", "archive_months=3");
    let html = ask(&format!("auto_close_hours=&raw_days=&sent_file_days={shorter}")).await?;
    assert_eq!((rows(&html), told(&html)), (2, [false, false, false, true, true]), "{html}");
    // Rien ne change, mais rien n'a jamais été enregistré : tout est montré.
    let html = ask(&format!("auto_close_hours=&raw_days=&sent_file_days={KEPT}")).await?;
    assert!(rows(&html) == 10 && told(&html) == [true; 5] && !html.contains(only), "{html}");
    // L'avertissement en rouge suit la même règle : l'anonymisation, déjà choisie, ne se rappelle que si elle change.
    let never = "Une demande rendue anonyme ne revient pas";
    let months = |n: u32| format!("&anonymise_on=on&anonymise_months={n}");
    let html = ask(&format!("auto_close_hours=&raw_days=&sent_file_days={KEPT}{}", months(24))).await?;
    assert!(rows(&html) == 1 && html.contains(never), "{html}");
    sqlx::query(
        "UPDATE service_settings SET anonymise_months = 24, auto_close_hours = 0, raw_days = 0, sent_file_days = 0, lasting_version = 1",
    )
    .execute(&pool)
    .await?;
    for (raw, chosen, warned) in [("90", 24, false), ("90", 36, true), ("", 36, true)] {
        let html = ask(&format!("auto_close_hours=&raw_days={raw}&sent_file_days={KEPT}{}", months(chosen))).await?;
        assert_eq!(html.contains(never), warned, "{raw} {chosen} : {html}");
    }
    Ok(())
}

/// P2-T8b5 : la case est décochée partout au départ, avec 24 mois proposés ; décochée, ses mois ne comptent pas ; cochée, il les lui
/// faut. La confirmation dit combien de demandes seraient vidées, et que rien ne revient.
#[tokio::test]
async fn ac_p2_t8b_old_requests_option_unticked_until_chosen() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    sqlx::raw_sql(
        "UPDATE conversations SET status = 'closed', status_since = '2020-01-01Z';
         UPDATE messages SET created_at = '2020-01-01Z';
         UPDATE inbound_emails SET received_at = '2020-01-01Z';
         UPDATE drafts SET updated_at = '2020-01-01Z';
         DELETE FROM bot_list_entries",
    )
    .execute(&pool)
    .await?;
    let app = app(&pool)?;
    let (_, admin) = account(&pool, "a@example.org", "admin", Some(1)).await?;
    let (_, owner) = account(&pool, "o@example.org", "owner", Some(2)).await?;
    let box_of = |html: &str| -> R<(String, String)> {
        let (_, rest) = html.split_once(r#"name="anonymise_on""#).ok_or("case")?;
        let (tick, rest) = rest.split_once('>').ok_or("case")?;
        let (_, rest) = rest.split_once(r#"name="anonymise_months""#).ok_or("mois")?;
        Ok((tick.to_owned(), rest.split_once('>').ok_or("mois")?.0.to_owned()))
    };
    let (tick, months) = box_of(&get(&app, PAGE, &owner).await?.1)?;
    assert!(!tick.contains("checked") && !tick.contains("disabled"), "{tick}");
    assert!(months.contains(r#"value="24" min="6" max="120""#) && !months.contains("disabled"), "{months}");
    let (tick, months) = box_of(&get(&app, PAGE, &admin).await?.1)?;
    assert!(tick.contains("disabled") && months.contains("disabled"), "{tick} {months}");

    let ask = async |rest: &str| {
        get(&app, &format!("{LASTING}?auto_close_hours=&raw_days=&sent_file_days={KEPT}{rest}"), &owner).await
    };
    let warning = "Une demande rendue anonyme ne revient pas";
    for unticked in ["", "&anonymise_months=24", "&anonymise_months=", "&anonymise_on=off&anonymise_months=24"] {
        let html = ask(unticked).await?.1;
        assert!(
            html.contains(r#"name="anonymise_months" value="0""#) && !html.contains(warning),
            "{unticked} : {html}"
        );
    }
    let (status, html) = ask("&anonymise_on=on&anonymise_months=24").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("<td>jamais</td><td>24 mois</td><td>2</td>") && html.contains(warning), "{html}");
    assert!(html.contains(r#"name="anonymise_months" value="24""#), "{html}");
    for wrong in ["", "0", "5", "121", "x"] {
        let (status, html) = ask(&format!("&anonymise_on=on&anonymise_months={wrong}")).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{wrong}");
        assert!(html.contains("Valeur hors des limites : Rendre anonymes"), "{html}");
        let (tick, months) = box_of(&html)?;
        assert!(tick.contains("checked") && months.contains(&format!(r#"value="{wrong}""#)), "{tick} {months}");
        assert!(months.contains(r#"aria-invalid="true""#), "{months}");
    }
    // Une autre durée refusée garde la case et ses mois tels que tapés.
    let (_, html) = get(&app, &format!("{LASTING}?raw_days=5{KEPT}&anonymise_months=30"), &owner).await?;
    let (tick, months) = box_of(&html)?;
    assert!(!tick.contains("checked") && months.contains(r#"value="30""#), "{tick} {months}");

    sqlx::query(
        "UPDATE service_settings SET anonymise_months = 36, auto_close_hours = 0, raw_days = 0, sent_file_days = 0",
    )
    .execute(&pool)
    .await?;
    for language in ["fr", "en", "ar"] {
        let html = get(&app, PAGE, &format!("{owner}; __Host-waqf-lang={language}")).await?.1;
        let (tick, months) = box_of(&html)?;
        assert!(tick.contains("checked") && months.contains(r#"value="36""#), "{language} : {tick} {months}");
        assert!(!html.contains(">settings-") && !html.contains("setting-anonymise"), "clé non traduite, {language}");
    }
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

/// P1-T24 : « Suite d'une demande fermée » : allumée d'office, changée avec le droit « réglages » seulement, au journal une fois.
#[tokio::test]
async fn ac_p1_t24_follow_up_choice_needs_right_and_audited() -> R<()> {
    const PATH: &str = "/admin/settings/follow-ups";
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    for (seed, role) in [(1, "agent"), (2, "viewer")] {
        let (_, who) = account(&pool, &format!("{role}@example.org"), role, Some(seed)).await?;
        assert_eq!(post(&app, PATH, &who, "follow_ups=as_new", false).await?.0, StatusCode::NOT_FOUND, "{role}");
    }
    let (_, admin) = account(&pool, "a@example.org", "admin", Some(3)).await?;
    for body in ["", "follow_ups=on", "x=as_new"] {
        assert_eq!(post(&app, PATH, &admin, body, false).await?.0, StatusCode::BAD_REQUEST, "{body}");
    }
    let (_, html) = get(&app, PAGE, &admin).await?;
    assert!(
        html.contains(r#"name="follow_ups" value="as_new""#) && html.contains("Elle revient à la personne"),
        "{html}"
    );
    let steps = [
        ("as_new", "Réglages enregistrés.", r#"name="follow_ups" value="same_person""#),
        ("as_new", "Elle est donnée comme une demande nouvelle.", r#"name="follow_ups" value="same_person""#),
        ("same_person", "Réglages enregistrés.", r#"name="follow_ups" value="as_new""#),
    ];
    for (to, said, next) in steps {
        let (status, html) = post(&app, PATH, &admin, &format!("follow_ups={to}"), false).await?;
        assert!(status == StatusCode::OK && html.contains(said) && html.contains(next), "{to} : {html}");
    }
    let journal: Vec<String> = sqlx::query_scalar(
        "SELECT concat_ws('|', actor_kind, details->>'setting', details->>'to') FROM audit.audit_log
         WHERE action = 'settings.changed' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(journal, ["agent|follow_ups|as_new", "agent|follow_ups|same_person"]);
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
        (RULES, "name=Saisie".to_owned(), StatusCode::UNPROCESSABLE_ENTITY, "Cette règle ne ferait rien"),
        (RULES, format!("name=Saisie&priority=high&to=a:{agent}&percent=0"), StatusCode::UNPROCESSABLE_ENTITY, wrong),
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
    for body in ["language=xx", "channel=xx", "tag=xx", "product=xx", "priority=xx"] {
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
    assert!(answer("channel=email&language=fr&tag=").await?.contains("Aucune règle ne dit à qui la donner"));

    let review = "À revoir";
    assert!(!get(&app, "/admin/routing", &boss).await?.1.contains(review));
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE email = 'agent@example.org'").execute(&pool).await?;
    let html = get(&app, "/admin/routing", &boss).await?.1;
    assert_eq!(html.matches(review).count(), 3, "{html}");
    assert!(answer("channel=widget&language=ar&tag=").await?.contains("Aucune règle ne dit à qui la donner"));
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

/// P2-T23 (F-CONV-3) : une règle fixe une priorité, avec ou sans destination, d'après le produit s'il y en a au catalogue ; la
/// liste, le formulaire et l'essai le disent, même répartition coupée. Un produit retiré sort du formulaire, qui le dit.
#[tokio::test]
async fn ac_p2_t23_priority_rule_on_screen() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, _) = account(&pool, "agent@example.org", "agent", Some(1)).await?;
    let (_, boss) = account(&pool, "admin@example.org", "admin", Some(2)).await?;
    let new = format!("{RULES}/new");
    for page in [new.as_str(), "/admin/routing"] {
        assert!(!get(&app, page, &boss).await?.1.contains(r#"name="product""#), "catalogue vide : {page}");
    }
    let items: Vec<String> = sqlx::query_scalar(
        "INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position, retired)
         VALUES ('product', 'ecran', 'Écran', 'x', 'x', 1, false), ('product', 'vieux', 'Ancien', 'x', 'x', 2, true),
                ('theme', 'panne', 'Panne', 'x', 'x', 1, false) RETURNING id::text",
    )
    .fetch_all(&pool)
    .await?;
    let [screen, old, theme] = items.as_slice() else { return Err("trois entrées".into()) };
    let page = get(&app, &new, &boss).await?.1;
    assert!(page.contains(screen.as_str()) && !page.contains(old.as_str()) && !page.contains(theme.as_str()), "{page}");
    for body in [
        format!("name=Panne&product={screen}&priority=high&to=&percent="),
        format!("name=Tout&priority=low&to=a:{agent}&percent=100"),
    ] {
        assert_eq!(post(&app, RULES, &boss, &body, false).await?.0, StatusCode::OK, "{body}");
    }
    let refused = post(&app, RULES, &boss, &format!("name=Autre&product={old}&priority=high"), false).await?;
    assert_eq!(refused.0, StatusCode::CONFLICT);
    assert!(refused.1.contains(r#"<option value="high" selected>haute</option>"#), "saisie gardée : {}", refused.1);

    let list = get(&app, "/admin/routing", &boss).await?.1;
    let list = list.split(r#"<ol class="regles">"#).nth(1).and_then(|l| l.split("</ol>").next()).ok_or("liste")?;
    let (first, second) = list.split_once(r#"class="regle-gestes""#).ok_or("gestes")?;
    for shown in ["Produit : <bdi>Écran</bdi>", "<li>Priorité : <bdi>haute</bdi></li>"] {
        assert!(first.contains(shown), "{shown} : {first}");
    }
    assert!(!list.contains("À revoir") && !list.contains("Le reste : au hasard"), "{list}");
    assert!(second.contains("<li>Priorité : <bdi>basse</bdi></li>") && second.contains("100 %"), "{second}");

    let trial = async |query: &str| -> R<Vec<String>> {
        let html = get(&app, &format!("/admin/routing?{query}"), &boss).await?.1;
        let said = html.split(r#"<p role="status">"#).skip(1).filter_map(|t| t.split("</p>").next());
        Ok(said.map(ToOwned::to_owned).collect())
    };
    let gives = "Règle qui décide : <strong><bdi>Tout</bdi></strong>".to_owned();
    let high = "Priorité : <bdi>haute</bdi> · <strong><bdi>Panne</bdi></strong>".to_owned();
    let low = "Priorité : <bdi>basse</bdi> · <strong><bdi>Tout</bdi></strong>".to_owned();
    assert_eq!(trial(&format!("channel=widget&product={screen}")).await?, [gives.clone(), high.clone()]);
    assert_eq!(trial("channel=email").await?, [gives, low]);
    assert_eq!(post(&app, ROUTING, &boss, "routing=off", false).await?.0, StatusCode::OK);
    let off = trial(&format!("channel=widget&product={screen}")).await?;
    assert!(off.len() == 2 && off[0].contains("La répartition est coupée") && off[1] == high, "{off:?}");

    let one = format!("{RULES}/{}", rule_id(&pool, "Panne").await?);
    let lost = "n&#39;est donc plus dans ce formulaire";
    let form = get(&app, &one, &boss).await?.1;
    assert!(form.contains(&format!(r#"<option value="{screen}" selected>Écran</option>"#)), "{form}");
    assert!(form.contains(r#"<option value="high" selected>"#) && !form.contains(lost), "{form}");
    sqlx::query("UPDATE catalogue_items SET retired = true WHERE slug = 'ecran'").execute(&pool).await?;
    assert!(get(&app, &one, &boss).await?.1.contains(lost));
    let html = get(&app, "/admin/routing", &boss).await?.1;
    assert_eq!(html.matches("À revoir").count(), 1, "{html}");
    assert!(html.contains("cette règle ne joue plus"), "{html}");
    // Destinations perdues : la phrase dit si la priorité joue encore.
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE email = 'agent@example.org'").execute(&pool).await?;
    let (rank, nobody) = ("mais fixe toujours la priorité", "elle ne donne donc plus de demande");
    let html = get(&app, "/admin/routing", &boss).await?.1;
    assert!(html.contains(rank) && !html.contains(nobody), "{html}");
    sqlx::query("UPDATE routing_rules SET priority = NULL WHERE name = 'Tout'").execute(&pool).await?;
    let html = get(&app, "/admin/routing", &boss).await?.1;
    assert!(!html.contains(rank) && html.contains(nobody), "{html}");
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

const BOT: &str = "/admin/settings/bot";
const HOUR: i64 = 3_600_000_000;

/// La sécurité des comptes a changé pour la dernière fois à `micros`.
async fn changed(pool: &PgPool, micros: i64) -> R<()> {
    let set = "UPDATE agents SET security_changed_at = to_timestamp(0) + $1 * interval '1 microsecond'";
    sqlx::query(set).bind(micros).execute(pool).await?;
    Ok(())
}

/// `hours` : délai coché ; vide : décoché.
fn protections(version: &str, hours: &str, second: &str) -> String {
    let (on, hours) = if hours.is_empty() { ("off", "24") } else { ("on", hours) };
    format!(
        r#"{{"version":"{version}","bot_lockout_on":"{on}","bot_lockout_hours":"{hours}","bot_second_person":"{second}"}}"#
    )
}

/// La partie « bot » de la page.
async fn protected(app: &Router, who: &str) -> R<String> {
    let html = get(app, PAGE, who).await?.1;
    let after = html.split(r#"<h2 id="bot">"#).nth(1).ok_or("partie absente")?;
    Ok(after.split("<h2").next().ok_or("fin")?.to_owned())
}

/// P5-T17 : le propriétaire règle les deux protections du bot, l'administrateur les lit et annule ce qui attend, les
/// autres rôles ne voient rien. Au départ : aucun délai (24 heures proposées), et jamais de deuxième personne (P5-T17c).
#[tokio::test]
async fn ac_p5_t17_protections_by_role() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let ask = format!("{BOT}?bot_lockout_on=on&bot_lockout_hours=1&bot_second_person=never");
    let body = protections("0", "1", "never");
    for (seed, role) in [(1, "agent"), (2, "viewer"), (3, "admin")] {
        let (_, who) = account(&pool, &format!("{role}@example.org"), role, Some(seed)).await?;
        assert_eq!(get(&app, &ask, &who).await?.0, StatusCode::NOT_FOUND, "{role}");
        assert_eq!(post(&app, BOT, &who, &body, true).await?.0, StatusCode::NOT_FOUND, "{role}");
        let cancelled = post(&app, &format!("{BOT}/cancel"), &who, "bot_version=0", false).await?;
        let expected = if role == "admin" { StatusCode::OK } else { StatusCode::NOT_FOUND };
        assert_eq!(cancelled.0, expected, "{role}");
        if role == "admin" {
            assert!(cancelled.1.contains("Aucun changement"), "{}", cancelled.1);
            let html = protected(&app, &who).await?;
            assert!(html.contains("Seul un propriétaire les change"), "{html}");
            assert_eq!((html.matches(" disabled").count(), html.matches("<button").count()), (3, 0), "{html}");
        }
    }
    let (_, owner) = account(&pool, "o@example.org", "owner", Some(4)).await?;
    let html = protected(&app, &owner).await?;
    assert!(html.contains(r#"name="bot_lockout_on" value="on" aria"#), "décochée au départ : {html}");
    assert!(html.contains(r#"name="bot_lockout_hours" value="24" min="1" max="168""#), "{html}");
    assert!(html.contains(r#"<option value="never" selected>"#) && html.matches("<option").count() == 4, "{html}");
    assert_eq!((html.matches(" disabled").count(), html.matches("<button").count()), (0, 1), "{html}");
    assert!(!html.contains("aria-invalid") && !html.contains("Un changement attend"), "{html}");
    for language in ["fr", "en", "ar"] {
        let who = format!("{owner}; __Host-waqf-lang={language}");
        for html in [protected(&app, &who).await?, get(&app, &ask, &who).await?.1] {
            assert!(
                !html.contains(">setting-") && !html.contains(">bot-rules-"),
                "clé non traduite, {language} : {html}"
            );
        }
    }
    Ok(())
}

/// P5-T17b : sans délai coché, assouplir vaut tout de suite, même pour un compte qui vient de changer ; cocher le délai
/// aussi. Coché, le décocher attend, et la page le dit.
#[tokio::test]
async fn ac_p5_t17_nothing_waits_until_the_delay_is_ticked() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, owner) = account(&pool, "o@example.org", "owner", Some(1)).await?;
    changed(&pool, NOW).await?;
    // Jamais de deuxième personne au départ (P5-T17c) : rien ne devient plus souple, rien à rappeler.
    let html = get(&app, &format!("{BOT}?bot_lockout_hours=&bot_second_person=never"), &owner).await?.1;
    assert!(html.contains(r#"id="settings-bot""#) && !html.contains("Une personne qui publie seule"), "{html}");
    sqlx::query("UPDATE service_settings SET bot_lockout_hours = 24, bot_second_person = 'risky'")
        .execute(&pool)
        .await?;
    let html = get(&app, &format!("{BOT}?bot_lockout_hours=&bot_second_person=never"), &owner).await?.1;
    assert!(html.contains("Une personne qui publie seule"), "{html}");
    assert!(html.contains("<td>aucun délai</td><td>aucun délai</td><td>pas de changement</td>"), "{html}");
    let row = "<td>Pour les changements à risque</td><td>Jamais : chacun publie seul</td><td>tout de suite</td>";
    assert!(html.contains(row) && html.contains(r#"id="settings-bot""#), "{html}");
    assert!(
        !html.contains("commencera à cette heure") && !html.contains("il y a peu (passkey, rôle ou droit). "),
        "{html}"
    );
    assert!(html.contains(r#"name="bot_lockout_on" value="off""#), "{html}");
    let sign = async || reauthenticated(&pool, "o@example.org", ReauthPurpose::SensitiveSettings).await;
    sign().await?;
    assert_eq!(post(&app, BOT, &owner, &protections("0", "", "never"), true).await?.0, StatusCode::NO_CONTENT);
    let html = protected(&app, &owner).await?;
    assert!(html.contains(r#"value="never" selected"#) && !html.contains("Un changement attend"), "{html}");
    assert!(get(&app, "/admin?q=bot", &owner).await?.1.contains("aucun délai"));

    let html =
        get(&app, &format!("{BOT}?bot_lockout_on=on&bot_lockout_hours=5&bot_second_person=never"), &owner).await?.1;
    assert!(html.contains("<td>aucun délai</td><td>5 heures</td><td>tout de suite</td>"), "{html}");
    assert!(html.contains("Ce délai vaut aussi pour votre compte"), "{html}");
    assert!(html.contains(r#"name="bot_lockout_on" value="on""#), "{html}");
    sign().await?;
    assert_eq!(post(&app, BOT, &owner, &protections("1", "5", "never"), true).await?.0, StatusCode::NO_CONTENT);
    assert!(protected(&app, &owner).await?.contains(r#"name="bot_lockout_on" value="on" checked"#));
    changed(&pool, NOW - 5 * HOUR).await?;
    let html = get(&app, &format!("{BOT}?bot_lockout_hours=5&bot_second_person=never"), &owner).await?.1;
    assert!(html.contains("<td>5 heures</td><td>aucun délai</td><td>plus tard</td>"), "{html}");
    assert!(!html.contains("Ce délai vaut aussi pour votre compte"), "{html}");
    assert!(html.contains("2026-11-30 05:54 UTC"), "{html}");
    sign().await?;
    assert_eq!(post(&app, BOT, &owner, &protections("2", "", "never"), true).await?.0, StatusCode::NO_CONTENT);
    let html = protected(&app, &owner).await?;
    let waits = "Délai de sécurité du bot (heures) : aucun délai</li>";
    assert!(html.contains("Un changement attend") && html.contains(waits), "{html}");
    Ok(())
}

/// Assouplir : la confirmation dit quand cela commence sans rien enregistrer, il faut la clé prévue pour ce geste, et la
/// page montre ensuite ce qui attend, qu'un administrateur annule. Resserrer vaut tout de suite.
#[tokio::test]
async fn ac_p5_t17_loosening_confirmed_then_cancelled() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, owner) = account(&pool, "o@example.org", "owner", Some(1)).await?;
    let (_, admin) = account(&pool, "a@example.org", "admin", Some(2)).await?;
    testkit::bot::delay(&pool, 24, "risky").await?;
    changed(&pool, NOW - 24 * HOUR).await?;
    let confirm = async |hours: &str, second: &str| {
        get(&app, &format!("{BOT}?bot_lockout_on=on&bot_lockout_hours={hours}&bot_second_person={second}"), &owner)
            .await
    };
    let (status, html) = confirm("48", "risky_agents").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("<td>24 heures</td><td>48 heures</td><td>tout de suite</td>"), "{html}");
    let agents = "Pour les changements à risque, sauf si un administrateur ou un propriétaire publie";
    let row = format!("<td>Pour les changements à risque</td><td>{agents}</td><td>plus tard</td>");
    assert!(html.contains(&row), "{html}");
    // NOW vaut 2026-11-30 00:53:20 : 24 heures plus tard, à la minute suivante.
    assert!(html.contains(r#"datetime="2026-12-01T00:54Z">2026-12-01 00:54 UTC"#), "{html}");
    assert!(!html.contains("Il faudra toujours deux personnes"), "{html}");
    assert!(html.contains("Une personne qui publie seule") && !html.contains("celui-ci le remplace"), "{html}");
    assert!(html.contains(r#"data-purpose="sensitive_settings""#) && html.contains(r#"id="settings-bot""#), "{html}");
    let html = confirm("24", "risky").await?.1;
    assert!(html.contains(r#"id="settings-bot""#), "jamais enregistrées, les mêmes valeurs se confirment : {html}");
    assert!(!html.contains("Une personne qui publie seule") && !html.contains("Il faudra toujours deux"), "{html}");
    let html = confirm("24", "always").await?.1;
    assert!(html.contains("<td>24 heures</td><td>24 heures</td><td>pas de changement</td>"), "{html}");
    assert!(!html.contains("commencera") && !html.contains("Une personne qui publie seule"), "{html}");
    assert!(!html.contains("Ce délai vaut aussi pour votre compte"), "même délai, rien à redire : {html}");
    assert!(html.contains("Il faudra toujours deux personnes"), "{html}");
    let stored = async || {
        Ok::<(i64, Option<i32>), Box<dyn Error>>(
            sqlx::query_as("SELECT bot_version, bot_lockout_hours FROM service_settings").fetch_one(&pool).await?,
        )
    };
    assert_eq!(stored().await?, (0, Some(24)), "rien d'enregistré par la confirmation");

    let body = protections("0", "48", "risky_agents");
    assert_eq!(post(&app, BOT, &owner, &body, false).await?.0, StatusCode::UNAUTHORIZED);
    reauthenticated(&pool, "o@example.org", ReauthPurpose::ManageTeam).await?;
    assert_eq!(post(&app, BOT, &owner, &body, true).await?.0, StatusCode::UNAUTHORIZED, "clé d'un autre geste");
    reauthenticated(&pool, "o@example.org", ReauthPurpose::SensitiveSettings).await?;
    for wrong in [
        protections("0", "0", "risky"),
        protections("0", "24", "off"),
        protections("x", "24", "risky"),
        protections("0", "24", "risky").replace("\"on\"", "\"oui\""),
    ] {
        assert_eq!(post(&app, BOT, &owner, &wrong, true).await?.0, StatusCode::UNPROCESSABLE_ENTITY, "{wrong}");
    }
    assert_eq!(post(&app, BOT, &owner, &body, true).await?.0, StatusCode::NO_CONTENT);
    assert_eq!(stored().await?, (1, Some(48)));
    reauthenticated(&pool, "o@example.org", ReauthPurpose::SensitiveSettings).await?;
    let stale = answer(&app, BOT, &owner, &body, true).await?;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    assert!(!stale.headers().contains_key("X-Waqf-Refused"), "page périmée, pas compte bloqué");

    let html = protected(&app, &owner).await?;
    assert!(html.contains(r#"value="48" min="1""#) && html.contains(r#"value="risky" selected"#), "{html}");
    assert!(confirm("48", "risky_agents").await?.1.contains("Aucun changement"));
    let html = confirm("48", "never").await?.1;
    assert!(html.contains("celui-ci le remplace"), "{html}");
    let html = protected(&app, &admin).await?;
    assert!(html.contains("Un changement attend") && html.contains("2026-12-01 00:54 UTC"), "{html}");
    assert!(html.contains(agents) && html.contains("Annuler ce changement"), "{html}");
    let cancel = format!("{BOT}/cancel");
    let (status, html) = post(&app, &cancel, &admin, "bot_version=0", false).await?;
    assert_eq!((status, html.contains("Un collègue a changé")), (StatusCode::CONFLICT, true), "{html}");
    assert_eq!(post(&app, &cancel, &admin, "", false).await?.0, StatusCode::CONFLICT);
    let (status, html) = post(&app, &cancel, &admin, "bot_version=1", false).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Changement annulé") && !html.contains("Un changement attend"), "{html}");
    assert_eq!(stored().await?, (2, Some(48)));
    Ok(())
}

/// Un compte qui vient de changer lit la fin de son délai à la place de la clé ; une demande directe est refusée. Une
/// saisie hors bornes reste à l'écran, et une panne n'est jamais une page vide.
#[tokio::test]
async fn ac_p5_t17_locked_account_and_wrong_values() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, owner) = account(&pool, "o@example.org", "owner", Some(1)).await?;
    changed(&pool, NOW - HOUR).await?;
    testkit::bot::delay(&pool, 24, "risky").await?;
    let ask = format!("{BOT}?bot_lockout_on=on&bot_lockout_hours=1&bot_second_person=never");
    let html = get(&app, &ask, &owner).await?.1;
    assert!(html.contains("Votre compte a changé il y a peu") && !html.contains(r#"id="reauth""#), "{html}");
    assert!(!html.contains(r#"id="settings-bot""#), "{html}");
    reauthenticated(&pool, "o@example.org", ReauthPurpose::SensitiveSettings).await?;
    let refused = answer(&app, BOT, &owner, &protections("0", "1", "never"), true).await?;
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert_eq!(refused.headers().get("X-Waqf-Refused").ok_or("raison")?, "locked");

    for (hours, second) in [("0", "never"), ("169", "never"), ("%3Cb", "never"), ("12", "off"), ("", "")] {
        let path = format!("{BOT}?bot_lockout_on=on&bot_lockout_hours={hours}&bot_second_person={second}");
        let (status, html) = get(&app, &path, &owner).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}");
        assert!(html.contains("Valeur hors des limites : Délai de sécurité du bot"), "{html}");
        assert_eq!(html.matches(r#"aria-invalid="true""#).count(), 1, "le champ à corriger");
        let kept = if hours == "%3Cb" { "&#60;b" } else { hours };
        assert!(html.contains(&format!(r#"name="bot_lockout_hours" value="{kept}""#)), "{path} : {html}");
        assert!(html.contains(r#"name="bot_lockout_on" value="on" checked"#), "la case reste cochée : {html}");
    }
    let (status, html) = get(&app, &format!("{BOT}?bot_lockout_hours=12&bot_second_person=off"), &owner).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains(r#"name="bot_lockout_on" value="on" aria"#), "la case reste décochée : {html}");
    sqlx::raw_sql("ALTER TABLE service_settings RENAME COLUMN bot_version TO absente").execute(&pool).await?;
    for path in [PAGE, ask.as_str()] {
        assert_eq!(get(&app, path, &owner).await?.0, StatusCode::INTERNAL_SERVER_ERROR, "{path}");
    }
    let body = protections("0", "1", "never");
    assert_eq!(post(&app, BOT, &owner, &body, true).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    let cancelled = post(&app, &format!("{BOT}/cancel"), &owner, "bot_version=0", false).await?;
    assert_eq!(cancelled.0, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}

const REMINDERS: &str = "/admin/settings/reminders";

fn reminders(version: i64, soon: &str, article: &str, answer: &str, late: &str) -> String {
    format!(
        "reminders_version={version}&sla_soon_hours={soon}&article_review_days={article}&answer_review_days={answer}\
         &translation_late_days={late}&notice_keep_hours="
    )
}

/// P2-T40a : seuil « bientôt en retard » et rappels de relecture. Droit du quotidien (D17), bornes dites, page périmée
/// refusée, journal, et les écrans suivent sans redémarrer.
#[tokio::test]
async fn ac_p2_t40_reminders_saved_or_explained() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = account(&pool, "g@example.org", "agent", Some(2)).await?;
    assert_eq!(
        post(&app, REMINDERS, &agent, &reminders(0, "4", "30", "30", "1"), false).await?.0,
        StatusCode::NOT_FOUND
    );
    let (_, admin) = account(&pool, "a@example.org", "admin", Some(1)).await?;
    // Une demande de 14 h, première réponse attendue à 24 h ; un article relu il y a 100 jours.
    sqlx::query(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, created_at, status_since)
         SELECT id, 'email', 'open', t, t FROM c, (SELECT to_timestamp($1 / 1000000) - interval '14 hours' AS t) AS at",
    )
    .bind(NOW)
    .execute(&pool)
    .await?;
    sqlx::raw_sql(
        "INSERT INTO kb_collections (slug, titles) VALUES ('compte', '{\"fr\":\"Compte\"}');
         INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, author_id, updated_at)
           SELECT '0193b5f0-0000-7000-8000-0000000000a1', c.id, '0193b5f0-0000-7000-8000-0000000000a1', 'fr', 'acces',
                  'Mon accès', 'x', a.id, now() FROM kb_collections c, agents a WHERE a.role = 'admin';
         INSERT INTO article_versions (article_id, number, title, body_md, author_id, created_at)
           SELECT id, 1, title, body_md, author_id, now() FROM articles;",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "UPDATE articles SET status = 'published', live_version = 1,
           last_reviewed_at = to_timestamp($1 / 1000000) - interval '100 days'",
    )
    .bind(NOW)
    .execute(&pool)
    .await?;
    let soon = async || {
        Ok::<_, Box<dyn Error>>(get(&app, "/inbox?view=unassigned", &admin).await?.1.contains("mark mark-soon"))
    };
    let due = async || Ok::<_, Box<dyn Error>>(get(&app, "/kb", &admin).await?.1);
    assert!(!soon().await? && !due().await?.contains("À relire"), "4 heures et 182 jours sans réglage");
    let html = get(&app, PAGE, &admin).await?.1;
    for field in [
        r#"name="sla_soon_hours" value="4" min="1" max="168""#,
        r#"name="article_review_days" value="182" min="30" max="1096""#,
        r#"name="answer_review_days" value="182" min="30" max="1096""#,
        r#"name="translation_late_days" value="14" min="1" max="366""#,
        r#"name="notice_keep_hours" value="" min="24" max="8760""#,
    ] {
        assert!(html.contains(field), "{field} : {html}");
    }

    let (status, html) = post(&app, REMINDERS, &admin, &reminders(0, "10", "100", "", "20"), false).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"role="status" class="fait">Réglages enregistrés."#), "{html}");
    assert!(html.contains(r#"name="reminders_version" value="1""#) && html.contains(r#"value="10" min="1""#), "{html}");
    assert!(html.contains(r#"name="answer_review_days" value="" min="30""#), "vide : jamais. {html}");
    assert!(soon().await?, "il reste 10 heures : bientôt en retard");
    let html = due().await?;
    assert!(html.contains(">À relire<") && html.contains("1 article à relire") && html.contains("100 jours"), "{html}");
    let html = get(&app, "/admin", &admin).await?.1;
    for (name, state) in [
        ("sla_soon_hours", "10 heures"),
        ("article_review_days", "100 jours"),
        ("answer_review_days", "jamais"),
        ("translation_late_days", "20 jours"),
    ] {
        let (_, item) = html.split_once(&format!("/admin/settings#{name}\"")).ok_or(name)?;
        let item = item.split("href=").next().unwrap_or_default();
        assert!(item.contains(state), "{name} : {item}");
    }
    let (status, html) = post(&app, REMINDERS, &admin, &reminders(1, "10", "100", "", "20"), false).await?;
    assert_eq!((status, html.contains("Aucun changement")), (StatusCode::OK, true));
    let unseen = reminders(1, "9", "100", "", "20").replace("reminders_version=1&", "");
    assert!(!unseen.contains("version"), "{unseen}");
    let status = post(&app, REMINDERS, &admin, &unseen, false).await?.0;
    assert_eq!(status, StatusCode::CONFLICT, "sans la version vue, rien n'est écrasé");
    assert_eq!(post(&app, REMINDERS, &admin, &reminders(1, "10", "", "", "20"), false).await?.0, StatusCode::OK);
    assert!(!due().await?.contains("À relire"), "jamais");

    for (form, message, kept) in [
        (reminders(2, "169", "100", "30", "20"), "Valeur hors des limites : Marquer", r#"value="169""#),
        (reminders(2, "", "100", "30", "20"), "Valeur hors des limites : Marquer", r#"value="100""#),
        (reminders(2, "10", "29", "30", "20"), "Valeur hors des limites : Relire un article", r#"value="29""#),
        (reminders(2, "10", "30", "1097", "20"), "Valeur hors des limites : Relire une réponse", r#"value="1097""#),
        (reminders(2, "10", "30", "30", "0"), "Valeur hors des limites : Signaler une traduction", r#"value="0""#),
    ] {
        let (status, html) = post(&app, REMINDERS, &admin, &form, false).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{form}");
        assert!(html.contains(message) && html.contains(kept), "{form} : {html}");
        assert_eq!(html.matches(r#"aria-invalid="true""#).count(), 1, "le champ à corriger");
        assert!(html.contains(r#"name="reminders_version" value="2""#), "{html}");
    }
    let (status, html) = post(&app, REMINDERS, &admin, &reminders(1, "5", "30", "30", "1"), false).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains("Un collègue a changé") && html.contains(r#"value="10" min="1""#), "{html}");
    // Une saisie refusée sur une page périmée le reste une fois corrigée.
    let html = post(&app, REMINDERS, &admin, &reminders(1, "0", "30", "30", "1"), false).await?.1;
    assert!(html.contains(r#"name="reminders_version" value="1""#), "{html}");
    // P2-T40a : l'abandon d'un avis en retard, jamais au départ, se lit et se règle au même endroit.
    let keep = |hours: &str| format!("{}{hours}", reminders(2, "10", "", "", "20"));
    let (status, html) = post(&app, REMINDERS, &admin, &keep("23"), false).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("Valeur hors des limites : Abandonner un avis"), "{html}");
    // La saisie refusée se voit : son repli est ouvert (P1-T27).
    assert!(html.contains(r#"<details class="plus" open>"#), "{html}");
    assert!(html.contains("à 8760. Conseillé : jamais."), "{html}");
    assert_eq!(post(&app, REMINDERS, &admin, &keep("24"), false).await?.0, StatusCode::OK);
    let html = get(&app, "/admin", &admin).await?.1;
    let (_, item) = html.split_once("/admin/settings#notice_keep_hours\"").ok_or("sommaire")?;
    assert!(item.split("href=").next().unwrap_or_default().contains("24 heures"), "{item}");
    let changed: Vec<String> = sqlx::query_scalar(
        "SELECT (details->>'setting') || ' ' || (details->>'from') || ' ' || (details->>'to') FROM audit.audit_log
         WHERE action = 'settings.changed' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    let first = [
        "sla_soon_hours 4 10",
        "article_review_days 182 100",
        "answer_review_days 182 0",
        "translation_late_days 14 20",
    ];
    assert_eq!(
        changed,
        first.into_iter().chain(["article_review_days 100 0", "notice_keep_hours 0 24"]).collect::<Vec<_>>()
    );
    assert_eq!(versions(&pool).await?, (0, 0), "les autres groupes ne bougent pas");
    Ok(())
}

const PAUSES: &str = "/admin/settings/pauses";

fn pauses(version: i64, [usual, second, third, fourth, fifth]: [&str; 5]) -> String {
    format!(
        "pauses_version={version}&pause_usual_hours={usual}&pause_2_hours={second}&pause_3_hours={third}\
         &pause_4_hours={fourth}&pause_5_hours={fifth}"
    )
}

/// P2-T40a : les durées de « Mettre en pause » se règlent avec le droit du quotidien (D17) ; la demande
/// les propose sans redémarrer.
#[tokio::test]
async fn ac_p2_t40_pauses_saved_or_explained() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, agent) = account(&pool, "g@example.org", "agent", Some(2)).await?;
    let form = pauses(0, ["48", "2", "", "72", "336"]);
    assert_eq!(post(&app, PAUSES, &agent, &form, false).await?.0, StatusCode::NOT_FOUND);
    let (_, admin) = account(&pool, "a@example.org", "admin", Some(1)).await?;
    let number: i64 = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since)
         SELECT id, 'email', 'open', now() FROM c RETURNING number",
    )
    .fetch_one(&pool)
    .await?;
    let request = format!("/c/WS-{number}");
    // Le menu « Mettre en pause », et le bouton de la touche z.
    let menu = async || {
        let html = get(&app, &request, &admin).await?.1;
        let menu = html.split_once("snooze-menu").and_then(|(_, rest)| rest.split_once("</details>")).ok_or("menu")?.0;
        let values = menu.split("value=\"snooze-").skip(1).filter_map(|v| Some(v.split_once('"')?.0.to_owned()));
        let labels =
            menu.split("<button").skip(1).filter_map(|b| Some(b.split_once('>')?.1.split_once('<')?.0.to_owned()));
        let usual = menu.split_once("id=\"status-snooze\"").and_then(|(_, b)| b.split_once('>')?.1.split_once('<'));
        let usual = usual.ok_or("touche z")?.0.to_owned();
        assert!(menu.contains(&format!("title=\"Z : Mettre en pause pendant {usual}\"")), "{menu}");
        Ok::<_, Box<dyn Error>>((values.collect::<Vec<_>>(), labels.collect::<Vec<_>>(), usual))
    };
    let (values, labels, usual) = menu().await?;
    assert_eq!(values, ["1h", "4h", "24h", "72h", "168h"]);
    assert_eq!(labels, ["1 heure", "4 heures", "1 jour", "3 jours", "1 semaine"]);
    assert_eq!(usual, "1 jour");
    let html = get(&app, PAGE, &admin).await?.1;
    for (i, value) in ["24", "1", "4", "72", "168"].into_iter().enumerate() {
        let name = if i == 0 { "usual".to_owned() } else { (i + 1).to_string() };
        let field = format!(r#"name="pause_{name}_hours" value="{value}" min="1" max="2160""#);
        assert!(html.contains(&field), "{field} : {html}");
    }

    let (status, html) = post(&app, PAUSES, &admin, &form, false).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"role="status" class="fait">Réglages enregistrés."#), "{html}");
    assert!(html.contains(r#"name="pauses_version" value="1""#), "{html}");
    assert!(html.contains(r#"name="pause_3_hours" value="" min="1""#), "vide : pas proposée. {html}");
    let (values, labels, usual) = menu().await?;
    assert_eq!(values, ["2h", "48h", "72h", "336h"]);
    assert_eq!(labels, ["2 heures", "2 jours", "3 jours", "2 semaines"]);
    assert_eq!(usual, "2 jours");
    let html = get(&app, "/admin", &admin).await?.1;
    let (_, item) = html.split_once("/admin/settings#pauses\"").ok_or("ligne des réglages")?;
    let item = item.split("href=").next().unwrap_or_default();
    assert!(item.contains("2 heures · 2 jours · 3 jours · 2 semaines"), "{item}");

    let (status, html) = post(&app, PAUSES, &admin, &pauses(1, ["48", "2", "", "72", "336"]), false).await?;
    assert_eq!((status, html.contains("Aucun changement")), (StatusCode::OK, true));
    let unseen = pauses(1, ["5", "2", "", "72", "336"]).replace("pauses_version=1&", "");
    assert_eq!(post(&app, PAUSES, &admin, &unseen, false).await?.0, StatusCode::CONFLICT);
    for (values, message, kept) in [
        (["", "2", "", "72", "336"], "Valeur hors des limites : Pause habituelle", r#"value="336""#),
        (["48", "2161", "", "72", "336"], "Valeur hors des limites : Deuxième durée", r#"value="2161""#),
    ] {
        let (status, html) = post(&app, PAUSES, &admin, &pauses(1, values), false).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(html.contains(message) && html.contains(kept), "{html}");
        assert_eq!(html.matches(r#"aria-invalid="true""#).count(), 1, "le champ à corriger");
        assert!(html.contains(r#"name="pauses_version" value="1""#), "{html}");
    }
    let (status, html) = post(&app, PAUSES, &admin, &pauses(0, ["5", "", "", "", ""]), false).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains("Un collègue a changé") && html.contains(r#"value="48" min="1""#), "{html}");
    let html = post(&app, PAUSES, &admin, &pauses(0, ["0", "", "", "", ""]), false).await?.1;
    assert!(html.contains(r#"name="pauses_version" value="0""#), "corrigée, elle reste périmée : {html}");
    let changed: i64 =
        sqlx::query_scalar("SELECT count(*) FROM audit.audit_log WHERE details->>'setting' LIKE 'pause\\_%\\_hours'")
            .fetch_one(&pool)
            .await?;
    assert_eq!((changed, versions(&pool).await?), (4, (0, 0)), "quatre durées changées, les autres groupes intacts");

    // Les nombres s'accordent dans chaque langue.
    let cases = [
        ("en", 1, [1, 2, 3, 11, 100], "1 hour · 2 hours · 3 hours · 11 hours · 100 hours"),
        ("en", 24, [1, 2, 3, 11, 90], "1 day · 2 days · 3 days · 11 days · 90 days"),
        ("en", 168, [1, 2, 3, 11, 12], "1 week · 2 weeks · 3 weeks · 11 weeks · 12 weeks"),
        ("ar", 1, [1, 2, 3, 11, 100], "ساعة واحدة · ساعتين · 3 ساعات · 11 ساعة · 100 ساعة"),
        ("ar", 24, [1, 2, 3, 11, 90], "يوم واحد · يومين · 3 أيام · 11 يومًا · 90 يومًا"),
        ("ar", 168, [1, 2, 3, 11, 12], "أسبوع واحد · أسبوعين · 3 أسابيع · 11 أسبوعًا · 12 أسبوعًا"),
    ];
    for (version, (language, unit, counts, expected)) in (1..).zip(cases) {
        let hours = counts.map(|count: u32| (count * unit).to_string());
        let form = pauses(version, hours.each_ref().map(String::as_str));
        assert_eq!(post(&app, PAUSES, &admin, &form, false).await?.0, StatusCode::OK, "{language} {unit}");
        let html = get(&app, "/admin", &format!("{admin}; __Host-waqf-lang={language}")).await?.1;
        assert!(html.contains(expected), "{expected} : {html}");
    }
    Ok(())
}

/// P2-T58 : la place des images se règle à l'écran (D17) : bornes dites, page périmée refusée, journal.
#[tokio::test]
async fn ac_p2_t58_image_room_saved_or_explained() -> R<()> {
    const IMAGES: &str = "/admin/settings/images";
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let form = |version: i64, total: &str, person: &str| {
        format!("images_version={version}&library_images={total}&person_images={person}")
    };
    let (_, agent) = account(&pool, "g@example.org", "agent", Some(2)).await?;
    assert_eq!(post(&app, IMAGES, &agent, &form(0, "2000", "50"), false).await?.0, StatusCode::NOT_FOUND);
    let (_, admin) = account(&pool, "a@example.org", "admin", Some(1)).await?;
    let (status, html) = post(&app, IMAGES, &admin, &form(0, "2000", "50"), false).await?;
    assert_eq!(status, StatusCode::OK);
    for part in [
        "Réglages enregistrés.",
        r#"name="images_version" value="1""#,
        r#"name="library_images" value="2000" min="100" max="3000""#,
        r#"name="person_images" value="50" min="10" max="3000""#,
        "place pour 2000",
    ] {
        assert!(html.contains(part), "{part} : {html}");
    }
    let (status, html) = post(&app, IMAGES, &admin, &form(1, "2000", "50"), false).await?;
    assert_eq!((status, html.contains("Aucun changement")), (StatusCode::OK, true));
    for (sent, message, kept) in [
        (form(1, "3001", "50"), "Valeur hors des limites : Images gardées en tout", r#"value="3001""#),
        (form(1, "2000", ""), "Valeur hors des limites : Images par personne", r#"value="2000""#),
    ] {
        let (status, html) = post(&app, IMAGES, &admin, &sent, false).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{sent}");
        assert!(html.contains(message) && html.contains(kept), "{sent} : {html}");
        assert!(html.contains(r#"name="images_version" value="1""#), "{html}");
    }
    // Page périmée, ou version absente.
    assert_eq!(post(&app, IMAGES, &admin, &form(0, "500", "50"), false).await?.0, StatusCode::CONFLICT);
    assert_eq!(post(&app, IMAGES, &admin, "library_images=500&person_images=50", false).await?.0, StatusCode::CONFLICT);
    let changed: Vec<String> = sqlx::query_scalar(
        "SELECT (details->>'setting') || ' ' || (details->>'to') FROM audit.audit_log WHERE action = 'settings.changed' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(changed, ["library_images 2000", "person_images 50"]);
    Ok(())
}
