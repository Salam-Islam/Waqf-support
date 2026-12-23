//! P4-T1e : file des copies des images du centre d'aide, et effacement de celles que rien ne cite.

use domain::article_image::{ImageCopy, Refusal};
use domain::{ArticleImageId, Timestamp, limits};
use sqlx::PgPool;
use store::article_images::{note_attempt, pending, purge_unused, settle, source};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AUTHOR: &str = "0190a8f0-0000-7000-8000-00000000000b";
const ARTICLE: &str = "0190a8f0-0000-7000-8000-0000000000a1";
const NOW: i64 = 1_798_000_000_000_001;

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

fn id(n: i32) -> R<ArticleImageId> {
    Ok(ArticleImageId::parse(&format!("0190a8f0-0000-7000-8000-{n:012x}"))?)
}

/// `count` images en attente, numérotées de 1 à `count`, envoyées à `NOW`.
async fn images(pool: &PgPool, count: i32) -> R {
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'a@example.org', 'A', 'agent')")
        .bind(AUTHOR)
        .execute(pool)
        .await?;
    sqlx::query(
        "INSERT INTO article_images (id, source, author_id, created_at)
         SELECT ('0190a8f0-0000-7000-8000-' || lpad(to_hex(n), 12, '0'))::uuid, 'original', $1::uuid,
                'epoch'::timestamptz + $3 * interval '1 microsecond' FROM generate_series(1, $2) AS n",
    )
    .bind(AUTHOR)
    .bind(count)
    .bind(NOW)
    .execute(pool)
    .await?;
    Ok(())
}

fn copy() -> R<ImageCopy> {
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x03\0\0\0\x02".to_vec();
    Ok(ImageCopy::parse(png).map_err(|e| format!("{e:?}"))?)
}

type Row = (String, Option<Vec<u8>>, Option<Vec<u8>>, Option<i32>, Option<i32>, Option<String>, i16);

async fn row(pool: &PgPool, n: i32) -> R<Row> {
    let sql = "SELECT state::text, source, png, width, height, refusal::text, attempts FROM article_images WHERE id = $1::uuid";
    Ok(sqlx::query_as(sql).bind(id(n)?.as_uuid().to_string()).fetch_one(pool).await?)
}

#[tokio::test]
async fn ac_p4_t1e_settled_image_loses_its_original() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    images(&pool, 3).await?;
    assert_eq!(source(&pool, id(1)?).await?.as_deref(), Some(&b"original"[..]));
    settle(&pool, id(1)?, &Ok(copy()?), now()?).await?;
    settle(&pool, id(2)?, &Err(Refusal::TooHeavy), now()?).await?;
    let png = Some(copy()?.png().to_vec());
    assert_eq!(row(&pool, 1).await?, ("ready".into(), None, png.clone(), Some(3), Some(2), None, 0));
    assert_eq!(row(&pool, 2).await?, ("refused".into(), None, None, None, None, Some("too_heavy".into()), 0));
    assert_eq!((source(&pool, id(1)?).await?, source(&pool, id(9)?).await?), (None, None));
    // Une réponse tardive ne change plus rien.
    settle(&pool, id(1)?, &Err(Refusal::Unreadable), now()?).await?;
    note_attempt(&pool, id(1)?, now()?).await?;
    assert_eq!(row(&pool, 1).await?.2, png);
    assert_eq!(pending(&pool).await?, [id(3)?]);
    Ok(())
}

#[tokio::test]
async fn ac_p4_t1e_silent_attempts_counted_then_refused() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    images(&pool, i32::from(limits::RENDER_BATCH_MAX) + 1).await?;
    assert_eq!(pending(&pool).await?.len(), usize::from(limits::RENDER_BATCH_MAX));
    for attempt in 1..limits::RENDER_MAX_ATTEMPTS {
        note_attempt(&pool, id(1)?, now()?).await?;
        assert_eq!((row(&pool, 1).await?.0, row(&pool, 1).await?.6), ("pending".into(), attempt));
        assert_eq!(pending(&pool).await?.first(), Some(&id(2)?), "les moins essayées d'abord");
    }
    note_attempt(&pool, id(1)?, now()?).await?;
    let refused = row(&pool, 1).await?;
    assert_eq!((refused.0.as_str(), refused.1, refused.5.as_deref()), ("refused", None, Some("unreadable")));
    Ok(())
}

/// Trente jours après l'envoi, une image que ni une version ni une copie de travail ne citent est effacée, quel que
/// soit son état ; les autres restent.
#[tokio::test]
async fn ac_p4_t1e_unused_images_purged_after_30_days() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    images(&pool, 5).await?;
    settle(&pool, id(1)?, &Ok(copy()?), now()?).await?;
    settle(&pool, id(2)?, &Ok(copy()?), now()?).await?;
    settle(&pool, id(3)?, &Err(Refusal::Unreadable), now()?).await?;
    let fixtures: [&str; 4] = [
        "INSERT INTO kb_collections (id, slug, titles) VALUES ($1::uuid, 'c', '{\"fr\": \"C\"}')",
        "INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, author_id, updated_at)
         SELECT $1::uuid, $1::uuid, $1::uuid, 'fr', 'a', 'T', 'x ![a](/media/' || i.id || ')', author_id, now()
         FROM article_images i WHERE i.id::text LIKE '%4'",
        "INSERT INTO article_versions (article_id, number, title, body_md, author_id, created_at)
         SELECT id, 1, title, 'x', author_id, now() FROM articles WHERE id = $1::uuid",
        "INSERT INTO article_version_images SELECT $1::uuid, 1, id FROM article_images WHERE id::text LIKE '%1'",
    ];
    for sql in fixtures {
        sqlx::query(sql).bind(ARTICLE).execute(&pool).await?;
    }
    let due = now()?.checked_add(limits::ARTICLE_IMAGE_UNUSED_AFTER)?;
    let early = Timestamp::from_unix_micros(due.as_unix_micros() - 1)?;
    assert_eq!(purge_unused(&pool, early).await?, 0);
    assert_eq!(purge_unused(&pool, due).await?, 3);
    let left: Vec<String> =
        sqlx::query_scalar("SELECT id::text FROM article_images ORDER BY id").fetch_all(&pool).await?;
    assert_eq!(
        left,
        [id(1)?.as_uuid().to_string(), id(4)?.as_uuid().to_string()],
        "publiée, ou citée par un brouillon"
    );
    assert_eq!(purge_unused(&pool, due).await?, 0);
    Ok(())
}

#[tokio::test]
async fn ac_p4_t1e_purge_goes_by_bounded_batches() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    images(&pool, i32::from(limits::ARTICLE_IMAGE_PURGE_BATCH_MAX) + 1).await?;
    let due = now()?.checked_add(limits::ARTICLE_IMAGE_UNUSED_AFTER)?;
    assert_eq!(purge_unused(&pool, due).await?, u64::from(limits::ARTICLE_IMAGE_PURGE_BATCH_MAX));
    assert_eq!(purge_unused(&pool, due).await?, 1);
    Ok(())
}
