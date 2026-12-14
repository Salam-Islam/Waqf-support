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

fn app(pool: &PgPool) -> R<Router> {
    let settings = Settings {
        public_origin: PublicOrigin::parse(ORIGIN)?,
        client_ip: ClientIpSource::parse("proxy", &PublicOrigin::parse(ORIGIN)?)?,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
    };
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router(settings, pool.clone(), clock)?)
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

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t14_filter_by_priority(pool: PgPool) -> R<()> {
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

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t14_filter_by_assignee_me_and_unassigned(pool: PgPool) -> R<()> {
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
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t14_filters_combine_with_and(pool: PgPool) -> R<()> {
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
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t14_invalid_value_is_400_not_ignored(pool: PgPool) -> R<()> {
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
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t14_filters_survive_pagination(pool: PgPool) -> R<()> {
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
    let (_, page2) = get(&app, &next.replace("&amp;", "&"), &agent, "fr").await?;
    assert_eq!(listed(&page2).len(), 1, "51 demandes hautes non assignées : 50 puis 1");
    assert!(!listed(&page2).contains(&ws(taken)), "la demande assignée reste filtrée en page 2");
    Ok(())
}

/// La barre de filtres existe même sans étiquette au catalogue ; elle montre les choix en cours dans la langue de
/// l'agent, et le lien pour tout retirer seulement quand un filtre est posé.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t14_filter_bar_shows_current_choices(pool: PgPool) -> R<()> {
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
    assert!(none.contains(r#"<option value="me">À moi</option>"#), "{none}");
    // Du plus pressant au moins pressant, comme le tri de la liste.
    let order: Vec<Option<usize>> =
        ["urgent", "high", "normal", "low"].iter().map(|p| none.find(&format!(r#"<option value="{p}">"#))).collect();
    assert!(order.iter().all(Option::is_some) && order.is_sorted(), "{order:?}");
    assert!(!none.contains(" selected>") && !none.contains("Retirer les filtres"), "{none}");
    // Repliée tant qu'aucun filtre n'est posé (la liste d'abord), dépliée dès qu'un filtre agit : il reste visible.
    assert!(none.contains(r#"<details class="list-filter-panel"><summary>Filtres</summary>"#), "{none}");
    let (_, fr) = get(&app, "/inbox?view=open&priority=urgent&assignee=unassigned", &agent, "fr").await?;
    assert!(fr.contains(r#"<option value="urgent" selected>urgente</option>"#), "{fr}");
    assert!(fr.contains(r#"<option value="unassigned" selected>Non assignée</option>"#), "{fr}");
    assert!(fr.contains(r#"<a href="/inbox?view=open">Retirer les filtres</a>"#), "{fr}");
    assert!(fr.contains(r#"<details class="list-filter-panel" open><summary>Filtres</summary>"#), "{fr}");
    for only in ["priority=low", "assignee=me"] {
        let (_, one) = get(&app, &format!("/inbox?view=open&{only}"), &agent, "fr").await?;
        assert!(one.contains("Retirer les filtres") && one.contains(r#"list-filter-panel" open>"#), "{only}");
    }
    let (_, ar) = get(&app, "/inbox?view=open&priority=urgent", &agent, "ar").await?;
    assert!(ar.contains(r#"<option value="urgent" selected>عاجلة</option>"#), "{ar}");
    assert!(ar.contains("<summary>التصفية</summary>") && ar.contains(r#"<option value="me">إليّ</option>"#), "{ar}");
    assert!(ar.contains(">كل الأولويات</option>") && ar.contains(">كل الوكلاء</option>"), "{ar}");
    let (_, en) = get(&app, "/inbox?view=open&assignee=me", &agent, "en").await?;
    assert!(en.contains(r#"<option value="me" selected>Me</option>"#), "{en}");
    Ok(())
}

/// Toute l'équipe filtre de la même façon : un `viewer`, à qui rien n'est assigné, obtient une liste vide, pas un refus.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p1_t14_filters_same_for_every_role(pool: PgPool) -> R<()> {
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
