//! P3-T3b : page de suivi d'une demande du formulaire (F-WIDGET-4b et 5), à travers le routeur. Ni script, ni cookie, ni
//! adresse montrée ; ouvrir ne change rien ; chaque geste vient de notre page. Données inventées.

use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use domain::contact_form::DisposableDomains;
use domain::proof_of_work::Difficulty;
use domain::{EmailAddress, Timestamp, limits};
use sqlx::PgPool;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{ContactForm, CsrfKey, IpHashKey, PrivacyUrls, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const OWN: &str = "https://support.example.org";
const MAILBOX: &str = "aide@example.org";
const NOW: i64 = 1_798_000_000_000_000;
/// Le lien de la demande : seize octets `01`.
const LINK: &str = "/w/v1/track/01010101010101010101010101010101";

struct Got {
    status: StatusCode,
    headers: HeaderMap,
    html: String,
}

struct Site {
    app: Router,
    clock: Arc<FakeClock>,
}

impl Site {
    fn open(pool: PgPool) -> R<Self> {
        let origin = PublicOrigin::parse(OWN)?;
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
        let easiest = Difficulty::parse(limits::WIDGET_POW_MIN_BITS).ok_or("difficulté")?;
        let privacy = PrivacyUrls::parse("https://www.example.org/vie-privee", None, None)?;
        let mailbox = EmailAddress::parse(MAILBOX)?;
        let form = ContactForm::new(Vec::new(), DisposableDomains::default(), easiest, mailbox, Some(privacy));
        Ok(Self { app: web::router_with_contact_form(settings, pool, Arc::clone(&clock) as _, form)?, clock })
    }

    async fn send(&self, req: Request<Body>) -> R<Got> {
        let (parts, body) = self.app.clone().oneshot(req).await?.into_parts();
        let html = String::from_utf8(to_bytes(body, 1 << 20).await?.to_vec())?;
        Ok(Got { status: parts.status, headers: parts.headers, html })
    }

    async fn get(&self, uri: &str, lang: &str) -> R<Got> {
        let req = Request::get(uri).header("x-waqf-client-ip", "192.0.2.1").header(header::ACCEPT_LANGUAGE, lang);
        self.send(req.body(Body::empty())?).await
    }

    async fn post(&self, uri: &str, origin: Option<&str>, body: String) -> R<Got> {
        let mut req = Request::post(uri)
            .header("x-waqf-client-ip", "192.0.2.1")
            .header(header::ACCEPT_LANGUAGE, "fr")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        if let Some(origin) = origin {
            req = req.header(header::ORIGIN, origin);
        }
        self.send(req.body(Body::from(body))?).await
    }

    async fn act(&self, body: &str) -> R<Got> {
        self.post(LINK, Some(OWN), body.to_owned()).await
    }
}

/// L'instant `NOW`, lisible par une machine.
const DATED: &str = r#"<time datetime="2026-12-23T04:26Z" title="04:26 UTC">23 décembre 2026</time>"#;

/// Une demande du formulaire et son lien.
async fn request(pool: &PgPool) -> R {
    sqlx::query(
        "WITH t AS (SELECT 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' AS now),
              k AS (INSERT INTO contacts (unverified_email) VALUES ('nadia@example.net') RETURNING id),
              c AS (INSERT INTO conversations (contact_id, channel, status, status_since)
                    SELECT k.id, 'widget', 'open', t.now FROM k, t RETURNING id),
              m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
                    SELECT c.id, 'inbound', k.id, E'Bonjour <b>vous</b>\nMerci', t.now FROM c, k, t)
         INSERT INTO tracking_tokens (token_hash, conversation_id, created_at, expires_at)
         SELECT sha256(decode(repeat('01', 16), 'hex')), c.id, t.now, t.now + interval '90 days' FROM c, t",
    )
    .bind(NOW)
    .execute(pool)
    .await?;
    Ok(())
}

/// Statut, nombre de messages, adresse confirmée.
async fn state(pool: &PgPool) -> R<(String, i64, bool)> {
    Ok(sqlx::query_as(
        "SELECT status::text, (SELECT count(*) FROM messages), confirmed_email IS NOT NULL FROM conversations",
    )
    .fetch_one(pool)
    .await?)
}

fn sane(got: &Got) {
    assert_eq!(got.headers.get(header::CACHE_CONTROL).map(|v| v.as_bytes()), Some(&b"no-store"[..]));
    assert!(got.headers.get(header::SET_COOKIE).is_none());
    for hidden in ["<script", "nadia@example.net", "csrf", "0101010101"] {
        assert!(!got.html.contains(hidden), "{hidden} : {}", got.html);
    }
}

/// Ouvrir, même dix fois, ne change rien et pose la question ; confirmer montre la réponse, puis on écrit depuis la page.
#[tokio::test]
async fn ac_p3_t3_page_asks_then_confirms_then_replies() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    request(&pool).await?;
    let site = Site::open(pool.clone())?;
    for _ in 0..10 {
        let got = site.get(LINK, "fr").await?;
        assert_eq!(got.status, StatusCode::OK);
        sane(&got);
        for shown in [
            r#"<html lang="fr" dir="ltr">"#,
            r#"<meta name="robots" content="noindex, nofollow">"#,
            "<h1>Est-ce bien votre demande ?</h1>",
            "Bonjour &#60;b&#62;vous&#60;/b&#62;\nMerci",
            DATED,
            r#"value="confirm">Oui, c&#39;est ma demande</button>"#,
            r#"value="disown">Ce n&#39;est pas moi</button>"#,
        ] {
            assert!(got.html.contains(shown), "{shown} : {}", got.html);
        }
        assert!(!got.html.contains("<textarea"), "pas de réponse avant la confirmation");
    }
    assert_eq!(state(&pool).await?, ("open".to_owned(), 1, false));
    let early = site.act("do=reply&message=Encore").await?;
    assert_eq!(early.status, StatusCode::CONFLICT);
    assert!(early.html.contains("Est-ce bien votre demande"), "{}", early.html);
    assert_eq!(state(&pool).await?, ("open".to_owned(), 1, false));

    for early in ["?sent", "?confirmed"] {
        let got = site.get(&format!("{LINK}{early}"), "fr").await?;
        assert!(!got.html.contains(r#"role="status""#), "rien n'est encore fait : {}", got.html);
    }

    let done = site.act("do=confirm").await?;
    let to = done.headers.get(header::LOCATION).ok_or("renvoi")?.to_str()?;
    assert_eq!((done.status, to), (StatusCode::SEE_OTHER, format!("{LINK}?confirmed").as_str()));
    assert_eq!(state(&pool).await?, ("open".to_owned(), 1, true));
    let page = site.get(to, "fr").await?;
    sane(&page);
    assert!(page.html.contains(r#"<p id="issue" class="fait" role="status">C&#39;est confirmé."#), "{}", page.html);
    assert!(page.html.contains("<textarea") && !page.html.contains(r#"value="disown""#), "{}", page.html);
    // Un second onglet resté sur la question.
    let late = site.act("do=disown").await?;
    assert_eq!(late.status, StatusCode::CONFLICT);
    assert!(late.html.contains("<textarea"), "{}", late.html);

    let sent = site.act("do=reply&message=Voici+la+suite").await?;
    let to = sent.headers.get(header::LOCATION).ok_or("renvoi")?.to_str()?;
    assert_eq!((sent.status, to), (StatusCode::SEE_OTHER, format!("{LINK}?sent").as_str()));
    assert_eq!(state(&pool).await?, ("open".to_owned(), 2, true));
    let page = site.get(to, "fr").await?;
    assert!(page.html.contains("Votre message est bien arrivé.") && page.html.contains("Voici la suite"));
    assert!(!site.get(LINK, "fr").await?.html.contains("bien arrivé"), "l'issue ne se montre qu'une fois");
    let arabic = site.get(LINK, "ar").await?;
    assert!(arabic.html.contains(r#"<html lang="ar" dir="rtl">"#) && arabic.html.contains("أضيفوا رسالة"));
    Ok(())
}

/// Un message refusé garde le texte tapé et dit pourquoi ; une demande fermée n'a plus de champ.
#[tokio::test]
async fn ac_p3_t3_page_keeps_a_refused_message() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    request(&pool).await?;
    let site = Site::open(pool.clone())?;
    site.act("do=confirm").await?;
    let empty = site.act("do=reply&message=+").await?;
    assert_eq!(empty.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        empty.html.contains(r#"<p id="issue" class="retard" role="alert">Écrivez votre message"#),
        "{}",
        empty.html
    );
    assert!(empty.html.contains(r#"aria-invalid="true" aria-describedby="issue""#), "{}", empty.html);
    assert!(!site.get(LINK, "fr").await?.html.contains("aria-invalid"));
    let long = "a".repeat(limits::WIDGET_MAX_MESSAGE_CHARS + 1);
    let got = site.act(&format!("do=reply&message={long}")).await?;
    assert_eq!(got.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(got.html.contains("trop long") && got.html.contains(&format!("{long}</textarea>")));
    let huge = "a".repeat(limits::WIDGET_BODY_MAX_BYTES);
    let got = site.act(&format!("do=reply&message={huge}")).await?;
    assert_eq!(got.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(state(&pool).await?.1, 1);
    for n in 0..limits::TRACKING_REPLIES_PER_HOUR {
        assert_eq!(site.act(&format!("do=reply&message=n{n}")).await?.status, StatusCode::SEE_OTHER, "{n}");
    }
    let got = site.act("do=reply&message=Encore+un").await?;
    assert_eq!(got.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(got.html.contains("Encore un</textarea>") && got.html.contains("Trop de messages"), "{}", got.html);
    sqlx::query("UPDATE conversations SET status = 'closed'").execute(&pool).await?;
    let got = site.act("do=reply&message=Trop+tard").await?;
    assert_eq!(got.status, StatusCode::CONFLICT);
    for shown in ["Cette demande est fermée", "Votre message n&#39;a pas été envoyé.", " readonly>Trop tard</textarea>"]
    {
        assert!(got.html.contains(shown), "{shown} : {}", got.html);
    }
    assert!(!got.html.contains(r#"value="reply""#), "{}", got.html);
    assert!(!site.get(LINK, "fr").await?.html.contains("<textarea"), "plus de champ");
    assert_eq!(site.act("do=autre").await?.status, StatusCode::BAD_REQUEST);
    Ok(())
}

/// « Ce n'est pas moi » : demande mise de côté, lien mort. Un lien inconnu, révoqué ou mal écrit a la même page.
#[tokio::test]
async fn ac_p3_t3_page_disowns_and_dead_links_look_the_same() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    request(&pool).await?;
    let site = Site::open(pool.clone())?;
    let got = site.act("do=disown").await?;
    assert_eq!(got.status, StatusCode::OK);
    sane(&got);
    assert!(got.html.contains("Merci de nous l&#39;avoir dit"), "{}", got.html);
    assert_eq!(state(&pool).await?, ("spam".to_owned(), 1, false));
    let dead = site.get(LINK, "fr").await?;
    assert_eq!(dead.status, StatusCode::NOT_FOUND);
    sane(&dead);
    assert!(dead.html.contains("Ce lien ne fonctionne plus") && dead.html.contains(MAILBOX), "{}", dead.html);
    for other in ["02020202020202020202020202020202", "pas-un-jeton", "0101010101010101010101010101010A"] {
        let got = site.get(&format!("/w/v1/track/{other}"), "fr").await?;
        assert_eq!((got.status, got.html), (StatusCode::NOT_FOUND, dead.html.clone()), "{other}");
    }
    for gesture in ["do=confirm", "do=disown", "do=reply&message=Bonjour"] {
        assert_eq!(site.act(gesture).await?.status, StatusCode::NOT_FOUND, "{gesture}");
    }
    Ok(())
}

/// Hors de la garde CSRF : un geste n'est pris que s'il vient de notre origine, dite par le navigateur.
#[tokio::test]
async fn ac_p3_t3_gestures_only_from_our_page() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    request(&pool).await?;
    let site = Site::open(pool.clone())?;
    for origin in
        [None, Some("null"), Some("https://pirate.example"), Some("https://support.example.org.pirate.example")]
    {
        for gesture in ["do=confirm", "do=disown"] {
            let got = site.post(LINK, origin, gesture.to_owned()).await?;
            assert_eq!(got.status, StatusCode::FORBIDDEN, "{origin:?} {gesture}");
        }
    }
    assert_eq!(state(&pool).await?, ("open".to_owned(), 1, false));
    Ok(())
}

/// Débit par IP et par réseau, avant la base ; la page renvoie vers notre adresse.
#[tokio::test]
async fn ac_p3_t3_page_rate_limited() -> R {
    let options = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(50));
    let site = Site::open(options.connect_lazy("postgres://inutilisee@127.0.0.1:1/aucune")?)?;
    let broken = site.get(LINK, "fr").await?;
    assert_eq!(broken.status, StatusCode::SERVICE_UNAVAILABLE);
    sane(&broken);
    for n in 1..limits::TRACKING_RATE_PER_IP {
        assert_eq!(site.get("/w/v1/track/x", "fr").await?.status, StatusCode::NOT_FOUND, "{n}");
    }
    let full = site.get("/w/v1/track/x", "fr").await?;
    assert_eq!(full.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(full.html.contains(MAILBOX), "{}", full.html);
    let from = |ip: String| Request::get("/w/v1/track/x").header("x-waqf-client-ip", ip).body(Body::empty());
    let left = limits::TRACKING_RATE_PER_NETWORK - limits::TRACKING_RATE_PER_IP;
    for n in 0..left {
        let got = site.send(from(format!("192.0.2.{}", 10 + n % 100))?).await?;
        assert_eq!(got.status, StatusCode::NOT_FOUND, "{n}");
    }
    assert_eq!(site.send(from("192.0.2.250".to_owned())?).await?.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(site.send(from("203.0.113.1".to_owned())?).await?.status, StatusCode::NOT_FOUND);
    Ok(())
}

/// Formulaire éteint : la page n'existe pas.
#[tokio::test]
async fn ac_p3_t3_page_is_404_unless_enabled() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    request(&pool).await?;
    let site = Site::open(pool.clone())?;
    assert_eq!(site.get(LINK, "fr").await?.status, StatusCode::OK);
    let origin = PublicOrigin::parse(OWN)?;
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
    let off = Site { app: web::router(settings, pool, Arc::clone(&site.clock) as _)?, clock: site.clock };
    assert_eq!(off.get(LINK, "fr").await?.status, StatusCode::NOT_FOUND);
    assert_eq!(off.act("do=confirm").await?.status, StatusCode::NOT_FOUND);
    Ok(())
}

/// P1-T22q (F-WIDGET-5) : la réponse de l'équipe se lit mise en forme, comme dans l'email ; ce que la personne a écrit
/// reste tel quel, et aucun HTML ne passe.
#[tokio::test]
async fn ac_p1_t22_tracking_page_formats_the_team_only() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    request(&pool).await?;
    let site = Site::open(pool.clone())?;
    site.act("do=confirm").await?;
    site.act("do=reply&message=Avec+**mes**+mots").await?;
    sqlx::query(
        "WITH a AS (INSERT INTO agents (display_name, email, role) VALUES ('Sami', 'sami@example.org', 'agent') RETURNING id)
         INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery, created_at)
         SELECT c.id, 'public_reply', a.id, $1, 'sent', 'epoch'::timestamptz + $2::bigint * interval '1 microsecond'
         FROM conversations c, a",
    )
    .bind("**Ouvrez** le menu <i>:\n\n- un\n- deux\n\n[Guide](https://example.org/guide)")
    .bind(NOW + 60_000_000)
    .execute(&pool)
    .await?;
    let html = site.get(LINK, "fr").await?.html;
    for shown in [
        "<strong>Ouvrez</strong> le menu &#60;i&#62;:",
        "<li>un</li><li>deux</li>",
        r#"<a href="https://example.org/guide" target="_blank" rel="noopener noreferrer"><bdi>Guide</bdi></a>"#,
        "Avec **mes** mots",
    ] {
        assert!(html.contains(shown), "{shown} : {html}");
    }
    // En arabe, une liste de seuls liens suit la page au lieu de s'aligner à gauche ; un texte garde son propre sens.
    sqlx::query("UPDATE messages SET body_text = $1 WHERE kind = 'public_reply'")
        .bind("**افتح** القائمة\n\n- https://example.org/a\n- [الدليل](https://example.org/b)")
        .execute(&pool)
        .await?;
    let html = site.get(LINK, "ar").await?.html;
    for shown in [r#"<p dir="auto"><strong>افتح</strong> القائمة</p>"#, "<ul><li><a href=", "<bdi>الدليل</bdi>"]
    {
        assert!(html.contains(shown), "{shown} : {html}");
    }
    Ok(())
}

/// P2-T32c : la page de suivi dit quand l'équipe répond, là où l'on peut encore écrire, dans la langue de la page.
#[tokio::test]
async fn ac_p2_t32_tracking_page_says_the_hours() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    request(&pool).await?;
    sqlx::raw_sql(
        "INSERT INTO contact_emails (email, contact_id) SELECT 'nadia@example.net', id FROM contacts;
         UPDATE conversations SET confirmed_email = 'nadia@example.net'",
    )
    .execute(&pool)
    .await?;
    let site = Site::open(pool.clone())?;
    let before = site.get(LINK, "en").await?;
    assert!(before.html.contains(r#"value="reply""#) && !before.html.contains("Our team replies"), "{}", before.html);
    sqlx::query("UPDATE service_settings SET hours_version = 1, team_hours[5] = '09:00-12:00'").execute(&pool).await?;
    // Le service relit ses réglages (ici, un administrateur ouvre la page « Réglages »).
    sqlx::query(
        "WITH a AS (INSERT INTO agents (email, display_name, role, created_at)
                    VALUES ('admin@example.org', 'admin', 'admin', '2026-01-01') RETURNING id)
         INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind)
         SELECT sha256($1), id, t, t, t + interval '15 minutes', 'full' FROM a, to_timestamp($2 / 1000000) AS t",
    )
    .bind([1_u8; 32].as_slice())
    .bind(NOW)
    .execute(&pool)
    .await?;
    let sid = data_encoding::BASE64URL_NOPAD.encode(&[1; 32]);
    let settings = Request::get("/admin").header("x-waqf-client-ip", "192.0.2.1");
    let settings = settings.header(header::COOKIE, format!("__Host-sid={sid}")).body(Body::empty())?;
    assert_eq!(site.send(settings).await?.status, StatusCode::OK);
    let said = "Our team replies on Fridays, 09:00 to 12:00 (time zone: UTC).";
    let shown = site.get(LINK, "en").await?;
    assert!(shown.html.contains(said), "{}", shown.html);
    sane(&shown);
    sqlx::query("UPDATE conversations SET status = 'closed'").execute(&pool).await?;
    assert!(!site.get(LINK, "en").await?.html.contains("Our team replies"));
    Ok(())
}

/// P3-T6 : la page dit d'abord où en est la demande : à nous de répondre, répondue, puis close ; un avis remplace cette ligne.
#[tokio::test]
async fn ac_p3_t6_tracking_page_says_where_the_request_stands() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    request(&pool).await?;
    let site = Site::open(pool.clone())?;
    site.act("do=confirm").await?;
    let waiting = site.get(LINK, "fr").await?.html;
    assert!(waiting.contains("<p class=\"etape\">C&#39;est à nous de répondre."), "{waiting}");
    assert!(waiting.contains(">Ajouter un message</label>"), "{waiting}");
    let told = site.get(&format!("{LINK}?confirmed"), "fr").await?.html;
    assert!(told.contains("id=\"issue\"") && !told.contains("class=\"etape\""), "{told}");
    sqlx::query(
        "WITH a AS (INSERT INTO agents (display_name, email, role) VALUES ('Sami', 'sami@example.org', 'agent') RETURNING id)
         INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery, created_at)
         SELECT c.id, 'public_reply', a.id, 'Voici.', 'sent', 'epoch'::timestamptz + $1::bigint * interval '1 microsecond'
         FROM conversations c, a",
    )
    .bind(NOW + 60_000_000)
    .execute(&pool)
    .await?;
    let answered = site.get(LINK, "fr").await?.html;
    assert!(answered.contains("<p class=\"etape\">Nous vous avons répondu.</p>"), "{answered}");
    assert!(answered.contains(">Répondre à l&#39;équipe</label>"), "{answered}");
    // L'adresse garde « ?sent » : rechargée plus tard, elle dit que nous avons répondu, plus que le message est arrivé (P1-T22za).
    let later = site.get(&format!("{LINK}?sent"), "fr").await?.html;
    assert!(later.contains("Nous vous avons répondu.") && !later.contains("bien arrivé"), "{later}");
    // L'heure de Londres ne s'affiche pas à quelqu'un qui vit ailleurs : le jour seul, l'heure au survol.
    assert!(!answered.contains("UTC<") && answered.contains("title=\"04:"), "{answered}");
    // Résolue sans réponse de notre part : ne plus promettre une réponse, et laisser écrire.
    sqlx::query("UPDATE conversations SET status = 'resolved', status_by_kind = 'system'").execute(&pool).await?;
    let resolved = site.get(LINK, "fr").await?.html;
    assert!(resolved.contains("<p class=\"etape\">Pour nous, c&#39;est réglé."), "{resolved}");
    assert!(resolved.contains("<textarea") && !resolved.contains("Nous vous avons répondu"), "{resolved}");
    for status in ["resolved", "closed"] {
        sqlx::query("UPDATE conversations SET status = $1::conv_status, status_by_kind = CASE $1 WHEN 'resolved' THEN 'system' END").bind(status).execute(&pool).await?;
        let later = site.get(&format!("{LINK}?sent"), "fr").await?.html;
        assert!(later.contains("class=\"etape\"") && !later.contains("bien arrivé"), "{status} : {later}");
    }
    Ok(())
}
