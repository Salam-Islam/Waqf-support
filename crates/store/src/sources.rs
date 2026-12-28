//! Sources de l'IA (AI §3), en lecture seule : fiches du sommaire et textes des fiches choisies (ADR 0029, P6-T2b), et
//! recherche par mots (P6-T2a), que le sommaire remplace. Seules sources aujourd'hui : les réponses publiques et
//! actives de la bibliothèque, écrites par qui gère les réponses partagées. Jamais une réponse réservée aux agents (tout
//! agent en écrit), une réponse archivée, une ancienne révision, ni rien d'une demande ou d'un contact.
//!
//! Recherche par mots : chaque mot de la question est cherché n'importe où dans le titre et le texte de la dernière
//! révision de chaque langue, dans la forme de `search_normalize`. Un mot compte trois fois plus dans le titre, et d'autant plus que peu de réponses
//! le portent. Une réponse n'est une source que si elle porte `AI_SOURCE_MIN_SHARE_PERCENT` % de la question
//! en rareté (un mot inconnu compte comme le plus rare), ou `AI_SOURCE_WORDS_MIN_SHARE_PERCENT` % avec au moins
//! `AI_SOURCE_WORDS_ENOUGH` mots en commun : sinon, l'IA s'abstient.
//! Sans index ni colonne en plus : la bibliothèque est petite et `AI_SOURCES_SCANNED_MAX` borne la lecture.

use domain::source::{QuestionWords, Source, SourceId};
use domain::{Locale, Timestamp, limits};
use sqlx::{Connection, PgConnection};

use crate::responses::{self, ResponsesError};

/// Au plus `AI_SOURCES_MAX` sources assez proches de la question, la meilleure d'abord (à égalité : procédure
/// officielle, puis vérification la plus récente), lues dans un même état de la base. La réponse est trouvée par
/// n'importe laquelle de ses langues, et donnée dans celle que choisit `responses::current_common`.
pub async fn find(conn: &mut PgConnection, words: &QuestionWords, lang: Locale) -> Result<Vec<Source>, ResponsesError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let ids: Vec<String> = sqlx::query_scalar(
        "WITH live AS MATERIALIZED (
           SELECT id, title, official, verified_at FROM responses WHERE scope = 'public' AND archived_at IS NULL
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

/// Fiches du sommaire de l'IA, chacune dans sa langue d'origine, la plus récemment vérifiée d'abord.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cards {
    pub cards: Vec<Source>,
    /// Fiches écartées parce qu'elles n'ont pas été vérifiées depuis l'instant demandé : à dire à l'équipe.
    pub stale: usize,
    /// Fiches à jour au-delà de `AI_SOURCES_SCANNED_MAX`, pas lues : à dire aussi.
    pub unread: usize,
}

/// Les fiches à mettre au sommaire : au plus `AI_SOURCES_SCANNED_MAX`. Celle que personne n'a vérifiée depuis
/// `verified_since` est écartée : le modèle ne reconnaît pas une consigne dépassée, même datée (ADR 0029).
pub async fn cards(conn: &mut PgConnection, verified_since: Option<Timestamp>) -> Result<Cards, ResponsesError> {
    let since = verified_since.map(|at| at.as_unix_micros());
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id::text FROM responses WHERE scope = 'public' AND archived_at IS NULL
           AND ($1::bigint IS NULL OR verified_at >= 'epoch'::timestamptz + $1 * interval '1 microsecond')
         ORDER BY verified_at DESC, id LIMIT $2",
    )
    .bind(since)
    .bind(i64::try_from(limits::AI_SOURCES_SCANNED_MAX).unwrap_or(i64::MAX))
    .fetch_all(&mut *tx)
    .await?;
    let (all, stale): (i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE verified_at < 'epoch'::timestamptz + $1 * interval '1 microsecond')
         FROM responses WHERE scope = 'public' AND archived_at IS NULL",
    )
    .bind(since)
    .fetch_one(&mut *tx)
    .await?;
    let cards = responses::current_common(&mut tx, &ids, None).await?;
    tx.commit().await?;
    let (all, stale) = (usize::try_from(all).unwrap_or(0), usize::try_from(stale).unwrap_or(0));
    Ok(Cards { unread: all.saturating_sub(stale + cards.len()), stale, cards })
}

/// Le texte des fiches choisies, dans leur ordre et dans la langue de `responses::current_common`. Mêmes règles que
/// [`cards`], relues ici : une fiche archivée, réservée aux agents ou dépassée depuis le sommaire manque.
pub async fn chosen(
    conn: &mut PgConnection,
    ids: &[SourceId],
    lang: Locale,
    verified_since: Option<Timestamp>,
) -> Result<Vec<Source>, ResponsesError> {
    let ids: Vec<String> = ids
        .iter()
        .map(|id| match id {
            SourceId::Response(id) => id.as_uuid().to_string(),
        })
        .collect();
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id::text FROM responses JOIN unnest($1::uuid[]) WITH ORDINALITY AS asked(one, place) ON one = id
         WHERE scope = 'public' AND archived_at IS NULL
           AND ($2::bigint IS NULL OR verified_at >= 'epoch'::timestamptz + $2 * interval '1 microsecond')
         ORDER BY place",
    )
    .bind(ids)
    .bind(verified_since.map(|at| at.as_unix_micros()))
    .fetch_all(&mut *tx)
    .await?;
    let sources = responses::current_common(&mut tx, &ids, Some(lang)).await?;
    tx.commit().await?;
    Ok(sources)
}
