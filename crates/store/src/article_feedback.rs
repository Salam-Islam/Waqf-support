//! Avis des visiteurs sur un article (P4-T2c, SPEC F-HC-3). L'écriture est publique et ne vaut que pour la version en
//! ligne ; la lecture demande D13. Aucune erreur ne recopie le commentaire.

use std::fmt;

use domain::article::ArticleSlug;
use domain::article_feedback::{Answer, Feedback, FeedbackComment};
use domain::authz::CanEditHelpCenter;
use domain::{ArticleId, Locale, Timestamp, limits};
use sqlx::PgConnection;

use crate::articles::ArticlesError;

/// Ouvre l'écriture publique, coupée comme une lecture (`help_public::BEGIN`).
pub const BEGIN: &str = "BEGIN; SET LOCAL statement_timeout = '5s'";

/// Range l'avis sur la version en ligne à `/{locale}/{collection}/{slug}`, à l'instant `now` ; `false` sans article en
/// ligne à cette adresse. Au-delà de `ARTICLE_FEEDBACK_MAX`, les plus anciens partent. À appeler dans une transaction.
pub async fn record(
    conn: &mut PgConnection,
    locale: Locale,
    (collection, slug): (&ArticleSlug, &ArticleSlug),
    feedback: &Feedback,
    now: Timestamp,
) -> Result<bool, ArticlesError> {
    let id: Option<i64> = sqlx::query_scalar(
        "INSERT INTO article_feedback (article_id, version_number, locale, useful, comment, created_at)
         SELECT a.id, v.number, a.locale, $4, $5, 'epoch'::timestamptz + $6 * interval '1 microsecond'
         FROM articles a JOIN article_versions v ON v.article_id = a.id AND v.number = a.live_version
         JOIN kb_collections c ON c.id = a.collection_id
         WHERE a.locale = $1 AND a.slug = $2 AND c.slug = $3
           AND (v.valid_from IS NULL OR v.valid_from <= 'epoch'::timestamptz + $6 * interval '1 microsecond')
           AND (v.valid_until IS NULL OR v.valid_until > 'epoch'::timestamptz + $6 * interval '1 microsecond')
         RETURNING id",
    )
    .bind(locale.as_str())
    .bind(slug.as_str())
    .bind(collection.as_str())
    .bind(feedback.answer == Answer::Yes)
    .bind(feedback.comment.as_ref().map(FeedbackComment::as_str))
    .bind(now.as_unix_micros())
    .fetch_optional(&mut *conn)
    .await?;
    let Some(id) = id else { return Ok(false) };
    // L'identifiant croît : garder les `ARTICLE_FEEDBACK_MAX` derniers numéros borne la table sans la compter.
    sqlx::query("DELETE FROM article_feedback WHERE id <= $1")
        .bind(id.saturating_sub(limits::ARTICLE_FEEDBACK_MAX))
        .execute(conn)
        .await?;
    Ok(true)
}

/// `Debug` masque le texte.
#[derive(Clone, PartialEq, Eq)]
pub struct Comment {
    pub useful: bool,
    pub text: String,
    pub locale: String,
}

impl fmt::Debug for Comment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Comment").field("useful", &self.useful).field("locale", &self.locale).finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    /// Oui et non de la version en ligne.
    pub yes: i64,
    pub no: i64,
    /// Les `ARTICLE_FEEDBACK_SHOWN` derniers commentaires, toutes versions, du plus récent au plus ancien.
    pub comments: Vec<Comment>,
}

pub async fn summary(
    conn: &mut PgConnection,
    _editor: &CanEditHelpCenter,
    article: ArticleId,
) -> Result<Summary, ArticlesError> {
    let id = article.as_uuid().hyphenated().to_string();
    let (yes, no): (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE f.useful), count(*) FILTER (WHERE NOT f.useful)
         FROM articles a JOIN article_feedback f ON f.article_id = a.id AND f.version_number = a.live_version
         WHERE a.id = $1::uuid",
    )
    .bind(&id)
    .fetch_one(&mut *conn)
    .await?;
    let rows: Vec<(bool, String, String)> = sqlx::query_as(
        "SELECT useful, comment, locale FROM article_feedback
         WHERE article_id = $1::uuid AND comment IS NOT NULL ORDER BY id DESC LIMIT $2",
    )
    .bind(&id)
    .bind(limits::ARTICLE_FEEDBACK_SHOWN)
    .fetch_all(conn)
    .await?;
    let comments = rows.into_iter().map(|(useful, text, locale)| Comment { useful, text, locale }).collect();
    Ok(Summary { yes, no, comments })
}
