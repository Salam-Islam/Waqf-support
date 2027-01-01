//! P2-T6b : écran (`/reports`) et export CSV (`/reports/csv`) des chiffres de l'équipe (SPEC F-REPORT-2, 4 et 5,
//! AC-REPORT-3 à 5), lus au rôle `app_ro`. Données inventées, domaines example.*.

use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use domain::{AgentId, Timestamp, limits};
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
const HOUR: i64 = 3_600_000_000;
const DAY: i64 = 24 * HOUR;
/// Mercredi suivant.
const NOW: i64 = M + 9 * DAY;
const MASKED: &str = "moins de 5 ou masqué";

async fn app(pool: &PgPool, reports: bool) -> R<Router> {
    Ok(app_with_clock(pool, reports).await?.0)
}

/// L'application et son horloge de test, à l'instant `NOW`.
async fn app_with_clock(pool: &PgPool, reports: bool) -> R<(Router, Arc<FakeClock>)> {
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
    if !reports {
        return Ok((web::router(settings, pool.clone(), clock.clone())?, clock));
    }
    let options = pool.connect_options().as_ref().clone().options([("role", "app_ro")]);
    let ro = PgPoolOptions::new().max_connections(2).connect_with(options).await?;
    Ok((web::router_with_reports(settings, pool.clone(), clock.clone(), ro)?, clock))
}

/// Compte `name` de rôle `role` : identifiant et cookie de session.
async fn signed_in(pool: &PgPool, name: &str, role: &str) -> R<(String, String)> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role)
         VALUES (gen_random_uuid()::text || '@example.org', $1, $2::agent_role) RETURNING id::text",
    )
    .bind(name)
    .bind(role)
    .fetch_one(pool)
    .await?;
    let (token, hash) = new_session_token()?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &hash, AgentId::parse(&id)?, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok((id, format!("__Host-sid={}", token.as_str())))
}

async fn get(app: &Router, query: &str, cookie: &str, lang: &str) -> R<(StatusCode, HeaderMap, String)> {
    open(app, &format!("/reports/csv{query}"), cookie, lang).await
}

async fn open(app: &Router, path: &str, cookie: &str, lang: &str) -> R<(StatusCode, HeaderMap, String)> {
    let req =
        Request::get(path).header(header::COOKIE, cookie).header(header::ACCEPT_LANGUAGE, lang).body(Body::empty())?;
    let (parts, body) = app.clone().oneshot(req).await?.into_parts();
    Ok((parts.status, parts.headers, String::from_utf8(to_bytes(body, 1 << 22).await?.to_vec())?))
}

async fn status(app: &Router, query: &str, cookie: &str) -> R<StatusCode> {
    Ok(get(app, query, cookie, "fr").await?.0)
}

/// Les lignes de l'export en français, en cases sans guillemets ; la première est l'en-tête.
async fn rows(app: &Router, query: &str, cookie: &str) -> R<Vec<Vec<String>>> {
    let (status, _, body) = get(app, query, cookie, "fr").await?;
    assert_eq!(status, StatusCode::OK, "{query} : {body}");
    let body = body.strip_prefix('\u{feff}').ok_or("marque UTF-8")?;
    Ok(body.lines().map(|line| line.split(';').map(|cell| cell.trim_matches('"').to_owned()).collect()).collect())
}

/// Les lignes d'un tableau de l'écran, en cases sans balise ni isolant ; la première est l'en-tête.
fn screen(page: &str, table: &str) -> R<Vec<Vec<String>>> {
    let (_, section) = page.split_once(&format!("<h2 id=\"{table}\">")).ok_or("tableau absent")?;
    let (section, _) = section.split_once("</table>").ok_or("fin du tableau")?;
    let text = |cell: &str| -> String {
        let spoken = cell.split_once("<span aria-hidden=\"true\">").and_then(|(_, c)| c.split_once("</span>"));
        let inside: String = spoken
            .map_or(cell, |(_, full)| full)
            .split('<')
            .enumerate()
            .filter_map(|(n, part)| if n == 0 { Some(part) } else { part.split_once('>').map(|p| p.1) })
            .collect();
        // Une valeur masquée s'écrit en court pour l'œil, et en entier pour le lecteur d'écran : seul l'entier compte ici.
        inside.replace("&#39;", "'").replace(['\u{2066}', '\u{2069}'], "")
    };
    let cells = |row: &str| {
        let row = row.replace("<td", "<th").replace("</td>", "</th>");
        row.split("</th>")
            .filter_map(|c| c.split_once("<th"))
            .filter_map(|(_, c)| c.split_once('>'))
            .map(|(_, c)| text(c))
            .collect()
    };
    Ok(section.split("<tr>").skip(1).map(cells).collect())
}

/// `n` demandes ouvertes à `at` par ce canal dans cette langue, au nom et au sujet reconnaissables ; résolues 5 h après par `by`.
async fn requests(pool: &PgPool, n: i32, at: i64, channel: &str, language: Option<&str>, by: Option<&str>) -> R {
    sqlx::query(
        "WITH g AS (SELECT 'epoch'::timestamptz + $2 * interval '1 microsecond' AS t, uuidv7() AS contact FROM generate_series(1, $1)),
              p AS (INSERT INTO contacts (id, display_name) SELECT contact, 'Nadia Contact' FROM g),
              m AS (INSERT INTO contact_emails (email, contact_id) SELECT contact || '@example.net', contact FROM g),
              c AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since, created_at, language,
                                               status_by_kind, status_by_agent)
                    SELECT contact, $3::conv_channel, 'Sujet privé', CASE WHEN $5::uuid IS NULL THEN 'open' ELSE 'resolved' END::conv_status,
                           t, t, $4, CASE WHEN $5::uuid IS NOT NULL THEN 'agent' END, $5::uuid
                    FROM g RETURNING id, created_at, contact_id),
              msg AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text) SELECT id, 'inbound', contact_id, 'Texte privé' FROM c)
         INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
         SELECT c.id, e.type, e.payload, 'agent', c.created_at + e.after
         FROM c, (VALUES ('Assigned', jsonb_build_object('agent_id', $5::text), interval '1 hour'),
                         ('StatusChanged', jsonb_build_object('status', 'resolved', 'by_kind', 'agent', 'by_id', $5::text), interval '5 hours'))
                 AS e(type, payload, after)
         WHERE $5::uuid IS NOT NULL",
    )
    .bind(n)
    .bind(at)
    .bind(channel)
    .bind(language)
    .bind(by)
    .execute(pool)
    .await?;
    Ok(())
}

/// AC-REPORT-3 : « moins de 5 » sous 5, aucun pourcentage sous 20, et ni le total ni l'autre période ne rendent un
/// nombre masqué.
#[tokio::test]
async fn ac_p2_t6b_csv_masks_small_counts() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (agent, cookie) = signed_in(&pool, "Aïcha", "agent").await?;
    requests(&pool, 12, M, "email", Some("fr"), Some(&agent)).await?;
    requests(&pool, 3, M + HOUR, "widget", Some("ar"), None).await?;
    requests(&pool, 2, M - 7 * DAY, "email", None, None).await?;
    let weeks = rows(&app, "?table=weeks", &cookie).await?;
    let [head, .., before, last] = weeks.as_slice() else { return Err("lignes".into()) };
    assert_eq!((weeks.len(), head.len()), (5, 19), "4 semaines par défaut");
    let minutes: Vec<_> = head.iter().filter_map(|h| h.strip_suffix(" (minutes)")).collect();
    let delays = [
        "Première réponse : délai médian",
        "Première réponse : 9 sur 10 en moins de",
        "Résolution : délai médian",
        "Résolution : 9 sur 10 en moins de",
    ];
    assert_eq!(minutes, delays, "l'export dit l'unité de chaque délai");
    let cell = |row: &[String], name: &str| -> R<String> {
        let at = head.iter().position(|h| h.contains(name)).ok_or(name)?;
        Ok(row.get(at).ok_or(name)?.clone())
    };
    assert_eq!((cell(last, "Semaine")?, cell(last, "reçues")?), ("2026-12-07".into(), "15".into()));
    assert_eq!((cell(before, "reçues")?, cell(before, "Écart")?), ("moins de 5".into(), "non calculé".into()));
    assert_eq!((cell(last, "Écart")?, cell(last, "3 à 7")?), ("non calculé".into(), "moins de 5".into()));
    assert_eq!((cell(last, "Résolues par l'équipe")?, cell(last, "Résolution : délai")?), ("12".into(), "300".into()));
    assert_eq!(cell(last, "Résolutions dans")?, "moins de 20 demandes");
    // AC-REPORT-3 et relecture de la PR 305 : la fenêtre de retour de la dernière semaine finit le 20 décembre inclus.
    assert_eq!(cell(last, "Remarque")?, "Les demandes revenues peuvent encore augmenter jusqu'au 20 décembre 2026.");
    assert_eq!(cell(before, "Remarque")?, "");
    // Un délai masqué se compte en minutes : « moins de 5 » y passerait pour 5 minutes.
    assert_eq!(cell(before, "Résolution : délai")?, "non montré : moins de 5 demandes");
    for table in ["channels", "languages"] {
        // 15 reçues : « 12 emails » donnerait 3. Aucune valeur n'est donc montrée, ni nommée.
        let sheet = rows(&app, &format!("?table={table}"), &cookie).await?;
        let hidden = ["Autres valeurs", MASKED, MASKED, MASKED, MASKED].map(String::from).to_vec();
        assert_eq!(sheet.get(1..), Some([hidden].as_slice()), "{table}");
    }
    requests(&pool, 30, M, "email", Some("ar"), None).await?;
    requests(&pool, 6, M, "bot", Some("fr"), None).await?;
    for weeks in ["4", "13"] {
        let sheet = rows(&app, &format!("?table=channels&weeks={weeks}"), &cookie).await?;
        let last: Vec<(&str, &str)> =
            sheet.iter().skip(1).filter_map(|r| Some((r.first()?.as_str(), r.last()?.as_str()))).collect();
        assert_eq!(last, [("Email", "42"), ("Autres valeurs", MASKED)], "3 formulaires, donc le bot masqué aussi");
    }
    let sheet = rows(&app, "?table=languages", &cookie).await?;
    let named: Vec<_> = sheet.iter().skip(1).filter_map(|r| r.first()).collect();
    assert_eq!(named, ["Arabe", "Français", "Autres valeurs"]);
    Ok(())
}

/// AC-REPORT-4 : un agent n'a que ses lignes ; celles d'un autre lui sont refusées, et un observateur n'en voit aucune.
#[tokio::test]
async fn ac_p2_t6b_agent_sees_only_own_figures() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (me, mine) = signed_in(&pool, "Aïcha", "agent").await?;
    let (other, _) = signed_in(&pool, "Bilal", "agent").await?;
    let (_, viewer) = signed_in(&pool, "Chadi", "viewer").await?;
    requests(&pool, 6, M, "email", None, Some(&me)).await?;
    requests(&pool, 9, M, "email", None, Some(&other)).await?;
    for query in ["?table=agents".to_owned(), format!("?table=agents&agent={me}")] {
        let sheet = rows(&app, &query, &mine).await?;
        assert_eq!(sheet.len(), 5);
        assert!(sheet.iter().skip(1).all(|r| r.first().is_some_and(|name| name == "Aïcha")), "{sheet:?}");
        assert_eq!(
            sheet.last().and_then(|r| r.get(2..)),
            Some(["6", "moins de 5", "non montré : moins de 5 demandes", "300"].map(String::from).as_slice())
        );
    }
    let other = format!("?table=agents&agent={other}");
    assert_eq!(status(&app, &other, &mine).await?, StatusCode::FORBIDDEN);
    for query in ["?table=agents", &other] {
        assert_eq!(status(&app, query, &viewer).await?, StatusCode::FORBIDDEN);
    }
    assert_eq!(status(&app, "?table=weeks", &viewer).await?, StatusCode::OK, "les totaux, oui");
    Ok(())
}

/// AC-REPORT-4 : administrateur et propriétaire voient chaque agent, par ordre alphabétique, ou un seul.
#[tokio::test]
async fn ac_p2_t6b_admin_sees_each_agent() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (_, admin) = signed_in(&pool, "Zoé", "admin").await?;
    let (_, owner) = signed_in(&pool, "Émile", "owner").await?;
    let (bilal, _) = signed_in(&pool, "Bilal", "agent").await?;
    signed_in(&pool, "Chadi", "viewer").await?;
    requests(&pool, 6, M, "email", None, Some(&bilal)).await?;
    for cookie in [&admin, &owner] {
        let sheet = rows(&app, "?table=agents&weeks=13", cookie).await?;
        let mut names: Vec<_> = sheet.iter().skip(1).filter_map(|r| r.first()).collect();
        assert_eq!(names.len(), 39);
        names.dedup();
        assert_eq!(names, ["Bilal", "Émile", "Zoé"]);
        assert_eq!(sheet.get(13).and_then(|r| r.get(1..3)), Some(["2026-12-07", "6"].map(String::from).as_slice()));
        assert_eq!(rows(&app, &format!("?table=agents&agent={bilal}"), cookie).await?.len(), 5);
    }
    Ok(())
}

/// AC-REPORT-5 : aucun export ne porte de donnée d'un contact ; un nom d'agent ne devient pas une formule.
#[tokio::test]
async fn ac_p2_t6b_export_has_no_contact_data() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (agent, cookie) = signed_in(&pool, "=HYPERLINK(1)", "admin").await?;
    requests(&pool, 25, M, "email", Some("fr"), Some(&agent)).await?;
    for table in ["weeks", "channels", "languages", "products", "topics", "agents"] {
        for lang in ["fr", "ar", "en"] {
            let (status, headers, body) = get(&app, &format!("?table={table}&weeks=13"), &cookie, lang).await?;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(headers.get(header::CONTENT_TYPE).ok_or("type")?, "text/csv; charset=utf-8");
            assert_eq!(headers.get(header::CACHE_CONTROL).ok_or("cache")?, "no-store");
            let file = format!("attachment; filename=\"waqf-{table}-13-2026-09-14.csv\"");
            assert_eq!(headers.get(header::CONTENT_DISPOSITION).ok_or("fichier")?, file.as_str());
            for private in ["Nadia", "Contact", "example", "privé", "WS-"] {
                assert!(!body.contains(private), "{table} {lang} : {private}");
            }
            assert!(!body.contains("reports-"), "traduction manquante : {body}");
            assert!(!body.contains("\"="), "{table} : formule");
        }
    }
    assert!(get(&app, "?table=agents", &cookie, "fr").await?.2.contains("\"'=HYPERLINK(1)\""));
    Ok(())
}

/// Adresse illisible refusée ; sans la base `app_ro`, l'export dit qu'il n'est pas servi au lieu de lire en `app_rw`.
#[tokio::test]
async fn ac_p2_t6b_export_refuses_bad_address_and_missing_read_role() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (me, cookie) = signed_in(&pool, "Aïcha", "admin").await?;
    let served = app(&pool, true).await?;
    let agent = format!("?table=weeks&agent={me}");
    for query in ["?table=contacts", "?weeks=5", "?weeks=", "?table=agents&agent=x", &agent] {
        assert_eq!(status(&served, query, &cookie).await?, StatusCode::BAD_REQUEST, "{query}");
    }
    let (status, _, body) = get(&app(&pool, false).await?, "", &cookie, "fr").await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(body.contains("ne sont pas disponibles"), "{body}");
    Ok(())
}

/// « Autres valeurs » disparaît quand les valeurs montrées font le total de chaque semaine : elle ne dirait rien.
#[tokio::test]
async fn ac_p2_t6b_no_others_line_when_nothing_is_hidden() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (_, cookie) = signed_in(&pool, "Aïcha", "agent").await?;
    for week in 0..4 {
        requests(&pool, 7, M - week * 7 * DAY, "email", Some("fr"), None).await?;
    }
    let names = async |table: &str| -> R<Vec<String>> {
        let sheet = rows(&app, &format!("?table={table}"), &cookie).await?;
        Ok(sheet.into_iter().skip(1).filter_map(|row| row.into_iter().next()).collect())
    };
    assert_eq!(names("channels").await?, ["Email"]);
    // Produit et thème sont écrits par d'autres : aucun signe qui retourne le texte ne passe.
    sqlx::query("UPDATE conversations SET product = U&'\\202Eecran'").execute(&pool).await?;
    let product = names("products").await?.concat();
    assert!(product.contains("ecran") && !product.contains('\u{202e}'), "{product:?}");
    requests(&pool, 1, M - 7 * DAY, "widget", Some("fr"), None).await?;
    assert_eq!(names("channels").await?, ["Email", "Autres valeurs"]);
    Ok(())
}

/// Deux agents du même nom restent distincts, sans leur adresse ; chaque export laisse une ligne d'audit sans chiffre.
#[tokio::test]
async fn ac_p2_t6b_export_tells_namesakes_apart_and_is_audited() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (admin, cookie) = signed_in(&pool, "Zoé", "admin").await?;
    let (first, _) = signed_in(&pool, "Bilal", "agent").await?;
    let (second, _) = signed_in(&pool, "Bilal", "agent").await?;
    let mut names: Vec<_> =
        rows(&app, "?table=agents", &cookie).await?.into_iter().skip(1).filter_map(|r| r.into_iter().next()).collect();
    names.dedup();
    let end = |id: &str| id.chars().skip(32).collect::<String>();
    let mut expected = [format!("Bilal ({})", end(&first)), format!("Bilal ({})", end(&second)), "Zoé".to_owned()];
    // Même nom : l'ordre est celui des identifiants.
    if first > second {
        expected.swap(0, 1);
    }
    assert_eq!(names, expected);
    assert_eq!(status(&app, &format!("?table=agents&weeks=13&agent={first}"), &cookie).await?, StatusCode::OK);
    let audited: Vec<(String, serde_json::Value)> = sqlx::query_as(
        "SELECT actor_id::text, details FROM audit.audit_log WHERE action = 'reports.exported' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    let end = (M + 7 * DAY) / 1_000_000;
    let one = serde_json::json!({ "table": "agents", "weeks": 13, "end": end, "agent": first });
    let all = serde_json::json!({ "table": "agents", "weeks": 4, "end": end });
    assert_eq!(audited, [(admin.clone(), all), (admin, one)]);
    Ok(())
}

/// Lignes d'audit des exports.
async fn audited_exports(pool: &PgPool) -> R<i64> {
    let count = sqlx::query_scalar("SELECT count(*) FROM audit.audit_log WHERE action = 'reports.exported'");
    Ok(count.fetch_one(pool).await?)
}

/// Autant d'exports que la limite d'un compte, tous servis.
async fn all_allowed(app: &Router, cookie: &str) -> R {
    for n in 1..=limits::REPORT_EXPORT_MAX_PER_WINDOW {
        assert_eq!(status(app, "?table=weeks", cookie).await?, StatusCode::OK, "export {n}");
    }
    Ok(())
}

/// Au-delà de la limite d'un compte : 429, un message dans sa langue, ni CSV, ni lecture des chiffres, ni ligne d'audit ;
/// les autres comptes ne sont pas touchés.
#[tokio::test]
async fn ac_p2_t6b_export_limited_per_agent() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (_, mine) = signed_in(&pool, "Aïcha", "agent").await?;
    let (_, other) = signed_in(&pool, "Bilal", "agent").await?;
    all_allowed(&app, &mine).await?;
    let written = i64::from(limits::REPORT_EXPORT_MAX_PER_WINDOW);
    assert_eq!(audited_exports(&pool).await?, written);
    for (lang, message) in [("fr", "Trop d'exports"), ("en", "Too many exports"), ("ar", "عمليات تصدير كثيرة")]
    {
        let (status, headers, body) = get(&app, "?table=weeks", &mine, lang).await?;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{lang} : {body}");
        assert!(body.starts_with(message), "{lang} : {body}");
        assert_eq!(headers.get(header::CONTENT_DISPOSITION), None);
        assert_eq!(headers.get(header::CACHE_CONTROL).ok_or("cache")?, "no-store");
    }
    assert_eq!(audited_exports(&pool).await?, written, "un refus n'écrit rien");
    // Un export refusé ne lit pas les demandes : sans leur table, une lecture finirait en erreur 500.
    sqlx::query("ALTER TABLE conversations RENAME TO conversations_away").execute(&pool).await?;
    assert_eq!(status(&app, "?table=weeks", &mine).await?, StatusCode::TOO_MANY_REQUESTS);
    sqlx::query("ALTER TABLE conversations_away RENAME TO conversations").execute(&pool).await?;
    assert_eq!(status(&app, "?table=weeks", &other).await?, StatusCode::OK);
    Ok(())
}

/// La fenêtre passée, le même compte exporte de nouveau ; une microseconde avant, non.
#[tokio::test]
async fn ac_p2_t6b_export_allowed_again_after_window() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, clock) = app_with_clock(&pool, true).await?;
    let (_, cookie) = signed_in(&pool, "Aïcha", "agent").await?;
    all_allowed(&app, &cookie).await?;
    clock.advance(limits::REPORT_EXPORT_WINDOW - Duration::from_micros(1))?;
    assert_eq!(status(&app, "?table=weeks", &cookie).await?, StatusCode::TOO_MANY_REQUESTS);
    clock.advance(Duration::from_micros(1))?;
    assert_eq!(status(&app, "?table=weeks", &cookie).await?, StatusCode::OK);
    Ok(())
}

/// AC-REPORT-3 : l'écran montre les mêmes cases que l'export, donc les mêmes masques ; les délais s'y lisent en heures.
#[tokio::test]
async fn ac_p2_t6b_small_counts_masked_screen_and_csv() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (agent, cookie) = signed_in(&pool, "Aïcha", "agent").await?;
    requests(&pool, 12, M, "email", Some("fr"), Some(&agent)).await?;
    requests(&pool, 3, M + HOUR, "widget", Some("ar"), None).await?;
    requests(&pool, 30, M, "email", Some("ar"), None).await?;
    for weeks in ["4", "13"] {
        let (status, headers, page) = open(&app, &format!("/reports?weeks={weeks}"), &cookie, "fr").await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers.get(header::CACHE_CONTROL).ok_or("cache")?, "no-store");
        for table in ["channels", "languages", "products", "topics"] {
            let sheet = rows(&app, &format!("?table={table}&weeks={weeks}"), &cookie).await?;
            // Mêmes lignes, la dernière semaine d'abord.
            let mut lines = screen(&page, table)?;
            lines.iter_mut().filter_map(|line| line.get_mut(1..)).for_each(<[_]>::reverse);
            assert_eq!(lines.get(1..), sheet.get(1..), "{table} {weeks}");
            assert!(page.contains(&format!("href=\"/reports/csv?table={table}&amp;weeks={weeks}\"")), "{table}");
        }
        assert_eq!(screen(&page, "channels")?.get(1).and_then(|r| r.get(1)).map(String::as_str), Some(MASKED));
        // Les semaines sont en colonnes : chaque indicateur de l'export est une ligne, dans le même ordre.
        let sheet = rows(&app, &format!("?table=weeks&weeks={weeks}"), &cookie).await?;
        // Neuf lignes en vue, huit sous le repli : ensemble, chaque indicateur une seule fois (P1-T27).
        let (seen, detail) = (screen(&page, "weeks")?, screen(&page, "weeks-detail")?);
        assert_eq!((seen.len(), detail.len()), (10, 9));
        let shown: Vec<_> = seen.iter().chain(&detail).collect();
        let (head, weeks) = sheet.split_first().ok_or("en-tête")?;
        for at in 1..18 {
            let label = head.get(at).ok_or("indicateur")?.trim_end_matches(" (minutes)");
            let line = shown.iter().find(|line| line.first().is_some_and(|l| l == label)).ok_or(label)?;
            let column: Vec<_> =
                std::iter::once(head).chain(weeks.iter().rev()).filter_map(|row| row.get(at)).collect();
            let expected: Vec<_> = column
                .iter()
                .map(|c| if **c == "300" { "5\u{a0}h" } else { c.trim_end_matches(" (minutes)") })
                .collect();
            assert_eq!(line.iter().map(String::as_str).collect::<Vec<_>>(), expected);
        }
        assert!(page.contains("Les demandes revenues peuvent encore augmenter jusqu&#39;au 20 décembre 2026."));
        for private in ["Nadia", "example", "privé", "reports-"] {
            assert!(!page.contains(private), "{private}");
        }
    }
    let (_, _, page) = open(&app, "/reports", &cookie, "ar").await?;
    assert!(page.contains("dir=\"rtl\"") && page.contains("5 ساعات") && !page.contains("reports-"), "{page}");
    Ok(())
}

/// F-REPORT-1 : l'écran et l'export disent quel objectif s'applique, dans les trois langues.
#[tokio::test]
async fn ac_p2_t28_screen_and_csv_name_the_applied_target() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (_, cookie) = signed_in(&pool, "Aïcha", "agent").await?;
    for (lang, first, resolution) in [
        ("fr", "Premières réponses", "Résolutions"),
        ("en", "First replies", "Resolutions"),
        ("ar", "الردود الأولى", "الطلبات المنتهية"),
    ] {
        let target = match lang {
            "fr" => "dans l'objectif (priorité et réglage actuels)",
            "en" => "within target (current priority and settings)",
            _ => "ضمن الهدف (الأولوية والإعداد الحاليان)",
        };
        let (_, _, page) = open(&app, "/reports", &cookie, lang).await?;
        let (_, _, sheet) = get(&app, "?table=weeks&weeks=4", &cookie, lang).await?;
        let labels = [screen(&page, "weeks")?, screen(&page, "weeks-detail")?].concat();
        for label in [format!("{first} {target}"), format!("{resolution} {target}")] {
            assert!(labels.iter().any(|line| line.first() == Some(&label)), "écran {lang} : {label}");
            assert!(sheet.lines().next().is_some_and(|head| head.contains(&label)), "CSV {lang} : {label}");
        }
    }
    Ok(())
}

/// F-REPORT-4 à l'écran : les siens pour un agent, chacun pour un administrateur, aucun pour un observateur ; la page est
/// dans la navigation de tous. Sans la base `app_ro`, elle le dit.
#[tokio::test]
async fn ac_p2_t6b_screen_follows_role() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let served = app(&pool, true).await?;
    let (_, mine) = signed_in(&pool, "Aïcha", "agent").await?;
    let (_, admin) = signed_in(&pool, "Zoé", "admin").await?;
    let (_, viewer) = signed_in(&pool, "Chadi", "viewer").await?;
    for (cookie, title, names) in
        [(&mine, "Mes chiffres", ["Aïcha"].as_slice()), (&admin, "Par agent", &["Aïcha", "Zoé"])]
    {
        let (status, _, page) = open(&served, "/reports", cookie, "fr").await?;
        assert_eq!(status, StatusCode::OK);
        assert!(page.contains(&format!("<h2 id=\"agents\">{title}</h2>")));
        let lines = screen(&page, "agents")?;
        // Le nom n'est écrit que sur la première semaine de l'agent.
        let named: Vec<_> = lines.iter().skip(1).filter(|r| r.len() == 6).filter_map(|r| r.first()).collect();
        assert_eq!(named, names);
        assert_eq!(lines.len(), 1 + 4 * names.len());
    }
    let (status, _, page) = open(&served, "/reports", &viewer, "fr").await?;
    assert_eq!(status, StatusCode::OK);
    assert!(!page.contains("id=\"agents\"") && !page.contains("Aïcha"));
    assert!(page.contains("class=\"rail-lien\" href=\"/reports\" aria-current=\"true\""));
    assert_eq!(open(&served, "/reports?weeks=5", &mine, "fr").await?.0, StatusCode::BAD_REQUEST);
    let (status, _, page) = open(&app(&pool, false).await?, "/reports", &mine, "fr").await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(page.contains("ne sont pas disponibles") && !page.contains("<table"));
    Ok(())
}

/// P2-T6c (F-REPORT-3.2) : chaque réponse type active, ses insertions masquées sous 5, et celles jamais insérées ; un
/// observateur, qui n'a pas la bibliothèque, ne les voit pas.
#[tokio::test]
async fn ac_p2_t6c_response_use_shown_and_exported() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (id, agent) = signed_in(&pool, "Aicha", "agent").await?;
    let (_, viewer) = signed_in(&pool, "Lina", "viewer").await?;
    requests(&pool, 1, M, "email", None, None).await?;
    for (title, inserted, archived) in
        [("Adhan", 6, false), ("Iqama", 2, false), ("Jamais", 0, false), ("Vieille", 7, true)]
    {
        sqlx::query(
            "WITH r AS (INSERT INTO responses (title, scope, owner_id, verified_at, created_at, source_lang, archived_at)
                        VALUES ($1, 'public', $2::uuid, now(), now(), 'fr', CASE WHEN $4 THEN now() END) RETURNING id)
             INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
             SELECT c.id, 'ResponseInserted', jsonb_build_object('response_id', r.id::text, 'language', 'fr'), 'agent',
                    'epoch'::timestamptz + $5 * interval '1 microsecond'
             FROM r, conversations c, generate_series(1, $3)",
        )
        .bind(title)
        .bind(&id)
        .bind(inserted)
        .bind(archived)
        .bind(M + HOUR)
        .execute(&pool)
        .await?;
    }
    // Bords : au lundi 0 h UTC de la première des 4 semaines ; il y a 8 semaines (hors des 4, dans les 13) ; il y a 14.
    for (title, at) in [("Bord", M - 21 * DAY), ("Ancienne", M - 56 * DAY), ("Perdue", M - 98 * DAY)] {
        sqlx::query(
            "WITH r AS (INSERT INTO responses (title, scope, owner_id, verified_at, created_at, source_lang)
                        VALUES ($1, 'public', $2::uuid, now(), now(), 'fr') RETURNING id)
             INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
             SELECT c.id, 'ResponseInserted', jsonb_build_object('response_id', r.id::text, 'language', 'fr'), 'agent',
                    'epoch'::timestamptz + $3 * interval '1 microsecond'
             FROM r, conversations c, generate_series(1, 5)",
        )
        .bind(title)
        .bind(&id)
        .bind(at)
        .execute(&pool)
        .await?;
    }
    let got = rows(&app, "?table=responses&weeks=4", &agent).await?;
    let head = &got[0];
    assert_eq!((head.len(), head[0].as_str(), head[4].as_str()), (6, "Réponse type", "2026-12-07"));
    let line = |title: &str| got.iter().find(|r| r[0] == title).map(|r| (r[4].clone(), r[5].clone()));
    assert_eq!(line("Adhan"), Some(("6".into(), "oui".into())));
    assert_eq!(line("Iqama"), Some(("moins de 5".into(), "oui".into())));
    assert_eq!(line("Jamais"), Some(("moins de 5".into(), "non".into())));
    assert_eq!(line("Vieille"), None);
    let cells = |title: &str| got.iter().find(|r| r[0] == title).map(|r| r[1..].join("|"));
    let few = "moins de 5";
    assert_eq!(cells("Bord"), Some(format!("5|{few}|{few}|{few}|oui")));
    assert_eq!(cells("Ancienne"), Some(format!("{few}|{few}|{few}|{few}|oui")));
    assert_eq!(cells("Perdue"), Some(format!("{few}|{few}|{few}|{few}|non")));
    let page = open(&app, "/reports", &agent, "fr").await?.2;
    let shown = screen(&page, "responses")?;
    // À l'écran, la dernière semaine d'abord.
    assert_eq!(shown[1][..2], ["Adhan".to_owned(), "6".to_owned()], "{shown:?}");
    assert_eq!(status(&app, "?table=responses", &viewer).await?, StatusCode::FORBIDDEN);
    assert!(!open(&app, "/reports", &viewer, "fr").await?.2.contains("id=\"responses\""));
    Ok(())
}

/// P2-T6c (F-REPORT-3.1, 3.3, 3.4) : les trois tableaux à l'écran et à l'export, observateur compris.
#[tokio::test]
async fn ac_p2_t6c_priority_two_tables_shown_and_exported() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (id, _) = signed_in(&pool, "Aicha", "agent").await?;
    let (_, viewer) = signed_in(&pool, "Lina", "viewer").await?;
    requests(&pool, 6, M + HOUR, "email", None, Some(&id)).await?;
    let load = rows(&app, "?table=load&weeks=4", &viewer).await?;
    assert_eq!((load.len(), load[1][0].as_str(), load[1][4].as_str()), (43, "lundi 00-04 h", "6"));
    assert_eq!(load[2][0], "lundi 04-08 h");
    let exchanges = rows(&app, "?table=exchanges&weeks=4", &viewer).await?;
    assert_eq!((exchanges[1][4].as_str(), exchanges[1][3].as_str()), ("0", "moins de 5"));
    assert_eq!(exchanges[1][0], "Non renseigné");
    assert_eq!((load[0][0].as_str(), exchanges[0][0].as_str()), ("Jour et heure (UTC)", "Thème"));
    assert_eq!(rows(&app, "?table=automation&weeks=4", &viewer).await?.len(), 1);
    let page = open(&app, "/reports", &viewer, "fr").await?.2;
    assert_eq!(screen(&page, "load")?[1][..2], ["lundi 00-04 h".to_owned(), "6".to_owned()]);
    assert!(page.contains("id=\"exchanges\"") && page.contains("id=\"automation\""));
    Ok(())
}

/// F-REPORT-1 : produits et thèmes portent leur nom du catalogue, dans la langue de l'agent, même retirés ; chaque sorte a le
/// sien ; un code hors du catalogue reste tel quel ; un catalogue illisible laisse lire les chiffres.
#[tokio::test]
async fn ac_p2_t28_products_and_topics_show_their_catalogue_name() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (id, cookie) = signed_in(&pool, "Aicha", "agent").await?;
    sqlx::raw_sql(
        "INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position, retired)
         VALUES ('product', 'son', '=Télé', 'تلفاز', 'TV set', 1, true), ('theme', 'son', 'Le son', 'الصوت', 'Sound', 1, false)",
    )
    .execute(&pool)
    .await?;
    requests(&pool, 25, M + HOUR, "email", None, Some(&id)).await?;
    sqlx::query("UPDATE conversations SET product = 'son', topic = 'son'").execute(&pool).await?;
    // Une seule réponse, venue d'une réponse type : ce thème est un sujet à automatiser.
    sqlx::raw_sql(
        r#"INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
           SELECT c.id, e.type, e.payload, 'system', c.created_at + interval '1 hour' FROM conversations c,
                (VALUES ('PublicReplyQueued', '{"message_id": "m"}'::jsonb), ('PublicReplySent', '{"message_id": "m"}'),
                        ('ResponseInserted', '{}')) AS e (type, payload)"#,
    )
    .execute(&pool)
    .await?;
    for (table, fr, ar, en) in [
        ("products", "'=Télé", "تلفاز", "TV set"),
        ("topics", "Le son", "الصوت", "Sound"),
        ("exchanges", "Le son", "الصوت", "Sound"),
        ("automation", "Le son", "الصوت", "Sound"),
    ] {
        for (lang, name) in [("fr", fr), ("ar", ar), ("en", en)] {
            let body = get(&app, &format!("?table={table}"), &cookie, lang).await?.2;
            assert!(body.contains(&format!("\n\"{name}\"")) && !body.contains("\"son\""), "{table} {lang} : {body}");
            let page = screen(&open(&app, "/reports", &cookie, lang).await?.2, table)?;
            assert_eq!(page[1][0], name.trim_start_matches('\''), "{table} {lang}");
        }
    }
    // Deux thèmes du même nom : le code les distingue ; un produit du même nom n'y change rien.
    sqlx::raw_sql(
        "INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position)
         VALUES ('theme', 'son-2', 'Le son', 'x', 'y', 2), ('theme', 'son-3', 'z', 'z', 'Sound', 3), ('product', 'autre', 'Son', 'الصوت', 'z', 4)",
    )
    .execute(&pool)
    .await?;
    for (lang, name) in [("fr", "Le son (son)"), ("ar", "الصوت"), ("en", "Sound (son)")] {
        assert_eq!(screen(&open(&app, "/reports", &cookie, lang).await?.2, "topics")?[1][0], name);
    }
    sqlx::query("UPDATE conversations SET product = 'perdu'").execute(&pool).await?;
    assert_eq!(rows(&app, "?table=products", &cookie).await?[1][0], "perdu");
    sqlx::query("ALTER TABLE catalogue_items RENAME TO ailleurs").execute(&pool).await?;
    assert_eq!(rows(&app, "?table=topics", &cookie).await?[1][0], "son");
    assert_eq!(screen(&open(&app, "/reports", &cookie, "fr").await?.2, "topics")?[1][0], "son");
    Ok(())
}

/// AC-ADMIN-1-7 : les semaines et la charge suivent le fuseau de l'organisation, nommé à l'écran et dans l'export.
#[tokio::test]
async fn ac_p2_t40_reports_follow_the_time_zone() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, true).await?;
    let (_, viewer) = signed_in(&pool, "Lina", "viewer").await?;
    // Dimanche 23 h 30 UTC ; à Paris, lundi 0 h 30 ; à Los Angeles, dimanche 15 h 30.
    requests(&pool, 6, M - HOUR / 2, "email", None, None).await?;
    for (zone, shown, slot) in [
        ("UTC", "UTC", "dimanche 20-24 h"),
        ("Europe/Paris", "Europe/Paris", "lundi 00-04 h"),
        ("America/Los_Angeles", "America/Los Angeles", "dimanche 12-16 h"),
    ] {
        sqlx::query("UPDATE service_settings SET time_zone = $1").bind(zone).execute(&pool).await?;
        let load = rows(&app, "?table=load&weeks=4", &viewer).await?;
        assert_eq!(load[0][0], format!("Jour et heure ({shown})"));
        let line = load.iter().find(|row| row[1..].iter().any(|cell| cell == "6")).ok_or("charge")?;
        let week = if zone == "Europe/Paris" { 4 } else { 3 };
        assert_eq!((line[0].as_str(), line[week].as_str()), (slot, "6"), "{zone}");
        assert_eq!(load[0][4], "2026-12-07", "{zone} : le lundi, tel qu'il s'écrit là-bas");
        let page = open(&app, "/reports", &viewer, "fr").await?.2;
        assert!(page.contains(&format!("({shown})")), "{zone} : {page}");
    }
    // Réglage illisible : une erreur, jamais une page vide.
    sqlx::query("ALTER TABLE service_settings RENAME COLUMN time_zone TO ailleurs").execute(&pool).await?;
    assert_eq!(status(&app, "?table=load", &viewer).await?, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(open(&app, "/reports", &viewer, "fr").await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    Ok(())
}
