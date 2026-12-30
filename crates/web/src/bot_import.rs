//! Page `/bot/import` (P5-T3f, BOT §8, D22) : importer un fichier dans les changements en attente. La clé d'accès signe
//! l'empreinte des octets choisis, `store::bot_exchange` la compare à ceux reçus. Le public ne voit rien : il ne lit que la
//! version en ligne. Un refus se dit par un code, jamais par une valeur du fichier.

use std::collections::BTreeMap;

use askama::Template;
use axum::Json;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::authz::{CanAdministerBot, can_administer_bot};
use domain::response::ResponseError;
use domain::{BotOpId, ResponseId, limits};
use kb::bot_format::FormatError;
use serde_json::json;
use store::bot::{self, BotStoreError};
use store::bot_exchange::{self, Gap, Import, Imported};
use store::bot_key::BotKey;
use store::responses::{self, ResponsesError};

use crate::bot_history::not_found;
use crate::bot_switch::{self, Lock};
use crate::inbox::Nav;
use crate::login::refused;
use crate::reauth::token;
use crate::reply_files::received;
use crate::session::Signed;
use crate::{AppState, assets, i18n, no_store, render, with_nav};

#[derive(Template)]
#[template(path = "bot_import.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    purpose: &'static str,
    /// Révision des changements en attente que l'import remplacerait ; `None` : il n'y en a pas.
    expected: Option<u64>,
    max: usize,
    lock: Option<Lock>,
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
) -> Response {
    if can_administer_bot(&principal).is_err() {
        return not_found();
    }
    let draft = async { bot::draft(&mut *state.pool.acquire().await?).await };
    let expected = match draft.await {
        Ok(draft) => draft.map(|draft| draft.revision()),
        Err(error) => {
            tracing::error!(%error, "import du bot : erreur");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let lock = match bot_switch::lock(&state, principal.agent()).await {
        Ok(lock) => lock,
        Err(error) => {
            tracing::error!(%error, "import du bot : erreur");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    with_nav(&state, &headers, &principal, "/bot", |tr, csrf_token, nav| {
        render(&Page { tr, nav, csrf_token, purpose: "bot_import", expected, max: limits::BOT_FILE_MAX_BYTES, lock })
    })
    .await
}

/// Identifiant de l'envoi, choisi par la page, et révision montrée (vide : aucune) ; `None` : adresse mal formée.
fn asked(uri: &Uri) -> Option<(BotOpId, Option<u64>)> {
    let query = uri.query().unwrap_or_default().as_bytes();
    let field = |name| url::form_urlencoded::parse(query).find(|(n, _)| n == name).map(|(_, value)| value);
    let expected = match &*field("expected")? {
        "" => None,
        revision => Some(revision.parse().ok()?),
    };
    Some((BotOpId::parse(&field("op")?).ok()?, expected))
}

fn gap_key(gap: Gap) -> &'static str {
    match gap {
        Gap::Empty => "bot-gap-empty",
        Gap::Archived => "bot-gap-archived",
        Gap::AgentsOnly => "bot-gap-agents",
        Gap::Texts => "bot-gap-texts",
        Gap::Email => "bot-gap-email",
        Gap::Title => "bot-gap-title",
        Gap::Official => "bot-gap-official",
    }
}

/// Le code d'un échec et, pour un refus que la page explique, le nom de son message.
fn failure(error: &BotStoreError) -> (StatusCode, Option<&'static str>) {
    let why = match error {
        BotStoreError::Conflict => return (StatusCode::CONFLICT, None),
        BotStoreError::Denied => return (StatusCode::FORBIDDEN, None),
        BotStoreError::TooLarge | BotStoreError::File(FormatError::TooLarge) => {
            return (StatusCode::PAYLOAD_TOO_LARGE, None);
        }
        BotStoreError::Busy => return (StatusCode::SERVICE_UNAVAILABLE, None),
        BotStoreError::TooManyGestures => "full",
        BotStoreError::KeyLocked => "locked",
        BotStoreError::File(FormatError::Response(ResponseError::LinkNotAllowed)) => "link",
        BotStoreError::File(
            FormatError::Syntax { .. }
            | FormatError::Shape { .. }
            | FormatError::FutureFormat
            | FormatError::UnknownFormat,
        ) => "format",
        BotStoreError::File(_) | BotStoreError::Response(ResponsesError::TooManyLanguages) => "content",
        _ => return (StatusCode::INTERNAL_SERVER_ERROR, None),
    };
    (StatusCode::UNPROCESSABLE_ENTITY, Some(why))
}

type Titles = BTreeMap<ResponseId, String>;

async fn run(
    state: &AppState,
    cap: &CanAdministerBot,
    key: BotKey<'_>,
    ask: Import<'_>,
) -> Result<(Imported, Titles), BotStoreError> {
    let mut conn = state.pool.acquire().await?;
    let links = state.links(&mut conn).await?;
    let done = bot_exchange::import(&mut conn, cap, key, ask, &links, state.clock.now()).await?;
    let ids: Vec<ResponseId> = done.gaps.iter().map(|(id, _)| *id).collect();
    let held = responses::read(&mut conn, &ids).await.map_err(BotStoreError::Response)?;
    Ok((done, held.into_iter().map(|r| (r.id, r.title.as_str().to_owned())).collect()))
}

/// 200 : importé, avec les écarts à régler à la main, dits dans la langue de l'écran.
pub(crate) async fn import(
    State(state): State<AppState>,
    Signed { session, principal }: Signed,
    headers: HeaderMap,
    uri: Uri,
    body: Body,
) -> Response {
    let Ok(cap) = can_administer_bot(&principal) else { return StatusCode::FORBIDDEN.into_response() };
    let Some((op, expected)) = asked(&uri) else { return StatusCode::BAD_REQUEST.into_response() };
    let Some(token) = token(&headers) else { return refused(&state, &headers) };
    // Mêmes places que les fichiers d'une réponse : la mémoire que prennent les envois a une seule borne.
    let Ok(_slot) = state.uploads.try_acquire() else { return StatusCode::TOO_MANY_REQUESTS.into_response() };
    let file = match received(body).await {
        Ok(file) => file,
        Err(refused) => return refused.into_response(),
    };
    let key = BotKey { session: &session, token: &token };
    let (done, titles) = match run(&state, &cap, key, Import { op, expected, file: &file }).await {
        Ok(done) => done,
        Err(BotStoreError::KeyRequired) => return refused(&state, &headers),
        Err(error) => {
            let (status, why) = failure(&error);
            // L'erreur ne porte aucune valeur du fichier : ligne et colonne au plus.
            if status == StatusCode::INTERNAL_SERVER_ERROR {
                tracing::error!(%error, "import du bot : erreur");
            } else {
                tracing::warn!(%error, "import du bot refusé");
            }
            return match why {
                Some(why) => (status, [("X-Waqf-Refused", why)]).into_response(),
                None => status.into_response(),
            };
        }
    };
    let tr = state.i18n.negotiate(&headers);
    let gap = |(id, gap): &(ResponseId, Gap)| {
        let title = titles.get(id).cloned().unwrap_or_else(|| tr.msg("bot-gap-unnamed"));
        (title, tr.msg(gap_key(*gap)))
    };
    let gaps: Vec<(String, String)> = done.gaps.iter().map(gap).collect();
    no_store(Json(json!({ "gaps": gaps })).into_response())
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use domain::response::ResponseError;
    use kb::bot_format::FormatError;
    use store::bot::BotStoreError;
    use store::bot_exchange::Gap;
    use store::responses::ResponsesError;

    use super::{failure, gap_key};

    #[test]
    fn ac_p5_t3_import_failures_named() {
        let refused = |why| (StatusCode::UNPROCESSABLE_ENTITY, Some(why));
        let file = BotStoreError::File;
        for (error, said) in [
            (BotStoreError::Conflict, (StatusCode::CONFLICT, None)),
            (BotStoreError::Denied, (StatusCode::FORBIDDEN, None)),
            (BotStoreError::TooLarge, (StatusCode::PAYLOAD_TOO_LARGE, None)),
            (file(FormatError::TooLarge), (StatusCode::PAYLOAD_TOO_LARGE, None)),
            (BotStoreError::Busy, (StatusCode::SERVICE_UNAVAILABLE, None)),
            (BotStoreError::TooManyGestures, refused("full")),
            (BotStoreError::KeyLocked, refused("locked")),
            (file(FormatError::Response(ResponseError::LinkNotAllowed)), refused("link")),
            (file(FormatError::Response(ResponseError::TooManyLinks)), refused("content")),
            (file(FormatError::Syntax { line: 1, column: 1 }), refused("format")),
            (file(FormatError::Shape { line: 1, column: 1 }), refused("format")),
            (file(FormatError::FutureFormat), refused("format")),
            (file(FormatError::UnknownFormat), refused("format")),
            (file(FormatError::Fields), refused("content")),
            (BotStoreError::Response(ResponsesError::TooManyLanguages), refused("content")),
            (BotStoreError::Response(ResponsesError::Corrupt), (StatusCode::INTERNAL_SERVER_ERROR, None)),
            (BotStoreError::Corrupt, (StatusCode::INTERNAL_SERVER_ERROR, None)),
        ] {
            assert_eq!(failure(&error), said, "{error}");
        }
        let keys = [Gap::Empty, Gap::Archived, Gap::AgentsOnly, Gap::Texts, Gap::Email, Gap::Title, Gap::Official];
        let keys: std::collections::BTreeSet<_> = keys.into_iter().map(gap_key).collect();
        assert_eq!(keys.len(), 7);
    }
}
