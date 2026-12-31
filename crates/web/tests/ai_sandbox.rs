//! P6-T7 : page `/admin/ai/sandbox`, essayer l'IA sur une question inventée. Aucun modèle n'est appelé : la tâche de fond est jouée ici.
//! Données inventées, domaines `example.*`.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use data_encoding::BASE64URL_NOPAD;
use domain::ai_run::{Proposal, Reason, Usage};
use domain::source::SourceId;
use domain::{BulletinId, ResponseId, Timestamp, limits};
use sqlx::PgPool;
use store::ai_runs::{Cited, Plan};
use store::ai_sandbox::{Card, Tried, claim, finish};
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{CsrfKey, IpHashKey, Options, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
/// 30 novembre 2026.
const NOW: i64 = 1_796_000_000_000_000;
const PAGE: &str = "/admin/ai/sandbox";
const ID: &str = "0190a8f0-0000-7000-8000-000000000001";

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

fn app(pool: &PgPool, model: bool) -> R<Router> {
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    let options = Options { ai: model.then(|| web::AiModel::new(web::AiPlace::Ours, |_| 0)), ..Options::default() };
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

async fn get(app: &Router, path: &str, who: &str) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(Request::get(path).header(header::COOKIE, who).body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

async fn ask(app: &Router, who: &str, question: &str, lang: &str) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(Request::get("/login").header(header::COOKIE, who).body(Body::empty())?).await?;
    let cookie = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("question", question)
        .append_pair("lang", lang)
        .finish();
    let req = Request::post(PAGE)
        .header(header::COOKIE, format!("{cookie}; {who}"))
        .header("HX-CSRF", after.split('"').next().ok_or("jeton mal formé")?)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    let res = app.clone().oneshot(req.body(Body::from(form))?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// La tâche de fond prend l'essai et le finit ainsi.
async fn finished(pool: &PgPool, tried: &Tried, calls: u32) -> R {
    let mut conn = pool.acquire().await?;
    let plan = Plan { model: "modele-essai", rules_version: 2, worst: Usage::default() };
    let now = Timestamp::from_unix_micros(NOW)?;
    let job = claim(&mut conn, plan, now).await?.ok_or("aucun essai")?;
    let used = Usage { calls, input_tokens: 900, output_tokens: 80 };
    assert!(finish(&mut conn, job.id, tried, used, now).await?);
    Ok(())
}

const FOCUS: &str = r#"id="essai-etat" role="status" tabindex="-1" autofocus>"#;

fn refused(reason: Reason) -> Tried {
    Tried::without(reason)
}

/// Un administrateur l'ouvre depuis la page de l'IA ; un agent ne la voit pas. Sans modèle, rien à essayer.
#[tokio::test]
async fn ac_p6_t7_page_for_administrators_with_a_model() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (with, without) = (app(&pool, true)?, app(&pool, false)?);
    for (seed, role) in [(1, "viewer"), (2, "agent")] {
        let who = account(&pool, role, seed).await?;
        assert_eq!(get(&with, PAGE, &who).await?.0, StatusCode::NOT_FOUND, "{role}");
        assert_eq!(ask(&with, &who, "Salam", "fr").await?.0, StatusCode::NOT_FOUND, "{role}");
    }
    let admin = account(&pool, "admin", 3).await?;
    let link = format!(r#"href="{PAGE}""#);
    assert!(get(&with, "/admin/ai", &admin).await?.1.contains(&link));
    assert!(!get(&without, "/admin/ai", &admin).await?.1.contains(&link));
    let (status, html) = get(&with, PAGE, &admin).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"value="fr" lang="fr" dir="ltr" selected"#) && !html.contains("id=\"essai\""), "{html}");
    let (_, html) = get(&without, PAGE, &admin).await?;
    assert!(html.contains("Aucun modèle") && !html.contains("<textarea"), "{html}");
    assert_eq!(ask(&without, &admin, "Salam", "fr").await?.0, StatusCode::CONFLICT);
    let asked: i64 = sqlx::query_scalar("SELECT count(*) FROM ai_sandbox").fetch_one(&pool).await?;
    assert_eq!(asked, 0);
    Ok(())
}

/// La question part, la page attend seule sans prolonger la session, puis montre la réponse, ses fiches et ce que l'IA a lu.
#[tokio::test]
async fn ac_p6_t7_page_shows_the_answer_and_its_way() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true)?;
    let admin = account(&pool, "admin", 1).await?;
    let (status, html) = ask(&app, &admin, "Je suis <b>Yacine</b>", "ar").await?;
    assert_eq!(status, StatusCode::OK);
    for said in ["Essai noté", "every 5s", "Je suis &#60;b&#62;Yacine", "X-Waqf-Background", FOCUS] {
        assert!(html.contains(said), "{said} : {html}");
    }
    assert!(!html.contains("<textarea"), "un essai à la fois : {html}");
    let (_, html) = get(&app, PAGE, &admin).await?;
    assert!(html.contains("every 5s") && !html.contains(FOCUS), "une relecture ne déplace pas le clavier : {html}");
    let (status, html) = ask(&app, &admin, "Une autre", "fr").await?;
    assert!(status == StatusCode::CONFLICT && html.contains("n’est pas fini"), "{status} {html}");
    assert!(html.contains(">Une autre</textarea>") && !html.contains("every 5s"), "la saisie reste : {html}");
    let (_, html) = get(&self::app(&pool, false)?, PAGE, &admin).await?;
    assert!(!html.contains("every 5s"), "sans modèle, rien à attendre : {html}");

    let one = |source, title: &str, cited| Card { card: Cited { source, title: title.to_owned() }, cited };
    let tried = Tried {
        outcome: Ok((Proposal::Answer, "Bonjour **Yacine** <i>".to_owned())),
        failed_check: None,
        masked: Some("Je suis [PERSONNE_1]".to_owned()),
        question_cut: true,
        sent: Some("Consignes <b>\n\nsujet: ecran-noir".to_owned()),
        raw: None,
        cards: vec![
            one(SourceId::Response(ResponseId::parse(ID)?), "Écran \u{202e}noir", true),
            one(SourceId::Bulletin(BulletinId::parse(ID)?), "Panne", false),
        ],
    };
    finished(&pool, &tried, 2).await?;
    let (_, html) = get(&app, PAGE, &admin).await?;
    for said in [
        "Réponse proposée par l’IA",
        "<strong>Yacine</strong> &#60;i&#62;",
        "a passé toutes les vérifications",
        &format!(r#"<a href="/responses/{ID}"><bdi>Écran noir</bdi></a> · citée"#),
        "<bdi>Panne</bdi></a></li>",
        "Je suis [PERSONNE_1]",
        "n’en a pas lu la fin",
        "Ce qui est parti vers le service extérieur",
        "Consignes &#60;b&#62;\n\nsujet: ecran-noir",
        "Appels au modèle : 2 · jetons lus : 900 · jetons écrits : 80",
        "<textarea",
        r#"value="ar" lang="ar" dir="rtl" selected"#,
    ] {
        assert!(html.contains(said), "{said} : {html}");
    }
    assert!(!html.contains("every 5s") && !html.contains("Voir le texte refusé"), "{html}");

    // Un service est choisi, et rien n'est parti : la page dit que le modèle du serveur a écrit.
    let stayed = "Rien n’est parti vers un service extérieur";
    sqlx::query("UPDATE ai_sandbox SET sent = NULL").execute(&pool).await?;
    assert!(!get(&app, PAGE, &admin).await?.1.contains(stayed), "sans service, rien à en dire");
    sqlx::query(
        "INSERT INTO ai_service (id, address, model, key_version, key_nonce, key_sealed, key_saved_at)
         VALUES (gen_random_uuid(), 'https://api.eu.mistral.ai/v1', 'modele-1', 1, decode(repeat('00', 12), 'hex'), decode(repeat('00', 40), 'hex'), now())",
    )
    .execute(&pool)
    .await?;
    sqlx::query("UPDATE service_settings SET ai_uses = '{drafts:service}'").execute(&pool).await?;
    let (_, html) = get(&app, PAGE, &admin).await?;
    assert!(html.contains(stayed) && !html.contains("Ce qui est parti"), "{html}");
    Ok(())
}

/// Chaque vérification et chaque raison a sa phrase dans les trois langues ; sans appel, la page le dit.
#[tokio::test]
async fn ac_p6_t7_page_explains_every_refusal() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true)?;
    let admin = account(&pool, "admin", 1).await?;
    ask(&app, &admin, "Salam", "fr").await?;
    let first =
        Tried { failed_check: Some(1), raw: Some("Nous avons\n<b>réparé".to_owned()), ..refused(Reason::Refused) };
    finished(&pool, &first, 3).await?;
    let (_, html) = get(&app, PAGE, &admin).await?;
    assert!(html.contains("Voir le texte refusé") && html.contains("Nous avons\n&#60;b&#62;réparé"), "{html}");
    assert!(!html.contains("Ce qui est parti"), "{html}");
    for lang in ["fr", "en", "ar"] {
        let who = format!("{admin}; __Host-waqf-lang={lang}");
        for check in 1_i16..=14 {
            sqlx::query("UPDATE ai_sandbox SET failed_check = $1").bind(check).execute(&pool).await?;
            let (_, html) = get(&app, PAGE, &who).await?;
            assert!(!html.contains(">ai-") && !html.contains("ai-check-"), "{lang} {check} : {html}");
        }
    }
    sqlx::query("DELETE FROM ai_sandbox").execute(&pool).await?;
    ask(&app, &admin, "Salam", "fr").await?;
    let masked = Some("lu par personne".to_owned());
    finished(&pool, &Tried { masked, ..refused(Reason::Religious) }, 0).await?;
    let (_, html) = get(&app, PAGE, &admin).await?;
    assert!(html.contains("avis religieux") && html.contains("n’a pas été appelé"), "{html}");
    assert!(!html.contains("lu par personne") && !html.contains("Vérifications"), "{html}");
    Ok(())
}

/// Vide, trop longue ou langue inconnue : refusée avec sa phrase, la saisie gardée.
#[tokio::test]
async fn ac_p6_t7_page_refuses_a_bad_question() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true)?;
    let admin = account(&pool, "admin", 1).await?;
    let long = "ش".repeat(limits::AI_SANDBOX_QUESTION_MAX_CHARS + 1);
    for (question, lang, said) in [
        (" ", "fr", "Écrivez une question"),
        (&long, "fr", "trop longue"),
        ("Mon écran", "xx", "Choisissez une langue"),
    ] {
        let (status, html) = ask(&app, &admin, question, lang).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{said}");
        assert!(html.contains(said) && html.contains(&format!("{question}</textarea>")), "{said}");
    }
    assert_eq!(ask(&app, &admin, &long[2..], "fr").await?.0, StatusCode::OK, "la taille exacte passe");
    Ok(())
}
