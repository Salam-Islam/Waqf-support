//! « Annuler ce changement » (P5-T6, BOT §13) : sur la page de relecture, un bloc ou un parcours reprend ce que la version en
//! ligne en dit (`POST /bot/changes/{bloc ou parcours}`, D10). Le texte d'une réponse se corrige dans la bibliothèque, et les
//! langues se choisissent sur la page : pas de bouton pour eux.

use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use domain::authz::can_edit_bot;
use domain::bot::graph::{BlockId, FlowId, Graph, Part, can_take_back};
use store::bot::BotStoreError;
use store::bot_take_back::{self, Shown};

use crate::AppState;
use crate::admin_tags::field;
use crate::bot_changes::Target;
use crate::bot_discarded::{fresh_op, refusal, reread};
use crate::bot_history::not_found;
use crate::bot_publish::{Sheet, asked};
use crate::session::Signed;

/// `block-12` ou `flow-3`.
fn part(code: &str) -> Option<Part> {
    let (kind, id) = code.split_once('-')?;
    let id = id.parse().ok()?;
    match kind {
        "block" => BlockId::new(id).ok().map(Part::Block),
        "flow" => FlowId::new(id).ok().map(Part::Flow),
        _ => None,
    }
}

/// Le bouton de chaque ligne qui s'annule d'un geste, de `live` à `draft`. Un parcours dont seul l'ordre des blocs diffère n'a rien
/// à annuler.
pub(crate) fn offer(sheet: &mut Sheet, version: u64, (live, draft): (&Graph, &Graph)) {
    let shown = format!("revision={}&live={version}&{}", sheet.revision, sheet.query());
    for change in &mut sheet.changes {
        let (part, code) = match change.of {
            Target::Block(id) => (Part::Block(id), format!("block-{}", id.get())),
            Target::Flow(id) if !change.lines.is_empty() => (Part::Flow(id), format!("flow-{}", id.get())),
            Target::Flow(_) | Target::Languages | Target::Response(_) => continue,
        };
        change.take = can_take_back(live, draft, part).then(|| format!("/bot/changes/{code}?{shown}"));
    }
}

/// La phrase d'un changement annulé ; `fix` : il reste quelque chose à corriger avant la mise en ligne.
pub(crate) fn done(fix: bool) -> &'static str {
    if fix { "take-done-fix" } else { "take-done" }
}

pub(crate) async fn take(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    Path(code): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    let Ok(cap) = can_edit_bot(&principal) else { return not_found() };
    let query = query.unwrap_or_default();
    let number = |name| field(query.as_bytes(), name).parse::<u64>().ok();
    let (Some(part), Some(live), Some(revision)) = (part(&code), number("live"), number("revision")) else {
        return not_found();
    };
    let Some(op) = fresh_op() else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
    let done = async {
        let mut conn = state.pool.acquire().await?;
        bot_take_back::take(&mut conn, &cap, op, (part, Shown { live, revision }), state.clock.now()).await
    };
    let told = match done.await {
        Ok(()) => "taken=1".to_owned(),
        Err(BotStoreError::NoUndo) => "refused=take-first".to_owned(),
        Err(error) => match refusal(&error) {
            Some(told) => format!("refused={told}"),
            None => {
                tracing::error!(%error, "annuler un changement du bot : erreur");
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
        },
    };
    reread(asked(Some(&query)).as_deref(), Some(told))
}

#[cfg(test)]
mod tests {
    use domain::bot::graph::{BlockId, FlowId, Part};

    use super::{done, part};

    #[test]
    fn ac_p5_t6_part_of_the_bot_is_read_from_the_address() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(part("block-12"), Some(Part::Block(BlockId::new(12)?)));
        assert_eq!(part("flow-3"), Some(Part::Flow(FlowId::new(3)?)));
        for bad in ["block-0", "flow-0", "block-x", "block", "response-1", ""] {
            assert_eq!(part(bad), None, "{bad}");
        }
        assert_eq!((done(false), done(true)), ("take-done", "take-done-fix"));
        Ok(())
    }
}
