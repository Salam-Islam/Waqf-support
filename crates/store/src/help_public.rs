//! Centre d'aide, vu par le public (P4-T2a, SPEC F-HC-1) : lecture seule de la version en ligne (`live_version`), pendant
//! sa période de validité. Un brouillon, un article dépublié, archivé, hors période ou inconnu donnent le même `None`.
//! Aucune colonne ne nomme un agent. La visibilité est relue à chaque appel, jamais gardée.

use std::collections::{BTreeMap, BTreeSet};

use domain::article::{ArticleSlug, ArticleText, ArticleTitle, ArticleVersion};
use domain::article_info::ArticleInfo;
use domain::{ArticleId, Locale, Timestamp, limits};
use sqlx::{PgConnection, Row};

use crate::articles::{ArticlesError, info, instant, number, text};

/// Une langue en ligne du même article.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Language {
    pub locale: Locale,
    pub slug: ArticleSlug,
    /// L'original du groupe, et non une traduction.
    pub original: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicArticle {
    pub id: ArticleId,
    pub version: ArticleVersion,
    pub text: ArticleText,
    pub info: ArticleInfo,
    /// Quand cette version a été publiée.
    pub updated_at: Timestamp,
    /// Traduction dont l'original a, depuis, un autre texte publié.
    pub late: bool,
    /// Titre de la collection, dans la langue de l'article si elle en a un.
    pub collection: (Locale, ArticleTitle),
    /// Les langues en ligne, celle-ci comprise : l'original d'abord, puis par code.
    pub languages: Vec<Language>,
}

/// L'article en ligne à l'adresse `/{locale}/{collection}/{slug}`, à l'instant `now`.
pub async fn article(
    conn: &mut PgConnection,
    locale: Locale,
    (collection, slug): (&ArticleSlug, &ArticleSlug),
    now: Timestamp,
) -> Result<Option<PublicArticle>, ArticlesError> {
    // Les textes ne sont comparés que si la version traduite n'est plus la dernière.
    let row = sqlx::query(
        "WITH live AS (
           SELECT a.id, a.locale, a.slug, a.collection_id, a.translation_group, v.number, v.title, v.body_md,
                  v.source_version, v.products, v.platforms, v.app_version_range, v.authority, v.valid_from,
                  v.valid_until, v.created_at
           FROM articles a JOIN article_versions v ON v.article_id = a.id AND v.number = a.live_version
           WHERE a.translation_group = (SELECT translation_group FROM articles WHERE locale = $1 AND slug = $2)
             AND (v.valid_from IS NULL OR v.valid_from <= 'epoch'::timestamptz + $4 * interval '1 microsecond')
             AND (v.valid_until IS NULL OR v.valid_until > 'epoch'::timestamptz + $4 * interval '1 microsecond'))
         SELECT a.id::text, a.number::bigint, a.title, a.body_md, a.products, a.platforms, a.app_version_range,
                a.authority::text, (extract(epoch FROM a.valid_from) * 1000000)::bigint AS valid_from_us,
                (extract(epoch FROM a.valid_until) * 1000000)::bigint AS valid_until_us,
                (extract(epoch FROM a.created_at) * 1000000)::bigint AS created_us, c.titles::text,
                CASE WHEN s.number <> o.number THEN (s.title, s.body_md) IS DISTINCT FROM (o.title, o.body_md)
                     ELSE false END AS late,
                ARRAY(SELECT l.locale FROM live l ORDER BY l.id <> l.translation_group, l.locale) AS locales,
                ARRAY(SELECT l.slug FROM live l ORDER BY l.id <> l.translation_group, l.locale) AS slugs,
                EXISTS (SELECT 1 FROM live l WHERE l.id = l.translation_group) AS original_live
         FROM live a JOIN kb_collections c ON c.id = a.collection_id
         LEFT JOIN article_versions s ON s.article_id = a.translation_group AND s.number = a.source_version
         LEFT JOIN article_versions o ON o.article_id = s.article_id
              AND o.number = (SELECT max(number) FROM article_versions WHERE article_id = s.article_id)
         WHERE a.locale = $1 AND a.slug = $2 AND c.slug = $3",
    )
    .bind(locale.as_str())
    .bind(slug.as_str())
    .bind(collection.as_str())
    .bind(now.as_unix_micros())
    .fetch_optional(conn)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let (locales, slugs): (Vec<String>, Vec<String>) = (row.try_get("locales")?, row.try_get("slugs")?);
    let original_live: bool = row.try_get("original_live")?;
    let language = |(at, (code, slug)): (usize, (&String, &String))| {
        Some(Language {
            locale: Locale::parse(code).ok()?,
            slug: ArticleSlug::parse(slug).ok()?,
            original: original_live && at == 0,
        })
    };
    let languages = locales.iter().zip(&slugs).enumerate().map(language).collect::<Option<_>>();
    Ok(Some(PublicArticle {
        id: ArticleId::parse(row.try_get("id")?)?,
        version: number(row.try_get("number")?)?.ok_or(ArticlesError::Corrupt)?,
        text: text(row.try_get("title")?, row.try_get("body_md")?)?,
        info: info(&row)?,
        updated_at: instant(row.try_get("created_us")?)?.ok_or(ArticlesError::Corrupt)?,
        late: row.try_get("late")?,
        collection: title_in(row.try_get("titles")?, locale).ok_or(ArticlesError::Corrupt)?,
        languages: languages.ok_or(ArticlesError::Corrupt)?,
    }))
}

/// Une collection et ses articles en ligne dans une langue, dans l'ordre de l'outil.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shelf {
    pub slug: ArticleSlug,
    pub title: (Locale, ArticleTitle),
    pub articles: Vec<(ArticleSlug, ArticleTitle)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shelves {
    /// Seulement les collections qui ont un article en ligne dans la langue demandée.
    pub shelves: Vec<Shelf>,
    /// Les langues qui ont au moins un article en ligne ici, par code.
    pub languages: BTreeSet<Locale>,
}

/// Langue, adresse et titres de la collection, adresse de l'article, son titre s'il est dans la langue demandée.
type ShelfRow = (String, String, String, String, Option<String>);

/// Les articles en ligne en `locale`, par collection ; une seule si `collection` est donnée.
pub async fn list(
    conn: &mut PgConnection,
    locale: Locale,
    collection: Option<&ArticleSlug>,
    now: Timestamp,
) -> Result<Shelves, ArticlesError> {
    let rows: Vec<ShelfRow> = sqlx::query_as(
        "SELECT a.locale, c.slug, c.titles::text, a.slug, CASE WHEN a.locale = $1 THEN v.title END
         FROM articles a JOIN article_versions v ON v.article_id = a.id AND v.number = a.live_version
         JOIN kb_collections c ON c.id = a.collection_id
         WHERE ($2::text IS NULL OR c.slug = $2)
           AND (v.valid_from IS NULL OR v.valid_from <= 'epoch'::timestamptz + $3 * interval '1 microsecond')
           AND (v.valid_until IS NULL OR v.valid_until > 'epoch'::timestamptz + $3 * interval '1 microsecond')
         ORDER BY c.position, c.id, a.translation_group, a.locale LIMIT $4",
    )
    .bind(locale.as_str())
    .bind(collection.map(ArticleSlug::as_str))
    .bind(now.as_unix_micros())
    .bind(i64::try_from(limits::ARTICLES_MAX).unwrap_or(i64::MAX))
    .fetch_all(conn)
    .await?;
    let mut found = Shelves { shelves: Vec::new(), languages: BTreeSet::new() };
    for (lang, shelf, titles, slug, title) in &rows {
        found.languages.insert(Locale::parse(lang).map_err(|_| ArticlesError::Corrupt)?);
        let Some(title) = title else { continue };
        let parsed = |slug: &str| ArticleSlug::parse(slug).map_err(|_| ArticlesError::Corrupt);
        let line = (parsed(slug)?, ArticleTitle::parse(title).map_err(|_| ArticlesError::Corrupt)?);
        match found.shelves.last_mut().filter(|last| last.slug.as_str() == shelf) {
            Some(last) => last.articles.push(line),
            None => found.shelves.push(Shelf {
                slug: parsed(shelf)?,
                title: title_in(titles, locale).ok_or(ArticlesError::Corrupt)?,
                articles: vec![line],
            }),
        }
    }
    Ok(found)
}

/// Le titre d'une collection dans cette langue ; à défaut en anglais, en français, puis dans la première langue écrite.
fn title_in(titles: &str, wanted: Locale) -> Option<(Locale, ArticleTitle)> {
    let titles: BTreeMap<String, String> = serde_json::from_str(titles).ok()?;
    let known = [wanted.as_str(), "en", "fr"].into_iter().find_map(|code| titles.get_key_value(code));
    let (code, title) = known.or_else(|| titles.first_key_value())?;
    Locale::parse(code).ok().zip(ArticleTitle::parse(title).ok())
}
