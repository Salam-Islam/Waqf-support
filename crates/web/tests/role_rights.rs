//! P2-T39 : page `/admin/role-rights`, les droits de chaque rôle réglés par le propriétaire, avec sa clé. Données inventées, domaines `example.*`.

use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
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
/// 30 novembre 2026.
const NOW: i64 = 1_796_000_000_000_000;
const TOKEN: [u8; 32] = [7; 32];
const PAGE: &str = "/admin/role-rights";
const CONFIRM: &str = "/admin/role-rights/confirm";
/// Tous les droits réglables, comme l'administrateur au départ.
const ALL: &str = "person_data shared_macros tag_catalog bot_edit bot_publish bot_resume kb_edit kb_publish manage_team \
                   settings audit_log bot_administer reception bulk_reply";
const STARTING: &str = "shared_macros tag_catalog bot_edit kb_edit reception";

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
    Ok(web::router_with_reports(settings()?, pool.clone(), clock, pool.clone())?)
}

/// Session complète d'un compte de ce rôle, ouverte à NOW.
async fn account(pool: &PgPool, role: &str, seed: u8) -> R<String> {
    sqlx::query(
        "WITH a AS (INSERT INTO agents (email, display_name, role, created_at, security_changed_at)
                    VALUES ($3 || '@example.org', $3, $3::agent_role, '2026-01-01', '2026-01-01') RETURNING id)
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

/// Ce que le formulaire demande : les cases cochées de l'agent, de l'administrateur, et le délai.
fn asked(agent: &str, admin: &str, hours: &str) -> String {
    let column = |role: &str, names: &str| names.split_whitespace().map(|n| format!("{role}={n}&")).collect::<String>();
    let wait = if hours.is_empty() { String::new() } else { format!("wait=1&hours={hours}") };
    format!("{CONFIRM}?{}{}{wait}", column("agent", agent), column("admin", admin))
}

async fn get(app: &Router, path: &str, who: &str) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(Request::get(path).header(header::COOKIE, who).body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Ce que le script envoie une fois la clé touchée (`token`).
async fn save(app: &Router, who: &str, version: i64, wanted: [&str; 3], token: bool) -> R<StatusCode> {
    let res = app.clone().oneshot(Request::get("/login").header(header::COOKIE, who).body(Body::empty())?).await?;
    let cookie = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let [agent, admin, hours] = wanted;
    let mut req = Request::post(CONFIRM)
        .header(header::COOKIE, format!("{cookie}; {who}"))
        .header("HX-CSRF", after.split('"').next().ok_or("jeton mal formé")?)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json");
    if token {
        req = req.header("X-Waqf-Reauth", BASE64URL_NOPAD.encode(&TOKEN));
    }
    let body = format!(r#"{{"version":"{version}","agent":"{agent}","admin":"{admin}","hours":"{hours}"}}"#);
    Ok(app.clone().oneshot(req.body(Body::from(body))?).await?.status())
}

async fn agent_rights(pool: &PgPool) -> R<String> {
    Ok(sqlx::query_scalar("SELECT array_to_string(agent_rights, ' ') FROM role_rights").fetch_one(pool).await?)
}

/// La case d'un rôle, telle qu'affichée.
fn cell<'h>(html: &'h str, role: &str, name: &str) -> R<&'h str> {
    let start = html.find(&format!(r#"name="{role}" value="{name}""#)).ok_or("case absente")?;
    Ok(html.get(start..).and_then(|rest| rest.split("</td>").next()).ok_or("case coupée")?)
}

/// D20 : un propriétaire seul ouvre la page et change le tableau. Dans les trois langues, sans texte manquant.
#[tokio::test]
async fn ac_p2_t39_page_for_owners_only() -> R {
    let (pool, _db) = testkit::db::shipped().await?;
    let app = app(&pool)?;
    let change = asked("", ALL, "");
    for (seed, role) in [(1, "viewer"), (2, "agent"), (3, "admin")] {
        let who = account(&pool, role, seed).await?;
        key(&pool).await?;
        for path in [PAGE, change.as_str()] {
            assert_eq!(get(&app, path, &who).await?.0, StatusCode::NOT_FOUND, "{role} {path}");
        }
        assert_eq!(save(&app, &who, 0, ["", ALL, ""], true).await?, StatusCode::NOT_FOUND, "{role}");
        assert!(!get(&app, "/admin", &who).await?.1.contains(PAGE), "{role}");
    }
    let owner = account(&pool, "owner", 4).await?;
    assert!(get(&app, "/admin", &owner).await?.1.contains(&format!(r#"href="{PAGE}""#)));
    let removed = asked("bot_edit bot_publish", ALL, "24");
    for (lang, title) in [("fr", "Droits de chaque rôle"), ("en", "What each role can do"), ("ar", "صلاحيات كل دور")]
    {
        for path in [PAGE, removed.as_str()] {
            let (status, html) = get(&app, path, &format!("{owner}; __Host-waqf-lang={lang}")).await?;
            assert_eq!(status, StatusCode::OK);
            for key in [">roles-", "\"roles-", "'roles-", " roles-", "settings-back", "reauth-"] {
                assert!(!html.contains(key), "clé non traduite {key}, {lang} : {html}");
            }
            assert!(path != PAGE || html.contains(&format!("<h1>{title}</h1>")), "{lang} : {html}");
        }
    }
    assert_eq!(agent_rights(&pool).await?, STARTING);
    Ok(())
}

/// Les cases montrent ce qui est enregistré ; la saisie refusée revient telle quelle, avec le droit qui manque nommé.
#[tokio::test]
async fn ac_p2_t39_page_shows_the_table_and_names_what_misses() -> R {
    let (pool, _db) = testkit::db::shipped().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    account(&pool, "agent", 2).await?;
    let html = get(&app, PAGE, &owner).await?.1;
    assert_eq!(html.matches(r#"name="agent" value="#).count(), 14, "{html}");
    assert_eq!(html.matches(r#"name="admin" value="#).count(), 14, "{html}");
    for name in ALL.split_whitespace() {
        let on = STARTING.split_whitespace().any(|n| n == name);
        let agent = cell(&html, "agent", name)?;
        assert_eq!((agent.contains(" checked"), agent.contains("data-was")), (on, on), "{name} : {agent}");
        assert!(cell(&html, "admin", name)?.contains(" checked data-was"), "{name}");
    }
    assert!(html.contains("1 personne</small>") && html.contains("<small>aucun</small>"), "{html}");
    assert_eq!(html.matches("Demande la passkey").count(), 5, "{html}");
    assert!(cell(&html, "agent", "bot_publish")?.contains(r#"data-needs="bot_edit""#), "{html}");
    assert!(cell(&html, "admin", "kb_publish")?.contains(r#"data-needs="kb_edit""#), "{html}");
    assert!(!html.contains("Des changements attendent") && !html.contains("Il n’y a que vous"), "{html}");

    for (path, said) in [
        (asked("bot_publish", ALL, ""), "Cochez aussi « Modifier le bot » : un droit coché en a besoin."),
        (
            asked("reception", "settings", ""),
            "Cochez aussi « Voir les emails non traités et les indésirables » pour l’administrateur",
        ),
        (asked("", ALL, "0"), "Délai en heures (de 1 à 168)"),
        (asked("", ALL, "169"), "Délai en heures (de 1 à 168)"),
        (format!("{CONFIRM}?admin=settings&wait=1"), "Délai en heures (de 1 à 168)"),
        (asked("tout", ALL, ""), "Ces droits n’ont pas pu être lus."),
    ] {
        let (status, html) = get(&app, &path, &owner).await?;
        let error = html.split(r#"role="alert""#).nth(1).and_then(|rest| rest.split("</p>").next()).unwrap_or_default();
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}");
        assert!(error.contains(said), "{path} : {error}");
        assert!(!html.contains(r#"id="settings-roles""#), "rien à confirmer : {html}");
    }
    let html = get(&app, &asked("bot_publish", ALL, ""), &owner).await?.1;
    let kept = cell(&html, "agent", "bot_publish")?;
    assert!(kept.contains(" checked") && !kept.contains("data-was"), "{kept}");
    let lost = cell(&html, "agent", "bot_edit")?;
    assert!(!lost.contains(" checked") && lost.contains("data-was"), "{lost}");

    // Rien de changé : dit, sans demander la clé.
    let (status, html) = get(&app, &asked(STARTING, ALL, ""), &owner).await?;
    assert!(
        status == StatusCode::OK && html.contains("Aucun changement") && !html.contains("settings-roles"),
        "{html}"
    );
    Ok(())
}

/// Qui gagne et qui perd quoi, puis la clé : l'effet est immédiat, et « Remettre comme avant » ramène au tableau précédent.
#[tokio::test]
async fn ac_p2_t39_page_changes_at_once_with_the_key() -> R {
    let (pool, _db) = testkit::db::shipped().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    let agent = account(&pool, "agent", 2).await?;
    assert_eq!(get(&app, "/admin/tags", &agent).await?.0, StatusCode::OK);
    let wanted = "shared_macros bot_edit bot_publish kb_edit reception";
    let (_, html) = get(&app, &asked(wanted, ALL, ""), &owner).await?;
    let [_, shown] = html.split(r#"<div class="droits-revue">"#).collect::<Vec<_>>()[..] else {
        return Err("revue".into());
    };
    let gains = shown.find("Pourront aussi").ok_or("gains")?;
    let losses = shown.find("Ne pourront plus").ok_or("pertes")?;
    let [publish, tags] = ["Mettre le bot en ligne", "Gérer les étiquettes"].map(|label| shown.find(label));
    assert!(publish > Some(gains) && publish < Some(losses) && tags > Some(losses), "{shown}");
    assert!(shown.contains("<h2>Agents</h2>") && !shown.contains("<h2>Administrateurs</h2>"), "{shown}");
    assert!(shown.contains("<bdi>agent</bdi>") && shown.contains("valent dès la confirmation"), "{shown}");
    assert!(!shown.contains("Délai avant un nouveau droit"), "le délai ne change pas : {shown}");
    assert!(shown.contains(&format!(r#"name="agent" value="{wanted}""#)), "{shown}");
    let back = shown.split(r#"data-back=""#).nth(1).and_then(|rest| rest.split('"').next()).ok_or("retour")?;
    let back = back.replace("&#38;", "&").replace("&amp;", "&");

    assert_eq!(save(&app, &owner, 0, [wanted, ALL, ""], false).await?, StatusCode::UNAUTHORIZED);
    key(&pool).await?;
    for wrong in [["bot_publish", ALL, ""], ["", ALL, "0"], ["", ALL, "x"], ["tout", ALL, ""]] {
        assert_eq!(save(&app, &owner, 0, wrong, true).await?, StatusCode::UNPROCESSABLE_ENTITY, "{wrong:?}");
    }
    assert_eq!(save(&app, &owner, 1, [wanted, ALL, ""], true).await?, StatusCode::CONFLICT);
    assert_eq!(agent_rights(&pool).await?, STARTING);
    key(&pool).await?;
    assert_eq!(save(&app, &owner, 0, [wanted, ALL, ""], true).await?, StatusCode::NO_CONTENT);
    assert_eq!(agent_rights(&pool).await?, wanted);
    assert_eq!(get(&app, "/admin/tags", &agent).await?.0, StatusCode::NOT_FOUND, "même session, droit parti");

    // Le retour offre l'ancien tableau, à confirmer lui aussi ; une adresse abîmée n'offre rien.
    let html = get(&app, &back, &owner).await?.1;
    assert!(html.contains("Les droits sont enregistrés."), "{html}");
    let undo = html.split(r#"<div class="fait-gestes"><a href=""#).nth(1).and_then(|rest| rest.split('"').next());
    let undo = undo.ok_or("remettre")?.replace("&#38;", "&").replace("&amp;", "&");
    let html = get(&app, &undo, &owner).await?.1;
    assert!(html.contains(&format!(r#"name="agent" value="{STARTING}""#)), "{html}");
    let html = get(&app, &format!("{PAGE}?saved=1&agent=bot_edit"), &owner).await?.1;
    assert!(html.contains("Les droits sont enregistrés.") && !html.contains("Remettre comme avant"), "{html}");
    assert!(!get(&app, &format!("{PAGE}?saved=2"), &owner).await?.1.contains("Les droits sont enregistrés."));

    // Les valeurs de départ : une saisie proposée, rien d'enregistré.
    let html = get(&app, &format!("{PAGE}?start=1"), &owner).await?.1;
    let tags = cell(&html, "agent", "tag_catalog")?;
    assert!(tags.contains(" checked") && !tags.contains("data-was"), "{tags}");
    assert_eq!(agent_rights(&pool).await?, wanted);
    Ok(())
}

/// Un délai réglé par le propriétaire : l'ajout attend, la page le dit et permet de l'abandonner ; le retrait n'attend pas.
#[tokio::test]
async fn ac_p2_t39_page_says_what_waits() -> R {
    let (pool, _db) = testkit::db::shipped().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    account(&pool, "admin", 2).await?;
    let html = get(&app, &asked(STARTING, ALL, "24"), &owner).await?.1;
    assert!(html.contains("Délai avant un nouveau droit : 24 heures"), "{html}");
    key(&pool).await?;
    assert_eq!(save(&app, &owner, 0, [STARTING, ALL, "24"], true).await?, StatusCode::NO_CONTENT);
    let html = get(&app, PAGE, &owner).await?.1;
    assert!(html.contains(r#"name="wait" value="1" aria-describedby="droits-delai-aide" checked data-was"#), "{html}");
    assert!(html.contains(r#"value="24" data-was="24""#), "{html}");

    let wanted = "shared_macros tag_catalog bot_edit kb_edit bulk_reply";
    let html = get(&app, &asked(wanted, ALL, "24"), &owner).await?.1;
    // 1er décembre : 24 heures après NOW, à la minute suivante.
    assert!(html.contains("Le reste commencera à cette heure") && html.contains("2026-12-01 00:54 UTC"), "{html}");
    key(&pool).await?;
    assert_eq!(save(&app, &owner, 1, [wanted, ALL, "24"], true).await?, StatusCode::NO_CONTENT);
    assert_eq!(agent_rights(&pool).await?, "shared_macros tag_catalog bot_edit kb_edit");
    let html = get(&app, PAGE, &owner).await?.1;
    assert!(
        html.contains("Des changements attendent") && html.contains("<li>Agent : Envoyer une réponse groupée</li>"),
        "{html}"
    );
    let waits = cell(&html, "agent", "bulk_reply")?;
    assert!(waits.contains(" checked data-was") && waits.contains("En attente"), "{waits}");
    assert_eq!(html.matches(r#"class="attend""#).count(), 1, "{html}");

    let drop = html.split("Abandonner ces changements").next().and_then(|before| before.rsplit(r#"<a href=""#).next());
    let drop = drop.and_then(|rest| rest.split('"').next()).ok_or("abandonner")?;
    let html = get(&app, &drop.replace("&#38;", "&").replace("&amp;", "&"), &owner).await?.1;
    assert!(
        html.contains("Droits en attente abandonnés") && html.contains("<li>Agent : Envoyer une réponse groupée</li>")
    );
    assert!(!html.contains("Pourront aussi") && !html.contains("Ne pourront plus"), "{html}");
    key(&pool).await?;
    let kept = "shared_macros tag_catalog bot_edit kb_edit";
    assert_eq!(save(&app, &owner, 2, [kept, ALL, "24"], true).await?, StatusCode::NO_CONTENT);
    assert!(!get(&app, PAGE, &owner).await?.1.contains("Des changements attendent"));

    // Décocher le délai attend aussi : la page dit celui qui vaut encore. Un autre ajout repousse ce qui attendait.
    let html = get(&app, &asked(kept, ALL, ""), &owner).await?.1;
    assert!(!html.contains("Ce qui attendait déjà"), "{html}");
    key(&pool).await?;
    assert_eq!(save(&app, &owner, 3, [kept, ALL, ""], true).await?, StatusCode::NO_CONTENT);
    let html = get(&app, PAGE, &owner).await?.1;
    let said = "<li>Délai avant un nouveau droit : aucun. D’ici là, il reste à 24 heures.</li>";
    assert!(html.contains("Des changements attendent") && html.contains(said), "{html}");
    let html = get(&app, &asked(wanted, ALL, ""), &owner).await?.1;
    assert!(html.contains("Ce qui attendait déjà attendra jusqu’à cette heure aussi."), "{html}");
    assert!(html.contains("Délai avant un nouveau droit : aucun"), "demandé, pas encore en vigueur : {html}");
    let html = get(&app, &asked(wanted, ALL, "24"), &owner).await?.1;
    assert!(!html.contains("Ce qui attendait déjà"), "rien de gardé : {html}");
    key(&pool).await?;
    assert_eq!(save(&app, &owner, 4, [wanted, ALL, "24"], true).await?, StatusCode::NO_CONTENT);
    let html = get(&app, &asked(&format!("{wanted} reception"), ALL, "24"), &owner).await?.1;
    assert!(html.contains("Ce qui attendait déjà"), "{html}");
    Ok(())
}

/// Le tableau a changé pendant la saisie : dit avant la clé, avec le tableau actuel, sans remettre ce qui vient d'être retiré.
#[tokio::test]
async fn ac_p2_t39_page_says_when_the_table_changed_meanwhile() -> R {
    let (pool, _db) = testkit::db::shipped().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    assert!(get(&app, PAGE, &owner).await?.1.contains(r#"name="version" value="0""#));
    let started = format!("{}&version=0", asked("reception", ALL, ""));
    assert!(get(&app, &started, &owner).await?.1.contains(r#"id="settings-roles""#));
    key(&pool).await?;
    assert_eq!(save(&app, &owner, 0, ["", "settings", ""], true).await?, StatusCode::NO_CONTENT);
    for path in [started, format!("{}&version=0", asked("bot_publish", ALL, ""))] {
        let (status, html) = get(&app, &path, &owner).await?;
        assert_eq!(status, StatusCode::CONFLICT, "{path}");
        assert!(html.contains("Les droits ont changé entre-temps.") && !html.contains("settings-roles"), "{html}");
        assert!(html.contains(r#"name="version" value="1""#), "{html}");
        assert!(!cell(&html, "agent", "reception")?.contains(" checked"), "{html}");
    }
    // La saisie la plus longue est lue jusqu'au bout ; ce qui dépasse ne l'est pas.
    let (longest, padding) = (format!("{}&version=0", asked(ALL, ALL, "24")), "x=1&".repeat(31));
    assert_eq!(get(&app, &longest, &owner).await?.0, StatusCode::CONFLICT);
    assert_eq!(get(&app, &format!("{CONFIRM}?{padding}version=0"), &owner).await?.0, StatusCode::OK);
    let fresh = format!("{}&version=1", asked("settings", "settings", ""));
    assert!(get(&app, &fresh, &owner).await?.1.contains(r#"id="settings-roles""#));
    Ok(())
}

/// Une personne seule : rien à régler, inviter quelqu'un, le tableau replié ; à deux, le tableau.
#[tokio::test]
async fn ac_p2_t39_page_alone_has_nothing_to_set() -> R {
    let (pool, _db) = testkit::db::shipped().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    let html = get(&app, PAGE, &owner).await?.1;
    assert!(html.contains("Il n’y a que vous dans l’outil") && html.contains(r#"href="/admin/team/invite""#), "{html}");
    assert!(html.contains("<details><summary>Voir les droits de départ"), "{html}");
    let html = get(&app, &format!("{PAGE}?start=1"), &owner).await?.1;
    assert!(html.contains("<details open><summary>"), "une saisie en cours reste visible : {html}");
    account(&pool, "viewer", 2).await?;
    let html = get(&app, PAGE, &owner).await?.1;
    assert!(!html.contains("Il n’y a que vous") && !html.contains("<summary>Voir les droits"), "{html}");
    Ok(())
}

/// Beaucoup de monde : les premiers noms, puis le nombre des autres.
#[tokio::test]
async fn ac_p2_t39_page_bounds_the_names() -> R {
    let (pool, _db) = testkit::db::shipped().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    sqlx::query(
        "INSERT INTO agents (email, display_name, role)
         SELECT 'n' || n || '@example.org', 'Nom ' || lpad(n::text, 2, '0'), 'agent' FROM generate_series(1, 14) AS n",
    )
    .execute(&pool)
    .await?;
    let html = get(&app, &asked("", ALL, ""), &owner).await?.1;
    assert!(html.contains("<bdi>Nom 12</bdi> et 2 autres personnes") && !html.contains("Nom 13"), "{html}");
    assert!(get(&app, PAGE, &owner).await?.1.contains("14 personnes</small>"));
    Ok(())
}

/// Sur la page d'une personne : le droit que son rôle donne est dit ; celui que l'auteur n'a pas ne se coche pas, mais se retire.
#[tokio::test]
async fn ac_p2_t39_member_page_follows_the_table() -> R {
    let (pool, _db) = testkit::db::shipped().await?;
    let app = app(&pool)?;
    let admin = account(&pool, "admin", 1).await?;
    account(&pool, "agent", 2).await?;
    let id: String = sqlx::query_scalar("SELECT id::text FROM agents WHERE role = 'agent'").fetch_one(&pool).await?;
    let page = format!("/admin/team/{id}");
    let line = |html: &str, name: &str| -> R<String> {
        let start = html.find(&format!(r#"name="extra" value="{name}""#)).ok_or("case absente")?;
        Ok(html.get(start..).and_then(|rest| rest.split("</p>").next()).ok_or("ligne coupée")?.to_owned())
    };
    let html = get(&app, &page, &admin).await?.1;
    assert!(line(&html, "tag_catalog")?.contains("Son rôle lui donne déjà ce droit."), "{html}");
    let bulk = line(&html, "bulk_reply")?;
    assert!(!bulk.contains("Son rôle") && !bulk.contains(" disabled"), "{bulk}");
    sqlx::query(
        "UPDATE role_rights SET admin_rights = array_remove(array_remove(admin_rights, 'bulk_reply'), 'bot_resume')",
    )
    .execute(&pool)
    .await?;
    sqlx::query("INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at) SELECT $1::uuid, 'bot_resume', id, now() FROM agents WHERE role = 'admin'")
        .bind(&id)
        .execute(&pool)
        .await?;
    let html = get(&app, &page, &admin).await?.1;
    let bulk = line(&html, "bulk_reply")?;
    assert!(bulk.contains(" disabled") && bulk.contains("Votre rôle n’a pas ce droit"), "{bulk}");
    let held = line(&html, "bot_resume")?;
    assert!(held.contains(" checked data-held") && !held.contains(" disabled"), "se retire : {held}");
    Ok(())
}

/// Compte bloqué après un changement (G6) : la page le dit avant la clé ; retirer reste possible.
#[tokio::test]
async fn ac_p2_t39_page_says_when_the_owner_is_locked() -> R {
    let (pool, _db) = testkit::db::shipped().await?;
    let app = app(&pool)?;
    let owner = account(&pool, "owner", 1).await?;
    let sql = "UPDATE service_settings SET bot_lockout_on = true, bot_lockout_hours = 5, bot_second_person = 'risky'";
    sqlx::query(sql).execute(&pool).await?;
    sqlx::query("UPDATE agents SET security_changed_at = to_timestamp($1 / 1000000)").bind(NOW).execute(&pool).await?;
    let more = "shared_macros tag_catalog bot_edit kb_edit reception bulk_reply";
    let html = get(&app, &asked(more, ALL, ""), &owner).await?.1;
    assert!(html.contains("Votre compte a changé il y a peu") && html.contains("retirer des droits"), "{html}");
    assert!(!html.contains(r#"id="settings-roles""#) && !html.contains(r#"id="reauth""#), "{html}");
    key(&pool).await?;
    assert_eq!(save(&app, &owner, 0, [more, ALL, ""], true).await?, StatusCode::CONFLICT);
    assert!(get(&app, &asked("", ALL, ""), &owner).await?.1.contains(r#"id="settings-roles""#));
    key(&pool).await?;
    assert_eq!(save(&app, &owner, 0, ["", ALL, ""], true).await?, StatusCode::NO_CONTENT);
    Ok(())
}
