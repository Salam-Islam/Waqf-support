//! La base utilise le fournisseur de collation intégré de PostgreSQL 18 (ADR 0013), jamais celui de la glibc.

use sqlx::Row;

const HINT: &str = "base créée sans la collation intégrée : lancer `just db-reset` (ADR 0013)";

#[tokio::test]
async fn ac_p0_t5_database_uses_builtin_collation() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let db = sqlx::query(
        "SELECT datlocprovider::text AS provider, datlocale, pg_encoding_to_char(encoding) AS encoding
         FROM pg_database WHERE datname = current_database()",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(db.get::<String, _>("provider"), "b", "{HINT}");
    assert_eq!(db.get::<Option<String>, _>("datlocale").as_deref(), Some("PG_UNICODE_FAST"), "{HINT}");
    assert_eq!(db.get::<String, _>("encoding"), "UTF8", "{HINT}");

    // Tri par point de code : « B » (U+0042) avant « a » (U+0061), contrairement à un tri glibc pour l'humain.
    let codepoint_order: bool = sqlx::query_scalar("SELECT 'B' < 'a'").fetch_one(&pool).await?;
    assert!(codepoint_order, "{HINT}");
    Ok(())
}
