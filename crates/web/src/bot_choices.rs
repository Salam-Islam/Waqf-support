//! Ce qu'un bloc du bot va chercher ailleurs (P5-T7d, BOT §17) : une réponse de la bibliothèque, un article du centre d'aide, une
//! liste, un classement ; ou ailleurs dans le bot : un sous-parcours, une de ses sorties. `GET /bot/choices?kind=` donne ce qui peut servir aujourd'hui, par son nom ; le geste qui suit est
//! vérifié contre la même liste ([`offered`]) : on n'y met rien d'archivé, de privé ni de pas publié.

use askama::Template;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::authz::can_edit_bot;
use domain::bot::graph::{Filing, FlowId, FlowKind};
use domain::catalogue::CatalogueKind;
use domain::conversation::Priority;
use sqlx::PgConnection;
use store::{articles, bot, bot_lists, catalogue, responses, tags};

use crate::bot_canvas::priority_key;
use crate::bot_fields::filing_code;
use crate::bot_names::{ReadError, titles};
use crate::bot_new::New;
use crate::conversation_page::label_in;
use crate::i18n::Tr;
use crate::session::Signed;
use crate::{AppState, no_store, render};

/// La sortie choisie : `rang:nom`. Le nom fait refuser une liste lue avant qu'une sortie soit retirée.
pub(crate) fn sub_end(choice: &str) -> Option<(usize, &str)> {
    let (rank, name) = choice.split_once(':')?;
    Some((rank.parse().ok()?, name))
}

/// Un choix : ce que la page renvoie, et son nom.
type Choice = (String, String);

/// Rien pour une sorte de bloc qui ne va rien chercher.
/// `flow` : le parcours du bloc, qui décide des sorties et des sous-parcours offerts.
pub(crate) async fn offered(
    conn: &mut PgConnection,
    new: New,
    flow: Option<FlowId>,
    tr: &Tr<'_>,
) -> Result<Vec<Choice>, ReadError> {
    let named = |name: &str, label: &str| format!("{}{}{label}", tr.msg(name), tr.colon());
    Ok(match new {
        New::Answer => {
            let rows = responses::public_titles(conn).await?.into_iter();
            rows.map(|(id, title)| (id.as_uuid().to_string(), title)).collect()
        }
        New::Article => {
            let titles = titles(articles::all_live_titles(conn).await?, tr.lang());
            let mut choices: Vec<Choice> = titles.into_iter().map(|(id, t)| (id.as_uuid().to_string(), t)).collect();
            choices.sort_by_key(|(_, title)| title.to_lowercase());
            choices
        }
        New::List => {
            let lists = bot_lists::lists(conn).await?.into_iter().filter(|list| !list.archived);
            lists.map(|list| (list.id.as_uuid().to_string(), list.name.as_str().to_owned())).collect()
        }
        New::Mark => {
            let tags = tags::list(conn).await?.into_iter().filter(|tag| tag.state == tags::TagState::Active);
            let tags =
                tags.map(|t| (filing_code(&Filing::Tag(t.id)), named("canvas-tag", label_in(&t.labels, tr.lang()))));
            let sold = |item: &catalogue::CatalogueItem| item.kind == CatalogueKind::Product && !item.retired;
            let products = catalogue::list(conn).await?.into_iter().filter(sold).map(|p| {
                let label = named("canvas-product", label_in(&p.labels, tr.lang()));
                (filing_code(&Filing::Product(p.code)), label)
            });
            let priorities = Priority::ALL
                .map(|p| (filing_code(&Filing::Priority(p)), named("canvas-priority", &tr.msg(priority_key(p)))));
            tags.chain(products).chain(priorities).collect()
        }
        New::Call | New::End => {
            let Some(draft) = bot::draft(conn).await? else { return Ok(Vec::new()) };
            let flows = draft.graph().flows();
            let Some(here) = flows.iter().find(|f| Some(f.id) == flow).filter(|f| new.fits(f, draft.graph())) else {
                return Ok(Vec::new());
            };
            match &here.kind {
                FlowKind::Sub { exits } => exits
                    .iter()
                    .enumerate()
                    .map(|(n, exit)| (format!("{n}:{}", exit.as_str()), exit.as_str().to_owned()))
                    .collect(),
                FlowKind::Main(_) | FlowKind::Default => {
                    let subs = flows.iter().filter(|flow| matches!(flow.kind, FlowKind::Sub { .. }));
                    subs.map(|flow| (flow.id.get().to_string(), flow.name.as_str().to_owned())).collect()
                }
            }
        }
        New::Message | New::Buttons | New::Question | New::Link | New::Video | New::Image | New::Team => Vec::new(),
    })
}

#[derive(Template)]
#[template(path = "bot_choices.html")]
struct Page {
    choices: Vec<Choice>,
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if can_edit_bot(&principal).is_err() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let query = uri.query().unwrap_or_default().as_bytes();
    let asked = |wanted: &str| url::form_urlencoded::parse(query).find(|(name, _)| name == wanted).map(|(_, v)| v);
    let flow = asked("flow").and_then(|flow| FlowId::new(flow.parse().ok()?).ok());
    let Some(new) = asked("kind").and_then(|kind| New::parse(&kind)).filter(|new| new.chooses()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let tr = state.i18n.negotiate(&headers);
    let choices = async { offered(&mut *state.pool.acquire().await?, new, flow, &tr).await };
    match choices.await {
        Ok(choices) => no_store(render(&Page { choices })),
        Err(error) => {
            tracing::error!(%error, "choix d'un bloc du bot : erreur");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
