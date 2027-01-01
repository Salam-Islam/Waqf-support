//! Graphe du bot (P5-T1e1, ADR 0019, BOT §16) : parcours ordonnés par priorité (le parcours par défaut en dernier) et
//! sous-parcours (sorties nommées, un niveau d'appel), faits de blocs typés, le Début en premier ; chaque sortie porte un
//! lien au plus vers un bloc du même parcours. [`Graph::new`] refuse tout graphe qui ne tient pas les règles « bien
//! formé », quel que soit le chemin ; ce qui ne bloque que la mise en ligne relève de « prêt » (e2). La disposition
//! (positions, notes) vit hors du contenu (`bot_layout`, `bot_notes`, ADR 0019 §3).
//!
//! Ajouter une sorte de bloc à [`BlockKind`] ne compile pas tant que chaque règle ne la traite pas : une règle qui regarde
//! toutes les sortes les nomme, sans cas « le reste » (BOT §17).

#![deny(clippy::wildcard_enum_match_arm)]

use std::collections::{BTreeMap, BTreeSet};

mod alone;
mod asked;
mod compare;
mod convert;
mod copy;
mod filing;
mod into_sub;
pub mod joined;
pub mod layout;
mod ops;
mod question;
pub mod risk;
mod screens;
pub mod second_person;
mod table;
mod take_back;
pub mod trail;
mod undo;
pub mod walk;
pub use alone::{correct, is_subject, withdraw};
pub use compare::{GraphChange, TextOf, became, compare};
pub use convert::{ConvertError, from_outline};
pub use filing::{Filed, Filing};
pub use ops::{GraphDraft, GraphOp, GraphOpError};
pub use question::{Answer, AnswerError, AnswerKind, AnswerName, DIGIT_ZEROS};
pub use screens::{Body, Choice, Go, Said, Screens, ScreensError, View, Word, screens};
pub use table::{Entry, Row, TableError, compile, compile_within};
pub use take_back::{Part, can_take_back, take_back};
pub use undo::undo;

use super::{Description, Label, Message, Piece, Texts};
use crate::response::LinkParts;
use crate::youtube::YouTube;
use crate::{ArticleId, ArticleImageId, BotListId, Locale, ResponseId, limits};

/// Pourquoi un graphe est refusé. Chaque variante nomme le parcours ou le bloc en cause, jamais un texte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum GraphError {
    #[error("identifiant, chemin ou code invalide")]
    Invalid,
    #[error("trop de parcours")]
    TooManyFlows,
    #[error("trop de blocs dans le bot")]
    TooManyBlocks,
    #[error("trop de blocs dans le parcours {0:?}")]
    FlowBlocks(FlowId),
    #[error("parcours {0:?} en double")]
    DuplicateFlow(FlowId),
    #[error("bloc {0:?} en double")]
    DuplicateBlock(BlockId),
    #[error("le parcours {0:?} doit commencer par le Début, et lui seul")]
    Start(FlowId),
    #[error("parcours par défaut en double, ou parcours {0:?} placé après lui")]
    DefaultMisplaced(FlowId),
    #[error("déclencheur du parcours {0:?} invalide")]
    Trigger(FlowId),
    #[error("sorties du sous-parcours {0:?} : de 1 à 9")]
    SubExits(FlowId),
    #[error("nombre de boutons du bloc {0:?} hors limites")]
    Buttons(BlockId),
    #[error("sortie du bloc {0:?} absente du sous-parcours")]
    Exits(BlockId),
    #[error("le bloc {0:?} vise un bloc inconnu")]
    UnknownLink(BlockId),
    #[error("le bloc {0:?} vise un autre parcours")]
    CrossFlow(BlockId),
    #[error("le bloc {0:?} vise un Début")]
    LinkToStart(BlockId),
    #[error("boucle dans le parcours {0:?}")]
    Cycle(FlowId),
    #[error("trop d'écrans sur un chemin du parcours {0:?}")]
    TooManyScreens(FlowId),
    #[error("trop de blocs sur un chemin du parcours {0:?}")]
    TooManyPathBlocks(FlowId),
    #[error("trop de questions sur un chemin du parcours {0:?}")]
    TooManyQuestions(FlowId),
    #[error("question déjà posée avant l'appel {0:?}")]
    QuestionTwice(BlockId),
    #[error("nom de réponse déjà pris (bloc {0:?})")]
    AnswerName(BlockId),
    #[error("appel de parcours refusé (bloc {0:?})")]
    Call(BlockId),
}

/// Identifiant d'un bloc, unique dans le bot, jamais réutilisé (zéro exclu).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId(u32);

impl BlockId {
    pub fn new(n: u32) -> Result<Self, GraphError> {
        if n == 0 { Err(GraphError::Invalid) } else { Ok(Self(n)) }
    }
    pub fn get(self) -> u32 {
        self.0
    }
}

/// Identifiant d'un parcours ou d'un sous-parcours, unique dans le bot (zéro exclu).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FlowId(u32);

impl FlowId {
    pub fn new(n: u32) -> Result<Self, GraphError> {
        if n == 0 { Err(GraphError::Invalid) } else { Ok(Self(n)) }
    }
    pub fn get(self) -> u32 {
        self.0
    }
}

/// Début de chemin d'une page du site : « / » puis lettres et chiffres ASCII, « / », « - », « _ », « . » ; ni « // »,
/// ni segment « . » ou « .. », ni paramètre, ni ancre. Il est relu avec la liste des sites autorisés à la vérification « prêt ».
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathPrefix(String);

impl PathPrefix {
    pub fn parse(input: &str) -> Result<Self, GraphError> {
        let safe = input.split('/').all(readable) && !input.split('/').any(|segment| segment == "." || segment == "..");
        if !input.starts_with('/') || !safe || input.contains("//") || input.len() > limits::BOT_TRIGGER_PATH_MAX_CHARS
        {
            return Err(GraphError::Invalid);
        }
        Ok(Self(input.to_owned()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Segment de chemin lisible : lettres et chiffres ASCII, « - », « _ », « . ».
fn readable(segment: &str) -> bool {
    segment.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Page visitée, venue du visiteur : seulement son début lisible, segment par segment. Un titre arabe ou encodé, une
/// adresse longue ou des paramètres laissent donc le visiteur dans sa section (« /ar/%D8… » est lue « /ar/ »), sans
/// jamais compter comme lue une partie qui ne l'est pas. L'équipe, elle, écrit un [`PathPrefix`] strict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisitPage(PathPrefix);

impl VisitPage {
    /// `None` (page inconnue) : adresse relative, démesurée, ou avec un segment « . » ou « .. », même encodé.
    pub fn read(input: &str) -> Option<Self> {
        let path = input.split(['?', '#']).next()?.strip_prefix('/')?;
        let dots = |segment: &str| matches!(segment.to_ascii_lowercase().replace("%2e", ".").as_str(), "." | "..");
        if input.len() > limits::BOT_VISIT_PAGE_MAX_BYTES || path.split('/').any(dots) {
            return None;
        }
        let mut kept = String::new();
        for segment in path.split('/') {
            if kept.len() == limits::BOT_TRIGGER_PATH_MAX_CHARS {
                break;
            }
            // La barre reste même devant un segment illisible : « /ar/ » est bien le début de l'adresse.
            kept.push('/');
            let fits = kept.len() + segment.len() <= limits::BOT_TRIGGER_PATH_MAX_CHARS;
            if segment.is_empty() || !fits || !readable(segment) {
                break;
            }
            kept.push_str(segment);
        }
        PathPrefix::parse(&kept).ok().map(Self)
    }
    pub fn as_prefix(&self) -> &PathPrefix {
        &self.0
    }
}

/// Bouton du site ou application.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Site,
    App,
}

impl Channel {
    pub fn code(self) -> &'static str {
        match self {
            Self::Site => "site",
            Self::App => "app",
        }
    }

    pub fn parse(code: &str) -> Option<Self> {
        [Self::Site, Self::App].into_iter().find(|channel| channel.code() == code)
    }
}

/// Conjonction de critères en liste fermée (W3) ; une liste vide ne filtre pas. Ni cookie, ni identifiant, ni historique.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trigger {
    pub channels: Vec<Channel>,
    pub paths: Vec<PathPrefix>,
    pub locales: Vec<Locale>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlowKind {
    /// Parcours à déclencheur ; sa place dans la liste est sa priorité.
    Main(Trigger),
    /// « Tout le reste » : un seul, après tous les parcours à déclencheur.
    Default,
    /// Sous-parcours : sans déclencheur, sorties nommées.
    Sub { exits: Vec<Label> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Button {
    pub label: Texts<Label>,
    pub next: Option<BlockId>,
}

/// « Passer » une question : interdit, ou permis avec sa suite.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    Never,
    To(Option<BlockId>),
}

/// Catalogue fermé (ADR 0019 §5, ADR 0027). Réponse, Équipe et Liste finissent la marche ; les boutons fixes sont ajoutés par le moteur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockKind {
    Start {
        next: Option<BlockId>,
    },
    Message {
        text: Texts<Message>,
        next: Option<BlockId>,
    },
    Buttons {
        text: Texts<Message>,
        buttons: Vec<Button>,
    },
    Answer(ResponseId),
    /// Question au visiteur (F-BOT-14) ; sorties « répondu », puis « passer » si c'est permis. `fallback` remplace la
    /// réponse là où un texte la cite et qu'elle manque ; vide est permis.
    Question {
        name: AnswerName,
        answer: AnswerKind,
        text: Texts<Message>,
        fallback: Texts<Label>,
        received: Option<BlockId>,
        skipped: Skip,
    },
    Team,
    /// « Classer la demande » : rien à voir pour le visiteur.
    Mark {
        set: Filing,
        next: Option<BlockId>,
    },
    /// Lien vers une page d'un site autorisé (F-BOT-15), montré avec l'écran suivant. La liste du jour est relue à « prêt »
    /// et au chargement de la version.
    Link {
        text: Texts<Label>,
        to: LinkParts,
        next: Option<BlockId>,
    },
    /// Vidéo `YouTube` : un lien, jamais un lecteur (ADR 0027 §8).
    Video {
        title: Texts<Label>,
        video: YouTube,
        next: Option<BlockId>,
    },
    /// Image de la bibliothèque commune avec le centre d'aide (F-BOT-15), par son numéro : une version ne montre que la
    /// copie rangée, jamais une adresse. `text` la décrit à qui ne la voit pas.
    Image {
        image: ArticleImageId,
        text: Texts<Description>,
        next: Option<BlockId>,
    },
    /// Carte d'un article publié du centre d'aide (F-BOT-15), par le numéro de son original : la page prend la traduction dans
    /// la langue du visiteur. Seul contenu qui n'est pas figé avec la version : titre et résumé se relisent à part.
    Article {
        article: ArticleId,
        next: Option<BlockId>,
    },
    /// « Ajouter à une liste » (F-BOT-17) : le visiteur relit ses réponses, les envoie, lit `thanks`. Aucune demande ; la marche finit là.
    List {
        list: BotListId,
        thanks: Texts<Message>,
    },
    /// Appel d'un sous-parcours : une suite par sortie du sous-parcours, dans son ordre.
    GoTo {
        flow: FlowId,
        exits: Vec<Option<BlockId>>,
    },
    /// Fin d'un sous-parcours par sa sortie numéro `exit` (à partir de 0).
    SubEnd {
        exit: usize,
    },
}

impl BlockKind {
    pub fn exits(&self) -> Vec<Option<BlockId>> {
        match self {
            Self::Start { next }
            | Self::Message { next, .. }
            | Self::Mark { next, .. }
            | Self::Link { next, .. }
            | Self::Video { next, .. }
            | Self::Image { next, .. }
            | Self::Article { next, .. } => vec![*next],
            Self::Buttons { buttons, .. } => buttons.iter().map(|b| b.next).collect(),
            Self::Question { received, skipped: Skip::Never, .. } => vec![*received],
            Self::Question { received, skipped: Skip::To(skipped), .. } => vec![*received, *skipped],
            Self::GoTo { exits, .. } => exits.clone(),
            Self::Answer(_) | Self::Team | Self::List { .. } | Self::SubEnd { .. } => Vec::new(),
        }
    }

    /// Les mêmes sorties que [`BlockKind::exits`], dans le même ordre, à relier.
    fn exits_mut(&mut self) -> Vec<&mut Option<BlockId>> {
        match self {
            Self::Start { next }
            | Self::Message { next, .. }
            | Self::Mark { next, .. }
            | Self::Link { next, .. }
            | Self::Video { next, .. }
            | Self::Image { next, .. }
            | Self::Article { next, .. } => vec![next],
            Self::Buttons { buttons, .. } => buttons.iter_mut().map(|b| &mut b.next).collect(),
            Self::Question { received, skipped: Skip::Never, .. } => vec![received],
            Self::Question { received, skipped: Skip::To(skipped), .. } => vec![received, skipped],
            Self::GoTo { exits, .. } => exits.iter_mut().collect(),
            Self::Answer(_) | Self::Team | Self::List { .. } | Self::SubEnd { .. } => Vec::new(),
        }
    }

    /// Ce que contient le bloc, sans dire où il mène.
    #[must_use]
    pub fn unlinked(&self) -> Self {
        let mut kind = self.clone();
        kind.exits_mut().into_iter().for_each(|exit| *exit = None);
        kind
    }

    /// Boutons du bloc, à choisir par leur rang.
    pub fn buttons(&self) -> &[Button] {
        match self {
            Self::Buttons { buttons, .. } => buttons,
            Self::Start { .. }
            | Self::Message { .. }
            | Self::Answer(_)
            | Self::Question { .. }
            | Self::Team
            | Self::Mark { .. }
            | Self::Link { .. }
            | Self::Video { .. }
            | Self::Image { .. }
            | Self::Article { .. }
            | Self::List { .. }
            | Self::GoTo { .. }
            | Self::SubEnd { .. } => &[],
        }
    }

    /// Le visiteur s'y arrête (le formulaire compris) ; les autres blocs sont traversés.
    pub fn is_screen(&self) -> bool {
        match self {
            Self::Buttons { .. } | Self::Answer(_) | Self::Question { .. } | Self::Team | Self::List { .. } => true,
            Self::Start { .. }
            | Self::Message { .. }
            | Self::Mark { .. }
            | Self::Link { .. }
            | Self::Video { .. }
            | Self::Image { .. }
            | Self::Article { .. }
            | Self::GoTo { .. }
            | Self::SubEnd { .. } => false,
        }
    }

    /// Demande une donnée au visiteur.
    pub fn asks(&self) -> bool {
        match self {
            Self::Question { .. } => true,
            Self::Start { .. }
            | Self::Message { .. }
            | Self::Buttons { .. }
            | Self::Answer(_)
            | Self::Team
            | Self::Mark { .. }
            | Self::Link { .. }
            | Self::Video { .. }
            | Self::Image { .. }
            | Self::Article { .. }
            | Self::List { .. }
            | Self::GoTo { .. }
            | Self::SubEnd { .. } => false,
        }
    }

    /// Texte propre du bloc, qui peut citer des réponses du visiteur.
    pub fn text(&self) -> Option<&Texts<Message>> {
        match self {
            Self::Message { text, .. }
            | Self::Buttons { text, .. }
            | Self::Question { text, .. }
            | Self::List { thanks: text, .. } => Some(text),
            Self::Start { .. }
            | Self::Answer(_)
            | Self::Team
            | Self::Mark { .. }
            | Self::Link { .. }
            | Self::Video { .. }
            | Self::Image { .. }
            | Self::Article { .. }
            | Self::GoTo { .. }
            | Self::SubEnd { .. } => None,
        }
    }

    /// Le même texte que [`BlockKind::text`], à changer.
    fn text_mut(&mut self) -> Option<&mut Texts<Message>> {
        match self {
            Self::Message { text, .. }
            | Self::Buttons { text, .. }
            | Self::Question { text, .. }
            | Self::List { thanks: text, .. } => Some(text),
            Self::Start { .. }
            | Self::Answer(_)
            | Self::Team
            | Self::Mark { .. }
            | Self::Link { .. }
            | Self::Video { .. }
            | Self::Image { .. }
            | Self::Article { .. }
            | Self::GoTo { .. }
            | Self::SubEnd { .. } => None,
        }
    }

    /// Questions dont le texte du bloc cite la réponse, toutes langues confondues.
    pub fn cited(&self) -> BTreeSet<BlockId> {
        let texts = self.text().map_or(&[][..], Texts::entries);
        let pieces = texts.iter().flat_map(|(_, text)| text.pieces());
        pieces.filter_map(|piece| if let Piece::Answer(id) = piece { Some(id) } else { None }).collect()
    }

    /// Réponse de la bibliothèque que le bloc cite.
    pub fn response(&self) -> Option<ResponseId> {
        match self {
            Self::Answer(id) => Some(*id),
            Self::Start { .. }
            | Self::Message { .. }
            | Self::Buttons { .. }
            | Self::Question { .. }
            | Self::Team
            | Self::Mark { .. }
            | Self::Link { .. }
            | Self::Video { .. }
            | Self::Image { .. }
            | Self::Article { .. }
            | Self::List { .. }
            | Self::GoTo { .. }
            | Self::SubEnd { .. } => None,
        }
    }

    /// Libellé et adresse d'un bloc qui mène hors du bot.
    pub fn outside(&self) -> Option<(&Texts<Label>, String)> {
        match self {
            Self::Link { text, to, .. } => Some((text, to.url())),
            Self::Video { title, video, .. } => Some((title, video.url())),
            Self::Start { .. }
            | Self::Message { .. }
            | Self::Buttons { .. }
            | Self::Answer(_)
            | Self::Question { .. }
            | Self::Team
            | Self::Mark { .. }
            | Self::Image { .. }
            | Self::Article { .. }
            | Self::List { .. }
            | Self::GoTo { .. }
            | Self::SubEnd { .. } => None,
        }
    }

    /// Image que le bloc montre, et ce qu'elle dit à qui ne la voit pas.
    pub fn picture(&self) -> Option<(ArticleImageId, &Texts<Description>)> {
        match self {
            Self::Image { image, text, .. } => Some((*image, text)),
            Self::Start { .. }
            | Self::Message { .. }
            | Self::Buttons { .. }
            | Self::Answer(_)
            | Self::Question { .. }
            | Self::Team
            | Self::Mark { .. }
            | Self::Link { .. }
            | Self::Video { .. }
            | Self::Article { .. }
            | Self::List { .. }
            | Self::GoTo { .. }
            | Self::SubEnd { .. } => None,
        }
    }

    /// Demande une donnée au visiteur, ou l'envoie.
    pub fn collects(&self) -> bool {
        self.asks() || matches!(self, Self::List { .. })
    }

    /// Sous-parcours que le bloc appelle.
    pub fn called(&self) -> Option<FlowId> {
        match self {
            Self::GoTo { flow, .. } => Some(*flow),
            Self::Start { .. }
            | Self::Message { .. }
            | Self::Buttons { .. }
            | Self::Answer(_)
            | Self::Question { .. }
            | Self::Team
            | Self::Mark { .. }
            | Self::Link { .. }
            | Self::Video { .. }
            | Self::Image { .. }
            | Self::Article { .. }
            | Self::List { .. }
            | Self::SubEnd { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub id: BlockId,
    pub kind: BlockKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flow {
    pub id: FlowId,
    pub name: Label,
    pub kind: FlowKind,
    pub blocks: Vec<Block>,
}

/// Taille des chemins d'un parcours, du Début à une fin, sous-parcours dépliés : le plus d'écrans, de blocs et de
/// questions, chacun sur son propre chemin. Une sortie sans suite montre le formulaire sans compter d'écran (constat « prêt »).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Depth {
    pub screens: usize,
    pub blocks: usize,
    pub questions: usize,
}

impl Depth {
    fn plus(self, other: Self) -> Self {
        Self {
            screens: self.screens + other.screens,
            blocks: self.blocks + other.blocks,
            questions: self.questions + other.questions,
        }
    }
    fn max(self, other: Self) -> Self {
        Self {
            screens: self.screens.max(other.screens),
            blocks: self.blocks.max(other.blocks),
            questions: self.questions.max(other.questions),
        }
    }
}

/// Un graphe bien formé, avec la profondeur de chaque parcours (sous-parcours dépliés).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Graph {
    flows: Vec<Flow>,
    depths: Vec<(FlowId, Depth)>,
}

impl Graph {
    pub fn new(flows: Vec<Flow>) -> Result<Self, GraphError> {
        if flows.len() > limits::BOT_FLOWS_MAX {
            return Err(GraphError::TooManyFlows);
        }
        let mut owner: BTreeMap<BlockId, FlowId> = BTreeMap::new();
        let mut kinds: BTreeMap<FlowId, &FlowKind> = BTreeMap::new();
        let mut names = BTreeSet::new();
        let mut default_seen = false;
        for flow in &flows {
            if kinds.insert(flow.id, &flow.kind).is_some() {
                return Err(GraphError::DuplicateFlow(flow.id));
            }
            if flow.blocks.len() > limits::BOT_FLOW_BLOCKS_MAX {
                return Err(GraphError::FlowBlocks(flow.id));
            }
            for block in &flow.blocks {
                if owner.insert(block.id, flow.id).is_some() {
                    return Err(GraphError::DuplicateBlock(block.id));
                }
                if let BlockKind::Question { name, .. } = &block.kind
                    && !names.insert(name.as_str().to_lowercase())
                {
                    return Err(GraphError::AnswerName(block.id));
                }
            }
            let starts = flow.blocks.iter().filter(|b| matches!(b.kind, BlockKind::Start { .. })).count();
            if starts != 1 || !matches!(flow.blocks.first(), Some(Block { kind: BlockKind::Start { .. }, .. })) {
                return Err(GraphError::Start(flow.id));
            }
            match &flow.kind {
                FlowKind::Main(_) | FlowKind::Default if default_seen => {
                    return Err(GraphError::DefaultMisplaced(flow.id));
                }
                FlowKind::Main(t)
                    if t.paths.len() > limits::BOT_TRIGGER_PATHS_MAX
                        || t.locales.len() > limits::BOT_LANGUAGES_MAX
                        || !(distinct(&t.paths) && distinct(&t.channels) && distinct(&t.locales)) =>
                {
                    return Err(GraphError::Trigger(flow.id));
                }
                FlowKind::Sub { exits } if exits.is_empty() || exits.len() > limits::BOT_SUB_EXITS_MAX => {
                    return Err(GraphError::SubExits(flow.id));
                }
                FlowKind::Default => default_seen = true,
                FlowKind::Main(_) | FlowKind::Sub { .. } => {}
            }
        }
        if owner.len() > limits::BOT_BLOCKS_MAX {
            return Err(GraphError::TooManyBlocks);
        }
        for flow in &flows {
            for block in &flow.blocks {
                check_block(block, flow, &owner, &kinds)?;
            }
        }
        // Sous-parcours d'abord : leur profondeur compte dans celle des parcours qui les appellent.
        let mut depths = Vec::new();
        for flow in flows.iter().filter(|f| matches!(f.kind, FlowKind::Sub { .. })) {
            depths.push((flow.id, depth(flow, &depths)?));
        }
        for flow in flows.iter().filter(|f| !matches!(f.kind, FlowKind::Sub { .. })) {
            depths.push((flow.id, depth(flow, &depths)?));
        }
        if let Some(call) = asked::asked(&flows).twice {
            return Err(GraphError::QuestionTwice(call));
        }
        Ok(Self { flows, depths })
    }

    /// Graphe sans contrôle, pour les preuves Kani seulement : `new` (tables, textes) est hors de portée du vérificateur
    /// ; la preuve construit elle-même un graphe sans boucle (liens vers des blocs plus loin dans la liste).
    #[cfg(kani)]
    pub(crate) fn kani_unchecked(flows: Vec<Flow>) -> Self {
        Self { flows, depths: Vec::new() }
    }

    pub fn flows(&self) -> &[Flow] {
        &self.flows
    }

    pub(super) fn block(&self, id: BlockId) -> Option<&Block> {
        self.flows.iter().flat_map(|f| &f.blocks).find(|b| b.id == id)
    }

    /// Images que le graphe montre, une fois chacune.
    pub fn images(&self) -> BTreeSet<ArticleImageId> {
        let blocks = self.flows.iter().flat_map(|f| &f.blocks);
        blocks.filter_map(|b| b.kind.picture()).map(|(image, _)| image).collect()
    }

    /// Noms de réponse pris, en minuscules : deux questions du bot ne portent pas le même.
    pub fn answer_names(&self) -> BTreeSet<String> {
        let name = |b: &Block| {
            if let BlockKind::Question { name, .. } = &b.kind { Some(name.as_str().to_lowercase()) } else { None }
        };
        self.flows.iter().flat_map(|f| &f.blocks).filter_map(name).collect()
    }

    /// Questions qu'un visiteur a pu lire avant chaque bloc atteint depuis le Début de son parcours.
    pub fn asked_before(&self) -> BTreeMap<BlockId, BTreeSet<BlockId>> {
        asked::asked(&self.flows).before
    }

    pub fn depth(&self, flow: FlowId) -> Option<Depth> {
        self.depths.iter().find(|(id, _)| *id == flow).map(|(_, d)| *d)
    }
}

fn distinct<T: PartialEq>(items: &[T]) -> bool {
    items.iter().enumerate().all(|(i, a)| items.iter().skip(i + 1).all(|b| a != b))
}

fn check_block(
    block: &Block,
    flow: &Flow,
    owner: &BTreeMap<BlockId, FlowId>,
    kinds: &BTreeMap<FlowId, &FlowKind>,
) -> Result<(), GraphError> {
    let in_sub = matches!(&flow.kind, FlowKind::Sub { .. });
    match &block.kind {
        BlockKind::Buttons { buttons, .. }
            if buttons.len() < limits::BOT_BUTTONS_MIN || buttons.len() > limits::BOT_BUTTONS_MAX =>
        {
            return Err(GraphError::Buttons(block.id));
        }
        BlockKind::GoTo { .. } if in_sub => return Err(GraphError::Call(block.id)),
        BlockKind::GoTo { flow: target, exits } => match kinds.get(target) {
            Some(FlowKind::Sub { exits: named }) if named.len() != exits.len() => {
                return Err(GraphError::Exits(block.id));
            }
            Some(FlowKind::Sub { .. }) => {}
            Some(_) => return Err(GraphError::Call(block.id)),
            None if exits.is_empty() || exits.len() > limits::BOT_SUB_EXITS_MAX => {
                return Err(GraphError::Exits(block.id));
            }
            None => {}
        },
        BlockKind::SubEnd { exit } => match &flow.kind {
            FlowKind::Sub { exits } if *exit < exits.len() => {}
            FlowKind::Sub { .. } | FlowKind::Main(_) | FlowKind::Default => return Err(GraphError::Exits(block.id)),
        },
        BlockKind::Buttons { .. }
        | BlockKind::Start { .. }
        | BlockKind::Message { .. }
        | BlockKind::Answer(_)
        | BlockKind::Question { .. }
        | BlockKind::Team
        | BlockKind::Mark { .. }
        | BlockKind::Link { .. }
        | BlockKind::Video { .. }
        | BlockKind::Image { .. }
        | BlockKind::Article { .. }
        | BlockKind::List { .. } => {}
    }
    for target in block.kind.exits().into_iter().flatten() {
        match owner.get(&target) {
            None => return Err(GraphError::UnknownLink(block.id)),
            Some(other) if *other != flow.id => return Err(GraphError::CrossFlow(block.id)),
            Some(_) => {}
        }
        let aims_start = flow.blocks.iter().any(|b| b.id == target && matches!(b.kind, BlockKind::Start { .. }));
        if aims_start {
            return Err(GraphError::LinkToStart(block.id));
        }
    }
    Ok(())
}

/// Blocs dans l'ordre des liens (tri topologique de Kahn), non atteints compris ; `None` s'il reste une boucle.
fn order(flow: &Flow) -> Option<Vec<&Block>> {
    let by_id: BTreeMap<BlockId, &Block> = flow.blocks.iter().map(|b| (b.id, b)).collect();
    let mut incoming: BTreeMap<BlockId, usize> = flow.blocks.iter().map(|b| (b.id, 0)).collect();
    for target in flow.blocks.iter().flat_map(|b| b.kind.exits()).flatten() {
        if let Some(n) = incoming.get_mut(&target) {
            *n += 1;
        }
    }
    let mut ready: Vec<&Block> = flow.blocks.iter().filter(|b| incoming.get(&b.id) == Some(&0)).collect();
    let mut sorted = Vec::new();
    // Chaque bloc n'entre qu'une fois : au départ, ou quand son dernier lien entrant est compté.
    while let Some(block) = ready.pop() {
        sorted.push(block);
        for target in block.kind.exits().into_iter().flatten() {
            if let Some(n) = incoming.get_mut(&target) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    ready.extend(by_id.get(&target));
                }
            }
        }
    }
    (sorted.len() == flow.blocks.len()).then_some(sorted)
}

/// Plus longue marche depuis le Début ; un bloc non atteint ne compte pas (constat « prêt »). Un « Aller à » compte pour la
/// plus longue marche du sous-parcours sans son Début (un bloc sans écran s'il manque), quelle que soit la sortie suivie :
/// prudent.
fn depth(flow: &Flow, subs: &[(FlowId, Depth)]) -> Result<Depth, GraphError> {
    let weight = |kind: &BlockKind| {
        let sub = kind.called().and_then(|target| subs.iter().find(|(id, _)| *id == target));
        match sub {
            Some((_, d)) => Depth { blocks: d.blocks.saturating_sub(1).max(1), ..*d },
            None => Depth { screens: usize::from(kind.is_screen()), blocks: 1, questions: usize::from(kind.asks()) },
        }
    };
    // Le plus long chemin jusqu'à chaque bloc atteint, ce bloc non compté.
    let zero = Depth { screens: 0, blocks: 0, questions: 0 };
    let mut before: BTreeMap<BlockId, Depth> = flow.blocks.first().map(|b| (b.id, zero)).into_iter().collect();
    let mut deepest = zero;
    for block in order(flow).ok_or(GraphError::Cycle(flow.id))? {
        let Some(here) = before.get(&block.id).map(|d| d.plus(weight(&block.kind))) else { continue };
        deepest = deepest.max(here);
        for target in block.kind.exits().into_iter().flatten() {
            before.entry(target).and_modify(|d| *d = (*d).max(here)).or_insert(here);
        }
    }
    if deepest.screens > limits::BOT_PATH_SCREENS_MAX {
        return Err(GraphError::TooManyScreens(flow.id));
    }
    if deepest.blocks > limits::BOT_PATH_BLOCKS_MAX {
        return Err(GraphError::TooManyPathBlocks(flow.id));
    }
    if deepest.questions > limits::BOT_PATH_QUESTIONS_MAX {
        return Err(GraphError::TooManyQuestions(flow.id));
    }
    Ok(deepest)
}
