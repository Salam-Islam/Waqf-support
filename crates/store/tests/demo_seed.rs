//! Jeu de démonstration (P1-T8, décision D6) : il exige le réglage explicite `waqf.demo_seed=on` (le staging s'appelle
//! aussi `waqf`, le nom seul ne protège pas) et une base nommée `waqf`, et n'écrit rien quand il refuse.

use sqlx::{Connection, PgPool};

type R<T> = Result<T, Box<dyn std::error::Error>>;

/// Joue le script sur une seule connexion, après `setup` ; renvoie le message d'erreur et le nombre de conversations.
async fn run(pool: &PgPool, setup: &str) -> R<(String, i64)> {
    let script = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../deploy/dev/demo-seed.sql"))?;
    let mut conn = pool.acquire().await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(setup.to_owned())).execute(&mut *conn).await?;
    let mut tx = conn.begin().await?;
    let error = sqlx::raw_sql(sqlx::AssertSqlSafe(script)).execute(&mut *tx).await.err().ok_or("script accepté")?;
    tx.rollback().await?;
    let count = sqlx::query_scalar("SELECT count(*) FROM conversations").fetch_one(pool).await?;
    Ok((error.to_string(), count))
}

#[tokio::test]
async fn ac_p1_t8_demo_seed_refuses_without_explicit_flag() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    for setup in ["SELECT 1", "SET waqf.demo_seed = 'off'", "SET waqf.demo_seed = ''"] {
        let (error, count) = run(&pool, setup).await?;
        assert!(error.contains("waqf.demo_seed=on absent"), "{setup} : {error}");
        assert_eq!(count, 0);
    }
    Ok(())
}

#[tokio::test]
async fn ac_p1_t8_demo_seed_refuses_other_database() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (error, count) = run(&pool, "SET waqf.demo_seed = 'on'").await?;
    assert!(error.contains("base de dev"), "{error}");
    assert_eq!(count, 0);
    Ok(())
}
