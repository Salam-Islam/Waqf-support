//! Ce que l'aperçu du bot montre à l'équipe (P5-T5b, BOT §9 et §17) : les changements en attente avec les derniers textes de la
//! bibliothèque, et les copies de leurs images. Lecture seule ; rien n'est vérifié ni noté comme à la mise en ligne.

use domain::ArticleImageId;
use domain::authz::CanFollowBot;
use kb::bot_format::GraphExchange;
use sqlx::{Connection, PgConnection};

use crate::bot::{self, BotStoreError};
use crate::bot_exchange::with_library;

/// `None` : aucun changement en attente. Une réponse que le bot ne peut pas montrer est sans texte. Un seul instantané, sans
/// verrou : ni attente, ni gêne pour qui écrit.
pub async fn draft(conn: &mut PgConnection, _: &CanFollowBot) -> Result<Option<GraphExchange>, BotStoreError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let exchange = match bot::draft(&mut tx).await? {
        Some(draft) => Some(with_library(&mut tx, draft).await?),
        None => None,
    };
    tx.commit().await?;
    Ok(exchange)
}

/// La copie nettoyée d'une image et sa taille affichée.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub id: ArticleImageId,
    pub width: i32,
    pub height: i32,
    pub png: Vec<u8>,
}

/// Les copies prêtes de ces images, des plus légères aux plus lourdes, tant que leur total tient dans `max_bytes` ; les autres
/// manquent. `ids` : une fois par apparition, et chacune compte.
pub async fn pictures(
    conn: &mut PgConnection,
    _: &CanFollowBot,
    ids: &[ArticleImageId],
    max_bytes: i64,
) -> Result<Vec<Picture>, BotStoreError> {
    let ids: Vec<String> = ids.iter().map(|id| id.as_uuid().to_string()).collect();
    let rows: Vec<(String, i32, i32, Vec<u8>)> = sqlx::query_as(
        "SELECT i.id::text, i.width, i.height, i.png
         FROM (SELECT id, sum(weight) OVER (ORDER BY weight, id) AS total
               FROM (SELECT a.id, octet_length(a.png) * count(*) AS weight
                     FROM unnest($1::uuid[]) AS shown (id) JOIN article_images a ON a.id = shown.id
                     WHERE a.state = 'ready' AND a.png IS NOT NULL GROUP BY a.id) AS weighed) AS kept
              JOIN article_images i ON i.id = kept.id
         WHERE kept.total <= $2 ORDER BY i.id",
    )
    .bind(ids)
    .bind(max_bytes)
    .fetch_all(conn)
    .await?;
    let picture = |(id, width, height, png): (String, i32, i32, Vec<u8>)| {
        Ok(Picture { id: ArticleImageId::parse(&id).map_err(|_| BotStoreError::Corrupt)?, width, height, png })
    };
    rows.into_iter().map(picture).collect()
}
