//! P2-T13a : export complet de portabilité (SPEC F-GDPR-3). Aucune table oubliée.

use std::collections::BTreeSet;
use std::io::ErrorKind;

use domain::authz::can_export_everything;
use domain::{AgentId, Role, Timestamp};
use serde_json::Value;
use store::full_export::{FullExportError, LEFT_OUT, TABLES, write_database};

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

/// Les fichiers écrits portent toutes les lignes, avec leur nombre et leur empreinte dans le manifeste ; aucun secret.
#[tokio::test]
async fn ac_p2_t13_tables_written_with_counts_and_digests() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    let dir = std::env::temp_dir().join(format!("waqf-full-export-{}", std::process::id()));
    std::fs::create_dir(&dir)?;
    let owner = testkit::active_principal(AgentId::parse(testkit::erasure::ADMIN)?, Role::Owner)?;
    let cap = can_export_everything(&owner)?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let done = write_database(&mut conn, &cap, &dir, Timestamp::from_unix_micros(1_796_205_600_000_000)?).await?;
    let manifest: Value = serde_json::from_slice(&std::fs::read(dir.join("manifest.json"))?)?;
    assert_eq!(manifest["format"], "full-export-v1");
    assert_eq!(done.len(), TABLES.len());
    for (table, noted) in done.iter().zip(manifest["tables"].as_array().ok_or("tables")?) {
        let text = std::fs::read(dir.join(format!("{}.jsonl", table.table)))?;
        let lines = text.split(|byte| *byte == b'\n').filter(|line| !line.is_empty());
        let rows = lines.map(serde_json::from_slice::<Value>).collect::<Result<Vec<_>, _>>()?;
        assert_eq!(u64::try_from(rows.len())?, table.rows, "{}", table.table);
        assert_eq!(noted["rows"], table.rows);
        assert_eq!(noted["sha256"], store::blobs::sha256(&text).to_hex());
    }
    let messages = done.iter().find(|table| table.table == "messages").ok_or("messages")?;
    let expected: i64 = sqlx::query_scalar("SELECT count(*) FROM messages").fetch_one(&mut *conn).await?;
    assert!(expected > 0);
    assert_eq!(messages.rows, u64::try_from(expected)?);
    let mut expected: BTreeSet<String> = TABLES.iter().map(|table| format!("{}.jsonl", table.name)).collect();
    expected.insert("manifest.json".to_owned());
    let found = std::fs::read_dir(&dir)?.map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()));
    assert_eq!(found.collect::<std::io::Result<BTreeSet<_>>>()?, expected, "aucune table laissée de côté");
    let again = write_database(&mut conn, &cap, &dir, Timestamp::from_unix_micros(1)?).await;
    assert!(
        matches!(again, Err(FullExportError::Files(ErrorKind::AlreadyExists))),
        "jamais par-dessus un autre export"
    );
    Ok(std::fs::remove_dir_all(&dir)?)
}

/// D21 : ni un agent ni un administrateur n'exporte toutes les données.
#[test]
fn ac_p2_t13_full_export_is_owner_only() -> TestResult {
    let id = AgentId::parse(testkit::erasure::ADMIN)?;
    for role in [Role::Viewer, Role::Agent, Role::Admin] {
        assert!(can_export_everything(&testkit::active_principal(id, role)?).is_err(), "{role:?}");
    }
    assert!(can_export_everything(&testkit::active_principal(id, Role::Owner)?).is_ok());
    Ok(())
}
