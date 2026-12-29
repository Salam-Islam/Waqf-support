//! P4-T2c : le plafond et la conservation des avis. Données inventées.

use domain::article::ArticleSlug;
use domain::article_feedback::{Answer, Feedback, FeedbackComment};
use domain::authz::can_edit_help_center;
use domain::rights::{Extra, Extras};
use domain::service_settings::Kept;
use domain::{AgentId, ArticleId, Locale, Role, Timestamp, limits};
use sqlx::PgPool;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_798_000_000_000_000;

async fn article(pool: &PgPool) -> R {
    sqlx::raw_sql(
        r#"INSERT INTO agents (id, email, display_name, role)
             VALUES ('0190a8f0-0000-7000-8000-00000000000b', 'z@example.org', 'Zaynab', 'agent');
           INSERT INTO kb_collections (slug, titles) VALUES ('ecran', '{"fr":"Écran"}');
           INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, author_id, updated_at)
             SELECT '0190a8f0-0000-7000-8000-0000000000f1', id, '0190a8f0-0000-7000-8000-0000000000f1', 'fr', 'veille',
                    'Titre', 'Texte', '0190a8f0-0000-7000-8000-00000000000b', now() FROM kb_collections;
           INSERT INTO article_versions (article_id, number, title, body_md, author_id, created_at)
             SELECT id, 1, title, body_md, author_id, now() FROM articles;
           UPDATE articles SET status = 'published', live_version = 1;"#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

async fn record(pool: &PgPool, now: Timestamp) -> R<bool> {
    let (collection, slug) = (ArticleSlug::parse("ecran")?, ArticleSlug::parse("veille")?);
    let feedback = Feedback { answer: Answer::Yes, comment: None };
    let mut tx = pool.begin().await?;
    let done =
        store::article_feedback::record(&mut tx, Locale::parse("fr")?, (&collection, &slug), &feedback, now).await?;
    tx.commit().await?;
    Ok(done)
}

async fn ids(pool: &PgPool) -> R<Vec<i64>> {
    Ok(sqlx::query_scalar("SELECT id FROM article_feedback ORDER BY id").fetch_all(pool).await?)
}

/// Au-delà du plafond, le plus ancien s'efface.
#[tokio::test]
async fn ac_p4_t2c_oldest_leaves_beyond_cap() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    article(&pool).await?;
    let now = Timestamp::from_unix_micros(NOW)?;
    assert!(record(&pool, now).await? && record(&pool, now).await?);
    // Le numéro qui remplit exactement le plafond : rien ne part ; le suivant chasse le premier.
    assert_eq!(limits::ARTICLE_FEEDBACK_MAX, 100_000);
    sqlx::query("ALTER TABLE article_feedback ALTER COLUMN id RESTART WITH 100000").execute(&pool).await?;
    assert!(record(&pool, now).await?);
    assert_eq!(ids(&pool).await?, [1, 2, limits::ARTICLE_FEEDBACK_MAX]);
    assert!(record(&pool, now).await?);
    assert_eq!(ids(&pool).await?, [2, limits::ARTICLE_FEEDBACK_MAX, limits::ARTICLE_FEEDBACK_MAX + 1]);
    Ok(())
}

/// Effacés après la durée sans réglage par la purge des traces, et pas avant.
#[tokio::test]
async fn ac_p4_t2c_feedback_forgotten_after_180_days() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    article(&pool).await?;
    let then = Timestamp::from_unix_micros(NOW)?;
    assert!(record(&pool, then).await?);
    let limit = then.checked_add(Kept::default().feedback())?;
    assert_eq!(store::access_purge::purge(&pool, Kept::default(), limit).await?, 0, "180 jours pile : gardé");
    let after = limit.checked_add(std::time::Duration::from_micros(1))?;
    assert_eq!(store::retention::due_kept(&pool, Kept::default(), after).await?, [0, 0, 0, 0, 1]);
    assert_eq!(store::access_purge::purge(&pool, Kept::default(), after).await?, 1);
    assert!(ids(&pool).await?.is_empty());
    Ok(())
}

/// Rien sans article en ligne ; l'équipe (D13) lit les totaux et les commentaires, avec leur langue.
#[tokio::test]
async fn ac_p4_t2c_summary_counts_the_live_version() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    article(&pool).await?;
    let now = Timestamp::from_unix_micros(NOW)?;
    let (collection, slug) = (ArticleSlug::parse("ecran")?, ArticleSlug::parse("veille")?);
    let feedback = Feedback { answer: Answer::No, comment: FeedbackComment::parse("vu")? };
    let mut conn = pool.acquire().await?;
    let fr = Locale::parse("fr")?;
    assert!(record(&pool, now).await?);
    assert!(store::article_feedback::record(&mut conn, fr, (&collection, &slug), &feedback, now).await?);
    let absent = ArticleSlug::parse("absent")?;
    assert!(!store::article_feedback::record(&mut conn, fr, (&collection, &absent), &feedback, now).await?);
    let extras = Extras::from_list(&[Extra::EditHelpCenter]);
    let who =
        testkit::active_principal_with(AgentId::parse("0190a8f0-0000-7000-8000-00000000000b")?, Role::Agent, extras)?;
    let id = ArticleId::parse("0190a8f0-0000-7000-8000-0000000000f1")?;
    let found = store::article_feedback::summary(&mut conn, &can_edit_help_center(&who)?, id).await?;
    assert_eq!((found.yes, found.no), (1, 1));
    let said: Vec<_> = found.comments.iter().map(|c| (c.useful, c.text.as_str(), c.locale.as_str())).collect();
    assert_eq!(said, [(false, "vu", "fr")]);
    let shown = format!("{found:?}");
    assert!(shown.contains("Comment { useful: false") && !shown.contains("\"vu\""), "{shown}");
    Ok(())
}

/// Deux envois en même temps au plafond : les deux passent, les deux plus anciens partent.
#[tokio::test]
async fn ac_p4_t2c_two_sends_at_once_at_the_cap() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    article(&pool).await?;
    let now = Timestamp::from_unix_micros(NOW)?;
    for _ in 0..3 {
        assert!(record(&pool, now).await?);
    }
    sqlx::query("ALTER TABLE article_feedback ALTER COLUMN id RESTART WITH 100001").execute(&pool).await?;
    let (collection, slug) = (ArticleSlug::parse("ecran")?, ArticleSlug::parse("veille")?);
    let feedback = Feedback { answer: Answer::Yes, comment: None };
    let mut first = pool.begin().await?;
    let fr = Locale::parse("fr")?;
    assert!(store::article_feedback::record(&mut first, fr, (&collection, &slug), &feedback, now).await?);
    let other = pool.clone();
    let second = tokio::spawn(async move { record(&other, now).await.map_err(|error| error.to_string()) });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!second.is_finished(), "le second attend le premier");
    first.commit().await?;
    assert!(second.await??);
    assert_eq!(ids(&pool).await?, [3, 100_001, 100_002]);
    Ok(())
}

/// Une purge en efface `ACCESS_PURGE_BATCH_MAX` au plus ; la suivante finit.
#[tokio::test]
async fn ac_p4_t2c_purge_takes_one_batch() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    article(&pool).await?;
    assert_eq!(limits::ACCESS_PURGE_BATCH_MAX, 1_000);
    sqlx::query(
        "INSERT INTO article_feedback (article_id, version_number, locale, useful, created_at)
         SELECT id, 1, locale, true, '2026-01-01T00:00:00Z' FROM articles, generate_series(1, 1001)",
    )
    .execute(&pool)
    .await?;
    let now = Timestamp::from_unix_micros(NOW)?;
    assert_eq!(store::access_purge::purge(&pool, Kept::default(), now).await?, 1_000);
    assert_eq!(store::access_purge::purge(&pool, Kept::default(), now).await?, 1);
    Ok(())
}
