//! Lecture du fichier d'échange au format 2 : le graphe du bot (ADR 0019, BOT §8 et §16). Le lecteur est livré une
//! version avant l'écrivain (ADR 0019) : cette version écrit encore le format 1. Mêmes règles que le format 1 : lu en
//! bloc ou refusé en bloc, erreurs sans valeur du fichier, prochains identifiants jamais lus du fichier (ils suivent
//! les plus grands du graphe). Le format 1 se lit aussi, converti par `domain::bot::graph::from_outline`.

use domain::bot::graph::{
    Block, BlockId, BlockKind, Button, Channel, Flow, FlowId, FlowKind, Graph, GraphDraft, GraphError, PathPrefix,
    PromptCode, Trigger, from_outline,
};
use domain::bot::{Label, Message, Texts};
use domain::response::AllowedLinks;
use domain::{Locale, ResponseId, TagId, limits};
use serde::{Deserialize, Serialize};

use super::{
    CitedResponse, FormatError, Head, Pairs, RawVersion, ResponseFile, bounded, cited, cited_bytes, json_error, locale,
    pairs, response_file, response_id, sorted, texts,
};

/// Format du graphe, lu par cette version.
pub const GRAPH_FORMAT: u32 = 2;

/// Un graphe en attente (révision 0) et exactement les réponses qu'il cite, chacune une fois, triées par identifiant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphExchange {
    draft: GraphDraft,
    responses: Vec<CitedResponse>,
}

impl GraphExchange {
    /// Comme `Exchange::new` : exactement les réponses citées par les blocs Réponse, chacune une fois ; textes triés
    /// par langue, réponses triées par identifiant.
    pub fn new(draft: GraphDraft, responses: Vec<CitedResponse>) -> Result<Self, FormatError> {
        let responses = sorted(&answers(draft.graph()), responses)?;
        Ok(Self { draft, responses })
    }
    pub fn draft(&self) -> &GraphDraft {
        &self.draft
    }
    pub fn responses(&self) -> &[CitedResponse] {
        &self.responses
    }

    /// Octets des textes que le visiteur reçoit dans cette langue (messages, boutons, réponses et leurs liens, une fois
    /// chacun) : la table d'écrans de cette langue ne peut pas être plus petite.
    pub fn text_bytes(&self, locale: &Locale) -> usize {
        let message = |t: &Texts<Message>| t.get(locale).map_or(0, |m| m.as_str().len());
        let label = |b: &Button| b.label.get(locale).map_or(0, |l| l.as_str().len());
        let blocks = self.draft.graph().flows().iter().flat_map(|f| &f.blocks).map(|b| match &b.kind {
            BlockKind::Message { text, .. } => message(text),
            BlockKind::Buttons { text, buttons } => message(text) + buttons.iter().map(label).sum::<usize>(),
            _ => 0,
        });
        blocks.sum::<usize>() + cited_bytes(&self.responses, locale)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GraphFile {
    /// Déjà lu par `Head`.
    #[serde(rename = "format")]
    _format: u32,
    flows: Vec<FlowFile>,
    responses: Vec<ResponseFile>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FlowFile {
    id: u32,
    name: String,
    kind: FlowKindFile,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    trigger: Given<TriggerFile>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    exits: Given<Vec<String>>,
    blocks: Vec<BlockFile>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FlowKindFile {
    Main,
    Default,
    Sub,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TriggerFile {
    channels: Vec<ChannelFile>,
    paths: Vec<String>,
    locales: Vec<String>,
}

#[derive(Serialize, Deserialize)]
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
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BlockFile {
    id: u32,
    #[serde(rename = "type")]
    sort: Sort,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    next: Given<u32>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    text: Given<Pairs>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    buttons: Given<Vec<ButtonFile>>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    response: Given<String>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    prompt: Given<String>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    received: Given<u32>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    skipped: Given<u32>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    tag: Given<String>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    flow: Given<u32>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    exits: Given<Vec<Option<u32>>>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    exit: Given<usize>,
}

#[derive(Serialize, Deserialize)]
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

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ButtonFile {
    label: Pairs,
    next: Option<u32>,
}

/// Lit un fichier d'échange au format 1 ou 2 ; `name` nomme l'unique parcours d'un fichier au format 1. Les liens des
/// réponses sont relus avec la liste autorisée du jour.
pub fn read_graph(bytes: &[u8], allowed: &AllowedLinks, name: &Label) -> Result<GraphExchange, FormatError> {
    if bytes.len() > limits::BOT_FILE_MAX_BYTES {
        return Err(FormatError::TooLarge);
    }
    let head: Head = serde_json::from_slice(bytes).map_err(|e| json_error(&e))?;
    if head.format == u64::from(super::FORMAT) {
        let old = super::read(bytes, allowed)?;
        let draft = from_outline(old.outline(), name.clone()).map_err(FormatError::Convert)?;
        return Ok(GraphExchange { draft, responses: old.responses().to_vec() });
    }
    read_graph_file(bytes, allowed)
}

/// Comme [`read_graph`], au format 2 seulement : le fichier des textes d'une version gardée en base.
pub fn read_graph_file(bytes: &[u8], allowed: &AllowedLinks) -> Result<GraphExchange, FormatError> {
    let (draft, files) = parse(bytes)?;
    let responses = cited(answers(draft.graph()), files, allowed)?;
    Ok(GraphExchange { draft, responses })
}

/// Relit un graphe écrit par [`write_graph_plan`] : révision 0, prochains identifiants au plancher (ceux de la base
/// font foi).
pub fn read_graph_plan(bytes: &[u8]) -> Result<Graph, FormatError> {
    let (draft, files) = parse(bytes)?;
    if files.is_empty() { Ok(draft.graph().clone()) } else { Err(FormatError::UncitedResponse) }
}

/// Le graphe et le texte de chaque réponse par code de langue, tels qu'écrits, sans relire les liens : pour comparer
/// deux versions (retour arrière), jamais pour servir ni mettre en ligne.
pub fn read_graph_for_compare(bytes: &[u8]) -> Result<RawVersion, FormatError> {
    let (draft, files) = parse(bytes)?;
    let (mut responses, mut official) = (Vec::new(), Vec::new());
    for file in files {
        let id = response_id(&file.id)?;
        if file.official {
            official.push(id);
        }
        responses.push((id, file.texts.0));
    }
    Ok((draft.graph().clone(), responses, official))
}

/// Le graphe d'un fichier au format 2 et ses réponses, encore à vérifier.
fn parse(bytes: &[u8]) -> Result<(GraphDraft, Vec<ResponseFile>), FormatError> {
    if bytes.len() > limits::BOT_FILE_MAX_BYTES {
        return Err(FormatError::TooLarge);
    }
    let head: Head = serde_json::from_slice(bytes).map_err(|e| json_error(&e))?;
    if head.format > u64::from(GRAPH_FORMAT) {
        return Err(FormatError::FutureFormat);
    }
    if head.format != u64::from(GRAPH_FORMAT) {
        return Err(FormatError::UnknownFormat);
    }
    let file: GraphFile = serde_json::from_slice(bytes).map_err(|e| json_error(&e))?;
    let flows = file.flows.into_iter().map(flow).collect::<Result<Vec<_>, _>>()?;
    let graph = Graph::new(flows).map_err(FormatError::Graph)?;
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
    Ok((draft, file.responses))
}

fn invalid<E>(_: E) -> FormatError {
    FormatError::Graph(GraphError::Invalid)
}

fn flow(file: FlowFile) -> Result<Flow, FormatError> {
    let kind = match (file.kind, file.trigger, file.exits) {
        // Tailles et doublons du déclencheur : `Graph::new`, qui borne les listes avant de chercher les doublons.
        (FlowKindFile::Main, Some(Some(t)), None) => trigger(t)?,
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
    Ok(Button { label: texts(file.label, Label::parse)?, next: link(file.next)? })
}

/// Identifiants des réponses citées par les blocs Réponse, dans l'ordre du graphe.
fn answers(graph: &Graph) -> Vec<ResponseId> {
    graph
        .flows()
        .iter()
        .flat_map(|f| &f.blocks)
        .filter_map(|b| match b.kind {
            BlockKind::Answer(id) => Some(id),
            _ => None,
        })
        .collect()
}

/// Écrit le fichier canonique au format 2 : clés dans un ordre fixe (celui des structures), seuls les champs de la
/// sorte de chaque bloc, sorties sans suite écrites `null`, langues et réponses triées, retrait de deux espaces ; à graphe
/// égal, mêmes octets (l'ordre des canaux, chemins et langues d'un déclencheur est celui du graphe). [`read_graph`] rend
/// le même graphe et les mêmes réponses, pas le même brouillon : révision remise à zéro et compteurs d'identifiants
/// recalculés depuis le plus grand présent ; un identifiant retiré peut donc resservir, et le stockage (P5-T3e) garde ses
/// propres compteurs sans jamais les reculer à l'import. Refusé au-delà de `BOT_FILE_MAX_BYTES`, la limite
/// de lecture. Les exports écrivent encore le format 1 (ADR 0019 : le lecteur d'abord).
pub fn write_graph(exchange: &GraphExchange) -> Result<Vec<u8>, FormatError> {
    write_file(exchange.draft().graph(), exchange.responses().iter().map(response_file).collect())
}

/// Écrit le graphe seul (sans réponses), pour les changements en attente : même écriture et même limite.
pub fn write_graph_plan(graph: &Graph) -> Result<Vec<u8>, FormatError> {
    write_file(graph, Vec::new())
}

fn write_file(graph: &Graph, responses: Vec<ResponseFile>) -> Result<Vec<u8>, FormatError> {
    let file = GraphFile { _format: GRAPH_FORMAT, flows: graph.flows().iter().map(flow_file).collect(), responses };
    let mut out = serde_json::to_vec_pretty(&file).map_err(|_| FormatError::Write)?;
    out.push(b'\n');
    bounded(out)
}

fn flow_file(flow: &Flow) -> FlowFile {
    let (kind, trigger, exits) = match &flow.kind {
        FlowKind::Main(t) => {
            let trigger = TriggerFile {
                channels: t
                    .channels
                    .iter()
                    .map(|c| match c {
                        Channel::Site => ChannelFile::Site,
                        Channel::App => ChannelFile::App,
                    })
                    .collect(),
                paths: t.paths.iter().map(|p| p.as_str().to_owned()).collect(),
                locales: t.locales.iter().map(|l| l.as_str().to_owned()).collect(),
            };
            (FlowKindFile::Main, Some(Some(trigger)), None)
        }
        FlowKind::Default => (FlowKindFile::Default, None, None),
        FlowKind::Sub { exits } => {
            (FlowKindFile::Sub, None, Some(Some(exits.iter().map(|e| e.as_str().to_owned()).collect())))
        }
    };
    FlowFile {
        id: flow.id.get(),
        name: flow.name.as_str().to_owned(),
        kind,
        trigger,
        exits,
        blocks: flow.blocks.iter().map(block_file).collect(),
    }
}

fn block_file(block: &Block) -> BlockFile {
    let id = |n: Option<BlockId>| Some(n.map(BlockId::get));
    let some = |text: String| Some(Some(text));
    let mut file = BlockFile {
        id: block.id.get(),
        sort: Sort::Team,
        next: None,
        text: None,
        buttons: None,
        response: None,
        prompt: None,
        received: None,
        skipped: None,
        tag: None,
        flow: None,
        exits: None,
        exit: None,
    };
    match &block.kind {
        BlockKind::Start { next } => (file.sort, file.next) = (Sort::Start, id(*next)),
        BlockKind::Message { text, next } => {
            (file.sort, file.text, file.next) = (Sort::Message, Some(Some(pairs(text))), id(*next));
        }
        BlockKind::Buttons { text, buttons } => {
            let buttons =
                buttons.iter().map(|b| ButtonFile { label: pairs(&b.label), next: b.next.map(BlockId::get) }).collect();
            (file.sort, file.text, file.buttons) = (Sort::Buttons, Some(Some(pairs(text))), Some(Some(buttons)));
        }
        BlockKind::Answer(r) => (file.sort, file.response) = (Sort::Answer, some(r.as_uuid().hyphenated().to_string())),
        BlockKind::AskId { prompt, received, skipped } => {
            file.sort = Sort::AskId;
            file.prompt = Some(Some(prompt.as_str().to_owned()));
            (file.received, file.skipped) = (id(*received), id(*skipped));
        }
        BlockKind::Team => file.sort = Sort::Team,
        BlockKind::Mark { tag, next } => {
            (file.sort, file.tag, file.next) = (Sort::Mark, some(tag.as_uuid().hyphenated().to_string()), id(*next))
        }
        BlockKind::GoTo { flow, exits } => {
            file.sort = Sort::GoTo;
            file.flow = Some(Some(flow.get()));
            file.exits = Some(Some(exits.iter().map(|e| e.map(BlockId::get)).collect()));
        }
        BlockKind::SubEnd { exit } => (file.sort, file.exit) = (Sort::SubEnd, Some(Some(*exit))),
    }
    file
}
