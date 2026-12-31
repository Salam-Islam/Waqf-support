//! P1-T25b : dépense des phrases de « Demander » lues par le modèle, au rôle de l'application.

use domain::ai_run::Usage;
use domain::{Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::ai_orders::{purge, settle, start};
use store::ai_runs::spent;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// 1er décembre 2026, 10 h 40 UTC.
const NOW: i64 = 1_796_121_600_000_000;
const WORST: Usage = Usage { calls: 1, input_tokens: 24_000, output_tokens: 60 };

fn at(secs: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW + secs * 1_000_000)?)
}

#[tokio::test]
async fn ac_p1_t25_model_reading_counts_in_the_day_budget() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let app: PgPool = PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app_rw").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await?;
    let mut conn = app.acquire().await?;
    let first = start(&mut conn, "modele-essai", WORST, at(0)?).await?;
    assert_eq!(spent(&mut conn, at(1)?).await?, WORST, "le pire compte dès le départ");
    let used = Usage { calls: 1, input_tokens: 900, output_tokens: 8 };
    settle(&mut conn, &first, used).await?;
    assert_eq!(spent(&mut conn, at(1)?).await?, used);
    // Une autre lecture, coupée : elle garde le pire, et n'est pas touchée par la fin de la première.
    start(&mut conn, "modele-essai", WORST, at(2)?).await?;
    settle(&mut conn, &first, used).await?;
    assert_eq!(spent(&mut conn, at(3)?).await?, Usage { calls: 2, input_tokens: 24_900, output_tokens: 68 });
    // Rien d'autre que la dépense n'est en base.
    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns WHERE table_name = 'ai_orders' ORDER BY ordinal_position",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(columns, ["id", "started_at", "model", "calls", "input_used", "output_used"]);
    let keep = i64::try_from(limits::AI_ORDERS_KEEP.as_secs())?;
    assert_eq!(purge(&app, at(keep)?).await?, 0);
    assert_eq!(purge(&app, at(keep + 1)?).await?, 1);
    assert_eq!(purge(&app, at(keep + 3)?).await?, 1);
    Ok(())
}
