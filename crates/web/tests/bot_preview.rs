//! P5-T5b : aperçu du bot (`/bot/preview`, BOT §9 et §17, AC-BOT-15, AC-BOT-22) : mêmes écrans que la page publique, dans un cadre
//! isolé, pour qui suit le bot. Les gestes et la CSP sont essayés dans un navigateur (`e2e/tests/apercu.spec.ts`).

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use domain::contact_form::DisposableDomains;
use domain::proof_of_work::Difficulty;
use domain::{AgentId, EmailAddress, Timestamp};
use sqlx::PgPool;
use store::sessions;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{BotSource, ContactForm, CsrfKey, IpHashKey, PrivacyUrls, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const NOW: i64 = 1_796_000_000_000_000;

fn app(pool: &PgPool) -> R<Router> {
    let origin = PublicOrigin::parse("https://support.example.org")?;
    let settings = Settings {
        client_ip: ClientIpSource::parse("proxy", &origin)?,
        public_origin: origin,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: domain::response::AllowedLinks::default(),
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    };
    let desk = ContactForm::new(
        ContactForm::origins(&["https://www.example.org".to_owned()])?,
        DisposableDomains::default(),
        Difficulty::default(),
        EmailAddress::parse("aide@example.org")?,
        Some(PrivacyUrls::parse("https://www.example.org/vie-privee", None, None)?),
    );
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router_with_bot(settings, pool.clone(), clock, Some(desk), (BotSource::Example, None))?)
}

async fn signed_in(pool: &PgPool, role: &str) -> R<(AgentId, String)> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1 || '@example.org', 'Aïcha', $1::agent_role) RETURNING id::text",
    )
    .bind(role)
    .fetch_one(pool)
    .await?;
    let agent = AgentId::parse(&id)?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, agent, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok((agent, format!("__Host-sid={}", token.as_str())))
}

async fn get(app: &Router, uri: &str, cookie: &str, lang: &str) -> R<(StatusCode, HeaderMap, String)> {
    let req = Request::get(uri)
        .header(header::COOKIE, cookie)
        .header(header::ACCEPT_LANGUAGE, lang)
        .header("x-waqf-client-ip", "192.0.2.7");
    let (parts, body) = app.clone().oneshot(req.body(Body::empty())?).await?.into_parts();
    Ok((parts.status, parts.headers, String::from_utf8(to_bytes(body, 1 << 25).await?.to_vec())?))
}

const ANSWER: &str = "0190a8f0-0000-7000-8000-00000000000a";
const IMAGE: &str = "0190a8f0-0000-7000-8000-0000000000d1";
const HEAVY: &str = "0190a8f0-0000-7000-8000-0000000000d2";

/// Un parcours en français seulement, un autre sans texte, un sous-parcours. Textes inventés.
const PLAN: &str = r#"{"format":3,"flows":[
  {"id":3,"name":"Vide","kind":"main","trigger":{"channels":[],"paths":["/vide"],"locales":[]},"blocks":[
    {"id":21,"type":"start","next":22},{"id":22,"type":"message","text":{},"next":23},{"id":23,"type":"team"}]},
  {"id":1,"name":"Accueil","kind":"default","blocks":[
    {"id":1,"type":"start","next":2},
    {"id":2,"type":"buttons","text":{"fr":"Quel <i>souci</i> ?"},"buttons":[{"label":{"fr":"Compte"},"next":3},{"label":{"fr":"Autre"},"next":4},{"label":{"fr":"Encore"},"next":7}]},
    {"id":3,"type":"answer","response":"0190a8f0-0000-7000-8000-00000000000a"},
    {"id":4,"type":"image","text":{"fr":"Écran noir"},"image":"0190a8f0-0000-7000-8000-0000000000d1","next":5},
    {"id":5,"type":"image","text":{"fr":"Écran lourd"},"image":"0190a8f0-0000-7000-8000-0000000000d2","next":6},
    {"id":6,"type":"team"},
    {"id":7,"type":"image","text":{"fr":"Encore lourd"},"image":"0190a8f0-0000-7000-8000-0000000000d2","next":8},
    {"id":8,"type":"team"}]},
  {"id":2,"name":"Vérifier","kind":"sub","exits":["Fin"],"blocks":[
    {"id":11,"type":"start","next":12},{"id":12,"type":"sub_end","exit":0}]}],"responses":[]}"#;

async fn seed(pool: &PgPool, author: AgentId, heavy: i32) -> R {
    let author = author.to_string();
    for (id, bytes) in [(IMAGE, 1), (HEAVY, heavy)] {
        sqlx::query(
            "INSERT INTO article_images (id, state, png, width, height, author_id, created_at, settled_at)
             VALUES ($1::uuid, 'ready', convert_to(repeat('x', $2), 'UTF8'), 40, 30, $3::uuid, now(), now())",
        )
        .bind(id)
        .bind(bytes)
        .bind(&author)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        "INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at)
         VALUES ($1::uuid, 'Accès', 'public', $2::uuid, now(), now())",
    )
    .bind(ANSWER)
    .bind(&author)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, author_id, created_at)
         VALUES ($1::uuid, 'fr', 1, 'Réponse du jour.', '[]', $2::uuid, now())",
    )
    .bind(ANSWER)
    .bind(&author)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at)
         VALUES (1, 3, 0, 24, 4, $1, $2::uuid, now())",
    )
    .bind(PLAN)
    .bind(&author)
    .execute(pool)
    .await?;
    Ok(())
}

async fn count(pool: &PgPool, table: &str) -> R<i64> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}"))).fetch_one(pool).await?)
}

/// La page et la route portent le même isolement : ouverte hors du cadre, l'adresse reste une origine à part.
#[tokio::test]
async fn ac_p5_t5_preview_frame_isolated() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    seed(&pool, agent, 1).await?;
    let sandbox = "allow-scripts allow-popups allow-popups-to-escape-sandbox";
    let (_, headers, editor) = get(&app, "/bot?flow=1", &cookie, "fr").await?;
    assert!(headers[header::CONTENT_SECURITY_POLICY].to_str()?.contains("frame-src 'self'"), "{headers:?}");
    assert!(
        editor.contains(&format!(
            r#"<iframe name="apercu" src="/bot/preview?flow=1&amp;lang=fr&amp;ask=1" sandbox="{sandbox}""#
        )),
        "{editor}"
    );
    assert!(
        editor.contains(r#"<a href="/bot/preview?flow=1&amp;lang=ar" target="apercu" lang="ar" dir="rtl">"#),
        "{editor}"
    );
    for uri in ["/bot/preview?flow=1&lang=fr", "/bot/preview?flow=2&lang=fr"] {
        let (status, headers, html) = get(&app, uri, &cookie, "fr").await?;
        assert_eq!(status, StatusCode::OK, "{uri}");
        let policy = headers[header::CONTENT_SECURITY_POLICY].to_str()?;
        assert!(policy.ends_with(&format!("sandbox {sandbox}")), "{policy}");
        for rule in ["default-src 'none'", "form-action 'none'", "frame-ancestors 'self'", "img-src data:;"] {
            assert!(policy.contains(rule), "{rule} : {policy}");
        }
        assert!(!policy.contains("connect-src") && !policy.contains("allow-same-origin"), "{policy}");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(headers[header::REFERRER_POLICY], "no-referrer");
        assert!(
            headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none(),
            "seuls les fichiers publics se lisent d'ailleurs"
        );
        assert!(headers.get(header::SET_COOKIE).is_none());
        for absent in ["<form", "csrf", "waqf-accueil.js", "waqf-formulaire.js", "/w/v1/"] {
            assert!(!html.contains(absent), "{uri}, {absent} : {html}");
        }
        // Origine isolée : une empreinte n'est vérifiée que sur un fichier demandé avec CORS.
        assert_eq!(html.matches(" integrity=").count(), html.matches(r#" crossorigin="anonymous""#).count(), "{html}");
    }
    // L'aperçu lit les changements en attente : jamais à côté de la version en ligne.
    let (_, _, live) = get(&app, "/bot?version=live", &cookie, "fr").await?;
    assert!(!live.contains("<iframe") && !live.contains(r#"data-vue="visiteur""#), "{live}");
    let (_, headers, _) = get(&app, "/static/waqf-parcours.js", "", "fr").await?;
    assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
    Ok(())
}

/// AC-BOT-22 : le même bot donne les mêmes écrans aux visiteurs et à l'équipe, dans chaque langue.
#[tokio::test]
async fn ac_p5_t5_preview_same_screens_as_public() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "agent").await?;
    let screens = |html: &str| -> Vec<String> {
        html.split(r#"<section class="ecran" id="e"#)
            .skip(1)
            .filter(|screen| !screen.starts_with("crire"))
            .map(|screen| screen.split("</section>").next().unwrap_or_default())
            .map(|screen| match screen.split_once(r#" data-blocs=""#) {
                Some((before, rest)) => before.to_owned() + rest.split_once('"').map_or("", |(_, after)| after),
                None => screen.to_owned(),
            })
            .collect()
    };
    for lang in ["fr", "ar", "en"] {
        let (status, _, public) = get(&app, &format!("/w/v1/bot?lang={lang}"), "", "fr").await?;
        assert_eq!(status, StatusCode::OK);
        let (_, _, preview) =
            get(&app, &format!("/bot/preview?flow=1&lang={lang}&version=example"), &cookie, "fr").await?;
        assert!(screens(&public).len() > 3, "{public}");
        assert_eq!(screens(&public), screens(&preview), "{lang}");
    }
    Ok(())
}

/// P5-T9 : l'équipe voit le même choix de langue que le visiteur ; rien à choisir quand le parcours n'est prêt que dans une langue.
#[tokio::test]
async fn ac_p5_t9_preview_asks_the_language_like_the_public_page() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    let choice = |html: &str| html.split_once(r#"id="langue""#).map(|(_, after)| after.to_owned());
    for lang in ["fr", "ar", "en"] {
        let (_, _, public) = get(&app, &format!("/w/v1/bot?lang={lang}"), "", "fr").await?;
        let uri = format!("/bot/preview?flow=1&lang={lang}&version=example");
        // La langue une fois choisie, ou après un geste, le cadre ouvre le parcours.
        let (_, _, chosen) = get(&app, &uri, &cookie, "fr").await?;
        assert!(choice(&chosen).is_none() && !public.contains("waqf-apercu.js"), "{lang}");
        let (_, _, preview) = get(&app, &format!("{uri}&ask=1"), &cookie, "fr").await?;
        let shown = |html: &str| choice(html).and_then(|c| Some(c.split_once("</section>")?.0.to_owned()));
        assert!(shown(&public).is_some_and(|screen| screen.matches("<li>").count() == 3), "{public}");
        assert_eq!(shown(&public), shown(&preview), "{lang}");
        assert!(preview.contains("waqf-apercu.js"), "{lang}");
    }
    seed(&pool, agent, 1).await?;
    let (_, _, html) = get(&app, "/bot/preview?flow=1&lang=fr&ask=1", &cookie, "fr").await?;
    assert!(html.contains(r#"id="e0""#) && choice(&html).is_none() && html.contains("waqf-apercu.js"), "{html}");
    Ok(())
}

#[tokio::test]
async fn ac_p5_t5_preview_only_for_who_follows_the_bot() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    let (_, viewer) = signed_in(&pool, "viewer").await?;
    // Bot vide : rien, sauf l'exemple quand on le demande.
    assert_eq!(get(&app, "/bot/preview?flow=1", &cookie, "fr").await?.0, StatusCode::NOT_FOUND);
    assert_eq!(get(&app, "/bot/preview?flow=1&version=example", &viewer, "fr").await?.0, StatusCode::NOT_FOUND);
    let (status, _, html) = get(&app, "/bot/preview?flow=1&version=example", &cookie, "fr").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"class="ecran" id="e0""#), "{html}");
    seed(&pool, agent, 1).await?;
    assert_eq!(get(&app, "/bot/preview?flow=1", &viewer, "fr").await?.0, StatusCode::NOT_FOUND);
    for unknown in ["/bot/preview", "/bot/preview?flow=9", "/bot/preview?flow=x"] {
        assert_eq!(get(&app, unknown, &cookie, "fr").await?.0, StatusCode::NOT_FOUND, "{unknown}");
    }
    let signed_out = get(&app, "/bot/preview?flow=1", "", "fr").await?;
    assert!(signed_out.0.is_redirection() && !signed_out.2.contains("souci"), "{}", signed_out.0);
    Ok(())
}

/// Le texte du jour, le balisage inerte, les images encore privées écrites dans la page ; rien n'est créé.
#[tokio::test]
async fn ac_p5_t5_preview_shows_the_draft_and_creates_nothing() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    // Tient une fois dans la page, pas les deux fois où ce parcours la montre.
    seed(&pool, agent, 5_000_000).await?;
    let before =
        (count(&pool, "conversations").await?, count(&pool, "audit.audit_log").await?, count(&pool, "outbox").await?);
    let (_, _, html) = get(&app, "/bot/preview?flow=1&lang=fr", &cookie, "ar").await?;
    assert!(html.contains(r#"<html lang="fr""#), "la langue demandée, pas celle de l'écran");
    assert!(html.contains("Quel &#60;i&#62;souci&#60;/i&#62; ?"), "{html}");
    assert!(html.contains("Réponse du jour."), "{html}");
    assert!(html.contains("L’aperçu n’envoie rien."), "{html}");
    assert!(
        html.contains(r#"<img src="data:image/png;base64,eA==" alt="Écran noir" width="40" height="30""#),
        "{html}"
    );
    // Au-delà du poids permis, la description seule.
    assert!(
        html.contains("Écran lourd <small>(image trop lourde ou pas prête") && html.matches("<img").count() == 1,
        "{}",
        html.matches("<img").count()
    );
    let after =
        (count(&pool, "conversations").await?, count(&pool, "audit.audit_log").await?, count(&pool, "outbox").await?);
    assert_eq!(before, after);
    Ok(())
}

/// Ce qui empêche de montrer un parcours est dit dans la langue de l'équipe, avec le bloc à compléter.
#[tokio::test]
async fn ac_p5_t5_preview_says_what_is_missing() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    seed(&pool, agent, 1).await?;
    for (uri, said) in [
        ("/bot/preview?flow=1&lang=ar", "(العربية). Bloc à compléter : Boutons : Quel &#60;i&#62;souci&#60;/i&#62; ?"),
        ("/bot/preview?flow=3&lang=fr", "(Français). Bloc à compléter : Message"),
        ("/bot/preview?flow=2&lang=fr", "Un sous-parcours se voit depuis le parcours qui l’ouvre."),
    ] {
        let (status, _, html) = get(&app, uri, &cookie, "fr").await?;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(html.contains("Rien à montrer pour l’instant"), "{uri} : {html}");
        assert!(html.replace(['\u{2068}', '\u{2069}'], "").contains(said) && !html.contains("ecran"), "{uri} : {html}");
    }
    // Une réponse archivée ou gardée pour l'équipe a un texte : l'aperçu dit pourquoi le bot ne la montre pas.
    for hide in ["scope = 'agents'", "scope = 'public', archived_at = now()"] {
        sqlx::query(sqlx::AssertSqlSafe(format!("UPDATE responses SET {hide}"))).execute(&pool).await?;
        let (_, _, html) = get(&app, "/bot/preview?flow=1&lang=fr", &cookie, "fr").await?;
        assert!(html.contains("Le bot ne peut pas montrer cette réponse"), "{hide} : {html}");
        assert!(html.contains("Réponse : Accès") && !html.contains("Réponse du jour."), "{hide} : {html}");
    }
    let (status, _, html) = get(&app, "/bot/preview?flow=9&lang=fr", &cookie, "fr").await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(html.contains("Ce parcours n’existe plus."), "{html}");
    sqlx::query("ALTER TABLE bot_draft RENAME TO ailleurs").execute(&pool).await?;
    let (status, headers, html) = get(&app, "/bot/preview?flow=1&lang=fr", &cookie, "fr").await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(html.contains("L’aperçu n’a pas pu s’ouvrir."), "{html}");
    assert!(
        headers[header::CONTENT_SECURITY_POLICY].to_str()?.contains("frame-ancestors 'self'"),
        "lisible dans le cadre"
    );
    Ok(())
}

/// Une réponse montrable mais pas traduite manque d'un texte, même si une autre du même bot est archivée.
#[tokio::test]
async fn ac_p5_t5_preview_tells_untranslated_from_hidden() -> R {
    const OTHER: &str = "0190a8f0-0000-7000-8000-00000000000b";
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    seed(&pool, agent, 1).await?;
    sqlx::query(
        "INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at, archived_at)
         VALUES ($1::uuid, 'Ancienne', 'public', $2::uuid, now(), now(), now())",
    )
    .bind(OTHER)
    .bind(agent.to_string())
    .execute(&pool)
    .await?;
    let cites = |id: u32, start: u32, response: &str| {
        format!(
            r#"{{"id":{id},"name":"P{id}","kind":"main","trigger":{{"channels":[],"paths":["/p{id}"],"locales":[]}},"blocks":[{{"id":{start},"type":"start","next":{}}},{{"id":{},"type":"answer","response":"{response}"}}]}},"#,
            start + 1,
            start + 1
        )
    };
    let plan =
        PLAN.replacen(r#""flows":["#, &format!(r#""flows":[{}{}"#, cites(4, 31, ANSWER), cites(5, 33, OTHER)), 1);
    sqlx::query("UPDATE bot_draft SET plan = $1, next_id = 40, next_flow = 6").bind(plan).execute(&pool).await?;
    let (_, _, html) = get(&app, "/bot/preview?flow=4&lang=ar", &cookie, "fr").await?;
    assert!(html.contains("Bloc à compléter : Réponse") && !html.contains("Le bot ne peut pas"), "{html}");
    let (_, _, html) = get(&app, "/bot/preview?flow=5&lang=fr", &cookie, "fr").await?;
    assert!(html.contains("Le bot ne peut pas montrer cette réponse"), "{html}");
    Ok(())
}

/// P5-T5e : le site inventé ne porte aucun texte du bot, seulement le cadre isolé de l'aperçu ; il parle la langue demandée,
/// ses commandes celle de l'équipe.
#[tokio::test]
async fn ac_p5_t5_site_shows_the_bot_in_an_isolated_frame() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    seed(&pool, agent, 1).await?;
    let sandbox = "allow-scripts allow-popups allow-popups-to-escape-sandbox";
    for (uri, lang, dir, src) in [
        ("/bot/site", "fr", "ltr", "/bot/preview?flow=visitor&amp;lang=fr&amp;ask=1"),
        ("/bot/site?lang=ar", "ar", "rtl", "/bot/preview?flow=visitor&amp;lang=ar&amp;ask=1"),
        ("/bot/site?lang=de", "fr", "ltr", "/bot/preview?flow=visitor&amp;lang=fr&amp;ask=1"),
        (
            "/bot/site?version=example&lang=en",
            "en",
            "ltr",
            "/bot/preview?flow=visitor&amp;lang=en&amp;version=example&amp;ask=1",
        ),
    ] {
        let (status, headers, html) = get(&app, uri, &cookie, "fr").await?;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        let policy = headers[header::CONTENT_SECURITY_POLICY].to_str()?;
        assert!(policy.contains("frame-ancestors 'none'") && policy.contains("frame-src 'self'"), "{policy}");
        assert!(html.contains(r#"<html lang="fr" dir="ltr">"#), "{uri} : {html}");
        assert!(html.contains(&format!(r#"id="site" class="site" lang="{lang}" dir="{dir}""#)), "{uri} : {html}");
        assert!(html.contains(&format!(r#"data-src="{src}" sandbox="{sandbox}""#)), "{uri} : {html}");
        assert!(!html.contains("souci") && !html.contains("Compte") && !html.contains("/w/v1/"), "{uri} : {html}");
    }
    // L'éditeur y mène, en gardant l'exemple ; un bot vide ou la version en ligne n'y mène pas.
    let link =
        |html: &str| html.split_once(r#"href="/bot/site"#).map(|(_, after)| after.starts_with("?version=example\""));
    assert_eq!(link(&get(&app, "/bot", &cookie, "fr").await?.2), Some(false));
    assert_eq!(link(&get(&app, "/bot?version=example", &cookie, "fr").await?.2), Some(true));
    assert_eq!(link(&get(&app, "/bot?version=live", &cookie, "fr").await?.2), None);
    sqlx::query("DELETE FROM bot_draft").execute(&pool).await?;
    assert_eq!(link(&get(&app, "/bot", &cookie, "fr").await?.2), None);
    Ok(())
}

#[tokio::test]
async fn ac_p5_t5_site_only_for_who_follows_the_bot() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, viewer) = signed_in(&pool, "viewer").await?;
    for uri in ["/bot/site", "/bot/site?version=example"] {
        assert_eq!(get(&app, uri, &viewer, "fr").await?.0, StatusCode::NOT_FOUND, "{uri}");
        assert!(get(&app, uri, "", "fr").await?.0.is_redirection(), "{uri}");
    }
    Ok(())
}

/// Le parcours est celui que `bot_page::meets` donnerait à un visiteur de l'accueil d'un site, dans sa langue ; pas le premier de la liste.
#[tokio::test]
async fn ac_p5_t5_site_opens_the_flow_a_visitor_gets() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    let visitor = "/bot/preview?flow=visitor&ask=1";
    // Bot vide : la raison, pas « ce parcours n'existe plus ».
    let (status, _, html) = get(&app, &format!("{visitor}&lang=fr"), &cookie, "fr").await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(html.contains("Votre bot est vide"), "{html}");
    seed(&pool, agent, 1).await?;
    let (status, _, html) = get(&app, &format!("{visitor}&lang=fr"), &cookie, "fr").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("souci") && !html.contains(r#"id="langue""#), "« /vide » n'est pas l'accueil : {html}");
    // Aucun parcours pour lui : le formulaire, comme le dit « Qui voit quoi ? ».
    let kind = r#""kind":"default""#;
    let elsewhere = PLAN.replace(kind, r#""kind":"main","trigger":{"channels":["app"],"paths":[],"locales":[]}"#);
    sqlx::query("UPDATE bot_draft SET plan = $1").bind(elsewhere).execute(&pool).await?;
    let (status, _, html) = get(&app, &format!("{visitor}&lang=fr"), &cookie, "fr").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("il voit le formulaire de contact") && !html.contains("souci"), "{html}");
    // L'arabe a son propre parcours : le visiteur choisit sa langue, puis suit le sien.
    let arabic = r#"{"id":5,"name":"Arabe","kind":"main","trigger":{"channels":["site"],"paths":[],"locales":["ar"]},"blocks":[
        {"id":31,"type":"start","next":32},{"id":32,"type":"buttons","text":{"ar":"مرحبا"},"buttons":[{"label":{"ar":"نعم"},"next":33},{"label":{"ar":"لا"},"next":33}]},{"id":33,"type":"team"}]},"#;
    let plan = PLAN.replacen(r#"{"id":3,"#, &format!(r#"{arabic}{{"id":3,"#), 1);
    sqlx::query("UPDATE bot_draft SET plan = $1, next_id = 34, next_flow = 6").bind(plan).execute(&pool).await?;
    for (lang, said) in [("fr", "souci"), ("ar", "مرحبا")] {
        let (_, _, html) = get(&app, &format!("{visitor}&lang={lang}"), &cookie, "fr").await?;
        assert!(html.contains(said), "{lang} : {html}");
        let asked = html.split_once(r#"id="langue""#).and_then(|(_, after)| after.split_once("</section>"));
        assert!(asked.is_some_and(|(asked, _)| asked.matches("<li>").count() == 2), "{lang} : {html}");
    }
    // Le bot en ligne ne sert que le français : l'arabe, même prêt, n'est ni offert ni montré, comme au public.
    sqlx::query(
        "INSERT INTO bot_versions (number, origin, languages, texts, content_digest, record_digest, created_at)
         VALUES (1, 'first', '{fr}', '{}', sha256('a'), sha256('b'), now())",
    )
    .execute(&pool)
    .await?;
    sqlx::query("UPDATE bot_live SET version = 1").execute(&pool).await?;
    for lang in ["fr", "ar"] {
        let (_, _, html) = get(&app, &format!("{visitor}&lang={lang}"), &cookie, "fr").await?;
        assert!(html.contains(r#"<html lang="fr""#) && html.contains("souci"), "{lang} : {html}");
        assert!(!html.contains("مرحبا") && !html.contains(r#"id="langue""#), "{lang} : {html}");
    }
    Ok(())
}
