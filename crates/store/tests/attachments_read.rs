//! P1-T7c1 : ce que l'écran d'une demande lit des pièces jointes, et la copie reconstruite qu'un agent peut ouvrir.
//! Lectures en `app_rw` (le rôle de l'application). Données inventées, domaines `example.*`, contenus synthétiques.

use domain::attachment::Shown;
use domain::authz::{CanOpenAttachment, can_open_attachment};
use domain::role::Role;
use domain::{AgentId, ConversationNumber, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::attachments::{for_messages, pending_images, rendered_copy, retry_unanswered};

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
    let app = app_pool(&pool).await?;
    let mut conn = app.acquire().await?;
    let page = for_messages(&mut conn, &cap()?, &[m1.clone(), m2.clone()], now()?).await?;
    assert!(!page.truncated);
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
    let queued = async |after: Option<&str>, limit: u16| -> TestResult<Vec<String>> {
        Ok(pending_images(&pool, now()?, after, limit).await?.into_iter().map(|image| image.id).collect())
    };
    ids.truncate(2);
    assert_eq!(queued(None, 10).await?, ids);
    assert_eq!(queued(None, 1).await?, ids[..1]);
    assert_eq!(queued(Some(&ids[0]), 10).await?, ids[1..]);
    Ok(())
}
