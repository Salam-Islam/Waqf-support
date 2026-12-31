//! Centre d'aide, vu par le public (P4-T2a, SPEC F-HC-1) : lecture seule de la version en ligne (`live_version`), pendant
//! sa période de validité. Un brouillon, un article dépublié, archivé, hors période ou inconnu donnent le même `None`.
//! Aucune colonne ne nomme un agent. La visibilité est relue à chaque appel, jamais gardée.

use std::collections::{BTreeMap, BTreeSet};

use domain::article::{ArticleSlug, ArticleText, ArticleTitle, ArticleVersion};
use domain::article_info::ArticleInfo;
use domain::old_path::OldPath;
use domain::search::Words;
use domain::{ArticleId, Locale, Timestamp, limits};
use sqlx::{PgConnection, Row};

use crate::articles::{ArticlesError, info, instant, number, text};
use crate::search::contains_pattern;

/// Ouvre une lecture publique : lecture seule, chaque requête coupée après `limits::HELP_READ_TIMEOUT` (test
/// `ac_p4_t2b_slow_public_read_is_cut`). Le délai ne vaut que pour la transaction.
pub const BEGIN: &str = "BEGIN READ ONLY; SET LOCAL statement_timeout = '5s'";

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

/// L'adresse de l'article en ligne qui avait `old` pour adresse dans un ancien outil (P4-T3b).
pub async fn moved(conn: &mut PgConnection, old: &OldPath, now: Timestamp) -> Result<Option<String>, ArticlesError> {
    let found = sqlx::query_scalar(
        "SELECT '/' || a.locale || '/' || c.slug || '/' || a.slug
         FROM redirects r JOIN articles a ON a.id = r.article_id
         JOIN article_versions v ON v.article_id = a.id AND v.number = a.live_version
         JOIN kb_collections c ON c.id = a.collection_id
         WHERE r.from_path = $1
           AND (v.valid_from IS NULL OR v.valid_from <= 'epoch'::timestamptz + $2 * interval '1 microsecond')
           AND (v.valid_until IS NULL OR v.valid_until > 'epoch'::timestamptz + $2 * interval '1 microsecond')",
    )
    .bind(old.as_str())
    .bind(now.as_unix_micros())
    .fetch_optional(conn)
    .await?;
    Ok(found)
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
    /// Les langues qui ont au moins un article en ligne ici, par code ; aucune si `shelves` est vide.
    pub languages: BTreeSet<Locale>,
}

/// Adresse et titres de la collection, adresse et titre de l'article, langues en ligne ici.
type ShelfRow = (String, String, String, String, Vec<String>);

/// Les articles en ligne en `locale`, par collection ; une seule si `collection` est donnée.
pub async fn list(
    conn: &mut PgConnection,
    locale: Locale,
    collection: Option<&ArticleSlug>,
    now: Timestamp,
) -> Result<Shelves, ArticlesError> {
    let rows: Vec<ShelfRow> = sqlx::query_as(
        "WITH live AS (
           SELECT a.locale, a.translation_group, a.slug, v.title, c.slug AS shelf, c.titles, c.position, c.id AS shelf_id
           FROM articles a JOIN article_versions v ON v.article_id = a.id AND v.number = a.live_version
           JOIN kb_collections c ON c.id = a.collection_id
           WHERE ($2::text IS NULL OR c.slug = $2)
             AND (v.valid_from IS NULL OR v.valid_from <= 'epoch'::timestamptz + $3 * interval '1 microsecond')
             AND (v.valid_until IS NULL OR v.valid_until > 'epoch'::timestamptz + $3 * interval '1 microsecond'))
         SELECT shelf, titles::text, slug, title, ARRAY(SELECT DISTINCT locale FROM live)
         FROM live WHERE locale = $1 ORDER BY position, shelf_id, translation_group LIMIT $4",
    )
    .bind(locale.as_str())
    .bind(collection.map(ArticleSlug::as_str))
    .bind(now.as_unix_micros())
    .bind(i64::try_from(limits::ARTICLES_MAX).unwrap_or(i64::MAX))
    .fetch_all(conn)
    .await?;
    let mut found = Shelves { shelves: Vec::new(), languages: BTreeSet::new() };
    if let Some((.., languages)) = rows.first() {
        let parsed = languages.iter().map(|lang| Locale::parse(lang)).collect::<Result<_, _>>();
        found.languages = parsed.map_err(|_| ArticlesError::Corrupt)?;
    }
    for (shelf, titles, slug, title, _) in &rows {
        let line = (slug_of(slug)?, ArticleTitle::parse(title).map_err(|_| ArticlesError::Corrupt)?);
        match found.shelves.last_mut().filter(|last| last.slug.as_str() == shelf) {
            Some(last) => last.articles.push(line),
            None => found.shelves.push(Shelf {
                slug: slug_of(shelf)?,
                title: title_in(titles, locale).ok_or(ArticlesError::Corrupt)?,
                articles: vec![line],
            }),
        }
    }
    Ok(found)
}

/// Les langues qui ont au moins un article en ligne : celles dont l'accueil existe.
pub async fn languages(conn: &mut PgConnection, now: Timestamp) -> Result<BTreeSet<Locale>, ArticlesError> {
    let codes: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT a.locale FROM articles a JOIN article_versions v ON v.article_id = a.id AND v.number = a.live_version
         WHERE (v.valid_from IS NULL OR v.valid_from <= 'epoch'::timestamptz + $1 * interval '1 microsecond')
           AND (v.valid_until IS NULL OR v.valid_until > 'epoch'::timestamptz + $1 * interval '1 microsecond')",
    )
    .bind(now.as_unix_micros())
    .fetch_all(conn)
    .await?;
    codes.iter().map(|code| Locale::parse(code)).collect::<Result<_, _>>().map_err(|_| ArticlesError::Corrupt)
}

/// Le titre d'une collection dans cette langue ; à défaut en anglais, en français, puis dans la première langue écrite.
fn title_in(titles: &str, wanted: Locale) -> Option<(Locale, ArticleTitle)> {
    let titles: BTreeMap<String, String> = serde_json::from_str(titles).ok()?;
    let known = [wanted.as_str(), "en", "fr"].into_iter().find_map(|code| titles.get_key_value(code));
    let (code, title) = known.or_else(|| titles.first_key_value())?;
    Locale::parse(code).ok().zip(ArticleTitle::parse(title).ok())
}

/// Un article qui contient tous les mots cherchés.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub id: ArticleId,
    pub locale: Locale,
    pub collection: ArticleSlug,
    pub slug: ArticleSlug,
    pub text: ArticleText,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answers {
    pub found: Vec<Found>,
    /// D'autres articles vont aussi, au-delà de `HELP_SEARCH_RESULTS_MAX`.
    pub more: bool,
}

/// Les articles en ligne en `locale` dont le titre et le texte contiennent tous les mots (aucun sans mot) : le titre qui
/// les a tous d'abord, puis l'ordre de l'outil. `None` : aucun article en ligne dans cette langue.
/// Les textes sont normalisés à chaque recherche (0,1 à 0,17 s pour 300 articles de 4 à 6 Kio, 25 à 35 ms avec une
/// colonne calculée) : une colonne viendra si le centre d'aide dépasse ce volume.
pub async fn search(
    conn: &mut PgConnection,
    locale: Locale,
    words: Option<&Words>,
    now: Timestamp,
) -> Result<Option<Answers>, ArticlesError> {
    let max = limits::HELP_SEARCH_RESULTS_MAX;
    let Some(mut found) = matching(conn, Some(locale), words, now, max.saturating_add(1)).await? else {
        return Ok(None);
    };
    let more = found.len() > max;
    found.truncate(max);
    Ok(Some(Answers { found, more }))
}

/// Pour un agent (P2-T29a) : les articles en ligne qui contiennent tous les mots, dans toutes les langues ou dans
/// `locale` seule, au plus `AGENT_SEARCH_ARTICLES_MAX`, dans le même ordre que `search`.
pub async fn search_all(
    conn: &mut PgConnection,
    locale: Option<Locale>,
    words: &Words,
    now: Timestamp,
) -> Result<Vec<Found>, ArticlesError> {
    let found = matching(conn, locale, Some(words), now, limits::AGENT_SEARCH_ARTICLES_MAX).await?;
    Ok(found.unwrap_or_default())
}

/// `None` : aucun article en ligne (dans `locale`, si donnée).
async fn matching(
    conn: &mut PgConnection,
    locale: Option<Locale>,
    words: Option<&Words>,
    now: Timestamp,
    max: usize,
) -> Result<Option<Vec<Found>>, ArticlesError> {
    let patterns = words.map(|words| words.as_slice().iter().map(|w| contains_pattern(w)).collect::<Vec<_>>());
    // Le retour à la ligne empêche un mot à cheval sur le titre et le texte ; sans mot, `$2` est nul et aucun texte n'est
    // normalisé.
    let rows: Vec<(String, String, String, String, String, String)> = sqlx::query_as(
        "WITH live AS (
           SELECT c.slug AS shelf, c.position, c.id AS shelf_id, a.translation_group, a.slug, v.title, v.body_md,
                  a.locale, a.id::text AS id
           FROM articles a JOIN article_versions v ON v.article_id = a.id AND v.number = a.live_version
           JOIN kb_collections c ON c.id = a.collection_id
           WHERE ($1::text IS NULL OR a.locale = $1)
             AND (v.valid_from IS NULL OR v.valid_from <= 'epoch'::timestamptz + $3 * interval '1 microsecond')
             AND (v.valid_until IS NULL OR v.valid_until > 'epoch'::timestamptz + $3 * interval '1 microsecond')),
         hit AS (
           SELECT *, search_normalize(title) LIKE ALL ($2::text[]) AS titled FROM live
           WHERE $2::text[] IS NOT NULL AND search_normalize(title || E'\\n' || body_md) LIKE ALL ($2::text[])
           ORDER BY titled DESC, position, shelf_id, translation_group, locale LIMIT $4)
         SELECT coalesce(h.shelf, ''), coalesce(h.slug, ''), coalesce(h.title, ''), coalesce(h.body_md, ''),
                coalesce(h.locale, ''), coalesce(h.id, '')
         FROM (SELECT 1 FROM live LIMIT 1) one LEFT JOIN hit h ON true
         ORDER BY h.titled DESC, h.position, h.shelf_id, h.translation_group, h.locale",
    )
    .bind(locale.map(|locale| locale.as_str().to_owned()))
    .bind(patterns)
    .bind(now.as_unix_micros())
    .bind(i64::try_from(max).unwrap_or(i64::MAX))
    .fetch_all(conn)
    .await?;
    if rows.is_empty() {
        return Ok(None);
    }
    let mut found = Vec::new();
    // Rien trouvé : une seule ligne, vide.
    for (shelf, slug, title, body, locale, id) in rows.iter().filter(|(shelf, ..)| !shelf.is_empty()) {
        found.push(Found {
            id: ArticleId::parse(id)?,
            locale: Locale::parse(locale).map_err(|_| ArticlesError::Corrupt)?,
            collection: slug_of(shelf)?,
            slug: slug_of(slug)?,
            text: text(title, body)?,
        });
    }
    Ok(Some(found))
}

/// Les pages en ligne en `locale` de ces articles, chacun nommé par son original, pour les cartes du bot (P5-T15g). Un article
/// sans page à montrer manque ; une page abîmée est une erreur à elle seule.
pub async fn cards(
    conn: &mut PgConnection,
    locale: Locale,
    originals: &BTreeSet<ArticleId>,
    now: Timestamp,
) -> Result<Vec<(ArticleId, Result<Found, ArticlesError>)>, ArticlesError> {
    let originals: Vec<String> = originals.iter().map(|id| id.as_uuid().to_string()).collect();
    let rows: Vec<(String, String, String, String, String, String)> = sqlx::query_as(
        "SELECT a.translation_group::text, a.id::text, c.slug, a.slug, v.title, v.body_md
         FROM articles a JOIN article_versions v ON v.article_id = a.id AND v.number = a.live_version
         JOIN kb_collections c ON c.id = a.collection_id
         WHERE a.translation_group = ANY($1::uuid[]) AND a.locale = $2
           AND (v.valid_from IS NULL OR v.valid_from <= 'epoch'::timestamptz + $3 * interval '1 microsecond')
           AND (v.valid_until IS NULL OR v.valid_until > 'epoch'::timestamptz + $3 * interval '1 microsecond')",
    )
    .bind(originals)
    .bind(locale.as_str())
    .bind(now.as_unix_micros())
    .fetch_all(conn)
    .await?;
    let mut cards = Vec::new();
    for (original, id, shelf, slug, title, body) in &rows {
        let (original, id) = (ArticleId::parse(original)?, ArticleId::parse(id)?);
        let read =
            || Ok(Found { id, locale, collection: slug_of(shelf)?, slug: slug_of(slug)?, text: text(title, body)? });
        cards.push((original, read()));
    }
    Ok(cards)
}

/// Un article en ligne dans une langue au moins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Topic {
    pub collection: ArticleSlug,
    /// Ses pages et la date de leur version : l'original d'abord, puis par code.
    pub pages: Vec<(Language, Timestamp)>,
}

/// Groupe, adresse de la collection, langue, adresse, original ou non, date de la version.
type PageRow = (String, String, String, String, bool, i64);

/// Toutes les pages d'articles en ligne, pour `sitemap.xml`.
pub async fn sitemap(conn: &mut PgConnection, now: Timestamp) -> Result<Vec<Topic>, ArticlesError> {
    let rows: Vec<PageRow> = sqlx::query_as(
        "SELECT a.translation_group::text, c.slug, a.locale, a.slug, a.id = a.translation_group,
                (extract(epoch FROM v.created_at) * 1000000)::bigint
         FROM articles a JOIN article_versions v ON v.article_id = a.id AND v.number = a.live_version
         JOIN kb_collections c ON c.id = a.collection_id
         WHERE (v.valid_from IS NULL OR v.valid_from <= 'epoch'::timestamptz + $1 * interval '1 microsecond')
           AND (v.valid_until IS NULL OR v.valid_until > 'epoch'::timestamptz + $1 * interval '1 microsecond')
         ORDER BY a.translation_group, a.id <> a.translation_group, a.locale LIMIT $2",
    )
    .bind(now.as_unix_micros())
    .bind(i64::try_from(limits::ARTICLES_MAX).unwrap_or(i64::MAX))
    .fetch_all(conn)
    .await?;
    let mut topics: Vec<Topic> = Vec::new();
    for group in rows.chunk_by(|a, b| a.0 == b.0) {
        let page = |(_, _, locale, slug, original, updated): &PageRow| {
            let locale = Locale::parse(locale).map_err(|_| ArticlesError::Corrupt)?;
            let updated = instant(Some(*updated))?.ok_or(ArticlesError::Corrupt)?;
            Ok::<_, ArticlesError>((Language { locale, slug: slug_of(slug)?, original: *original }, updated))
        };
        let Some((_, shelf, ..)) = group.first() else { continue };
        topics.push(Topic { collection: slug_of(shelf)?, pages: group.iter().map(page).collect::<Result<_, _>>()? });
    }
    Ok(topics)
}

fn slug_of(slug: &str) -> Result<ArticleSlug, ArticlesError> {
    ArticleSlug::parse(slug).map_err(|_| ArticlesError::Corrupt)
}
