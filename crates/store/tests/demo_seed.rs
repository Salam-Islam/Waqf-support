//! Jeu de démonstration (P1-T8, décision D6) : il refuse toute base autre que la base de dev `waqf`.

use sqlx::PgPool;

#[sqlx::test(migrations = "./migrations")]
async fn ac_p1_t8_demo_seed_refuses_other_database(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    let script = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../deploy/dev/demo-seed.sql"))?;
    let error = sqlx::raw_sql(sqlx::AssertSqlSafe(script)).execute(&pool).await.err().ok_or("script accepté")?;
    assert!(error.to_string().contains("base de dev"), "{error}");
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM conversations").fetch_one(&pool).await?;
    assert_eq!(count, 0);
    Ok(())
}
