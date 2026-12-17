//! Lecture du fichier d'échange au format 2 : le graphe du bot (ADR 0019, BOT §8 et §16). Le lecteur est livré une
//! version avant l'écrivain (ADR 0019) : cette version écrit encore le format 1. Mêmes règles que le format 1 : lu en
//! bloc ou refusé en bloc, erreurs sans valeur du fichier, prochains identifiants jamais lus du fichier (ils suivent
//! les plus grands du graphe). Le format 1 se lit aussi, converti par `domain::bot::graph::from_outline`.

use domain::bot::graph::{
    Block, BlockId, BlockKind, Button, ButtonMark, Channel, Flow, FlowId, FlowKind, Graph, GraphDraft, GraphError,
    PathPrefix, PromptCode, Trigger, from_outline,
};
use domain::bot::{BotError, Label, Message};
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
    format: u32,
    flows: Vec<FlowFile>,
    responses: Vec<ResponseFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FlowFile {
    id: u32,
    name: String,
    kind: FlowKindFile,
    trigger: Option<TriggerFile>,
    exits: Option<Vec<String>>,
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

/// Un bloc : sa sorte et les seuls champs de cette sorte (vérifié après lecture, refus sinon).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BlockFile {
    id: u32,
    #[serde(rename = "type")]
    sort: Sort,
    next: Option<u32>,
    text: Option<Pairs>,
    buttons: Option<Vec<ButtonFile>>,
    response: Option<String>,
    prompt: Option<String>,
    received: Option<u32>,
    skipped: Option<u32>,
    tag: Option<String>,
    flow: Option<u32>,
    exits: Option<Vec<Option<u32>>>,
    exit: Option<usize>,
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
    if file.format != GRAPH_FORMAT {
        return Err(FormatError::UnknownFormat);
    }
    let flows = file.flows.into_iter().map(flow).collect::<Result<Vec<_>, _>>()?;
    let graph = Graph::new(flows).map_err(FormatError::Graph)?;
    let answers = graph.flows().iter().flat_map(|f| &f.blocks).filter_map(|b| match b.kind {
        BlockKind::Answer(id) => Some(id),
        _ => None,
    });
    let responses = cited(answers.collect(), file.responses, allowed)?;
    let after = |n: Option<u32>| n.unwrap_or(0).checked_add(1).ok_or(FormatError::Plan(BotError::Id));
    let next_block = after(graph.flows().iter().flat_map(|f| &f.blocks).map(|b| b.id.get()).max())?;
    let next_flow = after(graph.flows().iter().map(|f| f.id.get()).max())?;
    let draft =
        GraphDraft::new(graph, 0, next_block, next_flow).map_err(|_| FormatError::Graph(GraphError::Invalid))?;
    Ok(GraphExchange { draft, responses })
}

fn invalid<E>(_: E) -> FormatError {
    FormatError::Graph(GraphError::Invalid)
}

fn flow(file: FlowFile) -> Result<Flow, FormatError> {
    let kind = match (file.kind, file.trigger, file.exits) {
        (FlowKindFile::Main, Some(t), None) => FlowKind::Main(Trigger {
            channels: t
                .channels
                .into_iter()
                .map(|c| match c {
                    ChannelFile::Site => Channel::Site,
                    ChannelFile::App => Channel::App,
                })
                .collect(),
            paths: t.paths.iter().map(|p| PathPrefix::parse(p)).collect::<Result<_, _>>().map_err(invalid)?,
            locales: t.locales.iter().map(|l| locale(l)).collect::<Result<_, _>>()?,
        }),
        (FlowKindFile::Default, None, None) => FlowKind::Default,
        (FlowKindFile::Sub, None, Some(exits)) => {
            FlowKind::Sub { exits: exits.iter().map(|e| Label::parse(e)).collect::<Result<_, _>>()? }
        }
        _ => return Err(FormatError::Kind),
    };
    Ok(Flow {
        id: FlowId::new(file.id).map_err(invalid)?,
        name: Label::parse(&file.name)?,
        kind,
        blocks: file.blocks.into_iter().map(block).collect::<Result<_, _>>()?,
    })
}

fn block_id(n: u32) -> Result<BlockId, FormatError> {
    BlockId::new(n).map_err(invalid)
}

fn link(n: Option<u32>) -> Result<Option<BlockId>, FormatError> {
    n.map(block_id).transpose()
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
        return Err(FormatError::Kind);
    }
    let next = link(file.next)?;
    let kind = match (file.sort, file.text, file.buttons) {
        (Sort::Start, _, _) => BlockKind::Start { next },
        (Sort::Message, Some(text), _) => BlockKind::Message { text: texts(text, Message::parse)?, next },
        (Sort::Buttons, Some(text), Some(buttons)) => BlockKind::Buttons {
            text: texts(text, Message::parse)?,
            buttons: buttons.into_iter().map(button).collect::<Result<_, _>>()?,
        },
        (Sort::Answer, _, _) => BlockKind::Answer(response_id(&file.response.ok_or(FormatError::Kind)?)?),
        (Sort::AskId, _, _) => BlockKind::AskId {
            prompt: PromptCode::parse(&file.prompt.ok_or(FormatError::Kind)?).map_err(invalid)?,
            received: link(file.received)?,
            skipped: link(file.skipped)?,
        },
        (Sort::Team, _, _) => BlockKind::Team,
        (Sort::Mark, _, _) => {
            let tag = file.tag.ok_or(FormatError::Kind)?;
            let parsed = TagId::parse(&tag).ok().filter(|t| t.as_uuid().hyphenated().to_string() == tag);
            BlockKind::Mark { tag: parsed.ok_or(FormatError::Tag)?, next }
        }
        (Sort::GoTo, _, _) => BlockKind::GoTo {
            flow: FlowId::new(file.flow.ok_or(FormatError::Kind)?).map_err(invalid)?,
            exits: file.exits.ok_or(FormatError::Kind)?.into_iter().map(link).collect::<Result<_, _>>()?,
        },
        (Sort::SubEnd, _, _) => BlockKind::SubEnd { exit: file.exit.ok_or(FormatError::Kind)? },
        (Sort::Message | Sort::Buttons, _, _) => return Err(FormatError::Kind),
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
