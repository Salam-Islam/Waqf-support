//! Annuler et rétablir (P5-T7c, BOT §17). Chaque geste garde le graphe d'avant (`previous`) : annuler le remet, comme un geste de plus,
//! jamais en effaçant le journal. Le graphe gardé dit seul où l'on en est : un geste annulé perd le sien, l'annulation garde celui
//! qu'elle remplace (pour rétablir), et un nouveau geste vide ce qui restait à rétablir ([`crate::bot`]).
//!
//! Le graphe entier est remis : ce n'est juste que si rien d'autre n'a changé depuis. Donc seul le tout dernier geste s'annule, et celui
//! d'une autre personne se refuse en la nommant.

use domain::authz::CanEditBot;
use domain::bot::graph::{BlockId, GraphDraft};
use domain::{AgentId, BotOpId, Timestamp};
use kb::bot_format;
use sqlx::{Connection, PgConnection};

use crate::bot::{self, BotStoreError, Step};
use crate::bot_exchange::FileDigest;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Undo,
    Redo,
}

impl Way {
    pub const ALL: [Self; 2] = [Self::Undo, Self::Redo];

    pub fn code(self) -> &'static str {
        match self {
            Self::Undo => bot::UNDO,
            Self::Redo => bot::REDO,
        }
    }

    /// Le dernier geste à défaire dans ce sens, encore accompagné du graphe d'avant.
    fn last(self) -> &'static str {
        match self {
            Self::Undo => {
                "SELECT id, revision, gesture, target, author_id::text, previous, file_digest FROM bot_draft_ops
                 WHERE previous IS NOT NULL AND gesture <> 'undo' ORDER BY id DESC LIMIT 1"
            }
            Self::Redo => {
                "SELECT id, revision, gesture, target, author_id::text, previous, file_digest FROM bot_draft_ops
                 WHERE previous IS NOT NULL AND gesture = 'undo' ORDER BY id DESC LIMIT 1"
            }
        }
    }
}

/// Numéro, révision, code, cible, auteur, graphe d'avant, empreinte du fichier (import).
type Last = (i64, i64, String, Option<i64>, String, String, Option<Vec<u8>>);

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Écrit ; le bloc que visait le geste, s'il en visait un.
    Done { block: Option<BlockId>, before: GraphDraft, after: GraphDraft },
    /// Le dernier geste est celui de cette autre personne : rien n'est écrit.
    Theirs(AgentId),
    /// Renvoyé après une coupure : déjà fait.
    Already,
}

/// Ce geste visait-il un bloc ? Celle d'un geste sur un parcours porte le numéro du parcours.
fn aims_at_block(gesture: &str) -> bool {
    !gesture.ends_with("_flow") && !gesture.ends_with("_exit") && gesture != "new_block"
}

/// Pour chaque sens, la révision du geste que l'on déferait ; `None` : rien à défaire.
pub async fn next(conn: &mut PgConnection) -> Result<[Option<u64>; 2], BotStoreError> {
    let [undo, redo]: [Option<i64>; 2] = sqlx::query_as::<_, (Option<i64>, Option<i64>)>(
        "SELECT (SELECT revision FROM bot_draft_ops WHERE previous IS NOT NULL AND gesture <> 'undo' ORDER BY id DESC LIMIT 1),
                (SELECT revision FROM bot_draft_ops WHERE previous IS NOT NULL AND gesture = 'undo' ORDER BY id DESC LIMIT 1)",
    )
    .fetch_one(conn)
    .await?
    .into();
    let read = |n: Option<i64>| n.map(u64::try_from).transpose().map_err(|_| BotStoreError::Corrupt);
    Ok([read(undo)?, read(redo)?])
}

/// Défait le geste de la révision `seen`, celle que montrait la page ; `Conflict` si ce n'est plus le dernier.
pub async fn step(
    conn: &mut PgConnection,
    editor: &CanEditBot,
    op: BotOpId,
    (way, seen): (Way, u64),
    now: Timestamp,
) -> Result<Outcome, BotStoreError> {
    let mut tx = conn.begin().await?;
    let before = bot::draft_locked(&mut tx).await?;
    if bot::is_done(&mut tx, editor, op).await? {
        return Ok(Outcome::Already);
    }
    let last: Option<Last> = sqlx::query_as(way.last()).fetch_optional(&mut *tx).await?;
    let Some((id, revision, gesture, target, author, previous, file)) = last else {
        return Err(BotStoreError::Conflict);
    };
    if u64::try_from(revision) != Ok(seen) {
        return Err(BotStoreError::Conflict);
    }
    let author = AgentId::parse(&author).map_err(|_| BotStoreError::Corrupt)?;
    if author != editor.agent() {
        return Ok(Outcome::Theirs(author));
    }
    let graph = bot_format::read_graph_plan(previous.as_bytes()).map_err(|_| BotStoreError::Corrupt)?;
    let next = before.revision().checked_add(1).ok_or(BotStoreError::Corrupt)?;
    // Les compteurs ne reculent pas : un identifiant retiré n'est jamais rendu.
    let after =
        GraphDraft::new(graph, next, before.next_block(), before.next_flow()).map_err(|_| BotStoreError::Corrupt)?;
    sqlx::query("UPDATE bot_draft_ops SET previous = NULL WHERE id = $1").bind(id).execute(&mut *tx).await?;
    let target = target.filter(|_| aims_at_block(&gesture));
    // Défaire ou rétablir un import en garde l'empreinte : le geste suivant sait ainsi ce qu'il défait à son tour.
    let file = file.map(<[u8; 32]>::try_from).transpose().map_err(|_| BotStoreError::Corrupt)?;
    let file = file.map(FileDigest::claimed);
    let import = file.is_some();
    let done = Step { author, op, revision: 0, code: way.code(), target, file, previous: None, now };
    bot::replace(&mut tx, (&before, &after), done).await?;
    // Un import a ses propres numéros : une place ou une note gardée irait à un autre bloc.
    if import {
        sqlx::query("DELETE FROM bot_layout").execute(&mut *tx).await?;
        sqlx::query("DELETE FROM bot_notes").execute(&mut *tx).await?;
    }
    tx.commit().await?;
    let block = target.and_then(|id| u32::try_from(id).ok()).and_then(|id| BlockId::new(id).ok());
    Ok(Outcome::Done { block, before, after })
}

#[cfg(test)]
mod tests {
    use super::aims_at_block;

    #[test]
    fn ac_p5_t7_undo_opens_only_a_block() {
        for gesture in ["set_block", "insert_block", "link", "undo"] {
            assert!(aims_at_block(gesture), "{gesture}");
        }
        for gesture in ["add_flow", "rename_exit", "new_block"] {
            assert!(!aims_at_block(gesture), "{gesture}");
        }
    }
}
