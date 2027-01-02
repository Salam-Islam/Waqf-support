//! P2-T42b : page `/admin/settings-file`, réglages téléchargés, montrés puis repris. Données inventées, domaines `example.*`.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use data_encoding::BASE64URL_NOPAD;
use domain::Timestamp;
use sqlx::PgPool;
use store::sessions::{ReauthPurpose, ReauthTokenHash};
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{CsrfKey, IpHashKey, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
/// 2026-11-30 00:53:20 UTC.
const NOW: i64 = 1_796_000_000_000_000;
const TOKEN: [u8; 32] = [7; 32];
const PAGE: &str = "/admin/settings-file";
const DOWNLOAD: &str = "/admin/settings-file/download";
const REVIEW: &str = "/admin/settings-file/review";
const CONFIRM: &str = "/admin/settings-file/confirm";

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
    Ok(web::router(settings, pool.clone(), Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?)))?)
}

/// Session complète d'un compte de ce rôle.
async fn account(pool: &PgPool, role: &str, seed: u8) -> R<String> {
    sqlx::query(
        "WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ($3 || '@example.org', $3, $3::agent_role) RETURNING id)
         INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind)
         SELECT sha256($1), id, t, t, t + interval '7 days', 'full' FROM a, to_timestamp($2 / 1000000) AS t",
    )
    .bind([seed; 32].as_slice())
    .bind(NOW)
    .bind(role)
    .execute(pool)
    .await?;
    Ok(format!("__Host-sid={}", BASE64URL_NOPAD.encode(&[seed; 32])))
}

/// La personne vient de toucher sa clé pour les réglages sensibles.
async fn key(pool: &PgPool) -> R {
    sqlx::query("UPDATE sessions SET reauth_at = to_timestamp($1::bigint / 1000000), reauth_token_hash = $2")
        .bind(NOW)
        .bind(ReauthTokenHash::of(&TOKEN, ReauthPurpose::SensitiveSettings).as_bytes().as_slice())
        .execute(pool)
        .await?;
    Ok(())
}

async fn answer(app: &Router, request: Request<Body>) -> R<(StatusCode, HeaderMap, String)> {
    let (parts, body) = app.clone().oneshot(request).await?.into_parts();
    Ok((parts.status, parts.headers, String::from_utf8(to_bytes(body, 1 << 22).await?.to_vec())?))
}

async fn get(app: &Router, path: &str, who: &str) -> R<(StatusCode, HeaderMap, String)> {
    answer(app, Request::get(path).header(header::COOKIE, who).body(Body::empty())?).await
}

async fn post(
    app: &Router,
    path: &str,
    who: &str,
    (kind, body): (&str, String),
    token: bool,
) -> R<(StatusCode, String)> {
    let (_, headers, html) = get(app, "/login", who).await?;
    let cookie = headers.get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?.split(';').next().ok_or("vide")?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let mut req = Request::post(path)
        .header(header::COOKIE, format!("{cookie}; {who}"))
        .header("HX-CSRF", after.split('"').next().ok_or("jeton mal formé")?)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, kind);
    if token {
        req = req.header("X-Waqf-Reauth", BASE64URL_NOPAD.encode(&TOKEN));
    }
    let (status, _, html) = answer(app, req.body(Body::from(body))?).await?;
    Ok((status, html))
}

async fn review(app: &Router, who: &str, file: &str) -> R<(StatusCode, String)> {
    let form = url::form_urlencoded::Serializer::new(String::new()).append_pair("content", file).finish();
    post(app, REVIEW, who, ("application/x-www-form-urlencoded", form), false).await
}

async fn save(app: &Router, who: &str, [content, seen]: [&str; 2], token: bool) -> R<StatusCode> {
    let body = serde_json::json!({"content": content, "seen": seen}).to_string();
    Ok(post(app, CONFIRM, who, ("application/json", body), token).await?.0)
}

/// La valeur d'un champ caché de la page.
fn hidden(html: &str, name: &str) -> R<String> {
    let start = format!(r#"form="settings-file" name="{name}" value=""#);
    let value = html.split(&start).nth(1).and_then(|rest| rest.split('"').next()).ok_or("champ absent")?;
    let marks = [("&#34;", "\""), ("&#39;", "'"), ("&#60;", "<"), ("&#62;", ">"), ("&#38;", "&")];
    Ok(marks.into_iter().fold(value.to_owned(), |text, (coded, mark)| text.replace(coded, mark)))
}

/// Les lignes du tableau : libellé, avant, après, et les éléments touchés.
fn rows(html: &str) -> Vec<Vec<String>> {
    let table = html.split("<tbody>").nth(1).and_then(|rest| rest.split("</tbody>").next()).unwrap_or_default();
    let text = |cell: &str| cell.replace("<bdi>", "").replace("</bdi>", "");
    let row = |line: &str| {
        let cells = line.replace("<th scope=\"row\">", "<td>").replace("</th>", "</td>");
        cells.split("<td>").skip(1).filter_map(|cell| cell.split("</td>").next()).map(text).collect()
    };
    table.split("<tr>").skip(1).map(row).collect()
}

fn file(parts: &str) -> String {
    format!(r#"{{"kind":"waqf-settings","format":1,{parts}}}"#)
}

/// D17 et D20 : un agent ne voit rien ; un administrateur télécharge ; un propriétaire reprend. Dans les trois langues.
#[tokio::test]
async fn ac_p2_t42_settings_file_taken_by_admins_given_by_owners() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let new = file(r#""tool_name":"Autre""#);
    for (seed, role) in [(1, "viewer"), (2, "agent"), (3, "admin")] {
        let who = account(&pool, role, seed).await?;
        key(&pool).await?;
        let expected = if role == "admin" { StatusCode::OK } else { StatusCode::NOT_FOUND };
        let (status, _, html) = get(&app, PAGE, &who).await?;
        assert_eq!((status, get(&app, DOWNLOAD, &who).await?.0), (expected, expected), "{role}");
        assert!(!html.contains(r#"type="file""#), "{role} : {html}");
        assert_eq!(review(&app, &who, &new).await?.0, StatusCode::NOT_FOUND, "{role}");
        assert_eq!(save(&app, &who, [&new, ""], true).await?, StatusCode::NOT_FOUND, "{role}");
    }
    let owner = account(&pool, "owner", 4).await?;
    let all = file(
        r##""tool_name":"Autre","accent":"#7a1f5c","languages":{"offered":["fr","ar","en"],"default":"en"},"time_zone":"Africa/Tunis","team_hours":{"friday":"09:00-12:00"},"routing":"off","follow_ups":"as_new",
           "signatures":{"fr":"a","ar":"b","en":"c"},"everyday":{"reply_cancel_secs":0},"bot_review_days":0,
           "lasting":{"raw_days":90},"sessions":{"signed_in_max_days":1},"organisation":{"name":"N","address":"A",
           "contact":"c@example.org","host":"H","mail_host":"M","backup_days":3,"outside_eu":true}"##,
    );
    for lang in ["fr", "en", "ar"] {
        let who = format!("{owner}; __Host-waqf-lang={lang}");
        let (_, _, html) = get(&app, PAGE, &who).await?;
        let (_, shown) = review(&app, &who, &all).await?;
        assert_eq!(rows(&shown).len(), 21, "{shown}");
        for key in [">file-", "> file-", ">org-", ">setting", ">hub-", ">sessions-", ">tool-name"] {
            assert!(!html.contains(key) && !shown.contains(key), "{key} non traduite, {lang} : {shown}");
        }
    }
    // Chaque état dit le bon, avant et après.
    let table = rows(&review(&app, &owner, &all).await?.1);
    let said = |name: &str| table.iter().find(|row| row[0] == name).map(|row| [row[1].clone(), row[2].clone()]);
    assert_eq!(
        said("Langue par défaut, quand le navigateur n&#39;en demande aucune de la liste"),
        Some(["Français".into(), "English".into()]),
        "{table:?}"
    );
    assert_eq!(said("Répartition des nouvelles demandes"), Some(["Allumée".into(), "Coupée".into()]), "{table:?}");
    // P2-T32c : une phrase lue par le public ne change pas sans être montrée.
    let hours = Some(["vide".into(), "le vendredi, de 09:00 à 12:00".into()]);
    assert_eq!(said("Horaires de l&#39;équipe"), hours, "{table:?}");
    // P1-T24
    let follow = [
        "Elle revient à la personne qui suivait la demande, si elle est présente.",
        "Elle est donnée comme une demande nouvelle.",
    ];
    assert_eq!(said("Suite d&#39;une demande fermée"), Some(follow.map(String::from)), "{table:?}");
    let (_, headers, text) = get(&app, DOWNLOAD, &owner).await?;
    assert_eq!(headers[header::CONTENT_DISPOSITION], "attachment; filename=\"waqf-settings.json\"");
    assert_eq!(
        (&headers[header::CONTENT_TYPE], &headers[header::CACHE_CONTROL]),
        (&"application/json".parse()?, &"no-store".parse()?)
    );
    assert!(text.contains("\"tool_name\": \"\""), "{text}");
    assert!(review(&app, &owner, &text).await?.1.contains("rien à changer"));
    Ok(())
}

/// Avant et après, seulement ce qui change ; puis la clé, et les réglages valent tout de suite.
#[tokio::test]
async fn ac_p2_t42_settings_file_shown_then_taken() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    let new = file(
        r#""tool_name":"Aide <b>","everyday":{"reply_cancel_secs":30},"lasting":{"sent_file_days":100},"sessions":{"signed_in_max_days":7}"#,
    );
    let (status, html) = review(&app, &owner, &new).await?;
    assert_eq!(status, StatusCode::OK);
    let expected = [
        vec!["Nom de l&#39;outil", "vide", "Aide &#60;b&#62;", ""],
        vec!["Délai pour annuler une réponse envoyée", "10 secondes", "30 secondes", ""],
        vec![
            "Supprimer les fichiers envoyés, ce nombre de jours après la fermeture de la demande",
            "jamais",
            "100 jours",
            "0",
        ],
    ];
    assert_eq!(rows(&html), expected, "{html}");
    // Les fichiers envoyés ne partent qu'avec une demande fermée ; sans association, aucune politique n'est en ligne.
    assert!(
        html.contains("La fermeture automatique est sur « jamais »")
            && !html.contains("politique de confidentialité que lit")
            && !html.contains("met en ligne la politique")
    );
    assert!(!html.contains("connexion ouverte"), "{html}");
    let (content, seen) = (hidden(&html, "content")?, hidden(&html, "seen")?);
    let named = "SELECT tool_name::text FROM service_settings";
    assert_eq!(sqlx::query_scalar::<_, Option<String>>(named).fetch_one(&pool).await?, None, "rien avant la clé");
    assert_eq!(save(&app, &owner, [&content, &seen], false).await?, StatusCode::UNAUTHORIZED);
    key(&pool).await?;
    assert_eq!(save(&app, &owner, [&content, "autre"], true).await?, StatusCode::CONFLICT);
    assert_eq!(save(&app, &owner, ["{}", &seen], true).await?, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(save(&app, &owner, [&content, &seen], true).await?, StatusCode::NO_CONTENT);
    assert_eq!(sqlx::query_scalar::<_, Option<String>>(named).fetch_one(&pool).await?.as_deref(), Some("Aide <b>"));
    let (_, _, html) = get(&app, "/admin/settings-file?saved=1", &owner).await?;
    assert!(html.contains("Réglages repris du fichier.") && html.contains("Aide &#60;b&#62;</title>"), "{html}");
    assert!(!get(&app, PAGE, &owner).await?.2.contains("Réglages repris du fichier."));
    // Le jeton ne sert qu'une fois.
    assert_eq!(save(&app, &owner, [&content, &seen], true).await?, StatusCode::UNAUTHORIZED);
    Ok(())
}

/// Ce que la durée des connexions et l'association changent est dit ; le reste ne l'est pas.
#[tokio::test]
async fn ac_p2_t42_settings_file_effects_said() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    let (policy, counts, close) = ("La politique de confidentialité que lit", "Déjà concernés", "Une demande fermée");
    let (_, html) = review(&app, &owner, &file(r#""sessions":{"signed_in_max_days":2}"#)).await?;
    assert!(html.contains("Aucune connexion ouverte ne s’arrête") && !html.contains(policy), "{html}");
    assert!(!html.contains(counts) && !html.contains(close) && !html.contains("sur « jamais »"), "{html}");
    let organisation = r#""organisation":{"name":"N","address":"A","contact":"c@example.org","host":"H","mail_host":"M",
        "backup_days":3,"outside_eu":false}"#;
    let (_, html) = review(&app, &owner, &file(organisation)).await?;
    assert!(html.contains("met en ligne la politique") && !html.contains(policy) && !html.contains(counts), "{html}");
    assert!(rows(&html).contains(&vec![
        "Un de ces prestataires est hors de l&#39;Union européenne".into(),
        "vide".into(),
        "non".into()
    ]));
    // L'association en place : la politique, déjà en ligne, suit.
    let (content, seen) = (hidden(&html, "content")?, hidden(&html, "seen")?);
    key(&pool).await?;
    assert_eq!(save(&app, &owner, [&content, &seen], true).await?, StatusCode::NO_CONTENT);
    let (_, html) = review(&app, &owner, &file(&organisation.replace("\"N\"", "\"O\""))).await?;
    assert!(html.contains(policy) && !html.contains("met en ligne la politique"), "{html}");
    let (_, html) = review(&app, &owner, &file(r#""tool_name":"Autre""#)).await?;
    assert!(!html.contains(policy) && !html.contains("met en ligne la politique"), "{html}");
    // Sans fermeture ni suppression des fichiers envoyés, rien à signaler sur la fermeture.
    let (_, html) = review(&app, &owner, &file(r#""lasting":{"raw_days":200}"#)).await?;
    assert!(html.contains(close) && !html.contains("sur « jamais »"), "{html}");
    let lasting = r#""lasting":{"auto_close_hours":200,"sent_file_days":100}"#;
    let (_, html) = review(&app, &owner, &file(lasting)).await?;
    assert!(html.contains(close) && html.contains(policy) && !html.contains("sur « jamais »"), "{html}");
    Ok(())
}

/// P2-T16 : repris d'un fichier, l'âge d'archivage n'annonce pas de nombre, et dit que rien n'est supprimé.
#[tokio::test]
async fn ac_p2_t16_settings_file_says_archive_age() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    let (_, html) = review(&app, &owner, &file(r#""lasting":{"mailbox_archive_months":12}"#)).await?;
    let label = "Ranger les vieux emails de la boîte mail dans son dossier d&#39;archives, sans les supprimer, après";
    let expected: [Vec<String>; 1] = [[label, "24 mois", "12 mois", "compté au passage"].map(String::from).to_vec()];
    assert_eq!(rows(&html), expected, "{html}");
    assert!(html.contains("Un email rangé n&#39;est pas supprimé"), "{html}");
    Ok(())
}

/// P2-T8b5 : un fichier qui rendrait anonymes les vieilles demandes le dit, avec leur nombre ; un autre n'en parle pas.
#[tokio::test]
async fn ac_p2_t8b_settings_file_says_requests_become_anonymous() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    let warning = "Une demande rendue anonyme ne revient pas";
    let (_, html) = review(&app, &owner, &file(r#""lasting":{"anonymise_months":24}"#)).await?;
    let label = "Rendre anonymes les demandes d&#39;une personne quand tout est fini depuis";
    let expected: [Vec<String>; 1] = [[label, "jamais", "24 mois", "0"].map(String::from).to_vec()];
    assert_eq!(rows(&html), expected, "{html}");
    assert!(html.contains(warning), "{html}");
    let (_, html) = review(&app, &owner, &file(r#""lasting":{"mailbox_archive_months":12}"#)).await?;
    assert!(!html.contains(warning), "{html}");
    Ok(())
}

/// Un fichier refusé dit pourquoi, sans répéter ce qu'il contient, et n'ouvre pas la clé.
#[tokio::test]
async fn ac_p2_t42_settings_file_refusal_explained() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    let big = " ".repeat(domain::limits::SETTINGS_FILE_MAX_BYTES + 1);
    for (text, said) in [
        ("repere".to_owned(), "Ce n’est pas un fichier de réglages"),
        (r#"{"kind":"repere","format":1}"#.to_owned(), "Ce n’est pas un fichier de réglages"),
        (r#"{"kind":"waqf-settings","format":2}"#.to_owned(), "version plus récente"),
        (big, "trop gros"),
        (file(r#""everyday":{"reply_cancel_secs":99}"#), "Délai pour annuler une réponse envoyée"),
        (file(r#""everyday":{"repere":1}"#), "dans le fichier : Au quotidien."),
        (file(r#""time_zone":"Europe/Repere""#), "dans le fichier : Fuseau horaire."),
        (file(r#""team_hours":{"monday":"repere"}"#), "dans le fichier : Horaires de l&#39;équipe."),
        (file(r#""languages":{"offered":[],"default":"fr"}"#), "dans le fichier : Langues proposées."),
        (file(r#""routing":"repere""#), "dans le fichier : Répartition des nouvelles demandes."),
        (file(r#""signatures":{"repere":""}"#), "dans le fichier : Signature des réponses."),
        (file(r#""reminders":{"repere":1}"#), "dans le fichier : Rappels et seuils."),
        (file(r#""pauses":{"repere":1}"#), "dans le fichier : Durées de pause."),
        (file(r#""lasting":{"repere":1}"#), "dans le fichier : Fermeture et suppression."),
        (file(r#""sessions":{"repere":1}"#), "dans le fichier : Durée des connexions."),
    ] {
        let (status, html) = review(&app, &owner, &text).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");
        assert!(html.contains(said) && !html.to_lowercase().contains("repere"), "{said} : {html}");
        assert!(!html.contains(r#"form="settings-file""#), "{html}");
    }
    Ok(())
}

/// P2-T58 : la place des images reprise d'un fichier se lit en images, pas en jours.
#[tokio::test]
async fn ac_p2_t58_settings_file_counts_in_images() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    let (_, html) = review(&app, &owner, &file(r#""images":{"library_images":2000}"#)).await?;
    let row = rows(&html).into_iter().next().ok_or("aucune ligne")?;
    assert_eq!(
        row.get(..3),
        Some(&["Images gardées en tout", "1000 images", "2000 images"].map(String::from)[..]),
        "{html}"
    );
    Ok(())
}
