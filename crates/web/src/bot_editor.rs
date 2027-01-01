//! Page `/bot` (P5-T11, P5-T5a, P5-T7, BOT §16 et §17) : un parcours du bot, dessiné et en liste, et le panneau du bloc choisi :
//! la version en ligne pour qui voit le bot (`CanSeeBot`, D7), les changements en attente pour qui le suit (`CanFollowBot`,
//! D8), et les champs du panneau pour qui le modifie (`CanEditBot`, D10 ; écriture dans `web::bot_gesture`). Un bot vide ne montre aucun dessin ; le bot d'exemple a sa page (`version=example`), dite comme telle ; une version de l'historique aussi (`version=12`), et le côté « Avant » d'une comparaison (`side=before`, P5-T12c).
//! `waqf-canevas.js` place les blocs aux coordonnées écrites ici, `waqf-editeur.js` montre le panneau, la liste et la
//! recherche ; sans eux, la page est une liste.

use std::collections::BTreeSet;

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
use store::bot::{self, Live};
use store::bot_history::{self, Content, Kept};
use store::bot_layout::{self, Offsets};
use store::bot_live::{self, Online, online};
use store::bot_notes::{self, Notes};
use store::bot_presence;
use store::bot_review::{check_draft, late};
use store::bot_undo;
use store::responses::{LateTranslation, ResponsesError};

use crate::bot_canvas::{Canvas, Look, Names, Reader, draw};
use crate::bot_changes::Change;
use crate::bot_faults::{Faults, Told, languages};
use crate::bot_figures::{self, Recent};
use crate::bot_layers::{Before, Compared, Layer, Mark, Shades};
use crate::bot_names::{Cited, ReadError, cited_responses};
use crate::bot_new::New;
use crate::bot_page::{EXAMPLE, LANGUAGES, Source};
use crate::bot_panel::{Control, Edits, Go, Input, Sheet, shown};
use crate::bot_plan::{Line, Note, Row};
use crate::bot_preview::language;
use crate::bot_todo::reminder;
use crate::inbox::Nav;
use crate::session::{Reread, Signed};
use crate::{AppState, assets, i18n, render, with_nav};

/// Ce que voient les visiteurs pendant que l'équipe prépare la suite.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Visitors {
    /// La version en ligne.
    Online,
    /// Le formulaire : le bot est arrêté.
    Stopped,
    /// Le formulaire : `bot_source` ne sert pas la version en ligne.
    Closed,
    /// Le formulaire : rien n'a encore été mis en ligne.
    Nothing,
    /// Le bot d'exemple, quoi que l'équipe ait mis en ligne.
    Example,
    /// Ni bot ni formulaire : la page publique n'existe pas.
    Nowhere,
}

/// Ce que le site public ouvre, d'après ses réglages.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Site {
    Bot,
    Example,
    Form,
    Closed,
}

impl Site {
    fn of(state: &AppState) -> Self {
        match (state.desk(), state.bot()) {
            (None, _) => Self::Closed,
            (Some(_), Some(Source::Live(_))) => Self::Bot,
            (Some(_), Some(Source::Example(_))) => Self::Example,
            (Some(_), None) => Self::Form,
        }
    }
}

impl Visitors {
    fn of(live: Live, site: Site) -> Self {
        match live {
            _ if site == Site::Example => Self::Example,
            _ if site == Site::Closed => Self::Nowhere,
            Live::Stopped { version: None } => Self::Nothing,
            Live::Stopped { version: Some(_) } => Self::Stopped,
            Live::Running { .. } if site == Site::Bot => Self::Online,
            Live::Running { .. } => Self::Closed,
        }
    }
}

/// Ce que montre la page.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shown {
    /// Ni brouillon ni parcours : aucun dessin, que l'on prendrait pour le sien.
    Empty,
    /// Le bot d'exemple, demandé par son adresse seulement.
    Example,
    /// Les changements en attente, et ce que voient les visiteurs pendant ce temps.
    Pending(Visitors),
    Running,
    /// En ligne, mais le réglage `bot_source` ne la sert pas au public.
    Closed,
    /// Dernière version en ligne d'un bot arrêté.
    Stopped,
    /// La même, et le site montre le bot d'exemple.
    StoppedExample,
    /// La même, et la page publique n'existe pas.
    StoppedClosed,
    NoVersion,
    Refused,
    /// Une version de l'historique (P5-T12c).
    Held,
    /// Une version effacée, ou qui ne se lit plus : aucun dessin.
    Erased,
    Lost,
    /// Aucune version de ce numéro.
    Unknown,
}

impl Shown {
    fn says(self) -> &'static str {
        match self {
            Self::Empty => "canvas-empty",
            Self::Example => "canvas-example",
            Self::Pending(Visitors::Online) => "canvas-draft",
            Self::Pending(Visitors::Stopped) => "canvas-draft-stopped",
            Self::Pending(Visitors::Closed) => "canvas-draft-closed",
            Self::Pending(Visitors::Nothing) => "canvas-draft-first",
            Self::Pending(Visitors::Example) => "canvas-draft-example",
            Self::Pending(Visitors::Nowhere) => "canvas-draft-nowhere",
            Self::Running => "canvas-running",
            Self::Closed => "canvas-closed",
            Self::Stopped => "canvas-stopped",
            Self::StoppedExample => "canvas-stopped-example",
            Self::StoppedClosed => "canvas-stopped-closed",
            Self::NoVersion => "canvas-no-version",
            Self::Refused => "canvas-refused",
            Self::Held => "drawn-alone",
            Self::Erased => "bot-log-redacted",
            Self::Lost | Self::Unknown => "bot-log-unreadable",
        }
    }
}

/// Les deux côtés d'une comparaison qui se dessine (P5-T12c).
struct Sides {
    compared: Compared,
    /// Le côté montré est « Avant » : lecture seule.
    before: bool,
}

impl Sides {
    fn says(&self, tr: &i18n::Tr<'_>) -> Option<String> {
        match (self.compared, self.before) {
            (Compared::Draft, false) => None,
            (Compared::Draft, true) => Some(tr.msg("drawn-online")),
            (Compared::Version(number), false) => Some(tr.with("drawn-after", number.saturating_sub(1))),
            (Compared::Version(number), true) => Some(tr.with("drawn-before", number.saturating_sub(1))),
        }
    }

    /// Le nom de chaque côté, et l'adresse de celui que l'on ne voit pas.
    fn links(&self) -> [(&'static str, Option<String>); 2] {
        let address = self.compared.address();
        [
            ("drawn-side-before", (!self.before).then(|| format!("{address}&side=before"))),
            ("drawn-side-after", self.before.then_some(address)),
        ]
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

    /// Le champ du panneau qui écrit ce que le bloc montre, ou le bouton de rang `rank` : un double clic l'ouvre là où il se lit.
    fn writes(&self, id: &u32, rank: Option<&usize>) -> Option<String> {
        let sheet = self.sheets.iter().find(|sheet| sheet.id == *id)?;
        let inputs = match rank {
            Some(rank) => &sheet.ways.get(*rank)?.inputs,
            None => &sheet.facts.iter().find(|fact| fact.inputs.iter().any(Input::is_told))?.inputs,
        };
        Some(format!("champ-{id}-{}", shown(inputs)?.code))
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
    /// Un texte cité, ou la version en ligne, ne se lit plus : on ne sait pas.
    Failed,
    /// Le total de tout le bot ; les phrases du bot entier et du parcours montré, celles d'un bloc étant dans le bloc.
    Done {
        count: usize,
        told: Vec<Told>,
        /// Changements écartés à trancher avant la mise en ligne.
        aside: usize,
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
    compared: Compared,
    /// Révisions des gestes à annuler et à rétablir.
    steps: [Option<u64>; 2],
    /// Changements écartés qui bloquent la mise en ligne.
    aside: usize,
}

impl Found {
    /// Le bot de la version comparée.
    pub(crate) fn old(&self) -> Option<&Graph> {
        self.layer.before().map(|before| &before.graph)
    }
}

/// Le texte de chaque réponse citée, dans chaque langue.
type Texts = Vec<(ResponseId, Vec<(Locale, String)>)>;

/// Ce que la couche choisie lit en plus.
enum Seen {
    Texts,
    /// Comme dans `store::bot_review::late`.
    Translations(Option<Vec<LateTranslation>>),
    Changes {
        /// La version désignée.
        before: Option<Kept>,
        /// Les réponses citées par le contenu comparé, dans les langues servies.
        responses: Texts,
        official: Vec<ResponseId>,
    },
}

impl Seen {
    fn before(&self) -> Option<&Content> {
        let Self::Changes { before: Some(Kept::Content(before)), .. } = self else { return None };
        Some(before)
    }

    /// Les textes des réponses de ce côté de la comparaison.
    fn responses(&self, before: bool) -> Option<&Texts> {
        match self {
            Self::Changes { .. } if before => self.before().map(|before| &before.responses),
            Self::Changes { responses, .. } => Some(responses),
            _ => None,
        }
    }
}

fn check(found: Option<&Found>, faults: &Faults, flows: &[Flow], flow: Option<&Flow>, tr: &i18n::Tr<'_>) -> Check {
    let (Some(found), Some(flow)) = (found, flow) else { return Check::No };
    if found.findings.is_none() {
        return Check::Failed;
    }
    let own = faults.flows.get(&flow.id).cloned().unwrap_or_default();
    let aside = found.aside;
    // « Rien à corriger » vaut pour tout le bot : la mise en ligne ne regarde pas quel parcours est ouvert.
    let count = faults.bot.errors.len() + flows.iter().map(|flow| faults.count(flow)).sum::<usize>() + aside;
    Check::Done { count, told: vec![faults.bot.clone(), own], aside, languages: languages(&found.languages, tr) }
}

/// `after` : le contenu comparé ; `reader` lit celui-là, ou celui d'avant.
pub(crate) fn shades(reader: &Reader<'_>, after: &Graph, found: &Found) -> Shades {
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
            reader.changed(before, Side { graph: after, languages, responses, official }, found.compared)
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
    /// Une version de l'historique.
    held: Option<u64>,
    sides: Option<Sides>,
    /// Le parcours à montrer de l'autre côté.
    across: Option<u32>,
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
    /// Le bot dessiné.
    graph: Option<Graph>,
    cited: Cited,
    /// Les textes des réponses, tels que la version dessinée les portait ; aucun : ceux du jour.
    then: Option<Texts>,
    /// Aucun pour l'exemple et pour la version en ligne.
    found: Option<Found>,
    /// Deux versions qui se comparent.
    sides: Option<Sides>,
    /// Le contenu comparé, quand c'est l'autre côté qui est dessiné.
    after: Option<Graph>,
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
    let compared = Compared::Draft;
    let aside = checked.aside;
    let found = Found { languages: checked.languages, findings: checked.findings, layer, compared, steps, aside };
    Ok(Some((graph, cited, found)))
}

fn version(exchange: &GraphExchange, running: bool, site: Site) -> (Shown, Option<Graph>, Vec<CitedResponse>) {
    let shown = match (running, site) {
        (true, Site::Bot) => Shown::Running,
        (true, Site::Example | Site::Form | Site::Closed) => Shown::Closed,
        (false, Site::Bot | Site::Form) => Shown::Stopped,
        (false, Site::Example) => Shown::StoppedExample,
        (false, Site::Closed) => Shown::StoppedClosed,
    };
    (shown, Some(exchange.draft().graph().clone()), exchange.responses().to_vec())
}

/// Quelle version lire, avec le droit de la lire.
enum Wanted {
    /// `true` : le côté « Avant », s'il y en a un.
    Pending(CanFollowBot, Layer, bool),
    Held(CanFollowBot, u64, bool),
    Live(CanSeeBot),
    Example,
}

/// La version `number` telle qu'elle a été mise en ligne, et celle d'avant.
async fn held(
    conn: &mut PgConnection,
    cap: &CanFollowBot,
    number: u64,
) -> Result<(Shown, Option<(Graph, Vec<CitedResponse>, Found)>), ReadError> {
    let version = match bot_history::content(conn, cap, number).await? {
        None => return Ok((Shown::Unknown, None)),
        Some(Kept::Redacted) => return Ok((Shown::Erased, None)),
        Some(Kept::Unreadable) => return Ok((Shown::Lost, None)),
        Some(Kept::Content(version)) => version,
    };
    let before = match number.checked_sub(1) {
        Some(before) => bot_history::content(conn, cap, before).await?,
        None => None,
    };
    let Content { languages, graph, responses, official, .. } = version;
    let layer = Seen::Changes { before, responses, official };
    // Pour leur titre, qui est celui du jour.
    let ids: BTreeSet<ResponseId> =
        layer.responses(false).into_iter().chain(layer.responses(true)).flatten().map(|(id, _)| *id).collect();
    let cited = readable(cited_responses(conn, &ids.into_iter().collect::<Vec<_>>()).await)?.unwrap_or_default();
    let compared = Compared::Version(number);
    Ok((
        Shown::Held,
        Some((
            graph,
            cited,
            Found { languages, findings: Some(Vec::new()), layer, compared, steps: [None; 2], aside: 0 },
        )),
    ))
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
    let back = matches!(wanted, Wanted::Pending(_, _, true) | Wanted::Held(_, _, true));
    let site = Site::of(state);
    let (shown, mut graph, responses) = match wanted {
        Wanted::Held(follows, number, _) => match held(&mut conn, &follows, number).await? {
            (shown, Some((graph, responses, comparison))) => {
                found = Some(comparison);
                (shown, Some(graph), responses)
            }
            (shown, None) => (shown, None, Vec::new()),
        },
        Wanted::Pending(follows, layer, _) => match pending(&mut conn, &follows, allowed, layer).await? {
            Some((graph, responses, findings)) => {
                found = Some(findings);
                let live = bot_live::status(&mut conn, &follows).await?.live;
                (Shown::Pending(Visitors::of(live, site)), Some(graph), responses)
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
            Online::Version { running, exchange } => version(&exchange, running, site),
        },
    };
    let old = found.as_ref().and_then(Found::old);
    let graphs: Vec<&Graph> = graph.iter().chain(old).collect();
    let cited = Cited::around(&mut conn, responses, &graphs).await?;
    let comparable = found.as_ref().filter(|found| found.findings.is_some() && found.old().is_some());
    let sides = comparable.map(|found| Sides { compared: found.compared, before: back });
    let back = sides.as_ref().is_some_and(|sides| sides.before);
    let then = found.as_ref().filter(|_| back || shown == Shown::Held).and_then(|found| found.layer.responses(back));
    let then = then.cloned();
    let old = found.as_ref().and_then(Found::old).filter(|_| back).cloned();
    let after = old.and_then(|old| graph.replace(old));
    let (offsets, notes) = match shown {
        Shown::Pending(_) if !back => (bot_layout::all(&mut conn).await?, bot_notes::all(&mut conn).await?),
        _ => (Offsets::new(), Notes::new()),
    };
    let empty = shown == Shown::Empty && bot::never_started(&mut conn).await?;
    Ok(Read { shown, empty, graph, cited, then, found, sides, after, offsets, notes, stamp })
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
    (found, after, edits, offsets, recent): (Option<&Found>, Option<&Graph>, bool, &Offsets, Option<&Recent>),
    tr: &i18n::Tr<'_>,
) -> Option<Drawn> {
    let edits = found.filter(|_| edits).map(|found| Edits::new(graph, &found.languages));
    let reader = Reader::new(graph, flow, names, tr)?;
    let shades = match recent {
        Some(recent) => bot_figures::shades(&reader, recent),
        None => found.map(|found| shades(&reader, after.unwrap_or(graph), found)).unwrap_or_default(),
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
    let number = query().find(|(name, _)| name == "version").and_then(|(_, version)| version.parse::<u64>().ok());
    if number.is_some() && !follows {
        return StatusCode::NOT_FOUND.into_response();
    }
    let number = number.filter(|_| !live && !example);
    let layers = if number.is_some() { &[] } else { layers };
    let back = query().any(|(name, value)| name == "side" && value == "before");
    let layer = layers.iter().find(|layer| asked(layer)).copied().unwrap_or(Layer::Texts);
    let wanted = match cap.filter(|_| !live) {
        Some(_) if example => Wanted::Example,
        Some(cap) => match number {
            Some(number) => Wanted::Held(cap, number, back),
            None => Wanted::Pending(cap, layer, back),
        },
        None => Wanted::Live(sees),
    };
    let read = match read(state, wanted).await {
        Ok(read) => read,
        Err(error) => {
            tracing::error!(%error, "éditeur du bot : erreur");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    let Read { shown, empty, graph, cited, then, found, sides, after, offsets, notes, stamp } = read;
    if shown == Shown::Unknown {
        return StatusCode::NOT_FOUND.into_response();
    }
    let back = sides.as_ref().is_some_and(|sides| sides.before);
    // Une version, ou la version en ligne vue depuis les changements : rien à corriger, à modifier ni à essayer.
    let past = back || number.is_some();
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
    // Un parcours que ce côté n'a pas : le dire, et y revenir par l'autre côté.
    let lacking = wanted.filter(|wanted| sides.is_some() && flow.is_some_and(|flow| flow.get() != *wanted));
    let across = wanted.filter(|_| sides.is_some()).or(flow.map(|flow| flow.get()));
    let edits = found.is_some() && !past && can_edit_bot(principal).is_ok();
    let review = reminder(state, principal).await;
    with_nav(state, headers, principal, "/bot", |tr, csrf_token, nav| {
        let mut names = Names { notes, ..cited.names(&tr) };
        names.texts.extend(then.unwrap_or_default());
        let own = found.as_ref().filter(|_| !past);
        let findings = own.and_then(|found| found.findings.as_deref());
        let checked = own.map(|found| found.languages.as_slice()).unwrap_or_default();
        let faults = Faults::new(findings.unwrap_or_default(), checked, &tr);
        let seen = (found.as_ref(), after.as_ref(), edits, &offsets, recent.as_ref());
        let drawn = graph.as_ref().zip(flow).and_then(|at| drawn(at, &names, &faults, seen, &tr));
        let check = check(own, &faults, listed, chosen, &tr);
        let preview =
            drawn.as_ref().zip(flow).filter(|_| !live && !past).map(|(_, id)| (id.get(), language(None, tr.lang())));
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
        let says = sides.as_ref().and_then(|sides| sides.says(&tr)).unwrap_or_else(|| tr.msg(shown.says()));
        let says = match (lacking, chosen) {
            (Some(_), Some(flow)) => format!("{says} {}", tr.with("drawn-flow-lacking", flow.name.as_str())),
            _ => says,
        };
        let flows = flows.collect();
        let held = number.map(|number| number.to_string());
        let version = live.then_some("live").or(example.then_some("example")).or(held.as_deref());
        let keep = format!("{}{}", keep(version, layer), if back { "&side=before" } else { "" });
        let opens = follows && !example && !past;
        let can_import = can_administer_bot(principal).is_ok();
        render(&Page {
            tr,
            nav,
            csrf_token,
            says,
            live,
            example,
            held: number,
            sides,
            across,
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
