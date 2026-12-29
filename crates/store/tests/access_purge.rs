//! Audit du 22 déc. 2026 (C1) : la purge des traces d'accès compte les sessions et les invitations effacées. Ce qu'elle
//! garde, ses lots et sa tâche sont testés dans `jobs` (`access_purge`). Données inventées.

use domain::Timestamp;
use domain::service_settings::Kept;

#[tokio::test]
async fn ac_p2_t8b_access_purge_counts_both_kinds() -> Result<(), Box<dyn std::error::Error>> {
    let (pool, _db) = testkit::db::fresh().await?;
    let now = Timestamp::from_unix_micros(1_796_205_600_000_000)?; // 2 déc. 2026
    assert_eq!(store::access_purge::purge(&pool, Kept::default(), now).await?, 0, "rien à effacer");
    // Trois sessions finies (la dernière reste) et trois invitations expirées.
    sqlx::raw_sql(
        "INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'X', 'agent');
         INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at)
         SELECT sha256(n::text::bytea), a.id, t, t, t + interval '1 day'
         FROM agents a, generate_series(1, 3) AS n, LATERAL (SELECT '2026-01-01 00:00+00'::timestamptz + n * interval '1 hour' AS t);
         INSERT INTO agent_invitations (token_hash, email, role, created_by, expires_at)
         SELECT sha256(n::text::bytea), n || '@example.org', 'agent', a.id, '2026-01-03 00:00+00'
         FROM agents a, generate_series(1, 3) AS n;",
    )
    .execute(&pool)
    .await?;
    assert_eq!(store::access_purge::purge(&pool, Kept::default(), now).await?, 5, "deux sessions et trois invitations");
    assert_eq!(store::access_purge::purge(&pool, Kept::default(), now).await?, 0);
    Ok(())
}
