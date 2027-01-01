//! P2-T38c : pages `/admin/mailboxes`, les boîtes mail réglées par le propriétaire, avec sa clé. Données inventées, domaines
//! `example.*`.

use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use data_encoding::BASE64URL_NOPAD;
use domain::{Timestamp, limits};
use sqlx::PgPool;
use store::sessions::{ReauthPurpose, ReauthTokenHash};
use testkit::FakeClock;
use tower::ServiceExt;
use web::client_ip::ClientIpSource;
use web::{ContactForm, CsrfKey, IpHashKey, Options, PublicOrigin, Settings};

type R<T = ()> = Result<T, Box<dyn Error>>;

const ORIGIN: &str = "https://support.example.org";
/// 30 novembre 2026.
const NOW: i64 = 1_796_000_000_000_000;
const TOKEN: [u8; 32] = [7; 32];
const PAGE: &str = "/admin/mailboxes";
const EDIT: &str = "/admin/mailboxes/edit";
const CONFIRM: &str = "/admin/mailboxes/confirm";

fn settings() -> R<Settings> {
    Ok(Settings {
        public_origin: PublicOrigin::parse(ORIGIN)?,
        client_ip: ClientIpSource::parse("proxy", &PublicOrigin::parse(ORIGIN)?)?,
        ip_hash_key: IpHashKey::from_hex(&"21".repeat(32))?,
        csrf_key: CsrfKey::from_hex(&"11".repeat(32))?,
        csrf_key_previous: None,
        conversation_prefix: domain::ConversationPrefix::parse("WS")?,
        allowed_links: domain::response::AllowedLinks::parse(&[])?,
        reply_cancel: domain::reply::CancelWindow::default(),
        sla: domain::sla::SlaPolicy::default(),
    })
}

/// Un dossier de secrets jetable, propre à chaque test.
fn folder(test: &str) -> R<PathBuf> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("mailboxes-page").join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("mailboxes"))?;
    fs::create_dir_all(dir.join("blobs"))?;
    fs::set_permissions(dir.join("blobs"), fs::Permissions::from_mode(0o700))?;
    Ok(dir)
}

fn put(path: &Path, value: &str) -> R {
    fs::write(path, value)?;
    Ok(fs::set_permissions(path, fs::Permissions::from_mode(0o440))?)
}

fn app(pool: &PgPool, dir: Option<&Path>, blobs: bool) -> R<Router> {
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    let mut options = Options { mail_secrets: dir.map(Path::to_owned), ..Options::default() };
    if let (Some(dir), true) = (dir, blobs) {
        options.blobs = Some(Arc::new(store::blobs::FsBlobStore::open(&dir.join("blobs"))?));
    }
    Ok(web::router_with_options(settings()?, pool.clone(), clock, options)?)
}

/// Session complète d'un compte de ce rôle, ouverte à NOW.
async fn account(pool: &PgPool, role: &str, seed: u8) -> R<String> {
    sqlx::query(
        "WITH a AS (INSERT INTO agents (email, display_name, role, created_at)
                    VALUES ($3 || '@example.org', $3, $3::agent_role, '2026-01-01') RETURNING id)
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

async fn get(app: &Router, path: &str, who: &str) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(Request::get(path).header(header::COOKIE, who).body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Un envoi signé par la page : session, jeton anti-CSRF, origine.
async fn signed(app: &Router, who: &str, path: &str) -> R<axum::http::request::Builder> {
    let res = app.clone().oneshot(Request::get("/login").header(header::COOKIE, who).body(Body::empty())?).await?;
    let cookie = res.headers().get(header::SET_COOKIE).ok_or("pas de cookie")?.to_str()?;
    let cookie = cookie.split(';').next().ok_or("cookie vide")?.to_owned();
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    Ok(Request::post(path)
        .header(header::COOKIE, format!("{cookie}; {who}"))
        .header("HX-CSRF", after.split('"').next().ok_or("jeton mal formé")?)
        .header(header::ORIGIN, ORIGIN))
}

/// Ce que le script envoie une fois la clé touchée (`token`).
async fn save(app: &Router, who: &str, form: &[(&str, &str)], token: bool) -> R<StatusCode> {
    let mut req = signed(app, who, CONFIRM).await?.header(header::CONTENT_TYPE, "application/json");
    if token {
        req = req.header("X-Waqf-Reauth", BASE64URL_NOPAD.encode(&TOKEN));
    }
    let body: serde_json::Map<String, serde_json::Value> =
        form.iter().map(|(name, value)| ((*name).to_owned(), (*value).into())).collect();
    let body = serde_json::to_vec(&body)?;
    Ok(app.clone().oneshot(req.body(Body::from(body))?).await?.status())
}

/// « Tester » : l'état, et le résultat montré.
async fn tried(app: &Router, who: &str, body: &str) -> R<(StatusCode, String)> {
    let req = signed(app, who, &format!("{PAGE}/test")).await?;
    let req =
        req.header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").body(Body::from(body.to_owned()))?;
    let res = app.clone().oneshot(req).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Une boîte neuve, avec ces champs changés.
fn form<'a>(changed: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
    let mut form = vec![
        ("box", ""),
        ("version", "0"),
        ("address", "support@example.org"),
        ("imap_host", "imap.example.org"),
        ("smtp_host", "smtp.example.org"),
        ("smtp_port", "465"),
        ("secret", "mailbox-support"),
    ];
    form.retain(|(name, _)| !changed.iter().any(|(other, _)| other == name));
    form.extend_from_slice(changed);
    form
}

fn query(form: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(format!("{CONFIRM}?")).extend_pairs(form).finish()
}

async fn stored(pool: &PgPool) -> R<Vec<(String, String, i32, bool, i64)>> {
    Ok(sqlx::query_as("SELECT id::text, imap_host, smtp_port, enabled, setup_version FROM mailboxes ORDER BY address")
        .fetch_all(pool)
        .await?)
}

/// D17 et D20 : un agent ne voit rien ; un administrateur lit ; un propriétaire change. Dans les trois langues.
#[tokio::test]
async fn ac_p2_t38_mailboxes_read_by_admins_changed_by_owners() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, Some(&folder("droits")?), true)?;
    let new = form(&[]);
    for (seed, role) in [(1, "viewer"), (2, "agent")] {
        let who = account(&pool, role, seed).await?;
        key(&pool).await?;
        for path in [PAGE, EDIT, &query(&new)] {
            assert_eq!(get(&app, path, &who).await?.0, StatusCode::NOT_FOUND, "{role} {path}");
        }
        assert_eq!(save(&app, &who, &new, true).await?, StatusCode::NOT_FOUND, "{role}");
    }
    let (admin, owner) = (account(&pool, "admin", 3).await?, account(&pool, "owner", 4).await?);
    let (status, html) = get(&app, PAGE, &admin).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Aucune boîte.") && html.contains("Seul un propriétaire"), "{html}");
    assert!(!html.contains(EDIT), "{html}");
    key(&pool).await?;
    for path in [EDIT, &query(&new)] {
        assert_eq!(get(&app, path, &admin).await?.0, StatusCode::NOT_FOUND, "{path}");
    }
    assert_eq!(save(&app, &admin, &new, true).await?, StatusCode::NOT_FOUND);
    // Sans la clé, le propriétaire non plus.
    assert_eq!(save(&app, &owner, &new, false).await?, StatusCode::UNAUTHORIZED);
    assert!(stored(&pool).await?.is_empty());
    assert_eq!(save(&app, &owner, &new, true).await?, StatusCode::NO_CONTENT);
    let id = stored(&pool).await?[0].0.clone();
    for language in ["fr", "ar", "en"] {
        let who = format!("{owner}; lang={language}");
        for path in [
            PAGE.to_owned(),
            EDIT.to_owned(),
            format!("{EDIT}?box={id}"),
            query(&form(&[("address", "b@example.org")])),
        ] {
            let (status, html) = get(&app, &path, &who).await?;
            assert_eq!(status, StatusCode::OK, "{path}");
            for key in
                [">mailbox-f", ">mailbox-h", ">mailboxes-", ">mailbox-o", ">mailbox-a", "> mailbox-", ">settings-"]
            {
                assert!(!html.contains(key), "{key} non traduite, {language} {path}");
            }
        }
    }
    for path in [format!("{EDIT}?box=x"), format!("{EDIT}?box=00000000-0000-0000-0000-000000000001")] {
        assert_eq!(get(&app, &path, &owner).await?.0, StatusCode::NOT_FOUND, "{path}");
    }
    Ok(())
}

/// Le parcours entier : la boîte s'enregistre hors service, la page donne la commande du mot de passe, puis elle entre en
/// service. L'accueil des réglages et le guide suivent. Le mot de passe n'est jamais montré.
#[tokio::test]
async fn ac_p2_t38_mailbox_added_then_put_in_use() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let dir = folder("parcours")?;
    let (app, owner) = (app(&pool, Some(&dir), true)?, account(&pool, "owner", 1).await?);
    let (_, guide) = get(&app, "/admin/start", &owner).await?;
    assert!(guide.contains(r#"href="/admin/mailboxes""#), "{guide}");
    // Une boîte neuve part du port chiffré dès la connexion.
    let (_, html) = get(&app, EDIT, &owner).await?;
    assert!(html.contains("<option selected>465</option>"), "{html}");
    // P1-T27 : avant le premier champ, la page dit qu'il faudra la personne qui gère le serveur.
    let (before, _) = html.split_once("<form class=\"reglages-form\"").ok_or("formulaire")?;
    assert!(before.contains("le mot de passe ne se tape pas ici"), "{before}");
    // En service tout de suite : la confirmation dit ce qui manque, sans bouton ; l'envoi direct est refusé.
    let on = form(&[("enabled", "1")]);
    let (status, html) = get(&app, &query(&on), &owner).await?;
    assert_eq!(status, StatusCode::OK);
    let command = "sudo bash /srv/waqf/stack/mailbox-secret.sh mailbox-support";
    assert!(html.contains(r#"id="manque""#) && html.contains(command), "{html}");
    assert!(!html.contains("settings-mailbox") && !html.contains(r#"id="mise-en-service""#), "{html}");
    key(&pool).await?;
    assert_eq!(save(&app, &owner, &on, true).await?, StatusCode::CONFLICT);
    // Hors service : enregistrée.
    let off = form(&[]);
    let (_, html) = get(&app, &query(&off), &owner).await?;
    assert!(html.contains(r#"id="settings-mailbox""#) && !html.contains(r#"id="manque""#), "{html}");
    // Le même délai avant et après l'enregistrement (P1-T22t).
    assert!(html.contains("en moins d’une minute") && !html.contains("tout de suite"), "{html}");
    assert!(html.contains(r#"id="lien-serveur""#), "{html}");
    for said in ["imap.example.org", "465", "non réglé", r#"<input type="hidden" name="enabled" value="">"#] {
        assert!(html.contains(said), "{said} : {html}");
    }
    assert_eq!(save(&app, &owner, &off, true).await?, StatusCode::NO_CONTENT);
    let found = stored(&pool).await?;
    let (id, version) = (found[0].0.as_str(), found[0].4);
    assert_eq!((found[0].1.as_str(), found[0].2, found[0].3, version), ("imap.example.org", 465, false, 1));
    let (_, html) = get(&app, &format!("{PAGE}?saved=1"), &owner).await?;
    for said in ["Enregistré.", "Hors service", command, &format!("{EDIT}?box={id}")] {
        assert!(html.contains(said), "{said} : {html}");
    }
    let (_, home) = get(&app, "/admin?q=boites", &owner).await?;
    assert!(home.contains(r#"href="/admin/mailboxes""#) && !home.contains("1 en service"), "hors service : {home}");
    // Le mot de passe posé : la page le dit, sans jamais le montrer.
    put(&dir.join("mailboxes/mailbox-support"), "tres-secret")?;
    let change = form(&[("box", id), ("version", "1"), ("address", ""), ("enabled", "1"), ("smtp_port", "587")]);
    let (_, html) = get(&app, &query(&change), &owner).await?;
    assert!(html.contains(r#"id="mise-en-service""#) && html.contains("présent sur le serveur"), "{html}");
    assert!(html.contains("<bdi>465</bdi> → ") && html.contains("<strong><bdi>587</bdi></strong>"), "{html}");
    assert!(!html.contains("tres-secret") && !html.contains(command), "{html}");
    assert!(!html.contains(r#"id="lien-serveur""#), "ni serveur ni nom de mot de passe changé : {html}");
    let list =
        html.split_once(r#"<ul id="changements">"#).and_then(|(_, rest)| rest.split_once("</ul>")).ok_or("liste")?.0;
    assert_eq!(list.matches("<li>").count(), 2, "seulement ce qui change : {list}");
    key(&pool).await?;
    assert_eq!(save(&app, &owner, &change, true).await?, StatusCode::NO_CONTENT);
    let found = stored(&pool).await?;
    assert_eq!((found[0].2, found[0].3, found[0].4), (587, true, 2));
    let (_, html) = get(&app, PAGE, &owner).await?;
    assert!(html.contains("En service :") && !html.contains(command) && !html.contains("tres-secret"), "{html}");
    let (_, home) = get(&app, "/admin?q=boites", &owner).await?;
    assert!(home.contains(r#"href="/admin/mailboxes""#) && home.contains("1 en service"), "{home}");
    let (_, guide) = get(&app, "/admin/start", &owner).await?;
    assert!(guide.contains("support@example.org") && guide.contains(r#"href="/admin/sending""#), "{guide}");
    // Déjà en service : un autre changement n'annonce plus la mise en service ; rien de changé le dit.
    let junk = form(&[("box", id), ("version", "2"), ("enabled", "1"), ("smtp_port", "587"), ("junk_folder", "Junk")]);
    let (_, html) = get(&app, &query(&junk), &owner).await?;
    assert!(!html.contains(r#"id="mise-en-service""#) && html.contains("Junk"), "{html}");
    let same = form(&[("box", id), ("version", "2"), ("enabled", "1"), ("smtp_port", "587")]);
    let (_, html) = get(&app, &query(&same), &owner).await?;
    assert!(html.contains("reglage-erreur") && !html.contains("settings-mailbox"), "{html}");
    Ok(())
}

/// Chaque refus garde la saisie et nomme ce qui ne va pas, avant la clé ; l'envoi direct est refusé aussi.
#[tokio::test]
async fn ac_p2_t38_refused_mailbox_keeps_what_was_typed() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let dir = folder("refus")?;
    put(&dir.join("mailbox-support"), "x")?;
    let (app, owner) = (app(&pool, Some(&dir), true)?, account(&pool, "owner", 1).await?);
    for (name, wrong) in [
        ("address", "pas une adresse"),
        ("imap_host", "192.0.2.1"),
        ("smtp_host", "local"),
        ("smtp_port", "25"),
        ("secret", "csrf_key"),
        ("send_user", "a b"),
        ("authserv_id", "é"),
    ] {
        let typed = form(&[(name, wrong)]);
        let (status, html) = get(&app, &query(&typed), &owner).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{name}");
        let field = html.split_once(&format!(r#"name="{name}""#)).ok_or("champ")?.1.split_once('>').ok_or("fin")?.0;
        assert!(field.contains(r#"aria-invalid="true""#), "{name} : {field}");
        assert!(name == "smtp_port" || field.contains(&format!(r#"value="{wrong}""#)), "{name} : {field}");
        assert_eq!(html.matches("aria-invalid").count(), 1, "{name}");
        assert_eq!(html.contains("<details class=\"plus\" open>"), name == "send_user", "{name}");
        key(&pool).await?;
        assert_eq!(save(&app, &owner, &typed, true).await?, StatusCode::UNPROCESSABLE_ENTITY, "{name}");
    }
    // Un seul réglage facultatif rempli : la saisie rendue ne le cache pas.
    for (name, value) in [("server_copies", "1"), ("plus_addressing", "1"), ("junk_folder", "Junk")] {
        let (_, html) = get(&app, &query(&form(&[("address", "x"), (name, value)])), &owner).await?;
        assert!(html.contains("<details class=\"plus\" open>"), "{name} : {html}");
    }
    key(&pool).await?;
    let first = form(&[("enabled", "1")]);
    assert_eq!(save(&app, &owner, &first, true).await?, StatusCode::NO_CONTENT, "secret monté seul : accepté");
    let id = stored(&pool).await?[0].0.clone();
    sqlx::query("UPDATE service_settings SET form_version = 1, form_on = true, form_mailbox = $1::uuid")
        .bind(&id)
        .execute(&pool)
        .await?;
    for (changed, said) in [
        (vec![("box", "")], "a déjà sa boîte"),
        (
            vec![("box", ""), ("address", "b@example.org"), ("imap_host", "imap.example.net")],
            "déjà lié à un autre serveur",
        ),
        (vec![("box", id.as_str()), ("version", "1")], "Le formulaire de contact ouvert"),
        (vec![("box", id.as_str()), ("version", "2"), ("enabled", "1")], "Un collègue a changé"),
        (vec![("box", id.as_str()), ("version", ""), ("enabled", "1")], "Un collègue a changé"),
    ] {
        let typed = form(&changed);
        let (status, html) = get(&app, &query(&typed), &owner).await?;
        assert_eq!(status, StatusCode::CONFLICT, "{said}");
        assert!(html.contains(said) && html.contains(r#"value="smtp.example.org""#), "{said} : {html}");
        key(&pool).await?;
        assert_eq!(save(&app, &owner, &typed, true).await?, StatusCode::CONFLICT, "{said}");
    }
    // Une panne de la base n'est pas un refus : le script ne la confond pas avec le changement d'un collègue.
    sqlx::query("ALTER TABLE mailboxes ADD CONSTRAINT panne CHECK (address <> 'c@example.org')").execute(&pool).await?;
    key(&pool).await?;
    let broken = save(&app, &owner, &form(&[("address", "c@example.org")]), true).await?;
    assert_eq!(broken, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(stored(&pool).await?.len(), 1);
    Ok(())
}

/// P1-T22t : une boîte réglée hors de l'écran, sans le dossier où l'hébergeur range les réponses, se modifie quand même.
#[tokio::test]
async fn ac_p1_t27_password_name_proposed_for_a_new_mailbox() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let dir = folder("propose")?;
    let (app, owner) = (app(&pool, Some(&dir), true)?, account(&pool, "owner", 1).await?);
    let (status, html) = get(&app, "/admin/mailboxes/edit", &owner).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"<input name="secret" value="mailbox-support""#), "{html}");
    // Le nom du mot de passe d'envoi, facultatif, reste vide.
    assert!(html.contains(r#"<input name="send_secret" value="""#), "{html}");
    // Un champ vidé à la main n'est pas rempli de nouveau.
    let (_, html) = get(&app, &query(&form(&[("secret", "")])), &owner).await?;
    assert!(html.contains(r#"<input name="secret" value="""#), "{html}");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t22_mailbox_without_its_folder_still_changes() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (app, owner) = (app(&pool, Some(&folder("sans-dossier")?), true)?, account(&pool, "owner", 1).await?);
    key(&pool).await?;
    let neuf = form(&[("server_copies", "1")]);
    assert_eq!(save(&app, &owner, &neuf, true).await?, StatusCode::UNPROCESSABLE_ENTITY, "une boîte neuve le demande");
    assert_eq!(save(&app, &owner, &form(&[]), true).await?, StatusCode::NO_CONTENT);
    sqlx::query("UPDATE mailboxes SET sent_copy = 'server'").execute(&pool).await?;
    let id = stored(&pool).await?[0].0.clone();
    let change = form(&[("box", &id), ("version", "1"), ("server_copies", "1"), ("smtp_port", "587")]);
    let (status, html) = get(&app, &query(&change), &owner).await?;
    assert!(status == StatusCode::OK && html.contains(r#"id="settings-mailbox""#), "{html}");
    key(&pool).await?;
    assert_eq!(save(&app, &owner, &change, true).await?, StatusCode::NO_CONTENT);
    assert_eq!(stored(&pool).await?[0].2, 587);
    Ok(())
}

/// Aucune tâche de fond.
struct Quiet;

impl domain::ports::TaskHealth for Quiet {
    fn stalled(&self, _: Timestamp) -> Vec<&'static str> {
        Vec::new()
    }
}

/// Le formulaire ouvert par la configuration du serveur garde sa boîte en service, tant qu'aucun n'est réglé à l'écran ; les
/// autres boîtes restent libres.
#[tokio::test]
async fn ac_p2_t38_mailbox_of_the_server_form_stays_in_use() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let desk = ContactForm::new(
        vec![],
        domain::contact_form::DisposableDomains::default(),
        domain::proof_of_work::Difficulty::default(),
        domain::EmailAddress::parse("support@example.org")?,
        None,
    );
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    let options = Options { contact_form: Some(desk), ..Options::default() };
    let live = store::service_settings::Live::new(domain::service_settings::ServiceSettings::default());
    let shared = web::Shared { service: Some(live.clone()), ..web::Shared::default() };
    let app = web::router_with_tasks(settings()?, pool.clone(), clock, Arc::new(Quiet), shared, options)?;
    let owner = account(&pool, "owner", 1).await?;
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
         SELECT name || '@example.org', 'example.org', 'imap.example.org', 993, 'smtp.example.org', 465, 'mailbox-' || name, true
         FROM unnest(ARRAY['autre', 'support']) AS name",
    )
    .execute(&pool)
    .await?;
    let found = stored(&pool).await?;
    let off = |i: usize, secret: &'static str| {
        let version = found[i].4.to_string();
        query(&form(&[("box", &found[i].0), ("version", &version), ("secret", secret)]))
    };
    let (status, html) = get(&app, &off(0, "mailbox-autre"), &owner).await?;
    assert_eq!(status, StatusCode::OK, "une autre boîte : {html}");
    let (status, html) = get(&app, &off(1, "mailbox-support"), &owner).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(html.contains("Le formulaire de contact ouvert"), "{html}");
    // Le formulaire réglé à l'écran, sur l'autre boîte, l'emporte.
    sqlx::query("UPDATE service_settings SET form_version = 1, form_on = true, form_mailbox = $1::uuid")
        .bind(&found[0].0)
        .execute(&pool)
        .await?;
    live.reload(&pool).await?;
    let (status, html) = get(&app, &off(1, "mailbox-support"), &owner).await?;
    assert_eq!(status, StatusCode::OK, "{html}");
    Ok(())
}

/// Une boîte n'entre pas en service sur un serveur qui refuserait ensuite de redémarrer : dossiers absents, clé des adresses
/// signées absente. Hors service, elle s'enregistre partout.
#[tokio::test]
async fn ac_p2_t38_mailbox_waits_for_a_ready_server() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let dir = folder("pret")?;
    put(&dir.join("mailboxes/mailbox-support"), "x")?;
    let owner = account(&pool, "owner", 1).await?;
    let signed = form(&[("enabled", "1"), ("plus_addressing", "1")]);
    let (plain, off) = (form(&[("enabled", "1")]), form(&[("plus_addressing", "1")]));
    let bare = app(&pool, None, false)?;
    let no_blobs = app(&pool, Some(&dir), false)?;
    let ready = app(&pool, Some(&dir), true)?;
    for (app, typed, said) in [
        (&bare, &plain, Some("Ce serveur n’est pas prêt")),
        (&no_blobs, &plain, Some("Ce serveur n’est pas prêt")),
        (&ready, &signed, Some("reply_key")),
        (&ready, &plain, None),
        (&bare, &off, None),
    ] {
        let (status, html) = get(app, &query(typed), &owner).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(html.contains(r#"id="manque""#), said.is_some(), "{html}");
        assert!(said.is_none_or(|said| html.contains(said)), "{html}");
        if said.is_some() {
            key(&pool).await?;
            assert_eq!(save(app, &owner, typed, true).await?, StatusCode::CONFLICT);
        }
    }
    put(&dir.join("reply_key"), &"12".repeat(32))?;
    assert!(!get(&ready, &query(&signed), &owner).await?.1.contains(r#"id="manque""#));
    key(&pool).await?;
    assert_eq!(save(&ready, &owner, &signed, true).await?, StatusCode::NO_CONTENT);
    Ok(())
}

/// Le délai de sécurité, s'il est coché, tient aussi les boîtes : ni bouton, ni enregistrement.
#[tokio::test]
async fn ac_p2_t38_mailboxes_wait_with_a_locked_account() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, Some(&folder("bloque")?), true)?;
    let owner = account(&pool, "owner", 1).await?;
    let new = form(&[]);
    assert!(get(&app, &query(&new), &owner).await?.1.contains(r#"id="settings-mailbox""#));
    testkit::bot::delay(&pool, 24, "risky").await?;
    sqlx::query("UPDATE agents SET security_changed_at = to_timestamp($1::bigint / 1000000)")
        .bind(NOW)
        .execute(&pool)
        .await?;
    assert!(!get(&app, &query(&new), &owner).await?.1.contains(r#"id="settings-mailbox""#));
    key(&pool).await?;
    assert_eq!(save(&app, &owner, &new, true).await?, StatusCode::CONFLICT);
    assert!(stored(&pool).await?.is_empty());
    Ok(())
}

/// AC-ADMIN-5-1 : « Tester » dit de chaque côté ce qui échoue, sans changer la boîte ni montrer le mot de passe. Un
/// administrateur peut l'essayer ; un agent, non.
#[tokio::test]
async fn ac_p2_t38_mailbox_tested_from_the_page() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let dir = folder("essai")?;
    let app = app(&pool, Some(&dir), true)?;
    // `.invalid` n'existe jamais (RFC 2606) : aucune vraie machine n'est jointe.
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('support@example.org', 'example.org', 'imap.invalid', 993, 'smtp.invalid', 465, 'mailbox-support')",
    )
    .execute(&pool)
    .await?;
    let before = stored(&pool).await?;
    let id = format!("box={}", before[0].0);
    let (agent, admin) = (account(&pool, "agent", 1).await?, account(&pool, "admin", 2).await?);
    assert_eq!(tried(&app, &agent, &id).await?.0, StatusCode::NOT_FOUND);
    for unknown in ["", "box=x", "box=00000000-0000-0000-0000-000000000001"] {
        assert_eq!(tried(&app, &admin, unknown).await?.0, StatusCode::NOT_FOUND, "{unknown}");
    }
    let (status, html) = tried(&app, &admin, &id).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(html.matches("absent du serveur ou illisible").count(), 2, "{html}");
    put(&dir.join("mailboxes/mailbox-support"), "tres-secret")?;
    let (_, html) = tried(&app, &admin, &id).await?;
    assert_eq!((html.matches("injoignable").count(), html.matches("À corriger.").count()), (2, 2), "{html}");
    assert!(!html.contains("tres-secret") && !html.contains("Réussi."), "{html}");
    // Trop d'essais refusés feraient bloquer la boîte chez l'hébergeur : cinq, puis un quart d'heure.
    for _ in 3..=limits::MAILBOX_TESTS_PER_WINDOW {
        assert!(!tried(&app, &admin, &id).await?.1.contains("un quart d’heure"));
    }
    let (_, html) = tried(&app, &admin, &id).await?;
    assert!(html.contains("un quart d’heure") && !html.contains("injoignable"), "{html}");
    assert_eq!(stored(&pool).await?, before);
    // La page offre l'essai, et dit qu'aucun email n'est passé.
    let (_, html) = get(&app, PAGE, &admin).await?;
    assert!(html.contains(r#"hx-post="/admin/mailboxes/test""#), "{html}");
    assert_eq!(html.matches("jamais").count(), 2, "{html}");
    // Le formulaire d'une boîte connue propose de lire ses dossiers ; une boîte neuve n'a rien à lire.
    let owner = account(&pool, "owner", 3).await?;
    let (_, known) = get(&app, &format!("{EDIT}?{id}"), &owner).await?;
    let (_, new) = get(&app, EDIT, &owner).await?;
    let reads = r#"id="dossiers-lus""#;
    assert!(known.contains(reads) && known.contains(&before[0].0) && !new.contains(reads), "{known}");
    sqlx::query(
        "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes, received_at)
         SELECT id, 'inbox', 1, 1, 'stored', sha256('a'), 1, '2026-11-29 10:15:00+00' FROM mailboxes",
    )
    .execute(&pool)
    .await?;
    let (_, html) = get(&app, PAGE, &admin).await?;
    assert!(html.contains("2026-11-29 10:15 UTC") && html.matches("jamais").count() == 1, "{html}");
    Ok(())
}

/// P2-T53d : dans un cluster, la page donne la commande du cluster, pour chaque mot de passe attendu.
#[tokio::test]
async fn ac_p2_t53_mailbox_command_in_a_cluster() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let dir = folder("cluster")?;
    let clock = Arc::new(FakeClock::new(Timestamp::from_unix_micros(NOW)?));
    let options = Options {
        mail_secrets: Some(dir.clone()),
        blobs: Some(Arc::new(store::blobs::FsBlobStore::open(&dir.join("blobs"))?)),
        cluster: Some(web::Cluster::new("support", "waqf-secrets")?),
        ..Options::default()
    };
    let app = web::router_with_options(settings()?, pool.clone(), clock, options)?;
    let owner = account(&pool, "owner", 1).await?;
    let on = form(&[("enabled", "1"), ("secret", "mailbox-ventes")]);
    for lang in ["fr", "en", "ar"] {
        let (_, html) = get(&app, &query(&on), &format!("{owner}; __Host-waqf-lang={lang}")).await?;
        assert!(html.contains("bash deploy/helm/create-secrets.sh support --mailbox mailbox-ventes</code>"), "{html}");
        assert!(!html.contains("/srv/waqf") && !html.contains("mailbox-secret-how"), "{html}");
    }
    put(&dir.join("mailboxes/mailbox-ventes"), "x")?;
    assert!(!get(&app, &query(&on), &owner).await?.1.contains("create-secrets.sh"), "présent");
    fs::remove_dir_all(dir)?;
    Ok(())
}

/// P1-T27d : sur une boîte, l'état, les derniers emails et les gestes ; ses serveurs sous un repli. Un mot de passe absent n'y
/// est jamais, avec la commande à lancer.
#[tokio::test]
async fn ac_p1_t27_mailbox_folds_servers_never_a_missing_password() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let dir = folder("replis")?;
    let app = app(&pool, Some(&dir), true)?;
    let owner = account(&pool, "owner", 1).await?;
    sqlx::query(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('support@example.org', 'example.org', 'imap.example.org', 993, 'smtp.example.org', 465, 'mailbox-support')",
    )
    .execute(&pool)
    .await?;
    // Ce que montre la boîte, puis ce que cache son repli.
    let read = async || -> R<(String, String)> {
        let (_, html) = get(&app, PAGE, &owner).await?;
        let (shown, rest) = html.split_once("<details class=\"plus\">").ok_or("repli absent")?;
        Ok((shown.to_owned(), rest.split_once("</details>").ok_or("fin")?.0.to_owned()))
    };
    let (shown, folded) = read().await?;
    assert!(shown.contains("absent du serveur") && shown.contains("mailbox-secret.sh mailbox-support"), "{shown}");
    assert!(folded.contains("imap.example.org") && !folded.contains("Mot de passe"), "{folded}");
    for kept in ["Dernier email reçu", "Tester", "Modifier", "En service"] {
        assert!(shown.contains(kept), "{kept} : {shown}");
    }
    put(&dir.join("mailboxes/mailbox-support"), "tres-secret")?;
    let (shown, folded) = read().await?;
    assert!(!shown.contains("Mot de passe") && folded.contains("présent sur le serveur"), "{folded}");

    // Une boîte ouverte depuis la mise en route : un seul lien de retour, vers la liste.
    let (_, html) = get(&app, EDIT, &owner).await?;
    assert!(get(&app, PAGE, &owner).await?.1.contains(r#"<p class="back"><a href="/admin/start">"#));
    assert_eq!(html.matches(r#"<p class="back">"#).count(), 1, "{html}");
    assert!(html.contains("Voir l&#39;effet sur la boîte"), "{html}");
    Ok(())
}
