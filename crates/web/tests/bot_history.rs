//! P5-T5c : historique du bot (`/bot/history`), sur une vraie base : qui le lit, ce qu'il montre, ce qui a changé entre
//! deux versions, et une version caviardée ou réécrite.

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

async fn signed_in(pool: &PgPool, role: &str) -> R<(String, String)> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1 || '@example.org', 'Aïcha <' || $1 || '>', $1::agent_role) RETURNING id::text",
    )
    .bind(role)
    .fetch_one(pool)
    .await?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, AgentId::parse(&id)?, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok((id, format!("__Host-sid={}", token.as_str())))
}

async fn get(app: &Router, uri: &str, cookie: &str, lang: &str) -> R<(StatusCode, String)> {
    let req = Request::get(uri).header(header::COOKIE, cookie).header(header::ACCEPT_LANGUAGE, lang);
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 23).await?.to_vec())?))
}

const FIRST: &str = r#"{"format":3,"flows":[{"id":1,"name":"Accueil","kind":"default","blocks":[
    {"id":1,"type":"start","next":2},
    {"id":2,"type":"buttons","text":{"fr":"Quel <b>souci</b> ?"},"buttons":[{"label":{"fr":"Accès"},"next":3},{"label":{"fr":"Autre"},"next":4}]},
    {"id":3,"type":"message","text":{"fr":"Un instant."},"next":4},
    {"id":4,"type":"team"}]}],"responses":[]}"#;

const SECOND: &str = r#"{"format":3,"flows":[{"id":1,"name":"Accueil","kind":"default","blocks":[
    {"id":1,"type":"start","next":2},
    {"id":2,"type":"buttons","text":{"fr":"Quel <i>besoin</i> ?","ar":"ما المشكلة؟"},"buttons":[{"label":{"fr":"Accès"},"next":4},{"label":{"fr":"Autre"},"next":4}]},
    {"id":4,"type":"team"}]}],"responses":[]}"#;

/// Une version aux empreintes exactes, désignée ; `number` 1 : la première, sans auteur.
async fn version(pool: &PgPool, number: i64, author: &str, languages: &[&str], texts: &str) -> R {
    let origin = if number == 1 { "first" } else { "publish" };
    sqlx::query(
        "INSERT INTO bot_versions (number, origin, languages, plan, texts, content_digest, record_digest, note, author_id, created_at)
         SELECT $1, $2, $3, '', t, c,
                sha256(convert_to('waqf-bot-version/1' || chr(10) || $1 || chr(10) || $2 || chr(10), 'UTF8') || c || convert_to('Note <' || $1 || '>', 'UTF8')),
                'Note <' || $1 || '>', CASE WHEN $1 > 1 THEN $5::uuid END, '2026-12-26 10:05:00Z'
         FROM (SELECT t, sha256(convert_to('waqf-bot-content/format-3' || chr(10) || array_to_string($3, ',') || ',' || chr(10) || t, 'UTF8')) AS c
               FROM (SELECT $4::text AS t) AS texts) AS content",
    )
    .bind(number)
    .bind(origin)
    .bind(languages)
    .bind(texts)
    .bind(author)
    .execute(pool)
    .await?;
    sqlx::query("UPDATE bot_live SET version = $1").bind(number).execute(pool).await?;
    Ok(())
}

/// D8 : l'agent, pas l'observateur ; aucune version : dit simplement.
#[tokio::test]
async fn ac_p5_t5_history_needs_follow_right() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (author, agent) = signed_in(&pool, "agent").await?;
    let (_, viewer) = signed_in(&pool, "viewer").await?;
    let (status, html) = get(&app, "/bot/history", &agent, "fr").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Le bot n’a pas encore été mis en ligne."), "{html}");
    assert!(get(&app, "/bot", &agent, "fr").await?.1.contains(r#"href="/bot/history""#));
    version(&pool, 1, &author, &["fr"], FIRST).await?;
    for uri in ["/bot/history", "/bot/history/1"] {
        assert_eq!(get(&app, uri, &viewer, "fr").await?.0, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(get(&app, uri, &agent, "fr").await?.0, StatusCode::OK, "{uri}");
    }
    for uri in [
        "/bot/history/0",
        "/bot/history/2",
        "/bot/history/x",
        "/bot/history?before=x",
        "/bot/history/18446744073709551615",
    ] {
        assert_eq!(get(&app, uri, &agent, "fr").await?.0, StatusCode::NOT_FOUND, "{uri}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p5_t5_history_says_who_when_and_what_changed() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (author, agent) = signed_in(&pool, "agent").await?;
    version(&pool, 1, &author, &["fr"], FIRST).await?;
    version(&pool, 2, &author, &["fr", "ar"], SECOND).await?;
    let (_, list) = get(&app, "/bot/history", &agent, "fr").await?;
    let (two, one) = (list.find("/bot/history/2").ok_or("2")?, list.find("/bot/history/1").ok_or("1")?);
    assert!(two < one, "la plus récente d'abord");
    assert_eq!(list.matches("version en place").count(), 1);
    assert!(list.find("version en place").is_some_and(|at| two < at && at < one));
    for said in [
        "Première version",
        "Mise en ligne",
        r#"datetime="2026-12-26T10:05Z""#,
        "Note &#60;2&#62;",
        "Aïcha &#60;agent&#62;",
        "Français, Arabe",
    ] {
        assert!(list.contains(said), "{said} : {list}");
    }
    assert!(!list.contains("Note <2>"));

    let (_, html) = get(&app, "/bot/history/2", &agent, "fr").await?;
    assert!(html.contains("Ce qui change depuis la version 1"), "{html}");
    let changes = html.split(r#"<ul class="ecarts"#).nth(1).ok_or("écarts")?;
    let blocks: Vec<&str> = changes.split("<li>").skip(1).collect();
    assert_eq!(blocks.len(), 3, "langues, boutons, message retiré : {changes}");
    let [languages, buttons, message] = blocks.as_slice() else { return Err("écarts".into()) };
    assert!(
        languages.contains("Langues servies")
            && languages.contains("Français</bdi></del>")
            && languages.contains("Français, Arabe</bdi></ins>")
    );
    // Le balisage du bot reste du texte.
    assert!(
        buttons.contains("Quel &#60;b&#62;souci&#60;/b&#62; ?</bdi></del>")
            && buttons.contains("Quel &#60;i&#62;besoin&#60;/i&#62; ?</bdi></ins>"),
        "{buttons}"
    );
    assert!(
        buttons.contains(r#"<dd lang="ar" dir="rtl">"#) && buttons.contains("ما المشكلة؟</bdi></ins>"),
        "{buttons}"
    );
    assert!(
        buttons.contains("« Accès » mène à")
            && buttons.contains("Message « Un instant. »</bdi></del>")
            && buttons.contains("Écrire à l’équipe</bdi></ins>"),
        "{buttons}"
    );
    assert!(!buttons.contains("« Autre » mène à"), "rien n'a changé là : {buttons}");
    assert!(
        message.contains("retiré") && message.contains("Un instant.</bdi></del>") && !message.contains("<ins>"),
        "{message}"
    );

    // La première montre tout son contenu.
    let (_, html) = get(&app, "/bot/history/1", &agent, "fr").await?;
    assert!(
        html.contains("<h2>Contenu</h2>") && html.contains("Un instant.</bdi></ins>") && !html.contains("<del>"),
        "{html}"
    );
    let (_, html) = get(&app, "/bot/history/2", &agent, "ar").await?;
    assert!(html.contains(r#"dir="rtl""#) && html.contains("ما تغيّر منذ النسخة 1"), "{html}");
    Ok(())
}

/// Une version caviardée ne montre rien d'elle ; la suivante donne tout son contenu. Une ligne réécrite en base le dit.
#[tokio::test]
async fn ac_p5_t5_redacted_or_altered_version_shows_no_text() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (author, agent) = signed_in(&pool, "agent").await?;
    version(&pool, 1, &author, &["fr"], FIRST).await?;
    version(&pool, 2, &author, &["fr"], SECOND).await?;
    version(&pool, 3, &author, &["fr"], SECOND).await?;
    let (_, html) = get(&app, "/bot/history/3", &agent, "fr").await?;
    assert!(html.contains("Rien ne change pour les visiteurs."), "{html}");

    sqlx::query("UPDATE bot_versions SET texts = '', plan = '', note = '', redacted_at = now() WHERE number = 1")
        .execute(&pool)
        .await?;
    let (_, html) = get(&app, "/bot/history/1", &agent, "fr").await?;
    assert!(html.contains("Les textes de cette version ont été effacés.") && !html.contains("ecarts"), "{html}");
    let (_, html) = get(&app, "/bot/history/2", &agent, "fr").await?;
    assert!(
        html.contains("La version d’avant ne se lit plus") && html.contains("besoin&#60;/i&#62; ?</bdi></ins>"),
        "{html}"
    );

    // Texte seul réécrit, puis note seule : l'empreinte de chacun ne correspond plus.
    for sql in [
        "UPDATE bot_versions SET texts = replace(texts, 'besoin', 'piège') WHERE number = 2",
        "UPDATE bot_versions SET note = 'piège', origin = 'rollback' WHERE number = 3",
    ] {
        sqlx::query(sql).execute(&pool).await?;
    }
    for uri in ["/bot/history/2", "/bot/history/3"] {
        let (status, html) = get(&app, uri, &agent, "fr").await?;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("a été modifiée hors de l’outil") && !html.contains("ecarts"), "{uri} : {html}");
        for hidden in ["piège", "Note &#60;", "Retour à une version", "Mise en ligne"] {
            assert!(!html.contains(hidden), "{uri}, {hidden} : {html}");
        }
    }
    let (_, list) = get(&app, "/bot/history", &agent, "fr").await?;
    assert_eq!(list.matches("a été modifiée hors de l’outil").count(), 1, "{list}");
    assert!(!list.contains("piège") && !list.contains("Retour à une version"), "{list}");
    Ok(())
}

#[tokio::test]
async fn ac_p5_t5_history_is_paged() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (author, agent) = signed_in(&pool, "agent").await?;
    for number in 1..=50 {
        version(&pool, number, &author, &["fr"], FIRST).await?;
    }
    let (_, html) = get(&app, "/bot/history", &agent, "fr").await?;
    assert!(html.contains(r#"href="/bot/history/1""#) && !html.contains("before="), "50 tiennent sur une page");
    version(&pool, 51, &author, &["fr"], FIRST).await?;
    let (_, html) = get(&app, "/bot/history", &agent, "fr").await?;
    assert!(html.contains(r#"href="/bot/history?before=2""#) && !html.contains(r#"href="/bot/history/1""#), "{html}");
    let (_, html) = get(&app, "/bot/history?before=2", &agent, "fr").await?;
    assert!(
        html.contains(r#"href="/bot/history/1""#)
            && !html.contains(r#"href="/bot/history/2""#)
            && !html.contains("before="),
        "{html}"
    );
    Ok(())
}

/// Ce qu'une version cite est nommé par son titre ; une base qui ne répond pas est une erreur, jamais une page vide.
#[tokio::test]
async fn ac_p5_t5_history_names_what_a_version_cites() -> R {
    const ANSWER: &str = "0190a8f0-0000-7000-8000-00000000000a";
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (author, agent) = signed_in(&pool, "agent").await?;
    sqlx::query(
        "INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at)
         VALUES ($1::uuid, 'Retrouver son accès', 'public', $2::uuid, now(), now())",
    )
    .bind(ANSWER)
    .bind(&author)
    .execute(&pool)
    .await?;
    let texts = format!(
        r#"{{"format":3,"flows":[{{"id":1,"name":"Accueil","kind":"default","blocks":[{{"id":1,"type":"start","next":2}},{{"id":2,"type":"answer","response":"{ANSWER}"}}]}}],
        "responses":[{{"id":"{ANSWER}","title":"Ancien titre","official":false,"texts":{{"fr":"Suivez le lien."}}}}]}}"#
    );
    version(&pool, 1, &author, &["fr"], &texts).await?;
    let (status, html) = get(&app, "/bot/history/1", &agent, "fr").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Texte de la réponse « Retrouver son accès »") && !html.contains("Introuvable"), "{html}");
    sqlx::query("ALTER TABLE bot_versions RENAME TO ailleurs").execute(&pool).await?;
    for uri in ["/bot/history", "/bot/history/1"] {
        assert_eq!(get(&app, uri, &agent, "fr").await?.0, StatusCode::INTERNAL_SERVER_ERROR, "{uri}");
    }
    Ok(())
}

/// Le dessin du bloc `id`, jusqu'au suivant.
fn drawn(html: &str, id: u32) -> R<&str> {
    let (_, rest) = html.split_once(&format!(r#"id="bloc-{id}""#)).ok_or_else(|| format!("bloc {id} : {html}"))?;
    rest.split(r#"<li class="bloc""#).next().ok_or_else(|| "bloc".into())
}

/// Une version se dessine comme elle était, comparée à la précédente ; « Avant » montre l'autre côté, avec ce qui a disparu.
#[tokio::test]
async fn ac_p5_t12_version_drawn_against_the_one_before() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (author, agent) = signed_in(&pool, "agent").await?;
    let (_, viewer) = signed_in(&pool, "viewer").await?;
    version(&pool, 1, &author, &["fr"], FIRST).await?;
    version(&pool, 2, &author, &["fr", "ar"], SECOND).await?;
    let (status, after) = get(&app, "/bot?version=2", &agent, "fr").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(drawn(&after, 2)?.contains("Quel &#60;i&#62;besoin&#60;/i&#62; ?"), "{after}");
    assert!(drawn(&after, 2)?.contains("<span>Modifié : "), "{after}");
    assert!(!after.contains(r#"id="bloc-3""#), "retiré : {after}");
    assert!(after.contains("Cette version, comparée à la version 1.") && after.contains("Changements : 3."), "{after}");
    assert!(after.contains(r#"href="/bot/history/2""#), "retour à la liste : {after}");
    // Dans son propre panneau, un changement ne mène pas à lui-même.
    let own = after.split(r#"<section id="fiche-2""#).nth(1).and_then(|rest| rest.split("</section>").next());
    let own = own.ok_or("panneau")?;
    assert!(own.contains("Quel &#60;b&#62;souci") && !own.contains("#ouvrir-2"), "{own}");
    // Ce qui n'est plus là se trouve de l'autre côté.
    assert!(after.contains(r##"href="/bot?version=2&#38;side=before&#38;flow=1#ouvrir-3""##), "{after}");
    let (_, before) = get(&app, "/bot?version=2&side=before&flow=1", &agent, "fr").await?;
    assert!(
        drawn(&before, 3)?.contains("<span>Retiré</span>") && drawn(&before, 3)?.contains("Un instant."),
        "{before}"
    );
    assert!(drawn(&before, 2)?.contains("Quel &#60;b&#62;souci&#60;/b&#62; ?"), "{before}");
    assert!(before.contains("La version 1, avant les changements de la suivante."), "{before}");
    assert!(before.contains(r#"<a href="/bot?version=2&#38;flow=1">Après</a>"#), "{before}");
    // La lecture seule : ni champ, ni geste, ni aperçu, ni autre couche.
    for html in [&after, &before] {
        for never in ["data-deplace", "waqf-gestes", r#"name="apercu""#, "layer=", "/bot/report?", r#"id="a-corriger""#]
        {
            assert!(!html.contains(never), "{never} : {html}");
        }
    }
    let (_, first) = get(&app, "/bot?version=1&side=before", &agent, "fr").await?;
    assert!(first.contains("Première version : tout est nouveau.") && drawn(&first, 3).is_ok(), "{first}");
    assert!(!first.contains("side=before") && !first.contains("bloc-couche"), "{first}");
    for uri in ["/bot?version=3", "/bot?version=0", "/bot?version=18446744073709551615"] {
        assert_eq!(get(&app, uri, &agent, "fr").await?.0, StatusCode::NOT_FOUND, "{uri}");
    }
    assert_eq!(get(&app, "/bot?version=1", &viewer, "fr").await?.0, StatusCode::NOT_FOUND);
    Ok(())
}

/// Chaque changement mène à son bloc sur le dessin, du côté où il se voit.
#[tokio::test]
async fn ac_p5_t12_each_change_leads_to_the_drawing() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (author, agent) = signed_in(&pool, "agent").await?;
    version(&pool, 1, &author, &["fr"], FIRST).await?;
    version(&pool, 2, &author, &["fr", "ar"], SECOND).await?;
    let (_, html) = get(&app, "/bot/history/2", &agent, "fr").await?;
    for link in [
        r#"href="/bot?version=2""#,
        r##"href="/bot?version=2&#38;flow=1#ouvrir-2""##,
        r##"href="/bot?version=2&#38;side=before&#38;flow=1#ouvrir-3""##,
    ] {
        assert!(html.contains(link), "{link} : {html}");
    }
    let (_, first) = get(&app, "/bot/history/1", &agent, "fr").await?;
    assert!(first.contains(r##"href="/bot?version=1&#38;flow=1#ouvrir-3""##), "{first}");
    assert!(first.contains(r#"href="/bot?version=1&#38;flow=1""#), "le parcours : {first}");
    Ok(())
}

/// Effacée ou réécrite, une version ne se dessine pas ; la suivante se dessine sans comparaison.
#[tokio::test]
async fn ac_p5_t12_unreadable_version_is_not_drawn() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let (author, agent) = signed_in(&pool, "agent").await?;
    version(&pool, 1, &author, &["fr"], FIRST).await?;
    version(&pool, 2, &author, &["fr", "ar"], SECOND).await?;
    sqlx::query("ALTER TABLE bot_versions DISABLE TRIGGER USER").execute(&pool).await?;
    sqlx::query("UPDATE bot_versions SET texts = replace(texts, 'instant', 'moment') WHERE number = 1")
        .execute(&pool)
        .await?;
    let (status, html) = get(&app, "/bot?version=1", &agent, "fr").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("modifiée hors de l’outil") && !html.contains(r#"id="bloc-"#), "{html}");
    let (_, html) = get(&app, "/bot?version=2&side=before", &agent, "fr").await?;
    assert!(html.contains("La version d’avant ne se lit plus") && drawn(&html, 2).is_ok(), "{html}");
    assert!(!html.contains("side=before") && !html.contains("bloc-couche") && !html.contains("Un moment."), "{html}");
    assert!(!get(&app, "/bot/history/1", &agent, "fr").await?.1.contains("/bot?version=1"));
    Ok(())
}
