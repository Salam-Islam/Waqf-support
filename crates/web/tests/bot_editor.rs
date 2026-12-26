//! P5-T11 : page `/bot`, un parcours du bot dessiné (BOT §16 et §17), sur une vraie base. La géométrie est essayée dans
//! `web::bot_canvas`, les gestes (zoom, déplacement, mini-carte) dans `e2e/tests/editeur.spec.ts`.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::{AgentId, Timestamp};
use sqlx::PgPool;
use store::sessions;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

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
    Ok(web::router(settings, pool.clone(), Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?)))?)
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
    Ok(from.split(r#"<li class="bloc""#).next().unwrap_or_default())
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

/// Bot vide : l'exemple, dit comme tel. Rien n'est posé par un attribut `style=`, que la CSP refuse.
#[tokio::test]
async fn ac_p5_t11_empty_bot_shows_the_example() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, cookie) = signed_in(&pool, "agent").await?;
    let (status, html) = get(&app, "/bot", &cookie, "fr").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Votre bot est encore vide."), "{html}");
    assert!(block(&html, 4)?.contains("Ouvrir un compte"), "titre de la réponse de l'exemple");
    assert!(html.contains(r#"src="/static/waqf-canevas.js""#) && !html.contains(" style="), "{html}");
    assert!(html.contains(r#"<li><a class="rail-lien" href="/bot" aria-current="true">"#), "{html}");
    let (_, inbox) = get(&app, "/inbox", &cookie, "fr").await?;
    assert!(!inbox.contains("waqf-canevas.js"), "script chargé sur sa page seulement");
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
    assert!(html.contains("Les visiteurs voient la version en ligne.") && !html.contains("encore vide"), "{html}");
    for (id, wanted) in [
        (1, vec!["<span>Début</span>"]),
        (2, vec!["Question : <bdi>Prénom</bdi>", "Votre prénom ?", ">Répondu<span", ">Passé<span"]),
        (3, vec!["Message", "Merci <b>Prénom</b>, &#60;i&#62;bienvenue&#60;/i&#62;."]),
        (4, vec!["Boutons", "Quel souci ?", ">Connexion<span", ">À écrire<span", ">Autre<span"]),
        (5, vec!["<span>Réponse</span>", "Retrouver son accès"]),
        (6, vec!["Introuvable"]),
        (7, vec!["Aller à un sous-parcours", "Vérifier", ">Réglé<span", ">Pas réglé<span"]),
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
        (1, "2", vec!["mène à Question : Prénom<"]),
        (
            2,
            "3 4",
            vec!["Répondu<span class=\"visually-hidden\"> : mène à Message : Merci Prénom, &#60;i&#62;bien", "Passé<"],
        ),
        (
            4,
            "5 7",
            vec!["mène à Réponse : Retrouver son accès<", "À écrire<span class=\"visually-hidden\"> : à relier<"],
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
    assert!(sub.contains(r#"aria-current="page"><bdi>Vérifier</bdi> (sous-parcours)</span>"#), "{sub}");
    assert!(sub.contains(r#"<a href="/bot?flow=1"><bdi>Accueil &#60;b&#62;</bdi></a></span>"#), "{sub}");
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
    }
    // Le titre d'une page dépubliée ne se montre plus.
    sqlx::query("UPDATE articles SET status = 'draft', live_version = NULL").execute(&pool).await?;
    let (_, html) = get(&app, "/bot", &cookie, "fr").await?;
    assert!(block(&html, 16)?.contains("Introuvable") && !html.contains("Veille"), "{html}");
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

/// Les changements en attente ne se montrent qu'à qui suit le bot (D8, BOT §10).
#[tokio::test]
async fn ac_p5_t11_only_for_who_follows_the_bot() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (_, viewer) = signed_in(&pool, "viewer").await?;
    assert_eq!(get(&app, "/bot", &viewer, "fr").await?.0, StatusCode::NOT_FOUND);
    assert!(!get(&app, "/inbox", &viewer, "fr").await?.1.contains(r#"href="/bot""#));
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
    assert!(page.contains("Voici un exemple"), "aucun parcours");
    sqlx::query("UPDATE bot_draft SET plan = '{}'").execute(&pool).await?;
    assert_eq!(get(&app, "/bot", &cookie, "fr").await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}
