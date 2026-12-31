//! P1-T27 : « Chiffres » (`/reports`) et « Bulletins » (`/kb/bulletins`) montrent d'abord ce qui sert chaque semaine ; le
//! reste est sous un repli nommé, un seul niveau. Données inventées, domaines example.*.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use domain::{AgentId, Timestamp};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::sessions;
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::session::new_session_token;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
/// Lundi 7 décembre 2026, 0 h UTC : début de la dernière semaine montrée.
const M: i64 = 1_796_601_600_000_000;
/// Mercredi de la semaine suivante.
const NOW: i64 = M + 9 * 24 * 3_600_000_000;
const FOLD: &str = "<details class=\"plus\">";

async fn app(pool: &PgPool) -> R<Router> {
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
    let options = pool.connect_options().as_ref().clone().options([("role", "app_ro")]);
    let ro = PgPoolOptions::new().max_connections(2).connect_with(options).await?;
    Ok(web::router_with_reports(settings, pool.clone(), clock, ro)?)
}

/// Compte de rôle `role`, avec les droits `extras` : son cookie de session.
async fn signed_in(pool: &PgPool, role: &str, extras: &[&str]) -> R<String> {
    let id: String = sqlx::query_scalar(
        "WITH a AS (INSERT INTO agents (email, display_name, role)
                    VALUES (gen_random_uuid()::text || '@example.org', 'Aïcha', $1::agent_role) RETURNING id),
              g AS (INSERT INTO agent_grants (agent_id, grant_name, granted_at)
                    SELECT a.id, n::agent_grant, now() FROM a, unnest($2::text[]) AS n)
         SELECT id::text FROM a",
    )
    .bind(role)
    .bind(extras.iter().map(|e| (*e).to_owned()).collect::<Vec<_>>())
    .fetch_one(pool)
    .await?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, AgentId::parse(&id)?, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok(format!("__Host-sid={}", token.as_str()))
}

async fn send(app: &Router, req: Request<Body>) -> R<(StatusCode, String)> {
    let (parts, body) = app.clone().oneshot(req).await?.into_parts();
    let text = String::from_utf8(to_bytes(body, 1 << 22).await?.to_vec())?;
    Ok((parts.status, text.replace("&#39;", "'").replace("&#60;", "&lt;")))
}

async fn open(app: &Router, path: &str, cookie: &str, lang: &str) -> R<String> {
    let req = Request::get(path).header(header::COOKIE, cookie).header(header::ACCEPT_LANGUAGE, lang);
    let (status, text) = send(app, req.body(Body::empty())?).await?;
    assert_eq!(status, StatusCode::OK, "{path} : {text}");
    Ok(text)
}

/// `n` demandes de la dernière semaine par ce canal.
async fn requests(pool: &PgPool, n: i32, channel: &str) -> R {
    sqlx::query(
        "WITH g AS (SELECT 'epoch'::timestamptz + $2 * interval '1 microsecond' AS t, uuidv7() AS contact FROM generate_series(1, $1)),
              p AS (INSERT INTO contacts (id, display_name) SELECT contact, 'Nadia Contact' FROM g)
         INSERT INTO conversations (contact_id, channel, subject, status, status_since, created_at)
         SELECT contact, $3::conv_channel, 'Sujet', 'open', t, t FROM g",
    )
    .bind(n)
    .bind(M)
    .bind(channel)
    .execute(pool)
    .await?;
    Ok(())
}

/// Le contenu de la page, de `#main` à la fin.
fn main_of(page: &str) -> R<&str> {
    Ok(page.split_once("id=\"main\"").ok_or("pas de contenu")?.1)
}

/// Les noms des replis de la page, sans balise.
fn folds(page: &str) -> R<Vec<String>> {
    let name = |fold: &str| -> R<String> {
        let (_, summary) = fold.split_once("<summary>").ok_or("repli sans nom")?;
        let (summary, _) = summary.split_once("</summary>").ok_or("nom sans fin")?;
        let pieces = summary.split('<').enumerate();
        let text: String =
            pieces.filter_map(|(n, p)| if n == 0 { Some(p) } else { p.split_once('>').map(|p| p.1) }).collect();
        Ok(text.trim().to_owned())
    };
    main_of(page)?.split(FOLD).skip(1).map(name).collect()
}

/// Les sept lignes de la semaine sont en vue ; le reste est sous le repli de la semaine, chaque ligne une seule fois.
#[tokio::test]
async fn ac_p1_t27_weekly_lines_first() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool).await?;
    let cookie = signed_in(&pool, "admin", &[]).await?;
    let page = open(&app, "/reports", &cookie, "fr").await?;
    let (seen, folded) = main_of(&page)?.split_once(FOLD).ok_or("aucun repli")?;
    assert!(seen.contains("<h2 id=\"weeks\">Par semaine</h2>"), "{seen}");
    let row = |label: &str| format!("<th scope=\"row\">{label}</th>");
    for label in [
        "Demandes reçues",
        "Écart à la moyenne des 13 semaines précédentes",
        "Ouvertes depuis moins de 3 jours",
        "Ouvertes depuis 3 à 7 jours",
        "Ouvertes depuis plus de 7 jours",
        "Première réponse : délai médian",
        "Premières réponses dans l'objectif (priorité et réglage actuels)",
        "Résolues par l'équipe",
        "Revenues dans les 7 jours",
    ] {
        assert!(seen.contains(&row(label)) && !folded.contains(&row(label)), "{label}");
    }
    assert_eq!(seen.matches("<th scope=\"row\">").count(), 9);
    for label in ["En pause", "En attente du contact", "Résolution : délai médian", "Résolution : 9 sur 10 en moins de"]
    {
        assert!(!seen.contains(&row(label)) && folded.contains(&row(label)), "{label}");
    }
    Ok(())
}

/// Chaque repli dit ce qu'il contient, dans les trois langues ; aucun n'est dans un autre, aucun tableau ne disparaît.
#[tokio::test]
async fn ac_p1_t27_folds_are_named_and_flat() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool).await?;
    let admin = signed_in(&pool, "admin", &[]).await?;
    let page = open(&app, "/reports", &admin, "fr").await?;
    let expected = [
        "Par semaine, en détail : attente, pause et délais de résolution",
        "Par canal, langue, produit et thème",
        "Par agent",
        "Usage des réponses types",
        "Réponses par thème et sujets à proposer au bot",
        "Demandes reçues par jour et tranche de 4 heures",
    ];
    assert_eq!(folds(&page)?, expected);
    for lang in ["fr", "ar", "en"] {
        let page = open(&app, "/reports", &admin, lang).await?;
        assert_eq!(folds(&page)?.len(), expected.len(), "{lang}");
        assert!(!page.contains("reports-"), "{lang} : clé sans texte");
        for fold in main_of(&page)?.split(FOLD).skip(1) {
            let (inside, _) = fold.split_once("</details>").ok_or("repli sans fin")?;
            assert!(!inside.contains("<details"), "{lang} : un repli dans un repli");
            assert!(inside.contains("waqf-icons.svg#chevron"), "{lang}");
        }
        for table in [
            "weeks",
            "channels",
            "languages",
            "products",
            "topics",
            "agents",
            "responses",
            "exchanges",
            "automation",
            "load",
        ] {
            assert_eq!(page.matches(&format!("<h2 id=\"{table}\">")).count(), 1, "{lang} {table}");
            assert_eq!(page.matches(&format!("/reports/csv?table={table}&amp;")).count(), 1, "{lang} {table}");
        }
    }
    // Un observateur n'a ni les agents ni les réponses types : pas de repli vide non plus.
    let viewer = signed_in(&pool, "viewer", &[]).await?;
    let names = folds(&open(&app, "/reports", &viewer, "fr").await?)?;
    assert_eq!(names.len(), 4, "{names:?}");
    assert!(!names.iter().any(|n| n == "Par agent" || n == "Usage des réponses types"), "{names:?}");
    Ok(())
}

/// Une valeur masquée s'écrit en court, se dit en entier, et s'explique une fois en vue. Une case masquée à cause d'une
/// voisine ne prétend pas valoir moins de 5. Le nombre caché n'est nulle part ; l'export garde ses mots.
#[tokio::test]
async fn ac_p1_t27_masked_values_short_and_explained() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool).await?;
    let cookie = signed_in(&pool, "admin", &[]).await?;
    requests(&pool, 40, "email").await?;
    requests(&pool, 3, "widget").await?;
    let page = open(&app, "/reports", &cookie, "fr").await?;
    let (seen, _) = main_of(&page)?.split_once(FOLD).ok_or("aucun repli")?;
    let legend = "« &lt; 5 » : moins de 5. «";
    assert!(seen.contains(legend) && page.matches(legend).count() == 1, "{seen}");
    let masked = |short: &str, full: &str| {
        format!("<span aria-hidden=\"true\">{short}</span><span class=\"visually-hidden\">{full}</span>")
    };
    for (short, full) in [
        ("&lt; 5", "moins de 5"),
        ("masqué", "moins de 5 ou masqué"),
        ("–", "non montré : moins de 5 demandes"),
        ("–", "moins de 20 demandes"),
        ("–", "non calculé"),
    ] {
        assert!(page.contains(&masked(short, full)), "{full} : {page}");
    }
    assert!(!page.contains(&masked("&lt; 5", "moins de 5 ou masqué")));
    assert!(!page.contains("<td>\u{2066}3\u{2069}</td>"), "le nombre caché ne se montre pas");
    let csv = open(&app, "/reports/csv?table=channels&weeks=4", &cookie, "fr").await?;
    assert!(csv.contains("\"moins de 5 ou masqué\"") && !csv.contains("\"masqué\""), "{csv}");
    let csv = open(&app, "/reports/csv?table=weeks&weeks=4", &cookie, "fr").await?;
    assert!(csv.contains("\"non montré : moins de 5 demandes\"") && !csv.contains('–'), "{csv}");
    Ok(())
}

/// Nouveau bulletin : la langue de l'écran est en vue, les autres sous « Autres langues », et rien n'y bloque l'envoi.
#[tokio::test]
async fn ac_p1_t27_bulletin_starts_with_own_language() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool).await?;
    let cookie = signed_in(&pool, "agent", &["kb_edit"]).await?;
    for lang in ["fr", "ar", "en"] {
        let page = open(&app, "/kb/bulletins", &cookie, lang).await?;
        let (seen, rest) = page.split_once("id=\"autres-langues\"").ok_or("repli absent")?;
        let (folded, _) = rest.split_once("</details>").ok_or("repli sans fin")?;
        for other in ["fr", "ar", "en", "es"] {
            let field = format!("name=\"title-{other}\"");
            assert_eq!(
                (seen.contains(&field), folded.contains(&field)),
                (other == lang, other != lang),
                "{lang} {other}"
            );
        }
        for blocking in [" required", " pattern=", " minlength="] {
            assert!(!folded.contains(blocking), "{lang} : un champ replié ne bloque jamais l'envoi");
        }
    }
    Ok(())
}

/// Une saisie refusée dans une autre langue revient en vue, hors du repli, avec sa raison.
#[tokio::test]
async fn ac_p1_t27_refused_text_is_never_folded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool).await?;
    let session = signed_in(&pool, "agent", &["kb_edit"]).await?;
    let first = Request::get("/inbox").header(header::COOKIE, &session).body(Body::empty())?;
    let res = app.clone().oneshot(first).await?;
    let csrf = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookies = format!("{}; {session}", csrf.split(';').next().ok_or("cookie vide")?);
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split("<meta name=\"csrf-token\" content=\"").nth(1).ok_or("pas de jeton")?;
    let token = after.split('"').next().ok_or("jeton mal formé")?;
    let form = "severity=2&hours=6&message-en=Only+a+message";
    let req = Request::post("/kb/bulletins")
        .header(header::COOKIE, cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::ACCEPT_LANGUAGE, "fr")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
        .header("HX-CSRF", token)
        .body(Body::from(form))?;
    let (status, page) = send(&app, req).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (seen, _) = page.split_once("id=\"autres-langues\"").ok_or("repli absent")?;
    assert!(seen.contains("role=\"alert\"") && seen.contains(">Only a message</textarea>"), "{page}");
    assert!(seen.contains("name=\"title-fr\"") && !seen.contains("name=\"title-ar\""), "{page}");
    Ok(())
}
