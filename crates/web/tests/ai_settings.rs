//! P6-T5b2d : page `/admin/ai`, les brouillons de l'IA réglés par le propriétaire, avec sa clé. Aucun modèle n'est appelé.
//! Données inventées, domaines `example.*`.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use data_encoding::BASE64URL_NOPAD;
use domain::proof_of_work::Difficulty;
use domain::{Timestamp, limits};
use sqlx::PgPool;
use store::ai_service::ServiceKey;
use store::sessions::{ReauthPurpose, ReauthTokenHash};
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{AiModel, AiPlace, AiService, CsrfKey, FormGround, IpHashKey, Options, PrivacyUrls, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
/// 30 novembre 2026.
const NOW: i64 = 1_796_000_000_000_000;
const TOKEN: [u8; 32] = [7; 32];
const PAGE: &str = "/admin/ai";
const CONFIRM: &str = "/admin/ai/confirm";
const ON: &str = "/admin/ai/confirm?ai_on=1&ai_calls_a_day=40&ai_fresh_days=";

fn settings() -> R<Settings> {
    Ok(Settings {
        public_origin: PublicOrigin::parse(ORIGIN)?,
        client_ip: ClientIpSource::parse("proxy", &PublicOrigin::parse(ORIGIN)?)?,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: domain::response::AllowedLinks::default(),
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    })
}

/// `model` : un modèle est configuré, et une fiche ne tient jamais dans son sommaire. `elsewhere` : politique publiée ailleurs.
fn app(pool: &PgPool, model: bool, elsewhere: bool) -> R<Router> {
    app_at(pool, model.then_some(AiPlace::Ours), elsewhere, false)
}

/// `service` : la partie « Un autre service » et le tableau des usages sont là.
fn app_at(pool: &PgPool, place: Option<AiPlace>, elsewhere: bool, service: bool) -> R<Router> {
    let key = Arc::new(ServiceKey::derive_from_hex(&"21".repeat(32))?);
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    let privacy =
        elsewhere.then(|| PrivacyUrls::parse("https://www.example.org/vie-privee", None, None)).transpose()?;
    let options = Options {
        ai: place.map(|place| AiModel::new(place, |cards| cards.len().min(1))),
        ai_service: service.then_some(AiService { key, trial: None }),
        form_ground: Some(FormGround { difficulty: Difficulty::default(), privacy }),
        ..Options::default()
    };
    Ok(web::router_with_options(settings()?, pool.clone(), clock, options)?)
}

/// Session complète d'un compte de ce rôle, ouverte à NOW.
async fn account(pool: &PgPool, role: &str, seed: u8) -> R<String> {
    sqlx::query(
        "WITH a AS (INSERT INTO agents (email, display_name, role, created_at)
                    VALUES ($3 || '@example.org', $3, $3::agent_role, '2026-01-01') RETURNING id)
         INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind)
         SELECT sha256($1), id, t, t, t + interval '15 minutes', 'full' FROM a, to_timestamp($2 / 1000000) AS t",
    )
    .bind([seed; 32].as_slice())
    .bind(NOW)
    .bind(role)
    .execute(pool)
    .await?;
    Ok(format!("__Host-sid={}", BASE64URL_NOPAD.encode(&[seed; 32])))
}

/// La personne vient de toucher sa clé pour les réglages sensibles.
async fn key(pool: &PgPool) -> R {
    sqlx::query("UPDATE sessions SET reauth_at = to_timestamp($1::bigint / 1000000), reauth_token_hash = $2")
        .bind(NOW)
        .bind(ReauthTokenHash::of(&TOKEN, ReauthPurpose::SensitiveSettings).as_bytes().as_slice())
        .execute(pool)
        .await?;
    Ok(())
}

async fn get(app: &Router, path: &str, who: &str) -> R<(StatusCode, String)> {
    let res = app
        .clone()
        .oneshot(
            Request::get(path)
                .header(header::COOKIE, who)
                .header("x-waqf-client-ip", "192.0.2.7")
                .body(Body::empty())?,
        )
        .await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Ce que le script envoie une fois la clé touchée (`token`).
async fn save(app: &Router, who: &str, values: [i64; 4], token: bool) -> R<StatusCode> {
    let [version, on, calls, days] = values;
    let body = format!(
        r#"{{"version":{version},"ai_on":{on},"ai_calls_a_day":{calls},"ai_fresh_days":{days},"ai_use_drafts":1,"ai_use_translate":1,"ai_use_summary":1,"ai_use_orders":1,"ai_use_voice":1,"ai_use_tags":0}}"#
    );
    send(app, who, body, token).await
}

/// La même chose, avec le corps voulu.
async fn send(app: &Router, who: &str, body: String, token: bool) -> R<StatusCode> {
    let res = app.clone().oneshot(Request::get("/login").header(header::COOKIE, who).body(Body::empty())?).await?;
    let cookie = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let mut req = Request::post(CONFIRM)
        .header(header::COOKIE, format!("{cookie}; {who}"))
        .header("HX-CSRF", after.split('"').next().ok_or("jeton mal formé")?)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json");
    if token {
        req = req.header("X-Waqf-Reauth", BASE64URL_NOPAD.encode(&TOKEN));
    }
    Ok(app.clone().oneshot(req.body(Body::from(body))?).await?.status())
}

async fn stored(pool: &PgPool) -> R<(i64, bool, i32, i32)> {
    let sql = "SELECT ai_version, ai_on, ai_calls_a_day, ai_fresh_days FROM service_settings";
    Ok(sqlx::query_as(sql).fetch_one(pool).await?)
}

/// D17 et D20 : un agent ne voit rien ; un administrateur lit ; un propriétaire change. Dans les trois langues.
#[tokio::test]
async fn ac_p6_t5_settings_read_by_admins_changed_by_owners() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true, false)?;
    for (seed, role) in [(1, "viewer"), (2, "agent")] {
        let who = account(&pool, role, seed).await?;
        key(&pool).await?;
        for path in [PAGE, ON] {
            assert_eq!(get(&app, path, &who).await?.0, StatusCode::NOT_FOUND, "{role} {path}");
        }
        assert_eq!(save(&app, &who, [0, 1, 40, 0], true).await?, StatusCode::NOT_FOUND, "{role}");
    }
    let admin = account(&pool, "admin", 3).await?;
    let (status, html) = get(&app, PAGE, &admin).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Seul un propriétaire") && html.contains(r#"value="100""#), "{html}");
    assert_eq!((html.matches(" disabled").count(), html.contains("Voir l&#39;effet")), (8, false), "{html}");
    assert!(get(&app, "/admin", &admin).await?.1.contains(r#"href="/admin/ai""#));
    key(&pool).await?;
    assert_eq!(get(&app, ON, &admin).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(save(&app, &admin, [0, 1, 40, 0], true).await?, StatusCode::NOT_FOUND);
    let owner = account(&pool, "owner", 4).await?;
    for (lang, title) in
        [("fr", "Intelligence artificielle (IA)"), ("en", "Artificial intelligence (AI)"), ("ar", "الذكاء الاصطناعي")]
    {
        for path in [PAGE, ON] {
            let (_, html) = get(&app, path, &format!("{owner}; __Host-waqf-lang={lang}")).await?;
            assert!(!html.contains(">ai-") && !html.contains("setting-ai"), "clé non traduite, {lang} : {html}");
            assert!(path == ON || html.contains(&format!("<h1>{title}</h1>")), "{lang} : {html}");
            assert_eq!(html.matches(" disabled").count(), 0, "{lang}");
        }
    }
    assert_eq!(stored(&pool).await?, (0, false, 100, 365));
    Ok(())
}

/// Allumer demande une confirmation puis la clé, une fois par geste ; une page périmée ou une valeur hors bornes est refusée.
/// L'accueil des réglages montre l'état, et éteindre reprend le même chemin.
#[tokio::test]
async fn ac_p6_t5_settings_turned_on_with_the_key() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true, false)?;
    let owner = account(&pool, "owner", 1).await?;
    let (status, html) = get(&app, ON, &owner).await?;
    assert_eq!(status, StatusCode::OK);
    for said in [
        "<td>Éteint</td><td>Allumé</td>",
        "<td>100</td><td>40</td>",
        "<td>365 jours</td><td>jamais</td>",
        "L’IA lira un message",
        r#"data-purpose="sensitive_settings""#,
        r#"name="ai_on" value="1""#,
        r#"name="ai_fresh_days" value="0""#,
    ] {
        assert!(html.contains(said), "{said} : {html}");
    }
    assert_eq!(stored(&pool).await?.0, 0, "rien n'est enregistré avant la confirmation");
    assert_eq!(save(&app, &owner, [0, 1, 40, 0], false).await?, StatusCode::UNAUTHORIZED);
    key(&pool).await?;
    assert_eq!(save(&app, &owner, [0, 1, 1, 0], true).await?, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(save(&app, &owner, [0, 2, 40, 0], true).await?, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(save(&app, &owner, [5, 1, 40, 0], true).await?, StatusCode::CONFLICT);
    assert_eq!(save(&app, &owner, [0, 1, 40, 0], true).await?, StatusCode::NO_CONTENT);
    assert_eq!(save(&app, &owner, [1, 0, 40, 0], true).await?, StatusCode::UNAUTHORIZED, "usage unique");
    assert_eq!(stored(&pool).await?, (1, true, 40, 0));
    let (_, html) = get(&app, "/admin/ai?saved=1", &owner).await?;
    assert!(
        html.contains(r#"<p role="status" class="fait">Réglages enregistrés."#)
            && html.contains(r#"value="1" checked"#),
        "{html}"
    );
    let state = async || Ok::<_, Box<dyn Error>>(get(&app, "/admin?q=intelligence+IA", &owner).await?.1);
    assert!(state().await?.contains("Allumé"));
    assert!(get(&app, ON, &owner).await?.1.contains("Aucun changement"));

    let (status, html) = get(&app, "/admin/ai/confirm?ai_on=1&ai_calls_a_day=1&ai_fresh_days=30", &owner).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        html.contains("Valeur hors des limites : Appels au modèle") && html.contains(r#"value="1" min="2""#),
        "{html}"
    );
    assert_eq!(html.matches(r#"aria-invalid="true""#).count(), 1, "le champ à corriger");

    // Une réponse demande quatre appels : en dessous, il n'y en aurait jamais. Éteinte, l'IA garde n'importe quelle limite.
    let few = "/admin/ai/confirm?ai_on=1&ai_calls_a_day=3&ai_fresh_days=";
    let (status, html) = get(&app, few, &owner).await?;
    assert!(status == StatusCode::UNPROCESSABLE_ENTITY && html.contains("au moins 4 appels par jour"), "{html}");
    assert_eq!(get(&app, &few.replace("day=3", "day=4"), &owner).await?.0, StatusCode::OK);
    assert_eq!(get(&app, &few.replace("ai_on=1&", ""), &owner).await?.0, StatusCode::OK);
    key(&pool).await?;
    assert_eq!(save(&app, &owner, [1, 1, 3, 0], true).await?, StatusCode::UNPROCESSABLE_ENTITY);

    // Une limite changée seule n'annonce rien de plus ; éteindre, si.
    let (_, html) = get(&app, "/admin/ai/confirm?ai_on=1&ai_calls_a_day=50&ai_fresh_days=", &owner).await?;
    assert!(html.contains("<td>40</td><td>50</td>") && !html.contains("L’IA lira"), "{html}");
    assert_eq!(html.matches(r#"<th scope="row">"#).count(), 1, "seul ce qui change est listé : {html}");
    let (_, html) = get(&app, "/admin/ai/confirm?ai_calls_a_day=40&ai_fresh_days=", &owner).await?;
    assert!(html.contains("abandonné en quelques secondes") && html.contains(r#"name="ai_on" value="0""#), "{html}");
    key(&pool).await?;
    assert_eq!(save(&app, &owner, [1, 0, 40, 0], true).await?, StatusCode::NO_CONTENT);
    assert_eq!(stored(&pool).await?, (2, false, 40, 0));
    assert!(!state().await?.contains("Allumé"));
    // Le journal nomme chaque réglage changé en mots.
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    let reports = web::router_with_reports(settings()?, pool.clone(), clock, pool.clone())?;
    let (_, html) = get(&reports, "/admin/audit", &owner).await?;
    for said in ["brouillons de l&#39;IA", "appels au modèle d&#39;IA par jour", "âge maximal des fiches de l&#39;IA"]
    {
        assert!(html.contains(said), "{said} : {html}");
    }
    Ok(())
}

/// Sans modèle configuré, rien ne s'allume et la page dit pourquoi ; une IA restée allumée s'éteint quand même.
#[tokio::test]
async fn ac_p6_t5_settings_need_a_model() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, false, false)?;
    let owner = account(&pool, "owner", 1).await?;
    let (_, html) = get(&app, PAGE, &owner).await?;
    assert!(html.contains("Aucun modèle d’IA") && html.contains(r#"name="ai_on" value="1" disabled"#), "{html}");
    assert!(!html.contains(r#"id="fiches""#), "{html}");
    let (status, html) = get(&app, ON, &owner).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains(r#"role="alert""#) && html.contains(r#"value="40""#), "saisie gardée : {html}");
    key(&pool).await?;
    assert_eq!(save(&app, &owner, [0, 1, 40, 0], true).await?, StatusCode::UNPROCESSABLE_ENTITY);
    sqlx::query("UPDATE service_settings SET ai_on = true").execute(&pool).await?;
    let (_, html) = get(&app, PAGE, &owner).await?;
    assert!(html.contains(r#"name="ai_on" value="1" checked aria"#), "{html}");
    assert!(get(&app, "/admin?q=intelligence+IA", &owner).await?.1.contains("Allumé, mais sans modèle"));
    assert_eq!(save(&app, &owner, [0, 0, 40, 0], true).await?, StatusCode::NO_CONTENT);
    assert_eq!(stored(&pool).await?, (1, false, 40, 0));
    Ok(())
}

/// Allumer change la politique : la page le dit pour celle que l'outil publie, et demande de corriger celle publiée ailleurs.
#[tokio::test]
async fn ac_p6_t5_settings_name_the_policy_to_update() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (ours, elsewhere) = (app(&pool, true, false)?, app(&pool, true, true)?);
    let owner = account(&pool, "owner", 1).await?;
    let (own, other, updated) = ("cet outil publie", "ajoutez-y l’IA avant de confirmer", "pensez à la mettre à jour");
    let none = "Aucune politique de confidentialité n’est publiée";
    let said = async |app: &Router, path: &str| -> R<[bool; 4]> {
        let html = get(app, path, &owner).await?.1;
        Ok([own, other, updated, none].map(|text| html.contains(text)))
    };
    let off = "/admin/ai/confirm?ai_calls_a_day=100&ai_fresh_days=365";
    assert_eq!(said(&elsewhere, ON).await?, [false, true, false, false]);
    assert_eq!(said(&ours, ON).await?, [false, false, false, true]);
    let set = async |on: bool| sqlx::query("UPDATE service_settings SET ai_on = $1").bind(on).execute(&pool).await;
    set(true).await?;
    assert_eq!(said(&ours, off).await?, [false; 4], "éteindre ne demande aucune politique");
    set(false).await?;
    sqlx::query(
        "UPDATE service_settings SET org_name = 'A', org_address = 'B', org_contact = 'contact@example.org', org_host = 'C',
           org_mail_host = 'D', org_backup_days = 35, org_outside_eu = false, privacy_updated_at = now()",
    )
    .execute(&pool)
    .await?;
    assert_eq!(said(&ours, ON).await?, [true, false, false, false]);
    assert_eq!(said(&elsewhere, ON).await?, [true, true, false, false]);
    set(true).await?;
    assert_eq!(said(&elsewhere, off).await?, [true, false, true, false]);
    // P6-T4a : lire chaque demande dès son arrivée change aussi la politique, l'IA déjà allumée.
    let arrivals = "/admin/ai/confirm?ai_on=1&ai_calls_a_day=100&ai_fresh_days=365&ai_use_tags=";
    assert_eq!(said(&elsewhere, &format!("{arrivals}1")).await?, [true, true, false, false]);
    assert!(!get(&ours, &format!("{arrivals}1"), &owner).await?.1.contains("quand un agent demandera"), "déjà dit");
    sqlx::query("UPDATE service_settings SET ai_uses = '{tags:server}'").execute(&pool).await?;
    assert_eq!(said(&elsewhere, &format!("{arrivals}0")).await?, [true, false, true, false], "une phrase à retirer");
    assert_eq!(said(&elsewhere, &format!("{arrivals}1&ai_use_orders=0")).await?, [false; 4]);
    Ok(())
}

/// Ce que l'IA connaît, et ce qu'elle ne connaît pas : trop vieux, trop long, sans place.
#[tokio::test]
async fn ac_p6_t5_settings_say_what_the_ai_does_not_know() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true, false)?;
    let owner = account(&pool, "owner", 1).await?;
    let (_, html) = get(&app, PAGE, &owner).await?;
    assert!(html.contains("rien proposer. Écrivez des réponses") && !html.contains("ne connaît pas :"), "{html}");
    sqlx::query(
        "WITH r AS (INSERT INTO responses (title, scope, owner_id, created_at, verified_at)
                    SELECT 'Fiche ' || chr(96 + n), 'public', a.id, now(), to_timestamp($1 / 1000000) - CASE WHEN n > 3 THEN 366 ELSE 1 END * interval '1 day'
                    FROM generate_series(1, 5) AS n, agents a RETURNING id, owner_id)
         INSERT INTO response_revisions (response_id, lang, revision, body, author_id, created_at)
         SELECT id, 'fr', 1, 'Débranchez l''écran, puis rebranchez-le.', owner_id, now() FROM r",
    )
    .bind(NOW)
    .execute(&pool)
    .await?;
    let (_, html) = get(&app, PAGE, &owner).await?;
    for said in ["<p>2 fiches", "ne connaît pas :", "<li>2 réponses types ou articles", "<li>1 fiche de trop"] {
        assert!(html.contains(said), "{said} : {html}");
    }
    assert!(!html.contains("article ou passage") && !html.contains("Écrivez"), "rien à en dire : {html}");

    // Un article trop long d'un bloc, et toutes les fiches dépassées : rien de lu, mais ce n'est pas d'en écrire d'autres.
    sqlx::query("UPDATE responses SET verified_at = '2025-01-01'").execute(&pool).await?;
    sqlx::query(
        "WITH k AS (INSERT INTO kb_collections (slug, titles) VALUES ('ecran', '{\"fr\":\"Écran\"}') RETURNING id),
           n AS (SELECT gen_random_uuid() AS id),
           a AS (INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, author_id, updated_at)
                 SELECT n.id, k.id, n.id, 'fr', 'long', 'Long', 'x', agents.id, now() FROM n, k, agents RETURNING id, author_id)
         INSERT INTO article_versions (article_id, number, title, body_md, author_id, created_at)
         SELECT id, 1, 'Long', repeat('b', $1), author_id, now() FROM a",
    )
    .bind(i32::try_from(limits::AI_SECTION_MAX_CHARS + 1)?)
    .execute(&pool)
    .await?;
    sqlx::query("UPDATE articles SET status = 'published', live_version = 1").execute(&pool).await?;
    let (_, html) = get(&app, PAGE, &owner).await?;
    for said in ["Aucune fiche", "<li>1 article ou passage trop long", "<li>5 réponses types ou articles"] {
        assert!(html.contains(said), "{said} : {html}");
    }
    assert!(!html.contains("Écrivez"), "les relire suffit : {html}");

    // Au-delà de ce que l'IA lit, ce qui n'est pas lu s'ajoute à ce qui n'a pas de place.
    sqlx::query("UPDATE responses SET verified_at = to_timestamp($1 / 1000000)").bind(NOW).execute(&pool).await?;
    sqlx::query(
        "WITH r AS (INSERT INTO responses (title, scope, owner_id, created_at, verified_at)
                    SELECT 'Suite ' || n, 'public', a.id, now(), '2026-11-01' FROM generate_series(1, $1) AS n, agents a
                    RETURNING id, owner_id)
         INSERT INTO response_revisions (response_id, lang, revision, body, author_id, created_at)
         SELECT id, 'fr', 1, 'Débranchez l''écran.', owner_id, now() FROM r",
    )
    .bind(i32::try_from(limits::AI_SOURCES_SCANNED_MAX)?)
    .execute(&pool)
    .await?;
    let (_, html) = get(&app, PAGE, &owner).await?;
    assert!(html.contains("<li>7 fiches de trop"), "{html}");
    Ok(())
}

/// P6-T11d : la politique et les pages de l'IA disent où tourne le modèle. Un service extérieur est nommé, avec ce qu'il reçoit ;
/// chez nous, rien ne parle d'un service extérieur.
#[tokio::test]
async fn ac_p6_t11_privacy_page_names_where_the_ai_runs() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let owner = account(&pool, "owner", 1).await?;
    let ours = app_at(&pool, Some(AiPlace::Ours), false, true)?;
    let place = Some(AiPlace::Outside("Service <Essai> (UE)\u{202e}".to_owned()));
    let outside = app_at(&pool, place.clone(), false, true)?;
    let named = "\u{2068}Service &#60;Essai&#62; (UE)\u{2069}";
    // La confirmation, tant que l'IA est éteinte : elle dit ce qui va changer.
    let (_, html) = get(&ours, ON, &owner).await?;
    assert!(html.contains("L’IA lira un message") && !html.contains("choix fermés"), "{html}");
    let (_, html) = get(&outside, ON, &owner).await?;
    assert!(html.contains(&format!("{named} ne recevra de la demande qu’une fiche")), "{html}");
    let (_, html) = get(&app_at(&pool, place, true, true)?, ON, &owner).await?;
    assert!(html.contains(&format!("ajoutez-y l’IA et nommez {named}")), "{html}");
    sqlx::query(
        "UPDATE service_settings SET ai_on = true, org_name = 'A', org_address = 'B', org_contact = 'contact@example.org', org_host = 'C',
           org_mail_host = 'D', org_backup_days = 35, org_outside_eu = false, privacy_updated_at = now()",
    )
    .execute(&pool)
    .await?;
    for (lang, policy, seen, intro, row, service) in [
        (
            "fr",
            "@, reçoit seulement une courte fiche à choix fermés",
            "pour la courte fiche seulement",
            "@ reçoit une fiche à choix fermés et vos réponses",
            "@ : une fiche à choix fermés sort",
            "@ sert aux réponses proposées",
        ),
        (
            "en",
            "@, receives only a short multiple-choice form",
            "for the short form only",
            "@ receives a multiple-choice form and your responses",
            "@: a multiple-choice form",
            "@ is used for suggested replies",
        ),
        (
            "ar",
            "@، بطاقة قصيرة ذات خيارات محددة فقط",
            "للبطاقة القصيرة فقط",
            "@ بطاقة ذات خيارات محددة مع ردودكم",
            "@: ",
            "تُستعمل @ لاقتراح الردود",
        ),
    ] {
        let fill = |text: &str| text.replace('@', named);
        let path = format!("/privacy/{lang}");
        let (status, html) = get(&outside, &path, "").await?;
        assert_eq!(status, StatusCode::OK, "{lang}");
        assert!(html.contains(&fill(policy)) && html.contains(seen), "{lang} : {html}");
        let (_, html) = get(&ours, &path, "").await?;
        assert!(!html.contains("Essai") && !html.contains(seen) && !html.contains("-outside"), "{lang} : {html}");
        let who = format!("{owner}; __Host-waqf-lang={lang}");
        let (_, html) = get(&outside, PAGE, &who).await?;
        for said in [intro, row, service] {
            assert!(html.contains(&fill(said)), "{lang} : {} : {html}", fill(said));
        }
        assert!(!html.contains("-outside"), "{lang}");
        assert!(!get(&ours, PAGE, &who).await?.1.contains("Essai"), "{lang}");
    }
    // Traduire et résumer lisent un message : toujours chez nous, quel que soit le modèle des réponses.
    for app in [&ours, &outside] {
        let html = get(app, PAGE, &owner).await?.1;
        assert!(html.contains("qui ne sort jamais de votre serveur"), "{html}");
    }
    let html = get(&app_at(&pool, None, false, true)?, PAGE, &owner).await?.1;
    assert!(!html.contains(r#"id="usages""#), "sans modèle, rien à choisir : {html}");
    Ok(())
}

/// P6-T12a : chaque fonction a son choix, dit avant et après sur la page de confirmation, puis enregistré avec la clé. Les autres
/// ne bougent pas, et le bot du site est dit sans modèle plutôt que montré avec un choix sans effet.
#[tokio::test]
async fn ac_p6_t12_each_use_has_its_own_choice() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true, false)?;
    let owner = account(&pool, "owner", 1).await?;
    let (_, html) = get(&app, PAGE, &owner).await?;
    assert_eq!(html.matches(r#"<option value="1" selected>Le modèle de votre serveur"#).count(), 4, "{html}");
    assert!(html.contains("Bot du site : il suit les parcours"), "{html}");
    let base = "/admin/ai/confirm?ai_calls_a_day=100&ai_fresh_days=365";
    let (_, html) = get(&app, &format!("{base}&ai_use_translate=0&ai_use_drafts=1"), &owner).await?;
    let row =
        r#"<th scope="row">Traduire un message ou une réponse</th><td>Le modèle de votre serveur</td><td>Éteinte</td>"#;
    assert!(html.contains(row), "{html}");
    assert_eq!(html.matches(r#"<th scope="row">"#).count(), 1, "seul ce qui change : {html}");
    assert!(
        html.contains(r#"name="ai_use_translate" value="0""#) && html.contains(r#"name="ai_use_summary" value="1""#)
    );
    let (status, html) = get(&app, &format!("{base}&ai_use_translate=0&ai_use_summary=9"), &owner).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("Valeur hors des limites : Résumer un échange"), "{html}");

    let body = |uses: &str| format!(r#"{{"version":0,"ai_on":0,"ai_calls_a_day":100,"ai_fresh_days":365{uses}}}"#);
    key(&pool).await?;
    for bad in [
        "",
        r#","ai_use_drafts":1,"ai_use_translate":0"#,
        r#","ai_use_drafts":1,"ai_use_translate":0,"ai_use_summary":2,"ai_use_orders":1,"ai_use_voice":1,"ai_use_tags":0"#,
    ] {
        assert_eq!(send(&app, &owner, body(bad), true).await?, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    }
    let good = body(
        r#","ai_use_drafts":1,"ai_use_translate":0,"ai_use_summary":1,"ai_use_orders":1,"ai_use_voice":1,"ai_use_tags":0"#,
    );
    assert_eq!(send(&app, &owner, good, true).await?, StatusCode::NO_CONTENT);
    let kept: Vec<String> = sqlx::query_scalar("SELECT unnest(ai_uses) FROM service_settings").fetch_all(&pool).await?;
    assert_eq!(kept, ["translate:off"]);
    let (_, html) = get(&app, PAGE, &owner).await?;
    assert_eq!(
        html.matches(r#"<option value="0" selected>Éteinte"#).count(),
        2,
        "et l'étiquette proposée, éteinte au départ : {html}"
    );
    let html = get(&app, &format!("{base}&ai_use_orders=0"), &owner).await?.1;
    let row = r#"<th scope="row">Comprendre les ordres de « Demander »</th><td>Le modèle de votre serveur</td><td>Éteinte</td>"#;
    assert!(html.contains(row), "{html}");
    // Un formulaire sans les fonctions ne change pas leur choix.
    assert!(get(&app, base, &owner).await?.1.contains("Aucun changement"));
    Ok(())
}

/// P6-T4a : proposer une étiquette est éteint au départ, même l'IA allumée, et la confirmation dit qu'elle lit sans qu'on le demande.
#[tokio::test]
async fn ac_p6_t4_suggested_tag_is_turned_on_apart() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true, false)?;
    let owner = account(&pool, "owner", 1).await?;
    let (_, html) = get(&app, PAGE, &owner).await?;
    let choice = html
        .split(r#"name="ai_use_tags""#)
        .nth(1)
        .and_then(|rest| rest.split("</select>").next())
        .ok_or("pas de choix")?;
    assert!(choice.contains(r#"<option value="0" selected>Éteinte"#) && !choice.contains(r#"value="2""#), "{choice}");
    assert!(html.contains("Décrivez vos étiquettes"), "{html}");
    let note = "sera aussi lu dès son arrivée";
    let base = "/admin/ai/confirm?ai_calls_a_day=100&ai_fresh_days=365";
    for (query, told) in [("&ai_on=1", false), ("&ai_on=1&ai_use_tags=1", true), ("&ai_use_tags=1", false)] {
        let (status, html) = get(&app, &format!("{base}{query}"), &owner).await?;
        assert_eq!((status, html.contains(note)), (StatusCode::OK, told), "{query}");
    }
    sqlx::query("UPDATE service_settings SET ai_on = true").execute(&pool).await?;
    assert!(get(&app, &format!("{base}&ai_on=1&ai_use_tags=1"), &owner).await?.1.contains(note), "l'IA déjà allumée");
    sqlx::query("UPDATE service_settings SET ai_uses = '{tags:server}'").execute(&pool).await?;
    assert!(
        !get(&app, &format!("{base}&ai_on=1&ai_use_tags=1&ai_use_orders=0"), &owner).await?.1.contains(note),
        "déjà lue"
    );
    Ok(())
}

const ABROAD: &str = "hors de l’Union européenne";

/// P6-T12b, ADR 0031 §4 : le service extérieur se choisit pour les réponses proposées seulement, quand rien ne manque ; sinon la page dit
/// quoi, et le serveur refuse. Choisi, la confirmation, l'aide et la politique le nomment.
#[tokio::test]
async fn ac_p6_t12_service_chosen_once_nothing_is_missing() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let without_relay = app_at(&pool, Some(AiPlace::Ours), false, true)?;
    let options = Options {
        ai: Some(AiModel::new(AiPlace::Ours, |_| 0)),
        ai_service: Some(AiService {
            key: Arc::new(ServiceKey::derive_from_hex(&"21".repeat(32))?),
            trial: Some(Arc::new(|_| Box::pin(std::future::ready(Ok(()))))),
        }),
        ..Options::default()
    };
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    let app = web::router_with_options(settings()?, pool.clone(), clock, options)?;
    let owner = account(&pool, "owner", 1).await?;
    let html = get(&app, PAGE, &owner).await?.1;
    assert!(html.contains("enregistrez-le d’abord") && !html.contains("(service extérieur)"), "{html}");
    sqlx::query(
        "INSERT INTO ai_service (id, address, model, key_version, key_nonce, key_sealed, key_saved_at)
         VALUES (gen_random_uuid(), 'https://api.eu.mistral.ai/v1', 'modele-1', 1, decode(repeat('00', 12), 'hex'), decode(repeat('00', 40), 'hex'), now())",
    )
    .execute(&pool)
    .await?;
    let ask = "/admin/ai/confirm?ai_on=1&ai_calls_a_day=100&ai_fresh_days=365&ai_use_drafts=2";
    let body = |version: i64, drafts: u32, translate: u32| {
        format!(
            r#"{{"version":{version},"ai_on":1,"ai_calls_a_day":100,"ai_fresh_days":365,"ai_use_drafts":{drafts},"ai_use_translate":{translate},"ai_use_summary":1,"ai_use_orders":1,"ai_use_voice":1,"ai_use_tags":0}}"#
        )
    };
    let closed = r#"<option value="2" disabled>Mistral (EU) (service extérieur)"#;
    for (app, met, said) in [
        (&app, "SELECT 1", "un test réussi"),
        (&app, "UPDATE ai_service SET tested_at = now()", "le contrat du service"),
        (
            &app,
            "UPDATE ai_service SET contract_at = now(), contract_by = (SELECT id FROM agents LIMIT 1)",
            "le registre et",
        ),
        (
            &app,
            "UPDATE ai_service SET register_at = now(), register_by = (SELECT id FROM agents LIMIT 1)",
            "au moins un thème",
        ),
        (
            &app,
            "INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position, retired) VALUES
               ('product', 'tv', 'Écran', 'شاشة', 'Screen', 1, false), ('theme', 'ancien', 'Ancien', 'قديم', 'Old', 2, true),
               ('theme', 'other', 'Autre', 'آخر', 'Other', 3, false), ('theme', '4g', '4G', '4G', '4G', 4, false)",
            "au moins un thème",
        ),
        (
            &without_relay,
            "INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position) VALUES
               ('theme', 'ecran', 'Écran', 'شاشة', 'Screen', 1)",
            "le passage vers ces services, que",
        ),
    ] {
        sqlx::query(met).execute(&pool).await?;
        let html = get(app, PAGE, &owner).await?.1;
        assert!(html.contains(said) && html.contains(closed) && html.contains(r#"id="manque""#), "{said} : {html}");
        assert_eq!(html.matches("(service extérieur)").count(), 1, "les réponses proposées seulement : {html}");
        assert!(!html.contains("l’IA ne propose aucune réponse"), "pas encore choisi : {html}");
        let (status, html) = get(app, ask, &owner).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{said}");
        assert!(html.contains("Ce service ne peut pas encore écrire"), "{html}");
        key(&pool).await?;
        assert_eq!(send(app, &owner, body(0, 2, 1), true).await?, StatusCode::UNPROCESSABLE_ENTITY, "{said}");
    }
    let html = get(&app, PAGE, &owner).await?.1;
    assert!(!html.contains(r#"id="manque""#) && !html.contains(r#"value="2" disabled"#), "{html}");
    let (status, html) = get(&app, ask, &owner).await?;
    assert_eq!(status, StatusCode::OK);
    for said in ["Mistral (EU) (service extérieur)", "qu’une fiche à choix fermés, jamais le message", ABROAD] {
        assert!(html.contains(said), "{said} : {html}");
    }
    key(&pool).await?;
    assert_eq!(
        send(&app, &owner, body(0, 2, 2), true).await?,
        StatusCode::UNPROCESSABLE_ENTITY,
        "traduire : jamais dehors"
    );
    key(&pool).await?;
    assert_eq!(send(&app, &owner, body(0, 2, 1), true).await?, StatusCode::NO_CONTENT);
    let kept: Vec<String> = sqlx::query_scalar("SELECT unnest(ai_uses) FROM service_settings").fetch_all(&pool).await?;
    assert_eq!(kept, ["drafts:service"]);
    let told = "SELECT count(*) FROM outbox WHERE payload->>'template' = 'ai_service_changed'";
    assert_eq!(sqlx::query_scalar::<_, i64>(told).fetch_one(&pool).await?, 1, "les responsables sont prévenus");
    // L'avertissement sur le lieu du service se lit au moment de le choisir, pas à chaque changement.
    let html = get(&app, &ask.replace("day=100", "day=99"), &owner).await?.1;
    assert!(html.contains(r#"<th scope="row">"#) && !html.contains(ABROAD), "{html}");
    // Une réponse demande cinq appels : en dessous, il n'y en aurait jamais.
    let (status, html) = get(&app, &ask.replace("day=100", "day=4"), &owner).await?;
    assert!(status == StatusCode::UNPROCESSABLE_ENTITY && html.contains("au moins 5 appels par jour"), "{html}");
    key(&pool).await?;
    let few = body(1, 2, 1).replace(r#""ai_calls_a_day":100"#, r#""ai_calls_a_day":4"#);
    assert_eq!(send(&app, &owner, few, true).await?, StatusCode::UNPROCESSABLE_ENTITY);
    let html = get(&app, "/admin/ai/sandbox", &owner).await?.1;
    assert!(html.contains("Mistral (EU)\u{2069} recevra une fiche") && !html.contains("Rien n’est envoyé"), "{html}");
    assert!(get(&without_relay, PAGE, &owner).await?.1.contains("l’IA ne propose aucune réponse"));
    sqlx::query(
        "UPDATE service_settings SET org_name = 'A', org_address = 'B', org_contact = 'contact@example.org', org_host = 'C',
           org_mail_host = 'D', org_backup_days = 35, org_outside_eu = false",
    )
    .execute(&pool)
    .await?;
    let policy = get(&app, "/privacy/fr", "").await?.1;
    assert!(policy.contains("Mistral (EU)\u{2069}, reçoit seulement une courte fiche"), "{policy}");

    // Une condition perdue se dit, et n'empêche ni de changer le reste, ni de revenir au modèle du serveur.
    sqlx::query("UPDATE ai_service SET tested_at = NULL").execute(&pool).await?;
    let html = get(&app, PAGE, &owner).await?.1;
    assert!(html.contains("l’IA ne propose aucune réponse. Il manque"), "{html}");
    key(&pool).await?;
    assert_eq!(send(&app, &owner, body(1, 2, 0), true).await?, StatusCode::NO_CONTENT);
    let back = get(&app, &ask.replace("drafts=2", "drafts=1"), &owner).await?.1;
    assert!(back.contains("L’IA lira un message") && !back.contains("choix fermés"), "{back}");
    key(&pool).await?;
    assert_eq!(send(&app, &owner, body(2, 1, 0), true).await?, StatusCode::NO_CONTENT);
    assert!(!get(&app, "/privacy/fr", "").await?.1.contains("Mistral"));
    // L'IA déjà allumée, choisir de nouveau le service le redit.
    sqlx::query("UPDATE ai_service SET tested_at = now()").execute(&pool).await?;
    assert!(get(&app, ask, &owner).await?.1.contains(ABROAD));
    Ok(())
}

/// P1-T27d : les limites se rangent sous un repli qui dit ce qui est en place ; un refus sur l'une d'elles l'ouvre. Ce qui
/// protège (sujets réservés) ou manque (modèle absent d'une IA allumée) reste en vue, et chaque bouton dit ce qu'il montre.
#[tokio::test]
async fn ac_p1_t27_ai_limits_folded_with_their_value() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_at(&pool, Some(AiPlace::Ours), false, true)?;
    let owner = account(&pool, "owner", 1).await?;
    let fold = |html: &str| -> R<(String, String)> {
        let (before, rest) = html.split_once(r#"<details id="limites" class="plus""#).ok_or("repli absent")?;
        let inside = rest.split_once("</details>").ok_or("fin")?.0.to_owned();
        Ok((before.to_owned(), inside))
    };
    let (_, html) = get(&app, PAGE, &owner).await?;
    let (_, limits) = fold(&html)?;
    assert!(limits.starts_with('>'), "fermé au repos : {limits}");
    let (summary, fields) = limits.split_once("</summary>").ok_or("nom")?;
    assert!(summary.contains("100 appels") && summary.contains("365 jours"), "{summary}");
    assert!(fields.contains("ai_calls_a_day") && fields.contains("ai_fresh_days"), "{fields}");
    let out = html.replace(&limits, "");
    for kept in [r#"name="ai_on""#, r#"name="ai_use_drafts""#, r#"href="/admin/ai/topics""#, "Les horaires de prière"]
    {
        assert!(out.contains(kept), "{kept} : {html}");
    }
    assert!(
        html.contains("Voir l&#39;effet sur l&#39;IA") && html.contains("Voir l&#39;effet sur le service"),
        "{html}"
    );

    // Une limite refusée, ou trop basse pour une seule réponse, se corrige sans chercher où.
    for (path, open) in [
        ("?ai_on=1&ai_calls_a_day=1&ai_fresh_days=30", true),
        ("?ai_on=1&ai_calls_a_day=100&ai_fresh_days=1", true),
        ("?ai_on=1&ai_calls_a_day=3&ai_fresh_days=30", true),
        ("?ai_on=1&ai_calls_a_day=100&ai_fresh_days=30&ai_use_summary=9", false),
    ] {
        let (status, html) = get(&app, &format!("{CONFIRM}{path}"), &owner).await?;
        assert_eq!((status, fold(&html)?.1.starts_with(" open>")), (StatusCode::UNPROCESSABLE_ENTITY, open), "{path}");
    }
    sqlx::query("UPDATE service_settings SET ai_fresh_days = 0").execute(&pool).await?;
    assert!(fold(&get(&app, PAGE, &owner).await?.1)?.1.contains("sans limite d’âge"));

    // Une limite d'avant la règle des quatre appels, encore en place : aucune réponse ne serait proposée, et la page le dit.
    // Éteinte, l'IA n'en demande aucune.
    let few = r#"<p id="trop-peu" class="a-regarder">Aucune réponse n’est proposée avec la limite en place : il faut au moins 4 appels par jour."#;
    sqlx::query("UPDATE service_settings SET ai_calls_a_day = 3").execute(&pool).await?;
    assert!(!get(&app, PAGE, &owner).await?.1.contains("trop-peu"));
    for (on, calls, told) in [(true, 3, true), (true, 4, false), (false, 3, false)] {
        sqlx::query("UPDATE service_settings SET ai_on = $1, ai_calls_a_day = $2")
            .bind(on)
            .bind(calls)
            .execute(&pool)
            .await?;
        let (before, limits) = fold(&get(&app, PAGE, &owner).await?.1)?;
        assert_eq!((before.contains(few), limits.starts_with(" open>")), (told, told), "{on} {calls} : {before}");
    }

    // Allumée sans modèle : anormal, donc en haut et marqué. Éteinte, c'est l'état de départ.
    let bare = app_at(&pool, None, false, true)?;
    let marked = r#"<div id="sans-modele" class="a-regarder">"#;
    assert!(!get(&bare, PAGE, &owner).await?.1.contains(marked));
    sqlx::query("UPDATE service_settings SET ai_on = true").execute(&pool).await?;
    let (_, html) = get(&bare, PAGE, &owner).await?;
    assert!(fold(&html)?.0.contains(marked), "{html}");
    Ok(())
}
