//! Lecture du fichier d'échange au format 2 : le graphe du bot (ADR 0019, BOT §8 et §16). Le lecteur est livré une
//! version avant l'écrivain (ADR 0019) : cette version écrit encore le format 1. Mêmes règles que le format 1 : lu en
//! bloc ou refusé en bloc, erreurs sans valeur du fichier, prochains identifiants jamais lus du fichier (ils suivent
//! les plus grands du graphe). Le format 1 se lit aussi, converti par `domain::bot::graph::from_outline`.

use domain::bot::graph::{
    Block, BlockId, BlockKind, Button, ButtonMark, Channel, Flow, FlowId, FlowKind, Graph, GraphDraft, GraphError,
    PathPrefix, PromptCode, Trigger, from_outline,
};
use domain::bot::{Label, Message};
use domain::response::AllowedLinks;
use domain::{TagId, limits};
use serde::Deserialize;

use super::{CitedResponse, FormatError, Head, Pairs, ResponseFile, cited, json_error, locale, response_id, texts};

/// Format du graphe, lu par cette version.
pub const GRAPH_FORMAT: u32 = 2;

/// Un graphe en attente (révision 0) et exactement les réponses qu'il cite, chacune une fois, triées par identifiant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphExchange {
    draft: GraphDraft,
    responses: Vec<CitedResponse>,
}

impl GraphExchange {
    pub fn draft(&self) -> &GraphDraft {
        &self.draft
    }
    pub fn responses(&self) -> &[CitedResponse] {
        &self.responses
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GraphFile {
    /// Déjà lu par `Head`.
    #[serde(rename = "format")]
    _format: u32,
    flows: Vec<FlowFile>,
    responses: Vec<ResponseFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FlowFile {
    id: u32,
    name: String,
    kind: FlowKindFile,
    #[serde(default, deserialize_with = "given")]
    trigger: Given<TriggerFile>,
    #[serde(default, deserialize_with = "given")]
    exits: Given<Vec<String>>,
    blocks: Vec<BlockFile>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum FlowKindFile {
    Main,
    Default,
    Sub,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TriggerFile {
    channels: Vec<ChannelFile>,
    paths: Vec<String>,
    locales: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ChannelFile {
    Site,
    App,
}

/// Champ facultatif : `None` s'il est absent, `Some(None)` s'il vaut `null`. Un champ d'une autre sorte est refusé
/// même à `null` : une seule écriture par fichier.
type Given<T> = Option<Option<T>>;

fn given<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Given<T>, D::Error> {
    Option::deserialize(d).map(Some)
}

/// Un bloc : sa sorte et les seuls champs de cette sorte (vérifié après lecture, refus sinon).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BlockFile {
    id: u32,
    #[serde(rename = "type")]
    sort: Sort,
    #[serde(default, deserialize_with = "given")]
    next: Given<u32>,
    #[serde(default, deserialize_with = "given")]
    text: Given<Pairs>,
    #[serde(default, deserialize_with = "given")]
    buttons: Given<Vec<ButtonFile>>,
    #[serde(default, deserialize_with = "given")]
    response: Given<String>,
    #[serde(default, deserialize_with = "given")]
    prompt: Given<String>,
    #[serde(default, deserialize_with = "given")]
    received: Given<u32>,
    #[serde(default, deserialize_with = "given")]
    skipped: Given<u32>,
    #[serde(default, deserialize_with = "given")]
    tag: Given<String>,
    #[serde(default, deserialize_with = "given")]
    flow: Given<u32>,
    #[serde(default, deserialize_with = "given")]
    exits: Given<Vec<Option<u32>>>,
    #[serde(default, deserialize_with = "given")]
    exit: Given<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Sort {
    Start,
    Message,
    Buttons,
    Answer,
    AskId,
    Team,
    Mark,
    GoTo,
    SubEnd,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ButtonFile {
    label: Pairs,
    next: Option<u32>,
    mark: MarkFile,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum MarkFile {
    Ordinary,
    Sensitive,
}

/// Lit un fichier d'échange au format 1 ou 2 ; `name` nomme l'unique parcours d'un fichier au format 1. Les liens des
/// réponses sont relus avec la liste autorisée du jour.
pub fn read_graph(bytes: &[u8], allowed: &AllowedLinks, name: &Label) -> Result<GraphExchange, FormatError> {
    if bytes.len() > limits::BOT_FILE_MAX_BYTES {
        return Err(FormatError::TooLarge);
    }
    let head: Head = serde_json::from_slice(bytes).map_err(|e| json_error(&e))?;
    match head.format {
        1 => {
            let old = super::read(bytes, allowed)?;
            let draft = from_outline(old.outline(), name.clone()).map_err(FormatError::Convert)?;
            return Ok(GraphExchange { draft, responses: old.responses().to_vec() });
        }
        2 => {}
        n if n > u64::from(GRAPH_FORMAT) => return Err(FormatError::FutureFormat),
        _ => return Err(FormatError::UnknownFormat),
    }
    let file: GraphFile = serde_json::from_slice(bytes).map_err(|e| json_error(&e))?;
    // Bornes vérifiées avant d'analyser les textes ; `Graph::new` les revérifie.
    if file.flows.len() > limits::BOT_FLOWS_MAX {
        return Err(FormatError::Graph(GraphError::TooManyFlows));
    }
    let flows = file.flows.into_iter().map(flow).collect::<Result<Vec<_>, _>>()?;
    let graph = Graph::new(flows).map_err(FormatError::Graph)?;
    let answers = graph.flows().iter().flat_map(|f| &f.blocks).filter_map(|b| match b.kind {
        BlockKind::Answer(id) => Some(id),
        _ => None,
    });
    let responses = cited(answers.collect(), file.responses, allowed)?;
    let after = |n: Option<u32>| n.unwrap_or(0).checked_add(1).ok_or(FormatError::Ids);
    let blocks = || graph.flows().iter().flat_map(|f| &f.blocks);
    let next_block = after(blocks().map(|b| b.id.get()).max())?;
    // Un « Aller à » vers un sous-parcours absent (constat « prêt ») réserve son identifiant.
    let called = blocks().filter_map(|b| match b.kind {
        BlockKind::GoTo { flow, .. } => Some(flow.get()),
        _ => None,
    });
    let next_flow = after(graph.flows().iter().map(|f| f.id.get()).chain(called).max())?;
    let draft = GraphDraft::new(graph, 0, next_block, next_flow).map_err(|_| FormatError::Ids)?;
    Ok(GraphExchange { draft, responses })
}

fn invalid<E>(_: E) -> FormatError {
    FormatError::Graph(GraphError::Invalid)
}

fn flow(file: FlowFile) -> Result<Flow, FormatError> {
    if file.blocks.len() > limits::BOT_FLOW_BLOCKS_MAX {
        return Err(FormatError::Graph(GraphError::FlowBlocks(FlowId::new(file.id).map_err(invalid)?)));
    }
    let kind = match (file.kind, file.trigger, file.exits) {
        (FlowKindFile::Main, Some(Some(t)), None) => {
            if t.locales.len() > limits::BOT_LANGUAGES_MAX || t.paths.len() > limits::BOT_TRIGGER_PATHS_MAX {
                return Err(FormatError::Graph(GraphError::Trigger(FlowId::new(file.id).map_err(invalid)?)));
            }
            trigger(t)?
        }
        (FlowKindFile::Default, None, None) => FlowKind::Default,
        (FlowKindFile::Sub, None, Some(Some(exits))) => {
            FlowKind::Sub { exits: exits.iter().map(|e| Label::parse(e)).collect::<Result<_, _>>()? }
        }
        _ => return Err(FormatError::Fields),
    };
    Ok(Flow {
        id: FlowId::new(file.id).map_err(invalid)?,
        name: Label::parse(&file.name)?,
        kind,
        blocks: file.blocks.into_iter().map(block).collect::<Result<_, _>>()?,
    })
}

fn trigger(t: TriggerFile) -> Result<FlowKind, FormatError> {
    let channels = t
        .channels
        .into_iter()
        .map(|c| match c {
            ChannelFile::Site => Channel::Site,
            ChannelFile::App => Channel::App,
        })
        .collect();
    let paths = t.paths.iter().map(|p| PathPrefix::parse(p)).collect::<Result<_, _>>().map_err(invalid)?;
    let locales = t.locales.iter().map(|l| locale(l)).collect::<Result<_, _>>()?;
    Ok(FlowKind::Main(Trigger { channels, paths, locales }))
}

fn block_id(n: u32) -> Result<BlockId, FormatError> {
    BlockId::new(n).map_err(invalid)
}

fn link(n: Option<u32>) -> Result<Option<BlockId>, FormatError> {
    n.map(block_id).transpose()
}

/// Champ obligatoire de la sorte : ni absent, ni `null`.
fn need<T>(field: Given<T>) -> Result<T, FormatError> {
    field.flatten().ok_or(FormatError::Fields)
}

fn block(file: BlockFile) -> Result<Block, FormatError> {
    // Champs présents, dans l'ordre de `BlockFile` ; une sorte n'admet que les siens.
    let present = [
        ("next", file.next.is_some()),
        ("text", file.text.is_some()),
        ("buttons", file.buttons.is_some()),
        ("response", file.response.is_some()),
        ("prompt", file.prompt.is_some()),
        ("received", file.received.is_some()),
        ("skipped", file.skipped.is_some()),
        ("tag", file.tag.is_some()),
        ("flow", file.flow.is_some()),
        ("exits", file.exits.is_some()),
        ("exit", file.exit.is_some()),
    ];
    let own: &[&str] = match file.sort {
        Sort::Start => &["next"],
        Sort::Message => &["next", "text"],
        Sort::Buttons => &["text", "buttons"],
        Sort::Answer => &["response"],
        Sort::AskId => &["prompt", "received", "skipped"],
        Sort::Team => &[],
        Sort::Mark => &["next", "tag"],
        Sort::GoTo => &["flow", "exits"],
        Sort::SubEnd => &["exit"],
    };
    if present.iter().any(|(field, here)| *here && !own.contains(field)) {
        return Err(FormatError::Fields);
    }
    let next = link(file.next.flatten())?;
    let kind = match file.sort {
        Sort::Start => BlockKind::Start { next },
        Sort::Message => BlockKind::Message { text: texts(need(file.text)?, Message::parse)?, next },
        Sort::Buttons => BlockKind::Buttons {
            text: texts(need(file.text)?, Message::parse)?,
            buttons: need(file.buttons)?.into_iter().map(button).collect::<Result<_, _>>()?,
        },
        Sort::Answer => BlockKind::Answer(response_id(&need(file.response)?)?),
        Sort::AskId => BlockKind::AskId {
            prompt: PromptCode::parse(&need(file.prompt)?).map_err(invalid)?,
            received: link(file.received.flatten())?,
            skipped: link(file.skipped.flatten())?,
        },
        Sort::Team => BlockKind::Team,
        Sort::Mark => {
            let tag = need(file.tag)?;
            let parsed = TagId::parse(&tag).ok().filter(|t| t.as_uuid().hyphenated().to_string() == tag);
            BlockKind::Mark { tag: parsed.ok_or(FormatError::Tag)?, next }
        }
        Sort::GoTo => BlockKind::GoTo {
            flow: FlowId::new(need(file.flow)?).map_err(invalid)?,
            exits: need(file.exits)?.into_iter().map(link).collect::<Result<_, _>>()?,
        },
        Sort::SubEnd => BlockKind::SubEnd { exit: need(file.exit)? },
    };
    Ok(Block { id: block_id(file.id)?, kind })
}

fn button(file: ButtonFile) -> Result<Button, FormatError> {
    let mark = match file.mark {
        MarkFile::Ordinary => ButtonMark::Ordinary,
        MarkFile::Sensitive => ButtonMark::Sensitive,
    };
    Ok(Button { label: texts(file.label, Label::parse)?, next: link(file.next)?, mark })
}
