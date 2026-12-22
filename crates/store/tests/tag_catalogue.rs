//! P1-T11b1b : gestion du catalogue de tags par `CanManageTags` (D6), auditée dans la même transaction (F-COLLAB-3).

use domain::authz::{CanManageTags, can_manage_tags};
use domain::role::Role;
use domain::tag::{TagColor, TagLabels, TagSlug};
use domain::{AgentId, TagId, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::tags::{self, CatalogueChange, TagCatalogueError, TagState};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const NOW: i64 = 1_796_205_600_000_000;

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

/// Un admin (inséré hors du rôle de l'application) et sa capacité.
async fn admin(pool: &PgPool) -> R<CanManageTags> {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'a@example.org', 'Admin', 'admin')",
    )
    .bind(AGENT)
    .execute(pool)
    .await?;
    Ok(can_manage_tags(&testkit::active_principal(AgentId::parse(AGENT)?, Role::Admin)?)?)
}

fn labels() -> R<TagLabels> {
    Ok(TagLabels::parse("Urgent", "عاجل", "Urgent")?)
}

fn color() -> R<TagColor> {
    Ok(TagColor::parse("#2e7d32")?)
}

async fn count(pool: &PgPool, sql: &'static str) -> R<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
}

/// Dernière ligne d'audit : action, acteur, cible, détails.
async fn last_audit(pool: &PgPool) -> R<(String, String, Option<String>, String)> {
    Ok(sqlx::query_as(
        "SELECT action, actor_id::text, target, details::text FROM audit.audit_log ORDER BY seq DESC LIMIT 1",
    )
    .fetch_one(pool)
    .await?)
}

async fn audit_count(pool: &PgPool) -> R<i64> {
    count(pool, "SELECT count(*) FROM audit.audit_log WHERE action LIKE 'tag.%'").await
}

async fn create_tag(pool: &PgPool, admin: &CanManageTags, slug: &str) -> R<TagId> {
    let mut conn = pool.acquire().await?;
    Ok(tags::create(&mut conn, admin, &TagSlug::parse(slug)?, &labels()?, &color()?, now()?).await?)
}

#[tokio::test]
async fn ac_p1_t11_catalogue_create_audited() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = admin(&pool).await?;
    let id = create_tag(&pool, &admin, "urgent").await?;
    let (slug, label, color, state): (String, String, String, bool) =
        sqlx::query_as("SELECT slug, label::text, color, archived_at IS NULL FROM tags WHERE id = $1::uuid")
            .bind(id.as_uuid().to_string())
            .fetch_one(&pool)
            .await?;
    assert_eq!((slug.as_str(), color.as_str(), state), ("urgent", "#2e7d32", true));
    assert!(label.contains("Urgent"));
    let (action, actor, target, details) = last_audit(&pool).await?;
    assert_eq!(action, "tag.created");
    assert_eq!(actor, AGENT);
    assert_eq!(target, Some(format!("tag:{}", id.as_uuid())));
    assert_eq!(details, "{}");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_catalogue_slug_taken() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = admin(&pool).await?;
    create_tag(&pool, &admin, "urgent").await?;
    let before = audit_count(&pool).await?;
    let mut conn = pool.acquire().await?;
    let second = tags::create(&mut conn, &admin, &TagSlug::parse("urgent")?, &labels()?, &color()?, now()?).await;
    assert!(matches!(second, Err(TagCatalogueError::SlugTaken)));
    drop(conn);
    assert_eq!(count(&pool, "SELECT count(*) FROM tags").await?, 1);
    assert_eq!(audit_count(&pool).await?, before);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_catalogue_full_at_limit() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = admin(&pool).await?;
    sqlx::query(
        "INSERT INTO tags (slug, label, color)
         SELECT 'fill-' || n, '{\"fr\":\"x\",\"ar\":\"x\",\"en\":\"x\"}'::jsonb, '#2e7d32' FROM generate_series(1, $1::int) n",
    )
    .bind(i32::try_from(limits::TAG_CATALOGUE_MAX)? - 1)
    .execute(&pool)
    .await?;
    let mut conn = pool.acquire().await?;
    // Le dernier tag permis passe : le plafond est bien 500, pas 499.
    tags::create(&mut conn, &admin, &TagSlug::parse("last-one")?, &labels()?, &color()?, now()?).await?;
    let refused = tags::create(&mut conn, &admin, &TagSlug::parse("one-more")?, &labels()?, &color()?, now()?).await;
    assert!(matches!(refused, Err(TagCatalogueError::CatalogueFull)));
    drop(conn);
    assert_eq!(count(&pool, "SELECT count(*) FROM tags").await?, i64::try_from(limits::TAG_CATALOGUE_MAX)?);
    assert_eq!(audit_count(&pool).await?, 1, "seule la création acceptée est journalisée");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_catalogue_archive_restore_audited() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = admin(&pool).await?;
    let id = create_tag(&pool, &admin, "urgent").await?;
    let mut conn = pool.acquire().await?;
    assert_eq!(tags::archive(&mut conn, &admin, id, now()?).await?, CatalogueChange::Changed);
    let archived: bool = sqlx::query_scalar("SELECT archived_at IS NOT NULL FROM tags WHERE id = $1::uuid")
        .bind(id.as_uuid().to_string())
        .fetch_one(&pool)
        .await?;
    assert!(archived);
    let (action, actor, target, details) = last_audit(&pool).await?;
    assert_eq!((action.as_str(), actor.as_str(), details.as_str()), ("tag.archived", AGENT, "{}"));
    assert_eq!(target, Some(format!("tag:{}", id.as_uuid())));
    assert_eq!(tags::restore(&mut conn, &admin, id, now()?).await?, CatalogueChange::Changed);
    let archived: bool = sqlx::query_scalar("SELECT archived_at IS NOT NULL FROM tags WHERE id = $1::uuid")
        .bind(id.as_uuid().to_string())
        .fetch_one(&pool)
        .await?;
    assert!(!archived);
    assert_eq!(last_audit(&pool).await?.0, "tag.restored");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_catalogue_same_state_no_audit() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = admin(&pool).await?;
    let id = create_tag(&pool, &admin, "urgent").await?;
    let mut conn = pool.acquire().await?;
    assert_eq!(tags::restore(&mut conn, &admin, id, now()?).await?, CatalogueChange::Unchanged);
    assert_eq!(tags::archive(&mut conn, &admin, id, now()?).await?, CatalogueChange::Changed);
    let after_archive = audit_count(&pool).await?;
    let stamp = "SELECT (extract(epoch FROM archived_at) * 1000000)::bigint FROM tags";
    let archived_at = count(&pool, stamp).await?;
    let later = Timestamp::from_unix_micros(NOW + 1_000_000)?;
    assert_eq!(tags::archive(&mut conn, &admin, id, later).await?, CatalogueChange::Unchanged);
    assert_eq!(count(&pool, stamp).await?, archived_at, "la date d'archivage ne bouge pas");
    assert_eq!(audit_count(&pool).await?, after_archive, "ni restauration à vide ni double archivage n'est journalisé");
    assert_eq!(after_archive, 2, "création et archivage seulement");
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_catalogue_audit_failure_rolls_back() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    // Le verrou de la chaîne d'audit est tenu ailleurs : l'audit échoue après son délai, et le tag n'est pas écrit.
    let admin = admin(&pool).await?;
    let mut holder = pool.begin().await?;
    sqlx::query("SELECT * FROM audit.chain_lock FOR UPDATE").execute(&mut *holder).await?;
    let mut conn = pool.acquire().await?;
    let refused = tags::create(&mut conn, &admin, &TagSlug::parse("urgent")?, &labels()?, &color()?, now()?).await;
    assert!(refused.is_err(), "sans ligne d'audit, pas de tag");
    drop(conn);
    holder.rollback().await?;
    assert_eq!(count(&pool, "SELECT count(*) FROM tags").await?, 0);
    assert_eq!(audit_count(&pool).await?, 0);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_catalogue_unknown_tag() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = admin(&pool).await?;
    let unknown = TagId::parse("0190a8f0-0000-7000-8000-0000000000ff")?;
    let mut conn = pool.acquire().await?;
    assert!(matches!(tags::archive(&mut conn, &admin, unknown, now()?).await, Err(TagCatalogueError::UnknownTag)));
    assert!(matches!(tags::restore(&mut conn, &admin, unknown, now()?).await, Err(TagCatalogueError::UnknownTag)));
    assert_eq!(audit_count(&pool).await?, 0);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_catalogue_list_sorted_with_state() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = admin(&pool).await?;
    let zebra = create_tag(&pool, &admin, "zebra").await?;
    let alpha = create_tag(&pool, &admin, "alpha").await?;
    let mut conn = pool.acquire().await?;
    tags::archive(&mut conn, &admin, zebra, now()?).await?;
    let all = tags::list(&mut conn).await?;
    let view: Vec<(TagId, &str, &TagState)> = all.iter().map(|t| (t.id, t.slug.as_str(), &t.state)).collect();
    assert_eq!(view, vec![(alpha, "alpha", &TagState::Active), (zebra, "zebra", &TagState::Archived)]);
    let first = all.first().ok_or("catalogue vide")?;
    assert_eq!((first.labels.ar(), first.color.as_str()), ("عاجل", "#2e7d32"));
    Ok(())
}

#[tokio::test]
async fn ac_p1_t11_catalogue_works_as_app_rw() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = admin(&pool).await?;
    let options = (*pool.connect_options()).clone();
    let app = PgPoolOptions::new()
        .max_connections(1)
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app_rw").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await?;
    let id = create_tag(&app, &admin, "urgent").await?;
    let mut conn = app.acquire().await?;
    assert_eq!(tags::archive(&mut conn, &admin, id, now()?).await?, CatalogueChange::Changed);
    assert_eq!(tags::restore(&mut conn, &admin, id, now()?).await?, CatalogueChange::Changed);
    assert_eq!(tags::list(&mut conn).await?.len(), 1);
    Ok(())
}
