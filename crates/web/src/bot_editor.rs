//! Page `/bot` (P5-T11, BOT §16 et §17) : un parcours du bot, dessiné. En lecture seule : les changements en attente, pour qui
//! suit le bot (`CanFollowBot`, D8) ; 404 pour les autres. Tant que le bot est vide, le bot d'exemple, dit comme tel.
//! `waqf-canevas.js` place les blocs aux coordonnées écrites ici ; sans lui, la page est une liste.

use askama::Template;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use std::collections::BTreeMap;

use domain::authz::can_follow_bot;
use domain::bot::Label;
use domain::bot::graph::{BlockKind, FlowKind, Graph};
use domain::response::AllowedLinks;
use domain::{ArticleId, Locale, ResponseId};
use kb::bot_format::read_graph;
use store::{articles, bot, catalogue, responses, tags};

use crate::bot_canvas::{Canvas, Names, draw};
use crate::bot_page::EXAMPLE;
use crate::conversation_page::label_in;
use crate::inbox::Nav;
use crate::session::Signed;
use crate::{AppState, assets, i18n, render, with_nav};

struct FlowLink {
    id: u32,
    name: String,
    sub: bool,
    here: bool,
}

#[derive(Template)]
#[template(path = "bot_editor.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    /// Le bot est vide : ceci est l'exemple.
    example: bool,
    flows: Vec<FlowLink>,
    canvas: Canvas,
}

/// Ce que la page lit en base ; les libellés attendent la langue de l'écran.
struct Read {
    graph: Graph,
    example: bool,
    responses: Vec<(ResponseId, String)>,
    tags: Vec<tags::CatalogueTag>,
    products: Vec<catalogue::CatalogueItem>,
    articles: Vec<(ArticleId, Locale, String)>,
}

/// Le titre de chaque article dans la langue de l'écran, sinon en français, sinon dans la première.
fn titles(pages: Vec<(ArticleId, Locale, String)>, lang: &str) -> BTreeMap<ArticleId, String> {
    let rank = |locale: Locale| (locale.as_str() != lang, locale.as_str() != "fr");
    let mut best: BTreeMap<ArticleId, ((bool, bool), String)> = BTreeMap::new();
    for (id, locale, title) in pages {
        let rank = rank(locale);
        if best.get(&id).is_none_or(|(kept, _)| rank < *kept) {
            best.insert(id, (rank, title));
        }
    }
    best.into_iter().map(|(id, (_, title))| (id, title)).collect()
}

/// L'erreur ne porte aucun texte du bot.
async fn read(state: &AppState) -> Result<Read, Box<dyn std::error::Error + Send + Sync>> {
    let mut conn = state.pool.acquire().await?;
    // Pas de brouillon, ou plus aucun parcours : l'exemple.
    let Some(draft) = bot::draft(&mut conn).await?.filter(|d| !d.graph().flows().is_empty()) else {
        let name = Label::parse("Exemple")?;
        let example = read_graph(EXAMPLE, &AllowedLinks::default(), &name)?;
        let responses = example.responses().iter().map(|r| (r.id, r.title.as_str().to_owned())).collect();
        let graph = example.draft().graph().clone();
        return Ok(Read {
            graph,
            example: true,
            responses,
            tags: Vec::new(),
            products: Vec::new(),
            articles: Vec::new(),
        });
    };
    let graph = draft.graph().clone();
    let cited: Vec<ResponseId> =
        graph.flows().iter().flat_map(|f| &f.blocks).filter_map(|b| b.kind.response()).collect();
    let responses = responses::titles(&mut conn, &cited).await?;
    let tags = tags::list(&mut conn).await?;
    let products = catalogue::list(&mut conn).await?;
    let article = |kind: &BlockKind| if let BlockKind::Article { article, .. } = kind { Some(*article) } else { None };
    let cited: Vec<ArticleId> = graph.flows().iter().flat_map(|f| &f.blocks).filter_map(|b| article(&b.kind)).collect();
    let articles = articles::live_titles(&mut conn, &cited).await?;
    Ok(Read { graph, example: false, responses, tags, products, articles })
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if can_follow_bot(&principal).is_err() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let read = match read(&state).await {
        Ok(read) => read,
        Err(error) => {
            tracing::error!(%error, "éditeur du bot : erreur");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let Read { graph, example, responses, tags, products, articles } = read;
    // Un parcours supprimé depuis : le premier.
    let query = url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes());
    let wanted = query.filter(|(name, _)| name == "flow").find_map(|(_, flow)| flow.parse().ok());
    let listed = graph.flows();
    let Some(flow) = listed.iter().find(|f| Some(f.id.get()) == wanted).or_else(|| listed.first()).map(|f| f.id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    with_nav(&state, &headers, &principal, "/bot", |tr, csrf_token, nav| {
        let names = Names {
            responses: responses.into_iter().collect(),
            tags: tags.into_iter().map(|t| (t.id, label_in(&t.labels, tr.lang()).to_owned())).collect(),
            products: products
                .into_iter()
                .map(|p| (p.code.as_str().to_owned(), label_in(&p.labels, tr.lang()).to_owned()))
                .collect(),
            articles: titles(articles, tr.lang()),
        };
        let Some(canvas) = draw(&graph, flow, &names, &tr) else { return StatusCode::NOT_FOUND.into_response() };
        let flows = listed.iter().map(|f| FlowLink {
            id: f.id.get(),
            name: f.name.as_str().to_owned(),
            sub: matches!(f.kind, FlowKind::Sub { .. }),
            here: f.id == flow,
        });
        render(&Page { flows: flows.collect(), tr, nav, csrf_token, example, canvas })
    })
    .await
}
