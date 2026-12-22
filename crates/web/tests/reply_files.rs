//! P1-T7d1 : joindre des fichiers à une réponse. Le script de la page envoie le fichier en corps brut
//! (`POST /c/WS-n/files/new`, nom en base64 dans `X-Waqf-File-Name`) ; la liste sous le champ se relit
//! (`GET /c/WS-n/files`) et chaque fichier se retire (`POST /c/WS-n/files/{id}/remove`). Données inventées, domaines
//! `example.*`, contenus synthétiques.

use std::collections::HashMap;
use std::error::Error;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use data_encoding::BASE64;
use domain::Timestamp;
use domain::limits;
use domain::ports::{BlobError, BlobStore, RawSha256};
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
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR-synthetique";

/// Stockage en mémoire, rangé par empreinte SHA-256 comme le vrai.
#[derive(Default)]
struct Blobs(Mutex<HashMap<[u8; 32], Vec<u8>>>);

impl Blobs {
    fn count(&self) -> usize {
        self.0.lock().map(|m| m.len()).unwrap_or(usize::MAX)
    }
}

impl BlobStore for Blobs {
    fn put(&self, raw: &[u8]) -> Result<RawSha256, BlobError> {
        let key = store::blobs::sha256(raw);
        self.0.lock().map_err(|_| BlobError::Unavailable)?.insert(*key.as_bytes(), raw.to_vec());
        Ok(key)
    }
    fn get(&self, key: RawSha256) -> Result<Option<Vec<u8>>, BlobError> {
        Ok(self.0.lock().map_err(|_| BlobError::Unavailable)?.get(key.as_bytes()).cloned())
    }
    fn delete(&self, key: RawSha256) -> Result<(), BlobError> {
        self.0.lock().map_err(|_| BlobError::Unavailable)?.remove(key.as_bytes());
        Ok(())
    }
}

fn app(pool: &PgPool, blobs: Option<Arc<Blobs>>) -> R<Router> {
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
    let blobs = blobs.map(|b| -> Arc<dyn BlobStore + Send + Sync> { b });
    Ok(web::router_with_blobs(settings, pool.clone(), clock, blobs)?)
}

struct Agent {
    cookies: String,
    token: String,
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
    let html = String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?;
    let after = html.split(r#"<meta name="csrf-token" content=""#).nth(1).ok_or("pas de jeton")?;
    let token = after.split('"').next().ok_or("jeton mal formé")?.to_owned();
    Ok(Agent { cookies: format!("{csrf}; {session}"), token })
}

/// Conversation ouverte d'un contact joignable, dans une boîte ; renvoie son numéro.
async fn conversation(pool: &PgPool) -> R<i64> {
    Ok(sqlx::query_scalar(
        "WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
                    VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support')
                    ON CONFLICT (address) DO UPDATE SET address = EXCLUDED.address RETURNING id),
              c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
              e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'nadia@example.net', id FROM c)
         INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
         SELECT c.id, b.id, 'email', 'Écran', 'open', now() FROM c, b RETURNING number",
    )
    .fetch_one(pool)
    .await?)
}

async fn get(app: &Router, uri: &str, who: &Agent) -> R<(StatusCode, String)> {
    let res = app.clone().oneshot(Request::get(uri).header(header::COOKIE, &who.cookies).body(Body::empty())?).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Envoi d'un fichier comme le fait le script : corps brut, nom en base64.
async fn upload(app: &Router, n: i64, who: &Agent, name: Option<&str>, content: Vec<u8>) -> R<StatusCode> {
    let mut req = Request::post(format!("/c/WS-{n}/files/new"))
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header("HX-CSRF", &who.token)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, content.len());
    if let Some(name) = name {
        req = req.header("X-Waqf-File-Name", name);
    }
    Ok(app.clone().oneshot(req.body(Body::from(content))?).await?.status())
}

fn named(name: &str) -> String {
    BASE64.encode(name.as_bytes())
}

async fn remove(app: &Router, n: i64, who: &Agent, id: &str) -> R<(StatusCode, String)> {
    let req = Request::post(format!("/c/WS-{n}/files/{id}/remove"))
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header("HX-CSRF", &who.token)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("version=1&body=texte"))?;
    let res = app.clone().oneshot(req).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// Identifiants des fichiers listés (`id="reply-file-…"`), dans l'ordre.
fn ids(html: &str) -> Vec<String> {
    html.split(r#"id="reply-file-"#).skip(1).filter_map(|s| s.split('"').next()).map(str::to_owned).collect()
}

/// Un fichier envoyé est rangé (une fois, même envoyé deux fois), listé sous le champ de réponse de son auteur seul
/// (nom nettoyé dans un `<bdi>`, taille, bouton « Retirer »), puis retiré : la liste se relit sans lui.
#[tokio::test]
async fn ac_p1_t7_reply_file_attached_listed_removed() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let blobs = Arc::new(Blobs::default());
    let app = app(&pool, Some(blobs.clone()))?;
    let aisha = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let bilal = signed_in(&app, &pool, "b@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let name = named("صورة\u{202e}المسجد.png");
    assert_eq!(upload(&app, n, &aisha, Some(&name), PNG.to_vec()).await?, StatusCode::NO_CONTENT);
    assert_eq!(upload(&app, n, &aisha, None, PNG.to_vec()).await?, StatusCode::NO_CONTENT);
    assert_eq!(blobs.count(), 1, "même contenu rangé une fois");
    let (status, list) = get(&app, &format!("/c/WS-{n}/files"), &aisha).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(list.contains("<bdi>صورةالمسجد.png</bdi>"), "{list}");
    assert!(list.contains("<bdi>piece-jointe.png</bdi>"), "nom par défaut : {list}");
    assert!(list.contains(&format!("{} o<", PNG.len())), "{list}");
    let files = ids(&list);
    assert_eq!(files.len(), 2);
    // La page de la demande montre la même liste sous le champ ; le collègue n'y voit rien.
    let (_, page) = get(&app, &format!("/c/WS-{n}"), &aisha).await?;
    assert!(page.contains(r#"id="reply-files""#) && page.contains("صورةالمسجد.png"));
    assert!(page.contains(&format!(r#"hx-post="/c/WS-{n}/files/{}/remove""#, files[0])), "bouton Retirer");
    let (_, theirs) = get(&app, &format!("/c/WS-{n}/files"), &bilal).await?;
    assert!(ids(&theirs).is_empty());
    assert_eq!(remove(&app, n, &bilal, &files[0]).await?.0, StatusCode::NOT_FOUND);
    let (status, after) = remove(&app, n, &aisha, &files[0]).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ids(&after), [files[1].clone()]);
    assert_eq!(blobs.count(), 1, "encore joint");
    assert_eq!(remove(&app, n, &aisha, &files[1]).await?.0, StatusCode::OK);
    assert_eq!(blobs.count(), 0, "plus aucun usage : contenu supprimé");
    assert_eq!(remove(&app, n, &aisha, &files[1]).await?.0, StatusCode::NOT_FOUND);
    Ok(())
}

/// Refus : type hors liste (415), vide ou nom illisible (400), trop gros (413), trop de fichiers (409), observateur
/// (403), demande inconnue (404), stockage absent (503). Rien n'est rangé dans ces cas.
#[tokio::test]
async fn ac_p1_t7_reply_file_refused() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let blobs = Arc::new(Blobs::default());
    let app = app(&pool, Some(blobs.clone()))?;
    let aisha = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let viewer = signed_in(&app, &pool, "v@example.org", "viewer").await?;
    let n = conversation(&pool).await?;
    let ok = Some("YS5wbmc=");
    assert_eq!(upload(&app, n, &aisha, ok, b"MZ\x90\x00programme".to_vec()).await?, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(upload(&app, n, &aisha, ok, Vec::new()).await?, StatusCode::BAD_REQUEST);
    assert_eq!(upload(&app, n, &aisha, Some("pas du base64 !"), PNG.to_vec()).await?, StatusCode::BAD_REQUEST);
    let long = named(&"a".repeat(limits::REPLY_FILE_NAME_HEADER_MAX_BYTES));
    assert_eq!(upload(&app, n, &aisha, Some(&long), PNG.to_vec()).await?, StatusCode::BAD_REQUEST);
    let mut big = PNG.to_vec();
    big.resize(limits::REPLY_FILE_MAX_BYTES + 1, 0);
    assert_eq!(upload(&app, n, &aisha, ok, big).await?, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(upload(&app, n, &viewer, ok, PNG.to_vec()).await?, StatusCode::FORBIDDEN);
    assert_eq!(upload(&app, n + 1000, &aisha, ok, PNG.to_vec()).await?, StatusCode::NOT_FOUND);
    assert_eq!(blobs.count(), 0);
    // Nom annoncé de la taille exacte de la borne : accepté.
    let edge = named(&"a".repeat(limits::REPLY_FILE_NAME_HEADER_MAX_BYTES / 4 * 3));
    assert_eq!(edge.len(), limits::REPLY_FILE_NAME_HEADER_MAX_BYTES);
    assert_eq!(upload(&app, n, &aisha, Some(&edge), PNG.to_vec()).await?, StatusCode::NO_CONTENT);
    for i in 1..limits::REPLY_FILES_MAX {
        let mut distinct = PNG.to_vec();
        distinct.push(u8::try_from(i)?);
        assert_eq!(upload(&app, n, &aisha, ok, distinct).await?, StatusCode::NO_CONTENT);
    }
    assert_eq!(upload(&app, n, &aisha, ok, PNG.to_vec()).await?, StatusCode::CONFLICT);
    assert_eq!(blobs.count(), limits::REPLY_FILES_MAX);
    let (status, list) = get(&app, &format!("/c/WS-{n}/files"), &viewer).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{list}");
    let plain = self::app(&pool, None)?;
    assert_eq!(upload(&plain, n, &aisha, ok, PNG.to_vec()).await?, StatusCode::SERVICE_UNAVAILABLE);
    Ok(())
}

/// Envoi de la réponse comme le formulaire : version, texte, puis un champ `file` par fichier listé sous le champ.
async fn send(app: &Router, n: i64, who: &Agent, files: &[String]) -> R<(StatusCode, String)> {
    let mut form = "version=0&body=Voici+la+capture".to_owned();
    for file in files {
        form.push_str(&format!("&file={file}"));
    }
    let req = Request::post(format!("/c/WS-{n}/reply"))
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header("HX-CSRF", &who.token)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded;charset=UTF-8")
        .body(Body::from(form))?;
    let res = app.clone().oneshot(req).await?;
    let status = res.status();
    Ok((status, String::from_utf8(to_bytes(res.into_body(), 1 << 22).await?.to_vec())?))
}

/// P1-T7d2 : chaque fichier listé sous le champ porte un champ caché `file` du formulaire ; la réponse part avec les
/// fichiers que l'agent a vus. Une liste qui a changé depuis (fichier ajouté ailleurs, retiré, purgé) : 409, « relisez
/// la liste », rien n'est mis en file ; trop de champs `file` : 400.
#[tokio::test]
async fn ac_p1_t7_reply_sends_the_files_it_listed() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let blobs = Arc::new(Blobs::default());
    let app = app(&pool, Some(blobs.clone()))?;
    let aisha = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    assert_eq!(upload(&app, n, &aisha, Some(&named("a.png")), PNG.to_vec()).await?, StatusCode::NO_CONTENT);
    let (_, list) = get(&app, &format!("/c/WS-{n}/files"), &aisha).await?;
    let seen = ids(&list);
    assert!(list.contains(&format!(r#"<input type="hidden" name="file" value="{}">"#, seen[0])), "{list}");
    let (_, page) = get(&app, &format!("/c/WS-{n}"), &aisha).await?;
    let form = page.split(&format!(r#"hx-post="/c/WS-{n}/reply""#)).nth(1).ok_or("pas de formulaire")?;
    let form = form.split("</form>").next().ok_or("formulaire non fermé")?;
    assert!(form.contains(&format!(r#"name="file" value="{}""#, seen[0])), "dans le formulaire : {form}");
    // Un deuxième fichier joint dans un autre onglet : la page ouverte ne le montre pas.
    let pdf = b"%PDF-1.4\n% synthetic\n".to_vec();
    assert_eq!(upload(&app, n, &aisha, Some(&named("b.pdf")), pdf).await?, StatusCode::NO_CONTENT);
    let (status, body) = send(&app, n, &aisha, &seen).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(body.contains("Les fichiers joints ont changé"), "{body}");
    let queued: i64 =
        sqlx::query_scalar("SELECT count(*) FROM messages WHERE kind = 'public_reply'").fetch_one(&pool).await?;
    assert_eq!(queued, 0);
    let too_many: Vec<String> = std::iter::repeat_n(seen[0].clone(), domain::limits::REPLY_FILES_MAX + 1).collect();
    assert_eq!(send(&app, n, &aisha, &too_many).await?.0, StatusCode::BAD_REQUEST);
    let (_, list) = get(&app, &format!("/c/WS-{n}/files"), &aisha).await?;
    let both = ids(&list);
    assert_eq!(both.len(), 2);
    assert_eq!(send(&app, n, &aisha, &both).await?.0, StatusCode::OK);
    let sent: i64 =
        sqlx::query_scalar("SELECT count(*) FROM reply_files WHERE message_id IS NOT NULL").fetch_one(&pool).await?;
    assert_eq!(sent, 2);
    let (_, list) = get(&app, &format!("/c/WS-{n}/files"), &aisha).await?;
    assert!(ids(&list).is_empty(), "partis avec la réponse");
    Ok(())
}

/// P1-T7d2 : un brouillon de plus de `REPLY_FILES_MAX` fichiers (fichiers rendus par une annulation pendant que l'agent
/// en joignait d'autres) : la liste en montre `REPLY_FILES_MAX` et dit d'en retirer ; l'envoi de ceux-là est refusé
/// pour la borne (« retirez-en »), pas en boucle « fichiers changés » ; un retrait, puis l'envoi passe.
#[tokio::test]
async fn ac_p1_t7_reply_with_too_many_draft_files_asks_to_remove() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let blobs = Arc::new(Blobs::default());
    let app = app(&pool, Some(blobs.clone()))?;
    let aisha = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    assert_eq!(upload(&app, n, &aisha, Some(&named("a.png")), PNG.to_vec()).await?, StatusCode::NO_CONTENT);
    // Le brouillon dépasse la borne (comme après une restitution) : copies de la ligne en base.
    for k in 0..domain::limits::REPLY_FILES_MAX {
        sqlx::query(
            "INSERT INTO reply_files (conversation_id, agent_id, blob_sha256, filename, sniffed_mime, size_bytes, created_at)
             SELECT conversation_id, agent_id, blob_sha256, $1, sniffed_mime, size_bytes, created_at + interval '1 second' * $2
               FROM reply_files ORDER BY created_at LIMIT 1",
        )
        .bind(format!("copie-{k}.png"))
        .bind(f64::from(u32::try_from(k)? + 1))
        .execute(&pool)
        .await?;
    }
    let (_, list) = get(&app, &format!("/c/WS-{n}/files"), &aisha).await?;
    let shown = ids(&list);
    assert_eq!(shown.len(), domain::limits::REPLY_FILES_MAX, "{list}");
    assert!(list.contains("Plus de 5 fichiers joints"), "{list}");
    let (_, page) = get(&app, &format!("/c/WS-{n}"), &aisha).await?;
    assert!(page.contains("Plus de 5 fichiers joints"), "la page le dit aussi");
    let (status, body) = send(&app, n, &aisha, &shown).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(body.contains("retirez-en"), "{body}");
    let first = shown.first().ok_or("aucun fichier")?;
    assert_eq!(remove(&app, n, &aisha, first).await?.0, StatusCode::OK);
    let (_, list) = get(&app, &format!("/c/WS-{n}/files"), &aisha).await?;
    assert!(!list.contains("Plus de 5 fichiers joints"), "{list}");
    assert_eq!(send(&app, n, &aisha, &ids(&list)).await?.0, StatusCode::OK);
    Ok(())
}

/// Un envoi dont le corps arrive par `parts`, morceau par morceau (sans longueur annoncée), dans sa propre tâche.
type Parts = tokio::sync::mpsc::Sender<Vec<u8>>;

async fn slow_upload(app: &Router, n: i64, who: &Agent) -> R<(Parts, tokio::task::JoinHandle<StatusCode>)> {
    let (parts, arriving) = tokio::sync::mpsc::channel::<Vec<u8>>(1);
    let body = futures_util::stream::unfold(arriving, |mut arriving| async move {
        arriving.recv().await.map(|part| (Ok::<_, std::io::Error>(part), arriving))
    });
    let req = Request::post(format!("/c/WS-{n}/files/new"))
        .header(header::COOKIE, &who.cookies)
        .header(header::ORIGIN, ORIGIN)
        .header("HX-CSRF", &who.token)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .body(Body::from_stream(body))?;
    let app = app.clone();
    let running =
        tokio::spawn(
            async move { app.oneshot(req).await.map_or(StatusCode::INTERNAL_SERVER_ERROR, |res| res.status()) },
        );
    // Deux morceaux acceptés : le premier est lu, la place est donc prise et le serveur attend la suite.
    parts.send(PNG.to_vec()).await?;
    parts.send(vec![0]).await?;
    parts.reserve().await?;
    Ok((parts, running))
}

/// Audit du 22 déc. 2026 (E7, S5) : trois envois figés (connexion mobile perdue) prenaient les trois places du serveur
/// pour toujours, et toute l'équipe recevait 429. Sans un octet pendant `REPLY_FILE_STALL_MAX`, l'envoi est arrêté (408)
/// et rend sa place. L'heure de `tokio` est simulée pendant l'attente seulement.
#[tokio::test]
async fn ac_p1_t7_stalled_uploads_give_their_places_back() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let blobs = Arc::new(Blobs::default());
    let app = app(&pool, Some(blobs.clone()))?;
    let aisha = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let mut stuck = Vec::new();
    for _ in 0..limits::REPLY_FILE_UPLOADS_MAX {
        stuck.push(slow_upload(&app, n, &aisha).await?);
    }
    assert_eq!(upload(&app, n, &aisha, None, PNG.to_vec()).await?, StatusCode::TOO_MANY_REQUESTS);
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(3_600)).await;
    tokio::time::resume();
    for (parts, running) in stuck {
        let ended = tokio::time::timeout(std::time::Duration::from_secs(5), running).await;
        assert_eq!(ended.map_err(|_| "envoi figé toujours en cours après une heure")??, StatusCode::REQUEST_TIMEOUT);
        drop(parts);
    }
    assert_eq!(blobs.count(), 0, "un envoi incomplet n'est jamais rangé");
    assert_eq!(upload(&app, n, &aisha, None, PNG.to_vec()).await?, StatusCode::NO_CONTENT);
    Ok(())
}

/// Un envoi lent mais vivant n'est pas coupé : le délai repart à chaque morceau reçu.
#[tokio::test]
async fn ac_p1_t7_slow_upload_that_moves_is_kept() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, Some(Arc::new(Blobs::default())))?;
    let aisha = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let (parts, running) = slow_upload(&app, n, &aisha).await?;
    let pause = limits::REPLY_FILE_STALL_MAX - std::time::Duration::from_secs(1);
    tokio::time::pause();
    for _ in 0..5 {
        tokio::time::advance(pause).await;
        parts.send(vec![0]).await?;
        drop(parts.reserve().await?);
    }
    tokio::time::resume();
    drop(parts);
    assert_eq!(running.await?, StatusCode::NO_CONTENT);
    Ok(())
}

/// Un envoi goutte à goutte, qui bouge toujours sans jamais finir, est arrêté lui aussi : `REPLY_FILE_UPLOAD_MAX` en tout.
#[tokio::test]
async fn ac_p1_t7_endless_upload_is_cut() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, Some(Arc::new(Blobs::default())))?;
    let aisha = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let (parts, running) = slow_upload(&app, n, &aisha).await?;
    let pause = limits::REPLY_FILE_STALL_MAX - std::time::Duration::from_secs(1);
    let steps = limits::REPLY_FILE_UPLOAD_MAX.as_secs() / pause.as_secs() + 1;
    tokio::time::pause();
    for _ in 0..steps {
        tokio::time::advance(pause).await;
        // Refusé dès que le serveur a coupé : le morceau n'a plus de lecteur.
        if parts.send(vec![0]).await.is_err() || parts.reserve().await.is_err() {
            break;
        }
    }
    tokio::time::resume();
    let ended = tokio::time::timeout(std::time::Duration::from_secs(5), running).await;
    assert_eq!(ended.map_err(|_| "envoi sans fin toujours en cours")??, StatusCode::REQUEST_TIMEOUT);
    Ok(())
}

/// Borne de taille : un fichier de `REPLY_FILE_MAX_BYTES` exactement est joint ; au-delà, le refus (413) vient dès
/// l'octet de trop, sans attendre la fin du corps.
#[tokio::test]
async fn ac_p1_t7_upload_size_bound_is_exact_and_early() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app(&pool, Some(Arc::new(Blobs::default())))?;
    let aisha = signed_in(&app, &pool, "a@example.org", "agent").await?;
    let n = conversation(&pool).await?;
    let mut full = PNG.to_vec();
    full.resize(limits::REPLY_FILE_MAX_BYTES, 0);
    assert_eq!(upload(&app, n, &aisha, None, full.clone()).await?, StatusCode::NO_CONTENT);
    let (parts, running) = slow_upload(&app, n, &aisha).await?;
    parts.send(full).await?;
    let ended = tokio::time::timeout(std::time::Duration::from_secs(5), running).await;
    assert_eq!(ended.map_err(|_| "le serveur attend la fin d'un corps trop gros")??, StatusCode::PAYLOAD_TOO_LARGE);
    drop(parts);
    Ok(())
}
