//! P2-T30 (F-CONV-2) : les événements dans le fil de la page d'une demande, sur une vraie base.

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

const ORIGIN: &str = "https://support.example.org";
/// En secondes ; midi, pour que les tests restent dans le même jour UTC.
const NOW: i64 = 1_796_126_400;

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
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW * 1_000_000)?));
    Ok(web::router(settings, pool.clone(), clock)?)
}

struct Page {
    pool: PgPool,
    app: Router,
    agent: String,
    conversation: String,
    number: i64,
    cookie: String,
    _db: testkit::db::TestDb,
}

async fn signed_in(pool: &PgPool, email: &str, name: &str, role: &str) -> R<(String, String)> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, $2, $3::agent_role) RETURNING id::text",
    )
    .bind(email)
    .bind(name)
    .bind(role)
    .fetch_one(pool)
    .await?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, AgentId::parse(&id)?, Timestamp::from_unix_micros(NOW * 1_000_000)?).await?;
    tx.commit().await?;
    Ok((id, format!("__Host-sid={}", token.as_str())))
}

async fn setup(name: &str) -> R<Page> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (agent, cookie) = signed_in(&pool, "a@example.org", name, "agent").await?;
    let (conversation, number): (String, i64) = sqlx::query_as(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Client') RETURNING id)
         INSERT INTO conversations (contact_id, channel, subject, status, status_since)
         SELECT id, 'email', 'Sujet', 'open', now() FROM c RETURNING id::text, number",
    )
    .fetch_one(&pool)
    .await?;
    Ok(Page { app: app(&pool)?, pool, agent, conversation, number, cookie, _db })
}

impl Page {
    /// Un message reçu, `age` secondes avant maintenant.
    async fn message(&self, age: i64) -> R {
        sqlx::query(
            "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
             SELECT id, 'inbound', contact_id, 'texte', to_timestamp($2::float8) FROM conversations WHERE id = $1::uuid",
        )
        .bind(&self.conversation)
        .bind((NOW - age) as f64)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn event(&self, age: i64, kind: &str, payload: &str) -> R<String> {
        let id = sqlx::query_scalar(
            "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, actor_id, at)
             VALUES ($1::uuid, $2, $3::jsonb, 'agent', $4::uuid, to_timestamp($5::float8)) RETURNING id::text",
        )
        .bind(&self.conversation)
        .bind(kind)
        .bind(payload)
        .bind(&self.agent)
        .bind((NOW - age) as f64)
        .fetch_one(&self.pool)
        .await?;
        Ok(id)
    }

    async fn priority(&self, age: i64) -> R<String> {
        self.event(age, "PriorityChanged", r#"{"priority":"high"}"#).await
    }

    /// Le fil seul de la page, dans la langue `lang`.
    async fn thread(&self, cookie: &str, lang: &str) -> R<String> {
        let req = Request::get(format!("/c/WS-{}", self.number))
            .header(header::COOKIE, cookie)
            .header(header::ACCEPT_LANGUAGE, lang)
            .body(Body::empty())?;
        let res = self.app.clone().oneshot(req).await?;
        assert_eq!(res.status(), StatusCode::OK);
        let body = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
        let start = body.find(r#"<div class="thread""#).ok_or("fil absent")?;
        let end = body.find(r#"<form id="presence""#).unwrap_or(body.len());
        Ok(body.get(start..end).ok_or("fil")?.to_owned())
    }
}

fn at(html: &str, needle: &str) -> R<usize> {
    Ok(html.find(needle).ok_or_else(|| format!("absent : {needle}\n{html}"))?)
}

#[tokio::test]
async fn ac_p2_t30_changes_sit_between_messages_in_french_and_arabic() -> R {
    let page = setup("<b>Aïcha</b>").await?;
    page.message(300).await?;
    let id = page.event(200, "Assigned", &format!(r#"{{"agent_id":"{}"}}"#, page.agent)).await?;
    page.message(100).await?;
    let last = page.event(50, "StatusChanged", r#"{"status":"resolved"}"#).await?;

    let fr = page.thread(&page.cookie, "fr").await?;
    let line = at(&fr, &format!(r#"id="ev-{id}""#))?;
    let messages: Vec<usize> = fr.match_indices("<article").map(|(i, _)| i).collect();
    assert_eq!(messages.len(), 2);
    assert!(messages.first() < Some(&line) && Some(&line) < messages.get(1));
    assert!(messages.get(1) < Some(&at(&fr, &format!(r#"id="ev-{last}""#))?));
    assert!(fr.contains("Assignée à <bdi>&#60;b&#62;Aïcha&#60;/b&#62;</bdi>"), "{fr}");
    assert!(!fr.contains("<b>Aïcha"));
    assert!(fr.contains("Résolue"));
    assert!(!fr.contains(r#"class="changes""#));

    let ar = page.thread(&page.cookie, "ar").await?;
    assert!(ar.contains("أُسندت إلى <bdi>") && ar.contains("أُنهي الطلب"), "{ar}");
    Ok(())
}

#[tokio::test]
async fn ac_p2_t30_every_change_has_its_sentence() -> R {
    let page = setup("Aïcha").await?;
    let tag: String = sqlx::query_scalar(
        "INSERT INTO tags (slug, label, color, archived_at)
         VALUES ('dons', '{\"fr\":\"Dons\",\"ar\":\"تبرعات\",\"en\":\"Gifts\"}', '#112233', now()) RETURNING id::text",
    )
    .fetch_one(&page.pool)
    .await?;
    let agent = format!(r#"{{"agent_id":"{}"}}"#, page.agent);
    let tagged = format!(r#"{{"tag_id":"{tag}"}}"#);
    let status = |s: &str| format!(r#"{{"status":"{s}"}}"#);
    let until = format!(r#"{{"status":"snoozed","until_us":{}}}"#, (NOW + 86_400) * 1_000_000);
    let events = [
        ("Unassigned", agent),
        ("Tagged", tagged.clone()),
        ("Untagged", tagged),
        ("PriorityChanged", r#"{"priority":"urgent"}"#.to_owned()),
        ("LanguageChanged", r#"{"language":"ar"}"#.to_owned()),
        ("StatusChanged", until),
        ("StatusChanged", status("open")),
        ("StatusChanged", status("spam")),
        ("StatusChanged", status("open")),
        ("StatusChanged", status("closed")),
        // Étiquette inconnue du catalogue : aucune ligne.
        ("Tagged", r#"{"tag_id":"00000000-0000-7000-8000-000000000009"}"#.to_owned()),
    ];
    for (age, (kind, payload)) in (1..100).rev().zip(&events) {
        page.event(age, kind, payload).await?;
    }
    let fr = page.thread(&page.cookie, "fr").await?;
    for sentence in [
        "Retirée à <bdi>Aïcha</bdi>",
        "Étiquette ajoutée : <bdi>Dons</bdi>",
        "Étiquette retirée : <bdi>Dons</bdi>",
        "Priorité : <bdi>urgente</bdi>",
        "Langue : <bdi>العربية</bdi>",
        "Mise en pause jusqu’au <bdi><time dir=\"ltr\" datetime=\"2026-12-02T12:00Z\">2 décembre 2026 12:00 UTC</time></bdi>",
        "Reprise après la pause",
        "Marquée comme spam",
        "Rouverte",
        "Fermée",
    ] {
        assert!(fr.contains(sentence), "{sentence}\n{fr}");
    }
    assert_eq!(fr.matches(r#"class="change""#).count(), 10);
    assert!(fr.contains("10 changements"));
    assert_eq!(fr.matches("<bdi>Aïcha</bdi> · ").count(), 10, "auteur de chaque ligne");
    sqlx::query("UPDATE conversation_events SET actor_kind = 'system', actor_id = NULL").execute(&page.pool).await?;
    assert_eq!(page.thread(&page.cookie, "fr").await?.matches("<bdi>Automatique</bdi> · ").count(), 10);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t30_four_changes_in_a_row_fold_and_three_do_not() -> R {
    let page = setup("Aïcha").await?;
    page.message(1000).await?;
    for age in [900, 890, 880] {
        page.priority(age).await?;
    }
    page.message(500).await?;
    let first = page.priority(400).await?;
    for age in [390, 380, 370] {
        page.priority(age).await?;
    }
    let fr = page.thread(&page.cookie, "fr").await?;
    assert_eq!(fr.matches(r#"<details class="changes""#).count(), 1);
    assert!(fr.contains(&format!(r#"<details class="changes" id="evg-{first}" data-morph-keep="open">"#)), "{fr}");
    assert!(fr.contains("<summary>4 changements</summary>"));
    assert_eq!(fr.matches(r#"class="change""#).count(), 7);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t30_a_change_breaks_the_message_group() -> R {
    let page = setup("Aïcha").await?;
    page.message(300).await?;
    page.message(200).await?;
    assert_eq!(page.thread(&page.cookie, "fr").await?.matches("message-grouped").count(), 1);
    page.priority(250).await?;
    assert_eq!(page.thread(&page.cookie, "fr").await?.matches("message-grouped").count(), 0);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t30_day_marks_follow_changes_and_messages() -> R {
    const DAY: i64 = 86_400;
    let page = setup("Aïcha").await?;
    // Un message il y a deux jours, un changement hier, un message aujourd'hui.
    page.message(2 * DAY).await?;
    page.priority(DAY).await?;
    page.message(10).await?;
    let fr = page.thread(&page.cookie, "fr").await?;
    let marks = |html: &str| html.matches(r#"<p class="day">"#).count();
    assert_eq!(marks(&fr), 3, "{fr}");
    assert!(at(&fr, r#"datetime="2026-11-30""#)? < at(&fr, r#"id="ev-"#)?);
    // Groupe replié sur deux jours : le repère du second jour reste visible après lui.
    for age in [DAY - 10, DAY - 20, 20] {
        page.priority(age).await?;
    }
    let fr = page.thread(&page.cookie, "fr").await?;
    let after = fr.split_once("</details>").ok_or("groupe absent")?.1;
    assert!(after.contains("Aujourd"), "{fr}");
    assert_eq!(marks(&fr), 4, "{fr}");
    Ok(())
}

#[tokio::test]
async fn ac_p2_t30_viewer_sees_the_same_changes() -> R {
    let page = setup("Aïcha").await?;
    page.message(100).await?;
    page.priority(50).await?;
    let (_, viewer) = signed_in(&page.pool, "v@example.org", "Vera", "viewer").await?;
    let line = |html: String| html.lines().find(|l| l.contains(r#"class="change""#)).map(str::to_owned);
    let seen = line(page.thread(&viewer, "fr").await?);
    assert!(seen.is_some());
    assert_eq!(seen, line(page.thread(&page.cookie, "fr").await?));
    Ok(())
}

#[tokio::test]
async fn ac_p2_t30_change_of_the_same_instant_follows_its_message() -> R {
    // Un message qui rouvre la demande écrit les deux au même instant : la ligne vient après lui.
    let page = setup("Aïcha").await?;
    page.message(60).await?;
    let id = page.priority(60).await?;
    let html = page.thread(&page.cookie, "fr").await?;
    assert!(at(&html, r#"<article class="message"#)? < at(&html, &format!(r#"id="ev-{id}""#))?);
    Ok(())
}

/// AC-COLLAB-5 : le fil dit si le hasard ou une règle a donné la demande, et laquelle ; le nom de la règle est échappé.
#[tokio::test]
async fn ac_p1_t13e_thread_says_which_rule_or_chance_gave_the_request() -> R {
    let page = setup("Aïcha").await?;
    page.message(300).await?;
    let rule: String =
        sqlx::query_scalar("INSERT INTO routing_rules (name, position) VALUES ('<i>Arabe</i>', 1) RETURNING id::text")
            .fetch_one(&page.pool)
            .await?;
    let given = |rule: &str| format!(r#"{{"agent_id":"{}"{rule}}}"#, page.agent);
    let chance = page.event(200, "Assigned", &given("")).await?;
    let ruled = page.event(100, "Assigned", &given(&format!(r#","rule_id":"{rule}""#))).await?;
    sqlx::query("UPDATE conversation_events SET actor_kind = 'system', actor_id = NULL WHERE id = ANY($1::uuid[])")
        .bind([chance, ruled])
        .execute(&page.pool)
        .await?;
    // P1-T24 : la suite d'une demande fermée, rendue à la même personne.
    let back = page.event(90, "Assigned", &given(r#","follow_up":true"#)).await?;
    sqlx::query("UPDATE conversation_events SET actor_kind = 'system', actor_id = NULL WHERE id = $1::uuid")
        .bind(back)
        .execute(&page.pool)
        .await?;
    let fr = page.thread(&page.cookie, "fr").await?;
    let back = "Suite d'une demande fermée, rendue à <bdi>Aïcha</bdi></p>";
    assert!(fr.replace("&#39;", "'").contains(back), "{fr}");
    assert!(fr.contains("<bdi>Automatique</bdi> · Assignée au hasard à <bdi>Aïcha</bdi></p>"), "{fr}");
    let by_rule = "Assignée par une règle à <bdi>Aïcha</bdi> · <bdi>&#60;i&#62;Arabe&#60;/i&#62;</bdi></p>";
    assert!(fr.contains(by_rule), "{fr}");
    // P2-T23 : de même pour la priorité ; changée par un agent, aucune règle n'est nommée.
    page.event(50, "PriorityChanged", &format!(r#"{{"priority":"urgent","rule_id":"{rule}"}}"#)).await?;
    page.priority(40).await?;
    let fr = page.thread(&page.cookie, "fr").await?;
    let by_rule = "Priorité fixée par une règle : <bdi>urgente</bdi> · <bdi>&#60;i&#62;Arabe&#60;/i&#62;</bdi></p>";
    assert!(fr.contains(by_rule) && fr.contains("Priorité : <bdi>haute</bdi></p>"), "{fr}");
    Ok(())
}
