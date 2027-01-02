//! P5-T11 : page `/bot`, un parcours du bot dessiné (BOT §16 et §17), sur une vraie base. La géométrie est essayée dans
//! `web::bot_canvas`, les gestes (zoom, déplacement, mini-carte) dans `e2e/tests/editeur.spec.ts`.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::authz::can_edit_bot;

use domain::response::AllowedLinks;
use domain::{AgentId, BotOpId, Locale, Role, Timestamp};
use sqlx::PgPool;
use store::{bot, bot_review, sessions};
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{ContactForm, CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const NOW: i64 = 1_796_000_000_000_000;

fn app(pool: &PgPool) -> R<Router> {
    app_serving(pool, web::BotSource::Off, None)
}

/// Avec le formulaire ouvert, comme un site en service.
fn app_serving(pool: &PgPool, bot: web::BotSource, reports: Option<PgPool>) -> R<Router> {
    let from = domain::EmailAddress::parse("aide@example.org")?;
    let (origins, level) = (ContactForm::origins(&[])?, domain::proof_of_work::Difficulty::default());
    let form = ContactForm::new(origins, domain::contact_form::DisposableDomains::default(), level, from, None);
    app_with(pool, Some(form), bot, reports)
}

fn app_with(pool: &PgPool, form: Option<ContactForm>, bot: web::BotSource, reports: Option<PgPool>) -> R<Router> {
    let origin = PublicOrigin::parse("https://support.example.org")?;
    let settings = Settings {
        client_ip: ClientIpSource::parse("proxy", &origin)?,
        public_origin: origin,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: AllowedLinks::parse(&["aide.example.org/"])?,
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    };
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router_with_bot(settings, pool.clone(), clock, form, (bot, reports))?)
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

async fn get(app: &Router, uri: &str, cookie: &str, lang: &str) -> R<(StatusCode, String)> {
    let req = Request::get(uri).header(header::COOKIE, cookie).header(header::ACCEPT_LANGUAGE, lang);
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Le bloc `id`, de sa balise à celle du bloc suivant.
fn block(html: &str, id: u32) -> R<&str> {
    let from = html.split(&format!(r#"id="bloc-{id}""#)).nth(1).ok_or_else(|| format!("bloc {id} absent : {html}"))?;
    Ok(from.split(r#"<li class="bloc""#).next().and_then(|rest| rest.split("</ol>").next()).unwrap_or_default())
}

/// Un parcours où chaque sorte de bloc paraît, et un sous-parcours. Textes inventés.
const PLAN: &str = r#"{"format":3,"flows":[
  {"id":1,"name":"Accueil <b>","kind":"default","blocks":[
    {"id":1,"type":"start","next":2},
    {"id":2,"type":"question","name":"Prénom","answer":"short_text","text":{"fr":"Votre prénom ?","ar":"ما اسمكم؟"},"fallback":{},"received":3,"skipped":4},
    {"id":3,"type":"message","text":{"fr":"Merci {{2}}, <i>bienvenue</i>."},"next":4},
    {"id":4,"type":"buttons","text":{"fr":"Quel souci ?"},"buttons":[{"label":{"fr":"Connexion"},"next":5},{"label":{},"next":null},{"label":{"fr":"Autre"},"next":7}]},
    {"id":5,"type":"answer","response":"0190a8f0-0000-7000-8000-00000000000a"},
    {"id":6,"type":"answer","response":"0190a8f0-0000-7000-8000-00000000000b"},
    {"id":7,"type":"go_to","flow":2,"exits":[8,9]},
    {"id":8,"type":"mark","tag":"0190a8f0-0000-7000-8000-0000000000c1","next":15},
    {"id":9,"type":"link","text":{"fr":"Voir la page"},"url":"https://aide.example.org/p","next":10},
    {"id":10,"type":"team"},
    {"id":15,"type":"image","text":{"fr":"Écran noir"},"image":"0190a8f0-0000-7000-8000-0000000000d1","next":16},
    {"id":16,"type":"article","article":"0193b5f0-0000-7000-8000-0000000000a1","next":17},
    {"id":17,"type":"article","article":"0193b5f0-0000-7000-8000-0000000000b1","next":10}]},
  {"id":2,"name":"Vérifier","kind":"sub","exits":["Réglé","Pas réglé"],"blocks":[
    {"id":11,"type":"start","next":12},
    {"id":12,"type":"buttons","text":{"fr":"Est-ce réglé ?"},"buttons":[{"label":{"fr":"Oui"},"next":13},{"label":{"fr":"Non"},"next":14}]},
    {"id":13,"type":"sub_end","exit":0},
    {"id":14,"type":"sub_end","exit":1}]}],"responses":[]}"#;

async fn seed(pool: &PgPool, author: AgentId) -> R {
    let author = author.to_string();
    sqlx::query(
        "INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at)
         VALUES ('0190a8f0-0000-7000-8000-00000000000a', 'Retrouver son accès', 'public', $1::uuid, now(), now())",
    )
    .bind(&author)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, author_id, created_at)
         VALUES ('0190a8f0-0000-7000-8000-00000000000a', 'fr', 1, E'Ouvrez **Mon compte**.\n1. [Lire ici](lien:1)',
                 '[{\"host\":\"aide.example.org\",\"path\":\"/p\"}]', $1::uuid, now())",
    )
    .bind(&author)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO tags (id, slug, label, color) VALUES ('0190a8f0-0000-7000-8000-0000000000c1', 'acces',
         '{\"fr\":\"Accès\",\"ar\":\"الدخول\",\"en\":\"Access\"}', '#2743b8')",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at)
         VALUES (1, 3, 0, 18, 3, $1, $2::uuid, now())",
    )
    .bind(PLAN)
    .bind(&author)
    .execute(pool)
    .await?;
    Ok(())
}

/// Un bot vide n'en montre aucun, que l'on prendrait pour le sien : l'exemple a sa page, qui se dit partout. Rien n'est posé par un attribut `style=`, que la CSP refuse.
#[tokio::test]
async fn ac_p5_t11_example_never_passes_for_the_bot() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "agent").await?;
    let (status, html) = get(&app, "/bot", &cookie, "fr").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Votre bot est vide") && html.contains(r#"<a href="/bot?version=example">"#), "{html}");
    assert!(!html.contains("Ouvrir un compte") && !html.contains("bloc-") && !html.contains("<iframe"), "{html}");
    let (_, html) = get(&app, "/bot?version=example", &cookie, "fr").await?;
    assert!(html.contains("<h1>Bot d’exemple</h1>") && html.contains("pas votre bot"), "{html}");
    assert!(
        html.contains(r#"aria-current="page">Bot d’exemple</span>"#) && html.contains(r#"<a href="/bot">"#),
        "{html}"
    );
    assert!(
        html.contains("&amp;lang=fr&amp;version=example\"") && html.contains("Bot d’exemple : Ce que voit"),
        "{html}"
    );
    assert!(html.contains("<title>Bot d’exemple") && !html.contains(r#"href="/bot/review""#), "{html}");
    assert!(!html.contains("data-deplace") && !html.contains("a-corriger"), "{html}");
    assert!(block(&html, 4)?.contains("Ouvrir un compte"), "titre de la réponse de l'exemple");
    assert!(html.contains(r#"src="/static/waqf-canevas.js""#) && !html.contains(" style="), "{html}");
    assert!(html.contains(r#"<li><a class="rail-lien" href="/bot" aria-current="true">"#), "{html}");
    let (_, inbox) = get(&app, "/inbox", &cookie, "fr").await?;
    assert!(!inbox.contains("waqf-canevas.js"), "script chargé sur sa page seulement");
    // L'exemple ne cache pas le vrai bot, et qui ne voit que la version en ligne ne le voit pas.
    let (_, viewer) = signed_in(&pool, "viewer").await?;
    let (status, html) = get(&app, "/bot?version=example", &viewer, "fr").await?;
    assert!(status == StatusCode::OK && html.contains("Aucune version n’a encore été mise en ligne."), "{html}");
    let main = html.split("<main").nth(1).ok_or("pas de page")?;
    assert!(!main.contains("exemple"), "{main}");
    Ok(())
}

#[tokio::test]
async fn ac_p5_t11_draft_drawn_block_by_block() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    seed(&pool, agent).await?;
    let (status, html) = get(&app, "/bot", &cookie, "fr").await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(
        html.contains("Rien n’est encore en ligne : les visiteurs voient le formulaire.")
            && !html.contains("version=example"),
        "{html}"
    );
    for (id, wanted) in [
        (1, vec!["<span>Début</span>"]),
        (
            2,
            vec!["Champ à remplir : <bdi>Prénom</bdi>", "Votre prénom ?", ">Répondu</span><span", ">Passé</span><span"],
        ),
        (3, vec!["Message", "Merci <b>Prénom</b>, &#60;i&#62;bienvenue&#60;/i&#62;."]),
        (4, vec!["Boutons", "Quel souci ?", ">Connexion</span><span", ">À écrire</span><span", ">Autre</span><span"]),
        (5, vec!["<span>Réponse</span>", "Retrouver son accès"]),
        (6, vec!["Introuvable"]),
        (7, vec!["Aller à un sous-parcours", "Vérifier", ">Réglé</span><span", ">Pas réglé</span><span"]),
        (8, vec!["Classer la demande", "Étiquette : Accès"]),
        (9, vec!["<span>Lien</span>", "Voir la page", r#"dir="ltr">aide.example.org/p</p>"#]),
        (10, vec!["Écrire à l’équipe"]),
        (15, vec!["<span>Image</span>", "Écran noir"]),
        (16, vec!["<span>Article</span>", "Introuvable"]),
    ] {
        let block = block(&html, id)?;
        for text in wanted {
            assert!(block.contains(text), "bloc {id}, « {text} » : {block}");
        }
    }
    // Une suite seule n'a pas de nom ; un bloc sans texte n'en promet pas.
    assert!(!block(&html, 3)?.contains("<ul"), "{html}");
    assert!(!block(&html, 10)?.contains("bloc-texte"), "{html}");
    // Un lien par sortie reliée : la deuxième des boutons ne mène nulle part.
    assert_eq!(html.matches("<path d=\"M").count(), 13, "{html}");
    Ok(())
}

/// Ce que les traits montrent se lit aussi : où mène chaque sortie, et les blocs que suivent les flèches du clavier.
#[tokio::test]
async fn ac_p5_t11_links_are_said() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    seed(&pool, agent).await?;
    let (_, html) = get(&app, "/bot", &cookie, "fr").await?;
    for (id, next, wanted) in [
        (1, "2", vec!["mène à Champ à remplir : Prénom<"]),
        (
            2,
            "3 4",
            vec![
                "Répondu</span><span class=\"visually-hidden\"> : mène à Message : Merci Prénom, &#60;i&#62;bien",
                "Passé<",
            ],
        ),
        (
            4,
            "5 7",
            vec![
                "mène à Réponse : Retrouver son accès<",
                "À écrire</span><span class=\"visually-hidden\"> : à relier<",
            ],
        ),
        (7, "8 9", vec!["mène à Classer la demande : Étiquette : Accès<", "mène à Lien : Voir la page<"]),
        (9, "10", vec!["mène à Écrire à l’équipe<"]),
    ] {
        let block = block(&html, id)?;
        assert!(block.contains(&format!(r#"data-next="{next}""#)), "bloc {id} : {block}");
        for text in wanted {
            assert!(block.contains(text), "bloc {id}, « {text} » : {block}");
        }
    }
    let end = block(&html, 10)?;
    assert!(end.contains(r#"data-next="""#) && !end.contains("visually-hidden"), "une fin ne mène nulle part : {end}");
    Ok(())
}

#[tokio::test]
async fn ac_p5_t11_flows_and_languages() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    seed(&pool, agent).await?;
    let (_, sub) = get(&app, "/bot?flow=2", &cookie, "fr").await?;
    assert!(sub.contains(r#"aria-current="page"><bdi>Vérifier</bdi> (sous-parcours)"#), "{sub}");
    assert!(sub.contains(r#"<a href="/bot?flow=1"><bdi>Accueil &#60;b&#62;</bdi></a>"#), "{sub}");
    assert!(sub.contains(r#"id="bloc-14""#) && !sub.contains(r#"id="bloc-2""#), "{sub}");
    assert!(block(&sub, 14)?.contains("Pas réglé"), "{sub}");
    // Parcours inconnu ou illisible : le premier.
    for gone in ["/bot?flow=9", "/bot?flow=x"] {
        assert!(get(&app, gone, &cookie, "fr").await?.1.contains(r#"id="bloc-2""#), "{gone}");
    }
    let (_, ar) = get(&app, "/bot", &cookie, "ar").await?;
    assert!(block(&ar, 2)?.contains("ما اسمكم؟"), "{ar}");
    assert!(block(&ar, 3)?.contains("bienvenue"), "pas encore traduit : en français");
    assert!(block(&ar, 8)?.contains("الدخول"), "{ar}");
    assert!(ar.contains(r#"id="dessin" dir="rtl""#), "{ar}");
    Ok(())
}

/// P5-T15g : un article se nomme par son titre en ligne, dans la langue de l'écran, sinon en français, sinon dans la première.
#[tokio::test]
async fn ac_p5_t15_article_block_shows_its_live_title() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    seed(&pool, agent).await?;
    let author = agent.to_string();
    let (first, second) = ("0193b5f0-0000-7000-8000-0000000000a1", "0193b5f0-0000-7000-8000-0000000000b1");
    let page =
        |id, original, lang, slug, title| testkit::articles::Page { id, original, lang, slug, title, body: "Un." };
    for page in [
        page(first, first, "fr", "veille", "Veille <b>"),
        page("0193b5f0-0000-7000-8000-0000000000a2", first, "ar", "sukun", "سكون"),
        page("0193b5f0-0000-7000-8000-0000000000a3", first, "de", "ruhe", "Ruhe"),
        page(second, second, "tr", "saat", "Saat"),
        page("0193b5f0-0000-7000-8000-0000000000b2", second, "de", "uhr", "Uhr"),
    ] {
        testkit::articles::publish(&pool, &author, page).await?;
    }
    for (lang, one, two) in
        [("fr", "Veille &#60;b&#62;", "Uhr"), ("ar", "سكون", "Uhr"), ("en", "Veille &#60;b&#62;", "Uhr")]
    {
        let (_, html) = get(&app, "/bot", &cookie, lang).await?;
        assert!(block(&html, 16)?.contains(one) && block(&html, 17)?.contains(two), "{lang} : {html}");
        assert!(sheet(&html, 16)?.contains(one) && sheet(&html, 17)?.contains(two), "{lang} : {html}");
    }
    // Le titre d'une page dépubliée ne se montre plus.
    sqlx::query("UPDATE articles SET status = 'draft', live_version = NULL").execute(&pool).await?;
    let (_, html) = get(&app, "/bot", &cookie, "fr").await?;
    assert!(block(&html, 16)?.contains("Introuvable") && !html.contains("Veille"), "{html}");
    Ok(())
}

/// Un bloc « Ajouter à une liste » nomme sa liste, archivée ou non, dans le parcours et dans sa fiche.
#[tokio::test]
async fn ac_p5_t16_list_block_names_its_list() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    seed(&pool, agent).await?;
    let to_list = r#"{"id":10,"type":"list","text":{"fr":"Merci."},"list":"0193b5f0-0000-7000-8000-0000000000d1"}"#;
    sqlx::query("UPDATE bot_draft SET plan = $1")
        .bind(PLAN.replace(r#"{"id":10,"type":"team"}"#, to_list))
        .execute(&pool)
        .await?;
    let (_, html) = get(&app, "/bot", &cookie, "fr").await?;
    assert!(block(&html, 10)?.contains("Introuvable") && sheet(&html, 10)?.contains("Introuvable"), "{html}");
    sqlx::query(
        "INSERT INTO bot_lists (id, name, created_at, archived_at)
         VALUES ('0193b5f0-0000-7000-8000-0000000000d1', 'Idées <b>', now(), now())",
    )
    .execute(&pool)
    .await?;
    let (_, html) = get(&app, "/bot", &cookie, "fr").await?;
    let named = "<bdi>Idées &#60;b&#62;</bdi>";
    assert!(block(&html, 10)?.contains(named), "{html}");
    let sheet = sheet(&html, 10)?;
    assert!(sheet.contains("Range les réponses dans") && sheet.contains("Idées &#60;b&#62;"), "{sheet}");
    Ok(())
}

/// AC-BOT-15 : un texte, un nom ou un libellé qui contient du balisage se lit tel quel.
#[tokio::test]
async fn ac_p5_t11_block_text_never_markup() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    seed(&pool, agent).await?;
    let shown = "<img src=x onerror=alert(1)>";
    sqlx::query("UPDATE responses SET title = $1").bind(shown).execute(&pool).await?;
    let plan =
        ["Votre prénom ?", "Quel souci ?", "Connexion", "Prénom", "Vérifier", "Réglé", "Voir la page", "Écran noir"]
            .iter()
            .enumerate()
            .fold(PLAN.replace(r#","ar":"ما اسمكم؟""#, ""), |plan, (n, text)| {
                plan.replace(&format!("\"{text}\""), &format!("\"<u>{n}</u>\""))
            });
    sqlx::query("UPDATE bot_draft SET plan = $1").bind(plan).execute(&pool).await?;
    for lang in ["fr", "ar", "en"] {
        let (status, html) = get(&app, "/bot", &cookie, lang).await?;
        assert_eq!(status, StatusCode::OK);
        for text in (0..8).map(|n| format!("<u>{n}</u>")).chain([shown.to_owned()]) {
            assert!(!html.contains(&text), "balisage actif : {text}");
            let escaped = text.replace('<', "&#60;").replace('>', "&#62;");
            assert!(html.contains(&escaped), "{escaped} absent : {html}");
        }
    }
    Ok(())
}

/// Le panneau du bloc `id`.
fn sheet(html: &str, id: u32) -> R<&str> {
    let from = html.split(&format!(r#"<section id="fiche-{id}""#)).nth(1).ok_or_else(|| format!("panneau {id}"))?;
    Ok(from.split("</section>").next().unwrap_or_default())
}

/// Le panneau dit tout du bloc, dans chaque langue, avec les blocs voisins.
#[tokio::test]
async fn ac_p5_t5_panel_says_everything_of_a_block() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    seed(&pool, agent).await?;
    let (_, html) = get(&app, "/bot", &cookie, "fr").await?;
    let fr = r#"lang="fr" dir="ltr" data-dit>"#;
    for (id, wanted) in [
        (1, vec!["Quand aucun autre parcours ne convient", r#"data-vers="2"><bdi>Champ à remplir : Prénom</bdi>"#]),
        (
            2,
            vec![
                "Nom de la réponse",
                r#"lang="ar" dir="rtl" data-dit>ما اسمكم؟</p>"#,
                "<p class=\"reglage-langue\" data-langue=\"ar\" data-nom-langue=\"Arabe\">Arabe</p>",
                "Texte court",
                r#"dir="auto">Oui</p>"#,
                "Mot de remplacement si la réponse manque</h3>\n<p class=\"reglage-texte\" dir=\"auto\">Aucun<",
                "dir=\"auto\">Répondu</p>\n<button type=\"button\" class=\"button-link\" data-vers=\"3\">",
                r#"data-vers="1"><bdi>Début</bdi>"#,
            ],
        ),
        (3, vec!["Merci <b>Prénom</b>, &#60;i&#62;bienvenue&#60;/i&#62;."]),
        (4, vec!["data-dit>Connexion</p>", "<li>\n<p class=\"reglage-vide\">à relier</p>"]),
        (
            5,
            vec![
                "Retrouver son accès",
                "data-dit>Ouvrez <strong>Mon compte</strong>.\n1. <a href=",
                r#"1. <a href="https://aide.example.org/p" target="_blank" rel="noopener noreferrer">Lire ici</a> <small dir="ltr">aide.example.org</small></p>"#,
                r#"<a href="/responses/0190a8f0-0000-7000-8000-00000000000a">"#,
            ],
        ),
        (6, vec!["Introuvable", "aucun bloc n’y mène"]),
        (7, vec!["Vérifier", r#"<a href="/bot?flow=2">Voir ce sous-parcours</a>"#, "Réglé"]),
        (8, vec!["data-dit>Étiquette : Accès"]),
        (9, vec!["Voir la page", "data-dit>https://aide.example.org/p"]),
        (15, vec!["Description de l’image", "Écran noir"]),
        (16, vec!["Ce que fait ce bloc", "Introuvable"]),
    ] {
        let sheet = sheet(&html, id)?;
        for text in wanted {
            assert!(sheet.contains(text), "panneau {id}, « {text} » : {sheet}");
        }
    }
    assert!(sheet(&html, 9)?.contains(&format!("{fr}Voir la page")), "{html}");
    // La langue de l'écran d'abord, les autres ensuite.
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, author_id, created_at)
         VALUES ('0190a8f0-0000-7000-8000-00000000000a', 'ar', 1, 'افتحوا حسابي.', '[]', $1::uuid, now())",
    )
    .bind(agent.to_string())
    .execute(&pool)
    .await?;
    for (id, lang, first, then) in [
        (2, "fr", "Votre prénom ?</p>", "ما اسمكم؟</p>"),
        (2, "ar", "ما اسمكم؟</p>", "Votre prénom ?</p>"),
        (5, "fr", "Mon compte", "افتحوا حسابي.</p>"),
        (5, "ar", "افتحوا حسابي.</p>", "Mon compte"),
    ] {
        let (_, html) = get(&app, "/bot", &cookie, lang).await?;
        let text = sheet(&html, id)?.split("reglage-langue").skip(1).collect::<Vec<_>>();
        assert!(
            matches!(text.as_slice(), [a, b, ..] if a.contains(first) && b.contains(then)),
            "{id}, {lang} : {text:?}"
        );
    }
    assert!(!sheet(&html, 1)?.contains("D’où l’on vient"), "rien ne mène au Début");
    // La vue Plan : le même parcours, un niveau par sortie nommée.
    for line in [
        r#"aria-level="1" data-bloc="2" data-montre>"#,
        r#"class="plan-sortie" data-niveau="2" aria-level="2" data-bloc="2"><bdi>Répondu</bdi></li>"#,
        "<bdi>À écrire</bdi> <small>(à relier)</small></li>",
        "<small>(déjà montré plus haut)</small></li>",
    ] {
        assert!(html.contains(line), "{line} : {html}");
    }
    let lost = sheet(&html, 6)?;
    assert!(!lost.contains("/responses/") && !lost.contains("À écrire"), "réponse introuvable : {lost}");
    sqlx::query("UPDATE bot_draft SET plan = $1").bind(PLAN.replace(r#","skipped":4"#, "")).execute(&pool).await?;
    let (_, html) = get(&app, "/bot", &cookie, "fr").await?;
    assert!(sheet(&html, 2)?.contains("Non, il faut répondre"), "{html}");
    Ok(())
}

/// Ce qui ouvre un parcours, et ce qui ouvre un sous-parcours.
#[tokio::test]
async fn ac_p5_t5_panel_says_when_a_flow_opens() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    seed(&pool, agent).await?;
    let start = r#""blocks":[{"id":1,"type":"start","next":null}]"#;
    let rest = r#"{"id":2,"name":"Reste","kind":"default","blocks":[{"id":3,"type":"start","next":null}]}"#;
    for (trigger, wanted) in [
        (
            r#"{"channels":["site","app"],"paths":["/fr/"],"locales":["ar","sw"]}"#,
            vec!["Depuis : le bouton du site, l’application<", "Pages : \u{2066}/fr/\u{2069}<", "Langues : Arabe, SW<"],
        ),
        (r#"{"channels":[],"paths":[],"locales":[]}"#, vec!["Toujours<"]),
    ] {
        let plan = format!(
            r#"{{"format":3,"flows":[{{"id":1,"name":"Site","kind":"main","trigger":{trigger},{start}}},{rest}],"responses":[]}}"#
        );
        sqlx::query("UPDATE bot_draft SET plan = $1").bind(plan).execute(&pool).await?;
        let (status, html) = get(&app, "/bot", &cookie, "fr").await?;
        assert_eq!(status, StatusCode::OK);
        for text in wanted {
            assert!(sheet(&html, 1)?.contains(text), "{text} : {html}");
        }
    }
    sqlx::query("UPDATE bot_draft SET plan = $1").bind(PLAN).execute(&pool).await?;
    let (_, sub) = get(&app, "/bot?flow=2", &cookie, "fr").await?;
    assert!(sheet(&sub, 11)?.contains("Quand un autre parcours l’appelle"), "{sub}");
    Ok(())
}

/// Une première version en ligne (D7) : boutons, réponse, équipe ; puis le brouillon change.
async fn online(pool: &PgPool, author: AgentId) -> R {
    let now = Timestamp::from_unix_micros(NOW)?;
    let plan = testkit::bot::small("0190a8f0-0000-7000-8000-00000000000a")?;
    let mut conn = pool.acquire().await?;
    let editor = can_edit_bot(&testkit::active_principal(author, Role::KbEditor)?)?;
    bot::start(&mut conn, &editor, BotOpId::parse("0193b5f0-0000-7000-8000-000000000001")?, &plan, now).await?;
    let (fr, links) = ([Locale::parse("fr")?], AllowedLinks::parse(&["aide.example.org/"])?);
    let seen = bot_review::review(&mut conn, &fr, &links).await?.digest.ok_or("pas prêt")?;
    bot_review::first_version(&mut conn, &fr, &seen, &links, now).await?;
    sqlx::query("UPDATE bot_draft SET plan = replace(plan, 'Quel souci ?', 'Pas encore en ligne')")
        .execute(pool)
        .await?;
    sqlx::query("UPDATE responses SET title = 'Titre changé depuis'").execute(pool).await?;
    Ok(())
}

/// D7 (BOT §10) : l'observateur voit la version en ligne, jamais les changements en attente, même en les demandant.
#[tokio::test]
async fn ac_p5_t5_viewer_sees_the_online_version_only() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    let (_, viewer) = signed_in(&pool, "viewer").await?;
    let (status, none) = get(&app, "/bot", &viewer, "fr").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(none.contains("Aucune version n’a encore été mise en ligne.") && !none.contains("bloc-1"), "{none}");
    assert!(!none.contains("waqf-canevas.js") && !none.contains("waqf-editeur.js"), "rien à dessiner : {none}");
    seed(&pool, agent).await?;
    sqlx::query("DELETE FROM bot_draft").execute(&pool).await?;
    online(&pool, agent).await?;
    sqlx::query("INSERT INTO bot_notes (block, text) VALUES (2, 'Entre nous')").execute(&pool).await?;
    for asked in ["/bot", "/bot?version=draft", "/bot?version=live", "/bot?layer=changes", "/bot?layer=translations"] {
        let (_, html) = get(&app, asked, &viewer, "fr").await?;
        assert!(html.contains("Le bot est arrêté"), "{html}");
        assert!(block(&html, 2)?.contains("Quel souci ?"), "{html}");
        assert!(
            sheet(&html, 3)?.contains("Ouvrez <strong>Mon compte</strong>.") && block(&html, 3)?.contains("Retrouver"),
            "{html}"
        );
        for hidden in [
            "Pas encore en ligne",
            "Entre nous",
            "Titre changé depuis",
            r#"href="/responses/"#,
            "En préparation",
            "/bot/history",
            "a-corriger",
            "<iframe",
            "layer=translations",
            "layer=changes",
            "bloc-couche",
        ] {
            assert!(!html.contains(hidden), "{asked}, {hidden} : {html}");
        }
    }
    // Qui suit le bot choisit ; un parcours choisi garde la version.
    let (_, other) = get(&app, "/bot?version=draft", &cookie, "fr").await?;
    assert!(block(&other, 2)?.contains("Pas encore en ligne"), "{other}");
    let (_, pending) = get(&app, "/bot", &cookie, "fr").await?;
    assert!(
        block(&pending, 2)?.contains("Pas encore en ligne") && block(&pending, 2)?.contains("Entre nous"),
        "{pending}"
    );
    assert!(pending.contains(r#"<a href="/bot?version=live">En ligne</a>"#), "{pending}");
    sqlx::query("UPDATE bot_live SET state = 'running'").execute(&pool).await?;
    let (_, live) = get(&app, "/bot?version=live", &cookie, "fr").await?;
    assert!(live.contains("n’est pas ouvert sur le site") && live.contains(r#"<a href="/bot">En préparation</a>"#));
    assert!(
        block(&live, 2)?.contains("Quel souci ?") && !live.contains("<iframe") && !live.contains("Entre nous"),
        "{live}"
    );
    // Servie au public, et contrôlée comme pour lui : ses empreintes sont aussi celles du journal d'audit.
    let app = app_serving(&pool, web::BotSource::Live, Some(pool.clone()))?;
    let (_, live) = get(&app, "/bot", &viewer, "fr").await?;
    assert!(live.contains("ce que voient les visiteurs") && block(&live, 2)?.contains("Quel souci ?"), "{live}");
    sqlx::query("ALTER TABLE audit.audit_log DISABLE TRIGGER USER").execute(&pool).await?;
    sqlx::query("UPDATE audit.audit_log SET details = details - 'content' WHERE action = 'bot.version.first'")
        .execute(&pool)
        .await?;
    let (_, live) = get(&app, "/bot", &viewer, "fr").await?;
    assert!(live.contains("ne passe plus les contrôles") && !live.contains("Quel souci ?"), "{live}");
    Ok(())
}

/// Une version que les contrôles refusent n'est pas montrée.
#[tokio::test]
async fn ac_p5_t5_refused_version_is_not_shown() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, viewer) = signed_in(&pool, "viewer").await?;
    testkit::bot::raw_running(&pool).await?;
    let (status, html) = get(&app, "/bot", &viewer, "fr").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("ne passe plus les contrôles") && !html.contains("Quel souci"), "{html}");
    Ok(())
}

/// Les changements en attente ne se montrent qu'à qui suit le bot (D8, BOT §10).
#[tokio::test]
async fn ac_p5_t11_only_for_who_follows_the_bot() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, viewer) = signed_in(&pool, "viewer").await?;
    let (agent, _) = signed_in(&pool, "agent").await?;
    seed(&pool, agent).await?;
    let (status, html) = get(&app, "/bot", &viewer, "fr").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(!html.contains("Votre prénom ?"), "{html}");
    assert!(get(&app, "/inbox", &viewer, "fr").await?.1.contains(r#"href="/bot""#));
    assert_ne!(get(&app, "/bot", "", "fr").await?.0, StatusCode::OK);
    Ok(())
}

/// Un brouillon illisible est une panne dite, jamais un dessin faux.
#[tokio::test]
async fn ac_p5_t11_unreadable_draft_is_an_error() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "admin").await?;
    seed(&pool, agent).await?;
    sqlx::query("UPDATE bot_draft SET plan = '{\"format\":3,\"flows\":[],\"responses\":[]}'").execute(&pool).await?;
    let (status, page) = get(&app, "/bot", &cookie, "fr").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("Votre bot est vide"), "aucun parcours");
    sqlx::query("UPDATE bot_draft SET plan = '{}'").execute(&pool).await?;
    assert_eq!(get(&app, "/bot", &cookie, "fr").await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}

/// Ce qui empêche la mise en ligne est écrit sur le bloc, dans la liste, dans le panneau et en tête de page ; rien n'est dit de
/// l'exemple ni de la version en ligne.
#[tokio::test]
async fn ac_p5_t11_errors_told_on_the_block() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    let (_, example) = get(&app, "/bot?version=example", &cookie, "fr").await?;
    assert!(!example.contains("a-corriger") && !example.contains("À corriger"), "{example}");
    seed(&pool, agent).await?;
    let (_, html) = get(&app, "/bot", &cookie, "fr").await?;
    // Jamais mis en ligne : les trois langues de la page publique.
    assert!(html.contains("Langues vérifiées : Français, Arabe, Anglais."), "{html}");
    let four = block(&html, 4)?;
    assert!(four.contains("Une sortie ne mène nulle part</span><b>+2</b>"), "{four}");
    assert!(four.contains(r#"data-height="202""#), "{four}");
    let told = sheet(&html, 4)?;
    for text in ["Texte manquant : Arabe, Anglais", "Texte de bouton manquant : Français, Arabe, Anglais"] {
        assert!(told.contains(&format!("<li>{text}</li>")), "{text} : {told}");
    }
    assert!(!block(&html, 10)?.contains("bloc-faute") && !sheet(&html, 10)?.contains("fautes"), "{html}");
    assert!(sheet(&html, 6)?.contains("Aucun chemin n’arrive ici"), "{html}");
    // 2, 3, 4, 5, 6, 9, 15, 16 et 17 ; l'autre parcours : 12.
    assert!(html.contains("</svg> À corriger : 10</summary>"), "tout le bot : {html}");
    assert!(html.contains("(1 à corriger)") && html.contains("(9 à corriger)"), "{html}");
    let list =
        html.split(r#"id="a-corriger""#).nth(1).and_then(|rest| rest.split("</details>").next()).ok_or("liste")?;
    assert_eq!(list.matches("data-vers=").count(), 9, "{list}");
    assert!(
        list.contains(r#"<a href="/bot?flow=2">"#) && list.contains("</a> (1 à corriger)"),
        "l'autre parcours : {list}"
    );
    let plan = html.split(r#"<div id="plan""#).nth(1).and_then(|rest| rest.split("<aside").next()).ok_or("plan")?;
    assert_eq!(plan.matches("plan-faute").count(), 9, "un renvoi ne se répète pas : {plan}");
    let (_, sub) = get(&app, "/bot?flow=2", &cookie, "fr").await?;
    assert!(
        sub.contains("</svg> À corriger : 10</summary>") && sub.contains("Ce sous-parcours ne sert qu’une fois"),
        "{sub}"
    );
    // Un texte de la bibliothèque qui ne se lit plus : le bot se montre, et la page dit qu'elle ne sait pas.
    sqlx::query("UPDATE response_revisions SET body = E'\\x01'").execute(&pool).await?;
    let (status, html) = get(&app, "/bot", &cookie, "fr").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Les erreurs n’ont pas pu être cherchées") && !html.contains("a-corriger"), "{html}");
    Ok(())
}

/// Après une mise en ligne, seules les langues de cette version comptent.
#[tokio::test]
async fn ac_p5_t11_errors_follow_the_served_languages() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    seed(&pool, agent).await?;
    sqlx::query("DELETE FROM bot_draft").execute(&pool).await?;
    online(&pool, agent).await?;
    let (_, html) = get(&app, "/bot", &cookie, "fr").await?;
    assert!(html.contains("</svg> Rien à corriger</summary>") && html.contains("vérifiées : Français."), "{html}");
    assert!(!html.contains("bloc-faute") && !html.contains("plan-faute"), "{html}");
    sqlx::query("UPDATE responses SET archived_at = now()").execute(&pool).await?;
    let (_, html) = get(&app, "/bot", &cookie, "fr").await?;
    assert!(block(&html, 3)?.contains("Réponse archivée</span></p>"), "une seule erreur : {html}");
    let (_, live) = get(&app, "/bot?version=live", &cookie, "fr").await?;
    assert!(!live.contains("a-corriger") && !live.contains("Réponse archivée"), "{live}");
    Ok(())
}

/// Ce que voient les visiteurs, dit sans se tromper pendant que l'équipe prépare la suite : la version en ligne seulement si le bot
/// tourne et que le site la sert.
#[tokio::test]
async fn ac_p5_t18_pending_page_tells_what_visitors_see() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let public = app_serving(&pool, web::BotSource::Live, Some(pool.clone()))?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    seed(&pool, agent).await?;
    sqlx::query("DELETE FROM bot_draft").execute(&pool).await?;
    online(&pool, agent).await?;
    let (_, html) = get(&public, "/bot", &cookie, "fr").await?;
    assert!(html.contains("Le bot est arrêté : les visiteurs voient le formulaire."), "{html}");
    sqlx::query("UPDATE bot_live SET state = 'running'").execute(&pool).await?;
    let (_, html) = get(&app, "/bot", &cookie, "fr").await?;
    assert!(html.contains("Le bot n’est pas ouvert sur le site : les visiteurs voient le formulaire."), "{html}");
    let (_, html) = get(&public, "/bot", &cookie, "fr").await?;
    assert!(html.contains("Les visiteurs voient la version en ligne."), "{html}");
    // Le bot d'exemple passe devant ; sans page publique, personne ne voit rien, même en ligne.
    let example = app_serving(&pool, web::BotSource::Example, Some(pool.clone()))?;
    let closed = app_with(&pool, None, web::BotSource::Live, Some(pool.clone()))?;
    let drawn = "Les visiteurs ne la voient pas encore";
    for (site, said, stopped) in [
        (
            &example,
            "Le site montre le bot d’exemple aux visiteurs.",
            "Le bot est arrêté, et le site montre le bot d’exemple aux visiteurs.",
        ),
        (
            &closed,
            "La page publique est fermée : les visiteurs ne voient ni le bot ni le formulaire.",
            "Le bot est arrêté, et la page publique est fermée.",
        ),
    ] {
        for (state, line, other) in [("running", drawn, stopped), ("stopped", stopped, drawn)] {
            sqlx::query("UPDATE bot_live SET state = $1").bind(state).execute(&pool).await?;
            let (_, html) = get(site, "/bot", &cookie, "fr").await?;
            assert!(html.contains(said), "{state} : {html}");
            let (_, live) = get(site, "/bot?version=live", &cookie, "fr").await?;
            assert!(live.contains(line) && !live.contains(other), "{state} : {live}");
        }
    }
    let (_, live) = get(&app, "/bot?version=live", &cookie, "fr").await?;
    assert!(live.contains("Le bot est arrêté : les visiteurs voient le formulaire."), "{live}");
    Ok(())
}

/// Un texte s'écrit là où on le lit : le dessin nomme le champ de la langue qu'il montre, pour qui modifie le bot seulement.
#[tokio::test]
async fn ac_p5_t18_drawn_text_names_its_field() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "admin").await?;
    let (_, reader) = signed_in(&pool, "agent").await?;
    let blocks = r#"[{"id":1,"type":"start","next":2},
        {"id":2,"type":"buttons","text":{"fr":"Quel souci ?"},"buttons":[{"label":{"ar":"نعم","fr":"Oui"},"next":3},{"label":{"ar":"لا"},"next":4}]},
        {"id":3,"type":"team"},
        {"id":4,"type":"question","name":"Prénom","answer":"short_text","text":{"fr":"Votre prénom ?"},"fallback":{},"received":3,"skipped":3}]"#;
    let plan = format!(
        r#"{{"format":3,"flows":[{{"id":1,"name":"Essai","kind":"default","blocks":{blocks}}}],"responses":[]}}"#
    );
    sqlx::query("INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at) VALUES (1, 3, 0, 200, 2, $1, $2::uuid, now())")
        .bind(&plan)
        .bind(agent.as_uuid().to_string())
        .execute(&pool)
        .await?;
    let (_, html) = get(&app, "/bot", &cookie, "en").await?;
    for field in ["champ-2-text-fr", "champ-2-button-0-fr", "champ-2-button-1-ar", "champ-4-text-fr"] {
        assert!(html.contains(&format!(r#"data-ecrit="{field}""#)), "{field} : {html}");
    }
    assert_eq!(html.matches("data-ecrit=").count(), 4, "rien à écrire sur l'équipe ni le Début");
    // La fiche se nomme par ce que dit le bloc, et par sa sorte quand il ne dit rien.
    assert!(html.contains(r#"<h2 id="fiche-2-nom" data-court="Quel souci ?">"#), "{html}");
    assert!(!html.contains(r#"data-court="""#) && html.contains(r#"<h2 id="fiche-3-nom" data-court=""#), "{html}");
    let (_, html) = get(&app, "/bot", &reader, "fr").await?;
    assert!(!html.contains("data-ecrit=") && !html.contains("bloc-menu") && html.contains(r#"id="touches""#), "{html}");
    Ok(())
}

/// La ligne de la couche choisie sur le bloc `id`.
fn mark(html: &str, id: u32) -> R<Option<&str>> {
    let line = block(html, id)?.split(r#"<p class="bloc-couche""#).nth(1).and_then(|rest| rest.split("</p>").next());
    Ok(line.and_then(|line| line.rsplit("<span>").next()).map(|text| text.trim_end_matches("</span>")))
}

/// P1-T31 : les couches sont dans la rangée du dessin et, pour le téléphone, dans « Gérer le bot » ; sans ce menu, ou sur
/// l'exemple, rien n'y est rangé.
#[tokio::test]
async fn ac_p1_t31_layers_are_also_in_the_bot_menu() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    let (_, example) = get(&app, "/bot?version=example", &cookie, "fr").await?;
    assert!(example.contains(r#"id="bloc-1""#) && !example.contains("couches"), "{example}");
    seed(&pool, agent).await?;
    let (_, html) = get(&app, "/bot?layer=changes", &cookie, "fr").await?;
    let menu = html.split_once(r#"id="bot-gerer""#).and_then(|(_, s)| s.split_once("</details>")).ok_or("menu")?.0;
    let row =
        html.split_once(r#"<nav class="bascule couches""#).and_then(|(_, s)| s.split_once("</nav>")).ok_or("rangée")?.0;
    for place in [menu, row] {
        assert!(place.contains(r#"<span class="ici" aria-current="page">Changements</span>"#), "{place}");
        for other in ["texts", "translations", "figures"] {
            assert!(place.contains(&format!("href=\"/bot?flow=1&#38;layer={other}\"")), "{other} : {place}");
        }
    }
    // L'observateur n'a pas ce menu : il garde la rangée. Une version de l'historique n'a pas de couche.
    sqlx::query("DELETE FROM bot_draft").execute(&pool).await?;
    online(&pool, agent).await?;
    let (_, viewer) = signed_in(&pool, "viewer").await?;
    let (_, html) = get(&app, "/bot", &viewer, "fr").await?;
    assert!(!html.contains("bot-gerer") && html.contains(r#"<nav class="bascule couches""#), "{html}");
    let (_, held) = get(&app, "/bot?version=1", &cookie, "fr").await?;
    assert!(held.contains("bot-gerer") && !held.contains("couches"), "{held}");
    Ok(())
}

#[tokio::test]
async fn ac_p5_t11_translations_layer() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    let (_, example) = get(&app, "/bot?layer=translations", &cookie, "fr").await?;
    assert!(!example.contains("bloc-couche") && !example.contains("layer="), "{example}");
    seed(&pool, agent).await?;
    let (_, plain) = get(&app, "/bot?layer=autre", &cookie, "fr").await?;
    assert!(!plain.contains("bloc-couche") && plain.contains(r#"aria-current="page">Textes</span>"#), "{plain}");
    let (_, html) = get(&app, "/bot?layer=translations", &cookie, "fr").await?;
    for (id, wanted) in [
        (1, None),
        (2, Some("Manque : Anglais")),
        (4, Some("Manque : Français, Arabe, Anglais")),
        (5, Some("Manque : Arabe, Anglais")),
        (7, None),
        (9, Some("Manque : Arabe, Anglais")),
        (10, None),
        (15, Some("Manque : Arabe, Anglais")),
        // Un article retiré est une erreur, pas une traduction qui manque.
        (16, None),
    ] {
        assert_eq!(mark(&html, id)?, wanted, "bloc {id} : {html}");
    }
    assert!(html.contains("Blocs à traduire : 6."), "{html}");
    // Dans la liste aussi, une fois par bloc, sans la répéter sur un renvoi.
    let plan = html.split(r#"<div id="plan""#).nth(1).and_then(|rest| rest.split("<aside").next()).ok_or("plan")?;
    assert_eq!(plan.matches("</span> Manque : ").count(), 6, "{plan}");
    // Une ligne de plus, 28 px ; l'erreur garde la sienne.
    assert!(block(&html, 4)?.contains(r#"data-height="230""#), "{html}");
    // Une traduction plus ancienne que son original.
    for (lang, revision) in [("en", 1), ("fr", 2)] {
        sqlx::query(
            "INSERT INTO response_revisions (response_id, lang, revision, body, author_id, created_at)
             VALUES ('0190a8f0-0000-7000-8000-00000000000a', $1, $2, 'Open it.', $3::uuid, now())",
        )
        .bind(lang)
        .bind(revision)
        .bind(agent.to_string())
        .execute(&pool)
        .await?;
    }
    let (_, late) = get(&app, "/bot?layer=translations", &cookie, "fr").await?;
    assert_eq!(mark(&late, 5)?, Some("Manque : Arabe · À revoir : Anglais"), "{late}");
    // Un autre parcours garde la couche ; une autre couche garde le parcours.
    assert!(html.contains(r#"href="/bot?flow=2&#38;layer=translations""#), "{html}");
    let (_, sub) = get(&app, "/bot?flow=2&layer=translations", &cookie, "fr").await?;
    assert!(sub.contains(r#"href="/bot?flow=2&#38;layer=changes""#), "{sub}");
    Ok(())
}

#[tokio::test]
async fn ac_p5_t11_changes_layer() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (agent, cookie) = signed_in(&pool, "agent").await?;
    seed(&pool, agent).await?;
    let changes = "/bot?layer=changes";
    let (_, html) = get(&app, changes, &cookie, "fr").await?;
    assert!(html.contains("Rien n’est encore en ligne") && !html.contains("bloc-couche"), "{html}");
    sqlx::query("DELETE FROM bot_draft").execute(&pool).await?;
    online(&pool, agent).await?;
    sqlx::query("UPDATE bot_draft SET plan = replace(plan, 'Pas encore en ligne', 'Quel souci ?')")
        .execute(&pool)
        .await?;
    // Une traduction hors des langues servies n'est pas un changement.
    let revise = "INSERT INTO response_revisions (response_id, lang, revision, body, author_id, created_at)
         VALUES ('0190a8f0-0000-7000-8000-00000000000a', $1, $2, $3, $4::uuid, now())";
    let write = |lang: &'static str, revision: i32, body: &'static str| {
        sqlx::query(revise).bind(lang).bind(revision).bind(body).bind(agent.to_string()).execute(&pool)
    };
    write("en", 1, "Open it.").await?;
    let (_, html) = get(&app, changes, &cookie, "fr").await?;
    assert!(
        html.contains("Aucun changement depuis la dernière mise en ligne.") && !html.contains("bloc-couche"),
        "{html}"
    );
    // Un texte du bot, celui d'une réponse, le nom du parcours et un bloc de plus.
    write("fr", 2, "Ouvrez votre compte.").await?;
    sqlx::query(
        r#"UPDATE bot_draft SET next_id = 6, plan = regexp_replace(
         replace(replace(plan, 'Quel souci ?', 'Lequel ?'), 'Accueil', 'Entrée'),
         '\{\s*"id":\s*4,\s*"type":\s*"team"\s*\}', '\&, {"id":5,"type":"team"}')"#,
    )
    .execute(&pool)
    .await?;
    let (_, html) = get(&app, changes, &cookie, "fr").await?;
    for (id, wanted) in
        [(1, None), (2, Some("Modifié : Texte")), (3, Some("Modifié : Texte")), (4, None), (5, Some("Ajouté"))]
    {
        assert_eq!(mark(&html, id)?, wanted, "bloc {id} : {html}");
    }
    assert!(html.contains("mise en ligne : 4.") && html.contains("Ailleurs que sur ces blocs : 1<"), "{html}");
    let told = sheet(&html, 2)?;
    assert!(told.contains("<bdi>Quel souci ?</bdi></del>") && told.contains("<bdi>Lequel ?</bdi></ins>"), "{told}");
    assert!(sheet(&html, 3)?.contains("<bdi>Ouvrez votre compte.</bdi></ins>"), "{html}");
    let (_, texts) = get(&app, "/bot", &cookie, "fr").await?;
    assert!(!sheet(&texts, 2)?.contains("</del>"), "{texts}");
    let (_, live) = get(&app, "/bot?version=live&layer=changes", &cookie, "fr").await?;
    assert!(!live.contains("Lequel ?") && !live.contains("layer=changes") && !live.contains("bloc-couche"), "{live}");
    // Une réponse que le brouillon ne cite plus garde son titre ; abîmée, elle n'empêche pas de comparer.
    sqlx::query(
        r#"UPDATE bot_draft SET plan = regexp_replace(plan, '"type":\s*"answer",\s*"response":\s*"[^"]*"', '"type":"team"')"#,
    )
    .execute(&pool)
    .await?;
    let (_, html) = get(&app, changes, &cookie, "fr").await?;
    let elsewhere = |html: &str| -> R<String> {
        let told = html.split_once("Ailleurs que sur ces blocs").and_then(|(_, rest)| rest.split("</details>").next());
        Ok(told.ok_or("ailleurs")?.to_owned())
    };
    assert!(elsewhere(&html)?.contains("Titre changé depuis"), "{html}");
    let kept: Vec<(String, i32, String)> =
        sqlx::query_as("SELECT lang, revision, body FROM response_revisions").fetch_all(&pool).await?;
    sqlx::query("UPDATE response_revisions SET body = E'\\x01'").execute(&pool).await?;
    let (status, html) = get(&app, changes, &cookie, "fr").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(elsewhere(&html)?.contains("Introuvable"), "{html}");
    // Citée, elle ne laisse rien comparer, et la page le dit.
    sqlx::query(
        r#"UPDATE bot_draft SET plan = regexp_replace(plan, '"type":\s*"team"',
         '"type":"answer","response":"0190a8f0-0000-7000-8000-00000000000a"')"#,
    )
    .execute(&pool)
    .await?;
    let (_, html) = get(&app, changes, &cookie, "fr").await?;
    assert!(html.contains("Comparaison impossible") && !html.contains("bloc-couche"), "{html}");
    for (lang, revision, body) in kept {
        sqlx::query("UPDATE response_revisions SET body = $3 WHERE lang = $1 AND revision = $2")
            .bind(lang)
            .bind(revision)
            .bind(body)
            .execute(&pool)
            .await?;
    }
    // La version en ligne ne se lit plus.
    sqlx::query("ALTER TABLE bot_versions DISABLE TRIGGER USER").execute(&pool).await?;
    sqlx::query("UPDATE bot_versions SET note = 'réécrite'").execute(&pool).await?;
    let (_, html) = get(&app, changes, &cookie, "fr").await?;
    assert!(html.contains("modifiée hors de l’outil") && !html.contains("bloc-couche"), "{html}");
    Ok(())
}

/// « Avant », dans la couche « Changements » : la version en ligne, avec ce qui va disparaître, en lecture seule même pour qui modifie.
#[tokio::test]
async fn ac_p5_t12_changes_seen_from_the_version_online() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (editor, cookie) = signed_in(&pool, "admin").await?;
    seed(&pool, editor).await?;
    let (_, never) = get(&app, "/bot?layer=changes&side=before", &cookie, "fr").await?;
    assert!(never.contains("Rien n’est encore en ligne") && !never.contains("side=before"), "{never}");
    sqlx::query("DELETE FROM bot_draft").execute(&pool).await?;
    online(&pool, editor).await?;
    // Le bloc 3 laisse la réponse de la bibliothèque, dont le texte a changé depuis, pour l'équipe.
    sqlx::query(
        r#"UPDATE bot_draft SET plan = regexp_replace(replace(plan, 'Pas encore en ligne', 'Lequel ?'),
         '"type":\s*"answer",\s*"response":\s*"[^"]*"', '"type":"team"')"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query("UPDATE response_revisions SET body = 'Texte du jour', body_links = '[]'").execute(&pool).await?;
    // Une note est celle des changements en attente, pas de la version d'alors.
    sqlx::query("INSERT INTO bot_notes (block, text) VALUES (2, 'Entre nous')").execute(&pool).await?;
    let (_, after) = get(&app, "/bot?layer=changes", &cookie, "fr").await?;
    assert!(after.contains(r#"<a href="/bot?layer=changes&#38;side=before&#38;flow=1">Avant</a>"#), "{after}");
    assert!(after.contains("data-deplace") && block(&after, 2)?.contains("Lequel ?"), "{after}");
    let (_, before) = get(&app, "/bot?layer=changes&side=before&flow=1", &cookie, "fr").await?;
    assert!(after.contains("Entre nous") && !before.contains("Entre nous"), "{before}");
    assert!(block(&before, 2)?.contains("Quel souci ?") && !block(&before, 2)?.contains("Lequel ?"), "{before}");
    assert!(mark(&before, 2)?.is_some_and(|told| told.starts_with("Modifié")), "{before}");
    let panel = sheet(&before, 3)?;
    assert!(panel.contains("Ouvrez") && !panel.contains("Texte du jour"), "le texte d'alors : {panel}");
    assert!(before.contains(r#"<a href="/bot?layer=changes&#38;flow=1">Après</a>"#), "{before}");
    assert!(before.contains("La dernière version mise en ligne, avant les changements"), "{before}");
    // P5-T18 : un parcours né depuis n'existe pas « Avant ». La page le dit, et « Après » y ramène.
    let (_, newer) = get(&app, "/bot?layer=changes&side=before&flow=7", &cookie, "fr").await?;
    assert!(newer.contains("Le parcours demandé n’existe pas de ce côté : voici"), "{newer}");
    assert!(newer.contains(r#"<a href="/bot?layer=changes&#38;flow=7">Après</a>"#), "{newer}");
    assert!(!before.contains("n’existe pas de ce côté"), "{before}");
    for never in ["data-deplace", "waqf-gestes", "waqf-collegues", r#"name="apercu""#, r#"id="a-corriger""#] {
        assert!(!before.contains(never), "{never} : {before}");
    }
    // Ouverte depuis l'historique, la version montre elle aussi le texte d'alors.
    let (_, held) = get(&app, "/bot?version=1", &cookie, "fr").await?;
    let panel = sheet(&held, 3)?;
    assert!(panel.contains("Ouvrez") && !panel.contains("Texte du jour"), "{panel}");
    // La réponse ne se lit plus aujourd'hui : la version garde son texte, seul le titre du jour manque.
    sqlx::query("UPDATE response_revisions SET body = E'\\x01'").execute(&pool).await?;
    let (_, unread) = get(&app, "/bot?layer=changes&side=before&flow=1", &cookie, "fr").await?;
    let panel = sheet(&unread, 3)?;
    assert!(panel.contains("Introuvable") && panel.contains("Ouvrez"), "{panel}");
    let (_, held) = get(&app, "/bot?version=1", &cookie, "fr").await?;
    let panel = sheet(&held, 3)?;
    assert!(panel.contains("Introuvable") && panel.contains("Ouvrez"), "sans comparaison : {panel}");
    // Deux versions demandées : la version en ligne l'emporte, avec ses couches.
    let (_, live) = get(&app, "/bot?version=1&version=live", &cookie, "fr").await?;
    assert!(live.contains("version=live&#38;layer=") && !live.contains("version=1"), "{live}");
    let (_, other) = get(&app, "/bot?layer=changes&side=after", &cookie, "fr").await?;
    assert!(block(&other, 2)?.contains("Lequel ?"), "un autre côté se lit « Après » : {other}");
    let (_, texts) = get(&app, "/bot?side=before", &cookie, "fr").await?;
    assert!(texts.contains("data-deplace") && !texts.contains("side=before"), "{texts}");
    Ok(())
}
