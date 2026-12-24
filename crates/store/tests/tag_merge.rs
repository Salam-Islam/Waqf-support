//! P2-T26a : modification et fusion d'étiquettes (F-COLLAB-3, D6). Données inventées.

use domain::authz::{CanManageTags, can_manage_tags};
use domain::role::Role;
use domain::tag::{TagColor, TagDescription, TagLabels, TagSlug};
use domain::{AgentId, TagId, Timestamp};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::tags::{self, TagCatalogueError};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const NOW: i64 = 1_796_205_600_000_000;

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

async fn admin(pool: &PgPool) -> R<CanManageTags> {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'a@example.org', 'Admin', 'admin')",
    )
    .bind(AGENT)
    .execute(pool)
    .await?;
    Ok(can_manage_tags(&testkit::active_principal(AgentId::parse(AGENT)?, Role::Admin)?)?)
}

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

async fn tag(pool: &PgPool, admin: &CanManageTags, slug: &str) -> R<TagId> {
    let labels = TagLabels::parse(slug, slug, slug)?;
    let color = TagColor::parse("#2e7d32")?;
    Ok(tags::create(&mut *pool.acquire().await?, admin, &TagSlug::parse(slug)?, &labels, &color, now()?).await?)
}

async fn listed(pool: &PgPool, id: TagId) -> R<tags::CatalogueTag> {
    let all = tags::list(&mut *pool.acquire().await?).await?;
    Ok(all.into_iter().find(|t| t.id == id).ok_or("absente")?)
}

async fn text(pool: &PgPool, sql: &'static str) -> R<String> {
    Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
}

#[tokio::test]
async fn ac_p2_t26_update_keeps_slug_and_refuses_stale_or_archived() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = admin(&pool).await?;
    let id = tag(&pool, &admin, "ecran").await?;
    let app = app_pool(&pool).await?;
    let mut conn = app.acquire().await?;
    let labels = TagLabels::parse("Écran", "شاشة", "Screen")?;
    let color = TagColor::parse("#aabbcc")?;
    let description = TagDescription::parse("Pannes d'écran")?;
    tags::update(&mut conn, &admin, id, 1, &labels, &color, &description).await?;
    let read = listed(&pool, id).await?;
    assert_eq!((read.slug.as_str(), read.labels, read.color), ("ecran", labels.clone(), color.clone()));
    assert_eq!((read.description, read.version, read.merged_into), (description.clone(), 2, None));
    let audit =
        text(&pool, "SELECT action || ' ' || details::text FROM audit.audit_log ORDER BY seq DESC LIMIT 1").await?;
    assert_eq!(audit, "tag.updated {}");

    let stale = tags::update(&mut conn, &admin, id, 1, &labels, &color, &TagDescription::default()).await;
    assert!(matches!(stale, Err(TagCatalogueError::Stale)));
    assert_eq!(listed(&pool, id).await?.description, description, "rien n'est écrit");
    tags::archive(&mut conn, &admin, id, now()?).await?;
    let archived = tags::update(&mut conn, &admin, id, 2, &labels, &color, &description).await;
    assert!(matches!(archived, Err(TagCatalogueError::NotActive)));
    let unknown = TagId::parse("0190a8f0-0000-7000-8000-0000000000ff")?;
    let unknown = tags::update(&mut conn, &admin, unknown, 1, &labels, &color, &description).await;
    assert!(matches!(unknown, Err(TagCatalogueError::UnknownTag)));
    Ok(())
}
