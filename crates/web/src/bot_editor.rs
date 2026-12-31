//! Page `/bot` (P5-T11, P5-T5a, P5-T7, BOT §16 et §17) : un parcours du bot, dessiné et en liste, et le panneau du bloc choisi :
//! la version en ligne pour qui voit le bot (`CanSeeBot`, D7), les changements en attente pour qui le suit (`CanFollowBot`,
//! D8), et les champs du panneau pour qui le modifie (`CanEditBot`, D10 ; écriture dans `web::bot_gesture`). Un bot vide ne montre aucun dessin ; le bot d'exemple a sa page (`version=example`), dite comme telle.
//! `waqf-canevas.js` place les blocs aux coordonnées écrites ici, `waqf-editeur.js` montre le panneau, la liste et la
//! recherche ; sans eux, la page est une liste.

use askama::Template;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use domain::authz::{
    CanFollowBot, CanSeeBot, Principal, can_administer_bot, can_edit_bot, can_follow_bot, can_handle_lists,
    can_publish_bot, can_see_bot,
};
use domain::bot::Label;
use domain::bot::graph::risk::Shown as Side;
use domain::bot::graph::{Flow, FlowId, FlowKind, Graph};
use domain::bot::graph_ready::GraphFinding;
use domain::response::AllowedLinks;
use domain::{Locale, ResponseId};
use kb::bot_format::{CitedResponse, GraphExchange, read_graph};
use sqlx::PgConnection;
use store::bot;
use store::bot_history::{self, Content, Kept};
use store::bot_layout::{self, Offsets};
use store::bot_live::{Online, online};
use store::bot_notes::{self, Notes};
use store::bot_presence;
use store::bot_review::{check_draft, late};
use store::bot_undo;
use store::responses::{LateTranslation, ResponsesError};

use crate::bot_canvas::{Canvas, Look, Names, Reader, draw};
use crate::bot_changes::Change;
use crate::bot_faults::{Faults, Told, languages};
use crate::bot_figures::{self, Recent};
use crate::bot_layers::{Before, Layer, Mark, Shades};
use crate::bot_names::{Cited, ReadError, cited_responses};
use crate::bot_new::New;
use crate::bot_page::{EXAMPLE, LANGUAGES, Source};
use crate::bot_panel::{Control, Edits, Go, Sheet};
use crate::bot_plan::{Line, Note, Row};
use crate::bot_preview::language;
use crate::bot_todo::reminder;
use crate::inbox::Nav;
use crate::session::{Reread, Signed};
use crate::{AppState, assets, i18n, render, with_nav};

/// Ce que montre la page.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shown {
    /// Ni brouillon ni parcours : aucun dessin, que l'on prendrait pour le sien.
    Empty,
    /// Le bot d'exemple, demandé par son adresse seulement.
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
            Self::Empty => "canvas-empty",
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
    shades: Shades,
}

impl Drawn {
    fn mark(&self, id: &u32) -> Option<&Mark> {
        self.canvas.cards.iter().find(|card| card.id == *id)?.mark.as_ref()
    }

    fn note(&self, id: &u32) -> Option<&str> {
        self.canvas.cards.iter().find(|card| card.id == *id)?.note.as_deref()
    }

    fn changes(&self, id: &u32) -> Option<&Vec<Change>> {
        self.shades.blocks.get(id)
    }

    fn figures(&self, id: &u32) -> Option<&bot_figures::Told> {
        self.shades.figures.get(id)
    }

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

/// Ce que la page sait des changements en attente.
pub(crate) struct Found {
    /// Servies par la version désignée, ou par la première.
    pub(crate) languages: Vec<Locale>,
    /// `None` : un texte cité ne se lit plus.
    pub(crate) findings: Option<Vec<GraphFinding>>,
    layer: Seen,
    /// Révisions des gestes à annuler et à rétablir.
    steps: [Option<u64>; 2],
}

impl Found {
    /// Le bot de la version comparée.
    pub(crate) fn old(&self) -> Option<&Graph> {
        self.layer.before().map(|before| &before.graph)
    }
}

/// Ce que la couche choisie lit en plus.
enum Seen {
    Texts,
    /// Comme dans `store::bot_review::late`.
    Translations(Option<Vec<LateTranslation>>),
    Changes {
        /// La version désignée.
        before: Option<Kept>,
        /// Les réponses citées par les changements en attente, dans les langues servies.
        responses: Vec<(ResponseId, Vec<(Locale, String)>)>,
        official: Vec<ResponseId>,
    },
}

impl Seen {
    fn before(&self) -> Option<&Content> {
        let Self::Changes { before: Some(Kept::Content(before)), .. } = self else { return None };
        Some(before)
    }
}

fn check(found: Option<&Found>, faults: &Faults, flow: Option<&Flow>, tr: &i18n::Tr<'_>) -> Check {
    let (Some(found), Some(flow)) = (found, flow) else { return Check::No };
    if found.findings.is_none() {
        return Check::Failed;
    }
    let own = faults.flows.get(&flow.id).cloned().unwrap_or_default();
    let count = faults.bot.errors.len() + faults.count(flow);
    Check::Done { count, told: vec![faults.bot.clone(), own], languages: languages(&found.languages, tr) }
}

pub(crate) fn shades(reader: &Reader<'_>, found: &Found) -> Shades {
    let languages = found.languages.as_slice();
    match &found.layer {
        Seen::Texts => Shades::default(),
        Seen::Translations(late) => reader.translations(languages, late.as_deref()),
        Seen::Changes { before, responses, official } => {
            let before = match before {
                None => Before::Nothing,
                Some(Kept::Content(_)) if found.findings.is_none() => Before::Library,
                Some(Kept::Content(before)) => Before::Version(before.shown()),
                Some(Kept::Redacted | Kept::Unreadable) => Before::Unreadable,
            };
            reader.changed(before, Side { graph: reader.graph, languages, responses, official })
        }
    }
}

/// `version` : la page « En ligne » ou « Exemple » ; aucune pour les changements en attente.
fn keep(version: Option<&str>, layer: Layer) -> String {
    match (version, layer) {
        (Some(version), Layer::Texts) => format!("&version={version}"),
        (Some(version), layer) => format!("&version={version}&layer={}", layer.code()),
        (None, Layer::Texts) => String::new(),
        (None, layer) => format!("&layer={}", layer.code()),
    }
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
    /// Le bot d'exemple, et rien du vrai.
    example: bool,
    /// Bot vide : l'exemple est offert.
    vacant: bool,
    follows: bool,
    /// La revue du bot est en retard.
    review: Option<&'static str>,
    /// Couches offertes ; aucune pour l'exemple.
    layers: &'static [Layer],
    layer: Layer,
    /// Fin des liens vers un autre parcours : même version, même couche.
    keep: String,
    /// Qui traite les demandes lit aussi les listes sans demande.
    lists: bool,
    /// Une réponse s'ouvre dans la bibliothèque : ni celle de l'exemple, ni pour un observateur.
    opens: bool,
    flows: Vec<FlowLink>,
    check: Check,
    drawn: Option<Drawn>,
    /// Parcours et langue de l'aperçu : les changements en attente seulement.
    preview: Option<(u32, &'static str)>,
    /// La personne peut importer un fichier (D22).
    can_import: bool,
    /// Les textes et réglages du panneau sont des champs.
    edits: bool,
    /// Version en ligne, et la personne peut en retirer un sujet (D11).
    withdraws: bool,
    /// Bot vide, et la personne peut le commencer.
    starts: bool,
    /// Ce que la palette offre dans ce parcours.
    news: Vec<New>,
    /// Révisions des gestes à annuler et à rétablir.
    steps: [Option<u64>; 2],
    /// Le bloc que l'on vient de changer en annulant : le script l'ouvre.
    open: Option<u32>,
    /// Empreinte de ce que montre la page (`store::bot_presence::stamp`).
    stamp: String,
}

/// Ce que la page lit en base ; les libellés attendent la langue de l'écran.
struct Read {
    shown: Shown,
    /// Ni brouillon ni version : on peut commencer. Un bot vidé de ses parcours reste un bot.
    empty: bool,
    graph: Option<Graph>,
    cited: Cited,
    /// Aucun pour l'exemple et pour la version en ligne.
    found: Option<Found>,
    /// Blocs déplacés à la main, dans les changements en attente seulement : un import a pu renuméroter les blocs depuis la mise en ligne.
    offsets: Offsets,
    /// Notes de l'équipe, aux mêmes conditions.
    notes: Notes,
    /// Lue avant tout le reste ; vide hors des changements en attente.
    stamp: String,
}

/// `None` : un de ces textes ne se lit plus.
fn readable(read: Result<Vec<CitedResponse>, ReadError>) -> Result<Option<Vec<CitedResponse>>, ReadError> {
    match read {
        Ok(found) => Ok(Some(found)),
        Err(error) => match error.downcast_ref() {
            Some(ResponsesError::Corrupt) => Ok(None),
            _ => Err(error),
        },
    }
}

/// `None` : pas de brouillon, ou plus aucun parcours.
pub(crate) async fn pending(
    conn: &mut PgConnection,
    cap: &CanFollowBot,
    allowed: &AllowedLinks,
    layer: Layer,
) -> Result<Option<(Graph, Vec<CitedResponse>, Found)>, ReadError> {
    // Un bot jamais mis en ligne se prépare dans toutes les langues de la page publique.
    let first: Vec<Locale> = LANGUAGES.iter().filter_map(|(code, ..)| Locale::parse(code).ok()).collect();
    let checked = check_draft(conn, cap, &first, allowed).await?;
    let Some(mut checked) = checked.filter(|c| !c.draft.graph().flows().is_empty()) else { return Ok(None) };
    let graph = checked.draft.graph().clone();
    let responses = |graph: &Graph| -> Vec<ResponseId> {
        graph.flows().iter().flat_map(|f| &f.blocks).filter_map(|b| b.kind.response()).collect()
    };
    let ids = responses(&graph);
    // Un texte de la bibliothèque ne se lit plus, même un texte d'email que le bot ne montre pas : le reste du bot se montre.
    let mut cited = Vec::new();
    if checked.findings.is_some() {
        match readable(cited_responses(conn, &ids).await)? {
            Some(found) => cited = found,
            None => checked.findings = None,
        }
    }
    let layer = match layer {
        // Les chiffres ne disent rien des textes : lus à part (`bot_figures`).
        Layer::Texts | Layer::Figures => Seen::Texts,
        Layer::Translations => Seen::Translations(late(conn, &ids, &checked.languages).await?),
        Layer::Changes => {
            let served = |r: &CitedResponse| {
                let texts = r.texts.iter().filter(|(locale, _)| checked.languages.contains(locale));
                texts.map(|(locale, text)| (*locale, text.authored())).collect()
            };
            let responses = cited.iter().map(|r| (r.id, served(r))).collect();
            let official = cited.iter().filter(|r| r.official).map(|r| r.id).collect();
            let before = match checked.version {
                Some(version) => bot_history::content(conn, cap, version).await?,
                None => None,
            };
            Seen::Changes { before, responses, official }
        }
    };
    if let Some(before) = layer.before() {
        // Celles que le brouillon ne cite plus, pour leur titre.
        let gone: Vec<_> = responses(&before.graph).into_iter().filter(|id| !ids.contains(id)).collect();
        cited.extend(readable(cited_responses(conn, &gone).await)?.unwrap_or_default());
    }
    let steps = bot_undo::next(conn).await?;
    let found = Found { languages: checked.languages, findings: checked.findings, layer, steps };
    Ok(Some((graph, cited, found)))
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
    Pending(CanFollowBot, Layer),
    Live(CanSeeBot),
    Example,
}

/// L'erreur ne porte aucun texte du bot.
async fn read(state: &AppState, wanted: Wanted) -> Result<Read, ReadError> {
    // Le lecteur du journal d'abord : en panne, il ne retient aucune connexion de l'équipe.
    let mut reader = match state.reports.as_ref().filter(|_| matches!(wanted, Wanted::Live(_))) {
        Some(reports) => Some(reports.acquire().await?),
        None => None,
    };
    let mut conn = state.pool.acquire().await?;
    let allowed = &state.links(&mut conn).await?;
    let mut found: Option<Found> = None;
    let stamp = match wanted {
        Wanted::Pending(..) => bot_presence::stamp(&mut conn).await?,
        _ => String::new(),
    };
    let (shown, graph, responses) = match wanted {
        Wanted::Pending(follows, layer) => match pending(&mut conn, &follows, allowed, layer).await? {
            Some((graph, responses, findings)) => {
                found = Some(findings);
                (Shown::Pending, Some(graph), responses)
            }
            None => (Shown::Empty, None, Vec::new()),
        },
        Wanted::Example => {
            let example = read_graph(EXAMPLE, &AllowedLinks::default(), &Label::parse("Exemple")?)?;
            (Shown::Example, Some(example.draft().graph().clone()), example.responses().to_vec())
        }
        Wanted::Live(sees) => match online(&mut conn, reader.as_deref_mut(), &sees, allowed).await? {
            Online::NoVersion => (Shown::NoVersion, None, Vec::new()),
            Online::Refused => (Shown::Refused, None, Vec::new()),
            Online::Version { running, exchange } => {
                version(&exchange, running, matches!(state.bot(), Some(Source::Live(_))))
            }
        },
    };
    let old = found.as_ref().and_then(Found::old);
    let graphs: Vec<&Graph> = graph.iter().chain(old).collect();
    let cited = Cited::around(&mut conn, responses, &graphs).await?;
    let (offsets, notes) = match shown {
        Shown::Pending => (bot_layout::all(&mut conn).await?, bot_notes::all(&mut conn).await?),
        _ => (Offsets::new(), Notes::new()),
    };
    let empty = shown == Shown::Empty && bot::never_started(&mut conn).await?;
    Ok(Read { shown, empty, graph, cited, found, offsets, notes, stamp })
}

/// La dernière version mise en ligne : ce que la page en dit, puis son contenu quand elle se montre.
pub(crate) async fn live(
    state: &AppState,
    principal: &Principal,
) -> Result<(&'static str, Option<(Graph, Cited)>), ReadError> {
    let Read { shown, graph, cited, .. } = read(state, Wanted::Live(can_see_bot(principal)?)).await?;
    Ok((shown.says(), graph.map(|graph| (graph, cited))))
}

fn drawn(
    (graph, flow): (&Graph, FlowId),
    names: &Names,
    faults: &Faults,
    (found, edits, offsets, recent): (Option<&Found>, bool, &Offsets, Option<&Recent>),
    tr: &i18n::Tr<'_>,
) -> Option<Drawn> {
    let edits = found.filter(|_| edits).map(|found| Edits::new(graph, &found.languages));
    let reader = Reader::new(graph, flow, names, tr)?;
    let shades = match recent {
        Some(recent) => bot_figures::shades(&reader, recent),
        None => found.map(|found| shades(&reader, found)).unwrap_or_default(),
    };
    let wrong = faults.wrong(reader.flow).into_iter().map(|block| reader.go(block)).collect();
    Some(Drawn {
        canvas: draw(&reader, faults, &shades, offsets)?,
        plan: reader.plan(),
        sheets: reader.sheets(faults, edits.as_ref()),
        wrong,
        shades,
    })
}

pub(crate) async fn page(
    State(state): State<AppState>,
    // Relue aussi par la page seule, quand une autre personne change le bot (`waqf-collegues.js`).
    Reread(Signed { principal, .. }, _): Reread,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    show(&state, &principal, &headers, uri.query().unwrap_or_default()).await
}

/// La page que demande `query` (`flow`, `version`, `layer`) ; après un geste aussi, avec les champs de sa requête.
pub(crate) async fn show(state: &AppState, principal: &Principal, headers: &HeaderMap, query: &str) -> Response {
    let Ok(sees) = can_see_bot(principal) else { return StatusCode::NOT_FOUND.into_response() };
    let query = || url::form_urlencoded::parse(query.as_bytes());
    let cap = can_follow_bot(principal).ok();
    let follows = cap.is_some();
    let lists = can_handle_lists(principal).is_ok();
    let version = |wanted: &str| query().any(|(name, value)| name == "version" && value == wanted);
    let live = !follows || version("live");
    let example = !live && version("example");
    let asked = |layer: &Layer| query().any(|(name, value)| name == "layer" && value == layer.code());
    let layers: &[Layer] = match (live, example) {
        (true, _) => &Layer::ONLINE,
        (_, true) => &[],
        (false, false) => &Layer::ALL,
    };
    let layer = layers.iter().find(|layer| asked(layer)).copied().unwrap_or(Layer::Texts);
    let wanted = match cap.filter(|_| !live) {
        Some(_) if example => Wanted::Example,
        Some(cap) => Wanted::Pending(cap, layer),
        None => Wanted::Live(sees),
    };
    let read = match read(state, wanted).await {
        Ok(read) => read,
        Err(error) => {
            tracing::error!(%error, "éditeur du bot : erreur");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let Read { shown, empty, graph, cited, found, offsets, notes, stamp } = read;
    let recent = match layer {
        Layer::Figures => Some(Recent::read(state, principal, !live).await),
        _ => None,
    };
    // Un parcours supprimé depuis : le premier.
    let wanted = query().filter(|(name, _)| name == "flow").find_map(|(_, flow)| flow.parse().ok());
    let open = query().find(|(name, _)| name == "open").and_then(|(_, block)| block.parse().ok());
    let listed = graph.as_ref().map_or(&[][..], Graph::flows);
    let chosen = listed.iter().find(|f| Some(f.id.get()) == wanted).or_else(|| listed.first());
    let flow = chosen.map(|f| f.id);
    let edits = found.is_some() && can_edit_bot(principal).is_ok();
    let review = reminder(state, principal).await;
    with_nav(state, headers, principal, "/bot", |tr, csrf_token, nav| {
        let names = Names { notes, ..cited.names(&tr) };
        let findings = found.as_ref().and_then(|found| found.findings.as_deref());
        let checked = found.as_ref().map(|found| found.languages.as_slice()).unwrap_or_default();
        let faults = Faults::new(findings.unwrap_or_default(), checked, &tr);
        let seen = (found.as_ref(), edits, &offsets, recent.as_ref());
        let drawn = graph.as_ref().zip(flow).and_then(|at| drawn(at, &names, &faults, seen, &tr));
        let check = check(found.as_ref(), &faults, chosen, &tr);
        let preview = drawn.as_ref().zip(flow).filter(|_| !live).map(|(_, id)| (id.get(), language(None, tr.lang())));
        let flows = listed.iter().map(|f| FlowLink {
            id: f.id.get(),
            name: f.name.as_str().to_owned(),
            sub: matches!(f.kind, FlowKind::Sub { .. }),
            here: Some(f.id) == flow,
            wrong: faults.count(f),
        });
        let starts = empty && can_edit_bot(principal).is_ok();
        let fits = |new: &New| graph.as_ref().zip(chosen).is_some_and(|(graph, flow)| new.fits(flow, graph));
        let news = New::ALL.into_iter().filter(fits).collect();
        let steps = found.as_ref().map(|found| found.steps).unwrap_or_default();
        let (flows, says) = (flows.collect(), tr.msg(shown.says()));
        let keep = keep(live.then_some("live").or(example.then_some("example")), layer);
        let opens = follows && !example;
        let can_import = can_administer_bot(principal).is_ok();
        render(&Page {
            tr,
            nav,
            csrf_token,
            says,
            live,
            example,
            vacant: shown == Shown::Empty,
            follows,
            review,
            lists,
            layers,
            layer,
            keep,
            opens,
            flows,
            check,
            drawn,
            preview,
            can_import,
            edits,
            withdraws: live && can_publish_bot(principal).is_ok(),
            starts,
            news,
            steps,
            open,
            stamp,
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::{Layer, keep};

    /// Changer de parcours garde ce que l'on regardait.
    #[test]
    fn ac_p5_t11_other_flow_keeps_the_view() {
        assert_eq!(keep(Some("live"), Layer::Texts), "&version=live");
        assert_eq!(keep(Some("live"), Layer::Figures), "&version=live&layer=figures");
        assert_eq!(keep(Some("example"), Layer::Texts), "&version=example");
        assert_eq!(keep(None, Layer::Texts), "");
        assert_eq!(keep(None, Layer::Changes), "&layer=changes");
    }
}
