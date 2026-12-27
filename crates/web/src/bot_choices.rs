//! Ce qu'un bloc du bot va chercher ailleurs (P5-T7d, BOT §17) : une réponse de la bibliothèque, un article du centre d'aide, une
//! liste, un classement. `GET /bot/choices?kind=` donne ce qui peut servir aujourd'hui, par son nom ; le geste qui suit est
//! vérifié contre la même liste ([`offered`]) : on n'y met rien d'archivé, de privé ni de pas publié.

use askama::Template;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::authz::can_edit_bot;
use domain::bot::graph::Filing;
use domain::catalogue::CatalogueKind;
use domain::conversation::Priority;
use sqlx::PgConnection;
use store::{articles, bot_lists, catalogue, responses, tags};

use crate::bot_canvas::priority_key;
use crate::bot_fields::filing_code;
use crate::bot_names::{ReadError, titles};
use crate::bot_new::New;
use crate::conversation_page::label_in;
use crate::i18n::Tr;
use crate::session::Signed;
use crate::{AppState, no_store, render};

/// Un choix : ce que la page renvoie, et son nom.
type Choice = (String, String);

/// Rien pour une sorte de bloc qui ne va rien chercher.
pub(crate) async fn offered(conn: &mut PgConnection, new: New, tr: &Tr<'_>) -> Result<Vec<Choice>, ReadError> {
    let named = |name: &str, label: &str| format!("{} : {label}", tr.msg(name));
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
    let mut query = url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes());
    let kind = query.find(|(name, _)| name == "kind").map(|(_, kind)| kind);
    let Some(new) = kind.and_then(|kind| New::parse(&kind)).filter(|new| new.chooses()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let tr = state.i18n.negotiate(&headers);
    let choices = async { offered(&mut *state.pool.acquire().await?, new, &tr).await };
    match choices.await {
        Ok(choices) => no_store(render(&Page { choices })),
        Err(error) => {
            tracing::error!(%error, "choix d'un bloc du bot : erreur");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
