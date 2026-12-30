//! P1-T7c1 : ce que l'écran d'une demande lit des pièces jointes, et la copie reconstruite qu'un agent peut ouvrir.
//! Lectures en `app_rw` (le rôle de l'application). Données inventées, domaines `example.*`, contenus synthétiques.

use domain::attachment::{CopyExtent, Shown};
use domain::authz::{CanOpenAttachment, can_open_attachment};
use domain::ports::RawSha256;
use domain::role::Role;
use domain::{AgentId, ConversationNumber, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::attachments::{for_messages, pending_images, rendered_copy, retry_unanswered, set_rendered, thumbnail};
use store::conversation::RepoError;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_205_600_000_000;
const DAY_US: i64 = 86_400_000_000;

/// Une conversation et un message reçu ; renvoie (numéro, identifiant du message).
async fn message(pool: &PgPool) -> TestResult<(i64, String)> {
    let (number, id): (i64, String) = sqlx::query_as(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id),
              v AS (INSERT INTO conversations (contact_id, channel, status, status_since)
                    SELECT c.id, 'email', 'open', now() FROM c RETURNING id, number, contact_id),
              m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                    SELECT v.id, 'inbound', v.contact_id, 'Bonjour' FROM v RETURNING id)
         SELECT v.number, m.id::text FROM v, m",
    )
    .fetch_one(pool)
    .await?;
    Ok((number, id))
}

/// Une pièce jointe telle que les jobs l'auraient laissée ; renvoie son identifiant.
async fn file(
    pool: &PgPool,
    message: &str,
    name: &str,
    scan: &str,
    copy: Option<u8>,
    expires_in_days: i64,
    purged: bool,
) -> TestResult<String> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO attachments (message_id, blob_sha256, filename, sniffed_mime, size_bytes, scan, rendered_sha256,
                                  expires_at, purged_at)
         VALUES ($1::uuid, $2, $3, 'image/png', 2048, $4::scan_status, $5,
                 'epoch'::timestamptz + $6 * interval '1 microsecond',
                 CASE WHEN $7 THEN 'epoch'::timestamptz + $8 * interval '1 microsecond' END)
         RETURNING id::text",
    )
    .bind(message)
    .bind(vec![7_u8; 32])
    .bind(name)
    .bind(scan)
    .bind(copy.map(|b| vec![b; 32]))
    .bind(NOW + expires_in_days * DAY_US)
    .bind(purged)
    .bind(NOW)
    .fetch_one(pool)
    .await?;
    Ok(id)
}

async fn app_pool(pool: &PgPool) -> TestResult<PgPool> {
    let options = (*pool.connect_options()).clone();
    Ok(PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app_rw").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await?)
}

fn now() -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

fn cap() -> TestResult<CanOpenAttachment> {
    let principal = testkit::active_principal(AgentId::parse("0190a8f0-0000-7000-8000-00000000000a")?, Role::Agent)?;
    Ok(can_open_attachment(&principal)?)
}

/// Chaque pièce des messages affichés, dans l'ordre d'arrivée, avec son état : visible seulement avec une copie saine et
/// encore gardée ; nom et taille restent après la purge.
#[tokio::test]
async fn ac_p1_t7_page_lists_files_with_their_state() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (_, m1) = message(&pool).await?;
    let (_, m2) = message(&pool).await?;
    let (_, other) = message(&pool).await?;
    let a = file(&pool, &m1, "photo.png", "clean", Some(1), 30, false).await?;
    let b = file(&pool, &m1, "scan.png", "pending", None, 30, false).await?;
    let c = file(&pool, &m2, "piege.png", "error", Some(4), 30, false).await?;
    let d = file(&pool, &m2, "vieux.png", "clean", None, -1, true).await?;
    let e = file(&pool, &m2, "limite.png", "clean", Some(2), 0, false).await?;
    file(&pool, &other, "ailleurs.png", "clean", Some(3), 30, false).await?;
    sqlx::query("UPDATE attachments SET sniffed_mime = 'application/pdf' WHERE id = $1::uuid")
        .bind(&c)
        .execute(&pool)
        .await?;
    let app = app_pool(&pool).await?;
    let mut conn = app.acquire().await?;
    let page = for_messages(&mut conn, &cap()?, &[m1.clone(), m2.clone()], now()?).await?;
    assert!(!page.truncated);
    let of_pdf: Vec<&str> =
        page.files.iter().filter(|f| f.extent == CopyExtent::FirstPage).map(|f| f.id.as_str()).collect();
    assert_eq!(of_pdf, [c.as_str()], "P1-T7b3 : seul le PDF se montre par sa première page");
    let shown = page.files;
    let got: Vec<(&str, &str, &str, u64, Shown)> =
        shown.iter().map(|f| (f.id.as_str(), f.message_id.as_str(), f.name.as_str(), f.size, f.shown)).collect();
    assert_eq!(
        got,
        vec![
            (a.as_str(), m1.as_str(), "photo.png", 2048, Shown::Visible),
            (b.as_str(), m1.as_str(), "scan.png", 2048, Shown::Waiting),
            (c.as_str(), m2.as_str(), "piege.png", 2048, Shown::Unreadable),
            (d.as_str(), m2.as_str(), "vieux.png", 2048, Shown::Expired),
            (e.as_str(), m2.as_str(), "limite.png", 2048, Shown::Expired),
        ]
    );
    assert!(for_messages(&mut conn, &cap()?, &[], now()?).await?.files.is_empty());
    Ok(())
}

/// Une page lit au plus `ATTACHMENTS_SHOWN_MAX` pièces : celles des messages les plus récents, et dit qu'il en manque.
#[tokio::test]
async fn ac_p1_t7_page_files_are_bounded() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (_, old) = message(&pool).await?;
    let (_, new) = message(&pool).await?;
    let max = i32::try_from(limits::ATTACHMENTS_SHOWN_MAX)?;
    for (m, count) in [(&old, 5), (&new, max)] {
        sqlx::query(
            "INSERT INTO attachments (message_id, blob_sha256, filename, sniffed_mime, size_bytes, scan, expires_at)
             SELECT $1::uuid, decode(repeat('07', 32), 'hex'), 'f' || g || '.png', 'image/png', 1, 'pending',
                    now() + interval '1 day'
             FROM generate_series(1, $2) g",
        )
        .bind(m)
        .bind(count)
        .execute(&pool)
        .await?;
    }
    let app = app_pool(&pool).await?;
    let mut conn = app.acquire().await?;
    let page = for_messages(&mut conn, &cap()?, &[old.clone(), new.clone()], now()?).await?;
    assert!(page.truncated);
    assert_eq!(page.files.len(), limits::ATTACHMENTS_SHOWN_MAX);
    assert!(page.files.iter().all(|f| f.message_id == new), "les plus récentes sont gardées");
    assert_eq!(page.files.first().map(|f| f.name.as_str()), Some("f1.png"), "dans l'ordre d'arrivée");
    let exact = for_messages(&mut conn, &cap()?, &[new], now()?).await?;
    assert_eq!((exact.files.len(), exact.truncated), (limits::ATTACHMENTS_SHOWN_MAX, false));
    Ok(())
}

/// La copie n'est rendue que pour une pièce de CETTE demande, saine, avec une copie, ni purgée ni expirée.
#[tokio::test]
async fn ac_p1_t7_rendered_copy_only_when_visible() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (number, m) = message(&pool).await?;
    let (other_number, _) = message(&pool).await?;
    let ok = file(&pool, &m, "ok.png", "clean", Some(1), 30, false).await?;
    let pending = file(&pool, &m, "attente.png", "pending", None, 30, false).await?;
    let error = file(&pool, &m, "illisible.png", "error", Some(5), 30, false).await?;
    let infected = file(&pool, &m, "virus.png", "infected", Some(6), 30, false).await?;
    let no_copy = file(&pool, &m, "sans-copie.png", "clean", None, 30, false).await?;
    let purged = file(&pool, &m, "purgee.png", "clean", Some(2), 30, true).await?;
    let expired = file(&pool, &m, "expiree.png", "clean", Some(3), 0, false).await?;
    let app = app_pool(&pool).await?;
    let mut conn = app.acquire().await?;
    let cap = cap()?;
    let n = ConversationNumber::new(u64::try_from(number)?)?;
    let copy = rendered_copy(&mut conn, &cap, n, &ok, now()?).await?;
    assert_eq!(copy.map(|sha| *sha.as_bytes()), Some([1; 32]));
    for id in [&pending, &error, &infected, &no_copy, &purged, &expired] {
        assert!(rendered_copy(&mut conn, &cap, n, id, now()?).await?.is_none(), "{id}");
    }
    let elsewhere = ConversationNumber::new(u64::try_from(other_number)?)?;
    assert!(rendered_copy(&mut conn, &cap, elsewhere, &ok, now()?).await?.is_none());
    Ok(())
}

/// La reprise rend le nombre exact d'images remises en file ; la file les donne ensuite dans l'ordre, puis après le repère.
#[tokio::test]
async fn ac_p1_t7_retried_images_are_queued_in_order() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (_, message) = message(&pool).await?;
    let mut ids = Vec::new();
    for name in ["a.png", "b.png", "c.png"] {
        ids.push(file(&pool, &message, name, "error", None, 30, false).await?);
    }
    sqlx::query("UPDATE attachments SET render_attempts = $1 WHERE filename <> 'c.png'")
        .bind(limits::RENDER_MAX_ATTEMPTS)
        .execute(&pool)
        .await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE migrator").execute(&mut *conn).await?;
    assert_eq!(retry_unanswered(&mut conn, now()?).await?, 2);
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    let queued = async |tried: &[String], limit: u16| -> TestResult<Vec<String>> {
        Ok(pending_images(&pool, now()?, tried, limit).await?.into_iter().map(|image| image.id).collect())
    };
    ids.truncate(2);
    assert_eq!(queued(&[], 10).await?, ids);
    assert_eq!(queued(&[], 1).await?, ids[..1]);
    assert_eq!(queued(&ids[..1], 10).await?, ids[1..]);
    Ok(())
}

/// Audit du 22 déc. 2026 (R2) : une image par message à tour de rôle, les plus anciennes d'abord ; une image déjà essayée
/// compte pour le tour de son message.
#[tokio::test]
async fn ac_p1_t7_pending_images_take_turns_between_messages() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (_, first) = message(&pool).await?;
    let (_, second) = message(&pool).await?;
    let mut ids = Vec::new();
    for (of, name) in [(&first, "a.png"), (&first, "b.png"), (&first, "c.png"), (&second, "d.png"), (&second, "e.png")]
    {
        ids.push(file(&pool, of, name, "pending", None, 30, false).await?);
    }
    let queued = async |tried: &[String], limit: u16| -> TestResult<Vec<usize>> {
        let images = pending_images(&pool, now()?, tried, limit).await?;
        Ok(images.iter().filter_map(|image| ids.iter().position(|id| *id == image.id)).collect())
    };
    assert_eq!(queued(&[], 10).await?, [0, 3, 1, 4, 2]);
    assert_eq!(queued(&[], 2).await?, [0, 3]);
    // L'image essayée garde sa place dans le compte : son message passe derrière.
    assert_eq!(queued(&ids[..1], 10).await?, [3, 1, 4, 2]);
    // P1-T7b3 : un PDF passe après toutes les images, même celles des autres messages.
    sqlx::query("UPDATE attachments SET sniffed_mime = 'application/pdf' WHERE id = $1::uuid")
        .bind(&ids[0])
        .execute(&pool)
        .await?;
    assert_eq!(queued(&[], 10).await?, [3, 1, 4, 2, 0]);
    Ok(())
}

/// Une réponse de l'agent sur la demande du message `of` ; renvoie l'identifiant de la réponse.
async fn reply(pool: &PgPool, of: &str) -> TestResult<String> {
    let id: String = sqlx::query_scalar(
        "WITH a AS (INSERT INTO agents (email, display_name, role)
                    VALUES ('agent-' || gen_random_uuid() || '@example.org', 'Aïcha', 'agent') RETURNING id)
         INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
         SELECT m.conversation_id, 'public_reply', a.id, 'Voici le plan', 'sent' FROM messages m, a
          WHERE m.id = $1::uuid RETURNING id::text",
    )
    .bind(of)
    .fetch_one(pool)
    .await?;
    Ok(id)
}

/// Un fichier joint par l'auteur de la réponse `message` (ou de son brouillon si `sent` est faux) ; renvoie son
/// identifiant. `order` fixe l'ordre d'ajout.
async fn sent_file(pool: &PgPool, message: &str, name: &str, order: i64, sent: bool) -> TestResult<String> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO reply_files (conversation_id, agent_id, message_id, blob_sha256, filename, sniffed_mime, size_bytes,
                                  created_at)
         SELECT conversation_id, author_agent_id, CASE WHEN $4 THEN id END, decode(repeat('08', 32), 'hex'), $2,
                'application/pdf', 4096, 'epoch'::timestamptz + $3 * interval '1 microsecond'
           FROM messages WHERE id = $1::uuid
         RETURNING id::text",
    )
    .bind(message)
    .bind(name)
    .bind(NOW + order)
    .bind(sent)
    .fetch_one(pool)
    .await?;
    Ok(id)
}

/// P1-T7d3 : sous une réponse envoyée, les fichiers qui sont partis avec elle, dans l'ordre d'ajout, nom et taille
/// seulement (`Sent` : ni aperçu ni lien) ; ni ceux d'un brouillon, ni ceux d'une autre réponse.
#[tokio::test]
async fn ac_p1_t7_page_lists_sent_reply_files() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (number, m) = message(&pool).await?;
    let received = file(&pool, &m, "photo.png", "clean", Some(1), 30, false).await?;
    let answer = reply(&pool, &m).await?;
    // Rangé en premier, ajouté en second (`created_at`, comme la liste sous le champ et l'email) : l'ordre d'ajout gagne.
    let second = sent_file(&pool, &answer, "affiche.pdf", 2, true).await?;
    let first = sent_file(&pool, &answer, "plan.pdf", 1, true).await?;
    sent_file(&pool, &answer, "brouillon.pdf", 3, false).await?;
    let (_, other) = message(&pool).await?;
    let elsewhere = reply(&pool, &other).await?;
    sent_file(&pool, &elsewhere, "ailleurs.pdf", 4, true).await?;
    let app = app_pool(&pool).await?;
    let mut conn = app.acquire().await?;
    let page = for_messages(&mut conn, &cap()?, &[m.clone(), answer.clone()], now()?).await?;
    assert!(!page.truncated);
    let got: Vec<(&str, &str, &str, u64, Shown)> =
        page.files.iter().map(|f| (f.id.as_str(), f.message_id.as_str(), f.name.as_str(), f.size, f.shown)).collect();
    assert_eq!(
        got,
        vec![
            (received.as_str(), m.as_str(), "photo.png", 2048, Shown::Visible),
            (first.as_str(), answer.as_str(), "plan.pdf", 4096, Shown::Sent),
            (second.as_str(), answer.as_str(), "affiche.pdf", 4096, Shown::Sent),
        ]
    );
    // Aucune copie ne se sert pour un fichier envoyé (pas d'antivirus, F-MAIL-IN-8).
    let n = ConversationNumber::new(u64::try_from(number)?)?;
    assert!(rendered_copy(&mut conn, &cap()?, n, &first, now()?).await?.is_none());
    Ok(())
}

/// Fichiers reçus et envoyés comptent ensemble dans la borne `ATTACHMENTS_SHOWN_MAX` : les plus récents sont gardés.
#[tokio::test]
async fn ac_p1_t7_sent_files_share_the_page_bound() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (_, m) = message(&pool).await?;
    file(&pool, &m, "ancienne.png", "pending", None, 30, false).await?;
    let answer = reply(&pool, &m).await?;
    let max = i64::try_from(limits::ATTACHMENTS_SHOWN_MAX)?;
    for order in 1..=max {
        sent_file(&pool, &answer, &format!("f{order}.pdf"), order, true).await?;
    }
    let app = app_pool(&pool).await?;
    let mut conn = app.acquire().await?;
    let page = for_messages(&mut conn, &cap()?, &[m.clone(), answer.clone()], now()?).await?;
    assert!(page.truncated);
    assert_eq!(page.files.len(), limits::ATTACHMENTS_SHOWN_MAX);
    assert!(page.files.iter().all(|f| f.message_id == answer), "les plus récents sont gardés");
    assert_eq!(page.files.first().map(|f| f.name.as_str()), Some("f1.pdf"), "dans l'ordre d'ajout");
    Ok(())
}

/// P1-T7d3 : la page lit les fichiers envoyés par message (`message_id = ANY(...)`) à chaque ouverture d'une demande ;
/// un index le sert, sans parcourir tous les fichiers jamais envoyés (migration 0068).
#[tokio::test]
async fn ac_p1_t7_sent_files_indexed_by_message() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let def: Option<String> = sqlx::query_scalar(
        "SELECT indexdef FROM pg_indexes WHERE tablename = 'reply_files' AND indexname = 'reply_files_message'",
    )
    .fetch_optional(&pool)
    .await?;
    let def = def.ok_or("index reply_files_message absent")?;
    assert!(def.contains("(message_id) WHERE (message_id IS NOT NULL)"), "index partiel sur message_id : {def}");
    Ok(())
}

/// La vignette (audit du 22 déc. 2026, R3) suit les règles de la copie : cette demande, saine, ni purgée ni expirée.
#[tokio::test]
async fn ac_p1_t7_thumbnail_only_when_visible() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (number, m) = message(&pool).await?;
    let (other_number, _) = message(&pool).await?;
    let ok = file(&pool, &m, "ok.png", "clean", Some(1), 30, false).await?;
    let none = file(&pool, &m, "sans-vignette.png", "clean", Some(2), 30, false).await?;
    let error = file(&pool, &m, "illisible.png", "error", Some(5), 30, false).await?;
    let expired = file(&pool, &m, "expiree.png", "clean", Some(3), 0, false).await?;
    sqlx::query("UPDATE attachments SET thumbnail = 'vignette' WHERE filename <> 'sans-vignette.png'")
        .execute(&pool)
        .await?;
    let app = app_pool(&pool).await?;
    let mut conn = app.acquire().await?;
    let cap = cap()?;
    let n = ConversationNumber::new(u64::try_from(number)?)?;
    assert_eq!(thumbnail(&mut conn, &cap, n, &ok, now()?).await?.as_deref(), Some(&b"vignette"[..]));
    for id in [&none, &error, &expired] {
        assert!(thumbnail(&mut conn, &cap, n, id, now()?).await?.is_none(), "{id}");
    }
    let elsewhere = ConversationNumber::new(u64::try_from(other_number)?)?;
    assert!(thumbnail(&mut conn, &cap, elsewhere, &ok, now()?).await?.is_none());
    Ok(())
}

/// La base elle-même refuse une vignette sans copie, vide ou trop lourde, et la retire dès que la copie part ou que la
/// pièce est purgée, même par une version de l'application qui ne la connaît pas (retour arrière).
#[tokio::test]
async fn ac_p1_t7_thumbnail_never_outlives_the_copy() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (_, m) = message(&pool).await?;
    file(&pool, &m, "photo.png", "clean", Some(1), 30, false).await?;
    file(&pool, &m, "autre.png", "clean", Some(2), 30, false).await?;
    file(&pool, &m, "sans-copie.png", "clean", None, 30, false).await?;
    let app = app_pool(&pool).await?;
    let max = i32::try_from(limits::RENDER_THUMBNAIL_MAX_BYTES)?;
    let set = "UPDATE attachments SET thumbnail = decode(repeat('ab', $2), 'hex') WHERE filename = $1";
    for (name, size, accepted) in [
        ("photo.png", 0, false),
        ("photo.png", max + 1, false),
        ("sans-copie.png", 8, false),
        ("photo.png", max, true),
        ("autre.png", 1, true),
    ] {
        let done = sqlx::query(set).bind(name).bind(size).execute(&app).await;
        let refused = done.err().and_then(|e| e.as_database_error().and_then(|d| d.code().map(|c| c.into_owned())));
        assert_eq!(refused.as_deref(), (!accepted).then_some("23514"), "{name} {size}");
    }
    let kept = "SELECT count(*) FROM attachments WHERE thumbnail IS NOT NULL";
    for (purge, left) in [
        ("UPDATE attachments SET rendered_sha256 = NULL WHERE filename = 'photo.png'", 1_i64),
        ("UPDATE attachments SET purged_at = now() WHERE filename = 'autre.png'", 0),
    ] {
        sqlx::query(purge).execute(&app).await?;
        assert_eq!(sqlx::query_scalar::<_, i64>(kept).fetch_one(&app).await?, left, "{purge}");
    }
    Ok(())
}

/// La copie et sa vignette se rangent ensemble, une seule fois : rien n'est rangé pour une pièce déjà traitée ou expirée.
#[tokio::test]
async fn ac_p1_t7_copy_and_thumbnail_set_once() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (number, m) = message(&pool).await?;
    let id = file(&pool, &m, "photo.png", "pending", None, 30, false).await?;
    let expired = file(&pool, &m, "expiree.png", "pending", None, 0, false).await?;
    let app = app_pool(&pool).await?;
    let mut puts = 0;
    for (id, byte, done) in [(&id, 1_u8, true), (&id, 2, false), (&expired, 3, false)] {
        let put = async || {
            puts += 1;
            Ok::<(), RepoError>(())
        };
        let copy = RawSha256::from_bytes([byte; 32]);
        assert_eq!(set_rendered(&app, id, copy, Some(b"vignette".as_slice()), now()?, put).await?, done, "{byte}");
    }
    assert_eq!(puts, 1, "contenu rangé une seule fois");
    let mut conn = app.acquire().await?;
    let (cap, n) = (cap()?, ConversationNumber::new(u64::try_from(number)?)?);
    let copy = rendered_copy(&mut conn, &cap, n, &id, now()?).await?;
    assert_eq!(copy.map(|sha| *sha.as_bytes()), Some([1; 32]));
    assert_eq!(thumbnail(&mut conn, &cap, n, &id, now()?).await?.as_deref(), Some(&b"vignette"[..]));
    Ok(())
}

async fn judged(pool: &PgPool, id: &str, status: &str) -> TestResult {
    let sql = "UPDATE attachments SET antivirus = $2::antivirus_status WHERE id = $1::uuid";
    sqlx::query(sql).bind(id).bind(status).execute(pool).await?;
    Ok(())
}

/// P1-T7c2 : l'original ne se lit que sain, d'un format admis, de cette demande et encore gardé.
#[tokio::test]
async fn ac_p1_t7_original_only_when_clean() -> TestResult {
    use domain::antivirus::Original;
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let (number, m) = message(&pool).await?;
    let (other, _) = message(&pool).await?;
    let clean = file(&pool, &m, "a.png", "error", None, 30, false).await?;
    let waiting = file(&pool, &m, "b.png", "clean", Some(1), 30, false).await?;
    let infected = file(&pool, &m, "c.png", "clean", Some(2), 30, false).await?;
    let failed = file(&pool, &m, "d.png", "clean", Some(3), 30, false).await?;
    let refused = file(&pool, &m, "e.png", "rejected", None, 30, false).await?;
    let old = file(&pool, &m, "f.png", "clean", None, 0, false).await?;
    let purged = file(&pool, &m, "g.png", "clean", None, 30, true).await?;
    for id in [&clean, &refused, &old, &purged] {
        judged(&app, id, "clean").await?;
    }
    judged(&app, &infected, "infected").await?;
    judged(&app, &failed, "error").await?;
    let mut conn = app.acquire().await?;
    let here = ConversationNumber::new(u64::try_from(number)?)?;
    let found = store::antivirus::original_file(&mut conn, &cap()?, here, &clean, now()?).await?;
    let found = found.ok_or("original absent")?;
    assert_eq!((found.name.as_str(), found.sha), ("a.png", RawSha256::from_bytes([7; 32])));
    for id in [&waiting, &infected, &failed, &refused, &old, &purged] {
        assert_eq!(store::antivirus::original_file(&mut conn, &cap()?, here, id, now()?).await?, None);
    }
    let elsewhere = ConversationNumber::new(u64::try_from(other)?)?;
    assert_eq!(store::antivirus::original_file(&mut conn, &cap()?, elsewhere, &clean, now()?).await?, None);
    // Un virus ferme aussi la copie et la vignette ; une analyse en attente ou en échec, non.
    assert!(rendered_copy(&mut conn, &cap()?, here, &infected, now()?).await?.is_none());
    assert!(rendered_copy(&mut conn, &cap()?, here, &waiting, now()?).await?.is_some());
    assert!(rendered_copy(&mut conn, &cap()?, here, &failed, now()?).await?.is_some());
    for id in [&infected, &waiting] {
        sqlx::query("UPDATE attachments SET thumbnail = '\\xffd8' WHERE id = $1::uuid").bind(id).execute(&pool).await?;
    }
    assert!(thumbnail(&mut conn, &cap()?, here, &infected, now()?).await?.is_none());
    assert!(thumbnail(&mut conn, &cap()?, here, &waiting, now()?).await?.is_some());
    let page = for_messages(&mut conn, &cap()?, &[m], now()?).await?;
    let said: Vec<_> = page.files.iter().map(|f| (f.shown, f.original)).collect();
    assert_eq!(
        said,
        [
            (Shown::Unreadable, Original::Open),
            (Shown::Visible, Original::Checking),
            (Shown::Blocked, Original::Closed),
            (Shown::Visible, Original::Unchecked),
            (Shown::Unreadable, Original::Closed),
            (Shown::Expired, Original::Closed),
            (Shown::Expired, Original::Closed),
        ]
    );
    Ok(())
}

/// P1-T7c2, migration 0184 : un avis donné ne change plus ; seul `migrator` redemande celui d'un fichier en erreur.
#[tokio::test]
async fn ac_p1_t7_antivirus_verdict_is_final() -> TestResult {
    use domain::antivirus::Verdict;
    use store::antivirus::{note_attempt, set_verdict};
    let (pool, _db) = testkit::db::fresh().await?;
    let app = app_pool(&pool).await?;
    let (_, m) = message(&pool).await?;
    let status = async |id: &str| -> TestResult<(String, i16)> {
        let sql = "SELECT antivirus::text, antivirus_attempts FROM attachments WHERE id = $1::uuid";
        Ok(sqlx::query_as(sql).bind(id).fetch_one(&pool).await?)
    };
    let bad = file(&pool, &m, "a.png", "pending", None, 30, false).await?;
    set_verdict(&app, &bad, Verdict::Infected).await?;
    set_verdict(&app, &bad, Verdict::Clean).await?;
    note_attempt(&app, &bad).await?;
    assert_eq!(status(&bad).await?, ("infected".into(), 0));
    // Le même contenu, dit sain avant que sa signature existe, se ferme avec lui ; un autre reste sain.
    let (old, twin, other) = (
        file(&pool, &m, "c.png", "pending", None, 30, false).await?,
        file(&pool, &m, "d.png", "pending", None, 30, false).await?,
        file(&pool, &m, "e.png", "pending", None, 30, false).await?,
    );
    let same = "UPDATE attachments SET blob_sha256 = sha256('jumeau') WHERE id = ANY($1::uuid[])";
    sqlx::query(same).bind([&old, &twin]).execute(&pool).await?;
    sqlx::query("UPDATE attachments SET blob_sha256 = sha256('autre') WHERE id = $1::uuid")
        .bind(&other)
        .execute(&pool)
        .await?;
    set_verdict(&app, &other, Verdict::Clean).await?;
    set_verdict(&app, &old, Verdict::Clean).await?;
    assert_eq!((status(&old).await?.0, status(&twin).await?.0), ("clean".into(), "pending".into()));
    set_verdict(&app, &twin, Verdict::Infected).await?;
    assert_eq!((status(&old).await?.0, status(&twin).await?.0), ("infected".into(), "infected".into()));
    assert_eq!(status(&other).await?.0, "clean");
    for to in ["clean", "pending", "error"] {
        assert!(judged(&app, &bad, to).await.is_err(), "{to}");
    }
    let failed = file(&pool, &m, "b.png", "pending", None, 30, false).await?;
    for wanted in [("pending", 1), ("pending", 2), ("error", 3)] {
        note_attempt(&app, &failed).await?;
        assert_eq!(status(&failed).await?, (wanted.0.to_owned(), wanted.1));
    }
    assert!(judged(&app, &failed, "pending").await.is_err(), "app_rw ne redemande pas un avis");
    let mut migrator = pool.acquire().await?;
    sqlx::query("SET ROLE migrator").execute(&mut *migrator).await?;
    let again = "UPDATE attachments SET antivirus = 'pending', antivirus_attempts = 0 WHERE antivirus = 'error'";
    assert_eq!(sqlx::query(again).execute(&mut *migrator).await?.rows_affected(), 1);
    let clean = "UPDATE attachments SET antivirus = 'clean' WHERE antivirus = 'infected'";
    assert!(sqlx::query(clean).execute(&mut *migrator).await.is_err());
    sqlx::query("RESET ROLE").execute(&mut *migrator).await?;
    Ok(())
}

/// P1-T7c2 : l'avis est demandé pour chaque fichier gardé, sans avis et d'un format admis, à tour de rôle entre les messages.
#[tokio::test]
async fn ac_p1_t7_unscanned_files_take_turns_between_messages() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (_, first) = message(&pool).await?;
    let (_, second) = message(&pool).await?;
    let a = file(&pool, &first, "a.png", "pending", None, 30, false).await?;
    let b = file(&pool, &first, "b.png", "clean", Some(1), 30, false).await?;
    let c = file(&pool, &second, "c.png", "error", None, 30, false).await?;
    file(&pool, &second, "refuse.bin", "rejected", None, 30, false).await?;
    file(&pool, &second, "limite.png", "pending", None, 0, false).await?;
    file(&pool, &second, "purge.png", "pending", None, 30, true).await?;
    let judged = file(&pool, &second, "vu.png", "pending", None, 30, false).await?;
    let app = app_pool(&pool).await?;
    store::antivirus::set_verdict(&app, &judged, domain::antivirus::Verdict::Clean).await?;
    let waiting = async |limit: u16| -> TestResult<Vec<String>> {
        let files = store::antivirus::unscanned(&app, now()?, limit).await?;
        assert!(files.iter().all(|f| f.sha.as_bytes() == &[7; 32]));
        Ok(files.into_iter().map(|f| f.id).collect())
    };
    assert_eq!(waiting(10).await?, [a.clone(), c.clone(), b]);
    assert_eq!(waiting(2).await?, [a, c]);
    Ok(())
}
