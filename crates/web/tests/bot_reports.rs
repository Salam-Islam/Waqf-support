//! P5-T5d (F-BOT-8, BOT §13) : signaler un texte du bot et la vue « À faire », sur une vraie base. Textes inventés.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};

use domain::{AgentId, Timestamp, limits};
use sqlx::PgPool;
use store::sessions;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const NOW: i64 = 1_796_000_000_000_000;
const ORIGIN: &str = "https://support.example.org";

fn app(pool: &PgPool) -> R<Router> {
    let origin = PublicOrigin::parse(ORIGIN)?;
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
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router_with_bot(settings, pool.clone(), clock, None, (web::BotSource::Off, None))?)
}

/// Identifiant et cookie de session.
async fn signed_in(pool: &PgPool, role: &str, name: &str) -> R<(AgentId, String)> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($2 || '@example.org', $2, $1::agent_role) RETURNING id::text",
    )
    .bind(role)
    .bind(name)
    .fetch_one(pool)
    .await?;
    let agent = AgentId::parse(&id)?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, agent, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok((agent, format!("__Host-sid={}", token.as_str())))
}

async fn get(app: &Router, uri: &str, cookie: &str) -> R<(StatusCode, String)> {
    let req = Request::get(uri).header(header::COOKIE, cookie).header(header::ACCEPT_LANGUAGE, "fr");
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Statut, `HX-Redirect` et page.
async fn post(app: &Router, path: &str, cookie: &str, form: &[(&str, &str)]) -> R<(StatusCode, String, String)> {
    let res = app.clone().oneshot(Request::get("/login").header(header::COOKIE, cookie).body(Body::empty())?).await?;
    let seed = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let seed = seed.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let req = Request::post(path)
        .header(header::COOKIE, format!("{seed}; {cookie}"))
        .header("HX-CSRF", after.split('"').next().ok_or("jeton mal formé")?)
        .header(header::ORIGIN, ORIGIN)
        .header(header::ACCEPT_LANGUAGE, "fr")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    let body = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(form).finish();
    let res = app.clone().oneshot(req.body(Body::from(body))?).await?;
    let to = res.headers().get("HX-Redirect").map(|to| to.to_str().map(str::to_owned)).transpose()?;
    let status = res.status();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    Ok((status, to.unwrap_or_default(), html))
}

/// Début, message en deux langues avec balisage, boutons en français, équipe. `text` : le message en français.
fn plan(text: &str) -> String {
    format!(
        r#"{{"format":3,"flows":[{{"id":1,"name":"Accueil","kind":"default","blocks":[
        {{"id":1,"type":"start","next":2}},
        {{"id":2,"type":"message","text":{{"fr":"{text}","ar":"أهلا"}},"next":3}},
        {{"id":3,"type":"buttons","text":{{"fr":"Quel souci ?"}},"buttons":[{{"label":{{"fr":"Mot de passe"}},"next":4}},{{"label":{{"fr":"Autre"}},"next":4}}]}},
        {{"id":4,"type":"team"}}]}}],"responses":[]}}"#
    )
}

async fn draft(pool: &PgPool, author: AgentId, plan: &str) -> R {
    sqlx::query(
        "INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at)
         VALUES (1, 3, 0, 9, 2, $1, $2::uuid, now()) ON CONFLICT (id) DO UPDATE SET plan = excluded.plan",
    )
    .bind(plan)
    .bind(author.to_string())
    .execute(pool)
    .await?;
    Ok(())
}

/// La version `number`, aux empreintes exactes, désignée.
async fn version(pool: &PgPool, number: i64, author: AgentId, texts: &str) -> R {
    sqlx::query(
        "INSERT INTO bot_versions (number, origin, languages, plan, texts, content_digest, record_digest, author_id, created_at)
         SELECT $1, 'publish', '{fr,ar}', '', t, c,
                sha256(convert_to('waqf-bot-version/1' || chr(10) || $1 || chr(10) || 'publish' || chr(10), 'UTF8') || c), $2::uuid, now()
         FROM (SELECT t, sha256(convert_to('waqf-bot-content/format-3' || chr(10) || 'fr,ar,' || chr(10) || t, 'UTF8')) AS c
               FROM (SELECT $3::text AS t) AS texts) AS content",
    )
    .bind(number)
    .bind(author.to_string())
    .bind(texts)
    .execute(pool)
    .await?;
    sqlx::query("UPDATE bot_live SET version = $1").bind(number).execute(pool).await?;
    Ok(())
}

async fn stored(pool: &PgPool) -> R<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT concat_ws('|', block, coalesce(version::text, '-'), reason, coalesce(lang, '-'), coalesce(comment, '-'), coalesce(outcome, '-'))
         FROM bot_reports ORDER BY id",
    )
    .fetch_all(pool)
    .await?)
}

/// D'un bloc du dessin au signalement, puis à la réponse que lit son auteur.
#[tokio::test]
async fn ac_p5_t5_report_from_the_editor_to_its_answer() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, aicha) = signed_in(&pool, "agent", "Aïcha <b>").await?;
    let (_, admin) = signed_in(&pool, "admin", "Samira").await?;
    draft(&pool, agent, &plan("Bienvenue <i>ici</i>.")).await?;
    let (_, html) = get(&app, "/bot", &aicha).await?;
    for id in [2, 3] {
        assert!(html.contains(&format!(r#"<a href="/bot/report?block={id}">Signaler ce texte…</a>"#)), "{html}");
    }
    for silent in ["report?block=1\"", "report?block=4\""] {
        assert!(!html.contains(silent), "rien à lire dans le Début ni dans Équipe");
    }
    assert!(html.contains(r#"<a href="/bot/todo">À faire</a>"#));

    let (status, html) = get(&app, "/bot/report?block=2", &aicha).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Bienvenue &#60;i&#62;ici&#60;/i&#62;.") && html.contains("أهلا"), "{html}");
    assert!(html.contains("Tel que l’équipe le prépare.") && html.contains(r#"href="/bot?flow=1#ouvrir-2""#), "{html}");
    assert!(html.contains("La traduction est fausse : Arabe") && html.contains("La traduction est fausse : Français"));
    assert!(!html.contains("Déjà signalé"), "{html}");

    let form = [("block", "2"), ("reason", "translation:ar"), ("comment", "Il manque <b>la suite</b>.")];
    let (status, to, _) = post(&app, "/bot/report", &aicha, &form).await?;
    assert_eq!((status, to.as_str()), (StatusCode::OK, "/bot/report?block=2&sent=1"));
    assert_eq!(stored(&pool).await?, ["2|-|translation|ar|Il manque <b>la suite</b>.|-"]);
    let (_, html) = get(&app, &to, &aicha).await?;
    assert!(html.contains("Signalement envoyé.") && !html.contains(r#"action="/bot/report""#), "{html}");
    assert!(
        html.contains("Déjà signalé sur ce bloc") && html.contains("Il manque &#60;b&#62;la suite&#60;/b&#62;."),
        "{html}"
    );
    assert!(html.contains("<bdi>Aïcha &#60;b&#62;</bdi>"), "{html}");

    // L'agent lit, sans rien classer ; l'administrateur classe.
    let (_, html) = get(&app, "/bot/todo", &aicha).await?;
    assert!(html.contains("La traduction est fausse : Arabe") && !html.contains("Suite donnée"), "{html}");
    let (_, html) = get(&app, "/bot/todo", &admin).await?;
    assert!(html.contains("Suite donnée") && html.contains("<bdi>Message : Bienvenue &#60;i&#62;"), "{html}");
    let sent: String = sqlx::query_scalar(
        "SELECT to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI\"Z\"') FROM bot_reports",
    )
    .fetch_one(&pool)
    .await?;
    let (day, time) = (sent.get(..10).ok_or("jour")?, sent.get(11..16).ok_or("heure")?);
    assert!(html.contains(&format!(r#"datetime="{sent}">{day} {time} UTC</time>"#)), "{html}");
    assert!(!html.contains("Signalement classé."));
    let path = html.split(r#"hx-post=""#).find_map(|t| t.strip_prefix("/bot/reports/")).ok_or("pas de formulaire")?;
    let path = format!("/bot/reports/{}", path.split('"').next().unwrap_or_default());
    let (status, _, html) = post(&app, &path, &admin, &[("outcome", "")]).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("Choisissez la suite donnée."), "{html}");
    let (status, to, _) = post(&app, &path, &admin, &[("outcome", "up_to_date")]).await?;
    assert_eq!((status, to.as_str()), (StatusCode::OK, "/bot/todo?done=1"));
    let (_, html) = get(&app, &to, &admin).await?;
    assert!(html.contains(r#"<p role="status" tabindex="-1" autofocus>Signalement classé."#), "{html}");
    let (status, _, html) = post(&app, &path, &admin, &[("outcome", "fixed")]).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains("Ce signalement est déjà traité.") && html.contains("Aucun signalement n’attend"), "{html}");
    assert_eq!(stored(&pool).await?, ["2|-|translation|ar|Il manque <b>la suite</b>.|up_to_date"]);

    let (_, html) = get(&app, "/bot/todo", &aicha).await?;
    assert!(html.contains("Réponses à vos signalements") && html.contains("Écarté : déjà à jour"), "{html}");
    assert!(html.contains("<bdi>Samira</bdi>"), "{html}");
    let (_, html) = get(&app, "/bot/todo", &admin).await?;
    assert!(!html.contains("Réponses à vos signalements"), "à son auteur seulement");
    Ok(())
}

/// Depuis une demande ou la version en ligne : le texte que le visiteur a lu, pas celui d'aujourd'hui.
#[tokio::test]
async fn ac_p5_t5_report_shows_the_version_the_visitor_read() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent", "Aïcha").await?;
    draft(&pool, agent, &plan("Texte en préparation.")).await?;
    version(&pool, 3, agent, &plan("Texte de la première.")).await?;
    version(
        &pool,
        4,
        agent,
        &plan("Texte en ligne.").replace(r#""id":3"#, r#""id":5"#).replace(r#""next":3"#, r#""next":5"#),
    )
    .await?;
    for (asked, text, told, back) in [
        ("&version=3", "Texte de la première.", "dans la version 3.", r#"/bot?flow=1#ouvrir-2""#),
        ("&version=live", "Texte en ligne.", "dans la version 4.", r#"/bot?flow=1&#38;version=live#ouvrir-2""#),
        ("&version=4", "Texte en ligne.", "dans la version 4.", r#"/bot?flow=1&#38;version=live#ouvrir-2""#),
        // Version inconnue : les changements en attente, dits comme tels.
        (
            "&version=7",
            "Texte en préparation.",
            "La version 7 ne montre plus ce texte. Tel que l’équipe le prépare.",
            r#"/bot?flow=1#ouvrir-2""#,
        ),
        ("&version=x", "Texte en préparation.", "le prépare.", r#"/bot?flow=1#ouvrir-2""#),
    ] {
        let (status, html) = get(&app, &format!("/bot/report?block=2{asked}"), &cookie).await?;
        assert_eq!(status, StatusCode::OK, "{asked}");
        assert!(html.contains(text) && html.contains(told) && html.contains(back), "{asked} : {html}");
        assert_eq!(html.contains("ne montre plus"), asked == "&version=7", "{asked}");
    }
    let form = [("block", "2"), ("version", "3"), ("reason", "outdated"), ("comment", " ")];
    let (_, to, _) = post(&app, "/bot/report", &cookie, &form).await?;
    assert_eq!(to, "/bot/report?block=2&version=3&sent=1");
    // Le bloc 5 n'existe que dans la version en ligne : il se signale, et « À faire » le dit absent.
    let (_, html) = get(&app, "/bot?version=live", &cookie).await?;
    assert!(html.contains(r#"/bot/report?block=5&#38;version=live""#), "{html}");
    let (_, to, _) =
        post(&app, "/bot/report", &cookie, &[("block", "5"), ("version", "4"), ("reason", "no_answer")]).await?;
    assert_eq!(to, "/bot/report?block=5&version=4&sent=1");
    assert_eq!(stored(&pool).await?, ["2|3|outdated|-|-|-", "5|4|no_answer|-|-|-"]);
    let (_, html) = get(&app, "/bot/todo", &cookie).await?;
    assert!(
        html.contains("Ce bloc n’est plus dans le bot en préparation.")
            && html.contains(r#"<a href="/bot/report?block=5&#38;version=4">version 4</a>"#),
        "{html}"
    );
    assert!(
        html.contains(r#"<a href="/bot?flow=1#ouvrir-2"><bdi>Message : Texte en préparation.</bdi></a>"#),
        "{html}"
    );
    Ok(())
}

/// Un refus garde ce qui est tapé et n'écrit rien.
#[tokio::test]
async fn ac_p5_t5_refused_report_keeps_what_was_typed() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent", "Aïcha").await?;
    let (other, _) = signed_in(&pool, "agent", "Karim").await?;
    draft(&pool, agent, &plan("Bonjour.")).await?;
    let long = "é".repeat(limits::BOT_REPORT_COMMENT_MAX_CHARS + 1);
    for (reason, comment, says) in [
        ("", "gardé", "Choisissez ce qui ne va pas."),
        ("other", "gardé", "Choisissez ce qui ne va pas."),
        ("translation", "gardé", "Choisissez ce qui ne va pas."),
        ("translation:de", "gardé", "Choisissez ce qui ne va pas."),
        ("translation:en", "gardé", "Choisissez ce qui ne va pas."),
        ("outdated:fr", "gardé", "Choisissez ce qui ne va pas."),
        ("outdated", long.as_str(), "Le commentaire est trop long."),
    ] {
        let form = [("block", "2"), ("reason", reason), ("comment", comment)];
        let (status, _, html) = post(&app, "/bot/report", &cookie, &form).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{reason}");
        assert!(html.contains(says) && html.contains(&format!(">{comment}</textarea>")), "{reason} : {html}");
    }
    assert_eq!(stored(&pool).await?, Vec::<String>::new());
    let form = [("block", "2"), ("reason", "outdated"), ("comment", "encore")];
    post(&app, "/bot/report", &cookie, &form).await?;
    let (status, _, html) = post(&app, "/bot/report", &cookie, &form).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains("Vous avez déjà signalé ce bloc") && html.contains(">encore</textarea>"), "{html}");
    assert!(html.contains(r#"value="outdated" required checked>"#), "{html}");
    sqlx::query("INSERT INTO bot_reports (block, reason, author_id, created_at) SELECT 100 + n, 'outdated', $1::uuid, now() FROM generate_series(2, $2) n")
        .bind(other.to_string())
        .bind(i32::try_from(limits::BOT_REPORTS_OPEN_MAX)?)
        .execute(&pool)
        .await?;
    let form = [("block", "3"), ("reason", "outdated")];
    let (status, _, html) = post(&app, "/bot/report", &cookie, &form).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains("Trop de signalements"), "{html}");
    sqlx::query("UPDATE bot_reports SET author_id = $1::uuid").bind(agent.to_string()).execute(&pool).await?;
    let (status, _, html) = post(&app, "/bot/report", &cookie, &form).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains("Vous avez déjà beaucoup de signalements"), "{html}");
    // Une panne ne passe jamais pour un envoi réussi.
    sqlx::query("ALTER TABLE bot_reports DROP COLUMN comment").execute(&pool).await?;
    assert_eq!(post(&app, "/bot/report", &cookie, &form).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}

/// D8 signale et lit, D10 classe ; un bloc que le visiteur ne voit pas, ou inconnu, ne se signale pas.
#[tokio::test]
async fn ac_p5_t5_report_needs_the_right_and_a_visible_block() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent", "Aïcha").await?;
    let (_, viewer) = signed_in(&pool, "viewer", "Vue").await?;
    let good = [("block", "2"), ("reason", "outdated")];
    assert_eq!(get(&app, "/bot/report?block=2", &cookie).await?.0, StatusCode::NOT_FOUND, "bot vide");
    let (_, html) = get(&app, "/bot", &cookie).await?;
    assert!(!html.contains("/bot/report"), "l'exemple ne se signale pas");
    let (status, html) = get(&app, "/bot/todo", &cookie).await?;
    assert!(status == StatusCode::OK && html.contains("Aucun signalement n’attend de réponse."), "{html}");
    draft(&pool, agent, &plan("Bonjour.")).await?;
    for block in ["1", "4", "9", "0", "x", ""] {
        assert_eq!(
            get(&app, &format!("/bot/report?block={block}"), &cookie).await?.0,
            StatusCode::NOT_FOUND,
            "{block}"
        );
        let sent = post(&app, "/bot/report", &cookie, &[("block", block), ("reason", "outdated")]).await?;
        assert_eq!(sent.0, StatusCode::NOT_FOUND, "{block}");
    }
    for path in ["/bot/report?block=2", "/bot/todo"] {
        assert_eq!(get(&app, path, &viewer).await?.0, StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(post(&app, "/bot/report", &viewer, &good).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(stored(&pool).await?, Vec::<String>::new());
    post(&app, "/bot/report", &cookie, &good).await?;
    let id: String = sqlx::query_scalar("SELECT id::text FROM bot_reports").fetch_one(&pool).await?;
    let settled = post(&app, &format!("/bot/reports/{id}"), &cookie, &[("outcome", "fixed")]).await?;
    assert_eq!(settled.0, StatusCode::NOT_FOUND, "sans D10");
    assert_eq!(stored(&pool).await?, ["2|-|outdated|-|-|-"]);
    Ok(())
}

/// Un bloc écrit dans une seule langue n'a pas de traduction à signaler ; ses boutons se lisent.
#[tokio::test]
async fn ac_p5_t5_report_offers_only_what_applies() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent", "Aïcha").await?;
    draft(&pool, agent, &plan("Bonjour.")).await?;
    let (_, html) = get(&app, "/bot/report?block=3", &cookie).await?;
    assert!(html.contains("Bouton 1") && html.contains("Mot de passe") && html.contains("Bouton 2"), "{html}");
    assert!(html.contains("dépassé") && html.contains("aurait dû répondre") && !html.contains("traduction"), "{html}");
    Ok(())
}

const ANSWER: &str = "0190a8f0-0000-7000-8000-00000000000a";

/// Une réponse de la bibliothèque, changée depuis la version : le visiteur a lu l'ancien texte.
#[tokio::test]
async fn ac_p5_t5_report_shows_the_answer_as_copied() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent", "Aïcha").await?;
    for sql in [
        "INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at)
         VALUES ($1::uuid, 'Retrouver son accès', 'public', $2::uuid, now(), now())",
        "INSERT INTO response_revisions (response_id, lang, revision, body, author_id, created_at)
         VALUES ($1::uuid, 'fr', 1, 'Texte du jour.', $2::uuid, now())",
    ] {
        sqlx::query(sql).bind(ANSWER).bind(agent.to_string()).execute(&pool).await?;
    }
    let answers = |copied: &str| {
        format!(
            r#"{{"format":3,"flows":[{{"id":1,"name":"Accueil","kind":"default","blocks":[
            {{"id":1,"type":"start","next":2}},{{"id":2,"type":"answer","response":"{ANSWER}"}}]}}],"responses":[{copied}]}}"#
        )
    };
    draft(&pool, agent, &answers("")).await?;
    let copy =
        format!(r#"{{"id":"{ANSWER}","title":"Ancien titre","official":false,"texts":{{"fr":"Texte copié."}}}}"#);
    version(&pool, 3, agent, &answers(&copy)).await?;
    let (_, html) = get(&app, "/bot/report?block=2&version=3", &cookie).await?;
    assert!(html.contains("Texte copié.") && !html.contains("Texte du jour."), "{html}");
    let (_, html) = get(&app, "/bot/report?block=2", &cookie).await?;
    assert!(html.contains("Texte du jour.") && !html.contains("Texte copié."), "{html}");
    // Une langue que le bot ne parle pas ne se propose pas, et ne compte pas comme une deuxième langue.
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, source_fr_revision, author_id, created_at)
         VALUES ($1::uuid, 'de', 1, 'Heutiger Text.', 1, $2::uuid, now())",
    )
    .bind(ANSWER)
    .bind(agent.to_string())
    .execute(&pool)
    .await?;
    let (_, html) = get(&app, "/bot/report?block=2", &cookie).await?;
    assert!(html.contains("Heutiger Text.") && !html.contains("translation:"), "{html}");
    post(&app, "/bot/report", &cookie, &[("block", "2"), ("version", "3"), ("reason", "outdated")]).await?;
    let (_, html) = get(&app, "/bot/todo", &cookie).await?;
    assert!(html.contains("Retrouver son accès</bdi>"), "{html}");
    Ok(())
}

/// Version effacée ou réécrite depuis : la page le dit, et montre ce que l'équipe prépare ; sans ce bloc, l'historique dit pourquoi.
#[tokio::test]
async fn ac_p5_t5_report_says_when_the_version_is_lost() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent", "Aïcha").await?;
    draft(&pool, agent, &plan("Texte en préparation.")).await?;
    let moved = plan("Lu.").replace(r#""id":3"#, r#""id":5"#).replace(r#""next":3"#, r#""next":5"#);
    for number in [3, 4, 5] {
        version(&pool, number, agent, &moved).await?;
    }
    // Remplacée, encore lisible, bloc retiré depuis : rien à rouvrir dans l'éditeur.
    let (_, html) = get(&app, "/bot/report?block=5&version=3", &cookie).await?;
    assert!(html.contains("Quel souci ?") && !html.contains("Revenir au bloc"), "{html}");
    sqlx::raw_sql(
        "UPDATE bot_versions SET texts = '', plan = '', note = '', redacted_at = now() WHERE number = 3;
         UPDATE bot_versions SET texts = replace(texts, 'Lu.', 'piège') WHERE number = 4;",
    )
    .execute(&pool)
    .await?;
    for number in [3, 4] {
        let (status, html) = get(&app, &format!("/bot/report?block=2&version={number}"), &cookie).await?;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains(&format!("La version {number} ne montre plus ce texte.")), "{html}");
        assert!(html.contains("Texte en préparation.") && !html.contains("piège"), "{html}");
        let req = Request::get(format!("/bot/report?block=5&version={number}")).header(header::COOKIE, &cookie);
        let res = app.clone().oneshot(req.body(Body::empty())?).await?;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        let to = res.headers().get(header::LOCATION).ok_or("sans adresse")?.to_str()?;
        assert_eq!(to, format!("/bot/history/{number}"));
    }
    Ok(())
}

/// Un signalement du bloc `block`, reçu à l'heure de l'horloge d'essai ; rend son adresse.
async fn reported(pool: &PgPool, author: AgentId, block: i64, reason: &str, comment: Option<&str>) -> R<String> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO bot_reports (block, reason, lang, comment, author_id, created_at)
         VALUES ($1, $2, CASE WHEN $2 = 'translation' THEN 'ar' END, $3, $4::uuid, '2026-11-30 08:05Z') RETURNING id::text",
    )
    .bind(block)
    .bind(reason)
    .bind(comment)
    .bind(author.to_string())
    .fetch_one(pool)
    .await?;
    Ok(format!("/bot/reports/{id}"))
}

/// L'équipe lit le signalement ; un rédacteur dit une fois ce qu'il en a fait, et l'auteur le lit.
#[tokio::test]
async fn ac_p5_t5_todo_from_the_report_to_its_answer() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, aicha) = signed_in(&pool, "agent", "Aïcha <b>").await?;
    let (_, admin) = signed_in(&pool, "admin", "Samira").await?;
    draft(&pool, agent, &plan("Bienvenue <i>ici</i>.")).await?;
    let (_, html) = get(&app, "/bot", &aicha).await?;
    assert!(html.contains(r#"<a href="/bot/todo">À faire</a>"#), "{html}");
    let (status, html) = get(&app, "/bot/todo", &aicha).await?;
    assert!(status == StatusCode::OK && html.contains("Aucun signalement n’attend de réponse."), "{html}");

    let path = reported(&pool, agent, 2, "translation", Some("Il manque <b>la suite</b>.")).await?;
    let (_, html) = get(&app, "/bot/todo", &aicha).await?;
    for shown in [
        "<p><b>La traduction est fausse : Arabe</b></p>",
        "<bdi>Il manque &#60;b&#62;la suite&#60;/b&#62;.</bdi>",
        "<bdi>Aïcha &#60;b&#62;</bdi>",
        r#"datetime="2026-11-30T08:05Z">2026-11-30 08:05 UTC</time>"#,
        r##"<a href="/bot?flow=1#ouvrir-2"><bdi>Message : Bienvenue &#60;i&#62;ici&#60;/i&#62;.</bdi></a>"##,
    ] {
        assert!(html.contains(shown), "{shown} : {html}");
    }
    assert!(
        !html.contains("Suite donnée") && !html.contains("Aucun signalement"),
        "sans D10, on lit seulement : {html}"
    );
    let (_, html) = get(&app, "/bot/todo", &admin).await?;
    assert!(html.contains("Suite donnée") && html.contains(&format!(r#"hx-post="{path}""#)), "{html}");
    assert!(!html.contains("Signalement classé."), "{html}");

    let (status, _, html) = post(&app, &path, &admin, &[("outcome", "")]).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(html.contains("Choisissez la suite donnée."), "{html}");
    let (status, to, _) = post(&app, &path, &admin, &[("outcome", "up_to_date")]).await?;
    assert_eq!((status, to.as_str()), (StatusCode::OK, "/bot/todo?done=1"));
    let (_, html) = get(&app, &to, &admin).await?;
    assert!(html.contains(r#"<p role="status" tabindex="-1" autofocus>Signalement classé."#), "{html}");
    let (status, _, html) = post(&app, &path, &admin, &[("outcome", "fixed")]).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains("Ce signalement est déjà traité.") && html.contains("Aucun signalement n’attend"), "{html}");
    assert_eq!(stored(&pool).await?, ["2|-|translation|ar|Il manque <b>la suite</b>.|up_to_date"]);

    let (_, html) = get(&app, "/bot/todo", &aicha).await?;
    assert!(html.contains("Réponses à vos signalements") && html.contains("Écarté : déjà à jour"), "{html}");
    assert!(html.contains("<bdi>Samira</bdi>"), "{html}");
    let (_, html) = get(&app, "/bot/todo", &admin).await?;
    assert!(!html.contains("Réponses à vos signalements"), "à son auteur seulement");
    Ok(())
}

/// Chaque signalement nomme son bloc tel qu'il est aujourd'hui : titre de la réponse citée, ou bloc retiré depuis.
#[tokio::test]
async fn ac_p5_t5_todo_names_the_block_of_today() -> R {
    const ANSWER: &str = "0190a8f0-0000-7000-8000-00000000000a";
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent", "Aïcha").await?;
    sqlx::query(
        "INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at)
         VALUES ($1::uuid, 'Retrouver son accès', 'public', $2::uuid, now(), now())",
    )
    .bind(ANSWER)
    .bind(agent.to_string())
    .execute(&pool)
    .await?;
    let team = r#"{"id":4,"type":"team"}"#;
    let answer = format!(r#"{{"id":4,"type":"answer","response":"{ANSWER}"}}"#);
    draft(&pool, agent, &plan("Bonjour.").replace(team, &answer)).await?;
    reported(&pool, agent, 4, "outdated", None).await?;
    reported(&pool, agent, 8, "no_answer", None).await?;
    let (_, html) = get(&app, "/bot/todo", &cookie).await?;
    assert!(html.contains("Retrouver son accès</bdi></a>") && html.contains("Le texte est faux ou dépassé"), "{html}");
    assert_eq!(html.matches("Ce bloc n’est plus dans le bot en préparation.").count(), 1, "{html}");
    assert!(html.contains("Le bot aurait dû répondre à la question"), "{html}");
    Ok(())
}

/// D8 lit, D10 classe ; une panne ne passe jamais pour un geste réussi.
#[tokio::test]
async fn ac_p5_t5_todo_needs_the_right() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent", "Aïcha").await?;
    let (_, viewer) = signed_in(&pool, "viewer", "Vue").await?;
    let (_, admin) = signed_in(&pool, "admin", "Samira").await?;
    let path = reported(&pool, agent, 2, "outdated", None).await?;
    let fixed = [("outcome", "fixed")];
    assert_eq!(get(&app, "/bot/todo", &viewer).await?.0, StatusCode::NOT_FOUND);
    for (path, who) in [(path.as_str(), &viewer), (path.as_str(), &cookie), ("/bot/reports/x", &admin)] {
        assert_eq!(post(&app, path, who, &fixed).await?.0, StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(stored(&pool).await?, ["2|-|outdated|-|-|-"]);
    sqlx::query("ALTER TABLE bot_reports DROP COLUMN settled_at").execute(&pool).await?;
    assert_eq!(post(&app, &path, &admin, &fixed).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}
