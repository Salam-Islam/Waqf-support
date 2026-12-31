//! Blocs déplacés à la main dans le dessin du bot (P5-T7, BOT §16, ADR 0019 §3) : l'écart de chacun avec sa place calculée. Rien ici
//! ne touche le contenu du bot : ni révision, ni empreinte, ni journal des gestes.

use std::collections::BTreeMap;

use domain::authz::CanEditBot;
use domain::bot::graph::BlockId;
use domain::limits;
use sqlx::PgConnection;

use crate::bot::{self, BotStoreError};
use crate::realtime;

/// Écart avec la place calculée, en pixels, dans le sens de lecture : construit seulement dans les bornes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Offset {
    x: i32,
    y: i32,
}

impl Offset {
    /// `None` hors des bornes du dessin.
    pub fn new(x: i32, y: i32) -> Option<Self> {
        let far = |n: i32| n.unsigned_abs() > limits::BOT_LAYOUT_OFFSET_MAX;
        if far(x) || far(y) { None } else { Some(Self { x, y }) }
    }

    pub fn x(self) -> i32 {
        self.x
    }

    pub fn y(self) -> i32 {
        self.y
    }
}

pub type Offsets = BTreeMap<BlockId, Offset>;

pub async fn all(conn: &mut PgConnection) -> Result<Offsets, BotStoreError> {
    let rows: Vec<(i64, i32, i32)> =
        sqlx::query_as("SELECT block, x, y FROM bot_layout ORDER BY block").fetch_all(conn).await?;
    let read = |(block, x, y): (i64, i32, i32)| {
        let id = u32::try_from(block).ok().and_then(|id| BlockId::new(id).ok());
        Some((id?, Offset::new(x, y)?))
    };
    rows.into_iter().map(|row| read(row).ok_or(BotStoreError::Corrupt)).collect()
}

/// Range ces écarts ; nul : le bloc reprend sa place calculée. Un bloc qui n'est plus dans les changements en
/// attente est passé ; `Conflict` s'il n'en reste aucun. Les lignes de blocs retirés restent (annuler les remet à leur place) tant qu'il y en a peu.
pub async fn set(conn: &mut PgConnection, _editor: &CanEditBot, wanted: &Offsets) -> Result<(), BotStoreError> {
    let draft = bot::draft(conn).await?.ok_or(BotStoreError::NoDraft)?;
    let known: Vec<BlockId> =
        draft.graph().flows().iter().flat_map(|flow| &flow.blocks).map(|block| block.id).collect();
    let wanted: Offsets = wanted.iter().filter(|(id, _)| known.contains(id)).map(|(id, at)| (*id, *at)).collect();
    if wanted.is_empty() {
        return Err(BotStoreError::Conflict);
    }
    let known: Vec<i64> = known.iter().map(|id| i64::from(id.get())).collect();
    let blocks: Vec<i64> = wanted.keys().map(|id| i64::from(id.get())).collect();
    let (xs, ys): (Vec<i32>, Vec<i32>) = wanted.values().map(|offset| (offset.x, offset.y)).unzip();
    // Une seule requête : tout est rangé, ou rien.
    sqlx::query(
        "WITH wanted AS (SELECT * FROM unnest($1::bigint[], $2::integer[], $3::integer[]) AS w (block, x, y)),
              back AS (DELETE FROM bot_layout WHERE block IN (SELECT block FROM wanted WHERE x = 0 AND y = 0)),
              old AS (DELETE FROM bot_layout WHERE block <> ALL ($4) AND (SELECT count(*) FROM bot_layout) >= $5)
         INSERT INTO bot_layout (block, x, y) SELECT block, x, y FROM wanted WHERE x <> 0 OR y <> 0
         ON CONFLICT (block) DO UPDATE SET x = excluded.x, y = excluded.y",
    )
    .bind(blocks)
    .bind(xs)
    .bind(ys)
    .bind(known)
    .bind(i64::try_from(limits::BOT_BLOCKS_MAX).unwrap_or(i64::MAX))
    .execute(&mut *conn)
    .await?;
    realtime::bot_changed(conn).await?;
    Ok(())
}
