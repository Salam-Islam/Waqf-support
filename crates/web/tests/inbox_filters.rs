//! P1-T14 (lot 1) : filtres de la liste par priorité et par agent (F-INBOX-2), combinés entre eux et avec l'étiquette.
//! Données inventées, domaines example.*.
use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::Timestamp;
use sqlx::PgPool;
use store::sessions;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
const NOW: i64 = 1_796_000_000_000_000;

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

fn app(pool: &PgPool) -> R<Router> {
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router(settings()?, pool.clone(), clock)?)
}

/// Session d'un agent : cookies de session et de CSRF.
struct Agent {
    cookies: String,
}

async fn signed_in(app: &Router, pool: &PgPool, email: &str, role: &str) -> R<Agent> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, 'Aïcha', $2::agent_role) RETURNING id::text",
    )
    .bind(email)
    .bind(role)
    .fetch_one(pool)
    .await?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, domain::AgentId::parse(&id)?, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    let session = format!("__Host-sid={}", token.as_str());
    let res = app.clone().oneshot(Request::get("/inbox").header(header::COOKIE, &session).body(Body::empty())?).await?;
    let csrf = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let csrf = csrf.split(';').next().ok_or("cookie vide")?.to_owned();
    Ok(Agent { cookies: format!("{csrf}; {session}") })
}

/// Une conversation d'un contact nouveau (adresse propre à `name`) ; renvoie son numéro.
async fn conv(pool: &PgPool, name: &str) -> R<i64> {
    Ok(sqlx::query_scalar(
        "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
                    VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support')
                    ON CONFLICT (address) DO UPDATE SET address = EXCLUDED.address RETURNING id),
              c AS (INSERT INTO contacts (display_name) VALUES ($1) RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT $1 || '@example.net', id FROM c)
         INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
         SELECT c.id, b.id, 'email', 'Sujet ' || $1, 'open', now() FROM c, b RETURNING number",
    )
    .bind(name)
    .fetch_one(pool)
    .await?)
}

async fn tag(pool: &PgPool, slug: &str, fr: &str, archived: bool) -> R<String> {
    Ok(sqlx::query_scalar(
        "INSERT INTO tags (slug, label, color, archived_at)
         VALUES ($1, jsonb_build_object('fr', $2::text, 'ar', 'وسم ' || $2::text, 'en', $2::text), '#2e7d32',
                 CASE WHEN $3 THEN now() END) RETURNING id::text",
    )
    .bind(slug)
    .bind(fr)
    .bind(archived)
    .fetch_one(pool)
    .await?)
}

async fn put(pool: &PgPool, n: i64, tag: &str) -> R<()> {
    sqlx::query(
        "INSERT INTO conversation_tags (conversation_id, tag_id) SELECT id, $2::uuid FROM conversations WHERE number = $1",
    )
    .bind(n)
    .bind(tag)
    .execute(pool)
    .await?;
    Ok(())
}

async fn get(app: &Router, uri: &str, who: &Agent, lang: &str) -> R<(StatusCode, String)> {
    let req = Request::get(uri).header(header::COOKIE, &who.cookies).header(header::ACCEPT_LANGUAGE, lang);
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Numéros affichés dans la liste (`WS-n`), dans l'ordre de la page.
fn listed(html: &str) -> Vec<String> {
    html.split(r#"class="conv-name"#)
        .skip(1)
        .filter_map(|p| p.split("href=\"/c/").nth(1)?.split(['?', '"']).next().map(str::to_owned))
        .collect()
}

fn ws(n: i64) -> String {
    format!("WS-{n}")
}

/// Fixe la priorité et l'agent assigné (`None` : non assignée) d'une demande.
async fn set(pool: &PgPool, n: i64, priority: &str, assignee: Option<&str>) -> R<()> {
    sqlx::query(
        "UPDATE conversations SET priority = $2::conv_priority,
                assignee_id = (SELECT id FROM agents WHERE email = $3) WHERE number = $1",
    )
    .bind(n)
    .bind(priority)
    .bind(assignee)
    .execute(pool)
    .await?;
    Ok(())
}

async fn shown(app: &Router, uri: &str, who: &Agent) -> R<(StatusCode, Vec<String>)> {
    let (status, html) = get(app, uri, who, "fr").await?;
    let mut got = listed(&html);
    got.sort();
    Ok((status, got))
}

fn sorted(mut numbers: Vec<String>) -> Vec<String> {
    numbers.sort();
    numbers
}

#[tokio::test]
async fn ac_p1_t14_filter_by_priority() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let mut by = Vec::new();
    for priority in ["low", "normal", "high", "urgent"] {
        let n = conv(&pool, priority).await?;
        set(&pool, n, priority, None).await?;
        by.push((priority, n));
    }
    let second_urgent = conv(&pool, "autre").await?;
    set(&pool, second_urgent, "urgent", None).await?;
    for (priority, n) in by {
        let expected = if priority == "urgent" { sorted(vec![ws(n), ws(second_urgent)]) } else { vec![ws(n)] };
        let uri = format!("/inbox?view=open&priority={priority}");
        assert_eq!(shown(&app, &uri, &agent).await?, (StatusCode::OK, expected), "{uri}");
    }
    for uri in ["/inbox?view=open&priority=", "/inbox?view=open&priority=high&priority="] {
        let (status, all) = shown(&app, uri, &agent).await?;
        assert_eq!((status, all.len()), (StatusCode::OK, 5), "{uri} : vide, pas de filtre (la dernière valeur compte)");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p1_t14_filter_by_assignee_me_and_unassigned() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let me = signed_in(&app, &pool, "moi@example.org", "agent").await?;
    let other = signed_in(&app, &pool, "autre@example.org", "agent").await?;
    let (mine, theirs, nobody) = (conv(&pool, "un").await?, conv(&pool, "deux").await?, conv(&pool, "trois").await?);
    set(&pool, mine, "normal", Some("moi@example.org")).await?;
    set(&pool, theirs, "normal", Some("autre@example.org")).await?;
    assert_eq!(shown(&app, "/inbox?view=open&assignee=me", &me).await?, (StatusCode::OK, vec![ws(mine)]));
    assert_eq!(shown(&app, "/inbox?view=open&assignee=me", &other).await?, (StatusCode::OK, vec![ws(theirs)]));
    assert_eq!(shown(&app, "/inbox?view=open&assignee=unassigned", &me).await?, (StatusCode::OK, vec![ws(nobody)]));
    let (status, all) = shown(&app, "/inbox?view=open&assignee=", &me).await?;
    assert_eq!((status, all.len()), (StatusCode::OK, 3), "vide : pas de filtre");
    Ok(())
}

/// Chaque filtre retire des demandes ; ensemble, seules restent celles qui passent les trois (et la vue).
#[tokio::test]
async fn ac_p1_t14_filters_combine_with_and() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let me = signed_in(&app, &pool, "moi@example.org", "agent").await?;
    signed_in(&app, &pool, "autre@example.org", "agent").await?;
    let billing = tag(&pool, "billing", "Facturation", false).await?;
    // (nom, priorité, assignée à, étiquetée)
    let cases = [
        ("tout", "high", Some("moi@example.org"), true),
        ("autre-priorite", "low", Some("moi@example.org"), true),
        ("autre-agent", "high", Some("autre@example.org"), true),
        ("sans-etiquette", "high", Some("moi@example.org"), false),
        ("personne", "high", None, true),
    ];
    let mut numbers = Vec::new();
    for (name, priority, assignee, tagged) in cases {
        let n = conv(&pool, name).await?;
        set(&pool, n, priority, assignee).await?;
        if tagged {
            put(&pool, n, &billing).await?;
        }
        numbers.push(ws(n));
    }
    let [all, other_priority, other_agent, untagged, nobody] = numbers.try_into().map_err(|_| "cinq demandes")?;
    for (uri, expected) in [
        ("/inbox?view=open&priority=high&assignee=me&tag=billing", vec![all.clone()]),
        ("/inbox?view=open&priority=high&assignee=me", vec![all.clone(), untagged.clone()]),
        ("/inbox?view=open&assignee=me&tag=billing", vec![all.clone(), other_priority.clone()]),
        ("/inbox?view=open&priority=high&tag=billing", vec![all.clone(), other_agent.clone(), nobody.clone()]),
        ("/inbox?view=open&priority=high&assignee=unassigned&tag=billing", vec![nobody.clone()]),
        // La vue compte aussi : rien n'est résolu, et « Non assignées » croisée avec « moi » est vide.
        ("/inbox?view=resolved&priority=high", vec![]),
        ("/inbox?view=unassigned&assignee=me", vec![]),
    ] {
        assert_eq!(shown(&app, uri, &me).await?, (StatusCode::OK, sorted(expected)), "{uri}");
    }
    Ok(())
}

/// Une valeur de filtre inconnue est refusée (400) : l'ignorer montrerait une liste non filtrée qu'on croirait filtrée.
#[tokio::test]
async fn ac_p1_t14_invalid_value_is_400_not_ignored() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    conv(&pool, "un").await?;
    for bad in [
        "priority=URGENT",
        "priority=3",
        "priority=high%20",
        "priority=x'--",
        "assignee=ME",
        "assignee=nobody",
        "assignee=00000000-0000-0000-0000-000000000000",
        "assignee=0195B7C27A107C3E8F000123456789AB",
        "assignee=%3Cb%3E",
        // Une seule valeur fausse suffit, même à côté d'une valeur juste.
        "priority=high&priority=bogus",
        "priority=bogus&priority=high",
        "assignee=me&assignee=bogus",
        "priority=high&assignee=bogus",
    ] {
        let (status, html) = get(&app, &format!("/inbox?view=open&{bad}"), &agent, "fr").await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
        assert!(listed(&html).is_empty(), "{bad} : aucune demande affichée");
    }
    Ok(())
}

/// La page suivante garde tous les filtres.
#[tokio::test]
async fn ac_p1_t14_filters_survive_pagination() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    for i in 0..52 {
        conv(&pool, &format!("x{i}")).await?;
    }
    // 51 demandes hautes et non assignées, 1 basse, puis 1 haute assignée (la plus récente : elle tomberait en page 2).
    sqlx::query(
        "UPDATE conversations SET priority = CASE WHEN subject = 'Sujet x0' THEN 'low' ELSE 'high' END::conv_priority",
    )
    .execute(&pool)
    .await?;
    let taken = conv(&pool, "prise").await?;
    set(&pool, taken, "high", Some("a@example.org")).await?;
    let (_, page1) = get(&app, "/inbox?view=open&priority=high&assignee=unassigned", &agent, "fr").await?;
    assert_eq!(listed(&page1).len(), 50);
    let next =
        page1.split(r#"<a class="button" href=""#).nth(1).and_then(|s| s.split('"').next()).ok_or("pas de suite")?;
    for kept in ["view=open", "priority=high", "assignee=unassigned", "after="] {
        assert!(next.contains(kept), "{kept} absent de {next}");
    }
    let (_, page2) = get(&app, &attr(next), &agent, "fr").await?;
    assert_eq!(listed(&page2).len(), 1, "51 demandes hautes non assignées : 50 puis 1");
    assert!(!listed(&page2).contains(&ws(taken)), "la demande assignée reste filtrée en page 2");
    Ok(())
}

/// La barre de filtres existe même sans étiquette au catalogue ; elle montre les choix en cours dans la langue de
/// l'agent, et le lien pour tout retirer seulement quand un filtre est posé.
#[tokio::test]
async fn ac_p1_t14_filter_bar_shows_current_choices() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conv(&pool, "un").await?;
    let (_, beside) = get(&app, &format!("/c/WS-{n}?view=open"), &agent, "fr").await?;
    assert!(!beside.contains("list-filter"), "pas de filtres à côté d'une demande ouverte");
    let (_, none) = get(&app, "/inbox?view=open", &agent, "fr").await?;
    assert!(none.contains(r#"<form class="list-filter" method="get" action="/inbox""#), "{none}");
    assert!(none.contains(r#"<select id="priority-filter" name="priority""#), "{none}");
    assert!(none.contains(r#"<select id="assignee-filter" name="assignee""#), "{none}");
    assert!(none.contains(r#"<option value="urgent">urgente</option>"#), "{none}");
    assert!(none.contains(r#"<label for="assignee-filter">Assignation</label>"#), "{none}");
    assert!(none.contains(r#"<option value="">Toutes les priorités</option>"#), "{none}");
    assert!(none.contains(r#"<option value="">Tous les agents</option>"#), "{none}");
    assert!(none.contains(r#"<option value="me" dir="auto">À moi</option>"#), "{none}");
    // Du plus pressant au moins pressant, comme le tri de la liste.
    let order: Vec<Option<usize>> =
        ["urgent", "high", "normal", "low"].iter().map(|p| none.find(&format!(r#"<option value="{p}">"#))).collect();
    assert!(order.iter().all(Option::is_some) && order.is_sorted(), "{order:?}");
    assert!(!none.contains(" selected>") && !none.contains("Retirer les filtres"), "{none}");
    // Toujours repliée (la liste d'abord) : les filtres posés se lisent sur les pastilles.
    assert!(none.contains(r#"<details class="tri" data-menu><summary class="icon-button""#), "{none}");
    let (_, fr) = get(&app, "/inbox?view=open&priority=urgent&assignee=unassigned", &agent, "fr").await?;
    assert!(fr.contains(r#"<option value="urgent" selected>urgente</option>"#), "{fr}");
    assert!(fr.contains(r#"<option value="unassigned" dir="auto" selected>Non assignée</option>"#), "{fr}");
    assert!(fr.contains(r#"<a id="filter-clear" href="/inbox?view=open">Retirer les filtres</a>"#), "{fr}");
    assert!(
        fr.contains(r#"<details class="tri" data-menu><summary class="icon-button""#),
        "replié : les pastilles disent ce qui est posé"
    );
    for only in ["priority=low", "assignee=me"] {
        let (_, one) = get(&app, &format!("/inbox?view=open&{only}"), &agent, "fr").await?;
        assert!(one.contains("Retirer les filtres"), "{only}");
    }
    let (_, ar) = get(&app, "/inbox?view=open&priority=urgent", &agent, "ar").await?;
    assert!(ar.contains(r#"<option value="urgent" selected>عاجلة</option>"#), "{ar}");
    assert!(
        ar.contains(">فرز وتصفية</span></summary>") && ar.contains(r#"<option value="me" dir="auto">إليّ</option>"#),
        "{ar}"
    );
    assert!(ar.contains(">كل الأولويات</option>") && ar.contains(">كل موظفي الدعم</option>"), "{ar}");
    let (_, en) = get(&app, "/inbox?view=open&assignee=me", &agent, "en").await?;
    assert!(en.contains(r#"<option value="me" dir="auto" selected>Me</option>"#), "{en}");
    Ok(())
}

/// Toute l'équipe filtre de la même façon : un `viewer`, à qui rien n'est assigné, obtient une liste vide, pas un refus.
#[tokio::test]
async fn ac_p1_t14_filters_same_for_every_role() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let admin = signed_in(&app, &pool, "ad@example.org", "admin").await?;
    let (one, two) = (conv(&pool, "un").await?, conv(&pool, "deux").await?);
    set(&pool, one, "urgent", None).await?;
    set(&pool, two, "low", Some("ad@example.org")).await?;
    let uri = "/inbox?view=open&priority=urgent";
    assert_eq!(shown(&app, uri, &viewer).await?, (StatusCode::OK, vec![ws(one)]));
    assert_eq!(shown(&app, uri, &viewer).await?, shown(&app, uri, &admin).await?);
    assert_eq!(shown(&app, "/inbox?view=open&assignee=me", &viewer).await?, (StatusCode::OK, vec![]));
    assert_eq!(shown(&app, "/inbox?view=open&assignee=me", &admin).await?, (StatusCode::OK, vec![ws(two)]));
    Ok(())
}

/// Texte d'un attribut HTML tel que le navigateur le lit (`&` échappé par le gabarit).
fn attr(text: &str) -> String {
    text.replace("&amp;", "&").replace("&#38;", "&")
}

/// Liens des pastilles de filtre : (texte visible sans balise, adresse), dans l'ordre de la page.
fn chips(html: &str) -> Vec<(String, String)> {
    html.split(r#"<a class="chip" href=""#)
        .skip(1)
        .filter_map(|p| {
            let (href, rest) = p.split_once('"')?;
            let inner = rest.split_once('>')?.1.split("</a>").next()?;
            let text = inner.split('<').map(|part| part.rsplit('>').next().unwrap_or_default()).collect::<String>();
            Some((text.split_whitespace().collect::<Vec<_>>().join(" "), attr(href)))
        })
        .collect()
}

/// Demandes de `cases` : (nom, priorité, assignée à, étiquetée `billing`) ; renvoie leurs numéros `WS-n`.
async fn seeded(pool: &PgPool, cases: &[(&str, &str, Option<&str>, bool)]) -> R<Vec<String>> {
    let billing = tag(pool, "billing", "Facturation", false).await?;
    let mut numbers = Vec::new();
    for (name, priority, assignee, tagged) in cases {
        let n = conv(pool, name).await?;
        set(pool, n, priority, *assignee).await?;
        if *tagged {
            put(pool, n, &billing).await?;
        }
        numbers.push(ws(n));
    }
    Ok(numbers)
}

/// Une pastille par filtre posé ; chacune retire son filtre et garde les autres. Sans filtre, aucune pastille.
#[tokio::test]
async fn ac_p1_t14_chips_remove_one_filter_each() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let me = signed_in(&app, &pool, "moi@example.org", "agent").await?;
    seeded(&pool, &[("un", "high", Some("moi@example.org"), true)]).await?;
    let (_, none) = get(&app, "/inbox?view=open", &me, "fr").await?;
    assert!(chips(&none).is_empty() && !none.contains("filter-chips"), "{none}");
    let (_, html) = get(&app, "/inbox?view=open&assignee=me&tag=billing&priority=high", &me, "fr").await?;
    let expected = [
        ("Priorité haute", "/inbox?view=open&assignee=me&tag=billing"),
        ("Assignation À moi", "/inbox?view=open&priority=high&tag=billing"),
        ("Étiquette Facturation", "/inbox?view=open&priority=high&assignee=me"),
    ];
    let got = chips(&html);
    assert_eq!(got.len(), 3, "{got:?}");
    for ((text, href), (want_text, want_href)) in got.iter().zip(expected) {
        assert_eq!(text, want_text);
        assert_eq!(href, want_href);
        // Suivre la pastille : la liste n'a plus ce filtre, il reste deux pastilles.
        let (status, after) = get(&app, href, &me, "fr").await?;
        assert_eq!((status, chips(&after).len()), (StatusCode::OK, 2), "{href}");
    }
    assert!(html.contains(r#"aria-label="Retirer le filtre Priorité haute""#), "{html}");
    let (_, one) = get(&app, "/inbox?view=mine&priority=low", &me, "ar").await?;
    assert_eq!(chips(&one), vec![("الأولوية منخفضة".to_owned(), "/inbox?view=mine".to_owned())]);
    assert!(one.contains(r#"aria-label="إزالة عامل التصفية: الأولوية منخفضة""#), "{one}");
    let (_, en) = get(&app, "/inbox?view=open&assignee=unassigned", &me, "en").await?;
    assert_eq!(chips(&en), vec![("Assignee Unassigned".to_owned(), "/inbox?view=open".to_owned())]);
    Ok(())
}

/// Ouvrir une demande depuis une liste filtrée garde la liste filtrée à côté d'elle, avec ses pastilles.
#[tokio::test]
async fn ac_p1_t14_open_request_keeps_filters() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let me = signed_in(&app, &pool, "moi@example.org", "agent").await?;
    let numbers = seeded(
        &pool,
        &[
            ("tout", "high", Some("moi@example.org"), true),
            ("basse", "low", Some("moi@example.org"), true),
            ("personne", "high", None, true),
            ("sans", "high", Some("moi@example.org"), false),
        ],
    )
    .await?;
    let all = numbers.first().ok_or("une demande")?.clone();
    let (_, list) = get(&app, "/inbox?view=open&tag=billing&assignee=me&priority=high", &me, "fr").await?;
    let link = list.split(r#"href="/c/"#).nth(1).and_then(|s| s.split('"').next()).ok_or("pas de lien")?;
    let link = attr(&format!("/c/{link}"));
    assert_eq!(link, format!("/c/{all}?view=open&priority=high&assignee=me&tag=billing"));
    let (status, page) = get(&app, &link, &me, "fr").await?;
    assert_eq!((status, listed(&page)), (StatusCode::OK, vec![all.clone()]), "liste à côté : filtrée");
    let hrefs: Vec<String> = chips(&page).into_iter().map(|(_, href)| href).collect();
    assert_eq!(
        hrefs,
        [
            format!("/c/{all}?view=open&assignee=me&tag=billing"),
            format!("/c/{all}?view=open&priority=high&tag=billing"),
            format!("/c/{all}?view=open&priority=high&assignee=me"),
        ],
        "les pastilles gardent la demande ouverte"
    );
    assert!(
        page.contains(&format!(r#"<a id="filter-clear" href="/c/{all}?view=open">Retirer les filtres</a>"#)),
        "{page}"
    );
    assert!(!page.contains("list-filter"), "pas de formulaire de filtres à côté d'une demande");
    assert!(page.contains(r#"<ul class="filter-chips" aria-label="Filtres actifs">"#), "{page}");
    // Une autre demande du même contact : son lien, dans les détails, garde aussi les filtres.
    let other: i64 = sqlx::query_scalar(
        "INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
         SELECT contact_id, mailbox_id, 'email', 'Autre demande', 'pending', now() FROM conversations
         WHERE 'WS-' || number = $1 RETURNING number",
    )
    .bind(&all)
    .fetch_one(&pool)
    .await?;
    let (_, page) = get(&app, &link, &me, "fr").await?;
    let recent = format!(r#"href="/c/{}?view=open"#, ws(other));
    let recent = page.split(&recent).nth(1).and_then(|s| s.split('"').next()).ok_or("pas de demande récente")?;
    assert_eq!(attr(recent), "&priority=high&assignee=me&tag=billing");
    Ok(())
}

/// À côté d'une demande, un filtre illisible ou une étiquette inconnue n'empêchent pas de lire la demande : la liste
/// n'est pas filtrée, et aucune pastille ne prétend le contraire.
#[tokio::test]
async fn ac_p1_t14_unreadable_filter_beside_request_is_dropped() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let me = signed_in(&app, &pool, "moi@example.org", "agent").await?;
    let numbers = seeded(&pool, &[("un", "high", None, true), ("deux", "low", None, false)]).await?;
    let one = numbers.first().ok_or("une demande")?;
    for bad in ["priority=bogus", "assignee=nobody", "tag=inconnu", "tag=A%20B"] {
        let (status, page) = get(&app, &format!("/c/{one}?view=open&{bad}"), &me, "fr").await?;
        assert_eq!((status, listed(&page).len(), chips(&page).len()), (StatusCode::OK, 2, 0), "{bad}");
        // Le filtre abandonné ne repart pas dans les liens de la liste.
        assert!(!page.contains("priority=") && !page.contains("assignee=") && !page.contains("tag="), "{bad}");
    }
    // Le filtre lisible à côté d'un filtre illisible reste appliqué.
    let (_, page) = get(&app, &format!("/c/{one}?view=open&priority=high&assignee=nobody"), &me, "fr").await?;
    assert_eq!((listed(&page), chips(&page).len()), (vec![one.clone()], 1));
    Ok(())
}

/// Fixe la date de création d'une demande, en secondes avant l'heure de l'horloge du test.
async fn aged(pool: &PgPool, n: i64, seconds: i64) -> R<()> {
    sqlx::query("UPDATE conversations SET created_at = to_timestamp($2::bigint) WHERE number = $1")
        .bind(n)
        .bind(NOW / 1_000_000 - seconds)
        .execute(pool)
        .await?;
    Ok(())
}

/// Un autre agent, sans session ; renvoie son identifiant.
async fn colleague(pool: &PgPool, email: &str, name: &str, role: &str) -> R<String> {
    Ok(sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, $2, $3::agent_role) RETURNING id::text",
    )
    .bind(email)
    .bind(name)
    .bind(role)
    .fetch_one(pool)
    .await?)
}

/// « Reçue il y a plus de » : la date de création comparée à l'horloge de l'application (durée écoulée, UTC), jamais
/// à celle de la base. Le seuil exact n'est pas « plus de ».
#[tokio::test]
async fn ac_p1_t14_filter_older_than_threshold() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    const DAY: i64 = 24 * 3600;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let mut numbers = Vec::new();
    for (name, age) in [
        ("h2", 2 * 3600),
        ("j1", DAY + 1),
        ("j3pile", 3 * DAY),
        ("j3", 3 * DAY + 1),
        ("j8", 8 * DAY),
        ("j31", 31 * DAY),
    ] {
        let n = conv(&pool, name).await?;
        aged(&pool, n, age).await?;
        numbers.push(ws(n));
    }
    let from = |skip: usize| sorted(numbers.iter().skip(skip).cloned().collect());
    for (older, skip) in [("", 0), ("1d", 1), ("3d", 3), ("7d", 4), ("30d", 5)] {
        let (status, got) = shown(&app, &format!("/inbox?view=open&older={older}"), &agent).await?;
        assert_eq!((status, got), (StatusCode::OK, from(skip)), "older={older}");
    }
    // Cumulé avec un autre filtre : une demande doit tout passer.
    let j8 = numbers.get(4).ok_or("j8")?.clone();
    set(&pool, j8.trim_start_matches("WS-").parse()?, "high", None).await?;
    let (_, got) = shown(&app, "/inbox?view=open&older=3d&priority=high", &agent).await?;
    assert_eq!(got, vec![j8.clone()]);
    for bad in ["older=2d", "older=3D", "older=3", "older=7d%20", "older=3d&older=x", "older=x&older=3d"] {
        let (status, html) = get(&app, &format!("/inbox?view=open&{bad}"), &agent, "fr").await?;
        assert_eq!((status, listed(&html).len()), (StatusCode::BAD_REQUEST, 0), "{bad}");
    }
    // Le choix, la pastille et les liens de la liste.
    let (_, fr) = get(&app, "/inbox?view=open&older=7d&priority=high", &agent, "fr").await?;
    assert!(fr.contains(r#"<label for="older-filter">Reçue</label>"#), "{fr}");
    assert!(fr.contains(r#"<option value="">Toutes les dates</option>"#), "{fr}");
    assert!(fr.contains(r#"<option value="7d" selected>il y a plus de 7 jours</option>"#), "{fr}");
    assert!(fr.contains(r#"<option value="1d">il y a plus d&#39;un jour</option>"#), "{fr}");
    assert_eq!(
        chips(&fr),
        vec![
            ("Priorité haute".to_owned(), "/inbox?view=open&older=7d".to_owned()),
            ("Reçue il y a plus de 7 jours".to_owned(), "/inbox?view=open&priority=high".to_owned()),
        ]
    );
    assert!(attr(&fr).contains(&format!(r#"href="/c/{j8}?view=open&priority=high&older=7d""#)), "{fr}");
    let (_, ar) = get(&app, "/inbox?view=open&older=30d", &agent, "ar").await?;
    assert_eq!(chips(&ar), vec![("تاريخ الاستلام قبل أكثر من 30 يومًا".to_owned(), "/inbox?view=open".to_owned())]);
    let (_, en) = get(&app, "/inbox?view=open&older=1d", &agent, "en").await?;
    assert_eq!(chips(&en), vec![("Received more than 1 day ago".to_owned(), "/inbox?view=open".to_owned())]);
    // À côté d'une demande : appliqué s'il est lisible, abandonné sinon.
    let (_, beside) = get(&app, &format!("/c/{j8}?view=open&older=7d"), &agent, "fr").await?;
    assert_eq!((listed(&beside).len(), chips(&beside).len()), (2, 1));
    let (status, beside) = get(&app, &format!("/c/{j8}?view=open&older=bogus"), &agent, "fr").await?;
    assert_eq!((status, listed(&beside).len(), chips(&beside).len()), (StatusCode::OK, 6, 0));
    Ok(())
}

/// Choix d'un agent précis dans le filtre ; `dir="auto"` : un nom latin garde sa ponctuation en place dans une page arabe.
fn agent_option(id: &str, selected: &str, name: &str) -> String {
    format!("<option value=\"{id}\" dir=\"auto\"{selected}>{name}</option>")
}

/// Filtre par un agent précis : `?assignee=<identifiant>`, choisi par son nom dans la liste des agents assignables.
#[tokio::test]
async fn ac_p1_t14_filter_by_named_agent() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let me = signed_in(&app, &pool, "moi@example.org", "agent").await?;
    let bilal = colleague(&pool, "bilal@example.org", "Bilal <b>", "agent").await?;
    let viewer = colleague(&pool, "lecteur@example.org", "Lecteur", "viewer").await?;
    let gone = colleague(&pool, "partie@example.org", "Partie", "agent").await?;
    let numbers = seeded(
        &pool,
        &[
            ("a-bilal", "high", Some("bilal@example.org"), false),
            ("a-moi", "normal", Some("moi@example.org"), false),
            ("a-personne", "normal", None, false),
            ("a-partie", "low", Some("partie@example.org"), false),
        ],
    )
    .await?;
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE email = 'partie@example.org'").execute(&pool).await?;
    let nth = |i: usize| numbers.get(i).cloned().ok_or("demande");
    let (status, got) = shown(&app, &format!("/inbox?view=open&assignee={bilal}"), &me).await?;
    assert_eq!((status, got), (StatusCode::OK, vec![nth(0)?]));
    let (_, got) = shown(&app, &format!("/inbox?view=open&assignee={bilal}&priority=low"), &me).await?;
    assert!(got.is_empty(), "cumulé avec la priorité : {got:?}");
    // Le choix : les agents assignables par leur nom (échappé), sans moi (« À moi » existe), sans lecteur ni compte désactivé.
    let (_, none) = get(&app, "/inbox?view=open", &me, "fr").await?;
    assert!(none.contains(&agent_option(&bilal, "", "Bilal &#60;b&#62;")), "{none}");
    assert!(!none.contains(&viewer) && !none.contains(&gone) && !none.contains(">Aïcha</option>"), "{none}");
    let (_, html) = get(&app, &format!("/inbox?view=open&assignee={bilal}"), &me, "fr").await?;
    assert!(html.contains(&agent_option(&bilal, " selected", "Bilal &#60;b&#62;")), "{html}");
    assert_eq!(chips(&html), vec![("Assignation Bilal &#60;b&#62;".to_owned(), "/inbox?view=open".to_owned())]);
    assert_eq!(html.matches(&format!(r#"<option value="{bilal}""#)).count(), 1, "un seul choix par agent");
    assert!(attr(&html).contains(&format!(r#"href="/c/{}?view=open&assignee={bilal}""#, nth(0)?)), "{html}");
    // Mon propre identifiant : le même filtre que « À moi », montré par mon nom.
    let mine: String =
        sqlx::query_scalar("SELECT id::text FROM agents WHERE email = 'moi@example.org'").fetch_one(&pool).await?;
    let (_, html) = get(&app, &format!("/inbox?view=open&assignee={mine}"), &me, "fr").await?;
    assert_eq!(listed(&html), vec![nth(1)?]);
    assert!(html.contains(&agent_option(&mine, " selected", "Aïcha")), "{html}");
    // Un compte désactivé garde ses demandes : son filtre marche, et le choix en cours reste dans la liste.
    let (_, html) = get(&app, &format!("/inbox?view=open&assignee={gone}"), &me, "fr").await?;
    assert_eq!(listed(&html), vec![nth(3)?]);
    assert!(html.contains(&agent_option(&gone, " selected", "Partie")), "{html}");
    // Identifiant bien formé mais d'aucun agent, ou d'un lecteur (à qui rien ne s'assigne) : introuvable sur la liste
    // seule, abandonné à côté d'une demande.
    for unknown in ["0195b7c2-7a10-7c3e-8f00-0123456789ab", viewer.as_str()] {
        let (status, html) = get(&app, &format!("/inbox?view=open&assignee={unknown}"), &me, "fr").await?;
        assert_eq!((status, listed(&html).len()), (StatusCode::NOT_FOUND, 0), "{unknown}");
        assert!(!html.contains("Lecteur"), "aucun nom rendu pour un identifiant refusé");
        let (status, page) = get(&app, &format!("/c/{}?view=open&assignee={unknown}", nth(0)?), &me, "fr").await?;
        assert_eq!((status, listed(&page).len(), chips(&page).len()), (StatusCode::OK, 4, 0), "{unknown}");
        assert!(!page.contains("assignee="), "le filtre abandonné ne repart pas dans les liens");
    }
    // Toute l'équipe filtre de la même façon (SPEC §9) : un lecteur a le même choix d'agents et le même résultat.
    let reader = signed_in(&app, &pool, "lectrice@example.org", "viewer").await?;
    let (status, html) = get(&app, &format!("/inbox?view=open&assignee={bilal}"), &reader, "fr").await?;
    assert_eq!((status, listed(&html)), (StatusCode::OK, vec![nth(0)?]));
    assert!(html.contains(&agent_option(&bilal, " selected", "Bilal &#60;b&#62;")), "{html}");
    let (_, page) = get(&app, &format!("/c/{}?view=open&assignee={bilal}", nth(0)?), &me, "fr").await?;
    assert_eq!((listed(&page), chips(&page).len()), (vec![nth(0)?], 1));
    Ok(())
}

/// Un paramètre répété suit une seule règle, pour la vue comme pour chaque filtre : une valeur illisible parmi les
/// répétitions suffit à tout refuser, quelle que soit sa place ; sinon la dernière valeur l'emporte.
#[tokio::test]
async fn ac_p1_t14_repeated_parameter_one_rule() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let me = signed_in(&app, &pool, "moi@example.org", "agent").await?;
    let numbers = seeded(&pool, &[("un", "high", None, true), ("deux", "low", None, false)]).await?;
    let (one, two) = (numbers.first().ok_or("un")?.clone(), numbers.get(1).ok_or("deux")?.clone());
    for (bad, code) in [
        ("tag=A%20B&tag=billing", StatusCode::NOT_FOUND),
        ("tag=billing&tag=A%20B", StatusCode::NOT_FOUND),
        ("view=bogus&view=open", StatusCode::NOT_FOUND),
        ("view=open&view=bogus", StatusCode::NOT_FOUND),
        ("view=open&after=zz&after=WS-1", StatusCode::NOT_FOUND),
        ("view=open&after=WS-1&after=zz", StatusCode::NOT_FOUND),
        ("view=open&priority=bogus&priority=high", StatusCode::BAD_REQUEST),
        ("view=open&assignee=me&assignee=bogus", StatusCode::BAD_REQUEST),
    ] {
        let (status, html) = get(&app, &format!("/inbox?{bad}"), &me, "fr").await?;
        assert_eq!((status, listed(&html).len()), (code, 0), "{bad}");
    }
    let (only_one, only_two, both) = (vec![one.clone()], vec![two.clone()], sorted(numbers.clone()));
    for (last_wins, want) in [
        ("view=open&priority=high&priority=low", &only_two),
        ("view=open&priority=low&priority=high", &only_one),
        ("view=spam&view=open&tag=billing", &only_one),
        ("view=open&tag=billing&tag=", &both),
        ("view=open&tag=&tag=billing", &only_one),
        ("view=open&older=30d&older=", &both),
        ("view=open&older=&older=30d", &Vec::new()),
        ("view=open&assignee=me&assignee=unassigned", &both),
        ("view=open&assignee=unassigned&assignee=me", &Vec::new()),
        // Après la première de la liste (la plus prioritaire) : il reste la seconde.
        (&format!("view=open&after={two}&after={one}"), &only_two),
        (&format!("view=open&after={one}&after={two}"), &Vec::new()),
    ] {
        let (status, got) = shown(&app, &format!("/inbox?{last_wins}"), &me).await?;
        assert_eq!((status, &got), (StatusCode::OK, want), "{last_wins}");
    }
    // À côté d'une demande : la même lecture, mais l'illisible est abandonné au lieu d'être refusé.
    let (status, page) = get(&app, &format!("/c/{one}?view=open&tag=A%20B&tag=billing"), &me, "fr").await?;
    assert_eq!((status, listed(&page).len(), chips(&page).len()), (StatusCode::OK, 2, 0));
    Ok(())
}

/// Ajoute à une demande un message reçu du contact (`inbound`) ou une réponse envoyée.
async fn message(pool: &PgPool, n: i64, inbound: bool) -> R<()> {
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, author_agent_id, body_text, delivery, created_at)
         SELECT id, CASE WHEN $2 THEN 'inbound' ELSE 'public_reply' END::message_kind,
                CASE WHEN $2 THEN contact_id END, CASE WHEN NOT $2 THEN (SELECT id FROM agents LIMIT 1) END, 'Texte',
                CASE WHEN $2 THEN 'none' ELSE 'sent' END::message_delivery,
                now() + (SELECT count(*) FROM messages) * interval '1 second'
         FROM conversations WHERE number = $1",
    )
    .bind(n)
    .bind(inbound)
    .execute(pool)
    .await?;
    Ok(())
}

/// « Attend notre réponse » : demande ouverte dont le dernier message vient du contact (la pastille bleue de la liste).
#[tokio::test]
async fn ac_p1_t14_filter_awaiting_reply() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let me = signed_in(&app, &pool, "moi@example.org", "agent").await?;
    let (awaited, answered, silent, pending) = (
        conv(&pool, "attend").await?,
        conv(&pool, "repondu").await?,
        conv(&pool, "vide").await?,
        conv(&pool, "relance").await?,
    );
    message(&pool, awaited, true).await?;
    message(&pool, answered, true).await?;
    message(&pool, answered, false).await?;
    message(&pool, pending, true).await?;
    sqlx::query("UPDATE conversations SET status = 'pending' WHERE number = $1").bind(pending).execute(&pool).await?;
    let (status, got) = shown(&app, "/inbox?view=open&reply=awaited", &me).await?;
    assert_eq!((status, got), (StatusCode::OK, vec![ws(awaited)]));
    let (_, got) = shown(&app, "/inbox?view=open&reply=", &me).await?;
    assert_eq!(got, sorted(vec![ws(awaited), ws(answered), ws(silent)]));
    let (_, got) = shown(&app, "/inbox?view=pending&reply=awaited", &me).await?;
    assert!(got.is_empty(), "une demande en attente du contact n'attend pas notre réponse : {got:?}");
    for bad in ["reply=yes", "reply=1", "reply=Awaited", "reply=awaited&reply=x"] {
        let (status, html) = get(&app, &format!("/inbox?view=open&{bad}"), &me, "fr").await?;
        assert_eq!((status, listed(&html).len()), (StatusCode::BAD_REQUEST, 0), "{bad}");
    }
    let (_, fr) = get(&app, "/inbox?view=open&reply=awaited", &me, "fr").await?;
    assert!(fr.contains(r#"<label for="reply-filter">Réponse</label>"#), "{fr}");
    assert!(fr.contains(r#"<option value="">Toutes les demandes</option>"#), "{fr}");
    assert!(fr.contains(r#"<option value="awaited" selected>Attend notre réponse</option>"#), "{fr}");
    assert_eq!(chips(&fr), vec![("Réponse Attend notre réponse".to_owned(), "/inbox?view=open".to_owned())]);
    assert!(attr(&fr).contains(&format!(r#"href="/c/{}?view=open&reply=awaited""#, ws(awaited))), "{fr}");
    let (_, ar) = get(&app, "/inbox?view=open&reply=awaited", &me, "ar").await?;
    assert_eq!(chips(&ar), vec![("الرد بانتظار ردّنا".to_owned(), "/inbox?view=open".to_owned())]);
    let (_, en) = get(&app, "/inbox?view=open&reply=awaited", &me, "en").await?;
    assert_eq!(chips(&en), vec![("Reply Awaiting our reply".to_owned(), "/inbox?view=open".to_owned())]);
    Ok(())
}

/// Tri « plus récentes d'abord » : la dernière activité en tête, sans regarder la priorité ; la page suivante le garde.
#[tokio::test]
async fn ac_p1_t14_sort_recent_first() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let me = signed_in(&app, &pool, "moi@example.org", "agent").await?;
    let mut numbers = Vec::new();
    for i in 0..52 {
        numbers.push(conv(&pool, &format!("x{i}")).await?);
    }
    let first = *numbers.first().ok_or("une demande")?;
    // La plus ancienne activité est urgente : en tête par défaut, en dernier par « récentes ».
    sqlx::query(
        "UPDATE conversations SET updated_at = to_timestamp(1795000000 + (number - $1) * 60),
                priority = CASE WHEN number = $1 THEN 'urgent' ELSE 'normal' END::conv_priority",
    )
    .bind(first)
    .execute(&pool)
    .await?;
    let (_, default) = get(&app, "/inbox?view=open", &me, "fr").await?;
    let oldest_first: Vec<String> = numbers.iter().take(50).map(|n| ws(*n)).collect();
    assert_eq!(listed(&default), oldest_first);
    let (status, page1) = get(&app, "/inbox?view=open&sort=recent", &me, "fr").await?;
    let recent_first: Vec<String> = numbers.iter().rev().take(50).map(|n| ws(*n)).collect();
    assert_eq!((status, listed(&page1)), (StatusCode::OK, recent_first));
    let next =
        page1.split(r#"<a class="button" href=""#).nth(1).and_then(|s| s.split('"').next()).ok_or("pas de suite")?;
    assert!(attr(next).contains("&sort=recent"), "{next}");
    let (_, page2) = get(&app, &attr(next), &me, "fr").await?;
    let rest: Vec<String> = numbers.iter().rev().skip(50).map(|n| ws(*n)).collect();
    assert_eq!(listed(&page2), rest, "la suite, toujours de la plus récente à la plus ancienne");
    for bad in ["sort=bogus", "sort=priority", "sort=Recent", "sort=recent&sort=x"] {
        let (status, _) = get(&app, &format!("/inbox?view=open&{bad}"), &me, "fr").await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }
    assert!(page1.contains(r#"<label for="sort-filter">Tri</label>"#), "{page1}");
    assert!(page1.contains(r#"<option value="">Priorité, puis les plus anciennes</option>"#), "{page1}");
    assert!(page1.contains(r#"<option value="recent" selected>Les plus récentes d&#39;abord</option>"#), "{page1}");
    assert_eq!(chips(&page1), vec![("Tri Les plus récentes d&#39;abord".to_owned(), "/inbox?view=open".to_owned())]);
    assert!(page1.contains(r#"aria-label="Revenir au tri par défaut""#), "le tri n'est pas annoncé comme un filtre");
    // À côté d'une demande, la liste garde le tri.
    let (_, beside) = get(&app, &format!("/c/{}?view=open&sort=recent", ws(first)), &me, "fr").await?;
    assert_eq!(listed(&beside).first(), numbers.last().map(|n| ws(*n)).as_ref());
    Ok(())
}

/// Identifiants des commandes de la palette (groupe « Actions ») avec leur cible, dans l'ordre de la page.
fn palette_actions(html: &str) -> Vec<(String, String)> {
    html.split(r#"id="palette-action-"#)
        .skip(1)
        .filter_map(|p| {
            let id = p.split('"').next()?;
            let run = p.split(r#"data-run=""#).nth(1)?.split('"').next()?;
            let target = p.split(r#"data-target=""#).nth(1)?.split('"').next()?;
            Some((id.to_owned(), format!("{run} {target}")))
        })
        .collect()
}

/// Commandes « Filtrer par… » de la palette : une par champ du panneau de filtres, qui le désigne ; « Retirer les
/// filtres » seulement quand un filtre est posé ; aucune à côté d'une demande (le panneau n'y est pas).
#[tokio::test]
async fn ac_p1_t14_palette_filter_commands() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let me = signed_in(&app, &pool, "moi@example.org", "agent").await?;
    let n = conv(&pool, "un").await?;
    let fields = ["priority", "assignee", "older", "reply", "language", "sort"];
    let expected = |extra: &[&str]| -> Vec<(String, String)> {
        let field = |f: &&str| (format!("filter-{f}"), format!("focus #{f}-filter"));
        fields.iter().chain(extra).map(field).collect()
    };
    let (_, none) = get(&app, "/inbox?view=open", &me, "fr").await?;
    assert_eq!(palette_actions(&none), expected(&[]), "sans étiquette au catalogue : pas de commande d'étiquette");
    assert!(none.contains(r#"<span class="palette-label">Filtrer par priorité</span>"#), "{none}");
    assert!(none.contains(r#"<span class="palette-label">Trier la liste</span>"#), "{none}");
    for f in fields {
        assert_eq!(none.matches(&format!(r#" id="{f}-filter""#)).count(), 1, "la cible {f} existe, une seule fois");
    }
    tag(&pool, "billing", "Facturation", false).await?;
    let (_, tagged) = get(&app, "/inbox?view=open", &me, "fr").await?;
    assert_eq!(palette_actions(&tagged), expected(&["tag"]));
    let (_, set) = get(&app, "/inbox?view=open&priority=high", &me, "fr").await?;
    let mut with_clear = expected(&["tag"]);
    with_clear.push(("filter-clear".to_owned(), "click #filter-clear".to_owned()));
    assert_eq!(palette_actions(&set), with_clear);
    assert!(set.contains(r#"<a id="filter-clear" href="/inbox?view=open">Retirer les filtres</a>"#), "{set}");
    let (_, beside) = get(&app, &format!("/c/WS-{n}?view=open&priority=high"), &me, "fr").await?;
    assert!(!beside.contains("palette-action-filter-"), "pas de commande de filtre à côté d'une demande");
    Ok(())
}

/// Fixe la langue d'une demande (`None` : inconnue).
async fn language(pool: &PgPool, n: i64, code: Option<&str>) -> R<()> {
    sqlx::query("UPDATE conversations SET language = $2 WHERE number = $1").bind(n).bind(code).execute(pool).await?;
    Ok(())
}

/// Filtre par langue (`?language=`) : les langues que l'agent peut donner, nommées dans leur propre langue, plus
/// « Inconnue » (`und`) ; une langue reçue hors de cette liste reste filtrable par son code. Valeur qui n'est pas un
/// code en minuscules : 400 sur la liste, abandonnée à côté d'une demande. Pastille, liens et palette comme les autres.
#[tokio::test]
async fn ac_p1_t14_filter_by_language() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let me = signed_in(&app, &pool, "moi@example.org", "agent").await?;
    let (french, arabic, unknown, russian) =
        (conv(&pool, "fr").await?, conv(&pool, "ar").await?, conv(&pool, "sans").await?, conv(&pool, "ru").await?);
    language(&pool, french, Some("fr")).await?;
    language(&pool, arabic, Some("ar")).await?;
    language(&pool, russian, Some("ru")).await?;
    let open = |q: &str| format!("/inbox?view=open&{q}");
    assert_eq!(shown(&app, &open("language=ar"), &me).await?, (StatusCode::OK, vec![ws(arabic)]));
    assert_eq!(shown(&app, &open("language=und"), &me).await?, (StatusCode::OK, vec![ws(unknown)]));
    assert_eq!(shown(&app, &open("language=ru"), &me).await?, (StatusCode::OK, vec![ws(russian)]));
    assert_eq!(shown(&app, &open("language=en"), &me).await?, (StatusCode::OK, vec![]));
    assert_eq!(shown(&app, &open("language=fr&language=ar"), &me).await?, (StatusCode::OK, vec![ws(arabic)]));
    let all = sorted(vec![ws(french), ws(arabic), ws(unknown), ws(russian)]);
    assert_eq!(shown(&app, &open("language="), &me).await?, (StatusCode::OK, all));
    for bad in
        ["language=FR", "language=fr-FR", "language=arabe", "language=a1", "language=UND", "language=ar&language=x"]
    {
        let (status, html) = get(&app, &open(bad), &me, "fr").await?;
        assert_eq!((status, listed(&html).len()), (StatusCode::BAD_REQUEST, 0), "{bad}");
    }
    let (_, fr) = get(&app, &open("language=ar"), &me, "fr").await?;
    assert!(fr.contains(r#"<label for="language-filter">Langue</label>"#), "{fr}");
    assert!(fr.contains(r#"<option value="">Toutes les langues</option>"#), "{fr}");
    assert!(fr.contains(r#"<option value="ar" dir="auto" lang="ar" selected>العربية</option>"#), "{fr}");
    assert!(fr.contains(r#"<option value="fr" dir="auto" lang="fr">Français</option>"#), "{fr}");
    assert!(fr.contains(r#"<option value="und" dir="auto">Inconnue</option>"#), "{fr}");
    assert_eq!(chips(&fr), vec![("Langue العربية".to_owned(), "/inbox?view=open".to_owned())]);
    assert!(fr.contains(r#"<bdi lang="ar">العربية</bdi>"#), "le nom de la langue est lu dans sa langue : {fr}");
    let (_, two) = get(&app, &open("language=ar&priority=normal"), &me, "fr").await?;
    assert_eq!(two.matches("<bdi lang=").count(), 1, "seule la pastille de langue porte une langue : {two}");
    assert!(attr(&fr).contains(&format!(r#"href="/c/{}?view=open&language=ar""#, ws(arabic))), "{fr}");
    let (_, ar) = get(&app, &open("language=ar"), &me, "ar").await?;
    assert_eq!(chips(&ar), vec![("اللغة العربية".to_owned(), "/inbox?view=open".to_owned())]);
    let (_, en) = get(&app, &open("language=und&priority=normal"), &me, "en").await?;
    let kept = "/inbox?view=open&priority=normal".to_owned();
    assert_eq!(chips(&en).get(1), Some(&("Language Unknown".to_owned(), kept)));
    assert!(en.contains("<bdi>Unknown</bdi>"), "« Inconnue » est dans la langue de l'agent : {en}");
    let (_, ru) = get(&app, &open("language=ru"), &me, "fr").await?;
    assert!(ru.contains(r#"<option value="ru" dir="auto" lang="ru" selected>ru</option>"#), "{ru}");
    assert_eq!(chips(&ru), vec![("Langue ru".to_owned(), "/inbox?view=open".to_owned())]);
    let (status, beside) = get(&app, &format!("/c/{}?view=open&language=FR", ws(arabic)), &me, "fr").await?;
    assert_eq!((status, chips(&beside).len()), (StatusCode::OK, 0), "illisible à côté d'une demande : abandonné");
    let (_, beside) = get(&app, &format!("/c/{}?view=open&language=ar", ws(arabic)), &me, "fr").await?;
    assert_eq!(listed(&beside), vec![ws(arabic)]);
    assert!(!beside.contains(r#"<span class="palette-label">Filtrer par langue</span>"#), "pas de panneau ici");
    let (_, palette) = get(&app, &open(""), &me, "fr").await?;
    assert!(palette.contains(r#"<span class="palette-label">Filtrer par langue</span>"#), "{palette}");
    Ok(())
}

/// Filtre par canal (`?channel=`, P3-T3) : offert quand le formulaire du site est allumé, ou déjà posé dans l'adresse.
#[tokio::test]
async fn ac_p3_t3_filter_by_channel() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let me = signed_in(&app, &pool, "moi@example.org", "agent").await?;
    let (email, form) = (conv(&pool, "email").await?, conv(&pool, "formulaire").await?);
    sqlx::query("UPDATE conversations SET channel = 'widget' WHERE number = $1").bind(form).execute(&pool).await?;
    let open = |filter: &str| format!("/inbox?view=open&{filter}");
    assert_eq!(shown(&app, &open("channel=widget"), &me).await?, (StatusCode::OK, vec![ws(form)]));
    assert_eq!(shown(&app, &open("channel=email"), &me).await?, (StatusCode::OK, vec![ws(email)]));
    assert_eq!(shown(&app, &open("channel="), &me).await?, (StatusCode::OK, sorted(vec![ws(email), ws(form)])));
    for bad in ["channel=bot", "channel=Email", "channel=email&channel=x"] {
        let (status, html) = get(&app, &open(bad), &me, "fr").await?;
        assert_eq!((status, listed(&html).len()), (StatusCode::BAD_REQUEST, 0), "{bad}");
    }
    let (_, off) = get(&app, &open("channel="), &me, "fr").await?;
    assert!(!off.contains("channel-filter"), "formulaire éteint : un seul canal, rien à choisir : {off}");
    let form_on = web::ContactForm::new(
        Vec::new(),
        domain::contact_form::DisposableDomains::default(),
        domain::proof_of_work::Difficulty::default(),
        domain::EmailAddress::parse("support@example.org")?,
        Some(web::PrivacyUrls::parse("https://www.example.org/vie-privee", None, None)?),
    );
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    let lit = web::router_with_contact_form(settings()?, pool.clone(), clock, form_on)?;
    let (_, on) = get(&lit, &open("channel="), &me, "fr").await?;
    assert!(on.contains("channel-filter") && on.contains("Filtrer par canal"), "formulaire allumé, sans filtre : {on}");
    let (_, fr) = get(&app, &open("channel=widget"), &me, "fr").await?;
    assert!(fr.contains(r#"<label for="channel-filter">Canal</label>"#), "{fr}");
    assert!(fr.contains(r#"<option value="widget" selected>Formulaire du site</option>"#), "{fr}");
    assert!(fr.contains(r#"<option value="email">Email</option>"#), "{fr}");
    assert!(fr.contains("Filtrer par canal"), "commande de la palette : {fr}");
    assert_eq!(chips(&fr), vec![("Canal Formulaire du site".to_owned(), "/inbox?view=open".to_owned())]);
    let (_, both) = get(&app, &open("channel=widget&priority=normal"), &me, "fr").await?;
    assert!(chips(&both).iter().any(|(_, href)| href == "/inbox?view=open&channel=widget"), "{both}");
    let (_, beside) = get(&app, &format!("/c/{}?view=open&channel=widget", ws(form)), &me, "fr").await?;
    assert!(!beside.contains("channel-filter"), "{beside}");
    let (_, ar) = get(&app, &open("channel=widget"), &me, "ar").await?;
    assert_eq!(chips(&ar), vec![("القناة نموذج الموقع".to_owned(), "/inbox?view=open".to_owned())]);
    Ok(())
}

/// Filtres par produit et par thème (`?product=`, `?theme=`, P2-T29b) : offerts quand le catalogue a une entrée en service
/// de cette sorte, ou déjà posés dans l'adresse ; « Non précisé » (`-`) trouve les demandes sans choix. Une entrée retirée
/// n'est plus proposée mais reste lue ; valeur mal formée : 400.
#[tokio::test]
async fn ac_p2_t29_filter_by_product_and_theme() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let me = signed_in(&app, &pool, "moi@example.org", "agent").await?;
    let (tv, phone, none) = (conv(&pool, "tv").await?, conv(&pool, "app").await?, conv(&pool, "sans").await?);
    for (n, product, theme) in [(tv, "tv", Some("son")), (phone, "app", None)] {
        sqlx::query("UPDATE conversations SET product = $2, topic = $3 WHERE number = $1")
            .bind(n)
            .bind(product)
            .bind(theme)
            .execute(&pool)
            .await?;
    }
    let open = |filter: &str| format!("/inbox?view=open&{filter}");
    let (_, bare) = get(&app, &open(""), &me, "fr").await?;
    assert!(!bare.contains("product-filter") && !bare.contains("theme-filter"), "catalogue vide : {bare}");
    sqlx::raw_sql(
        "INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position, retired)
         VALUES ('product', 'tv', 'Télé', 'تلفاز', 'TV set', 1, false), ('product', 'app', 'Appli', 'تطبيق', 'App', 2, true),
                ('theme', 'tv', 'Autre', 'آخر', 'Other', 1, true), ('platform', 'ios', 'iOS', 'iOS', 'iOS', 1, false)",
    )
    .execute(&pool)
    .await?;
    let (_, half) = get(&app, &open(""), &me, "fr").await?;
    assert!(half.contains(r##"data-target="#product-filter""##) && !half.contains("theme-filter"), "{half}");
    assert!(half.contains(r#"<label for="product-filter">Produit</label>"#), "{half}");
    assert!(half.contains(r#"<option value="tv">Télé</option>"#) && !half.contains("Appli"), "{half}");
    assert!(half.contains(r#"<option value="-">Non précisé</option>"#) && !half.contains("iOS"), "{half}");
    for (filter, kept) in [
        ("product=tv", vec![ws(tv)]),
        ("product=app", vec![ws(phone)]),
        ("product=-", vec![ws(none)]),
        ("product=", vec![ws(tv), ws(phone), ws(none)]),
        ("theme=son", vec![ws(tv)]),
        ("theme=-", vec![ws(phone), ws(none)]),
        ("product=app&theme=-", vec![ws(phone)]),
        ("product=tv&theme=-", vec![]),
        ("product=inconnu", vec![]),
    ] {
        assert_eq!(shown(&app, &open(filter), &me).await?, (StatusCode::OK, sorted(kept)), "{filter}");
    }
    for bad in ["product=TV", "product=--", "theme=a%20b", "theme=son&theme=%3Cb%3E"] {
        let (status, html) = get(&app, &open(bad), &me, "fr").await?;
        assert_eq!((status, listed(&html).len()), (StatusCode::BAD_REQUEST, 0), "{bad}");
    }
    let (_, retired) = get(&app, &open("product=app&theme=son"), &me, "fr").await?;
    assert!(retired.contains(r#"<option value="app" selected>Appli</option>"#), "{retired}");
    assert!(
        retired.contains(r#"<option value="son" selected>son</option>"#),
        "hors du catalogue : son code : {retired}"
    );
    let alone = |rest: &str| format!("/inbox?view=open&{rest}");
    assert_eq!(
        chips(&retired),
        vec![("Produit Appli".to_owned(), alone("theme=son")), ("Thème son".to_owned(), alone("product=app"))]
    );
    let (_, ar) = get(&app, &open("product=tv&theme=-"), &me, "ar").await?;
    assert_eq!(chips(&ar).first().map(|c| c.0.clone()).as_deref(), Some("المنتج تلفاز"));
    let (_, en) = get(&app, &open("product=-"), &me, "en").await?;
    assert_eq!(chips(&en), vec![("Product Not specified".to_owned(), "/inbox?view=open".to_owned())]);
    // À côté d'une demande : la liste reste filtrée, la pastille nomme le produit, sans panneau de filtres.
    let (_, beside) = get(&app, &format!("/c/{}?view=open&product=tv&theme=TV", ws(tv)), &me, "fr").await?;
    assert_eq!((listed(&beside), beside.contains("product-filter")), (vec![ws(tv)], false));
    assert_eq!(chips(&beside).first().map(|c| c.0.clone()).as_deref(), Some("Produit Télé"));
    assert_eq!(chips(&beside).len(), 1);
    Ok(())
}

/// P1-T24 : une demande d'un collègue absent se voit dans la liste, par un filtre et une ligne qui y mène, et sur sa page ;
/// « Passer à » dit qui est en absence. Un lecteur, qui ne peut pas la reprendre, n'a pas la ligne ; seul, on n'a pas le choix du filtre.
#[tokio::test]
async fn ac_p1_t24_absent_colleague_is_shown_to_the_team() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let me = signed_in(&app, &pool, "moi@example.org", "agent").await?;
    let numbers = seeded(&pool, &[("a-moi", "normal", Some("moi@example.org"), false)]).await?;
    let mine = numbers.first().ok_or("demande")?.clone();
    sqlx::query("UPDATE agents SET available = false").execute(&pool).await?;
    let link = r#"id="requests-away""#;
    let (_, alone) = get(&app, "/inbox?view=open", &me, "fr").await?;
    assert!(!alone.contains(link) && !alone.contains("mark-away") && !alone.contains(r#"value="away" dir"#), "{alone}");
    let bilal = colleague(&pool, "bilal@example.org", "Bilal <b>", "agent").await?;
    colleague(&pool, "dina@example.org", "Dina", "agent").await?;
    let mut others = Vec::new();
    for name in ["bilal", "dina"] {
        let n = conv(&pool, name).await?;
        set(&pool, n, "normal", Some(&format!("{name}@example.org"))).await?;
        others.push(ws(n));
    }
    let [his, hers] = others.as_slice() else { return Err("deux demandes".into()) };
    let (_, calm) = get(&app, "/inbox?view=open", &me, "fr").await?;
    assert!(
        !calm.contains(link) && !calm.contains("mark-away") && calm.contains(r#"<option value="away" dir"#),
        "{calm}"
    );
    sqlx::query("UPDATE agents SET available = false WHERE id = $1::uuid").bind(&bilal).execute(&pool).await?;
    let (_, html) = get(&app, "/inbox?view=mine", &me, "fr").await?;
    let line = html.split(link).nth(1).and_then(|p| p.split("</p>").next()).ok_or("ligne des absents")?;
    assert!(line.contains("D&#39;un collègue absent") || line.contains("D'un collègue absent"), "{line}");
    assert!(line.contains("view=open&amp;assignee=away") && line.contains(r#"<span class="count">1</span>"#), "{line}");
    assert!(!line.contains("aria-current"), "{line}");
    let (status, html) = get(&app, "/inbox?view=open&assignee=away", &me, "fr").await?;
    assert_eq!((status, listed(&html)), (StatusCode::OK, vec![his.clone()]));
    let line = html.split(link).nth(1).and_then(|p| p.split('>').next()).ok_or("ligne des absents")?;
    assert!(line.contains(r#"aria-current="page""#), "{line}");
    assert!(html.contains("<bdi>Bilal &#60;b&#62;</bdi> (En absence)</span>"), "{html}");
    assert_eq!(chips(&html), vec![("Assignation Un collègue absent".to_owned(), "/inbox?view=open".to_owned())]);
    // La page de la demande, et « Passer à » : le nom et l'absence.
    let absent = r#"<bdi>Bilal &#60;b&#62;</bdi> <span class="absent">(En absence)</span>"#;
    for (number, says) in [(his, true), (hers, true), (&mine, true)] {
        let (_, page) = get(&app, &format!("/c/{number}?view=open"), &me, "fr").await?;
        assert_eq!(page.contains(absent), says, "{number}");
        assert!(!page.contains(r#"<bdi>Dina</bdi> <span class="absent">"#), "{number}");
    }
    let (_, page) = get(&app, &format!("/c/{his}?view=open"), &me, "fr").await?;
    let head = page.split(r#"class="statut">"#).nth(1).and_then(|p| p.split("</p>").next()).ok_or("statut")?;
    assert!(head.contains(absent), "{head}");
    let (_, arabic) = get(&app, &format!("/c/{his}?view=open"), &me, "ar").await?;
    assert!(arabic.contains("(في وضع الغياب)"), "{arabic}");
    let (_, search) = get(&app, "/search?q=bilal", &me, "fr").await?;
    assert!(
        search.contains(&format!(r#"<option value="{bilal}">Bilal &#60;b&#62; (En absence)</option>"#)),
        "{search}"
    );
    let (_, html) = get(&app, "/inbox?view=open", &me, "fr").await?;
    // La même vue sans le filtre n'est pas la page du lien .
    let line = html.split(link).nth(1).and_then(|p| p.split('>').next()).ok_or("ligne des absents")?;
    assert!(!line.contains("aria-current"), "{line}");
    let reader = signed_in(&app, &pool, "lectrice@example.org", "viewer").await?;
    let (_, html) = get(&app, "/inbox?view=open", &reader, "fr").await?;
    assert!(html.contains("(En absence)</span>") && !html.contains(link), "{html}");
    Ok(())
}
