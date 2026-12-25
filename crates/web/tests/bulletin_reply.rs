//! P4-T4c : lier des demandes à un bulletin et leur répondre en groupe (SPEC F-BULLETIN-3). Données inventées, domaines
//! example.*.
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
        allowed_links: domain::response::AllowedLinks::default(),
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    };
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    Ok(web::router(settings, pool.clone(), clock)?)
}

/// Session d'un agent : cookies de session et de CSRF, jeton de la page.
struct Agent {
    cookies: String,
    token: String,
    id: String,
}

async fn signed_in(app: &Router, pool: &PgPool, email: &str, role: &str) -> R<Agent> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, $3, $2::agent_role) RETURNING id::text",
    )
    .bind(email)
    .bind(role)
    .bind(email.split('@').next().unwrap_or_default())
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
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let token = after.split('"').next().ok_or("jeton mal formé")?.to_owned();
    Ok(Agent { cookies: format!("{csrf}; {session}"), token, id })
}

async fn ask(app: &Router, who: &Agent, uri: &str, form: Option<&str>) -> R<(StatusCode, String)> {
    let req = Request::builder().uri(uri).header(header::ORIGIN, ORIGIN).header(header::ACCEPT_LANGUAGE, "fr");
    let req = req.header(header::COOKIE, &who.cookies).header("HX-CSRF", &who.token);
    let req = match form {
        Some(form) => req
            .method("POST")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
            .body(Body::from(form.to_owned()))?,
        None => req.body(Body::empty())?,
    };
    let res = app.clone().oneshot(req).await?;
    let status = res.status();
    let to = res.headers().get("HX-Redirect").and_then(|v| v.to_str().ok()).map(str::to_owned);
    let body = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    Ok((status, to.unwrap_or(body)))
}

/// Un bulletin dans l'état `status` (`draft` : jamais publié).
async fn bulletin(pool: &PgPool, by: &Agent, status: &str) -> R<String> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO bulletins (severity, created_by, created_at, status, published_at, resolved_at)
         VALUES (2, $1::uuid, now(), CASE WHEN $2 = 'draft' THEN 'investigating' ELSE $2 END::bulletin_status,
                 CASE WHEN $2 <> 'draft' THEN now() END, CASE WHEN $2 = 'resolved' THEN now() END) RETURNING id::text",
    )
    .bind(&by.id)
    .bind(status)
    .fetch_one(pool)
    .await?;
    sqlx::query("INSERT INTO bulletin_texts VALUES ($1::uuid, 'fr', 'Panne ' || $2, 'Message', NULL)")
        .bind(&id)
        .bind(status)
        .execute(pool)
        .await?;
    Ok(id)
}

/// Une demande ouverte, d'un contact nouveau, reçue par une boîte ; renvoie son numéro.
async fn conv(pool: &PgPool, name: &str, language: Option<&str>) -> R<i64> {
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, send_mode)
         VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support', 'live')
         ON CONFLICT (address) DO NOTHING",
    )
    .execute(pool)
    .await?;
    Ok(sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ($1) RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT lower($1) || '@example.net', id FROM c)
         INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since, language, updated_at)
         SELECT c.id, (SELECT id FROM mailboxes), 'email', 'Écran noir', 'open', now(), $2, to_timestamp($3::bigint)
         FROM c RETURNING number",
    )
    .bind(name)
    .bind(language)
    .bind(NOW / 1_000_000 - 600)
    .fetch_one(pool)
    .await?)
}

fn pick(n: i64, version: i64) -> String {
    format!("pick=WS-{n}%3A{version}")
}

async fn link(pool: &PgPool, n: i64, bulletin: &str) -> R<()> {
    sqlx::query("UPDATE conversations SET bulletin_id = $2::uuid WHERE number = $1")
        .bind(n)
        .bind(bulletin)
        .execute(pool)
        .await?;
    Ok(())
}

/// Destinataire et texte de chaque email en file, dans l'ordre des demandes.
async fn queued(pool: &PgPool) -> R<Vec<(String, String)>> {
    Ok(sqlx::query_as(
        "SELECT o.recipient, m.body_text FROM outbox o JOIN messages m ON m.id = o.message_id
         JOIN conversations c ON c.id = m.conversation_id WHERE o.kind = 'send_email' ORDER BY c.number, m.id",
    )
    .fetch_all(pool)
    .await?)
}

/// F-BULLETIN-3 : un agent lie des demandes à un bulletin publié depuis la page « Demandes », et les en retire ; chaque
/// geste est dans l'historique de la demande. Un brouillon ne se propose pas et se refuse.
#[tokio::test]
async fn ac_p4_t4_requests_linked_from_the_list() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "salma@example.org", "agent").await?;
    let n = conv(&pool, "Omar", Some("fr")).await?;
    assert!(!ask(&app, &agent, "/search", None).await?.1.contains("lot-bulletin"), "sans bulletin, rien à proposer");
    let live = bulletin(&pool, &agent, "identified").await?;
    let draft = bulletin(&pool, &agent, "draft").await?;
    let html = ask(&app, &agent, "/search", None).await?.1;
    assert!(html.contains(&format!(r#"<option value="{live}">Panne identified (Cause trouvée)</option>"#)), "{html}");
    assert!(!html.contains(&draft), "{html}");
    let form = |id: &str, v: i64| format!("q=&by=tag&period=recent&do=bulletin&bulletin={id}&{}", pick(n, v));
    let linked = async || -> R<Option<String>> {
        let sql = "SELECT bulletin_id::text FROM conversations WHERE number = $1";
        Ok(sqlx::query_scalar(sql).bind(n).fetch_one(&pool).await?)
    };
    let (status, said) = ask(&app, &agent, "/search/bulk", Some(&form(&draft, 0))).await?;
    assert_eq!((status, linked().await?), (StatusCode::CONFLICT, None), "{said}");
    assert!(said.contains("pas publié"), "{said}");
    assert_eq!(ask(&app, &agent, "/search/bulk", Some(&form("x", 0))).await?.0, StatusCode::BAD_REQUEST);
    let both = format!("{}&tag={live}", form(&live, 0));
    assert_eq!(ask(&app, &agent, "/search/bulk", Some(&both)).await?.0, StatusCode::BAD_REQUEST);
    let (_, to) = ask(&app, &agent, "/search/bulk", Some(&form(&live, 0))).await?;
    assert!(to.ends_with("did=bulletin&changed=1&same=0"), "{to}");
    assert_eq!(linked().await?.as_deref(), Some(live.as_str()));
    assert!(ask(&app, &agent, &to, None).await?.1.contains("Demandes liées au bulletin : 1"));
    let (_, to) = ask(&app, &agent, "/search/bulk", Some(&form(&live, 1))).await?;
    assert!(to.ends_with("changed=0&same=1"), "déjà liée : {to}");
    let (_, to) = ask(&app, &agent, "/search/bulk", Some(&form("", 1))).await?;
    assert!(to.ends_with("did=bulletin-none&changed=1&same=0"), "{to}");
    assert_eq!(linked().await?, None);
    assert!(ask(&app, &agent, &to, None).await?.1.contains("Demandes retirées de leur bulletin : 1"));
    let html = ask(&app, &agent, &format!("/c/WS-{n}"), None).await?.1;
    assert!(html.contains("Liée à un bulletin") && html.contains("Retirée de son bulletin"), "{html}");
    Ok(())
}

/// F-BULLETIN-3, D24 : une réponse par demande, chacune son email, dans sa langue, après un aperçu ; un renvoi du même
/// formulaire n'envoie rien de plus, une demande modifiée depuis l'aperçu ou fermée ne reçoit rien.
#[tokio::test]
async fn ac_p4_t4_group_reply_one_email_each() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "ines@example.org", "admin").await?;
    let closed = bulletin(&pool, &admin, "resolved").await?;
    let mut numbers = Vec::new();
    for (name, language) in
        [("Omar", Some("fr")), ("Bilal", Some("fr")), ("Nadia", Some("ar")), ("Karim", None), ("Hugo", Some("fr"))]
    {
        let n = conv(&pool, name, language).await?;
        link(&pool, n, &closed).await?;
        numbers.push(n);
    }
    let [omar, bilal, nadia, karim, hugo] = numbers[..] else { return Err("cinq demandes".into()) };
    let other = conv(&pool, "Samir", Some("fr")).await?;
    let spam = "UPDATE conversations SET status = 'closed' WHERE number = $1";
    sqlx::query(spam).bind(hugo).execute(&pool).await?;
    let uri = format!("/kb/bulletins/{closed}/reply");

    assert!(ask(&app, &admin, "/kb/bulletins", None).await?.1.contains(&uri));
    let list = ask(&app, &admin, "/search", None).await?.1;
    assert!(list.contains(&uri) && list.contains("Panne resolved"), "{list}");
    let (status, html) = ask(&app, &admin, &uri, None).await?;
    assert_eq!(status, StatusCode::OK);
    for field in ["text-fr", "text-ar", "text-none"] {
        assert!(html.contains(&format!(r#"name="{field}""#)), "{field} : {html}");
    }
    assert_eq!(html.matches(r#"0" checked>"#).count(), 4, "{html}");
    assert!(html.contains("pas encore) : 1") && !html.contains("Samir"), "{html}");

    // Une demande d'ailleurs glissée dans le formulaire ne reçoit rien.
    let picks = [omar, bilal, nadia, karim, hugo, other].map(|n| pick(n, 0)).join("&");
    let texts = "text-fr=C%27est+r%C3%A9gl%C3%A9.&text-ar=%D8%AA%D9%85&text-none=";
    let (status, html) = ask(&app, &admin, &uri, Some(&format!("do=preview&{picks}&{texts}"))).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("recevront ce message : 3") && html.contains("entre-temps) : 3"), "{html}");
    assert!(html.contains("C&#39;est réglé.") && html.contains("Omar") && !html.contains("Karim"), "{html}");
    assert_eq!(queued(&pool).await?, [], "l'aperçu n'envoie rien");
    let (_, html) = ask(&app, &admin, &uri, Some(&format!("do=edit&{}&{texts}", pick(omar, 0)))).await?;
    assert!(html.contains("Voir l’aperçu") && html.contains("C&#39;est réglé."), "{html}");
    assert_eq!(html.matches(r#"0" checked>"#).count(), 1, "les cases décochées le restent : {html}");

    // Bilal écrit entre l'aperçu et l'envoi.
    sqlx::query("UPDATE conversations SET version = 1 WHERE number = $1").bind(bilal).execute(&pool).await?;
    let send = format!("do=send&{picks}&{texts}");
    let (status, html) = ask(&app, &admin, &uri, Some(&send)).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Réponses mises en envoi : 2 · restées telles quelles : 4"), "{html}");
    let want = [("omar@example.net", "C'est réglé."), ("nadia@example.net", "تم")];
    let want = want.map(|(to, text)| (to.to_owned(), text.to_owned()));
    assert_eq!(queued(&pool).await?, want);
    // Bilal et Karim attendent encore ; le même envoi rejoué ne fait rien partir.
    assert!(html.contains("Bilal") && html.contains("Karim") && !html.contains("Omar"), "{html}");
    let (_, html) = ask(&app, &admin, &uri, Some(&send)).await?;
    assert!(html.contains("Réponses mises en envoi : 0 · restées telles quelles : 6"), "{html}");
    assert_eq!(queued(&pool).await?, want);
    Ok(())
}

/// Refus : sans D24 (404), bulletin inconnu ou brouillon (404), pas encore clos (rien ne part), rien de coché, texte trop
/// long, personne à qui écrire (422), formulaire inconnu (400). D24 coché sur un agent suffit, sans D13.
#[tokio::test]
async fn ac_p4_t4_group_reply_refused() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "salma@example.org", "agent").await?;
    let live = bulletin(&pool, &agent, "monitoring").await?;
    let closed = bulletin(&pool, &agent, "resolved").await?;
    let draft = bulletin(&pool, &agent, "draft").await?;
    let n = conv(&pool, "Omar", Some("fr")).await?;
    link(&pool, n, &live).await?;
    let uri = |id: &str| format!("/kb/bulletins/{id}/reply");
    let send = format!("do=send&{}&text-fr=Bonjour", pick(n, 0));
    assert_eq!(ask(&app, &agent, &uri(&live), None).await?.0, StatusCode::NOT_FOUND);
    assert_eq!(ask(&app, &agent, &uri(&live), Some(&send)).await?.0, StatusCode::NOT_FOUND);
    sqlx::query("WITH chief AS (INSERT INTO agents (email, display_name, role) VALUES ('chief@example.org', 'C', 'owner') RETURNING id)
         INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at)
         SELECT $1::uuid, 'bulk_reply', id, now() FROM chief",)
        .bind(&agent.id)
        .execute(&pool)
        .await?;
    let (status, html) = ask(&app, &agent, &uri(&live), None).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("en attente : 1") && !html.contains("<textarea"), "{html}");
    assert!(html.contains(r#"<a href="/search">"#), "sans D13, retour aux demandes : {html}");
    for gone in [draft.as_str(), "018f0000-0000-7000-8000-000000000001", "x"] {
        assert_eq!(ask(&app, &agent, &uri(gone), None).await?.0, StatusCode::NOT_FOUND, "{gone}");
    }
    // Pas clos, ou un autre bulletin que celui de la demande.
    for id in [&live, &closed] {
        let (status, html) = ask(&app, &agent, &uri(id), Some(&send)).await?;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("mises en envoi : 0 · restées telles quelles : 1"), "{html}");
    }
    link(&pool, n, &closed).await?;
    let long = format!("do=preview&{}&text-fr={}", pick(n, 0), "a".repeat(20_001));
    let blank = format!("do=preview&{}&text-fr=+", pick(n, 0));
    for (form, said) in [
        ("do=send&text-fr=Bonjour", "Cochez au moins une demande."),
        (long.as_str(), "20 000 caractères"),
        (blank.as_str(), "Personne ne recevrait"),
    ] {
        let (status, html) = ask(&app, &agent, &uri(&closed), Some(form)).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{said}");
        assert!(html.contains(said), "{said} : {html}");
    }
    let stale = format!("do=preview&{}&text-fr=Bonjour", pick(n, 7));
    assert!(ask(&app, &agent, &uri(&closed), Some(&stale)).await?.1.contains("Personne ne recevrait"));
    for form in ["do=send&zzz=1", "do=preview&pick=WS-1&text-fr=a"] {
        assert_eq!(ask(&app, &agent, &uri(&closed), Some(form)).await?.0, StatusCode::BAD_REQUEST, "{form}");
    }
    assert_eq!(queued(&pool).await?, []);
    let (_, html) = ask(&app, &agent, &uri(&closed), Some(&send)).await?;
    assert!(html.contains("mises en envoi : 1 · restées telles quelles : 0"), "{html}");
    assert!(html.contains("Aucune demande liée"), "{html}");
    Ok(())
}

/// Relecture de sécurité : une personne qui a deux demandes n'est cochée qu'une fois, une réponse déjà en file décoche ;
/// une boîte en marche parallèle ne reçoit pas d'annonce d'envoi ; « Modifier » garde les cases sans texte ; l'aperçu montre
/// le texte nettoyé.
#[tokio::test]
async fn ac_p4_t4_group_reply_warns_before_sending() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "ines@example.org", "admin").await?;
    let closed = bulletin(&pool, &admin, "resolved").await?;
    let first = conv(&pool, "Omar", Some("fr")).await?;
    let second = conv(&pool, "Nadia", Some("fr")).await?;
    let busy = conv(&pool, "Bilal", Some("ar")).await?;
    for n in [first, second, busy] {
        link(&pool, n, &closed).await?;
    }
    sqlx::query("UPDATE conversations SET contact_id = (SELECT contact_id FROM conversations WHERE number = $1) WHERE number = $2")
        .bind(first)
        .bind(second)
        .execute(&pool)
        .await?;
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
         SELECT id, 'public_reply', $2::uuid, 'Salam', 'queued' FROM conversations WHERE number = $1",
    )
    .bind(busy)
    .bind(&admin.id)
    .execute(&pool)
    .await?;
    let uri = format!("/kb/bulletins/{closed}/reply");
    let html = ask(&app, &admin, &uri, None).await?.1;
    assert!(html.contains("omar@example.net") && !html.contains("Les 50 premières"), "{html}");
    assert!(html.contains("même personne") && html.contains("réponse déjà en cours"), "{html}");
    assert_eq!(html.matches(r#"0" checked>"#).count(), 1, "{html}");

    let both = format!("{}&{}", pick(first, 0), pick(busy, 0));
    let form = format!("do=preview&{both}&text-fr=a%E2%80%AEb&text-ar=%E2%80%AE");
    let html = ask(&app, &admin, &uri, Some(&form)).await?.1;
    assert!(html.contains("recevront ce message : 1") && html.contains(">ab</p>"), "{html}");
    for n in [first, busy] {
        let kept = format!(r#"type="hidden" name="pick" value="WS-{n}:0""#);
        assert_eq!(html.matches(&kept).count(), 1, "WS-{n} reste cochée, avec ou sans texte : {html}");
    }

    let send = format!("do=send&{}&text-fr=ab", pick(first, 0));
    sqlx::query("UPDATE mailboxes SET send_mode = 'parallel'").execute(&pool).await?;
    let html = ask(&app, &admin, &uri, Some(&send)).await?.1;
    assert!(html.contains("mises en envoi : 0 · ") && html.contains("pas encore) : 3"), "{html}");
    assert_eq!(queued(&pool).await?, []);
    sqlx::query("UPDATE mailboxes SET send_mode = 'live'").execute(&pool).await?;
    let html = ask(&app, &admin, &uri, Some(&send)).await?.1;
    assert!(html.contains("mises en envoi : 1 · "), "{html}");
    assert_eq!(
        html.matches(r#"0" checked>"#).count(),
        0,
        "Omar est servi : son autre demande n'est plus cochée : {html}"
    );
    Ok(())
}

/// Un envoi qui rencontre une gêne passe aux demandes suivantes ; une panne l'arrête, garde ce qui est en file et le dit.
#[tokio::test]
async fn ac_p4_t4_group_reply_says_where_it_stopped() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "ines@example.org", "admin").await?;
    let agent = signed_in(&app, &pool, "salma@example.org", "agent").await?;
    let closed = bulletin(&pool, &admin, "resolved").await?;
    let mut asked = Vec::new();
    for name in ["Omar", "Nadia", "Bilal"] {
        let n = conv(&pool, name, Some("fr")).await?;
        link(&pool, n, &closed).await?;
        asked.push(n);
    }
    let [first, second, third] = asked[..] else { return Err("trois demandes".into()) };
    assert!(ask(&app, &admin, "/search", None).await?.1.contains(&format!("/kb/bulletins/{closed}/reply")));
    assert!(
        !ask(&app, &agent, "/search", None).await?.1.contains("Répondre aux demandes liées"),
        "sans D24, pas de lien"
    );

    let uri = format!("/kb/bulletins/{closed}/reply");
    let all = format!("{}&{}&{}", pick(first, 0), pick(second, 0), pick(third, 0));
    let send = format!("do=send&{all}&text-fr=Bonjour");
    sqlx::query(
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
           IF (SELECT number FROM conversations WHERE id = NEW.conversation_id) = TG_ARGV[0]::bigint
           THEN RAISE EXCEPTION 'non' USING ERRCODE = TG_ARGV[1]; END IF;
           RETURN NEW; END $$",
    )
    .execute(&pool)
    .await?;
    let trigger = async |n: i64, code: &str| -> R<()> {
        let sql = format!(
            "CREATE OR REPLACE TRIGGER refuse BEFORE INSERT ON messages FOR EACH ROW EXECUTE FUNCTION refuse('{n}', '{code}')"
        );
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await?;
        Ok(())
    };
    trigger(second, "XX000").await?;
    let html = ask(&app, &admin, &uri, Some(&send)).await?.1;
    assert!(html.contains("arrêté avant la fin"), "{html}");
    assert!(html.contains("mises en envoi : 1 · restées telles quelles : 2"), "{html}");
    assert_eq!(queued(&pool).await?.len(), 1, "la troisième n'a pas été tentée");
    assert!(html.contains("Bonjour</textarea>"), "le texte reste, pour reprendre : {html}");
    trigger(second, "55P03").await?;
    let html = ask(&app, &admin, &uri, Some(&send)).await?.1;
    assert!(!html.contains("arrêté avant la fin"), "{html}");
    assert!(html.contains("mises en envoi : 1 · restées telles quelles : 2"), "{html}");
    assert_eq!(queued(&pool).await?.len(), 2, "la gêne de la deuxième n'empêche pas la troisième");
    Ok(())
}

/// Au-delà de 50 demandes en attente, la page montre les plus anciennes et dit combien attendent en tout.
#[tokio::test]
async fn ac_p4_t4_group_reply_shows_fifty_and_the_total() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let admin = signed_in(&app, &pool, "ines@example.org", "admin").await?;
    let closed = bulletin(&pool, &admin, "resolved").await?;
    let mut last = 0;
    for n in 0..=domain::limits::BULLETIN_REPLY_BATCH_MAX {
        last = conv(&pool, &format!("Client{n}"), Some("fr")).await?;
        link(&pool, last, &closed).await?;
    }
    let html = ask(&app, &admin, &format!("/kb/bulletins/{closed}/reply"), None).await?.1;
    assert!(html.contains("Les 50 premières demandes sont montrées. En attente en tout : 51"), "{html}");
    assert_eq!(html.matches(r#"0" checked>"#).count(), 50);
    assert!(!html.contains(&format!("WS-{last}:")), "la plus récente attend le geste suivant");
    Ok(())
}
