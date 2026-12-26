//! Page `/bot` (P5-T11, P5-T5a, BOT §16 et §17) : un parcours du bot, dessiné et en liste, et le panneau du bloc choisi. En
//! lecture seule : la version en ligne pour qui voit le bot (`CanSeeBot`, D7), les changements en attente pour qui le suit
//! (`CanFollowBot`, D8). Tant que le bot est vide, le bot d'exemple, dit comme tel.
//! `waqf-canevas.js` place les blocs aux coordonnées écrites ici, `waqf-editeur.js` montre le panneau, la liste et la
//! recherche ; sans eux, la page est une liste.

use askama::Template;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::Locale;
use domain::authz::{CanFollowBot, CanSeeBot, can_follow_bot, can_handle_lists, can_see_bot};
use domain::bot::Label;
use domain::bot::graph::{Flow, FlowId, FlowKind, Graph};
use domain::bot::graph_ready::GraphFinding;
use domain::response::AllowedLinks;
use kb::bot_format::{CitedResponse, GraphExchange, read_graph};
use sqlx::PgConnection;
use store::bot_live::{Online, online};
use store::bot_review::check_draft;

use crate::bot_canvas::{Canvas, Names, Reader, draw};
use crate::bot_faults::{Faults, Told, languages};
use crate::bot_names::{Cited, ReadError, cited_responses};
use crate::bot_page::{EXAMPLE, LANGUAGES, Source};
use crate::bot_panel::{Go, Sheet};
use crate::bot_plan::{Line, Note, Row};
use crate::bot_preview::language;
use crate::inbox::Nav;
use crate::session::Signed;
use crate::{AppState, assets, i18n, render, with_nav};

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
    /// Endroits à corriger.
    wrong: usize,
}

/// Le parcours choisi, sous ses trois formes.
struct Drawn {
    canvas: Canvas,
    plan: Vec<Line>,
    sheets: Vec<Sheet>,
    wrong: Vec<Go>,
}

impl Drawn {
    /// Un renvoi ne répète pas ce que dit la ligne du bloc.
    fn is_wrong(&self, id: &u32, note: &Option<Note>) -> bool {
        *note != Some(Note::Again) && self.wrong.iter().any(|block| block.id == *id)
    }
}

/// Ce qui est à corriger avant la mise en ligne (P5-T11d) : dit pour les changements en attente seulement.
enum Check {
    No,
    /// Un texte cité ne se lit plus : on ne sait pas.
    Failed,
    /// Le total du parcours et du bot entier, et leurs phrases ; celles d'un bloc sont dans le bloc.
    Done {
        count: usize,
        told: Vec<Told>,
        languages: String,
    },
}

/// Les langues servies et les constats ; sans constats, un texte cité ne se lit plus.
type Findings = (Vec<Locale>, Option<Vec<GraphFinding>>);

fn check(found: Option<&Findings>, faults: &Faults, flow: Option<&Flow>, tr: &i18n::Tr<'_>) -> Check {
    let (Some((served, findings)), Some(flow)) = (found, flow) else { return Check::No };
    if findings.is_none() {
        return Check::Failed;
    }
    let own = faults.flows.get(&flow.id).cloned().unwrap_or_default();
    let count = faults.bot.errors.len() + faults.count(flow);
    Check::Done { count, told: vec![faults.bot.clone(), own], languages: languages(served, tr) }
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
    /// Qui traite les demandes lit aussi les listes sans demande.
    lists: bool,
    /// Une réponse s'ouvre dans la bibliothèque : ni celle de l'exemple, ni pour un observateur.
    opens: bool,
    flows: Vec<FlowLink>,
    check: Check,
    drawn: Option<Drawn>,
    /// Parcours et langue de l'aperçu : les changements en attente seulement.
    preview: Option<(u32, &'static str)>,
}

/// Ce que la page lit en base ; les libellés attendent la langue de l'écran.
struct Read {
    shown: Shown,
    graph: Option<Graph>,
    cited: Cited,
    /// Aucun pour l'exemple et pour la version en ligne.
    found: Option<Findings>,
}

async fn pending(
    conn: &mut PgConnection,
    cap: &CanFollowBot,
    allowed: &AllowedLinks,
) -> Result<(Shown, Graph, Vec<CitedResponse>, Option<Findings>), ReadError> {
    // Un bot jamais mis en ligne se prépare dans toutes les langues de la page publique.
    let first: Vec<Locale> = LANGUAGES.iter().filter_map(|(code, ..)| Locale::parse(code).ok()).collect();
    // Pas de brouillon, ou plus aucun parcours : l'exemple.
    let checked = check_draft(conn, cap, &first, allowed).await?;
    let Some(checked) = checked.filter(|c| !c.draft.graph().flows().is_empty()) else {
        let example = read_graph(EXAMPLE, &AllowedLinks::default(), &Label::parse("Exemple")?)?;
        return Ok((Shown::Example, example.draft().graph().clone(), example.responses().to_vec(), None));
    };
    let graph = checked.draft.graph().clone();
    let ids: Vec<_> = graph.flows().iter().flat_map(|f| &f.blocks).filter_map(|b| b.kind.response()).collect();
    // Un texte de la bibliothèque ne se lit plus : le reste du bot se montre.
    let responses = if checked.findings.is_some() { cited_responses(conn, &ids).await? } else { Vec::new() };
    Ok((Shown::Pending, graph, responses, Some((checked.languages, checked.findings))))
}

fn version(exchange: &GraphExchange, running: bool, served: bool) -> (Shown, Option<Graph>, Vec<CitedResponse>) {
    let shown = match (running, served) {
        (true, true) => Shown::Running,
        (true, false) => Shown::Closed,
        (false, _) => Shown::Stopped,
    };
    (shown, Some(exchange.draft().graph().clone()), exchange.responses().to_vec())
}

/// Quelle version lire, avec le droit de la lire.
enum Wanted {
    Pending(CanFollowBot),
    Live(CanSeeBot),
}

/// L'erreur ne porte aucun texte du bot.
async fn read(state: &AppState, wanted: Wanted) -> Result<Read, ReadError> {
    // Le lecteur du journal d'abord : en panne, il ne retient aucune connexion de l'équipe.
    let mut reader = match state.reports.as_ref().filter(|_| matches!(wanted, Wanted::Live(_))) {
        Some(reports) => Some(reports.acquire().await?),
        None => None,
    };
    let mut conn = state.pool.acquire().await?;
    let allowed = &state.settings.allowed_links;
    let mut found = None;
    let (shown, graph, responses) = match wanted {
        Wanted::Pending(follows) => {
            let (shown, graph, responses, findings) = pending(&mut conn, &follows, allowed).await?;
            found = findings;
            (shown, Some(graph), responses)
        }
        Wanted::Live(sees) => match online(&mut conn, reader.as_deref_mut(), &sees, allowed).await? {
            Online::NoVersion => (Shown::NoVersion, None, Vec::new()),
            Online::Refused => (Shown::Refused, None, Vec::new()),
            Online::Version { running, exchange } => {
                version(&exchange, running, matches!(state.bot, Some(Source::Live(_))))
            }
        },
    };
    let graphs: Vec<&Graph> = graph.iter().collect();
    let cited = Cited::around(&mut conn, responses, &graphs).await?;
    Ok(Read { shown, graph, cited, found })
}

fn drawn(graph: &Graph, flow: FlowId, names: &Names, faults: &Faults, tr: &i18n::Tr<'_>) -> Option<Drawn> {
    let reader = Reader::new(graph, flow, names, tr)?;
    let wrong = faults.wrong(reader.flow).into_iter().map(|block| reader.go(block)).collect();
    Some(Drawn { canvas: draw(&reader, faults)?, plan: reader.plan(), sheets: reader.sheets(faults), wrong })
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let Ok(sees) = can_see_bot(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let query = || url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes());
    let cap = can_follow_bot(&principal).ok();
    let follows = cap.is_some();
    let lists = can_handle_lists(&principal).is_ok();
    let live = !follows || query().any(|(name, value)| name == "version" && value == "live");
    let wanted = cap.filter(|_| !live).map_or(Wanted::Live(sees), Wanted::Pending);
    let read = match read(&state, wanted).await {
        Ok(read) => read,
        Err(error) => {
            tracing::error!(%error, "éditeur du bot : erreur");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let Read { shown, graph, cited, found } = read;
    // Un parcours supprimé depuis : le premier.
    let wanted = query().filter(|(name, _)| name == "flow").find_map(|(_, flow)| flow.parse().ok());
    let listed = graph.as_ref().map_or(&[][..], Graph::flows);
    let chosen = listed.iter().find(|f| Some(f.id.get()) == wanted).or_else(|| listed.first());
    let flow = chosen.map(|f| f.id);
    with_nav(&state, &headers, &principal, "/bot", |tr, csrf_token, nav| {
        let names = cited.names(&tr);
        let findings = found.as_ref().and_then(|(_, findings)| findings.as_deref());
        let checked = found.as_ref().map(|(languages, _)| languages.as_slice()).unwrap_or_default();
        let faults = Faults::new(findings.unwrap_or_default(), checked, &tr);
        let drawn = graph.as_ref().zip(flow).and_then(|(graph, flow)| drawn(graph, flow, &names, &faults, &tr));
        let check = check(found.as_ref(), &faults, chosen, &tr);
        let preview = drawn.as_ref().zip(flow).filter(|_| !live).map(|(_, id)| (id.get(), language(None, tr.lang())));
        let flows = listed.iter().map(|f| FlowLink {
            id: f.id.get(),
            name: f.name.as_str().to_owned(),
            sub: matches!(f.kind, FlowKind::Sub { .. }),
            here: Some(f.id) == flow,
            wrong: faults.count(f),
        });
        let (flows, says) = (flows.collect(), tr.msg(shown.says()));
        let opens = follows && shown != Shown::Example;
        render(&Page { tr, nav, csrf_token, says, live, follows, lists, opens, flows, check, drawn, preview })
    })
    .await
}
