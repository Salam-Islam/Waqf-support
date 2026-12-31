//! P5-T6c : relire les changements en attente et les mettre en ligne depuis l'écran, sur une vraie base : ce que la page dit,
//! ce qui bloque, la clé d'accès liée au contenu montré, et chaque refus. Textes inventés.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use data_encoding::{BASE64URL_NOPAD, HEXLOWER};
use domain::{AgentId, Timestamp, limits};
use sqlx::PgPool;
use store::bot_approval::SecondPersonPolicy;
use store::bot_review::ContentDigest;
use store::sessions::{self, ReauthPurpose, ReauthTokenHash};
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;
const TOKEN: [u8; 32] = [9; 32];

fn app(pool: &PgPool) -> R<Router> {
    app_with(pool, SecondPersonPolicy::default())
}

fn app_with(pool: &PgPool, second: SecondPersonPolicy) -> R<Router> {
    app_read(pool, second, None)
}

/// `reports` : la base lue au rôle `app_ro`, dont le journal d'audit.
fn app_read(pool: &PgPool, second: SecondPersonPolicy, reports: Option<PgPool>) -> R<Router> {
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
    Ok(web::router_with_second_person(settings, pool.clone(), clock, second, reports)?)
}

struct Who {
    id: String,
    cookie: String,
    session: Vec<u8>,
}

/// Compte ancien (hors du délai après un changement de compte), session ouverte. `extra` : droit en plus.
async fn who(pool: &PgPool, name: &str, role: &str, extra: Option<&str>) -> R<Who> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role, security_changed_at)
         VALUES ($1 || '@example.org', 'Aïcha <' || $1 || '>', $2::agent_role, to_timestamp(0)) RETURNING id::text",
    )
    .bind(name)
    .bind(role)
    .fetch_one(pool)
    .await?;
    if let Some(extra) = extra {
        sqlx::query(
            "INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at)
             SELECT $1::uuid, $2::agent_grant, id, to_timestamp(0) FROM agents WHERE role = 'admin' LIMIT 1",
        )
        .bind(&id)
        .bind(extra)
        .execute(pool)
        .await?;
    }
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, AgentId::parse(&id)?, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok(Who { id, cookie: format!("__Host-sid={}", token.as_str()), session: hash.as_bytes().to_vec() })
}

/// Sa clé d'accès vient de signer pour `purpose`.
async fn sign(pool: &PgPool, who: &Who, purpose: ReauthPurpose) -> R {
    let token = ReauthTokenHash::of(&TOKEN, purpose);
    Ok(testkit::bot::signed(pool, &who.id, &who.session, token.as_bytes(), NOW).await?)
}

async fn get(app: &Router, uri: &str, who: &Who) -> R<(StatusCode, String)> {
    let req = Request::get(uri).header(header::COOKIE, &who.cookie).header(header::ACCEPT_LANGUAGE, "fr");
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 23).await?.to_vec())?))
}

/// Statut et raison du refus (`X-Waqf-Refused`).
async fn post(app: &Router, path: &str, who: &Who, body: &str, signed: bool) -> R<(StatusCode, Option<String>)> {
    let res =
        app.clone().oneshot(Request::get("/login").header(header::COOKIE, &who.cookie).body(Body::empty())?).await?;
    let cookie = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let csrf = after.split('"').next().ok_or("jeton mal formé")?;
    let mut req = Request::post(path)
        .header(header::COOKIE, format!("{cookie}; {}", who.cookie))
        .header("HX-CSRF", csrf)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json");
    if signed {
        req = req.header("X-Waqf-Reauth", BASE64URL_NOPAD.encode(&TOKEN));
    }
    let res = app.clone().oneshot(req.body(Body::from(body.to_owned()))?).await?;
    let why = res.headers().get("X-Waqf-Refused").map(|why| why.to_str().map(str::to_owned)).transpose()?;
    Ok((res.status(), why))
}

const ANSWER: &str = "0193b5f0-0000-7000-8000-0000000000a1";

/// Accueil : une question (français, arabe), un message, une réponse de la bibliothèque, l'équipe.
fn plan((fr, ar): (&str, &str), message: &str) -> String {
    format!(
        r#"{{"format":3,"flows":[{{"id":1,"name":"Accueil","kind":"default","blocks":[
        {{"id":1,"type":"start","next":2}},
        {{"id":2,"type":"buttons","text":{{"fr":"{fr}","ar":"{ar}"}},"buttons":[
          {{"label":{{"fr":"Accès","ar":"الدخول"}},"next":3}},{{"label":{{"fr":"Autre","ar":"غير ذلك"}},"next":4}}]}},
        {{"id":3,"type":"answer","response":"{ANSWER}"}},
        {{"id":4,"type":"message","text":{{{message}}},"next":5}},
        {{"id":5,"type":"team"}}]}}],"responses":[]}}"#
    )
}

const SAID: &str = r#""fr":"Un instant.","ar":"لحظة.""#;
const OLD: (&str, &str) = ("Quel souci ?", "ما المشكلة؟");
const NEW: (&str, &str) = ("Quel <b>besoin</b> ?", "ما المشكلة؟");

/// La même, comme une version la garde : avec la copie de la réponse.
fn kept(plan: &str) -> String {
    plan.replace(
        r#""responses":[]"#,
        &format!(
            r#""responses":[{{"id":"{ANSWER}","title":"Accès perdu","official":false,"texts":{{"ar":"أعد الضبط.","fr":"Réinitialisez."}}}}]"#
        ),
    )
}

async fn draft(pool: &PgPool, author: &str, plan: &str) -> R {
    sqlx::query(
        "INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at)
         VALUES (1, 3, 4, 20, 3, $1, $2::uuid, now()) ON CONFLICT (id) DO UPDATE SET plan = $1, revision = bot_draft.revision + 1",
    )
    .bind(plan)
    .bind(author)
    .execute(pool)
    .await?;
    Ok(())
}

async fn text(pool: &PgPool, author: &str, lang: &str, revision: i32, body: &str) -> R {
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, author_id, source_fr_revision, created_at)
         VALUES ($1::uuid, $2, $3, $4, '[]', $5::uuid, CASE WHEN $2 = 'fr' THEN NULL ELSE 1 END, now())",
    )
    .bind(ANSWER)
    .bind(lang)
    .bind(revision)
    .bind(body)
    .bind(author)
    .execute(pool)
    .await?;
    Ok(())
}

/// Une version aux empreintes exactes, désignée ; rend l'empreinte de son contenu.
async fn version(pool: &PgPool, number: i64, author: &str, texts: &str) -> R<ContentDigest> {
    let content: Vec<u8> = sqlx::query_scalar(
        "INSERT INTO bot_versions (number, origin, languages, plan, texts, content_digest, record_digest, author_id, created_at)
         SELECT $1, 'publish', '{fr,ar}', '', t, c,
                sha256(convert_to('waqf-bot-version/1' || chr(10) || $1 || chr(10) || 'publish' || chr(10), 'UTF8') || c),
                $2::uuid, now()
         FROM (SELECT t, sha256(convert_to('waqf-bot-content/format-3' || chr(10) || 'fr,ar,' || chr(10) || t, 'UTF8')) AS c
               FROM (SELECT $3::text AS t) AS texts) AS content
         RETURNING content_digest",
    )
    .bind(number)
    .bind(author)
    .bind(texts)
    .fetch_one(pool)
    .await?;
    sqlx::query("UPDATE bot_live SET version = $1").bind(number).execute(pool).await?;
    Ok(ContentDigest::parse_hex(&HEXLOWER.encode(&content))?)
}

struct Team {
    admin: Who,
    editor: Who,
    agent: Who,
}

/// Une équipe, une réponse en deux langues, la version 2 en place et `after` en préparation.
async fn setup(pool: &PgPool, after: &str) -> R<Team> {
    let team = setup_first(pool, after).await?;
    version(pool, 2, &team.agent.id, &kept(&plan(OLD, SAID))).await?;
    Ok(team)
}

/// La même, sans aucune version.
async fn setup_first(pool: &PgPool, after: &str) -> R<Team> {
    let admin = who(pool, "admin", "admin", None).await?;
    who(pool, "admin2", "admin", None).await?;
    let editor = who(pool, "editeur", "agent", Some("bot_edit")).await?;
    let agent = who(pool, "agent", "agent", None).await?;
    sqlx::query(
        "INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at)
         VALUES ($1::uuid, 'Accès perdu', 'public', $2::uuid, now(), now())",
    )
    .bind(ANSWER)
    .bind(&admin.id)
    .execute(pool)
    .await?;
    text(pool, &admin.id, "fr", 1, "Réinitialisez.").await?;
    text(pool, &admin.id, "ar", 1, "أعد الضبط.").await?;
    draft(pool, &editor.id, after).await?;
    Ok(Team { admin, editor, agent })
}

/// Ce que la page fait signer, comme le navigateur le renvoie.
struct Seen {
    content: String,
    revision: String,
    languages: String,
}

fn field(html: &str, name: &str) -> R<String> {
    let start = format!(r#"<input type="hidden" name="{name}" value=""#);
    let after = html.split(&start).nth(1).ok_or_else(|| format!("champ {name} absent"))?;
    Ok(after.split('"').next().ok_or("champ mal formé")?.to_owned())
}

impl Seen {
    fn of(html: &str) -> R<Self> {
        Ok(Self {
            content: field(html, "content")?,
            revision: field(html, "revision")?,
            languages: field(html, "languages")?,
        })
    }

    fn body(&self, op: u8, note: &str) -> String {
        format!(
            r#"{{"op":"0193b5f0-0000-7000-8000-0000000000{op:02x}","content":"{}","revision":"{}","languages":"{}","note":"{note}"}}"#,
            self.content, self.revision, self.languages
        )
    }

    fn purpose(&self) -> R<ReauthPurpose> {
        Ok(ReauthPurpose::BotPublish(ContentDigest::parse_hex(&self.content)?))
    }
}

async fn live(pool: &PgPool) -> R<(Option<i64>, i64, String)> {
    Ok(sqlx::query_as("SELECT version, (SELECT count(*) FROM bot_versions), state FROM bot_live")
        .fetch_one(pool)
        .await?)
}

const PATH: &str = "/bot/publish";
const DONE: (StatusCode, Option<String>) = (StatusCode::NO_CONTENT, None);

fn refused(why: &str) -> (StatusCode, Option<String>) {
    (StatusCode::CONFLICT, Some(why.to_owned()))
}

#[tokio::test]
async fn ac_p5_t6_review_page_says_what_changes() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(NEW, SAID)).await?;
    let (status, html) = get(&app(&pool)?, "/bot/review", &team.admin).await?;
    assert_eq!(status, StatusCode::OK);
    for said in ["Comparé à la version 2.", "Ce que les visiteurs verront de différent", "Quel souci ?", "Français"]
    {
        assert!(html.contains(said), "{said}");
    }
    assert!(html.contains("Quel &#60;b&#62;besoin&#60;/b&#62; ?") && !html.contains("<b>besoin"));
    // Le français a changé, pas l'arabe : à vérifier, sans bloquer, avec le chemin du bloc.
    assert!(html.contains("modifié, mais pas dans ces langues : Arabe"), "{html}");
    assert!(html.contains("/bot?flow=1#ouvrir-2"));
    // Ce qui n'a pas changé n'est pas montré ; rien ne bloque et une personne suffit.
    assert!(!html.contains("Un instant.") && !html.contains("À corriger avant"));
    assert!(!html.contains("Accord d’une deuxième personne"));
    assert!(html.contains("Modifié : "));
    assert!(html.contains(r#"data-purpose="bot_publish""#));
    assert_eq!(live(&pool).await?.0, Some(2), "relire ne met rien en ligne");
    Ok(())
}

/// Chaque changement relu mène à son bloc sur le dessin ; ce qui disparaît, du côté « Avant ».
#[tokio::test]
async fn ac_p5_t12_review_leads_to_the_drawing() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(NEW, SAID)).await?;
    let app = app(&pool)?;
    let (_, html) = get(&app, "/bot/review", &team.admin).await?;
    let drawn = [r#"href="/bot?layer=changes""#, r##"href="/bot?layer=changes&#38;flow=1#ouvrir-2""##];
    for link in drawn {
        assert!(html.contains(link), "{link} : {html}");
    }
    assert!(!html.contains("side=before"), "rien n'a disparu : {html}");
    // Rien de changé : rien à dessiner.
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(OLD, SAID)).await?;
    let (_, html) = get(&self::app(&pool)?, "/bot/review", &team.admin).await?;
    assert!(html.contains("Rien ne change pour les visiteurs.") && !html.contains("layer=changes"), "{html}");
    Ok(())
}

/// Le canevas, l'aperçu et leurs scripts ne sont pas sur la page qui signe.
#[tokio::test]
async fn ac_p5_t6_review_page_has_no_component_script() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(NEW, SAID)).await?;
    let (_, html) = get(&app(&pool)?, "/bot/review", &team.admin).await?;
    for script in ["waqf-gestes", "waqf-canevas", "waqf-blocs", "waqf-panneau", "<iframe"] {
        assert!(!html.contains(script), "{script}");
    }
    let scripts = html.matches("<script").count();
    let (_, plain) = get(&app(&pool)?, "/bot/history", &team.admin).await?;
    assert!(scripts <= plain.matches("<script").count() + 1, "{scripts}");
    Ok(())
}

/// Enregistrer ne montre rien au public : seule la mise en ligne signée change la version en place.
#[tokio::test]
async fn ac_p5_t6_publishes_what_was_read_with_a_key() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(NEW, SAID)).await?;
    let app = app(&pool)?;
    let seen = Seen::of(&get(&app, "/bot/review", &team.admin).await?.1)?;
    assert_eq!(seen.languages, "fr,ar");
    let body = seen.body(1, "Question plus claire.");
    assert_eq!(post(&app, PATH, &team.admin, &body, false).await?.0, StatusCode::UNAUTHORIZED);
    // Une clé signée pour un autre contenu ne vaut pas pour celui-ci.
    let other = ReauthPurpose::BotPublish(ContentDigest::parse_hex(&"ab".repeat(32))?);
    sign(&pool, &team.admin, other).await?;
    assert_eq!(post(&app, PATH, &team.admin, &body, true).await?.0, StatusCode::UNAUTHORIZED);
    assert_eq!(live(&pool).await?, (Some(2), 1, "stopped".into()));

    sign(&pool, &team.admin, seen.purpose()?).await?;
    assert_eq!(post(&app, PATH, &team.admin, &body, true).await?, DONE);
    // L'arrêt général reste : mettre en ligne n'ouvre pas le bot au public.
    assert_eq!(live(&pool).await?, (Some(3), 2, "stopped".into()));
    let (note, author): (String, String) =
        sqlx::query_as("SELECT note, author_id::text FROM bot_versions WHERE number = 3").fetch_one(&pool).await?;
    assert_eq!((note.as_str(), author), ("Question plus claire.", team.admin.id.clone()));
    let (_, done) = get(&app, "/bot/history?done=1", &team.admin).await?;
    assert!(done.contains("C’est fait : la version 3 est en place."));
    // Relue avec les mêmes langues, choisies dans un autre ordre que celui de la version : rien ne change.
    for path in ["/bot/review", "/bot/review?lang=ar&lang=fr"] {
        assert!(get(&app, path, &team.admin).await?.1.contains("Rien ne change pour les visiteurs."), "{path}");
    }
    // Le même renvoi (coupure après l'écriture) ne crée pas une version de plus.
    sign(&pool, &team.admin, seen.purpose()?).await?;
    assert_eq!(post(&app, PATH, &team.admin, &body, true).await?, DONE);
    assert_eq!(live(&pool).await?.1, 2);
    Ok(())
}

#[tokio::test]
async fn ac_p5_t6_publish_refuses_a_text_changed_since() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(NEW, SAID)).await?;
    let app = app(&pool)?;
    let seen = Seen::of(&get(&app, "/bot/review", &team.admin).await?.1)?;
    // La réponse de la bibliothèque change après la lecture : ce contenu n'est plus celui qui a été relu.
    text(&pool, &team.admin.id, "fr", 2, "Réinitialisez votre accès.").await?;
    sign(&pool, &team.admin, seen.purpose()?).await?;
    let got = post(&app, PATH, &team.admin, &seen.body(1, "Question."), true).await?;
    assert_eq!(got, (StatusCode::CONFLICT, None));
    // Le bot en préparation aussi.
    let seen = Seen::of(&get(&app, "/bot/review", &team.admin).await?.1)?;
    draft(&pool, &team.editor.id, &plan(("Quoi ?", "ما؟"), SAID)).await?;
    sign(&pool, &team.admin, seen.purpose()?).await?;
    let got = post(&app, PATH, &team.admin, &seen.body(2, "Question."), true).await?;
    assert_eq!(got, (StatusCode::CONFLICT, None));
    assert_eq!(live(&pool).await?.0, Some(2));
    Ok(())
}

/// Une note refusée se corrige sans signer de nouveau ; une demande mal formée est refusée avant toute lecture.
#[tokio::test]
async fn ac_p5_t6_publish_refusals_keep_note() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(NEW, SAID)).await?;
    let app = app(&pool)?;
    let (_, html) = get(&app, "/bot/review", &team.admin).await?;
    assert!(html.contains(r#"data-note=""#) || html.contains("data-note='"));
    let seen = Seen::of(&html)?;
    sign(&pool, &team.admin, seen.purpose()?).await?;
    let long = "a".repeat(limits::BOT_MESSAGE_MAX_CHARS + 1);
    for bad in ["", "Écrire à test@example.org", &long] {
        let got = post(&app, PATH, &team.admin, &seen.body(1, bad), true).await?;
        assert_eq!(got, (StatusCode::UNPROCESSABLE_ENTITY, Some("note".into())), "{bad}");
    }
    let good = seen.body(1, "Question.");
    for (from, to) in
        [("0193b5f0-0000-7000-8000", "x"), (&seen.content, "zz"), (r#""4""#, r#""-1""#), ("fr,ar", "fr,,ar")]
    {
        let got = post(&app, PATH, &team.admin, &good.replace(from, to), true).await?;
        assert_eq!(got, (StatusCode::UNPROCESSABLE_ENTITY, None), "{to}");
    }
    let heavy = seen.body(1, &"a".repeat(limits::BOT_PUBLISH_MAX_BYTES));
    assert_eq!(post(&app, PATH, &team.admin, &heavy, true).await?.0, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(post(&app, PATH, &team.admin, &good, true).await?, DONE, "la clé sert encore");
    Ok(())
}

/// Un texte manque en arabe : la page le dit à sa place, le bouton reste visible et fermé.
#[tokio::test]
async fn ac_p5_t6_review_blocks_what_is_not_ready() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(NEW, r#""fr":"Un instant.""#)).await?;
    let app = app(&pool)?;
    let (_, html) = get(&app, "/bot/review", &team.admin).await?;
    assert!(html.contains("À corriger avant la mise en ligne") && html.contains("/bot?flow=1#ouvrir-4"), "{html}");
    assert!(html.contains(r#"disabled aria-describedby="publish-why""#));
    assert!(html.contains("corrigez d’abord") && Seen::of(&html).is_err());
    // Un texte retiré n'est pas un texte modifié : seul le bloc 2 est à vérifier.
    assert_eq!(html.matches("modifié, mais pas dans ces langues").count(), 1, "{html}");
    // Servi en français seulement, ce texte ne manque plus ; retirer une langue demande l'accord d'une autre personne.
    let (_, html) = get(&app, "/bot/review?lang=fr&lang=xx", &team.admin).await?;
    assert!(!html.contains("À corriger avant la mise en ligne"));
    assert!(html.contains("une langue servie est ajoutée ou retirée"));
    assert!(html.contains("Donner votre accord") && Seen::of(&html).is_err());
    assert!(
        html.contains(r#"data-next="/bot/review?lang=fr&#38;approved="#),
        "la même page, avec ses langues : {html}"
    );
    assert!(html.contains(r#"value="fr" checked>"#) && html.contains(r#"value="ar">"#));
    Ok(())
}

#[tokio::test]
async fn ac_p5_t6_risky_change_needs_second_person() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(NEW, SAID)).await?;
    let app = app(&pool)?;
    let seen = Seen::of(&get(&app, "/bot/review", &team.admin).await?.1)?;
    // La réponse citée devient « procédure officielle » après la lecture.
    sqlx::query("UPDATE responses SET official = true").execute(&pool).await?;
    let (_, html) = get(&app, "/bot/review", &team.admin).await?;
    assert!(html.contains("Accord d’une deuxième personne") && html.contains("procédure officielle"), "{html}");
    assert!(Seen::of(&html).is_err(), "rien à mettre en ligne sans l'accord");
    // Une demande directe ne passe pas non plus.
    let digest = {
        let mut conn = pool.acquire().await?;
        let langs = [domain::Locale::parse("fr")?, domain::Locale::parse("ar")?];
        store::bot_review::review(&mut conn, &langs, &domain::response::AllowedLinks::default()).await?.digest
    };
    let seen = Seen { content: digest.ok_or("pas d'empreinte")?.to_hex(), ..seen };
    sign(&pool, &team.admin, seen.purpose()?).await?;
    assert_eq!(post(&app, PATH, &team.admin, &seen.body(1, "Question."), true).await?, refused("approval"));
    assert_eq!(live(&pool).await?.0, Some(2));
    Ok(())
}

#[tokio::test]
async fn ac_p5_t6_review_rights() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(NEW, SAID)).await?;
    let app = app(&pool)?;
    let viewer = who(&pool, "lecteur", "viewer", None).await?;
    let publisher = who(&pool, "editrice", "agent", Some("bot_publish")).await?;
    // Mettre en ligne exige aussi le droit de modifier (D11, D10).
    sqlx::query(
        "INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at) VALUES ($1::uuid, 'bot_edit', $2::uuid, to_timestamp(0))",
    )
    .bind(&publisher.id)
    .bind(&team.admin.id)
    .execute(&pool)
    .await?;
    assert_eq!(get(&app, "/bot/review", &viewer).await?.0, StatusCode::NOT_FOUND);
    assert!(Seen::of(&get(&app, "/bot/review", &publisher).await?.1).is_ok());
    let (status, html) = get(&app, "/bot/review", &team.editor).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Vous pouvez relire.") && Seen::of(&html).is_err());
    let seen = Seen::of(&get(&app, "/bot/review", &team.admin).await?.1)?;
    for who in [&viewer, &team.agent, &team.editor] {
        let got = post(&app, PATH, who, &seen.body(1, "Question."), true).await?;
        assert_eq!(got.0, StatusCode::FORBIDDEN);
    }
    Ok(())
}

#[tokio::test]
async fn ac_p5_t6_review_nothing_to_publish() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(OLD, SAID)).await?;
    let app = app(&pool)?;
    let (_, html) = get(&app, "/bot/review", &team.admin).await?;
    assert!(html.contains("Rien ne change") || html.contains("aucune différence"), "{html}");
    assert!(Seen::of(&html).is_err() && !html.contains("publish-why"));
    sqlx::query("DELETE FROM bot_draft").execute(&pool).await?;
    let (_, html) = get(&app, "/bot/review", &team.admin).await?;
    assert!(html.contains("Rien n’est en préparation"));
    Ok(())
}

/// Jamais mis en ligne : la page donne la commande du serveur, pas un bouton.
#[tokio::test]
async fn ac_p5_t6_review_gives_the_first_version_command() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup_first(&pool, &plan(NEW, SAID)).await?;
    let app = app(&pool)?;
    let command = |html: &str| -> R<(String, String)> {
        let after = html.split("app bot-first-version --languages ").nth(1).ok_or("pas de commande")?;
        let (langs, digest) = after.split('<').next().ok_or("?")?.split_once(" --digest ").ok_or("pas d'empreinte")?;
        Ok((langs.to_owned(), digest.to_owned()))
    };
    let (_, html) = get(&app, "/bot/review?lang=ar&lang=fr", &team.editor).await?;
    let (langs, digest) = command(&html)?;
    assert_eq!(langs, "fr,ar");
    assert!(Seen::of(&html).is_err() && !html.contains("Accord d’une deuxième personne"));
    assert!(!html.contains("ne se lit plus") && !html.contains("Rien ne change"), "{html}");
    // L'empreinte affichée est celle que la commande accepte.
    let mut conn = pool.acquire().await?;
    let langs = [domain::Locale::parse("fr")?, domain::Locale::parse("ar")?];
    let (digest, allowed) = (ContentDigest::parse_hex(&digest)?, domain::response::AllowedLinks::default());
    let now = Timestamp::from_unix_micros(NOW)?;
    assert_eq!(store::bot_review::first_version(&mut conn, &langs, &digest, &allowed, now).await?, 1);
    Ok(())
}

/// Plusieurs parcours et plusieurs textes changés dans un bloc : chaque oubli est nommé à sa place, dans les langues servies
/// seulement ; un texte anglais, que personne ne verra, est montré comme tel.
#[tokio::test]
async fn ac_p5_t6_review_names_each_forgotten_translation() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let other = r#""flows":[{"id":2,"name":"Prières","kind":"main","trigger":{"channels":[],"paths":["/horaires"],"locales":[]},"blocks":[
        {"id":11,"type":"start","next":12},{"id":12,"type":"message","text":{"fr":"Bonjour.","ar":"أهلا."},"next":13},{"id":13,"type":"team"}]},"#;
    let two = |plan: String| plan.replace(r#""flows":["#, other);
    let before = two(plan(OLD, SAID));
    let team = setup_first(
        &pool,
        &before
            .replace("Bonjour.", "Bienvenue.")
            .replace(r#""fr":"Quel souci ?","ar":"ما المشكلة؟""#, r#""fr":"Quel besoin ?","ar":"ما حاجتكم؟""#)
            .replace(r#""fr":"Accès""#, r#""fr":"Mon accès""#)
            .replace(r#""ar":"لحظة.""#, r#""ar":"لحظة.","en":"One moment.""#),
    )
    .await?;
    version(&pool, 2, &team.agent.id, &kept(&before.replace(r#""ar":"لحظة.""#, r#""ar":"لحظة.","en":"Wait.""#)))
        .await?;
    let (_, html) = get(&app(&pool)?, "/bot/review", &team.admin).await?;
    let check = html
        .split("À vérifier</h2>")
        .nth(1)
        .ok_or_else(|| format!("rien à vérifier : {html}"))?
        .split("<h2>")
        .next()
        .ok_or("?")?;
    assert_eq!(check.matches("modifié, mais pas dans ces langues : Arabe").count(), 2, "{check}");
    assert!(check.contains("/bot?flow=1#ouvrir-2") && check.contains("/bot?flow=2#ouvrir-12"), "{check}");
    assert!(!check.contains("ouvrir-4"), "l'anglais n'est pas servi : {check}");
    assert!(html.contains("Texte, non montré aux visiteurs (Anglais)"), "{html}");
    Ok(())
}

/// Une réponse que le bot ne cite plus garde son titre ; une traduction en retard mène à sa réponse.
#[tokio::test]
async fn ac_p5_t6_review_names_library_answers() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(NEW, SAID)).await?;
    let app = app(&pool)?;
    text(&pool, &team.admin.id, "fr", 2, "Réinitialisez votre accès.").await?;
    let (_, html) = get(&app, "/bot/review", &team.admin).await?;
    let check = html
        .split("À vérifier</h2>")
        .nth(1)
        .ok_or_else(|| format!("rien à vérifier : {html}"))?
        .split("<h2>")
        .next()
        .ok_or("?")?;
    assert!(check.contains(ANSWER) && check.contains("Accès perdu"), "{check}");
    let without = plan(NEW, SAID)
        .replace(&format!(r#"{{"id":3,"type":"answer","response":"{ANSWER}"}}"#), r#"{"id":3,"type":"team"}"#);
    draft(&pool, &team.editor.id, &without).await?;
    let (_, html) = get(&app, "/bot/review", &team.admin).await?;
    assert!(html.contains("retiré") && html.contains("Accès perdu"), "{html}");
    Ok(())
}

/// Une version en ligne ou un texte cité qui ne se lit plus est dit, jamais pris pour « rien ne change » ni pour un retrait.
#[tokio::test]
async fn ac_p5_t6_review_says_what_it_cannot_read() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(OLD, SAID)).await?;
    let app = app(&pool)?;
    sqlx::query("UPDATE response_revisions SET body = E'\\x01'").execute(&pool).await?;
    let (_, html) = get(&app, "/bot/review", &team.admin).await?;
    assert!(html.contains("ne peut être ni relu ni mis en ligne") && Seen::of(&html).is_err());
    assert!(!html.contains("Rien ne change") && !html.contains(">retiré<"), "{html}");
    sqlx::query("UPDATE response_revisions SET body = 'Réinitialisez.'").execute(&pool).await?;
    version(&pool, 3, &team.agent.id, "abîmé").await?;
    let (_, html) = get(&app, "/bot/review", &team.admin).await?;
    assert!(html.contains("La version d’avant ne se lit plus"), "{html}");
    assert!(html.contains("tout compte comme nouveau") && !html.contains("Rien ne change"));
    Ok(())
}

/// À deux, chacun depuis la page : l'une donne son accord, l'autre met en ligne ; la version garde les deux noms.
#[tokio::test]
async fn ac_p5_t6_one_approves_another_publishes() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(NEW, SAID)).await?;
    let second = who(&pool, "relecture", "admin", None).await?;
    let app = app(&pool)?;
    sqlx::query("UPDATE responses SET official = true").execute(&pool).await?;
    let (_, html) = get(&app, "/bot/review", &second).await?;
    assert!(html.contains(r#"data-purpose="bot_approve""#) && html.contains(r#"action="/bot/approve""#), "{html}");
    let content = ContentDigest::parse_hex(&field(&html, "content")?)?;
    let body = format!(r#"{{"op":"x","live":"2","content":"{}"}}"#, content.to_hex());
    let approve = "/bot/approve";
    assert_eq!(post(&app, approve, &second, &body, false).await?.0, StatusCode::UNAUTHORIZED);
    // La clé d'une mise en ligne ne donne pas un accord ; un éditeur sans D11 non plus.
    sign(&pool, &second, ReauthPurpose::BotPublish(content)).await?;
    assert_eq!(post(&app, approve, &second, &body, true).await?.0, StatusCode::UNAUTHORIZED);
    sign(&pool, &team.editor, ReauthPurpose::BotApprove(content)).await?;
    assert_eq!(post(&app, approve, &team.editor, &body, true).await?.0, StatusCode::FORBIDDEN);
    let wrong = post(&app, approve, &second, r#"{"live":"2","content":"zz"}"#, true).await?;
    assert_eq!(wrong.0, StatusCode::UNPROCESSABLE_ENTITY);
    sign(&pool, &second, ReauthPurpose::BotApprove(content)).await?;
    assert_eq!(post(&app, approve, &second, &body, true).await?, DONE);
    assert_eq!(live(&pool).await?.0, Some(2), "un accord ne met rien en ligne");

    // L'accord donné pour une différence avec une autre version en ligne n'est pas gardé.
    sign(&pool, &second, ReauthPurpose::BotApprove(content)).await?;
    let old = body.replace(r#""live":"2""#, r#""live":"1""#);
    assert_eq!(post(&app, approve, &second, &old, true).await?, (StatusCode::CONFLICT, None));

    let (_, mine) = get(&app, "/bot/review?approved=1", &second).await?;
    assert!(mine.contains("C’est fait : votre accord est donné."), "{mine}");
    let (_, mine) = get(&app, "/bot/review", &second).await?;
    assert!(!mine.contains("C’est fait"));
    assert!(mine.contains("Vous avez donné votre accord") && mine.contains("peut maintenant le faire"), "{mine}");
    assert!(field(&mine, "content").is_err(), "plus rien à signer");
    let (_, html) = get(&app, "/bot/review", &team.admin).await?;
    assert!(html.contains("Accord donné par <b><bdi>Aïcha &#60;relecture&#62;</bdi></b>"), "{html}");
    let seen = Seen::of(&html)?;
    assert_eq!(seen.content, content.to_hex());
    sign(&pool, &team.admin, seen.purpose()?).await?;
    assert_eq!(post(&app, PATH, &team.admin, &seen.body(1, "Procédure."), true).await?, DONE);
    let approver: Option<String> =
        sqlx::query_scalar("SELECT approver_id::text FROM bot_versions WHERE number = 3").fetch_one(&pool).await?;
    assert_eq!(approver, Some(second.id));
    Ok(())
}

/// L'accord d'une personne qu'on a soi-même invitée se montre, avec la raison pour laquelle il ne compte pas.
#[tokio::test]
async fn ac_p5_t6_approval_of_ones_own_guest_is_explained() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(NEW, SAID)).await?;
    let guest = who(&pool, "relecture", "admin", None).await?;
    let app = app(&pool)?;
    sqlx::query("UPDATE responses SET official = true").execute(&pool).await?;
    let content = ContentDigest::parse_hex(&field(&get(&app, "/bot/review", &guest).await?.1, "content")?)?;
    sign(&pool, &guest, ReauthPurpose::BotApprove(content)).await?;
    let body = format!(r#"{{"live":"2","content":"{}"}}"#, content.to_hex());
    assert_eq!(post(&app, "/bot/approve", &guest, &body, true).await?, DONE);
    sqlx::query("INSERT INTO agent_sponsors (agent_id, sponsor_id) VALUES ($1::uuid, $2::uuid)")
        .bind(&guest.id)
        .bind(&team.admin.id)
        .execute(&pool)
        .await?;
    let (_, html) = get(&app, "/bot/review", &team.admin).await?;
    assert!(html.contains("Il ne compte pas pour vous") && Seen::of(&html).is_err(), "{html}");
    Ok(())
}

/// Le réglage du serveur : `never`, une personne suffit même pour un changement à risque ; `always`, il en faut deux pour tout.
#[tokio::test]
async fn ac_p5_t6_second_person_setting_reaches_the_page() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(NEW, SAID)).await?;
    let always = app_with(&pool, SecondPersonPolicy::Always)?;
    let (_, html) = get(&always, "/bot/review", &team.admin).await?;
    assert!(html.contains("toute mise en ligne le demande sur ce site") && Seen::of(&html).is_err(), "{html}");
    let plain = Seen::of(&get(&app(&pool)?, "/bot/review", &team.admin).await?.1)?;
    sign(&pool, &team.admin, plain.purpose()?).await?;
    assert_eq!(post(&always, PATH, &team.admin, &plain.body(1, "Question."), true).await?, refused("approval"));
    sqlx::query("UPDATE responses SET official = true").execute(&pool).await?;
    let never = app_with(&pool, SecondPersonPolicy::Never)?;
    let (_, html) = get(&never, "/bot/review", &team.admin).await?;
    assert!(!html.contains("Accord d’une deuxième personne"), "{html}");
    let seen = Seen::of(&html)?;
    sign(&pool, &team.admin, seen.purpose()?).await?;
    assert_eq!(post(&never, PATH, &team.admin, &seen.body(2, "Procédure."), true).await?, DONE);
    Ok(())
}

/// P5-T17 : le choix enregistré à l'écran l'emporte sur celui du serveur, sur la relecture et sur le retour.
/// `risky_agents` : l'administrateur publie seul, l'agent qui a le droit de publier demande un accord.
#[tokio::test]
async fn ac_p5_t17_saved_choice_reaches_the_pages() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(NEW, SAID)).await?;
    let lead = who(&pool, "responsable", "agent", Some("bot_edit")).await?;
    let publish = "INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at)
                   VALUES ($1::uuid, 'bot_publish', $2::uuid, to_timestamp(0))";
    sqlx::query(publish).bind(&lead.id).bind(&team.admin.id).execute(&pool).await?;
    sqlx::query("UPDATE responses SET official = true").execute(&pool).await?;
    let save = async |second: &str| {
        let set = "UPDATE service_settings SET bot_version = 1, bot_lockout_hours = 24, bot_second_person = $1";
        sqlx::query(set).bind(second).execute(&pool).await
    };
    save("risky_agents").await?;
    let app = app_with(&pool, SecondPersonPolicy::Always)?;
    let (_, html) = get(&app, "/bot/review", &lead).await?;
    assert!(html.contains("Accord d’une deuxième personne") && Seen::of(&html).is_err(), "{html}");
    let (_, html) = get(&app, "/bot/review", &team.admin).await?;
    assert!(!html.contains("Accord d’une deuxième personne"), "{html}");
    let seen = Seen::of(&html)?;
    sign(&pool, &lead, seen.purpose()?).await?;
    assert_eq!(post(&app, PATH, &lead, &seen.body(1, "Procédure."), true).await?, refused("approval"));
    sign(&pool, &team.admin, seen.purpose()?).await?;
    assert_eq!(post(&app, PATH, &team.admin, &seen.body(2, "Procédure."), true).await?, DONE);
    save("always").await?;
    let (_, html) = get(&app_with(&pool, SecondPersonPolicy::Never)?, "/bot/history/2/back", &team.admin).await?;
    assert!(html.contains("toute mise en ligne le demande sur ce site"), "{html}");
    Ok(())
}

const BACK: &str = "/bot/rollback";

/// Version 2 (`OLD`), puis version 3 (`NEW`) en ligne.
async fn two_versions(pool: &PgPool) -> R<Team> {
    let team = setup(pool, &plan(NEW, SAID)).await?;
    version(pool, 3, &team.agent.id, &kept(&plan(NEW, SAID))).await?;
    Ok(team)
}

fn back(html: &str, op: u8, note: &str) -> R<(String, ContentDigest)> {
    let (target, live, content) = (field(html, "target")?, field(html, "live")?, field(html, "content")?);
    let op = format!("0193b5f0-0000-7000-8000-0000000000{op:02x}");
    let body = format!(r#"{{"op":"{op}","target":"{target}","live":"{live}","content":"{content}","note":"{note}"}}"#);
    Ok((body, ContentDigest::parse_hex(&content)?))
}

/// La page dit ce que les visiteurs verraient de différent, laisse la version par défaut, et remet l'ancienne avec la clé.
#[tokio::test]
async fn ac_p5_t6_returns_to_the_previous_version() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = two_versions(&pool).await?;
    let app = app(&pool)?;
    let (_, list) = get(&app, "/bot/history", &team.admin).await?;
    assert!(list.contains(r#"href="/bot/history/2/back""#) && list.contains("Revenir à la version 2…"), "{list}");
    let (status, html) = get(&app, "/bot/history/2/back", &team.admin).await?;
    assert_eq!(status, StatusCode::OK);
    for said in ["Comparé à la version 3.", "Quel souci ?", "Laisser la version 3", "Retour à la version 2."] {
        assert!(html.contains(said), "{said} : {html}");
    }
    assert!(html.contains("Quel &#60;b&#62;besoin&#60;/b&#62; ?") && !html.contains("<b>besoin"));
    assert!(html.contains(r#"data-purpose="bot_rollback""#) && !html.contains("Accord d’une deuxième personne"));
    // Le geste par défaut ne change rien ; revenir n'est pas le bouton plein.
    assert!(html.contains(r#"<a class="button" href="/bot/history">"#) && !html.contains(r#"<button class="btn""#));

    let (body, content) = back(&html, 1, "Retour.")?;
    assert_eq!(post(&app, BACK, &team.admin, &body, false).await?.0, StatusCode::UNAUTHORIZED);
    // La clé d'une mise en ligne du même contenu ne vaut pas pour un retour.
    sign(&pool, &team.admin, ReauthPurpose::BotPublish(content)).await?;
    assert_eq!(post(&app, BACK, &team.admin, &body, true).await?.0, StatusCode::UNAUTHORIZED);
    sign(&pool, &team.admin, ReauthPurpose::BotRollback(content)).await?;
    for (bad, why) in [("", Some("note".to_owned())), ("Voir test@example.org", Some("note".to_owned()))] {
        let (body, _) = back(&html, 1, bad)?;
        assert_eq!(post(&app, BACK, &team.admin, &body, true).await?, (StatusCode::UNPROCESSABLE_ENTITY, why));
    }
    for bad in [body.replace(r#""target":"2""#, r#""target":"x""#), body.replace(&content.to_hex(), "zz")] {
        assert_eq!(post(&app, BACK, &team.admin, &bad, true).await?, (StatusCode::UNPROCESSABLE_ENTITY, None));
    }
    assert_eq!(live(&pool).await?.0, Some(3));
    assert_eq!(post(&app, BACK, &team.admin, &body, true).await?, DONE);
    assert_eq!(live(&pool).await?, (Some(4), 3, "stopped".into()));
    let (origin, note): (String, String) =
        sqlx::query_as("SELECT origin, note FROM bot_versions WHERE number = 4").fetch_one(&pool).await?;
    assert_eq!((origin.as_str(), note.as_str()), ("rollback", "Retour."));
    // Refaite avec une autre opération, la page est périmée : la version en ligne n'est plus celle montrée.
    let (body, _) = back(&html, 2, "Retour.")?;
    sign(&pool, &team.admin, ReauthPurpose::BotRollback(content)).await?;
    assert_eq!(post(&app, BACK, &team.admin, &body, true).await?, (StatusCode::CONFLICT, None));
    Ok(())
}

/// Qui suit le bot lit la page ; seul D11 agit. Rien à remettre : 404, ou aucun lien.
#[tokio::test]
async fn ac_p5_t6_return_rights_and_targets() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = two_versions(&pool).await?;
    let app = app(&pool)?;
    let viewer = who(&pool, "lecture", "viewer", None).await?;
    let path = "/bot/history/2/back";
    let (_, html) = get(&app, path, &team.admin).await?;
    let (body, _) = back(&html, 1, "Retour.")?;
    let (status, read) = get(&app, path, &team.editor).await?;
    assert!(status == StatusCode::OK && read.contains("Vous pouvez relire.") && field(&read, "content").is_err());
    assert_eq!(post(&app, BACK, &team.editor, &body, true).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(get(&app, path, &viewer).await?.0, StatusCode::NOT_FOUND);
    for none in ["1", "3", "4", "x"] {
        assert_eq!(
            get(&app, &format!("/bot/history/{none}/back"), &team.admin).await?.0,
            StatusCode::NOT_FOUND,
            "{none}"
        );
    }
    let offered = async |page: &str, who: &Who| -> R<bool> { Ok(get(&app, page, who).await?.1.contains("/2/back")) };
    for page in ["/bot/history", "/bot/history/2"] {
        assert!(offered(page, &team.admin).await? && !offered(page, &team.editor).await?, "{page}");
    }
    assert!(!get(&app, "/bot/history/3", &team.admin).await?.1.contains("/back"), "la version en ligne");
    assert!(!offered("/bot/history?before=3", &team.admin).await?, "seulement en tête");
    // Caviardée : plus rien à remettre.
    sqlx::raw_sql("ALTER TABLE bot_versions DISABLE TRIGGER USER; UPDATE bot_versions SET texts = '', note = '', redacted_at = now() WHERE number = 2")
        .execute(&pool)
        .await?;
    assert_eq!(get(&app, path, &team.admin).await?.0, StatusCode::NOT_FOUND);
    for page in ["/bot/history", "/bot/history/2"] {
        assert!(!offered(page, &team.admin).await?, "{page}");
    }
    Ok(())
}

/// Plus loin que la version d'avant : l'accord d'une autre personne, donné sur la même page.
#[tokio::test]
async fn ac_p5_t6_older_version_needs_a_second_person() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = two_versions(&pool).await?;
    version(&pool, 4, &team.agent.id, &kept(&plan(("Autre ?", "غيره؟"), SAID))).await?;
    let second = who(&pool, "relecture", "admin", None).await?;
    let app = app(&pool)?;
    let path = "/bot/history/2/back";
    let (_, html) = get(&app, path, &second).await?;
    assert!(
        html.contains("cette version n’est pas celle juste avant") && html.contains(r#"data-purpose="bot_approve""#)
    );
    assert!(html.contains(r#"data-next="/bot/history/2/back?approved="#), "{html}");
    let content = ContentDigest::parse_hex(&field(&html, "content")?)?;
    sign(&pool, &second, ReauthPurpose::BotApprove(content)).await?;
    let approval = format!(r#"{{"live":"4","content":"{}"}}"#, content.to_hex());
    assert_eq!(post(&app, "/bot/approve", &second, &approval, true).await?, DONE);
    let (_, mine) = get(&app, &format!("{path}?approved=1"), &second).await?;
    assert!(mine.contains("Vous avez donné votre accord") && mine.contains("C’est fait : votre accord est donné."));
    // Une autre version a pu passer pendant la signature : la page le dit au lieu de redemander sans raison.
    let (_, late) = get(&app, "/bot/history/3/back?approved=1", &second).await?;
    assert!(!late.contains("votre accord"), "la version d'avant n'en demande pas : {late}");
    let (_, html) = get(&app, path, &team.admin).await?;
    assert!(html.contains("Accord donné par"), "{html}");
    let (body, _) = back(&html, 1, "Retour.")?;
    sign(&pool, &team.admin, ReauthPurpose::BotRollback(content)).await?;
    assert_eq!(post(&app, BACK, &team.admin, &body, true).await?, DONE);
    assert_eq!(live(&pool).await?.0, Some(5));
    // `always` : même la version d'avant.
    let (_, html) = get(&app_with(&pool, SecondPersonPolicy::Always)?, "/bot/history/4/back", &team.admin).await?;
    assert!(html.contains("toute mise en ligne le demande sur ce site"), "{html}");
    Ok(())
}

/// Un contenu qui ne peut pas revenir le dit avant la clé : lien retiré de la liste, ligne réécrite, ou rien de changé.
#[tokio::test]
async fn ac_p5_t6_return_impossible_is_said_first() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(NEW, SAID)).await?;
    let linked = kept(&plan(OLD, SAID)).replace("Réinitialisez.", "Voir [l'aide](https://help.example.org/a).");
    version(&pool, 3, &team.agent.id, &linked).await?;
    version(&pool, 4, &team.agent.id, &kept(&plan(OLD, SAID))).await?;
    let app = app(&pool)?;
    let (_, html) = get(&app, "/bot/history/3/back", &team.admin).await?;
    assert!(html.contains("n’est plus dans la liste autorisée") && field(&html, "content").is_err(), "{html}");
    let (_, html) = get(&app, "/bot/history/2/back", &team.admin).await?;
    assert!(html.contains("Rien ne change pour les visiteurs.") && field(&html, "content").is_err(), "{html}");
    sqlx::raw_sql("ALTER TABLE bot_versions DISABLE TRIGGER USER; UPDATE bot_versions SET note = 'x' WHERE number = 3")
        .execute(&pool)
        .await?;
    let (_, html) = get(&app, "/bot/history/3/back", &team.admin).await?;
    assert!(html.contains("ou a été modifiée hors de l’outil") && field(&html, "content").is_err(), "{html}");
    assert!(!get(&app, "/bot/history", &team.admin).await?.1.contains("/3/back"));
    Ok(())
}

/// Un formulaire de la page de relecture, sans clé : statut, adresse suivante et page rendue.
async fn form(app: &Router, path: &str, who: &Who, body: &str) -> R<(StatusCode, Option<String>, String)> {
    let res =
        app.clone().oneshot(Request::get("/login").header(header::COOKIE, &who.cookie).body(Body::empty())?).await?;
    let cookie = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let csrf = html.split(r#"<meta name="csrf-token" content=""#).nth(1).and_then(|s| s.split('"').next());
    let req = Request::post(path)
        .header(header::COOKIE, format!("{cookie}; {}", who.cookie))
        .header("HX-CSRF", csrf.ok_or("pas de jeton")?)
        .header("HX-Request", "true")
        .header(header::ORIGIN, ORIGIN)
        .header(header::ACCEPT_LANGUAGE, "fr")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
    let res = app.clone().oneshot(req.body(Body::from(body.to_owned()))?).await?;
    let next = res.headers().get("HX-Redirect").map(|to| to.to_str().map(str::to_owned)).transpose()?;
    let status = res.status();
    Ok((status, next, String::from_utf8(to_bytes(res.into_body(), 1 << 23).await?.to_vec())?))
}

/// La version 3 change une question et le texte de la réponse ; le retour à la version 2 écarte les deux.
async fn returned(pool: &PgPool) -> R<(Team, Router)> {
    let team = setup(pool, &plan(NEW, SAID)).await?;
    text(pool, &team.admin.id, "fr", 2, "Réinitialisez tout.").await?;
    let texts = kept(&plan(NEW, SAID)).replace("Réinitialisez.", "Réinitialisez tout.");
    version(pool, 3, &team.agent.id, &texts).await?;
    let app = app(pool)?;
    let (body, content) = back(&get(&app, "/bot/history/2/back", &team.admin).await?.1, 1, "Retour.")?;
    sign(pool, &team.admin, ReauthPurpose::BotRollback(content)).await?;
    assert_eq!(post(&app, BACK, &team.admin, &body, true).await?, DONE);
    Ok((team, app))
}

async fn mark(pool: &PgPool, change: &str) -> R<i64> {
    Ok(sqlx::query_scalar("SELECT id FROM bot_discarded WHERE change = $1").bind(change).fetch_one(pool).await?)
}

/// Des changements écartés attendent, et la version en ligne ne se lit plus : l'éditeur s'ouvre et dit n'avoir pas vérifié.
#[tokio::test]
async fn ac_p5_t18_unreadable_online_version_is_said_unchecked() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (team, app) = returned(&pool).await?;
    let sql = "ALTER TABLE bot_versions DISABLE TRIGGER USER;
        UPDATE bot_versions SET texts = '{}' WHERE number = (SELECT version FROM bot_live WHERE id = 1)";
    sqlx::raw_sql(sql).execute(&pool).await?;
    for page in ["/bot", "/bot?layer=changes"] {
        let (status, html) = get(&app, page, &team.admin).await?;
        assert_eq!(status, StatusCode::OK, "{page} : {html}");
        assert!(
            html.contains("Les erreurs n’ont pas pu être cherchées") && !html.contains("Rien à corriger"),
            "{html}"
        );
    }
    Ok(())
}

/// Après un retour, la page liste ce qu'il a écarté et ne se signe pas ; chacun se reprend ou se garde, puis tout repart.
#[tokio::test]
async fn ac_p5_t6_discarded_changes_are_settled_on_the_page() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (team, app) = returned(&pool).await?;
    let (_, html) = get(&app, "/bot/review", &team.admin).await?;
    for said in ["Changements écartés", "texte (Français)", "texte de la réponse (Français)", "Pas encore possible"]
    {
        assert!(html.contains(said), "{said} : {html}");
    }
    assert!(Seen::of(&html).is_err(), "rien à signer avant d'avoir tranché");
    assert!(html.contains("tranchez d’abord"), "{html}");
    let (question, answer) = (mark(&pool, "text").await?, mark(&pool, "response").await?);
    // L'éditeur ne dit pas « Rien à corriger » tant que la mise en ligne les attend (P5-T18a).
    let (_, editor) = get(&app, "/bot", &team.admin).await?;
    assert!(editor.contains("Changements écartés à trancher : 2") && !editor.contains("Rien à corriger"), "{editor}");

    // Le texte de la réponse reprend celui de la version en ligne, dans la bibliothèque ; il faut la révision montrée.
    let revision = field(&html, "revision")?;
    let body = |seen: u32| format!("revision={revision}&seen={seen}&lang=fr&lang=ar");
    let path = format!("/bot/discarded/{answer}");
    let (status, next, _) = form(&app, &path, &team.editor, &body(1)).await?;
    let stale = "/bot/review?lang=fr&lang=ar&refused=aside-stale";
    assert_eq!((status, next.as_deref()), (StatusCode::OK, Some(stale)));
    let (_, html) = get(&app, stale, &team.editor).await?;
    assert!(html.contains("a été modifié depuis l’ouverture de la page") && html.contains("Relire et mettre en ligne"));
    let done = (StatusCode::OK, Some("/bot/review?lang=fr&lang=ar".to_owned()));
    let (status, next, _) = form(&app, &path, &team.editor, &body(2)).await?;
    assert_eq!((status, next), done);
    let text: String =
        sqlx::query_scalar("SELECT body FROM response_revisions WHERE lang = 'fr' ORDER BY revision DESC LIMIT 1")
            .fetch_one(&pool)
            .await?;
    assert_eq!(text, "Réinitialisez.");

    // La question se garde, avec la clé : la page montre seulement ce changement.
    let (_, html) = get(&app, "/bot/review?lang=fr", &team.admin).await?;
    assert!(
        !html.contains("texte de la réponse") && html.contains(&format!("/bot/discarded/{question}?lang=fr")),
        "{html}"
    );
    let (status, html) = get(&app, &format!("/bot/discarded/{question}?lang=fr"), &team.admin).await?;
    assert!(!html.contains("#ouvrir-"), "ici on tranche, sans lien vers le dessin : {html}");
    assert!(status == StatusCode::OK && html.contains(r#"data-purpose="bot_confirm""#), "{html}");
    assert!(html.contains("Quel souci ?") && !html.contains("Langues servies"), "seulement ce changement : {html}");
    assert!(html.contains(r#"data-next="/bot/review?lang=fr""#));
    let (kept, seen) = (field(&html, "mark")?, field(&html, "revision")?);
    let body = format!(r#"{{"op":"x","mark":"{kept}","revision":"{seen}"}}"#);
    assert_eq!(post(&app, "/bot/confirm", &team.admin, &body, false).await?.0, StatusCode::UNAUTHORIZED);
    let signed = ReauthPurpose::BotConfirm { mark: question, revision: seen.parse()? };
    sign(&pool, &team.admin, ReauthPurpose::BotConfirm { mark: question + 1, revision: seen.parse()? }).await?;
    assert_eq!(post(&app, "/bot/confirm", &team.admin, &body, true).await?.0, StatusCode::UNAUTHORIZED);
    sign(&pool, &team.admin, signed).await?;
    let bad = body.replace(&format!(r#""{kept}""#), r#""x""#);
    assert_eq!(post(&app, "/bot/confirm", &team.admin, &bad, true).await?.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(post(&app, "/bot/confirm", &team.admin, &body, true).await?, DONE);

    // Tout est tranché : la mise en ligne se signe, et part.
    let (_, html) = get(&app, "/bot/review", &team.admin).await?;
    assert!(!html.contains("Changements écartés"), "{html}");
    let seen = Seen::of(&html)?;
    sign(&pool, &team.admin, seen.purpose()?).await?;
    assert_eq!(post(&app, PATH, &team.admin, &seen.body(5, "De nouveau."), true).await?, DONE);
    assert_eq!(live(&pool).await?.0, Some(5));
    Ok(())
}

/// Reprendre un texte du bot le remet dans les changements en attente ; périmé ou déjà tranché, rien ne change.
#[tokio::test]
async fn ac_p5_t6_discarded_text_taken_back() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (team, app) = returned(&pool).await?;
    let question = mark(&pool, "text").await?;
    let path = format!("/bot/discarded/{question}");
    let revision: i64 = sqlx::query_scalar("SELECT revision FROM bot_draft").fetch_one(&pool).await?;
    let (_, next, _) = form(&app, &path, &team.editor, &format!("revision={}", revision - 1)).await?;
    assert_eq!(next.as_deref(), Some("/bot/review?refused=aside-stale"));
    assert_eq!(
        get(&app, "/bot/review?refused=approve-done", &team.editor).await?.1.matches(r#"role="alert""#).count(),
        0
    );
    assert_eq!(form(&app, &path, &team.agent, &format!("revision={revision}")).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(form(&app, "/bot/discarded/x", &team.editor, "revision=1").await?.0, StatusCode::NOT_FOUND);
    let (status, next, _) = form(&app, &path, &team.editor, &format!("revision={revision}&lang=fr")).await?;
    assert_eq!((status, next.as_deref()), (StatusCode::OK, Some("/bot/review?lang=fr")));
    let plan: String = sqlx::query_scalar("SELECT plan FROM bot_draft").fetch_one(&pool).await?;
    assert!(plan.contains("Quel souci ?"), "{plan}");
    // Plus rien à garder : retour à la relecture. Deux fois : dit, sans effet.
    assert_eq!(get(&app, &path, &team.admin).await?.0, StatusCode::SEE_OTHER);
    let (_, next, _) = form(&app, &path, &team.editor, &format!("revision={}", revision + 1)).await?;
    assert_eq!(next.as_deref(), Some("/bot/review?refused=aside-first"));
    // Qui modifie sans mettre en ligne reprend, sans pouvoir garder.
    let (_, html) = get(&app, "/bot/review", &team.editor).await?;
    assert!(html.contains("Reprendre le contenu en place") && !html.contains("Garder ce changement"), "{html}");
    let (_, html) = get(&app, "/bot/review", &team.agent).await?;
    assert!(html.contains("Changements écartés") && !html.contains("Reprendre le contenu en place"), "{html}");
    assert!(html.contains("Vous pouvez relire.") && !html.contains("tranchez d’abord"), "{html}");
    for who in [&team.editor, &team.agent] {
        assert_eq!(get(&app, &path, who).await?.0, StatusCode::NOT_FOUND);
        assert_eq!(
            post(&app, "/bot/confirm", who, r#"{"mark":"1","revision":"1"}"#, true).await?.0,
            StatusCode::FORBIDDEN
        );
    }
    Ok(())
}

/// « Annuler ce changement », ligne par ligne : la page se relit sans lui, et rien d'autre ne bouge.
#[tokio::test]
async fn ac_p5_t6_one_change_undone_from_the_page() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let said = SAID.replace("Un instant.", "Un petit instant.");
    let team = setup(&pool, &plan(NEW, &said)).await?;
    let app = app(&pool)?;
    let (_, html) = get(&app, "/bot/review?lang=fr", &team.editor).await?;
    assert_eq!(html.matches("Annuler ce changement").count(), 2, "{html}");
    let action = |html: &str, part: &str| -> R<String> {
        let from = format!(r#"hx-post="/bot/changes/{part}?"#);
        let (_, rest) = html.split_once(&from).ok_or("pas de bouton")?;
        let (query, _) = rest.split_once('"').ok_or("pas de fin")?;
        Ok(format!("/bot/changes/{part}?{}", query.replace("&#38;", "&").replace("&amp;", "&")))
    };
    let (second, fourth) = (action(&html, "block-2")?, action(&html, "block-4")?);
    // Qui relit sans modifier n'a pas le bouton, ni le geste.
    let (_, html) = get(&app, "/bot/review", &team.agent).await?;
    assert!(html.contains("besoin") && !html.contains("Annuler ce changement"), "{html}");
    assert_eq!(form(&app, &second, &team.agent, "").await?.0, StatusCode::NOT_FOUND);
    for bad in ["/bot/changes/block-2", "/bot/changes/block-2?live=2", "/bot/changes/response-2?revision=1&live=2"] {
        assert_eq!(form(&app, bad, &team.editor, "").await?.0, StatusCode::NOT_FOUND, "{bad}");
    }

    let done = "/bot/review?lang=fr&taken=1";
    let (status, next, _) = form(&app, &second, &team.editor, "").await?;
    assert_eq!((status, next.as_deref()), (StatusCode::OK, Some(done)));
    let (_, html) = get(&app, done, &team.editor).await?;
    assert!(html.contains("le changement est annulé") && !html.contains("besoin"), "{html}");
    assert!(html.contains("Un petit instant.") && html.contains("/bot/changes/block-4?"), "{html}");
    // La page d'avant est périmée : dit, sans effet, et jamais avec « C'est fait ».
    let (_, next, _) = form(&app, &fourth, &team.editor, "").await?;
    let stale = "/bot/review?lang=fr&refused=aside-stale";
    assert_eq!(next.as_deref(), Some(stale));
    let (_, html) = get(&app, &format!("{stale}&taken=1"), &team.editor).await?;
    assert!(html.contains("a été modifié depuis") && !html.contains("le changement est annulé"), "{html}");
    // Rien à annuler dans ce bloc.
    let none = action(&html, "block-4")?.replace("block-4", "block-3");
    let (_, next, _) = form(&app, &none, &team.editor, "").await?;
    assert_eq!(next.as_deref(), Some("/bot/review?lang=fr&refused=take-first"));
    assert!(get(&app, next.as_deref().ok_or("")?, &team.editor).await?.1.contains("dépend d’un autre"));
    let (_, next, _) = form(&app, &action(&html, "block-4")?, &team.editor, "").await?;
    assert_eq!(next.as_deref(), Some(done));
    let (_, html) = get(&app, "/bot/review", &team.editor).await?;
    assert!(!html.contains("Annuler ce changement") && !html.contains("instant"), "{html}");
    // Une panne est une panne.
    sqlx::query("ALTER TABLE bot_draft RENAME TO ailleurs").execute(&pool).await?;
    assert_eq!(form(&app, &second, &team.editor, "").await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}

/// Annuler le changement qu'un retour a écarté le tranche aussi : la page qui le garde n'a pas ce bouton, et plus rien ne bloque.
#[tokio::test]
async fn ac_p5_t6_undoing_a_change_settles_what_was_set_aside() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (team, app) = returned(&pool).await?;
    let question = mark(&pool, "text").await?;
    let (_, html) = get(&app, &format!("/bot/discarded/{question}"), &team.admin).await?;
    assert!(html.contains("Quel souci ?") && !html.contains("Annuler ce changement"), "{html}");
    let (_, html) = get(&app, "/bot/review", &team.admin).await?;
    assert!(html.contains(&format!("/bot/discarded/{question}")) && html.contains("Annuler ce changement"), "{html}");
    let revision = field(&html, "revision")?;
    let path = format!("/bot/changes/block-2?revision={revision}&live=4");
    assert_eq!(form(&app, &path, &team.admin, "").await?.1.as_deref(), Some("/bot/review?taken=1"));
    let (_, html) = get(&app, "/bot/review?taken=1", &team.admin).await?;
    assert!(
        html.contains("le changement est annulé.") && !html.contains(&format!("/bot/discarded/{question}")),
        "{html}"
    );
    Ok(())
}

/// Le geste laisse un texte à corriger : la page le dit au lieu de laisser croire que tout est prêt.
#[tokio::test]
async fn ac_p5_t6_undone_change_with_something_left_to_correct() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(NEW, r#""fr":"Un instant.""#)).await?;
    let app = app(&pool)?;
    let (_, next, _) = form(&app, "/bot/changes/block-2?revision=4&live=2", &team.editor, "").await?;
    let next = next.ok_or("refusé")?;
    assert_eq!(next, "/bot/review?taken=1");
    assert!(get(&app, &next, &team.editor).await?.1.contains("Il reste quelque chose à corriger"));
    Ok(())
}

/// Un parcours renommé s'annule ; ce qui se règle ailleurs (langue, texte d'une réponse) et l'ordre des blocs n'ont pas de bouton.
#[tokio::test]
async fn ac_p5_t6_only_what_a_gesture_undoes_has_the_button() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(OLD, SAID).replace("Accueil", "Bienvenue")).await?;
    text(&pool, &team.admin.id, "fr", 2, "Autrement.").await?;
    let app = app(&pool)?;
    let (_, html) = get(&app, "/bot/review?lang=fr", &team.editor).await?;
    assert!(html.contains("Bienvenue") && html.contains("Autrement.") && html.contains("Langues servies"), "{html}");
    assert_eq!(html.matches("Annuler ce changement").count(), 1, "{html}");
    assert!(html.contains("/bot/changes/flow-1?"), "{html}");
    let (first, last) = (r#"{"id":4,"type":"message","text":{"#, r#"{"id":5,"type":"team"}"#);
    let moved = plan(OLD, SAID).replace(&format!(",\n        {last}"), "").replace(first, &format!("{last},{first}"));
    draft(&pool, &team.editor.id, &moved).await?;
    let (_, html) = get(&app, "/bot/review", &team.editor).await?;
    assert!(html.contains("ordre") && !html.contains("Annuler ce changement"), "{html}");
    Ok(())
}

/// L'endroit à vérifier est celui du bloc changé, même s'il n'est pas dans le premier parcours.
#[tokio::test]
async fn ac_p5_t6_place_to_check_is_the_blocks_own_flow() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let site = r#""flows":[{"id":2,"name":"Site","kind":"main","trigger":{"channels":[],"paths":["/horaires"],"locales":[]},"blocks":[
        {"id":10,"type":"start","next":11},{"id":11,"type":"team"}]},"#;
    let two = |plan: String| plan.replace(r#""flows":["#, site);
    let team = setup_first(&pool, &two(plan(NEW, SAID))).await?;
    version(&pool, 2, &team.agent.id, &two(kept(&plan(OLD, SAID)))).await?;
    let (status, html) = get(&app(&pool)?, "/bot/review", &team.admin).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("modifié, mais pas dans ces langues : Arabe"), "{html}");
    assert!(html.contains("/bot?flow=1#ouvrir-2") && !html.contains("/bot?flow=2#ouvrir-2"), "{html}");
    Ok(())
}

/// Un texte changé dans toutes ses langues n'est pas à vérifier.
#[tokio::test]
async fn ac_p5_t6_text_changed_in_every_language_is_not_late() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(("Autre ?", "غيره؟"), SAID)).await?;
    let (_, html) = get(&app(&pool)?, "/bot/review", &team.admin).await?;
    assert!(html.contains("Autre ?") && !html.contains("modifié, mais pas dans"), "{html}");
    Ok(())
}

/// Une réponse remplacée par une autre garde son titre dans la liste de ce qui change.
#[tokio::test]
async fn ac_p5_t6_replaced_answer_keeps_its_title() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(OLD, SAID)).await?;
    let other = "0193b5f0-0000-7000-8000-0000000000a2";
    sqlx::query(
        "INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at)
         VALUES ($1::uuid, 'Compte bloqué', 'public', $2::uuid, now(), now())",
    )
    .bind(other)
    .bind(&team.admin.id)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, author_id, source_fr_revision, created_at)
         SELECT $1::uuid, lang, revision, body, body_links, author_id, source_fr_revision, created_at FROM response_revisions",
    )
    .bind(other)
    .execute(&pool)
    .await?;
    draft(&pool, &team.editor.id, &plan(OLD, SAID).replace(ANSWER, other)).await?;
    let (_, html) = get(&app(&pool)?, "/bot/review", &team.admin).await?;
    assert!(html.contains("Compte bloqué") && html.contains("Accès perdu"), "{html}");
    Ok(())
}

/// Une ligne réécrite que seul le journal d'audit trahit : le retour la refuse et la page le dit.
#[tokio::test]
async fn ac_p5_t6_rewritten_version_refused_with_a_reason() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = two_versions(&pool).await?;
    // Ces versions n'ont pas de ligne d'audit : avec le lecteur du journal, elles passent pour réécrites.
    let audited = app_read(&pool, SecondPersonPolicy::default(), Some(pool.clone()))?;
    let (body, content) = back(&get(&audited, "/bot/history/2/back", &team.admin).await?.1, 1, "Retour.")?;
    sign(&pool, &team.admin, ReauthPurpose::BotRollback(content)).await?;
    assert_eq!(post(&audited, BACK, &team.admin, &body, true).await?, refused("unreadable"));
    assert_eq!(live(&pool).await?.0, Some(3));
    Ok(())
}

/// Une panne de la base est dite comme une panne, jamais comme une page vide.
#[tokio::test]
async fn ac_p5_t6_review_outage_is_an_error() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(OLD, SAID)).await?;
    sqlx::query("ALTER TABLE bot_draft RENAME TO ailleurs").execute(&pool).await?;
    assert_eq!(get(&app(&pool)?, "/bot/review", &team.admin).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}

/// Un texte manque et un changement attend : la page dit d'abord de corriger, ce que trancher ne ferait pas.
#[tokio::test]
async fn ac_p5_t6_missing_text_is_said_before_discarded_changes() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (team, app) = returned(&pool).await?;
    draft(&pool, &team.editor.id, &plan(NEW, r#""fr":"Un instant.""#)).await?;
    let (_, html) = get(&app, "/bot/review", &team.admin).await?;
    assert!(html.contains("Changements écartés"), "{html}");
    assert!(html.contains("corrigez d’abord") && !html.contains("tranchez d’abord"), "{html}");
    Ok(())
}

/// Délai de sécurité coché, compte changé il y a une heure : la page doit dire quand il pourra de nouveau signer.
async fn changed_an_hour_ago(pool: &PgPool) -> R<String> {
    testkit::bot::delay(pool, 24, "always").await?;
    Ok(sqlx::query_scalar(
        "WITH changed AS (UPDATE agents SET security_changed_at = to_timestamp($1::bigint / 1000000) - interval '1 hour' RETURNING 1)
         SELECT to_char((to_timestamp($1::bigint / 1000000) + interval '23 hours' + interval '59.999999 seconds') AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI\"Z\"')
         FROM (SELECT count(*) FROM changed) AS done",
    )
    .bind(NOW)
    .fetch_one(pool)
    .await?)
}

/// Le délai et son heure de fin, sans passkey demandée ni geste offert.
fn says_locked(html: &str, until: &str) {
    assert!(html.contains("Votre compte a changé il y a peu"), "{html}");
    assert!(html.contains(&format!(r#"datetime="{until}""#)), "{until} : {html}");
    for gone in [r#"id="reauth""#, r#"id="bot-gesture""#, r#"id="bot-import""#, r#"id="bot-file""#] {
        assert!(!html.contains(gone), "{gone} : {html}");
    }
}

/// Mettre en ligne, donner son accord, revenir, garder un changement : le délai de 24 heures est dit dès l'ouverture.
#[tokio::test]
async fn ac_p5_t6_locked_account_is_told_before_the_key() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = two_versions(&pool).await?;
    draft(&pool, &team.editor.id, &plan(("Une autre question ?", "سؤال آخر؟"), SAID)).await?;
    let (alone, two) = (app(&pool)?, app_with(&pool, SecondPersonPolicy::Always)?);
    let pages = [
        (&alone, "/bot/review"),
        (&two, "/bot/review"),
        (&alone, "/bot/history/2/back"),
        (&two, "/bot/history/2/back"),
    ];
    for (app, page) in pages {
        let (_, html) = get(app, page, &team.admin).await?;
        assert!(html.contains(r#"id="reauth""#) && !html.contains("il y a peu (passkey, rôle ou droit). "), "{html}");
    }
    let until = changed_an_hour_ago(&pool).await?;
    for (app, page) in pages {
        let (status, html) = get(app, page, &team.admin).await?;
        assert_eq!(status, StatusCode::OK);
        says_locked(&html, &until);
        assert!(html.contains("Ce que les visiteurs verront de différent"), "la relecture reste lisible : {html}");
    }
    // Qui ne peut que relire n'a rien à attendre.
    let (_, html) = get(&alone, "/bot/review", &team.agent).await?;
    assert!(!html.contains("Votre compte a changé il y a peu"), "{html}");
    Ok(())
}

#[tokio::test]
async fn ac_p5_t6_locked_account_is_told_before_keeping_a_change() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (team, app) = returned(&pool).await?;
    let page = format!("/bot/discarded/{}?lang=fr&lang=ar", mark(&pool, "text").await?);
    assert!(get(&app, &page, &team.admin).await?.1.contains(r#"id="reauth""#));
    let until = changed_an_hour_ago(&pool).await?;
    says_locked(&get(&app, &page, &team.admin).await?.1, &until);
    Ok(())
}

const FIX: &str = "/bot/fix";
const BOTH: &str = r#""fr":"Un instant, merci.","ar":"لحظة.""#;

/// La demande que la page fait signer, comme le navigateur la renvoie.
fn alone(html: &str, op: u8, note: &str) -> R<(String, ContentDigest)> {
    let (what, live, content) = (field(html, "what")?, field(html, "live")?, field(html, "content")?);
    let op = format!("0193b5f0-0000-7000-8000-0000000000{op:02x}");
    let body = format!(r#"{{"op":"{op}","what":"{what}","live":"{live}","content":"{content}","note":"{note}"}}"#);
    Ok((body, ContentDigest::parse_hex(&content)?))
}

/// Parmi plusieurs changements, la relecture en offre un seul à la fois ; sa page ne montre que lui, et lui seul part.
#[tokio::test]
async fn ac_p5_t6_one_change_goes_live_from_its_page() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(NEW, BOTH)).await?;
    text(&pool, &team.admin.id, "fr", 2, "Réinitialisez tout.").await?;
    let app = app(&pool)?;
    let link = |what: &str| format!(r#"href="/bot/fix/{what}""#);
    let (_, html) = get(&app, "/bot/review", &team.admin).await?;
    for what in ["block-2", "block-4", &format!("response-{ANSWER}")] {
        assert!(html.contains(&link(what)), "{what} : {html}");
    }
    assert!(!get(&app, "/bot/review", &team.editor).await?.1.contains("/bot/fix/"), "sans le droit, pas d'offre");

    let (status, html) = get(&app, "/bot/fix/block-4", &team.admin).await?;
    assert_eq!(status, StatusCode::OK);
    for said in ["Mettre en ligne ce seul changement", "Un instant, merci.", "Comparé à la version 2.", "Modifié : "]
    {
        assert!(html.contains(said), "{said} : {html}");
    }
    assert!(!html.contains("besoin") && !html.contains("Réinitialisez tout."), "les autres attendent : {html}");
    assert!(html.contains(r#"data-purpose="bot_fix""#) && !html.contains("Accord d’une deuxième personne"));

    let (body, content) = alone(&html, 1, "Plus poli.")?;
    assert_eq!(post(&app, FIX, &team.editor, &body, true).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(post(&app, FIX, &team.admin, &body, false).await?.0, StatusCode::UNAUTHORIZED);
    sign(&pool, &team.admin, ReauthPurpose::BotPublish(content)).await?;
    assert_eq!(post(&app, FIX, &team.admin, &body, true).await?.0, StatusCode::UNAUTHORIZED);
    sign(&pool, &team.admin, ReauthPurpose::BotFix(content)).await?;
    let (bad, _) = alone(&html, 1, "Voir test@example.org")?;
    let note = (StatusCode::UNPROCESSABLE_ENTITY, Some("note".to_owned()));
    assert_eq!(post(&app, FIX, &team.admin, &bad, true).await?, note);
    let bad = body.replace("block-4", "flow-4");
    assert_eq!(post(&app, FIX, &team.admin, &bad, true).await?, (StatusCode::UNPROCESSABLE_ENTITY, None));
    assert_eq!(post(&app, FIX, &team.admin, &body, true).await?, DONE);
    let (origin, texts): (String, String) =
        sqlx::query_as("SELECT origin, texts FROM bot_versions WHERE number = 3").fetch_one(&pool).await?;
    assert_eq!(origin, "fix");
    assert!(
        texts.contains("Un instant, merci.")
            && texts.contains("Quel souci ?")
            && !texts.contains("Réinitialisez tout.")
    );
    // La même page, rejouée par une autre opération : elle n'est plus à jour.
    let (body, _) = alone(&html, 2, "Plus poli.")?;
    sign(&pool, &team.admin, ReauthPurpose::BotFix(content)).await?;
    assert_eq!(post(&app, FIX, &team.admin, &body, true).await?, (StatusCode::CONFLICT, None));
    // Le reste attend toujours ; ce changement-là n'est plus à corriger.
    let (_, html) = get(&app, "/bot/review", &team.admin).await?;
    assert!(html.contains(&link("block-2")) && !html.contains(&link("block-4")), "{html}");
    assert_eq!(get(&app, "/bot/fix/block-4", &team.admin).await?.0, StatusCode::NOT_FOUND);
    Ok(())
}

/// Un seul changement, que rien ne retient : la mise en ligne normale suffit, pas de second chemin.
#[tokio::test]
async fn ac_p5_t6_lone_change_offered_only_when_it_helps() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(NEW, SAID)).await?;
    let app = app(&pool)?;
    assert!(!get(&app, "/bot/review", &team.admin).await?.1.contains("/bot/fix/"));
    // Retenu par un autre endroit : il est offert.
    draft(&pool, &team.editor.id, &plan(NEW, r#""fr":"Un instant.""#)).await?;
    let (_, html) = get(&app, "/bot/review", &team.admin).await?;
    assert!(html.contains("Pas encore possible") && html.contains("/bot/fix/block-2"), "{html}");
    // Une réponse retirée des changements en attente n'a pas de texte à mettre en ligne.
    let told = r#""type":"message","text":{"fr":"Voilà.","ar":"تفضلوا."},"next":5"#;
    let without = plan(NEW, BOTH).replace(&format!(r#""type":"answer","response":"{ANSWER}""#), told);
    draft(&pool, &team.editor.id, &without).await?;
    let (_, html) = get(&app, "/bot/review", &team.admin).await?;
    assert!(html.contains("/bot/fix/block-4") && !html.contains("/bot/fix/response-"), "{html}");
    draft(&pool, &team.editor.id, &plan(NEW, r#""fr":"Un instant.""#)).await?;
    // Ce qui manque à celui-ci le retient aussi, seul : la page le dit et ne fait rien signer.
    let (_, html) = get(&app, "/bot/fix/block-4", &team.admin).await?;
    assert!(html.contains("Ce changement ne peut pas partir seul") && !html.contains(r#"id="reauth""#), "{html}");
    Ok(())
}

/// Depuis la version en ligne, retirer un sujet : il mène à l'équipe, et la relecture demande ensuite s'il revient.
#[tokio::test]
async fn ac_p5_t6_subject_withdrawn_from_the_live_version() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(OLD, SAID)).await?;
    let app = app(&pool)?;
    let link = r#"href="/bot/fix/withdraw-3""#;
    let (_, html) = get(&app, "/bot?version=live", &team.admin).await?;
    assert!(html.contains(link) && !html.contains("withdraw-1") && !html.contains("withdraw-5"), "{html}");
    for (uri, who) in [("/bot?version=live", &team.editor), ("/bot", &team.admin)] {
        assert!(!get(&app, uri, who).await?.1.contains(link), "{uri}");
    }
    let (_, html) = get(&app, "/bot/fix/withdraw-3", &team.admin).await?;
    for said in ["Retirer ce sujet", "Laisser la version 2", "Sujet retiré : Réponse : Accès perdu"] {
        assert!(html.contains(said), "{said} : {html}");
    }
    assert!(html.contains(r#"data-purpose="bot_withdraw""#));
    let (body, content) = alone(&html, 1, "Réponse fausse.")?;
    sign(&pool, &team.admin, ReauthPurpose::BotFix(content)).await?;
    assert_eq!(post(&app, FIX, &team.admin, &body, true).await?.0, StatusCode::UNAUTHORIZED);
    sign(&pool, &team.admin, ReauthPurpose::BotWithdraw(content)).await?;
    assert_eq!(post(&app, FIX, &team.admin, &body, true).await?, DONE);
    let texts: String = sqlx::query_scalar("SELECT texts FROM bot_versions WHERE number = 3").fetch_one(&pool).await?;
    assert!(!texts.contains(ANSWER), "{texts}");
    let (_, html) = get(&app, "/bot/review", &team.admin).await?;
    assert!(html.contains("Changements écartés") && html.contains("tranchez d’abord"), "{html}");
    Ok(())
}

/// Qui suit le bot lit la page sans signer ; les autres ne la voient pas. Un accord demandé mène à la clé d'une autre personne.
#[tokio::test]
async fn ac_p5_t6_lone_change_page_follows_the_rights() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(NEW, BOTH)).await?;
    let app = app(&pool)?;
    let (_, html) = get(&app, "/bot/fix/block-4", &team.editor).await?;
    assert!(html.contains("demandez à une personne qui en a le droit") && !html.contains(r#"id="reauth""#), "{html}");
    let viewer = who(&pool, "lecteur", "viewer", None).await?;
    assert_eq!(get(&app, "/bot/fix/block-4", &viewer).await?.0, StatusCode::NOT_FOUND);
    for code in ["block-3", "block-99", "withdraw-1", "withdraw-5", "flow-1", "x"] {
        assert_eq!(get(&app, &format!("/bot/fix/{code}"), &team.admin).await?.0, StatusCode::NOT_FOUND, "{code}");
    }
    let always = app_with(&pool, SecondPersonPolicy::Always)?;
    let (_, html) = get(&always, "/bot/fix/block-4", &team.admin).await?;
    assert!(
        html.contains("toute mise en ligne le demande") && html.contains(r#"data-purpose="bot_approve""#),
        "{html}"
    );
    assert!(html.contains("/bot/fix/block-4?approved="), "{html}");
    let content = ContentDigest::parse_hex(&field(&html, "content")?)?;
    sign(&pool, &team.admin, ReauthPurpose::BotApprove(content)).await?;
    let body = format!(r#"{{"live":"2","content":"{}"}}"#, content.to_hex());
    assert_eq!(post(&always, "/bot/approve", &team.admin, &body, true).await?, DONE);
    let done = format!("/bot/fix/block-4?approved={}", content.to_hex());
    let (_, html) = get(&always, &done, &team.admin).await?;
    assert!(html.contains("C’est fait : votre accord est donné.") && !html.contains(r#"id="reauth""#), "{html}");
    Ok(())
}

/// Un texte écarté par un retour ne repart pas seul : la page renvoie à la décision, sans demander la clé.
#[tokio::test]
async fn ac_p5_t6_discarded_change_is_not_offered_alone() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (team, app) = returned(&pool).await?;
    assert!(get(&app, "/bot/review", &team.admin).await?.1.contains("/bot/fix/block-2"));
    let keep = format!("/bot/discarded/{}", mark(&pool, "text").await?);
    let (_, html) = get(&app, &keep, &team.admin).await?;
    assert!(html.contains("besoin") && !html.contains("/bot/fix/"), "cette page garde le changement : {html}");
    let (_, html) = get(&app, "/bot/fix/block-2", &team.admin).await?;
    assert!(html.contains("ce changement a été écarté du bot") && !html.contains(r#"id="reauth""#), "{html}");
    Ok(())
}

/// Une langue que le bot ne sert pas part avec le reste : la page le dit, comme la relecture.
#[tokio::test]
async fn ac_p5_t6_lone_change_names_what_visitors_will_not_see() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(NEW, r#""en":"One moment.","fr":"Un instant.","ar":"لحظة.""#)).await?;
    let (_, html) = get(&app(&pool)?, "/bot/fix/block-4", &team.admin).await?;
    assert!(html.contains("One moment.") && html.contains("non montré aux visiteurs"), "{html}");
    Ok(())
}

/// Un lien interdit resterait en ligne : la page le dit. Retirer le sujet qui le porte se signe.
#[tokio::test]
async fn ac_p5_t6_lone_change_page_names_a_stale_link() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(NEW, BOTH)).await?;
    let linked = kept(&plan(OLD, SAID)).replace("Réinitialisez.", "Voir [ici](https://ancien.example.org/page).");
    version(&pool, 3, &team.agent.id, &linked).await?;
    let app = app(&pool)?;
    let (_, html) = get(&app, "/bot/fix/block-4", &team.admin).await?;
    assert!(html.contains("la version en ligne garde un lien") && !html.contains(r#"id="reauth""#), "{html}");
    let (_, html) = get(&app, "/bot/fix/withdraw-3", &team.admin).await?;
    assert!(html.contains(r#"data-purpose="bot_withdraw""#) && html.contains(r#"id="reauth""#), "{html}");
    let until = changed_an_hour_ago(&pool).await?;
    says_locked(&get(&app, "/bot/fix/withdraw-3", &team.admin).await?.1, &until);
    Ok(())
}

/// Un sujet dont une autre partie a besoin (sa réponse est reprise plus loin) ne se retire pas seul : la page le dit.
#[tokio::test]
async fn ac_p5_t6_needed_subject_is_not_withdrawn() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let team = setup(&pool, &plan(OLD, SAID)).await?;
    let needed = r#"{"format":3,"flows":[
      {"id":1,"name":"Accueil","kind":"default","blocks":[
        {"id":1,"type":"start","next":2},{"id":2,"type":"go_to","flow":2,"exits":[3]},
        {"id":3,"type":"message","text":{"fr":"Merci {{12}}.","ar":"شكرًا {{12}}."},"next":4},{"id":4,"type":"team"}]},
      {"id":2,"name":"Nom","kind":"sub","exits":["Fini"],"blocks":[
        {"id":11,"type":"start","next":12},
        {"id":12,"type":"question","name":"Prénom","answer":"short_text","text":{"fr":"Votre prénom ?","ar":"ما اسمكم؟"},"fallback":{"fr":"à vous","ar":"لكم"},"received":13,"skipped":13},
        {"id":13,"type":"sub_end","exit":0}]}],"responses":[]}"#;
    version(&pool, 3, &team.agent.id, needed).await?;
    let (_, html) = get(&app(&pool)?, "/bot/fix/withdraw-12", &team.admin).await?;
    assert!(html.contains("Ce sujet ne peut pas être retiré seul") && !html.contains(r#"id="reauth""#), "{html}");
    Ok(())
}
