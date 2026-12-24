//! P2-T13a : export complet de portabilité (SPEC F-GDPR-3). Aucune table oubliée.

use std::collections::BTreeSet;

use store::full_export::{LEFT_OUT, TABLES};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Toute table de la base est exportée, ou laissée de côté avec une raison ; jamais les deux.
#[tokio::test]
async fn ac_p2_t13_every_table_is_exported_or_left_out_with_a_reason() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let found: Vec<String> = sqlx::query_scalar(
        "SELECT c.relname::text FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
          WHERE c.relkind IN ('r', 'p') AND n.nspname = 'public' AND c.relname <> '_sqlx_migrations'",
    )
    .fetch_all(&pool)
    .await?;
    let found: BTreeSet<&str> = found.iter().map(String::as_str).collect();
    let exported: BTreeSet<&str> = TABLES.iter().map(|table| table.name).collect();
    let left: BTreeSet<&str> = LEFT_OUT.iter().map(|(name, _)| *name).collect();
    assert_eq!(exported.intersection(&left).count(), 0);
    assert_eq!(found, exported.union(&left).copied().collect::<BTreeSet<_>>());
    assert!(LEFT_OUT.iter().all(|(_, reason)| !reason.is_empty()));
    Ok(())
}
