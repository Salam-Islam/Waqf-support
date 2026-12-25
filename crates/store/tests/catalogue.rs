//! P2-T33 : catalogue des produits, plateformes et thèmes. Données inventées.

use domain::authz::{CanChangeSettings, can_change_settings};
use domain::catalogue::{CatalogueCode, CatalogueKind, CataloguePosition, labels};
use domain::role::Role;
use domain::{AgentId, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::catalogue::{self, CatalogueStoreError};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn admin(pool: &PgPool) -> R<CanChangeSettings> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role)
         VALUES ('admin@example.org', 'Admin', 'admin'::agent_role) RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    Ok(can_change_settings(&testkit::active_principal(AgentId::parse(&id)?, Role::Admin)?)?)
}

/// Comme en production : les droits du rôle `app_rw`.
async fn app_pool(pool: &PgPool) -> R<PgPool> {
    let options = (*pool.connect_options()).clone();
    Ok(PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app_rw").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await?)
}

async fn audits(pool: &PgPool, action: &str) -> R<i64> {
    Ok(sqlx::query_scalar("SELECT count(*) FROM audit.audit_log WHERE action = $1")
        .bind(action)
        .fetch_one(pool)
        .await?)
}

#[sqlx::test(migrations = "./migrations")]
async fn ac_p2_t33_catalogue_starts_empty(pool: PgPool) -> R {
    let mut conn = app_pool(&pool).await?.acquire().await?;
    assert_eq!(catalogue::list(&mut conn).await?, vec![]);
    Ok(())
}

#[sqlx::test(migrations = "./migrations")]
async fn ac_p2_t33_retired_code_stays_readable(pool: PgPool) -> R {
    let admin = admin(&pool).await?;
    let mut conn = app_pool(&pool).await?.acquire().await?;
    let code = CatalogueCode::parse("tv")?;
    let first = CataloguePosition::new(1)?;
    let id = catalogue::add(&mut conn, &admin, CatalogueKind::Product, &code, &labels("Télé", "تلفاز", "TV")?, first)
        .await?;
    catalogue::set_retired(&mut conn, &admin, id, true).await?;
    catalogue::set_retired(&mut conn, &admin, id, true).await?;
    let listed = catalogue::list(&mut conn).await?;
    assert_eq!(listed.iter().map(|i| (i.code.as_str(), i.retired)).collect::<Vec<_>>(), vec![("tv", true)]);
    // Retiré, le code reste pris : il ne peut pas désigner autre chose.
    let again = catalogue::add(&mut conn, &admin, CatalogueKind::Product, &code, &labels("a", "b", "c")?, first).await;
    assert!(matches!(again, Err(CatalogueStoreError::CodeTaken)));
    // Le même code sert une autre sorte.
    catalogue::add(&mut conn, &admin, CatalogueKind::Theme, &code, &labels("a", "b", "c")?, first).await?;
    catalogue::update(&mut conn, &admin, id, &labels("Écran", "شاشة", "Screen")?, CataloguePosition::new(2)?, 1)
        .await?;
    let stale = catalogue::update(&mut conn, &admin, id, &labels("x", "y", "z")?, first, 1).await;
    assert!(matches!(stale, Err(CatalogueStoreError::Stale)));
    catalogue::set_retired(&mut conn, &admin, id, false).await?;
    let ranks: Vec<u16> = catalogue::list(&mut conn).await?.iter().map(|i| i.position.get()).collect();
    assert_eq!(ranks, vec![2, 1]);
    assert_eq!(audits(&pool, "catalogue.added").await?, 2);
    assert_eq!(audits(&pool, "catalogue.retired").await?, 1);
    assert_eq!(audits(&pool, "catalogue.updated").await?, 1);
    assert_eq!(audits(&pool, "catalogue.restored").await?, 1);
    Ok(())
}

#[sqlx::test(migrations = "./migrations")]
async fn ac_p2_t33_catalogue_is_bounded_per_kind(pool: PgPool) -> R {
    let admin = admin(&pool).await?;
    let mut conn = app_pool(&pool).await?.acquire().await?;
    let (names, rank) = (labels("a", "b", "c")?, CataloguePosition::new(0)?);
    for n in 0..limits::CATALOGUE_ITEMS_MAX {
        let code = CatalogueCode::parse(&format!("p{n}"))?;
        catalogue::add(&mut conn, &admin, CatalogueKind::Platform, &code, &names, rank).await?;
    }
    let code = CatalogueCode::parse("un-de-trop")?;
    let full = catalogue::add(&mut conn, &admin, CatalogueKind::Platform, &code, &names, rank).await;
    assert!(matches!(full, Err(CatalogueStoreError::Full)));
    Ok(())
}
