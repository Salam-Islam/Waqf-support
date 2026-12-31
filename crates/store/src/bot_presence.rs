//! Présence dans l'éditeur du bot (P5-T12b, BOT §17) : quel bloc chacun regarde ou modifie, et l'empreinte de ce que montre la page.
//! Purement informative : la valeur lue, envoyée avec chaque geste, empêche seule d'écraser le texte d'une autre personne.

use domain::authz::CanEditBot;
use domain::bot::graph::{BlockId, FlowId};
use domain::presence::{PresenceKind, expires_at};
use domain::{Timestamp, limits};
use sqlx::PgConnection;

use crate::bot::BotStoreError;
use crate::realtime;

/// Où se trouve une personne dans l'éditeur, et ce qu'elle y fait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spot {
    pub flow: FlowId,
    /// Aucun : le parcours, sans bloc ouvert.
    pub block: Option<BlockId>,
    pub kind: PresenceKind,
}

/// Une autre personne dans l'éditeur (nom affiché tel qu'en base : à neutraliser avant affichage).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Present {
    pub name: String,
    pub at: Spot,
}

fn spot((flow, block, kind): (i64, Option<i64>, String)) -> Option<Spot> {
    let number = |n: i64| u32::try_from(n).ok();
    let block = match block {
        Some(n) => Some(BlockId::new(number(n)?).ok()?),
        None => None,
    };
    Some(Spot { flow: FlowId::new(number(flow)?).ok()?, block, kind: PresenceKind::parse(&kind)? })
}

/// Battement : `editor` est à cet endroit jusqu'à `now + PRESENCE_TTL`. Rend les autres personnes présentes, au plus `PRESENCE_SHOWN_MAX`,
/// et les prévient si elle arrive, ou si l'endroit a changé et que `moved` : la page de l'agent vient de bouger. Sans cela, deux fenêtres du
/// même compte, à deux endroits, se répondraient sans fin par annonces interposées. Les lignes expirées s'effacent au passage : il n'y en a qu'une par compte.
pub async fn beat(
    conn: &mut PgConnection,
    editor: &CanEditBot,
    (at, moved): (Spot, bool),
    now: Timestamp,
) -> Result<Vec<Present>, BotStoreError> {
    let me = editor.agent().as_uuid().to_string();
    let until = expires_at(now).map_err(|_| BotStoreError::Corrupt)?;
    sqlx::query(
        "DELETE FROM bot_presence WHERE expires_at <= 'epoch'::timestamptz + $1::bigint * interval '1 microsecond'",
    )
    .bind(now.as_unix_micros())
    .execute(&mut *conn)
    .await?;
    let before: Option<(i64, Option<i64>, String)> =
        sqlx::query_as("SELECT flow, block, kind::text FROM bot_presence WHERE agent_id = $1::uuid")
            .bind(&me)
            .fetch_optional(&mut *conn)
            .await?;
    sqlx::query(
        "INSERT INTO bot_presence (agent_id, flow, block, kind, expires_at)
         VALUES ($1::uuid, $2, $3, $4::presence_kind, 'epoch'::timestamptz + $5::bigint * interval '1 microsecond')
         ON CONFLICT (agent_id) DO UPDATE SET flow = excluded.flow, block = excluded.block, kind = excluded.kind,
           expires_at = excluded.expires_at",
    )
    .bind(&me)
    .bind(i64::from(at.flow.get()))
    .bind(at.block.map(|id| i64::from(id.get())))
    .bind(at.kind.as_str())
    .bind(until.as_unix_micros())
    .execute(&mut *conn)
    .await?;
    let rows: Vec<(String, i64, Option<i64>, String)> = sqlx::query_as(
        "SELECT a.display_name, p.flow, p.block, p.kind::text FROM bot_presence p JOIN agents a ON a.id = p.agent_id
         WHERE p.agent_id <> $1::uuid AND a.disabled_at IS NULL
           AND p.expires_at > 'epoch'::timestamptz + $2::bigint * interval '1 microsecond'
         ORDER BY p.kind = 'composing' DESC, a.display_name, a.id LIMIT $3",
    )
    .bind(&me)
    .bind(now.as_unix_micros())
    .bind(i64::from(limits::PRESENCE_SHOWN_MAX))
    .fetch_all(&mut *conn)
    .await?;
    let before = before.and_then(spot);
    if !rows.is_empty() && (before.is_none() || (moved && before != Some(at))) {
        realtime::bot_changed(conn).await?;
    }
    let read = |(name, flow, block, kind)| Some(Present { name, at: spot((flow, block, kind))? });
    rows.into_iter().map(|row| read(row).ok_or(BotStoreError::Corrupt)).collect()
}

/// Empreinte de ce que montre l'éditeur : contenu en attente, gestes, version en ligne, places et notes. Une page qui en porte une autre
/// n'est plus à jour. Lue avant le contenu, elle ne peut que faire relire une fois de trop.
pub async fn stamp(conn: &mut PgConnection) -> Result<String, BotStoreError> {
    let stamp = sqlx::query_scalar(
        "SELECT encode(sha256(convert_to(jsonb_build_array(
             (SELECT revision FROM bot_draft WHERE id = 1),
             (SELECT max(id) FROM bot_draft_ops),
             (SELECT version FROM bot_live WHERE id = 1),
             (SELECT jsonb_agg(jsonb_build_array(block, x, y) ORDER BY block) FROM bot_layout),
             (SELECT jsonb_agg(jsonb_build_array(block, text) ORDER BY block) FROM bot_notes))::text, 'UTF8')), 'hex')",
    );
    Ok(stamp.fetch_one(conn).await?)
}
