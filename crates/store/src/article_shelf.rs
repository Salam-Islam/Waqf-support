//! Métadonnées et rangement du centre d'aide (P4-T1c, SPEC F-KB-3) : décrire un article, le dire toujours juste, changer
//! son adresse avant sa première publication, lister articles et collections, renommer et ordonner les collections. Mêmes
//! règles que `store::articles` : capacité, révision lue, audit dans la même transaction.

use domain::article::{ArticleError, ArticleSlug, ArticleState, ArticleTitle};
use domain::article_info::{AppRange, ArticleInfo};
use domain::audit::{AuditTarget, AuditValue};
use domain::authz::{CanEditHelpCenter, CanPublishHelpCenter};
use domain::{ArticleId, CollectionId, Locale, Timestamp, Version, limits};
use sqlx::{Connection, PgConnection};

use crate::articles::{
    ArticlesError, CREATE_LOCK, Link, instant, link, lock_at, record, stamp_reviewed, state, still_editor,
    still_publisher, stored_revision, titles_json, write_state,
};

/// Remplace les métadonnées (`article.described`) ; l'article redevient un brouillon, la version visible garde les siennes.
pub async fn describe(
    conn: &mut PgConnection,
    editor: &CanEditHelpCenter,
    (id, expected): (ArticleId, Version),
    info: &ArticleInfo,
    now: Timestamp,
) -> Result<Version, ArticlesError> {
    let mut tx = conn.begin().await?;
    still_editor(&mut tx, editor, now).await?;
    let locked = lock_at(&mut tx, id, expected).await?;
    let to = locked.state.revised().map_err(ArticlesError::Refused)?;
    sqlx::query(
        "UPDATE articles SET products = $2, platforms = $3, app_version_range = $4, authority = $5::kb_authority,
                valid_from = to_timestamp(0) + ($6 / 1000000) * interval '1 second' + ($6 % 1000000) * interval '1 microsecond',
                valid_until = to_timestamp(0) + ($7 / 1000000) * interval '1 second' + ($7 % 1000000) * interval '1 microsecond'
         WHERE id = $1::uuid",
    )
    .bind(id.as_uuid().to_string())
    .bind(info.products.as_slice())
    .bind(info.platforms.as_slice())
    .bind(info.app_range.as_ref().map(AppRange::to_string))
    .bind(info.authority.as_str())
    .bind(info.validity.from().map(|at| at.as_unix_micros()))
    .bind(info.validity.until().map(|at| at.as_unix_micros()))
    .execute(&mut *tx)
    .await?;
    let next = write_state(&mut tx, id, to, locked.revision, now).await?;
    record(&mut tx, editor.agent(), "article.described", Some(AuditTarget::new("article", id.as_uuid())), None).await?;
    tx.commit().await?;
    Ok(next)
}

/// Une personne a relu l'article en ligne et le dit toujours juste (`article.confirmed`). Seulement à l'état publié :
/// sinon la copie qu'elle lit n'est pas le texte en ligne. Seule la date change, pas la révision : une correction ou une
/// publication en cours chez une autre personne n'est pas refusée pour autant.
pub async fn confirm(
    conn: &mut PgConnection,
    editor: &CanEditHelpCenter,
    (id, expected): (ArticleId, Version),
    now: Timestamp,
) -> Result<(), ArticlesError> {
    let mut tx = conn.begin().await?;
    still_editor(&mut tx, editor, now).await?;
    let locked = lock_at(&mut tx, id, expected).await?;
    if !matches!(locked.state, ArticleState::Published { .. }) {
        return Err(ArticlesError::Refused(ArticleError::State));
    }
    stamp_reviewed(&mut tx, id, now).await?;
    record(&mut tx, editor.agent(), "article.confirmed", Some(AuditTarget::new("article", id.as_uuid())), None).await?;
    tx.commit().await?;
    Ok(())
}

/// Change l'adresse (collection et `slug`) d'un article jamais publié (`article.relocated`) ; `AddressFixed` ensuite. Une
/// traduction reste dans la collection de son original.
pub async fn relocate(
    conn: &mut PgConnection,
    editor: &CanEditHelpCenter,
    (id, expected): (ArticleId, Version),
    (collection, slug): (CollectionId, &ArticleSlug),
    now: Timestamp,
) -> Result<Version, ArticlesError> {
    let mut tx = conn.begin().await?;
    still_editor(&mut tx, editor, now).await?;
    let locked = lock_at(&mut tx, id, expected).await?;
    let to = locked.state.revised().map_err(ArticlesError::Refused)?;
    if locked.latest.is_some() {
        return Err(ArticlesError::AddressFixed);
    }
    let moved = sqlx::query(
        "UPDATE articles SET collection_id = $2::uuid, slug = $3
         WHERE id = $1::uuid AND (translation_group = id OR collection_id = $2::uuid)",
    )
    .bind(id.as_uuid().to_string())
    .bind(collection.as_uuid().to_string())
    .bind(slug.as_str())
    .execute(&mut *tx)
    .await?;
    if moved.rows_affected() == 0 {
        return Err(ArticlesError::AddressFixed);
    }
    let next = write_state(&mut tx, id, to, locked.revision, now).await?;
    record(&mut tx, editor.agent(), "article.relocated", Some(AuditTarget::new("article", id.as_uuid())), None).await?;
    tx.commit().await?;
    Ok(next)
}

/// Une ligne de la liste des articles, sans le texte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub id: ArticleId,
    pub collection: CollectionId,
    pub locale: Locale,
    pub slug: ArticleSlug,
    pub title: ArticleTitle,
    pub link: Link,
    pub state: ArticleState,
    pub revision: Version,
    pub last_reviewed_at: Option<Timestamp>,
}

/// Une ligne abîmée ne cache pas les autres : elle est comptée, à dire à l'écran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub articles: Vec<Listed>,
    pub unreadable: usize,
}

/// Identifiant, collection, groupe, langue, adresse, titre, source, texte source périmé, original visible, état, version
/// visible, révision, dernière relecture.
type ListRow =
    (String, String, String, String, String, String, Option<i64>, bool, bool, String, Option<i64>, i64, Option<i64>);

/// Tous les articles, archivés compris (au plus `ARTICLES_MAX`) : par collection dans leur ordre, puis par groupe,
/// l'original avant ses traductions.
pub async fn list(conn: &mut PgConnection) -> Result<Listing, ArticlesError> {
    let rows: Vec<ListRow> = sqlx::query_as(
        "SELECT a.id::text, a.collection_id::text, a.translation_group::text, a.locale, a.slug, a.title,
                a.source_version::bigint, CASE WHEN s.number <> o.number THEN (s.title, s.body_md) IS DISTINCT FROM (o.title, o.body_md) ELSE false END,
                g.live_version IS NOT NULL, a.status::text, a.live_version::bigint, a.revision,
                (extract(epoch FROM a.last_reviewed_at) * 1000000)::bigint
         FROM articles a
         JOIN kb_collections c ON c.id = a.collection_id
         JOIN articles g ON g.id = a.translation_group
         LEFT JOIN article_versions s ON s.article_id = a.translation_group AND s.number = a.source_version
         LEFT JOIN article_versions o ON o.article_id = s.article_id
              AND o.number = (SELECT max(number) FROM article_versions WHERE article_id = s.article_id)
         ORDER BY c.position, c.id, a.translation_group, a.original_id IS NULL, a.locale LIMIT $1",
    )
    .bind(i64::try_from(limits::ARTICLES_MAX).unwrap_or(i64::MAX))
    .fetch_all(conn)
    .await?;
    let total = rows.len();
    let articles: Vec<Listed> = rows.into_iter().filter_map(|row| listed(row).ok()).collect();
    Ok(Listing { unreadable: total - articles.len(), articles })
}

fn listed(row: ListRow) -> Result<Listed, ArticlesError> {
    let (id, collection, group, locale, slug, title, source, late, original_live, status, live, revision, seen) = row;
    let id = ArticleId::parse(&id)?;
    Ok(Listed {
        id,
        collection: CollectionId::parse(&collection)?,
        locale: Locale::parse(&locale).map_err(|_| ArticlesError::Corrupt)?,
        slug: ArticleSlug::parse(&slug).map_err(|_| ArticlesError::Corrupt)?,
        title: ArticleTitle::parse(&title).ok().filter(|t| t.as_str() == title).ok_or(ArticlesError::Corrupt)?,
        link: link((id, ArticleId::parse(&group)?), source, late, original_live)?,
        state: state(&status, live)?,
        revision: stored_revision(revision)?,
        last_reviewed_at: instant(seen)?,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collection {
    pub id: CollectionId,
    pub slug: ArticleSlug,
    /// Par code de langue.
    pub titles: Vec<(Locale, ArticleTitle)>,
    pub revision: Version,
}

/// Les collections dans leur ordre (au plus `KB_COLLECTIONS_MAX`) ; une seule illisible refuse tout.
pub async fn collections(conn: &mut PgConnection) -> Result<Vec<Collection>, ArticlesError> {
    stored_collections(conn).await?.into_iter().collect()
}

/// Les mêmes, sans celles qu'on ne sait pas lire : la liste montre le reste, et compte leurs articles comme illisibles.
pub async fn readable_collections(conn: &mut PgConnection) -> Result<Vec<Collection>, ArticlesError> {
    Ok(stored_collections(conn).await?.into_iter().filter_map(Result::ok).collect())
}

async fn stored_collections(conn: &mut PgConnection) -> Result<Vec<Result<Collection, ArticlesError>>, ArticlesError> {
    let rows: Vec<(String, String, String, i64)> = sqlx::query_as(
        "SELECT id::text, slug, titles::text, revision FROM kb_collections ORDER BY position, id LIMIT $1",
    )
    .bind(i64::try_from(limits::KB_COLLECTIONS_MAX).unwrap_or(i64::MAX))
    .fetch_all(conn)
    .await?;
    let collection = |(id, slug, titles, revision): (String, String, String, i64)| {
        let stored: std::collections::BTreeMap<String, String> =
            serde_json::from_str(&titles).map_err(|_| ArticlesError::Corrupt)?;
        let title = |(lang, title): (&String, &String)| Locale::parse(lang).ok().zip(ArticleTitle::parse(title).ok());
        Ok(Collection {
            id: CollectionId::parse(&id)?,
            slug: ArticleSlug::parse(&slug).map_err(|_| ArticlesError::Corrupt)?,
            titles: stored.iter().map(title).collect::<Option<_>>().ok_or(ArticlesError::Corrupt)?,
            revision: stored_revision(revision)?,
        })
    };
    Ok(rows.into_iter().map(collection).collect())
}

/// Remplace les titres d'une collection (`kb_collection.renamed`), visibles aussitôt : D14. Son adresse reste fixe.
pub async fn rename_collection(
    conn: &mut PgConnection,
    publisher: &CanPublishHelpCenter,
    (id, expected): (CollectionId, Version),
    titles: &[(Locale, ArticleTitle)],
    now: Timestamp,
) -> Result<Version, ArticlesError> {
    let titles = titles_json(titles)?;
    let next = expected.next().map_err(|_| ArticlesError::Conflict)?;
    let revision = |v: Version| i64::try_from(v.get()).map_err(|_| ArticlesError::Conflict);
    let mut tx = conn.begin().await?;
    still_publisher(&mut tx, publisher, now).await?;
    let known: Option<i32> = sqlx::query_scalar("SELECT 1 FROM kb_collections WHERE id = $1::uuid FOR UPDATE")
        .bind(id.as_uuid().to_string())
        .fetch_optional(&mut *tx)
        .await?;
    known.ok_or(ArticlesError::UnknownCollection)?;
    let done = sqlx::query(
        "UPDATE kb_collections SET titles = $2::jsonb, revision = $4 WHERE id = $1::uuid AND revision = $3",
    )
    .bind(id.as_uuid().to_string())
    .bind(titles)
    .bind(revision(expected)?)
    .bind(revision(next)?)
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() == 0 {
        return Err(ArticlesError::Conflict);
    }
    let target = Some(AuditTarget::new("kb_collection", id.as_uuid()));
    record(&mut tx, publisher.agent(), "kb_collection.renamed", target, None).await?;
    tx.commit().await?;
    Ok(next)
}

/// Passe les collections de l'ordre lu `seen` à `order` (`kb_collection.ordered`) : toutes, une fois chacune. `Conflict` si
/// l'ordre en base n'est plus celui qui a été lu (collection créée ou rangée depuis).
pub async fn order_collections(
    conn: &mut PgConnection,
    publisher: &CanPublishHelpCenter,
    (seen, order): (&[CollectionId], &[CollectionId]),
    now: Timestamp,
) -> Result<(), ArticlesError> {
    if order.len() > limits::KB_COLLECTIONS_MAX {
        return Err(ArticlesError::TooMany);
    }
    let mut tx = conn.begin().await?;
    still_publisher(&mut tx, publisher, now).await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(CREATE_LOCK).execute(&mut *tx).await?;
    let mut known: Vec<String> =
        sqlx::query_scalar("SELECT id::text FROM kb_collections ORDER BY position, id").fetch_all(&mut *tx).await?;
    let text = |ids: &[CollectionId]| ids.iter().map(|id| id.as_uuid().to_string()).collect::<Vec<_>>();
    if known != text(seen) {
        return Err(ArticlesError::Conflict);
    }
    let order = text(order);
    let mut given = order.clone();
    known.sort();
    given.sort();
    if known != given {
        return Err(ArticlesError::Conflict);
    }
    sqlx::query(
        "UPDATE kb_collections c SET position = o.n FROM unnest($1::uuid[]) WITH ORDINALITY AS o (id, n) WHERE c.id = o.id",
    )
    .bind(&order)
    .execute(&mut *tx)
    .await?;
    let count = ("count", AuditValue::Int(i64::try_from(order.len()).unwrap_or(i64::MAX)));
    record(&mut tx, publisher.agent(), "kb_collection.ordered", None, Some(count)).await?;
    tx.commit().await?;
    Ok(())
}
