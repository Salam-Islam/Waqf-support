//! Modifier le bot (P5-T7, BOT §17) : `POST /bot`, un geste à la fois. `domain` décide, `store::bot::apply` écrit, et la réponse
//! est la page entière, dessin, liste et panneau compris : l'écran ne montre que ce que le serveur a gardé. Un refus est une
//! phrase, dans la langue de la personne ; rien n'est écrit et sa saisie reste dans le champ.
//!
//! Un champ part avec ce qu'il contenait à l'ouverture (`was`) : deux personnes ne se gênent que sur le même champ, et rien
//! n'est écrasé sans être lu.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{CanEditBot, can_edit_bot};
use domain::bot::graph::{BlockId, BlockKind, Graph, GraphDraft, GraphError, GraphOp, GraphOpError};
use domain::{BotOpId, limits};
use sqlx::PgConnection;
use store::bot::{self, BotStoreError};

use crate::bot_fields::{Field, Questions, Refused, changed, value};
use crate::session::Signed;
use crate::{AppState, bot_editor, no_store};

/// Ce que demande la page. Champs manquants ou illisibles : la page n'est pas la nôtre, ou elle est trop vieille.
enum Asked {
    Set { block: BlockId, field: Field, was: String, typed: String },
}

impl Asked {
    fn read(form: &[u8]) -> Option<(BotOpId, Self)> {
        let field = |wanted: &str| url::form_urlencoded::parse(form).find(|(name, _)| name == wanted).map(|(_, v)| v);
        let op = BotOpId::parse(&field("op")?).ok()?;
        let asked = match field("gesture")?.as_ref() {
            "set" => Self::Set {
                block: BlockId::new(field("block")?.parse().ok()?).ok()?,
                field: Field::parse(&field("field")?)?,
                was: field("was")?.into_owned(),
                typed: field("value")?.into_owned(),
            },
            _ => return None,
        };
        Some((op, asked))
    }
}

/// Un geste non écrit : le code de la réponse et la clé de sa phrase.
#[derive(Debug, PartialEq, Eq)]
struct Refusal(StatusCode, &'static str);

impl From<Refused> for Refusal {
    fn from(Refused(key): Refused) -> Self {
        Self(StatusCode::UNPROCESSABLE_ENTITY, key)
    }
}

impl From<BotStoreError> for Refusal {
    fn from(error: BotStoreError) -> Self {
        let refused = |key| Self(StatusCode::UNPROCESSABLE_ENTITY, key);
        match error {
            BotStoreError::Edit(GraphOpError::Graph(GraphError::AnswerName(_))) => refused("gesture-name-taken"),
            BotStoreError::Edit(_) => refused("gesture-refused"),
            BotStoreError::TooLarge => refused("gesture-too-large"),
            BotStoreError::TooManyGestures => refused("gesture-too-many"),
            BotStoreError::Conflict | BotStoreError::NoDraft => GONE,
            // D'autres écrivent en même temps : la page redemande seule.
            BotStoreError::Busy => Self(StatusCode::SERVICE_UNAVAILABLE, "gesture-failed"),
            error => {
                tracing::error!(%error, "modification du bot : erreur");
                Self(StatusCode::INTERNAL_SERVER_ERROR, "gesture-failed")
            }
        }
    }
}

/// Le champ, ou son bloc, n'est plus celui que montrait la page.
const GONE: Refusal = Refusal(StatusCode::CONFLICT, "gesture-changed");

fn kind_of(graph: &Graph, id: BlockId) -> Option<&BlockKind> {
    let mut blocks = graph.flows().iter().flat_map(|flow| &flow.blocks);
    blocks.find(|block| block.id == id).map(|block| &block.kind)
}

/// Le geste à écrire dans `draft` ; `None` : c'est déjà fait (renvoi après une coupure, ou même texte).
fn plan(draft: &GraphDraft, asked: &Asked, state: &AppState) -> Result<Option<GraphOp>, Refusal> {
    let Asked::Set { block, field, was, typed } = asked;
    let questions = Questions::of(draft.graph());
    let kind = kind_of(draft.graph(), *block).ok_or(GONE)?;
    let now = value(kind, *field, &questions).ok_or(GONE)?;
    let after = changed(kind, *field, typed, (&questions, &state.settings.allowed_links));
    if after.as_ref() == Ok(kind) {
        return Ok(None);
    }
    if now != *was {
        return Err(GONE);
    }
    Ok(Some(GraphOp::SetBlock { id: *block, kind: after? }))
}

async fn write(
    conn: &mut PgConnection,
    (state, cap): (&AppState, &CanEditBot),
    (op, asked): (BotOpId, &Asked),
) -> Result<(), Refusal> {
    for _ in 0..limits::BOT_VERSION_WRITE_TRIES_MAX {
        let draft = bot::draft(conn).await?.ok_or(GONE)?;
        let Some(edit) = plan(&draft, asked, state)? else { return Ok(()) };
        match bot::apply(conn, cap, op, draft.revision(), edit, state.clock.now()).await {
            Ok(_) => return Ok(()),
            // Écrit ailleurs entre la lecture et l'écriture : le geste se décide de nouveau.
            Err(BotStoreError::Conflict | BotStoreError::Busy) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(BotStoreError::Busy.into())
}

pub(crate) async fn gesture(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let Ok(cap) = can_edit_bot(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let Some((op, asked)) = Asked::read(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let done = async {
        let mut conn = state.pool.acquire().await.map_err(BotStoreError::from)?;
        write(&mut conn, (&state, &cap), (op, &asked)).await
    };
    if let Err(Refusal(status, key)) = done.await {
        return no_store((status, state.i18n.negotiate(&headers).msg(key)).into_response());
    }
    let Ok(query) = std::str::from_utf8(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    bot_editor::show(&state, &principal, &headers, query).await
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use domain::bot::graph::GraphOpError;
    use store::bot::BotStoreError;

    use super::{GONE, Refusal};

    /// Ce que l'équipe peut corriger est un refus expliqué ; seul le reste est une panne.
    #[test]
    fn ac_p5_t7_store_refusals_told_apart() {
        let refused = StatusCode::UNPROCESSABLE_ENTITY;
        for (error, status, key) in [
            (BotStoreError::Edit(GraphOpError::Unknown), refused, "gesture-refused"),
            (BotStoreError::TooLarge, refused, "gesture-too-large"),
            (BotStoreError::TooManyGestures, refused, "gesture-too-many"),
            (BotStoreError::Busy, StatusCode::SERVICE_UNAVAILABLE, "gesture-failed"),
            (BotStoreError::Corrupt, StatusCode::INTERNAL_SERVER_ERROR, "gesture-failed"),
        ] {
            assert_eq!(Refusal::from(error), Refusal(status, key));
        }
        assert_eq!(Refusal::from(BotStoreError::Conflict), GONE);
        assert_eq!(Refusal::from(BotStoreError::NoDraft), GONE);
    }
}
