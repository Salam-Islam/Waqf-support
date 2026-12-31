//! Notes de l'équipe sur les blocs du bot en préparation (P5-T7, BOT §16), une par bloc. Comme les places (`bot_layout`), elles ne
//! touchent ni au contenu du bot, ni à sa révision, ni au journal des gestes.

use std::collections::BTreeMap;

use domain::authz::CanEditBot;
use domain::bot::graph::BlockId;
use domain::bot::note::BlockNote;
use domain::limits;
use sqlx::{Connection, PgConnection};

use crate::bot::{self, BotStoreError};
use crate::realtime;

pub type Notes = BTreeMap<BlockId, BlockNote>;

pub async fn all(conn: &mut PgConnection) -> Result<Notes, BotStoreError> {
    let rows: Vec<(i64, String)> =
        sqlx::query_as("SELECT block, text FROM bot_notes ORDER BY block").fetch_all(conn).await?;
    let read = |(block, text): (i64, String)| {
        let id = u32::try_from(block).ok().and_then(|id| BlockId::new(id).ok());
        Some((id?, BlockNote::parse(&text).ok()??))
    };
    rows.into_iter().map(|row| read(row).ok_or(BotStoreError::Corrupt)).collect()
}

/// Écrit la note du bloc, ou la retire (`None`), si elle est encore `was` (vide : aucune) ; déjà ainsi, rien ne change. `Conflict` : une
/// autre personne l'a changée, ou le bloc n'est plus dans les changements en attente. Les notes de blocs retirés restent (annuler les
/// rend avec leur bloc) tant qu'il y en a peu.
pub async fn set(
    conn: &mut PgConnection,
    _editor: &CanEditBot,
    id: BlockId,
    was: &str,
    wanted: Option<&BlockNote>,
) -> Result<(), BotStoreError> {
    // Verrouillé : un import, qui change les numéros, passe avant ou après, jamais au milieu.
    let mut tx = conn.begin().await?;
    let draft = bot::draft_locked(&mut tx).await?;
    let blocks = draft.graph().flows().iter().flat_map(|flow| &flow.blocks);
    let known: Vec<i64> = blocks.map(|block| i64::from(block.id.get())).collect();
    let block = i64::from(id.get());
    if !known.contains(&block) {
        return Err(BotStoreError::Conflict);
    }
    let query = match wanted {
        None => sqlx::query("DELETE FROM bot_notes WHERE block = $1 AND text = $2").bind(block).bind(was),
        Some(note) if was.is_empty() => sqlx::query(
            "WITH old AS (DELETE FROM bot_notes WHERE block <> ALL ($3) AND (SELECT count(*) FROM bot_notes) >= $4)
             INSERT INTO bot_notes (block, text) VALUES ($1, $2) ON CONFLICT (block) DO NOTHING",
        )
        .bind(block)
        .bind(note.as_str())
        .bind(known)
        .bind(i64::try_from(limits::BOT_BLOCKS_MAX).unwrap_or(i64::MAX)),
        Some(note) => sqlx::query("UPDATE bot_notes SET text = $3 WHERE block = $1 AND text = $2")
            .bind(block)
            .bind(was)
            .bind(note.as_str()),
    };
    if query.execute(&mut *tx).await?.rows_affected() == 1 {
        realtime::bot_changed(&mut tx).await?;
        tx.commit().await?;
        return Ok(());
    }
    let now: Option<String> =
        sqlx::query_scalar("SELECT text FROM bot_notes WHERE block = $1").bind(block).fetch_optional(&mut *tx).await?;
    if now.as_deref() == wanted.map(BlockNote::as_str) { Ok(()) } else { Err(BotStoreError::Conflict) }
}
