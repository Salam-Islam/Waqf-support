//! Page `/bot` (P5-T11, P5-T5a, BOT §16 et §17) : un parcours du bot, dessiné, et le panneau du bloc choisi. En
//! lecture seule : la version en ligne pour qui voit le bot (`CanSeeBot`, D7), les changements en attente pour qui le suit
//! (`CanFollowBot`, D8). Tant que le bot est vide, le bot d'exemple, dit comme tel.
//! `waqf-canevas.js` place les blocs aux coordonnées écrites ici, `waqf-editeur.js` montre le panneau ; sans eux, la page est une liste.

use std::collections::BTreeMap;

use askama::Template;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::authz::{can_follow_bot, can_see_bot};
use domain::bot::Label;
use domain::bot::graph::{BlockKind, FlowId, FlowKind, Graph};
use domain::response::AllowedLinks;
use domain::{ArticleId, Locale};
use kb::bot_format::{CitedResponse, GraphExchange, read_graph};
use sqlx::PgConnection;
use store::bot_live::{Online, online};
use store::{articles, bot, catalogue, responses, tags};

use crate::bot_canvas::{Canvas, Names, Reader, draw};
use crate::bot_page::{EXAMPLE, Source};
use crate::bot_panel::Sheet;
use crate::conversation_page::label_in;
use crate::inbox::Nav;
use crate::session::Signed;
use crate::{AppState, assets, i18n, render, with_nav};

type Failure = Box<dyn std::error::Error + Send + Sync>;

/// Ce que montre la page.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shown {
    /// Le bot est vide : ceci est l'exemple.
    Example,
    Pending,
    Running,
    /// En ligne, mais le réglage `bot_source` ne la sert pas au public.
    Closed,
    /// Dernière version en ligne d'un bot arrêté.
    Stopped,
    NoVersion,
    Refused,
}

impl Shown {
    fn says(self) -> &'static str {
        match self {
            Self::Example => "canvas-example",
            Self::Pending => "canvas-draft",
            Self::Running => "canvas-running",
            Self::Closed => "canvas-closed",
            Self::Stopped => "canvas-stopped",
            Self::NoVersion => "canvas-no-version",
            Self::Refused => "canvas-refused",
        }
    }
}

struct FlowLink {
    id: u32,
    name: String,
    sub: bool,
    here: bool,
}

/// Le parcours choisi, et le panneau de ses blocs.
struct Drawn {
    canvas: Canvas,
    sheets: Vec<Sheet>,
}

#[derive(Template)]
#[template(path = "bot_editor.html")]
struct Page<'a> {
    tr: i18n::Tr<'a>,
    nav: Nav,
    csrf_token: String,
    says: String,
    /// La version en ligne plutôt que les changements en attente ; seul qui suit le bot (`follows`) choisit.
    live: bool,
    follows: bool,
    /// Une réponse s'ouvre dans la bibliothèque : ni celle de l'exemple, ni pour un observateur.
    opens: bool,
    flows: Vec<FlowLink>,
    drawn: Option<Drawn>,
}

/// Ce que la page lit en base ; les libellés attendent la langue de l'écran.
struct Read {
    shown: Shown,
    graph: Option<Graph>,
    responses: Vec<CitedResponse>,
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

async fn pending(conn: &mut PgConnection) -> Result<(Shown, Graph, Vec<CitedResponse>), Failure> {
    // Pas de brouillon, ou plus aucun parcours : l'exemple.
    let Some(draft) = bot::draft(conn).await?.filter(|d| !d.graph().flows().is_empty()) else {
        let example = read_graph(EXAMPLE, &AllowedLinks::default(), &Label::parse("Exemple")?)?;
        return Ok((Shown::Example, example.draft().graph().clone(), example.responses().to_vec()));
    };
    let graph = draft.graph().clone();
    let cited: Vec<_> = graph.flows().iter().flat_map(|f| &f.blocks).filter_map(|b| b.kind.response()).collect();
    let cited = responses::read(conn, &cited).await?.into_iter().map(|r| CitedResponse {
        id: r.id,
        title: r.title,
        official: r.official,
        texts: r.revisions.into_iter().map(|t| (t.lang, t.translation.common().clone())).collect(),
    });
    Ok((Shown::Pending, graph, cited.collect()))
}

fn version(exchange: &GraphExchange, running: bool, served: bool) -> (Shown, Option<Graph>, Vec<CitedResponse>) {
    let shown = match (running, served) {
        (true, true) => Shown::Running,
        (true, false) => Shown::Closed,
        (false, _) => Shown::Stopped,
    };
    (shown, Some(exchange.draft().graph().clone()), exchange.responses().to_vec())
}

/// L'erreur ne porte aucun texte du bot.
async fn read(state: &AppState, live: Option<domain::authz::CanSeeBot>) -> Result<Read, Failure> {
    // Le lecteur du journal d'abord : en panne, il ne retient aucune connexion de l'équipe.
    let mut reader = match state.reports.as_ref().filter(|_| live.is_some()) {
        Some(reports) => Some(reports.acquire().await?),
        None => None,
    };
    let mut conn = state.pool.acquire().await?;
    let (shown, graph, responses) = match live {
        None => {
            let (shown, graph, responses) = pending(&mut conn).await?;
            (shown, Some(graph), responses)
        }
        Some(sees) => match online(&mut conn, reader.as_deref_mut(), &sees, &state.settings.allowed_links).await? {
            Online::NoVersion => (Shown::NoVersion, None, Vec::new()),
            Online::Refused => (Shown::Refused, None, Vec::new()),
            Online::Version { running, exchange } => {
                version(&exchange, running, matches!(state.bot, Some(Source::Live(_))))
            }
        },
    };
    let tags = tags::list(&mut conn).await?;
    let products = catalogue::list(&mut conn).await?;
    let article = |kind: &BlockKind| if let BlockKind::Article { article, .. } = kind { Some(*article) } else { None };
    let blocks = graph.iter().flat_map(Graph::flows).flat_map(|f| &f.blocks);
    let cited: Vec<ArticleId> = blocks.filter_map(|b| article(&b.kind)).collect();
    let articles = articles::live_titles(&mut conn, &cited).await?;
    Ok(Read { shown, graph, responses, tags, products, articles })
}

fn drawn(graph: &Graph, flow: FlowId, names: &Names, tr: &i18n::Tr<'_>) -> Option<Drawn> {
    let reader = Reader::new(graph, flow, names, tr)?;
    Some(Drawn { canvas: draw(&reader)?, sheets: reader.sheets() })
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let Ok(sees) = can_see_bot(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let query = || url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes());
    let follows = can_follow_bot(&principal).is_ok();
    let live = !follows || query().any(|(name, value)| name == "version" && value == "live");
    let read = match read(&state, live.then_some(sees)).await {
        Ok(read) => read,
        Err(error) => {
            tracing::error!(%error, "éditeur du bot : erreur");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let Read { shown, graph, responses, tags, products, articles } = read;
    // Un parcours supprimé depuis : le premier.
    let wanted = query().filter(|(name, _)| name == "flow").find_map(|(_, flow)| flow.parse().ok());
    let listed = graph.as_ref().map_or(&[][..], Graph::flows);
    let flow = listed.iter().find(|f| Some(f.id.get()) == wanted).or_else(|| listed.first()).map(|f| f.id);
    with_nav(&state, &headers, &principal, "/bot", |tr, csrf_token, nav| {
        let text = |r: &CitedResponse| r.texts.iter().map(|(l, text)| (*l, text.authored())).collect();
        let names = Names {
            texts: responses.iter().map(|r| (r.id, text(r))).collect(),
            responses: responses.into_iter().map(|r| (r.id, r.title.as_str().to_owned())).collect(),
            tags: tags.into_iter().map(|t| (t.id, label_in(&t.labels, tr.lang()).to_owned())).collect(),
            products: products
                .into_iter()
                .map(|p| (p.code.as_str().to_owned(), label_in(&p.labels, tr.lang()).to_owned()))
                .collect(),
            articles: titles(articles, tr.lang()),
        };
        let drawn = graph.as_ref().zip(flow).and_then(|(graph, flow)| drawn(graph, flow, &names, &tr));
        let flows = listed.iter().map(|f| FlowLink {
            id: f.id.get(),
            name: f.name.as_str().to_owned(),
            sub: matches!(f.kind, FlowKind::Sub { .. }),
            here: Some(f.id) == flow,
        });
        let (flows, says) = (flows.collect(), tr.msg(shown.says()));
        let opens = follows && shown != Shown::Example;
        render(&Page { tr, nav, csrf_token, says, live, follows, opens, flows, drawn })
    })
    .await
}
