//! « Annuler ce changement » (P5-T6, BOT §13) : un seul geste, journalisé comme les autres, qui s'annule comme les autres
//! ([`crate::bot_undo`]). La règle est dans `domain::bot::graph::take_back`.

use domain::authz::CanEditBot;
use domain::bot::graph::{Part, take_back};
use domain::{BotOpId, Timestamp};
use sqlx::{Connection, PgConnection};

use crate::bot::{self, BotStoreError, Live, Step, draft_locked};
use crate::bot_live::locked;
use crate::bot_rollback::live_graph;

/// Ce que montrait la page : la version en ligne et la révision des changements en attente.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shown {
    pub live: u64,
    pub revision: u64,
}

/// `part` reprend sa valeur en ligne dans les changements en attente. `Conflict` si la page est périmée, d'un côté ou de
/// l'autre ; `NoUndo` s'il n'y a rien à annuler, ou un autre changement d'abord.
pub async fn take(
    conn: &mut PgConnection,
    editor: &CanEditBot,
    op: BotOpId,
    (part, shown): (Part, Shown),
    now: Timestamp,
) -> Result<(), BotStoreError> {
    let mut tx = conn.begin().await?;
    // Mêmes verrous que la mise en ligne et le retour, dans le même ordre.
    let live = match locked(&mut tx).await? {
        Live::Stopped { version } => version,
        Live::Running { version } => Some(version),
    };
    let before = draft_locked(&mut tx).await?;
    if live != Some(shown.live) || before.revision() != shown.revision {
        return Err(BotStoreError::Conflict);
    }
    let (after, said) = take_back(&live_graph(&mut tx).await?, &before, part).ok_or(BotStoreError::NoUndo)?;
    let (code, target) = (said.code(), said.target().map(i64::from));
    let step = Step { author: editor.agent(), op, revision: 0, code, target, file: None, previous: None, now };
    bot::replace(&mut tx, (&before, &after), step).await?;
    tx.commit().await?;
    Ok(())
}
