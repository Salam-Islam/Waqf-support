//! Droits et accessibilité vus de tous les écrans à la fois (F-ROLE, AC-NAV-5, NFR-5) : les écrans sont parcourus en suivant leurs
//! liens, comme une personne, et la liste des gestes est lue dans le routeur. Un écran ou un geste ajouté demain est vérifié
//! sans écrire de test. Données inventées.

mod translations;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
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

type R<T = ()> = Result<T, Box<dyn Error>>;

const NOW: i64 = 1_798_000_000_000_000;
const ORIGIN: &str = "https://support.example.org";
/// Un identifiant bien formé, de rien.
const NOBODY: &str = "0190a8f0-0000-7000-8000-0000000000ff";
/// Écrans lus au plus par personne : le parcours s'arrête toujours.
const SCREENS_MAX: usize = 400;

/// Gestes qu'un observateur peut faire : ses propres réglages, sa session, sa clé et la palette, qui ne change rien.
const OWN: [&str; 15] = [
    "/ping",
    "/logout",
    "/sessions/others",
    "/preferences/language",
    "/preferences/notices",
    "/preferences/schedule",
    "/passkeys/new/options",
    "/passkeys/new/passkey",
    "/passkeys/remove",
    "/recovery-codes",
    "/reauth/options",
    "/reauth",
    "/parole",
    "/c/{number}/presence",
    "/c/{number}/email/{id}",
];

/// Gestes sans session : connexion, et pages publiques, qui ont leurs propres tests.
const PUBLIC: [&str; 4] = ["/login/", "/invitation/", "/w/v1/", "/{lang}/"];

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
    Ok(web::router_with_reports(settings, pool.clone(), clock, pool.clone())?)
}

struct Person {
    cookies: String,
    token: String,
}

async fn signed_in(app: &Router, pool: &PgPool, role: &str) -> R<Person> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1 || '@example.org', 'Personne ' || $1, $1::agent_role)
         RETURNING id::text",
    )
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
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let token = after.split('"').next().ok_or("jeton mal formé")?.to_owned();
    Ok(Person { cookies: format!("{csrf}; {session}"), token })
}

async fn get(app: &Router, uri: &str, who: &Person, lang: &str) -> R<(StatusCode, bool, String)> {
    let req = Request::get(uri).header(header::COOKIE, &who.cookies).header(header::ACCEPT_LANGUAGE, lang);
    let res = app.clone().oneshot(req.body(Body::empty())?).await?;
    let status = res.status();
    let kind = res.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or_default();
    let html = kind.starts_with("text/html");
    Ok((status, html, String::from_utf8_lossy(&to_bytes(res.into_body(), 1 << 23).await?).into_owned()))
}

async fn post(app: &Router, uri: &str, who: &Person, body: &str) -> R<StatusCode> {
    Ok(send(app, uri, who, body).await?.0)
}

async fn send(app: &Router, uri: &str, who: &Person, body: &str) -> R<(StatusCode, String)> {
    send_as(app, uri, who, "application/x-www-form-urlencoded", body).await
}

/// Un envoi JSON bien formé : les champs demandés par le serveur sont ajoutés un par un, d'après sa réponse, pour arriver
/// jusqu'au contrôle du droit.
async fn send_json(app: &Router, uri: &str, who: &Person) -> R<StatusCode> {
    let mut body = serde_json::Map::new();
    for _ in 0..40 {
        let text = serde_json::to_string(&body)?;
        let (status, said) = send_as(app, uri, who, "application/json", &text).await?;
        if status == StatusCode::UNPROCESSABLE_ENTITY {
            if let Some((_, field)) = said.split_once("missing field `") {
                let field = field.split('`').next().unwrap_or_default();
                body.insert(field.to_owned(), "1".into());
                continue;
            }
            if let Some((before, wanted)) = said.split_once(": invalid type: ") {
                let field = before.rsplit([' ', ':']).next().unwrap_or_default();
                let value = match wanted {
                    w if w.contains("expected a sequence") => serde_json::Value::Array(Vec::new()),
                    w if w.contains("expected a boolean") => true.into(),
                    _ => 1.into(),
                };
                body.insert(field.to_owned(), value);
                continue;
            }
        }
        return Ok(status);
    }
    Err(format!("{uri} : corps JSON jamais accepté").into())
}

async fn send_as(app: &Router, uri: &str, who: &Person, kind: &str, body: &str) -> R<(StatusCode, String)> {
    let req = Request::post(uri)
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, kind)
        .header("HX-CSRF", &who.token);
    let res = app.clone().oneshot(req.body(Body::from(body.to_owned()))?).await?;
    let status = res.status();
    Ok((status, String::from_utf8_lossy(&to_bytes(res.into_body(), 1 << 23).await?).into_owned()))
}

/// De quoi remplir chaque écran : deux demandes de la même personne, une troisième sans objet et d'une fiche sans nom, une
/// réponse type, une étiquette, un article publié, un incident en cours.
async fn seed(pool: &PgPool) -> R<i64> {
    let number: i64 = sqlx::query_scalar(
        "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, send_mode)
                    VALUES ('aide@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support', 'live') RETURNING id),
              k AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'nadia@example.net', id FROM k),
              v AS (INSERT INTO contacts (display_name) VALUES (NULL) RETURNING id),
              o AS (INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
                    SELECT x.id, b.id, 'email', x.subject, 'open', now()
                    FROM b, (SELECT id, '' AS subject FROM v UNION ALL SELECT id, 'Écran noir' FROM k
                             UNION ALL SELECT id, 'Horaires' FROM k) x
                    RETURNING number, id, contact_id),
              m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                    SELECT id, 'inbound', contact_id, 'Bonjour, voir https://example.org/a' FROM o)
         SELECT max(number) FROM o",
    )
    .fetch_one(pool)
    .await?;
    sqlx::raw_sql(
        "INSERT INTO tags (slug, label, color) VALUES ('acces', '{\"fr\":\"Accès\",\"ar\":\"الدخول\",\"en\":\"Access\"}', '#2743b8');
         INSERT INTO conversation_tags (conversation_id, tag_id) SELECT c.id, t.id FROM conversations c, tags t;
         WITH r AS (INSERT INTO responses (title, scope, owner_id, verified_at, created_at)
                    SELECT 'Retrouver son accès', 'agents', id, now(), now() FROM agents WHERE role = 'agent' RETURNING id, owner_id)
         INSERT INTO response_revisions (response_id, lang, revision, body, author_id, created_at)
         SELECT id, 'fr', 1, 'Ouvrez **Mon compte**.', owner_id, now() FROM r;
         INSERT INTO kb_collections (slug, titles) VALUES ('compte', '{\"fr\":\"Compte\"}');
         INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, author_id, updated_at)
         SELECT '0193b5f0-0000-7000-8000-0000000000a1', c.id, '0193b5f0-0000-7000-8000-0000000000a1', 'fr', 'acces', 'Mon accès',
                'Texte', a.id, now() FROM kb_collections c, agents a WHERE a.role = 'admin';
         INSERT INTO article_versions (article_id, number, title, body_md, author_id, created_at)
         SELECT id, 1, title, body_md, author_id, now() FROM articles;
         UPDATE articles SET status = 'published', live_version = 1;
         WITH b AS (INSERT INTO bulletins (severity, status, published_at, created_by, created_at)
                    SELECT 2, 'identified', now(), id, now() FROM agents WHERE role = 'admin' RETURNING id)
         INSERT INTO bulletin_texts (bulletin_id, locale, title, message) SELECT id, 'fr', 'Coupure', 'Ce soir.' FROM b;",
    )
    .execute(pool)
    .await?;
    Ok(number)
}

/// Les adresses qui reçoivent un envoi, lues dans le routeur.
fn gestures() -> R<BTreeSet<String>> {
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/lib.rs"))?;
    let mut all = BTreeSet::new();
    for route in source.split(".route(").skip(1) {
        let (path, handlers) = route.trim_start().strip_prefix('"').and_then(|r| r.split_once('"')).ok_or("route")?;
        if handlers.contains("post(") {
            all.insert(path.to_owned());
        }
    }
    assert!(all.len() > 100, "{} gestes lus", all.len());
    Ok(all)
}

/// Une balise ouvrante (`<a href="…">`, sans ses chevrons) et tout ce qui la suit.
fn tags(html: &str) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    for (start, _) in html.match_indices('<') {
        let rest = html.get(start + 1..).unwrap_or_default();
        if !rest.starts_with(|c: char| c.is_ascii_alphabetic()) {
            continue;
        }
        let mut quote = None;
        let end = rest.char_indices().find(|(_, c)| match quote {
            Some(open) => {
                if *c == open {
                    quote = None;
                }
                false
            }
            None if matches!(c, '"' | '\'') => {
                quote = Some(*c);
                false
            }
            None => *c == '>',
        });
        if let Some((end, _)) = end {
            out.push((rest.get(..end).unwrap_or_default(), rest.get(end + 1..).unwrap_or_default()));
        }
    }
    out
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    ['"', '\''].into_iter().find_map(|quote| tag.split(&format!(" {name}={quote}")).nth(1)?.split(quote).next())
}

fn named(tag: &str, name: &str) -> bool {
    tag == name || tag.strip_prefix(name).is_some_and(|rest| rest.starts_with(char::is_whitespace))
}

/// Le texte lu, sans les balises.
fn text(html: &str) -> String {
    html.split('<')
        .enumerate()
        .map(|(n, part)| if n == 0 { part } else { part.split_once('>').map_or("", |(_, text)| text) })
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_owned()
}

/// L'adresse sans ses identifiants, pour ne pas lire cent fois le même écran.
fn shape(uri: &str) -> String {
    let (path, query) = uri.split_once('?').unwrap_or((uri, ""));
    let parts = path.split('/').map(|part| if part.contains(|c: char| c.is_ascii_digit()) { "*" } else { part });
    let keys = query.split('&').map(|pair| pair.split('=').next().unwrap_or_default());
    format!("{}?{}", parts.collect::<Vec<_>>().join("/"), keys.collect::<Vec<_>>().join("&"))
}

/// Les champs cachés du formulaire qui commence là.
fn carried(rest: &str) -> String {
    let mut body = url::form_urlencoded::Serializer::new(String::new());
    for (tag, _) in tags(rest.split("</form>").next().unwrap_or_default()) {
        if let (Some("hidden"), Some(name)) = (attribute(tag, "type"), attribute(tag, "name")) {
            body.append_pair(name, attribute(tag, "value").unwrap_or_default());
        }
    }
    body.finish()
}

struct Screens {
    /// Adresse et page.
    pages: Vec<(String, String)>,
    /// Liens qui ne mènent nulle part : page de départ, adresse, réponse.
    dead: Vec<String>,
}

/// Suit les liens depuis la liste des demandes, un écran de chaque forme.
async fn walk(app: &Router, who: &Person, lang: &str) -> R<Screens> {
    let mut found = Screens { pages: Vec::new(), dead: Vec::new() };
    let mut waiting = VecDeque::from([(String::new(), "/inbox".to_owned())]);
    let mut seen = BTreeSet::new();
    while let Some((from, uri)) = waiting.pop_front() {
        if !seen.insert(shape(&uri)) {
            continue;
        }
        assert!(seen.len() <= SCREENS_MAX, "{SCREENS_MAX} écrans : le parcours ne s'arrête pas ({uri})");
        let (status, is_page, html) = get(app, &uri, who, lang).await?;
        if !(status.is_success() || status.is_redirection()) {
            found.dead.push(format!("{from} → {uri} : {status}"));
            continue;
        }
        if !(is_page && status == StatusCode::OK) {
            continue;
        }
        for (tag, _) in tags(&html) {
            let link = attribute(tag, "href").filter(|_| named(tag, "a")).or_else(|| attribute(tag, "hx-get"));
            let Some(link) = link.filter(|link| link.starts_with('/') && !link.starts_with("//")) else { continue };
            let link = link.replace("&#38;", "&").replace("&amp;", "&");
            waiting.push_back((uri.clone(), link.split('#').next().unwrap_or_default().to_owned()));
        }
        found.pages.push((uri, html));
    }
    Ok(found)
}

/// F-ROLE : l'observateur lit. Chaque geste du routeur lui est refusé par le serveur (403, ou 404 pour un écran caché), même
/// envoyé à la main ; le même envoi d'un agent passe, donc le refus vient du droit et pas de la protection des formulaires.
#[tokio::test]
async fn ac_p1_t22_viewer_gestures_refused_by_the_server() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let agent = signed_in(&app, &pool, "agent").await?;
    signed_in(&app, &pool, "admin").await?;
    let viewer = signed_in(&app, &pool, "viewer").await?;
    let number = seed(&pool).await?;
    let mut accepted = Vec::new();
    for path in gestures()? {
        if OWN.contains(&path.as_str()) || PUBLIC.iter().any(|public| path.starts_with(public)) {
            continue;
        }
        let uri = path.replace("{number}", &format!("WS-{number}")).replace("{id}", NOBODY);
        let mut status = post(&app, &uri, &viewer, "").await?;
        if status == StatusCode::UNSUPPORTED_MEDIA_TYPE {
            status = send_json(&app, &uri, &viewer).await?;
        }
        if !matches!(status, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND) {
            accepted.push(format!("{path} : {status}"));
        }
    }
    assert!(accepted.is_empty(), "gestes non refusés à un observateur : {accepted:#?}");
    let high = format!("/c/WS-{number}/priority");
    assert_eq!(post(&app, &high, &viewer, "version=0&value=high").await?, StatusCode::FORBIDDEN);
    assert_eq!(post(&app, &high, &agent, "version=0&value=high").await?, StatusCode::OK);
    Ok(())
}

/// Aucun lien mort, et aucun geste montré que le serveur refuserait à la personne à qui il est montré.
#[tokio::test]
async fn ac_p1_t22_every_role_is_offered_only_what_it_may_do() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    let mut people = Vec::new();
    for role in ["viewer", "agent", "admin", "owner"] {
        people.push((role, signed_in(&app, &pool, role).await?));
    }
    seed(&pool).await?;
    let mut wrong = Vec::new();
    for (role, who) in &people {
        let screens = walk(&app, who, "fr").await?;
        let least = if matches!(*role, "admin" | "owner") { 30 } else { 5 };
        assert!(screens.pages.len() >= least, "{role} : {} écrans seulement", screens.pages.len());
        wrong.extend(screens.dead.iter().map(|dead| format!("{role} : {dead}")));
        let mut offered: BTreeMap<String, (String, String)> = BTreeMap::new();
        for (uri, html) in &screens.pages {
            for (tag, rest) in tags(html) {
                let sent = attribute(tag, "hx-post")
                    .or_else(|| attribute(tag, "action").filter(|_| tag.contains("method=\"post\"")))
                    .or_else(|| attribute(tag, "formaction"));
                if let Some(to) = sent.filter(|to| to.starts_with('/') && !to.starts_with("/logout")) {
                    offered.entry(to.replace("&#38;", "&")).or_insert_with(|| (uri.clone(), carried(rest)));
                }
            }
        }
        assert!(!offered.is_empty(), "{role} : aucun geste");
        for (to, (from, body)) in offered {
            // Vide d'abord : le droit se lit avant le contenu, et rien ne change. Une cible nommée dans le formulaire (404) est donnée ensuite.
            let mut status = post(&app, &to, who, "").await?;
            if status == StatusCode::NOT_FOUND {
                status = post(&app, &to, who, &body).await?;
            }
            if matches!(status, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED) {
                wrong.push(format!("{role} : {from} offre {to} : {status}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    Ok(())
}

/// Chaque lien et chaque bouton a un nom, chaque champ une étiquette (lus en arabe) ; aucune variable de message n'est montrée
/// à la place de sa valeur. Une demande sans objet et une fiche sans nom sont dans les données.
#[tokio::test]
async fn ac_p1_t22_every_control_has_a_name() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    signed_in(&app, &pool, "agent").await?;
    signed_in(&app, &pool, "admin").await?;
    let owner = signed_in(&app, &pool, "owner").await?;
    seed(&pool).await?;
    let mut wrong = BTreeSet::new();
    let screens = walk(&app, &owner, "ar").await?;
    assert!(screens.pages.len() >= 30, "{} écrans", screens.pages.len());
    for (uri, html) in &screens.pages {
        let all = tags(html);
        let labels: BTreeSet<&str> =
            all.iter().filter(|(tag, _)| named(tag, "label")).filter_map(|(tag, _)| attribute(tag, "for")).collect();
        for (tag, rest) in &all {
            let filled = |name: &str| attribute(tag, name).is_some_and(|value| !value.trim().is_empty());
            let said = filled("aria-label") || filled("aria-labelledby");
            for (name, close) in [("a", "</a>"), ("button", "</button>")] {
                let inside = rest.split(close).next().unwrap_or_default();
                let image =
                    tags(inside).iter().any(|(t, _)| attribute(t, "alt").is_some_and(|alt| !alt.trim().is_empty()));
                if named(tag, name) && !said && !image && text(inside).is_empty() {
                    wrong.insert(format!("{uri} : sans nom <{tag}>"));
                }
            }
            let field = named(tag, "select") || named(tag, "textarea") || named(tag, "input");
            let kind = attribute(tag, "type").unwrap_or_default();
            if field && !said && !matches!(kind, "hidden" | "submit" | "button") && !tag.contains(" hidden") {
                let before = html.get(..html.len() - rest.len()).unwrap_or_default();
                let inside = before.rfind("<label") > before.rfind("</label>");
                if !inside && !attribute(tag, "id").is_some_and(|id| labels.contains(id)) {
                    wrong.insert(format!("{uri} : sans étiquette <{tag}>"));
                }
            }
        }
        if html.contains("{$") {
            wrong.insert(format!("{uri} : variable montrée"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    Ok(())
}

/// Un formulaire de la page : adresse, champs fixes déjà remplis, champs de texte à taper.
struct Form {
    to: String,
    fixed: Vec<(String, String)>,
    typed: Vec<String>,
}

fn forms(html: &str) -> Vec<Form> {
    let mut out = Vec::new();
    for (tag, rest) in tags(html) {
        let to = attribute(tag, "hx-post").or_else(|| attribute(tag, "action")).filter(|to| to.starts_with('/'));
        let Some(to) = to.filter(|_| named(tag, "form")) else { continue };
        let mut form = Form { to: to.replace("&#38;", "&"), fixed: Vec::new(), typed: Vec::new() };
        let inside = rest.split("</form>").next().unwrap_or_default();
        for (field, after) in tags(inside) {
            let Some(name) = attribute(field, "name").map(str::to_owned) else { continue };
            let value = attribute(field, "value").unwrap_or_default().to_owned();
            let kind = attribute(field, "type").unwrap_or("text");
            if named(field, "select") {
                let options = tags(after.split("</select>").next().unwrap_or_default());
                let mut values = options.iter().filter_map(|(option, _)| attribute(option, "value"));
                form.fixed.push((name, values.rfind(|v| !v.is_empty()).unwrap_or_default().to_owned()));
            } else if named(field, "textarea") || (named(field, "input") && kind == "text") {
                form.typed.push(name);
            } else if named(field, "input")
                && (matches!(kind, "hidden" | "number" | "color" | "time" | "date")
                    || (matches!(kind, "radio" | "checkbox") && field.contains(" checked")))
            {
                form.fixed.push((name, value));
            }
        }
        if !form.typed.is_empty() {
            out.push(form);
        }
    }
    out
}

/// DESIGN, messages d'erreur : un refus rend la page avec tout ce qui a été tapé. Chaque formulaire de chaque écran est
/// rempli, puis refusé pour un seul champ (un caractère invisible) : les textes des autres champs sont encore là.
#[tokio::test]
async fn ac_p1_t22_a_refused_form_keeps_every_typed_field() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool)?;
    signed_in(&app, &pool, "agent").await?;
    signed_in(&app, &pool, "admin").await?;
    let owner = signed_in(&app, &pool, "owner").await?;
    seed(&pool).await?;
    let screens = walk(&app, &owner, "fr").await?;
    let (mut lost, mut refused, mut seen) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    for (uri, html) in &screens.pages {
        for form in forms(html) {
            if !seen.insert((form.to.clone(), form.typed.clone())) {
                continue;
            }
            for bad in 0..form.typed.len() {
                let mut body = url::form_urlencoded::Serializer::new(String::new());
                body.extend_pairs(&form.fixed);
                for (n, name) in form.typed.iter().enumerate() {
                    let text = if n == bad { "x\u{202e}y\u{0}".to_owned() } else { format!("saisie{n}") };
                    body.append_pair(name, &text);
                }
                let (status, page) = send(&app, &form.to, &owner, &body.finish()).await?;
                if status != StatusCode::UNPROCESSABLE_ENTITY || !page.contains("<form") {
                    continue;
                }
                refused.insert(form.to.clone());
                for (n, name) in form.typed.iter().enumerate() {
                    if n != bad && !page.contains(&format!("saisie{n}")) {
                        lost.insert(format!("{uri} → {} : « {name} » perdu", form.to));
                    }
                }
            }
        }
    }
    assert!(refused.len() >= 8, "formulaires refusés avec leur page : {refused:#?}");
    assert!(lost.is_empty(), "{lost:#?}");
    Ok(())
}
