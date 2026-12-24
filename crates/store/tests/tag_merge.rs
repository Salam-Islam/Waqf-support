//! P2-T26a : modification et fusion d'étiquettes (F-COLLAB-3, D6). Données inventées.

use domain::authz::{CanManageTags, can_manage_tags};
use domain::role::Role;
use domain::tag::{TagColor, TagDescription, TagLabels, TagSlug};
use domain::{AgentId, TagId, Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::tags::{self, MergeCounts, TagCatalogueError, TagState};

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

/// `n` demandes ouvertes portant les étiquettes données.
async fn requests(pool: &PgPool, n: i32, tags: &[TagId]) -> R<Vec<String>> {
    let ids: Vec<String> = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts SELECT FROM generate_series(1, $1) RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since)
         SELECT id, 'email', 'open', '2026-01-01' FROM c RETURNING id::text",
    )
    .bind(n)
    .fetch_all(pool)
    .await?;
    for tag in tags {
        sqlx::query(
            "INSERT INTO conversation_tags (conversation_id, tag_id) SELECT id, $2::uuid FROM unnest($1::uuid[]) id",
        )
        .bind(&ids)
        .bind(tag.as_uuid().to_string())
        .execute(pool)
        .await?;
    }
    Ok(ids)
}

async fn macro_with(pool: &PgPool, title: &str, tags: &[TagId]) -> R {
    let ids: Vec<String> = tags.iter().map(|t| t.as_uuid().to_string()).collect();
    sqlx::query(
        "INSERT INTO responses (title, scope, official, owner_id, source_lang, verified_at, created_at, action_tags)
         VALUES ($1, 'agents', false, $2::uuid, 'fr', now(), now(), $3::uuid[])",
    )
    .bind(title)
    .bind(AGENT)
    .bind(ids)
    .execute(pool)
    .await?;
    Ok(())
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

#[tokio::test]
async fn ac_p2_t26_merge_moves_requests_and_macros_without_duplicate_or_reordering() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = admin(&pool).await?;
    let (a, b, c) = (tag(&pool, &admin, "a").await?, tag(&pool, &admin, "b").await?, tag(&pool, &admin, "c").await?);
    let only_a = requests(&pool, 1, &[a]).await?;
    requests(&pool, 1, &[a, b]).await?;
    requests(&pool, 1, &[c]).await?;
    macro_with(&pool, "un", &[c, a]).await?;
    macro_with(&pool, "deux", &[a, b]).await?;
    let order =
        "SELECT string_agg(id::text || updated_at::text || status_since::text, ',' ORDER BY id) FROM conversations";
    let before = text(&pool, order).await?;
    sqlx::query("INSERT INTO routing_rules (name, position, tag_id) VALUES ('r', 1, $1::uuid)")
        .bind(a.as_uuid().to_string())
        .execute(&pool)
        .await?;
    let app = app_pool(&pool).await?;
    let mut conn = app.acquire().await?;
    assert_eq!(tags::merge_counts(&mut conn, a).await?, MergeCounts { conversations: 2, responses: 2 });
    let done = tags::merge(&mut conn, &admin, (a, 1), (b, 1), now()?).await?;
    assert_eq!(done, MergeCounts { conversations: 2, responses: 2 });
    assert_eq!(text(&pool, order).await?, before, "ni updated_at ni place dans la file");
    let held = text(
        &pool,
        "SELECT string_agg(g.slug || ':' || n::text, ' ' ORDER BY g.slug)
         FROM (SELECT tag_id, count(*) n FROM conversation_tags GROUP BY tag_id) t JOIN tags g ON g.id = t.tag_id",
    )
    .await?;
    assert_eq!(held, "b:2 c:1", "aucun doublon");
    let macros = text(
        &pool,
        "SELECT string_agg(r.title || '=' || (SELECT string_agg(g.slug, '+' ORDER BY x.n)
                 FROM unnest(r.action_tags) WITH ORDINALITY x(t, n) JOIN tags g ON g.id = x.t), ' ' ORDER BY r.title)
         FROM responses r",
    )
    .await?;
    assert_eq!(macros, "deux=b un=c+b");
    let rule = text(&pool, "SELECT g.slug FROM routing_rules r JOIN tags g ON g.id = r.tag_id").await?;
    assert_eq!(rule, "b", "la règle de répartition suit l'étiquette gardée (P1-T13e)");
    let events: Vec<(String, String)> = sqlx::query_as(
        "SELECT type, g.slug FROM conversation_events e JOIN tags g ON g.id = (e.payload->>'tag_id')::uuid
         WHERE e.conversation_id = $1::uuid ORDER BY e.id",
    )
    .bind(only_a.first().ok_or("vide")?)
    .fetch_all(&pool)
    .await?;
    assert_eq!(events, [("Untagged".to_owned(), "a".to_owned()), ("Tagged".to_owned(), "b".to_owned())]);
    assert_eq!(text(&pool, "SELECT count(*)::text FROM conversation_events WHERE type = 'Tagged'").await?, "1");
    let source = listed(&pool, a).await?;
    assert_eq!((source.state, source.merged_into, source.labels.fr()), (TagState::Archived, Some(b), "a"));
    let audit = text(
        &pool,
        "SELECT action || ' ' || target || ' ' || (details->>'into') FROM audit.audit_log ORDER BY seq DESC LIMIT 1",
    )
    .await?;
    assert_eq!(audit, format!("tag.merged tag:{} {}", a.as_uuid(), b.as_uuid()));
    // Définitif, et une fusion suivante redirige l'ancienne : un seul saut.
    let restored = tags::restore(&mut conn, &admin, a, now()?).await;
    assert!(matches!(restored, Err(TagCatalogueError::NotActive)));
    tags::merge(&mut conn, &admin, (b, 1), (c, 1), now()?).await?;
    assert_eq!(listed(&pool, a).await?.merged_into, Some(c));
    Ok(())
}

#[tokio::test]
async fn ac_p2_t26_merge_refusals_write_nothing() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = admin(&pool).await?;
    let (a, b, old) =
        (tag(&pool, &admin, "a").await?, tag(&pool, &admin, "b").await?, tag(&pool, &admin, "old").await?);
    requests(&pool, 1, &[a]).await?;
    let mut conn = pool.acquire().await?;
    tags::archive(&mut conn, &admin, old, now()?).await?;
    let same = tags::merge(&mut conn, &admin, (a, 1), (a, 1), now()?).await;
    assert!(matches!(same, Err(TagCatalogueError::SameTag)));
    let into_archived = tags::merge(&mut conn, &admin, (a, 1), (old, 1), now()?).await;
    assert!(matches!(into_archived, Err(TagCatalogueError::NotActive)));
    let from_archived = tags::merge(&mut conn, &admin, (old, 1), (b, 1), now()?).await;
    assert!(matches!(from_archived, Err(TagCatalogueError::NotActive)));
    for versions in [(2, 1), (1, 2)] {
        let stale = tags::merge(&mut conn, &admin, (a, versions.0), (b, versions.1), now()?).await;
        assert!(matches!(stale, Err(TagCatalogueError::Stale)), "{versions:?}");
    }
    let unknown = TagId::parse("0190a8f0-0000-7000-8000-0000000000ff")?;
    let unknown = tags::merge(&mut conn, &admin, (a, 1), (unknown, 1), now()?).await;
    assert!(matches!(unknown, Err(TagCatalogueError::UnknownTag)));
    assert_eq!(text(&pool, "SELECT count(*)::text FROM conversation_events").await?, "0");
    assert_eq!(listed(&pool, a).await?.state, TagState::Active);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t26_merge_bounded_by_the_transaction_limit() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = admin(&pool).await?;
    let (a, b) = (tag(&pool, &admin, "a").await?, tag(&pool, &admin, "b").await?);
    let max = i32::try_from(limits::TAG_MERGE_MAX_CONVERSATIONS)?;
    requests(&pool, max, &[a]).await?;
    let extra = requests(&pool, 1, &[a]).await?;
    let mut conn = pool.acquire().await?;
    let refused = tags::merge(&mut conn, &admin, (a, 1), (b, 1), now()?).await;
    assert!(matches!(refused, Err(TagCatalogueError::MergeTooLarge)));
    sqlx::query("DELETE FROM conversation_tags WHERE conversation_id = $1::uuid")
        .bind(extra.first().ok_or("vide")?)
        .execute(&pool)
        .await?;
    assert_eq!(tags::merge(&mut conn, &admin, (a, 1), (b, 1), now()?).await?.conversations, i64::from(max));
    Ok(())
}

/// Actions d'une réponse déjà en file : l'ancienne étiquette est lue comme la nouvelle, et son retrait antérieur par un
/// collègue la bloque toujours ; le retrait écrit par la fusion ne compte pas.
#[tokio::test]
async fn ac_p2_t26_merge_followed_by_queued_actions() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = admin(&pool).await?;
    let (a, b) = (tag(&pool, &admin, "a").await?, tag(&pool, &admin, "b").await?);
    let conversation = requests(&pool, 1, &[a]).await?.pop().ok_or("vide")?;
    let id = domain::ConversationId::parse(&conversation)?;
    let queued = domain::MessageId::parse("00000000-0000-7000-8000-000000000001")?;
    let mut conn = pool.acquire().await?;
    tags::merge(&mut conn, &admin, (a, 1), (b, 1), now()?).await?;
    assert!(!store::reply::untagged_since(&pool, id, &queued, b).await?);
    sqlx::query(
        "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
         VALUES ($1::uuid, 'Untagged', jsonb_build_object('tag_id', $2::text), 'system', now())",
    )
    .bind(&conversation)
    .bind(a.as_uuid().to_string())
    .execute(&pool)
    .await?;
    assert!(store::reply::untagged_since(&pool, id, &queued, b).await?);
    Ok(())
}
