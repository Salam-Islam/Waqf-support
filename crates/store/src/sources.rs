//! Sources de l'IA (AI §3), en lecture seule : fiches du sommaire et textes des fiches choisies (ADR 0029, P6-T2b), et
//! recherche par mots dans la seule bibliothèque (P6-T2a), que le sommaire remplace. Sources : les réponses publiques et
//! actives de la bibliothèque, écrites par qui gère les réponses partagées ; les articles en ligne du centre d'aide, dans
//! leur période, que ses pages publiques soient allumées ou non ; les bulletins en cours. Jamais une réponse réservée aux
//! agents (tout agent en écrit) ou marquée « après action » (P6-T2b3), un brouillon, une page archivée, une ancienne version, ni rien d'une demande ou d'un contact.
//!
//! Recherche par mots : chaque mot de la question est cherché n'importe où dans le titre et le texte de la dernière
//! révision de chaque langue, dans la forme de `search_normalize`. Un mot compte trois fois plus dans le titre, et d'autant plus que peu de réponses
//! le portent. Une réponse n'est une source que si elle porte `AI_SOURCE_MIN_SHARE_PERCENT` % de la question
//! en rareté (un mot inconnu compte comme le plus rare), ou `AI_SOURCE_WORDS_MIN_SHARE_PERCENT` % avec au moins
//! `AI_SOURCE_WORDS_ENOUGH` mots en commun : sinon, l'IA s'abstient.
//! Sans index ni colonne en plus : la bibliothèque est petite et `AI_SOURCES_SCANNED_MAX` borne la lecture.

use domain::article::{ArticleText, ArticleVersion};
use domain::source::{ArticlePart, QuestionWords, Source, SourceId};
use domain::{ArticleId, Locale, Timestamp, limits};
use kb::article_sections::Outline;
use sqlx::{Connection, PgConnection};

use crate::articles::{self, ArticlesError};
use crate::bulletins::{self, Bulletin, BulletinsError};
use crate::responses::{self, ResponsesError};

/// Au plus `AI_SOURCES_MAX` sources assez proches de la question, la meilleure d'abord (à égalité : procédure
/// officielle, puis vérification la plus récente), lues dans un même état de la base. La réponse est trouvée par
/// n'importe laquelle de ses langues, et donnée dans celle que choisit `responses::current_common`.
pub async fn find(conn: &mut PgConnection, words: &QuestionWords, lang: Locale) -> Result<Vec<Source>, ResponsesError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let ids: Vec<String> = sqlx::query_scalar(
        "WITH live AS MATERIALIZED (
           SELECT id, title, official, verified_at FROM responses
           WHERE scope = 'public' AND archived_at IS NULL AND NOT after_action
           ORDER BY verified_at DESC, id LIMIT $2),
         last AS (
           SELECT live.id, live.title, v.lang, max(v.revision) AS revision
           FROM live JOIN response_revisions v ON v.response_id = live.id GROUP BY live.id, live.title, v.lang),
         doc AS MATERIALIZED (
           SELECT last.id, public.search_normalize(coalesce(v.title, last.title)) AS title,
                  public.search_normalize(regexp_replace(v.body, '\\]\\(lien:[0-9]+\\)', ' ', 'g')) AS body
           FROM last JOIN response_revisions v
             ON v.response_id = last.id AND v.lang = last.lang AND v.revision = last.revision),
         hit AS (
           SELECT doc.id, w.word, max(CASE WHEN strpos(doc.title, w.word) > 0 THEN 3 ELSE 1 END) AS weight
           FROM doc CROSS JOIN unnest($1::text[]) AS w(word)
           WHERE strpos(doc.title, w.word) > 0 OR strpos(doc.body, w.word) > 0
           GROUP BY doc.id, w.word),
         rarity AS (
           SELECT w.word, ln(1 + (SELECT count(*) FROM live)::float8 / greatest(count(hit.id), 1)) AS value
           FROM unnest($1::text[]) AS w(word) LEFT JOIN hit USING (word) GROUP BY w.word)
         SELECT live.id::text FROM hit JOIN rarity USING (word) JOIN live ON live.id = hit.id
         GROUP BY live.id, live.official, live.verified_at
         HAVING sum(rarity.value) >= CASE WHEN count(*) >= $4 THEN $6 ELSE $5 END * (SELECT sum(value) FROM rarity)
         ORDER BY sum(hit.weight * rarity.value) DESC, live.official DESC, live.verified_at DESC, live.id
         LIMIT $3",
    )
    .bind(words.as_slice())
    .bind(i64::try_from(limits::AI_SOURCES_SCANNED_MAX).unwrap_or(i64::MAX))
    .bind(i64::try_from(limits::AI_SOURCES_MAX).unwrap_or(i64::MAX))
    .bind(i64::from(limits::AI_SOURCE_WORDS_ENOUGH))
    .bind(f64::from(limits::AI_SOURCE_MIN_SHARE_PERCENT) / 100.0)
    .bind(f64::from(limits::AI_SOURCE_WORDS_MIN_SHARE_PERCENT) / 100.0)
    .fetch_all(&mut *tx)
    .await?;
    let sources = responses::current_common(&mut tx, &ids, Some(lang)).await?;
    tx.commit().await?;
    Ok(sources)
}

/// Une lecture des sources a échoué. Aucune variante ne porte de contenu.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum SourcesError {
    #[error("bibliothèque : {0}")]
    Responses(#[from] ResponsesError),
    #[error("centre d'aide : {0}")]
    Articles(#[from] ArticlesError),
    #[error("bulletins : {0}")]
    Bulletins(#[from] BulletinsError),
}

impl From<sqlx::Error> for SourcesError {
    fn from(error: sqlx::Error) -> Self {
        Self::Articles(error.into())
    }
}

/// Fiches du sommaire de l'IA, chacune dans sa langue d'origine : bulletins en cours, du plus grave au moins grave, puis
/// réponses et articles, le plus récemment vérifié d'abord.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cards {
    pub cards: Vec<Source>,
    /// Réponses et articles écartés parce que personne ne les a vérifiés depuis l'instant demandé : à dire à l'équipe.
    pub stale: usize,
    /// Réponses et articles à jour au-delà de `AI_SOURCES_SCANNED_MAX` fiches, pas lus : à dire aussi.
    pub unread: usize,
    /// Articles ou sections trop longs pour être une fiche : à dire aussi, pour que l'équipe ajoute des titres.
    pub too_long: usize,
}

/// Une réponse ou un article qui peut être une source.
#[derive(sqlx::FromRow)]
struct Live {
    article: bool,
    id: String,
    /// Vérifié depuis l'instant demandé.
    fresh: bool,
}

/// Réponses publiques et actives, sauf celles d'« après action », et originaux du centre d'aide en ligne et dans leur période à `now`, le plus récemment
/// vérifié d'abord ; seulement ceux de `only`, s'il est donné. Un original retiré emporte ses traductions : plus personne ne dit
/// qu'elles sont justes. Deux tables bornées à l'écriture.
async fn live(
    tx: &mut PgConnection,
    now: Timestamp,
    verified_since: Option<Timestamp>,
    only: Option<Vec<String>>,
) -> Result<Vec<Live>, SourcesError> {
    Ok(sqlx::query_as(
        "SELECT article, id::text,
                $2::bigint IS NULL OR seen >= 'epoch'::timestamptz + $2 * interval '1 microsecond' AS fresh
         FROM (SELECT false AS article, id, verified_at AS seen FROM responses
               WHERE scope = 'public' AND archived_at IS NULL AND NOT after_action
               UNION ALL
               SELECT true, a.id, coalesce(a.last_reviewed_at, v.created_at)
               FROM articles a JOIN article_versions v ON v.article_id = a.id AND v.number = a.live_version
               WHERE a.translation_group = a.id
                 AND (v.valid_from IS NULL OR v.valid_from <= 'epoch'::timestamptz + $1 * interval '1 microsecond')
                 AND (v.valid_until IS NULL OR v.valid_until > 'epoch'::timestamptz + $1 * interval '1 microsecond')) live
         WHERE $3::uuid[] IS NULL OR id = ANY($3::uuid[]) ORDER BY seen DESC, id",
    )
    .bind(now.as_unix_micros())
    .bind(verified_since.map(|at| at.as_unix_micros()))
    .bind(only)
    .fetch_all(tx)
    .await?)
}

fn ids(live: &[Live], article: bool) -> Vec<String> {
    live.iter().filter(|one| one.article == article).map(|one| one.id.clone()).collect()
}

/// Les fiches à mettre au sommaire à l'instant `now`. Une réponse ou un article que personne n'a vérifié depuis
/// `verified_since` est écarté : le modèle ne reconnaît pas une consigne dépassée, même datée (ADR 0029). Un bulletin a sa
/// propre fin. Dès `AI_SOURCES_SCANNED_MAX` fiches, plus rien n'est lu ; un article l'est en entier, le dernier peut dépasser.
pub async fn cards(
    conn: &mut PgConnection,
    now: Timestamp,
    verified_since: Option<Timestamp>,
) -> Result<Cards, SourcesError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let mut cards = Vec::new();
    for bulletin in bulletins::served(&mut tx, now).await? {
        cards.extend(bulletin_source(&bulletin, None));
    }
    let mut kept = live(&mut tx, now, verified_since, None).await?;
    let all = kept.len();
    kept.retain(|one| one.fresh);
    let fresh = kept.len();
    kept.truncate(limits::AI_SOURCES_SCANNED_MAX);
    let mut responses = responses::current_common(&mut tx, &ids(&kept, false), None).await?.into_iter();
    let mut articles = live_pages(&mut tx, &ids(&kept, true), &[], now).await?.into_iter();
    tx.commit().await?;
    let (mut read, mut too_long) = (0, 0);
    for one in &kept {
        if cards.len() >= limits::AI_SOURCES_SCANNED_MAX {
            break;
        }
        read += 1;
        if !one.article {
            cards.extend(responses.next());
        } else if let Some(page) = articles.next() {
            let (parts, long) = Outline::read(&page.text.body).map_or((Vec::new(), 1), |outline| outline.parts());
            too_long += long;
            cards.extend(parts.into_iter().map(|(section, part)| page.source(section, part)));
        }
    }
    Ok(Cards { cards, stale: all - fresh, unread: fresh - read, too_long })
}

/// Le bulletin dans la langue `lang`, sinon en anglais, sinon dans la première par code.
fn bulletin_source(bulletin: &Bulletin, lang: Option<Locale>) -> Option<Source> {
    let own = |code: &str| bulletin.texts.iter().find(|(locale, _)| locale.as_str() == code);
    let (locale, text) =
        lang.and_then(|lang| own(lang.as_str())).or_else(|| own("en")).or_else(|| bulletin.texts.first())?;
    Some(Source::bulletin(bulletin.id, *locale, text))
}

/// Une page en ligne du centre d'aide.
struct Page {
    group: ArticleId,
    id: ArticleId,
    version: ArticleVersion,
    lang: Locale,
    text: ArticleText,
}

impl Page {
    fn source(&self, section: Option<u16>, part: ArticlePart) -> Source {
        Source::article((self.id, self.version, section), self.lang, &self.text.title, part)
    }
}

type PageRow = (String, String, i32, String, String, String);

fn page((group, id, version, lang, title, body): PageRow) -> Result<Page, ArticlesError> {
    Ok(Page {
        group: ArticleId::parse(&group)?,
        id: ArticleId::parse(&id)?,
        version: ArticleVersion::new(version.into()).map_err(|_| ArticlesError::Corrupt)?,
        lang: Locale::parse(&lang).map_err(|_| ArticlesError::Corrupt)?,
        text: articles::text(&title, &body)?,
    })
}

/// Les originaux `groups` en ligne et, dans les langues `langs`, leurs traductions en ligne, dans leur période et faites sur
/// le texte que l'original montre aujourd'hui. Dans l'ordre de `groups`, l'original d'abord, puis dans l'ordre de `langs`.
async fn live_pages(
    tx: &mut PgConnection,
    groups: &[String],
    langs: &[String],
    now: Timestamp,
) -> Result<Vec<Page>, SourcesError> {
    let rows: Vec<PageRow> = sqlx::query_as(
        "SELECT a.translation_group::text, a.id::text, v.number, a.locale, v.title, v.body_md
         FROM unnest($1::uuid[]) WITH ORDINALITY AS asked(one, place)
         JOIN articles o ON o.id = asked.one
         JOIN article_versions ov ON ov.article_id = o.id AND ov.number = o.live_version
         JOIN articles a ON a.translation_group = o.id
         JOIN article_versions v ON v.article_id = a.id AND v.number = a.live_version
         LEFT JOIN article_versions s ON s.article_id = o.id AND s.number = v.source_version
         WHERE (a.id = o.id OR a.locale = ANY($2) AND (s.title, s.body_md) IS NOT DISTINCT FROM (ov.title, ov.body_md))
           AND (v.valid_from IS NULL OR v.valid_from <= 'epoch'::timestamptz + $3 * interval '1 microsecond')
           AND (v.valid_until IS NULL OR v.valid_until > 'epoch'::timestamptz + $3 * interval '1 microsecond')
         ORDER BY place, a.id <> o.id, array_position($2, a.locale)",
    )
    .bind(groups)
    .bind(langs)
    .bind(now.as_unix_micros())
    .fetch_all(tx)
    .await?;
    Ok(rows.into_iter().map(page).collect::<Result<_, _>>()?)
}

/// Le texte des fiches choisies, dans leur ordre : dans la langue `lang`, sinon en anglais, sinon l'original ; jamais une
/// traduction en retard, ni la section d'une traduction qui n'a pas les mêmes titres. Mêmes règles que [`cards`], relues ici : une
/// fiche archivée, marquée « après action », réservée aux agents, dépubliée, échue, close ou dépassée depuis le sommaire manque, comme un article
/// republié entre-temps (le numéro d'une section peut désigner un autre texte).
pub async fn chosen(
    conn: &mut PgConnection,
    choice: &[SourceId],
    lang: Locale,
    now: Timestamp,
    verified_since: Option<Timestamp>,
) -> Result<Vec<Source>, SourcesError> {
    let asked: Vec<String> = choice
        .iter()
        .filter_map(|id| match id {
            SourceId::Response(id) => Some(id.as_uuid().to_string()),
            SourceId::Article { id, .. } => Some(id.as_uuid().to_string()),
            SourceId::Bulletin(_) => None,
        })
        .collect();
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let mut kept = live(&mut tx, now, verified_since, Some(asked)).await?;
    kept.retain(|one| one.fresh);
    let responses = responses::current_common(&mut tx, &ids(&kept, false), Some(lang)).await?;
    let langs = [lang.as_str().to_owned(), "en".to_owned()];
    let pages = live_pages(&mut tx, &ids(&kept, true), &langs, now).await?;
    let bulletins = bulletins::served(&mut tx, now).await?;
    tx.commit().await?;
    let one = |id: &SourceId| match *id {
        SourceId::Response(_) => responses.iter().find(|source| source.id() == *id).cloned(),
        SourceId::Bulletin(id) => bulletins.iter().find(|b| b.id == id).and_then(|b| bulletin_source(b, Some(lang))),
        SourceId::Article { id, version, section } => {
            let group: Vec<&Page> = pages.iter().filter(|page| page.group == id).collect();
            in_language(&group, version, section, lang)
        }
    };
    Ok(choice.iter().filter_map(one).collect())
}

/// La fiche `section` de l'original (premier de `group`, à la version `version`), dans la première langue qui convient.
fn in_language(group: &[&Page], version: ArticleVersion, section: Option<u16>, lang: Locale) -> Option<Source> {
    let (original, translations) = group.split_first()?;
    if original.version != version {
        return None;
    }
    let outline = Outline::read(&original.text.body)?;
    let own = || outline.part(section).map(|part| original.source(section, part));
    if original.lang == lang {
        return own();
    }
    let translated = translations.iter().find_map(|page| {
        let other = Outline::read(&page.text.body).filter(|o| section.is_none() || o.same_shape(&outline))?;
        Some(page.source(section, other.part(section)?))
    });
    translated.or_else(own)
}
