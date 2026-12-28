//! P5-T8b3b (BOT §13) : revues du bot et leur intervalle, au rôle de l'application. Données inventées.

use std::time::Duration;

use domain::authz::{can_change_settings, can_edit_bot, can_follow_bot};
use domain::bot::review::ReviewEvery;
use domain::role::Role;
use domain::{AgentId, Timestamp, limits};
use sqlx::PgPool;
use store::bot_reviews;
use store::service_settings::{Saved, save_bot_review};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn admin(pool: &PgPool, name: &str) -> R<domain::authz::Principal> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1 || '@example.org', $1, 'admin') RETURNING id::text",
    )
    .bind(name)
    .fetch_one(pool)
    .await?;
    Ok(testkit::active_principal(AgentId::parse(&id)?, Role::Admin)?)
}

async fn audited(pool: &PgPool, action: &str) -> R<Vec<serde_json::Value>> {
    let lines = "SELECT details FROM audit.audit_log WHERE action = $1 ORDER BY seq";
    Ok(sqlx::query_scalar(lines).bind(action).fetch_all(pool).await?)
}

/// La dernière revue compte ; un double clic, ou deux personnes au même moment, n'en font qu'une, avec une ligne d'audit.
#[tokio::test]
async fn ac_p5_t8_review_done_once() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (samira, karim) = (admin(&pool, "Samira").await?, admin(&pool, "Karim").await?);
    let (reads, first, second) = (can_follow_bot(&samira)?, can_edit_bot(&samira)?, can_edit_bot(&karim)?);
    let now = Timestamp::from_unix_micros(1_796_205_600_000_000)?;
    let mut conn = pool.acquire().await?;
    let mut other = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *other).await?;
    assert_eq!(bot_reviews::last(&mut conn, &reads).await?, None);
    let (one, two) =
        tokio::join!(bot_reviews::done(&mut conn, &first, now), bot_reviews::done(&mut other, &first, now));
    one?;
    two?;
    assert_eq!(bot_reviews::last(&mut conn, &reads).await?, Some((now, "Samira".to_owned())));
    let soon = now.checked_add(limits::BOT_REVIEW_ONCE)?;
    bot_reviews::done(&mut conn, &second, soon.checked_sub(Duration::from_micros(1))?).await?;
    assert_eq!(bot_reviews::last(&mut conn, &reads).await?, Some((now, "Samira".to_owned())));
    // Deux doublons déjà : la ligne d'audit est celle de la vraie revue, seule.
    assert_eq!(audited(&pool, "bot.review.done").await?.len(), 1);
    bot_reviews::done(&mut conn, &second, soon).await?;
    assert_eq!(bot_reviews::last(&mut conn, &reads).await?, Some((soon, "Karim".to_owned())));
    assert_eq!(audited(&pool, "bot.review.done").await?, [serde_json::json!({}), serde_json::json!({})]);
    Ok(())
}

/// Sans revue, le délai se compte de la première mise en ligne, pas de la dernière ; un bot jamais en ligne n'en a pas.
#[tokio::test]
async fn ac_p5_t8_review_counts_from_the_first_version_online() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let samira = admin(&pool, "Samira").await?;
    let reads = can_follow_bot(&samira)?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    assert_eq!(bot_reviews::first_online(&mut conn, &reads).await?, None);
    sqlx::query(
        "INSERT INTO bot_versions (number, origin, languages, texts, content_digest, record_digest, author_id, created_at)
         SELECT n, CASE n WHEN 1 THEN 'first' ELSE 'publish' END, '{fr}', '{}', sha256('a'), sha256(n::text::bytea),
                CASE n WHEN 1 THEN NULL ELSE $1::uuid END, to_timestamp(1796205600) + (n - 1) * interval '1 day'
         FROM generate_series(1, 2) AS n",
    )
    .bind(samira.agent().to_string())
    .execute(&pool)
    .await?;
    let first = Timestamp::from_unix_micros(1_796_205_600_000_000)?;
    assert_eq!(bot_reviews::first_online(&mut conn, &reads).await?, Some(first));
    Ok(())
}

/// L'intervalle : 30 jours sans choix, enregistré avec sa ligne au journal ; le même choix n'écrit rien.
#[tokio::test]
async fn ac_p5_t8_review_interval_is_a_setting() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let cap = can_change_settings(&admin(&pool, "Samira").await?)?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    assert_eq!(bot_reviews::every(&mut conn).await?, ReviewEvery::default());
    assert_eq!(save_bot_review(&mut conn, &cap, ReviewEvery::default()).await?, Saved::Unchanged);
    for days in [90, 0] {
        let to = ReviewEvery::from_days(days)?;
        assert_eq!(save_bot_review(&mut conn, &cap, to).await?, Saved::Changed);
        assert_eq!(save_bot_review(&mut conn, &cap, to).await?, Saved::Unchanged);
        assert_eq!(bot_reviews::every(&mut conn).await?, to);
    }
    let line = |from: u32, to: u32| serde_json::json!({ "setting": "bot_review_days", "from": from, "to": to });
    assert_eq!(audited(&pool, "settings.changed").await?, [line(30, 90), line(90, 0)]);
    Ok(())
}
