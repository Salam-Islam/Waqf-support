//! P2-T24 : lecture du journal d'audit pour l'écran (droit D18). Données inventées.

use domain::AgentId;
use domain::authz::can_read_audit;
use domain::limits::AUDIT_PAGE_MAX;
use domain::role::Role;
use sqlx::PgPool;
use store::audit_read::{AuditFilter, actors, page};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ADA: &str = "0190a8f0-0000-7000-8000-00000000000a";
const ZOE: &str = "0190a8f0-0000-7000-8000-00000000000b";

async fn append(pool: &PgPool, lines: i32) -> R {
    sqlx::query(
        "SELECT audit.audit_append('system', NULL, 'tag.created', NULL, NULL, '{}'::jsonb) FROM generate_series(1, $1)",
    )
    .bind(lines)
    .execute(pool)
    .await?;
    Ok(())
}

/// Une page pleine n'annonce pas de suite ; une ligne de plus, si, et la suite ne répète rien.
#[tokio::test]
async fn ac_p2_t24_audit_pages_are_bounded_and_follow_each_other() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let cap = can_read_audit(&testkit::active_principal(AgentId::parse(ADA)?, Role::Admin)?)?;
    let full = usize::from(AUDIT_PAGE_MAX);
    append(&pool, i32::from(AUDIT_PAGE_MAX)).await?;
    let (rows, next) = page(&pool, &cap, &AuditFilter::default()).await?;
    assert_eq!((rows.len(), next), (full, None));

    append(&pool, 1).await?;
    let (rows, next) = page(&pool, &cap, &AuditFilter::default()).await?;
    let last = rows.last().ok_or("page vide")?.seq;
    assert_eq!((rows.len(), next), (full, Some(last)));
    assert!(rows.iter().is_sorted_by(|a, b| a.seq > b.seq), "les plus récentes d'abord");
    let (rest, end) = page(&pool, &cap, &AuditFilter { before: next, ..AuditFilter::default() }).await?;
    assert_eq!((rest.len(), end), (1, None));
    assert!(rest.iter().all(|row| row.seq < last && row.action == "tag.created" && row.actor_kind == "system"));
    Ok(())
}

#[tokio::test]
async fn ac_p2_t24_audit_actors_are_the_accounts_by_name() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let cap = can_read_audit(&testkit::active_principal(AgentId::parse(ADA)?, Role::Admin)?)?;
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role)
         VALUES ($1::uuid, 'z@example.org', 'Zoé', 'agent'), ($2::uuid, 'a@example.org', 'Ada', 'admin')",
    )
    .bind(ZOE)
    .bind(ADA)
    .execute(&pool)
    .await?;
    let expected = [(ADA.to_owned(), "Ada".to_owned()), (ZOE.to_owned(), "Zoé".to_owned())];
    assert_eq!(actors(&pool, &cap).await?, expected);
    Ok(())
}
