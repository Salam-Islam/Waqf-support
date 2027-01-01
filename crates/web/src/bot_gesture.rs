//! Modifier le bot (P5-T7, BOT §17) : `POST /bot`, un geste à la fois. `domain` décide, `store::bot::apply` écrit, et la réponse
//! est la page entière, dessin, liste et panneau compris : l'écran ne montre que ce que le serveur a gardé. Un refus est une
//! phrase, dans la langue de la personne ; rien n'est écrit et sa saisie reste dans le champ.
//!
//! Un champ part avec ce qu'il contenait à l'ouverture (`was`) : deux personnes ne se gênent que sur le même champ, et rien
//! n'est écrasé sans être lu. Une note de l'équipe s'écrit de même, sans changer le bot. Seule la place d'un bloc dans le dessin, qui ne change rien au bot, prend la dernière demandée.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use domain::authz::{CanAddImages, CanEditBot, can_add_images, can_edit_bot};
use domain::bot::Label;
use domain::bot::graph::{
    BlockId, BlockKind, Flow, FlowId, FlowKind, Graph, GraphDraft, GraphError, GraphOp, GraphOpError,
};
use domain::bot::note::BlockNote;
use domain::response::AllowedLinks;
use domain::{ArticleImageId, BotOpId, limits};
use sqlx::PgConnection;
use store::agents;
use store::article_images::{self, ImageState};
use store::bot::{self, BotStoreError};
use store::bot_layout::{self, Offset, Offsets};
use store::bot_notes;
use store::bot_undo::{self, Outcome, Way};
use store::responses;

use crate::bot_canvas::{Names, named_exit};
use crate::bot_choices::{offered, sub_end};
use crate::bot_fields::{Field, NOT_OFFERED, Questions, Refused, Rework, changed, content_seal, reworked, seal, value};
use crate::bot_new::New;
use crate::bot_subs::{exits_after, named};
use crate::i18n::Tr;
use crate::session::Signed;
use crate::{AppState, bot_editor, no_store};

/// Ce que demande la page. Champs manquants ou illisibles : la page n'est pas la nôtre, ou elle est trop vieille.
enum Asked {
    Set {
        block: BlockId,
        field: Field,
        was: String,
        typed: String,
    },
    /// La note de l'équipe sur un bloc, d'un champ comme les autres : le bot ne change pas.
    Note {
        block: BlockId,
        was: String,
        typed: String,
    },
    /// La sortie `exit` mène à `to` ; `was` : où elle menait à l'écran.
    Link {
        from: BlockId,
        exit: Exit,
        was: Option<BlockId>,
        to: Option<BlockId>,
    },
    /// Un bloc neuf posé sur cette sortie.
    Add {
        from: BlockId,
        exit: Exit,
        was: Option<BlockId>,
        new: New,
        address: String,
    },
    /// Une copie de blocs d'un parcours, à côté d'eux, ou posée sur une sortie comme un bloc neuf ; `seen` : ce que chacun contenait à l'écran.
    Copy {
        seen: Vec<(BlockId, String)>,
        at: Option<(BlockId, Exit, Option<BlockId>)>,
    },
    /// Les blocs à retirer, chacun avec ses suites à l'écran.
    Remove(Vec<(BlockId, String)>),
    /// Les blocs dont faire un sous-parcours, chacun avec ses suites à l'écran, et son nom.
    Into(Vec<(BlockId, String)>, String),
    /// Ajouter, retirer ou déplacer un bouton ; `was` : l'état des boutons à l'écran.
    Buttons {
        block: BlockId,
        rework: Rework,
        was: String,
    },
    /// Commencer un bot : un parcours, son Début, rien d'autre.
    Start,
    /// Poser des blocs ailleurs dans le dessin : le bot ne change pas.
    Place(Offsets),
    /// Annuler ou rétablir le geste de cette révision, la dernière à l'écran.
    Step(Way, u64),
}

/// La sortie d'un bloc : son rang, et pour un sous-parcours appelé le nom que montrait la page. En retirer une décale les suivantes.
struct Exit {
    rank: usize,
    name: String,
}

/// Où mène une sortie, tel qu'écrit dans la page : un numéro, ou rien.
fn target(typed: &str) -> Option<Option<BlockId>> {
    if typed.is_empty() { Some(None) } else { BlockId::new(typed.parse().ok()?).ok().map(Some) }
}

/// Les suites reliées d'un bloc, dans l'ordre : ce que la page tient, et ce que l'on compare.
pub(crate) fn targets(kind: &BlockKind) -> String {
    let ways: Vec<String> = kind.exits().into_iter().flatten().map(|id| id.get().to_string()).collect();
    ways.join(" ")
}

/// `bloc:x:y`, séparés par une espace : l'écart voulu de chaque bloc avec sa place calculée. Au moins un, et pas plus que n'en a un
/// parcours.
fn places(typed: &str) -> Option<Offsets> {
    let read = |place: &str| {
        let mut parts = place.split(':');
        let id = BlockId::new(parts.next()?.parse().ok()?).ok()?;
        let offset = Offset::new(parts.next()?.parse().ok()?, parts.next()?.parse().ok()?)?;
        parts.next().is_none().then_some((id, offset))
    };
    let places: Vec<_> = typed.split(' ').take(limits::BOT_FLOW_BLOCKS_MAX + 1).map(read).collect::<Option<_>>()?;
    (places.len() <= limits::BOT_FLOW_BLOCKS_MAX).then(|| places.into_iter().collect())
}

/// Un ou plusieurs blocs, et ce que la page montrait de chacun ; une virgule entre eux.
fn marked(ids: &str, marks: &str) -> Option<Vec<(BlockId, String)>> {
    let read = |id: &str| BlockId::new(id.parse().ok()?).ok();
    let ids: Vec<_> = ids.split(',').take(limits::BOT_FLOW_BLOCKS_MAX + 1).map(read).collect::<Option<_>>()?;
    let marks: Vec<_> = marks.split(',').take(ids.len() + 1).map(str::to_owned).collect();
    let fits = ids.len() <= limits::BOT_FLOW_BLOCKS_MAX && ids.len() == marks.len();
    fits.then(|| ids.into_iter().zip(marks).collect())
}

impl Asked {
    fn read(form: &[u8]) -> Option<(BotOpId, Self)> {
        let field = |wanted: &str| url::form_urlencoded::parse(form).find(|(name, _)| name == wanted).map(|(_, v)| v);
        // Il n'y a qu'un départ : tous portent le même numéro, et un double clic ne fait rien de plus.
        if field("gesture")? == "start" {
            return Some((BotOpId::parse(START_OP).ok()?, Self::Start));
        }
        let op = BotOpId::parse(&field("op")?).ok()?;
        let block = || BlockId::new(field("block")?.parse().ok()?).ok();
        let exit = || {
            let name = field("name").unwrap_or_default().into_owned();
            Some(Exit { rank: field("exit")?.parse().ok()?, name })
        };
        let was = || target(&field("was")?);
        let asked = match field("gesture")?.as_ref() {
            "set" if field("field")? == NOTE => {
                Self::Note { block: block()?, was: field("was")?.into_owned(), typed: field("value")?.into_owned() }
            }
            "set" => Self::Set {
                block: block()?,
                field: Field::parse(&field("field")?)?,
                was: field("was")?.into_owned(),
                typed: field("value")?.into_owned(),
            },
            // Une autre réponse, un autre article… pour le même bloc.
            "choose" => Self::Set {
                block: block()?,
                field: Field::Cited,
                was: field("was")?.into_owned(),
                typed: field("value")?.into_owned(),
            },
            "link" => Self::Link { from: block()?, exit: exit()?, was: was()?, to: target(&field("to")?)? },
            "add" => Self::Add {
                from: block()?,
                exit: exit()?,
                was: was()?,
                new: New::parse(&field("kind")?)?,
                address: field("address").unwrap_or_default().into_owned(),
            },
            "duplicate" => Self::Copy { seen: marked(&field("block")?, &field("copied")?)?, at: None },
            "paste" => Self::Copy {
                seen: marked(&field("source")?, &field("copied")?)?,
                at: Some((block()?, exit()?, was()?)),
            },
            "remove" => Self::Remove(marked(&field("block")?, &field("was")?)?),
            "into" => Self::Into(marked(&field("block")?, &field("was")?)?, field("value")?.into_owned()),
            "buttons" => {
                let rank = field("rank").filter(|rank| !rank.is_empty()).map(|rank| rank.parse());
                let rework = Rework::parse(&field("change")?, rank.transpose().ok()?)?;
                Self::Buttons { block: block()?, rework, was: field("was")?.into_owned() }
            }
            "place" => Self::Place(places(&field("places")?)?),
            code => Self::Step(Way::ALL.into_iter().find(|way| way.code() == code)?, field("was")?.parse().ok()?),
        };
        Some((op, asked))
    }
}

/// Le champ d'une note, à la place d'un code de `Field`.
pub(crate) const NOTE: &str = "note";

const START_OP: &str = "0193b5f0-0000-7000-8000-000000000b07";

/// Un geste non écrit : le code de la réponse et la clé de sa phrase.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Refusal(pub(crate) StatusCode, pub(crate) &'static str);

impl From<Refused> for Refusal {
    fn from(Refused(key): Refused) -> Self {
        Self(StatusCode::UNPROCESSABLE_ENTITY, key)
    }
}

impl From<BotStoreError> for Refusal {
    fn from(error: BotStoreError) -> Self {
        let refused = |key| Self(StatusCode::UNPROCESSABLE_ENTITY, key);
        match error {
            BotStoreError::Edit(GraphOpError::Graph(error)) => refused(match error {
                GraphError::AnswerName(_) => "gesture-name-taken",
                GraphError::Cycle(_) => "gesture-loop",
                GraphError::FlowBlocks(_) => "gesture-full",
                GraphError::TooManyBlocks => "gesture-bot-full",
                GraphError::TooManyFlows => "flows-full",
                GraphError::TooManyScreens(_) | GraphError::TooManyPathBlocks(_) => "gesture-long-path",
                GraphError::TooManyQuestions(_) => "gesture-questions",
                GraphError::SubExits(_) => "into-exits",
                GraphError::QuestionTwice(_) => "gesture-question-twice",
                _ => "gesture-refused",
            }),
            BotStoreError::Edit(GraphOpError::CopyText(_)) => refused("flows-copy-long"),
            BotStoreError::Edit(GraphOpError::Misplaced) => refused("copy-misplaced"),
            BotStoreError::Edit(GraphOpError::EndElsewhere) => refused("copy-end-elsewhere"),
            BotStoreError::Edit(GraphOpError::CallInSub) => refused("copy-call-in-sub"),
            BotStoreError::Edit(GraphOpError::Ends) => refused("gesture-ends"),
            BotStoreError::Edit(GraphOpError::Entries) => refused("into-entries"),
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
pub(crate) const GONE: Refusal = Refusal(StatusCode::CONFLICT, "gesture-changed");

/// Le bloc à copier n'est plus celui que l'on a vu.
const COPY_GONE: Refusal = Refusal(StatusCode::CONFLICT, "copy-changed");

/// Ce que l'on voulait copier, ou la sortie où coller, a changé.
const MOVED: Refusal = Refusal(StatusCode::CONFLICT, "gesture-moved");

fn kind_of(graph: &Graph, id: BlockId) -> Option<&BlockKind> {
    let mut blocks = graph.flows().iter().flat_map(|flow| &flow.blocks);
    blocks.find(|block| block.id == id).map(|block| &block.kind)
}

/// La sortie est encore celle que montrait la page, et mène encore là où elle le montrait.
fn unchanged(graph: &Graph, from: BlockId, exit: &Exit, was: Option<BlockId>) -> Result<(), Refusal> {
    let kind = kind_of(graph, from).ok_or(GONE)?;
    let same = kind.called().and_then(|flow| named_exit(graph, flow, exit.rank)).unwrap_or_default() == exit.name;
    if same && kind.exits().get(exit.rank) == Some(&was) { Ok(()) } else { Err(GONE) }
}

/// La fin choisie est encore une sortie du sous-parcours où est le bloc `at`.
fn still_ends(graph: &Graph, at: BlockId, choice: &str) -> Result<(), Refusal> {
    let flow = graph.flows().iter().find(|flow| flow.blocks.iter().any(|block| block.id == at)).ok_or(GONE)?;
    let (rank, name) = sub_end(choice).ok_or(NOT_OFFERED)?;
    if named_exit(graph, flow.id, rank) == Some(name) { Ok(()) } else { Err(NOT_OFFERED.into()) }
}

/// Les blocs mènent encore là où la page le montrait.
fn same_ways(graph: &Graph, seen: &[(BlockId, String)]) -> Result<(), Refusal> {
    let same = |(id, was): &(BlockId, String)| kind_of(graph, *id).is_some_and(|kind| targets(kind) == *was);
    if seen.iter().all(same) { Ok(()) } else { Err(GONE) }
}

/// Le geste à écrire dans `draft` ; `None` : c'est déjà fait (même texte, même lien).
fn plan(
    draft: &GraphDraft,
    asked: &Asked,
    (allowed, names, tr): (&AllowedLinks, &Names, &Tr<'_>),
) -> Result<Option<GraphOp>, Refusal> {
    let graph = draft.graph();
    match asked {
        // Décidés avant : `step_back` remet le graphe gardé ; une place et une note ne sont pas dans le graphe.
        Asked::Step(..) | Asked::Place(_) | Asked::Note { .. } | Asked::Start => Err(GONE),
        Asked::Set { block, field, was, typed } => {
            if matches!((field, kind_of(graph, *block)), (Field::Cited, Some(BlockKind::SubEnd { .. }))) {
                still_ends(graph, *block, typed)?;
            }
            set(graph, (*block, *field), (was, typed), allowed)
        }
        Asked::Link { from, exit, was, to } => {
            if unchanged(graph, *from, exit, *to).is_ok() {
                return Ok(None);
            }
            unchanged(graph, *from, exit, *was)?;
            Ok(Some(GraphOp::Link { from: *from, exit: exit.rank, to: *to }))
        }
        Asked::Add { from, exit, was, new, address } => {
            if *new == New::End {
                still_ends(graph, *from, address)?;
            }
            unchanged(graph, *from, exit, *was)?;
            // Ce qui suivait resterait sans chemin.
            if new.ends() && was.is_some() {
                return Err(Refused("gesture-ends").into());
            }
            let kind = new.block(address, &tr.msg("canvas-block-answer"), (graph, allowed))?;
            Ok(Some(GraphOp::InsertBlock { from: *from, exit: exit.rank, kind }))
        }
        Asked::Copy { seen, at } => {
            let same = |(id, seen): &(BlockId, String)| kind_of(graph, *id).is_some_and(|k| content_seal(k) == *seen);
            // Dupliquer ou coller se refait sur la page à jour ; seul un bloc copié avant est à copier de nouveau.
            if !seen.iter().all(same) {
                return Err(if at.is_some() { COPY_GONE } else { MOVED });
            }
            if let Some((from, exit, was)) = at {
                unchanged(graph, *from, exit, *was).map_err(|_| MOVED)?;
            }
            let ids = seen.iter().map(|(id, _)| *id).collect();
            Ok(Some(GraphOp::CopyBlocks { ids, at: at.as_ref().map(|(from, exit, _)| (*from, exit.rank)) }))
        }
        Asked::Buttons { block, rework, was } => {
            let Some(BlockKind::Buttons { text, buttons }) = kind_of(graph, *block) else { return Err(GONE) };
            if seal(buttons) != *was {
                return Err(GONE);
            }
            let kind = BlockKind::Buttons { text: text.clone(), buttons: reworked(buttons, *rework)? };
            Ok(Some(GraphOp::SetBlock { id: *block, kind }))
        }
        Asked::Remove(seen) => {
            let starts = |(id, _): &(BlockId, String)| matches!(kind_of(graph, *id), Some(BlockKind::Start { .. }));
            same_ways(graph, seen)?;
            if seen.iter().any(starts) {
                return Err(Refused("gesture-refused").into());
            }
            // Ce qui menait à un bloc qui n'a qu'une suite y mène désormais, et le chemin reste entier.
            Ok(Some(GraphOp::RemoveBlocks { ids: seen.iter().map(|(id, _)| *id).collect() }))
        }
        Asked::Into(seen, name) => {
            same_ways(graph, seen)?;
            let name = Label::parse(name.trim()).map_err(|_| Refused("flows-bad-name"))?;
            if seen.iter().any(|(id, _)| kind_of(graph, *id).is_some_and(|kind| kind.called().is_some())) {
                return Err(Refused("into-call").into());
            }
            if named(graph, &name, None) {
                return Err(Refused("flows-same-name").into());
            }
            let ids = seen.iter().map(|(id, _)| *id).collect();
            let ways = graph.ways_out(&ids);
            if ways.is_empty() {
                return Err(Refused("into-ends").into());
            }
            let exits = exits_after(graph, &ways, names, tr)?;
            Ok(Some(GraphOp::IntoSub { ids, name, exits }))
        }
    }
}

fn set(
    graph: &Graph,
    (block, field): (BlockId, Field),
    (was, typed): (&str, &str),
    allowed: &AllowedLinks,
) -> Result<Option<GraphOp>, Refusal> {
    let questions = Questions::of(graph);
    let kind = kind_of(graph, block).ok_or(GONE)?;
    let now = value(kind, field, &questions).ok_or(GONE)?;
    let after = changed(kind, field, typed, (&questions, allowed));
    if after.as_ref() == Ok(kind) {
        return Ok(None);
    }
    if now != was {
        return Err(GONE);
    }
    Ok(Some(GraphOp::SetBlock { id: block, kind: after? }))
}

/// Ce qu'un bloc du parcours `flow` va chercher.
struct Wanted<'a> {
    new: New,
    flow: Option<FlowId>,
    choice: &'a str,
}

/// Ce que le geste va chercher hors du bloc : à vérifier avant de l'écrire.
async fn wanted<'a>(conn: &mut PgConnection, asked: &'a Asked) -> Result<Option<Wanted<'a>>, Refusal> {
    let (block, choice) = match asked {
        Asked::Add { from, new, address, .. } if new.chooses() || new.sends() => (from, address),
        Asked::Set { block, field: Field::Cited, typed, .. } => (block, typed),
        _ => return Ok(None),
    };
    let draft = bot::draft(conn).await?.ok_or(GONE)?;
    let new = match asked {
        Asked::Add { new, .. } => Some(*new),
        _ => kind_of(draft.graph(), *block).and_then(New::chosen),
    };
    let flow = draft.graph().flows().iter().find(|flow| flow.blocks.iter().any(|b| b.id == *block)).map(|flow| flow.id);
    // Une fin se cherche dans le bot : `plan` la vérifie sur ce qu'il change.
    Ok(new.filter(|new| *new != New::End).map(|new| Wanted { new, flow, choice }))
}

/// Une image encore rangée et lisible ; sa copie peut se préparer encore, ce que la vérification signale.
async fn stored(conn: &mut PgConnection, cap: &CanAddImages, id: &str) -> Result<bool, Refusal> {
    let Ok(id) = ArticleImageId::parse(id) else { return Ok(false) };
    match article_images::state(conn, cap, id).await {
        Ok(state) => Ok(matches!(state, Some(ImageState::Pending | ImageState::Ready { .. }))),
        Err(error) => {
            tracing::error!(%error, "image d'un bloc du bot : erreur");
            Err(Refusal(StatusCode::INTERNAL_SERVER_ERROR, "gesture-failed"))
        }
    }
}

async fn write(
    conn: &mut PgConnection,
    (state, cap, images): (&AppState, &CanEditBot, &CanAddImages),
    (op, asked): (BotOpId, &Asked),
    tr: &Tr<'_>,
) -> Result<Place, Refusal> {
    // Renvoyé après une coupure : déjà gardé, même si le bot a changé depuis.
    if bot::is_done(conn, cap, op).await? {
        return Ok(None);
    }
    if let Some(Wanted { new, flow, choice }) = wanted(conn, asked).await? {
        let usable = if new.sends() {
            stored(conn, images, choice).await?
        } else {
            let offered = offered(conn, new, flow, tr).await.map_err(|error| {
                tracing::error!(%error, "choix d'un bloc du bot : erreur");
                Refusal(StatusCode::INTERNAL_SERVER_ERROR, "gesture-failed")
            })?;
            offered.iter().any(|(id, _)| id == choice)
        };
        if !usable {
            return Err(if new.sends() { Refused("image-gone") } else { NOT_OFFERED }.into());
        }
    }
    let links = state.links(conn).await?;
    let mut names = Names::default();
    if let Asked::Into(..) = asked {
        let titles = responses::public_titles(conn).await.map_err(BotStoreError::Response)?;
        names.responses = titles.into_iter().collect();
    }
    let plan = |draft: &GraphDraft| plan(draft, asked, (&links, &names, tr));
    let after = decided(conn, (state, cap), op, plan).await.map_err(|refusal| match (asked, refusal) {
        // Un appel compte pour tout son sous-parcours, donc parfois plus que ce que suit un visiteur.
        (Asked::Into(..), Refusal(_, "gesture-long-path" | "gesture-questions")) => Refused("into-long").into(),
        (_, refusal) => refusal,
    })?;
    // La page choisit la copie, ou l'appel du sous-parcours, le dernier bloc ; s'il y a plusieurs copies, leurs numéros se suivent.
    let (Asked::Copy { .. } | Asked::Into(..)) = asked else { return Ok(None) };
    let made = |after: GraphDraft| {
        let id = BlockId::new(after.next_block().checked_sub(1)?).ok()?;
        place_of(after.graph().flows(), id)
    };
    Ok(after.and_then(made))
}

/// Écrit le geste que `plan` décide sur les changements en attente du moment, et rend leur suite ; `None` : c'est déjà fait.
pub(crate) async fn decided(
    conn: &mut PgConnection,
    (state, cap): (&AppState, &CanEditBot),
    op: BotOpId,
    plan: impl Fn(&GraphDraft) -> Result<Option<GraphOp>, Refusal>,
) -> Result<Option<GraphDraft>, Refusal> {
    for _ in 0..limits::BOT_VERSION_WRITE_TRIES_MAX {
        let draft = bot::draft(conn).await?.ok_or(GONE)?;
        let Some(edit) = plan(&draft)? else { return Ok(None) };
        match bot::apply(conn, cap, op, draft.revision(), edit, state.clock.now()).await {
            Ok(after) => return Ok(Some(after)),
            // Écrit ailleurs entre la lecture et l'écriture : le geste se décide de nouveau.
            Err(BotStoreError::Conflict | BotStoreError::Busy) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(BotStoreError::Busy.into())
}

/// Où regarder après le geste : un bloc et son parcours.
type Place = Option<(FlowId, BlockId)>;

fn place_of<'a>(flows: impl IntoIterator<Item = &'a Flow>, id: BlockId) -> Place {
    flows.into_iter().find(|flow| flow.blocks.iter().any(|block| block.id == id)).map(|flow| (flow.id, id))
}

/// Le bloc touché en annulant ou en rétablissant. `Err` : le dernier geste est celui d'une autre personne, dont voici le nom.
type Back = Result<Place, String>;

async fn step_back(
    conn: &mut PgConnection,
    (state, cap): (&AppState, &CanEditBot),
    op: BotOpId,
    step: (Way, u64),
) -> Result<Back, Refusal> {
    let (block, before, after) = match bot_undo::step(conn, cap, op, step, state.clock.now()).await? {
        Outcome::Done { block, before, after } => (block, before, after),
        Outcome::Already => return Ok(Ok(None)),
        Outcome::Theirs(author) => {
            let name = agents::display_name(conn, author).await.map_err(BotStoreError::from)?;
            return Ok(Err(name.unwrap_or_default()));
        }
    };
    // Retiré par ce geste, le bloc n'est plus que dans le graphe d'avant.
    let flows = after.graph().flows().iter().chain(before.graph().flows());
    Ok(Ok(block.and_then(|id| place_of(flows, id))))
}

/// Un bot vide : « Accueil » et son Début, à continuer dans le dessin. Déjà commencé, par un double clic ou une autre personne : la page
/// le montrera.
async fn start(
    conn: &mut PgConnection,
    state: &AppState,
    cap: &CanEditBot,
    op: BotOpId,
    tr: &Tr<'_>,
) -> Result<(), Refusal> {
    let first = || -> Result<GraphDraft, GraphOpError> {
        let name = Label::parse(&tr.msg("start-flow")).map_err(|_| GraphOpError::Unknown)?;
        let empty = GraphDraft::new(Graph::new(Vec::new()).map_err(GraphOpError::Graph)?, 0, 1, 1)?;
        Ok(empty.decide(GraphOp::NewFlow { name, kind: FlowKind::Default })?.0)
    };
    let first = first().map_err(BotStoreError::Edit)?;
    match bot::start(conn, cap, op, &first, state.clock.now()).await {
        Ok(_) | Err(BotStoreError::Started | BotStoreError::Conflict) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(crate) async fn gesture(
    State(state): State<AppState>,
    Signed { principal, .. }: Signed,
    headers: HeaderMap,
    form: Bytes,
) -> Response {
    let (Ok(cap), Ok(images)) = (can_edit_bot(&principal), can_add_images(&principal)) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let Some((op, asked)) = Asked::read(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    let tr = state.i18n.negotiate(&headers);
    let done = async {
        let mut conn = state.pool.acquire().await.map_err(BotStoreError::from)?;
        if let Asked::Step(way, seen) = asked {
            return step_back(&mut conn, (&state, &cap), op, (way, seen)).await;
        }
        if let Asked::Start = asked {
            start(&mut conn, &state, &cap, op, &tr).await?;
            return Ok(Ok(None));
        }
        if let Asked::Place(places) = &asked {
            bot_layout::set(&mut conn, &cap, places).await?;
            return Ok(Ok(None));
        }
        if let Asked::Note { block, was, typed } = &asked {
            let note = BlockNote::parse(typed).map_err(|_| Refused("bot-note-too-long"))?;
            bot_notes::set(&mut conn, &cap, *block, was, note.as_ref()).await?;
            return Ok(Ok(None));
        }
        write(&mut conn, (&state, &cap, &images), (op, &asked), &tr).await.map(Ok)
    };
    let place = match done.await {
        Ok(Ok(place)) => place,
        Ok(Err(name)) => {
            return no_store((StatusCode::UNPROCESSABLE_ENTITY, tr.with("gesture-theirs", name)).into_response());
        }
        Err(Refusal(status, key)) => return no_store((status, tr.msg(key)).into_response()),
    };
    if let Asked::Start = asked {
        return no_store([("HX-Redirect", "/bot")].into_response());
    }
    let Ok(query) = std::str::from_utf8(&form) else { return StatusCode::BAD_REQUEST.into_response() };
    // La page suit le bloc touché, même dans un autre parcours : la première valeur compte.
    let there = place.map(|(flow, block)| format!("flow={}&open={}&", flow.get(), block.get())).unwrap_or_default();
    let query = format!("{there}{query}");
    bot_editor::show(&state, &principal, &headers, &query).await
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use domain::bot::graph::{BlockId, FlowId, GraphError, GraphOpError};
    use store::bot::BotStoreError;

    use super::{GONE, Refusal};

    /// Ce que l'équipe peut corriger est un refus expliqué ; seul le reste est une panne.
    #[test]
    fn ac_p5_t7_store_refusals_told_apart() {
        let refused = StatusCode::UNPROCESSABLE_ENTITY;
        let shape = |error| BotStoreError::Edit(GraphOpError::Graph(error));
        let (flow, block) = (FlowId::new(1).unwrap(), BlockId::new(1).unwrap());
        for (error, status, key) in [
            (BotStoreError::Edit(GraphOpError::Unknown), refused, "gesture-refused"),
            (shape(GraphError::FlowBlocks(flow)), refused, "gesture-full"),
            (shape(GraphError::TooManyBlocks), refused, "gesture-bot-full"),
            (shape(GraphError::TooManyFlows), refused, "flows-full"),
            (BotStoreError::Edit(GraphOpError::CopyText(block)), refused, "flows-copy-long"),
            (BotStoreError::Edit(GraphOpError::Misplaced), refused, "copy-misplaced"),
            (BotStoreError::Edit(GraphOpError::EndElsewhere), refused, "copy-end-elsewhere"),
            (BotStoreError::Edit(GraphOpError::CallInSub), refused, "copy-call-in-sub"),
            (BotStoreError::Edit(GraphOpError::Ends), refused, "gesture-ends"),
            (BotStoreError::Edit(GraphOpError::Entries), refused, "into-entries"),
            (shape(GraphError::SubExits(flow)), refused, "into-exits"),
            (shape(GraphError::TooManyScreens(flow)), refused, "gesture-long-path"),
            (shape(GraphError::TooManyPathBlocks(flow)), refused, "gesture-long-path"),
            (shape(GraphError::TooManyQuestions(flow)), refused, "gesture-questions"),
            (shape(GraphError::QuestionTwice(block)), refused, "gesture-question-twice"),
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
