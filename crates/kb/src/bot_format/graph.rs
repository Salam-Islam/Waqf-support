//! Fichier d'échange au format 3 : le graphe du bot et ses questions (ADR 0019, ADR 0027, BOT §8 et §17). Versions et
//! exports s'écrivent dans ce format ; le format 2, sans question mais avec une demande d'identifiant, se lit encore. Mêmes règles que le format 1 : lu en
//! bloc ou refusé en bloc, erreurs sans valeur du fichier, prochains identifiants jamais lus du fichier (ils suivent
//! les plus grands du graphe). Le format 1 se lit aussi, converti par `domain::bot::graph::from_outline`.

use domain::bot::graph::{
    AnswerKind, AnswerName, Block, BlockId, BlockKind, Button, Channel, Filing, Flow, FlowId, FlowKind, Graph,
    GraphDraft, GraphError, PathPrefix, Screens, ScreensError, Skip, Trigger, from_outline, screens,
};
use domain::bot::{Description, Label, Message, Texts};
use domain::catalogue::CatalogueCode;
use domain::conversation::Priority;
use domain::response::{AllowedLinks, LinkParts, ResponseError};
use domain::youtube::YouTube;
use domain::{ArticleId, ArticleImageId, BotListId, Locale, ResponseId, TagId, limits};
use serde::{Deserialize, Serialize};

use super::{
    CitedResponse, FormatError, Head, Pairs, RawVersion, ResponseFile, bounded, cited, json_error, locale, pairs,
    response_file, response_id, sorted, texts,
};

/// Format du graphe, celui de tout ce qui s'écrit.
pub const GRAPH_FORMAT: u32 = 3;

/// Le graphe d'avant les questions, encore lu : brouillon, version ou fichier gardés.
pub const OLD_GRAPH_FORMAT: u32 = 2;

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

    /// Les écrans d'un parcours dans une langue, avec les textes des réponses (P5-T4a).
    pub fn screens(&self, flow: FlowId, locale: &Locale) -> Result<Screens, ScreensError> {
        screens(self.draft.graph(), flow, locale, |id| {
            let cited = self.responses.iter().find(|r| r.id == id)?;
            cited.texts.iter().find(|(l, _)| l == locale).map(|(_, text)| text)
        })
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
    name: Given<String>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    answer: Given<AnswerFile>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    fallback: Given<Pairs>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    received: Given<u32>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    skipped: Given<u32>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    tag: Given<String>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    product: Given<String>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    priority: Given<String>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    url: Given<String>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    image: Given<String>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    article: Given<String>,
    #[serde(default, deserialize_with = "given", skip_serializing_if = "Option::is_none")]
    list: Given<String>,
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
    /// Identifiant demandé, au format 2 seulement : devient une question.
    AskId,
    Question,
    Team,
    /// « Classer » : une étiquette, un produit ou une priorité.
    Mark,
    Link,
    Video,
    /// L'image elle-même reste dans la bibliothèque : le fichier n'en porte que le numéro.
    Image,
    /// Le numéro de l'original ; le texte de l'article reste au centre d'aide.
    Article,
    /// Le numéro de la liste ; `text` est le remerciement.
    List,
    GoTo,
    SubEnd,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum AnswerFile {
    ShortText,
    LongText,
    Number,
    Date,
    Email,
    Identifier,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ButtonFile {
    label: Pairs,
    next: Option<u32>,
}

/// Lit un fichier d'échange au format 1, 2 ou 3 ; `name` nomme l'unique parcours d'un fichier au format 1. Les liens des
/// réponses et des blocs Lien sont relus avec la liste autorisée du jour.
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

/// Comme [`read_graph`], sans le format 1 : le fichier des textes d'une version gardée en base.
pub fn read_graph_file(bytes: &[u8], allowed: &AllowedLinks) -> Result<GraphExchange, FormatError> {
    let (draft, files) = parse(bytes)?;
    links(draft.graph(), allowed)?;
    let responses = cited(answers(draft.graph()), files, allowed)?;
    Ok(GraphExchange { draft, responses })
}

/// Le graphe d'un fichier gardé en base et ses prochains identifiants, sans relire les liens : pour en tirer un autre contenu,
/// dont [`read_answers`] relit alors les liens.
pub fn read_graph_draft(bytes: &[u8]) -> Result<GraphDraft, FormatError> {
    parse(bytes).map(|(draft, _)| draft)
}

/// Les réponses de ce fichier que `graph` cite, sauf `except`. Les liens relus avec la liste du jour sont ceux du seul contenu
/// gardé : ceux des réponses rendues et ceux des blocs de `graph`.
pub fn read_answers(
    bytes: &[u8],
    graph: &Graph,
    except: &[ResponseId],
    allowed: &AllowedLinks,
) -> Result<Vec<CitedResponse>, FormatError> {
    links(graph, allowed)?;
    let kept: Vec<ResponseId> = answers(graph).into_iter().filter(|id| !except.contains(id)).collect();
    let mut files = parse(bytes)?.1;
    files.retain(|file| response_id(&file.id).is_ok_and(|id| kept.contains(&id)));
    cited(kept, files, allowed)
}

/// Les adresses des blocs Lien, relues avec la liste du jour.
fn links(graph: &Graph, allowed: &AllowedLinks) -> Result<(), FormatError> {
    let refused = |b: &Block| matches!(&b.kind, BlockKind::Link { to, .. } if !allowed.admits(to));
    if graph.flows().iter().flat_map(|f| &f.blocks).any(refused) {
        return Err(FormatError::Response(ResponseError::LinkNotAllowed));
    }
    Ok(())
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

/// Format déclaré par un fichier gardé en base, sans le lire en entier ; `None` s'il n'en dit pas de lisible.
pub fn graph_format(bytes: &[u8]) -> Option<u32> {
    let head: Head = serde_json::from_slice(bytes).ok()?;
    u32::try_from(head.format).ok()
}

/// Le graphe d'un fichier au format 2 ou 3 et ses réponses, encore à vérifier.
fn parse(bytes: &[u8]) -> Result<(GraphDraft, Vec<ResponseFile>), FormatError> {
    if bytes.len() > limits::BOT_FILE_MAX_BYTES {
        return Err(FormatError::TooLarge);
    }
    let head: Head = serde_json::from_slice(bytes).map_err(|e| json_error(&e))?;
    if head.format > u64::from(GRAPH_FORMAT) {
        return Err(FormatError::FutureFormat);
    }
    let old = head.format == u64::from(OLD_GRAPH_FORMAT);
    if !old && head.format != u64::from(GRAPH_FORMAT) {
        return Err(FormatError::UnknownFormat);
    }
    let file: GraphFile = serde_json::from_slice(bytes).map_err(|e| json_error(&e))?;
    let flows = file.flows.into_iter().map(|f| flow(f, old)).collect::<Result<Vec<_>, _>>()?;
    let graph = Graph::new(flows).map_err(FormatError::Graph)?;
    let after = |n: Option<u32>| n.unwrap_or(0).checked_add(1).ok_or(FormatError::Ids);
    let blocks = || graph.flows().iter().flat_map(|f| &f.blocks);
    // Une question citée ou un sous-parcours visé, même absents (constats « prêt »), réservent leur identifiant.
    let cited = blocks().flat_map(|b| b.kind.cited()).map(BlockId::get);
    let next_block = after(blocks().map(|b| b.id.get()).chain(cited).max())?;
    let called = blocks().filter_map(|b| b.kind.called()).map(FlowId::get);
    let next_flow = after(graph.flows().iter().map(|f| f.id.get()).chain(called).max())?;
    let draft = GraphDraft::new(graph, 0, next_block, next_flow).map_err(|_| FormatError::Ids)?;
    Ok((draft, file.responses))
}

fn invalid<E>(_: E) -> FormatError {
    FormatError::Graph(GraphError::Invalid)
}

fn flow(file: FlowFile, old: bool) -> Result<Flow, FormatError> {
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
        blocks: file.blocks.into_iter().map(|b| block(b, old)).collect::<Result<_, _>>()?,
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

/// `old` : fichier au format 2, qui a l'identifiant demandé mais pas encore la question.
fn block(file: BlockFile, old: bool) -> Result<Block, FormatError> {
    // Champs présents, dans l'ordre de `BlockFile` ; une sorte n'admet que les siens.
    let present = [
        ("next", file.next.is_some()),
        ("text", file.text.is_some()),
        ("buttons", file.buttons.is_some()),
        ("response", file.response.is_some()),
        ("prompt", file.prompt.is_some()),
        ("name", file.name.is_some()),
        ("answer", file.answer.is_some()),
        ("fallback", file.fallback.is_some()),
        ("received", file.received.is_some()),
        ("skipped", file.skipped.is_some()),
        ("tag", file.tag.is_some()),
        ("product", file.product.is_some()),
        ("priority", file.priority.is_some()),
        ("url", file.url.is_some()),
        ("image", file.image.is_some()),
        ("article", file.article.is_some()),
        ("list", file.list.is_some()),
        ("flow", file.flow.is_some()),
        ("exits", file.exits.is_some()),
        ("exit", file.exit.is_some()),
    ];
    let own: &[&str] = match file.sort {
        Sort::Start => &["next"],
        Sort::Message => &["next", "text"],
        Sort::Buttons => &["text", "buttons"],
        Sort::Answer => &["response"],
        Sort::AskId if old => &["prompt", "received", "skipped"],
        Sort::Question if !old => &["name", "answer", "text", "fallback", "received", "skipped"],
        Sort::Link | Sort::Video if !old => &["next", "text", "url"],
        Sort::Image if !old => &["next", "text", "image"],
        Sort::Article if !old => &["next", "article"],
        Sort::List if !old => &["text", "list"],
        Sort::Mark if !old => &["next", "tag", "product", "priority"],
        Sort::AskId | Sort::Question | Sort::Link | Sort::Video | Sort::Image | Sort::Article | Sort::List => {
            return Err(FormatError::Fields);
        }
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
        Sort::AskId => {
            prompt_code(&need(file.prompt)?)?;
            BlockKind::Question {
                name: AnswerName::numbered(block_id(file.id)?),
                answer: AnswerKind::Identifier,
                text: Texts::new(Vec::new())?,
                fallback: Texts::new(Vec::new())?,
                received: link(file.received.flatten())?,
                skipped: Skip::To(link(file.skipped.flatten())?),
            }
        }
        Sort::Question => BlockKind::Question {
            name: AnswerName::parse(&need(file.name)?)?,
            answer: answer_kind(&need(file.answer)?),
            text: texts(need(file.text)?, Message::parse)?,
            fallback: texts(need(file.fallback)?, Label::parse)?,
            received: link(file.received.flatten())?,
            skipped: file.skipped.map_or(Ok(Skip::Never), |to| link(to).map(Skip::To))?,
        },
        Sort::Team => BlockKind::Team,
        Sort::Mark => {
            let set = match (file.tag, file.product, file.priority) {
                (Some(tag), None, None) => Filing::Tag(tag_id(&tag.ok_or(FormatError::Fields)?)?),
                (None, Some(code), None) => {
                    let code = CatalogueCode::parse(&code.ok_or(FormatError::Fields)?);
                    Filing::Product(code.map_err(|_| FormatError::Filing)?)
                }
                (None, None, Some(priority)) => {
                    let priority = Priority::parse(&priority.ok_or(FormatError::Fields)?);
                    Filing::Priority(priority.ok_or(FormatError::Filing)?)
                }
                _ => return Err(FormatError::Fields),
            };
            BlockKind::Mark { set, next }
        }
        // Une seule écriture par adresse : celle que `write_graph` rend.
        Sort::Link => {
            let (url, text) = (need(file.url)?, texts(need(file.text)?, Label::parse)?);
            let to = LinkParts::parse(&url).ok().filter(|to| to.url() == url).ok_or(FormatError::Address)?;
            BlockKind::Link { text, to, next }
        }
        Sort::Video => {
            let (url, title) = (need(file.url)?, texts(need(file.text)?, Label::parse)?);
            let video = YouTube::parse(&url).filter(|video| video.url() == url).ok_or(FormatError::Address)?;
            BlockKind::Video { title, video, next }
        }
        Sort::Image => {
            let (image, text) = (image_id(&need(file.image)?)?, texts(need(file.text)?, Description::parse)?);
            BlockKind::Image { image, text, next }
        }
        Sort::Article => BlockKind::Article { article: article_id(&need(file.article)?)?, next },
        Sort::List => {
            BlockKind::List { list: list_id(&need(file.list)?)?, thanks: texts(need(file.text)?, Message::parse)? }
        }
        Sort::GoTo => BlockKind::GoTo {
            flow: FlowId::new(need(file.flow)?).map_err(invalid)?,
            exits: need(file.exits)?.into_iter().map(link).collect::<Result<_, _>>()?,
        },
        Sort::SubEnd => BlockKind::SubEnd { exit: need(file.exit)? },
    };
    Ok(Block { id: block_id(file.id)?, kind })
}

fn tag_id(tag: &str) -> Result<TagId, FormatError> {
    TagId::parse(tag).ok().filter(|t| t.as_uuid().hyphenated().to_string() == tag).ok_or(FormatError::Tag)
}

fn image_id(image: &str) -> Result<ArticleImageId, FormatError> {
    let same = |id: &ArticleImageId| id.as_uuid().hyphenated().to_string() == image;
    ArticleImageId::parse(image).ok().filter(same).ok_or(FormatError::Image)
}

fn article_id(article: &str) -> Result<ArticleId, FormatError> {
    let same = |id: &ArticleId| id.as_uuid().hyphenated().to_string() == article;
    ArticleId::parse(article).ok().filter(same).ok_or(FormatError::Article)
}

fn list_id(list: &str) -> Result<BotListId, FormatError> {
    let same = |id: &BotListId| id.as_uuid().hyphenated().to_string() == list;
    BotListId::parse(list).ok().filter(same).ok_or(FormatError::List)
}

fn answer_kind(file: &AnswerFile) -> AnswerKind {
    match file {
        AnswerFile::ShortText => AnswerKind::ShortText,
        AnswerFile::LongText => AnswerKind::LongText,
        AnswerFile::Number => AnswerKind::Number,
        AnswerFile::Date => AnswerKind::Date,
        AnswerFile::Email => AnswerKind::Email,
        AnswerFile::Identifier => AnswerKind::Identifier,
    }
}

fn answer_file(kind: AnswerKind) -> AnswerFile {
    match kind {
        AnswerKind::ShortText => AnswerFile::ShortText,
        AnswerKind::LongText => AnswerFile::LongText,
        AnswerKind::Number => AnswerFile::Number,
        AnswerKind::Date => AnswerFile::Date,
        AnswerKind::Email => AnswerFile::Email,
        AnswerKind::Identifier => AnswerFile::Identifier,
    }
}

/// Code d'une demande d'identifiant du format 2, vérifié puis oublié : l'intitulé de la question reste à écrire.
fn prompt_code(code: &str) -> Result<(), FormatError> {
    let fits = !code.is_empty() && code.len() <= limits::BOT_PROMPT_CODE_MAX_CHARS;
    let known = |c: char| c.is_ascii_lowercase() || c == '_';
    if fits && code.chars().all(known) { Ok(()) } else { Err(FormatError::Graph(GraphError::Invalid)) }
}

fn button(file: ButtonFile) -> Result<Button, FormatError> {
    Ok(Button { label: texts(file.label, Label::parse)?, next: link(file.next)? })
}

/// Identifiants des réponses citées par les blocs Réponse, dans l'ordre du graphe.
fn answers(graph: &Graph) -> Vec<ResponseId> {
    graph.flows().iter().flat_map(|f| &f.blocks).filter_map(|b| b.kind.response()).collect()
}

/// Écrit le fichier canonique au format 3 : clés dans un ordre fixe (celui des structures), seuls les champs de la
/// sorte de chaque bloc, sorties sans suite écrites `null`, langues et réponses triées, retrait de deux espaces ; à graphe
/// égal, mêmes octets (l'ordre des canaux, chemins et langues d'un déclencheur est celui du graphe). [`read_graph`] rend
/// le même graphe et les mêmes réponses, pas le même brouillon : révision remise à zéro et compteurs d'identifiants
/// recalculés depuis le plus grand présent ; un identifiant retiré peut donc resservir, et le stockage (P5-T3e) garde ses
/// propres compteurs sans jamais les reculer à l'import. Refusé au-delà de `BOT_FILE_MAX_BYTES`, la limite
/// de lecture.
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
        name: None,
        answer: None,
        fallback: None,
        received: None,
        skipped: None,
        tag: None,
        product: None,
        priority: None,
        url: None,
        image: None,
        article: None,
        list: None,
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
        BlockKind::Question { name, answer, text, fallback, received, skipped } => {
            file.sort = Sort::Question;
            (file.name, file.answer) = (some(name.as_str().to_owned()), Some(Some(answer_file(*answer))));
            (file.text, file.fallback) = (Some(Some(pairs(text))), Some(Some(pairs(fallback))));
            file.received = id(*received);
            // Champ absent : on ne peut pas passer la question.
            file.skipped = match skipped {
                Skip::Never => None,
                Skip::To(to) => id(*to),
            };
        }
        BlockKind::Team => file.sort = Sort::Team,
        BlockKind::Mark { set, next } => {
            (file.sort, file.next) = (Sort::Mark, id(*next));
            match set {
                Filing::Tag(tag) => file.tag = some(tag.as_uuid().hyphenated().to_string()),
                Filing::Product(product) => file.product = some(product.as_str().to_owned()),
                Filing::Priority(priority) => file.priority = some(priority.as_str().to_owned()),
            }
        }
        BlockKind::Link { text, to, next } => {
            (file.sort, file.next) = (Sort::Link, id(*next));
            (file.text, file.url) = (Some(Some(pairs(text))), some(to.url()));
        }
        BlockKind::Video { title, video, next } => {
            (file.sort, file.next) = (Sort::Video, id(*next));
            (file.text, file.url) = (Some(Some(pairs(title))), some(video.url()));
        }
        BlockKind::Image { image, text, next } => {
            (file.sort, file.next) = (Sort::Image, id(*next));
            (file.text, file.image) = (Some(Some(pairs(text))), some(image.as_uuid().hyphenated().to_string()));
        }
        BlockKind::Article { article, next } => {
            (file.sort, file.next) = (Sort::Article, id(*next));
            file.article = some(article.as_uuid().hyphenated().to_string());
        }
        BlockKind::List { list, thanks } => {
            file.sort = Sort::List;
            (file.text, file.list) = (Some(Some(pairs(thanks))), some(list.as_uuid().hyphenated().to_string()));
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
