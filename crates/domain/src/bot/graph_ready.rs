//! Règles « prêt » (bloquent la mise en ligne) et conseils (ne bloquent jamais) du graphe du bot (ADR 0019, BOT §16).
//! Un constat ne porte que des codes et des identifiants : jamais de texte. Pas ici : la
//! marque « procédure officielle » des sujets délicats (F-SENSITIVE-3), que le graphe ne porte pas.

#![deny(clippy::wildcard_enum_match_arm)]

use std::collections::{BTreeMap, BTreeSet};

use super::graph::compile;
use super::graph::{Block, BlockId, BlockKind, Channel, Filing, Flow, FlowId, FlowKind, Graph, PathPrefix, Trigger};
use super::{Label, Level, ResponseUse, Texts, length};
use crate::catalogue::CatalogueCode;
use crate::response::AllowedLinks;
use crate::{ArticleId, ArticleImageId, BotListId, Locale, ResponseId, TagId, limits};

const CHANNELS: [Channel; 2] = [Channel::Site, Channel::App];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphCode {
    NoLanguage,
    /// Aucun parcours « tout le reste ».
    NoDefault,
    /// Une sortie du bloc ne mène nulle part.
    Unlinked,
    /// Aucune marche depuis le Début n'atteint ce bloc.
    Unreached,
    /// « Aller à » vers un sous-parcours absent.
    MissingSub,
    /// Le texte d'un Message, d'un bloc Boutons ou d'un Lien, le titre d'une Vidéo, la description d'une Image, l'intitulé d'une Question ou le remerciement d'une Liste manque dans une langue servie.
    MissingText,
    /// Le texte d'au moins un bouton manque dans une langue servie.
    MissingLabel,
    MissingAnswerText,
    ResponseMissing,
    ResponseAgentsOnly,
    ResponseArchived,
    ResponseEmailVariables,
    ResponseLinkRefused,
    /// Un texte du bloc cite la réponse à une question qu'aucun chemin ne pose avant lui.
    AnswerNotAsked,
    /// Un texte et les mots de remplacement qu'il cite forment ensemble une adresse ou un numéro.
    HiddenContact,
    /// Préfixe de chemin hors des pages autorisées par la configuration du serveur.
    PathNotAllowed,
    /// Bloc Classer dont l'étiquette est archivée ou supprimée.
    TagUnavailable,
    /// Bloc Classer dont le produit est retiré du catalogue, ou inconnu.
    ProductUnavailable,
    /// Bloc Lien vers une page hors de la liste du jour.
    LinkNotAllowed,
    /// Bloc Image dont la copie n'est pas prête, a été refusée, ou manque : à remettre.
    ImageUnavailable,
    /// Bloc Article dont l'original n'est pas connu, ou sans page publiée dans une langue servie.
    ArticleUnavailable,
    /// Bloc Liste dont la liste est archivée ou inconnue.
    ListUnavailable,
    /// Bloc Liste qu'aucune question ne précède : il n'y aurait rien à envoyer.
    ListWithoutQuestion,
    /// Table d'écrans de plus de `BOT_TABLE_ROWS_MAX` lignes.
    TableTooLarge,
    /// Mot de remplacement d'une question écrit dans une langue, absent d'une langue servie.
    MissingFallback,
    LongLabel,
    LongAnswer,
    /// Plus de `BOT_TOPICS_PER_THEME_ADVICE` boutons dans un bloc.
    ManyButtons,
    /// Plus de `BOT_PATH_SCREENS_ADVICE` écrans sur la plus longue marche.
    LongWalk,
    /// Plus de `BOT_FLOW_BLOCKS_ADVICE` blocs dans le parcours.
    ManyBlocks,
    /// Un parcours plus prioritaire couvre tous ses critères : il ne sera jamais choisi.
    Masked,
    /// Appelé par un seul parcours.
    SubCalledOnce,
    SubUnused,
    /// Au moins une sortie du sous-parcours n'est rendue par aucune fin atteinte : à retirer, ou à rendre.
    SubExitUnused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphPlace {
    Bot,
    Flow(FlowId),
    Block(BlockId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphFinding {
    pub level: Level,
    pub code: GraphCode,
    pub place: GraphPlace,
    pub locale: Option<Locale>,
}

/// Ce que la mise en ligne lit à côté du graphe : langues servies, état des réponses citées, pages autorisées par la configuration du serveur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Served {
    pub locales: Vec<Locale>,
    pub responses: Vec<(ResponseId, ResponseUse)>,
    pub pages: Vec<PathPrefix>,
    /// Étiquettes actives (ni archivées ni supprimées) qu'un bloc Classer peut poser.
    pub tags: Vec<TagId>,
    /// Produits du catalogue, non retirés, qu'il peut poser.
    pub products: Vec<CatalogueCode>,
    pub links: AllowedLinks,
    /// Images dont la copie est prête.
    pub images: Vec<ArticleImageId>,
    /// Articles publiés : l'original, et une langue où il a une page en ligne, même hors de sa période de validité.
    pub articles: Vec<(ArticleId, Locale)>,
    /// Listes en service où un bloc Liste peut ranger.
    pub lists: Vec<BotListId>,
}

/// Graphe vérifié pour des langues servies : champs privés, construit seulement par [`ready_graph`]. Comme `Ready`, il
/// ne vaut que pour l'état lu à cet instant : la mise en ligne le refait dans sa transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphReady {
    graph: Graph,
    served: Vec<Locale>,
}

impl GraphReady {
    pub fn graph(&self) -> &Graph {
        &self.graph
    }
    /// Langues servies, triées et sans doublon.
    pub fn served(&self) -> &[Locale] {
        &self.served
    }
}

/// Le graphe, s'il n'a aucune erreur ; sinon tous les constats.
pub fn ready_graph(graph: &Graph, served: &Served) -> Result<GraphReady, Vec<GraphFinding>> {
    let findings = check_graph(graph, served);
    if findings.iter().any(|f| f.level == Level::Error) {
        return Err(findings);
    }
    let mut locales = served.locales.clone();
    locales.sort_unstable();
    locales.dedup();
    Ok(GraphReady { graph: graph.clone(), served: locales })
}

/// Tous les constats : ceux du bot, puis chaque parcours dans l'ordre (le parcours, puis ses blocs dans l'ordre).
pub fn check_graph(graph: &Graph, served: &Served) -> Vec<GraphFinding> {
    let mut locales = served.locales.clone();
    locales.sort_unstable();
    locales.dedup();
    let mut out = Out(Vec::new(), locales);
    if out.1.is_empty() {
        out.push(Level::Error, GraphCode::NoLanguage, GraphPlace::Bot, None);
    }
    if !graph.flows().iter().any(|f| f.kind == FlowKind::Default) {
        out.push(Level::Error, GraphCode::NoDefault, GraphPlace::Bot, None);
    }
    if compile(graph).is_err() {
        out.push(Level::Error, GraphCode::TableTooLarge, GraphPlace::Bot, None);
    }
    let asked = graph.asked_before();
    let words: BTreeMap<BlockId, &Texts<Label>> = graph
        .flows()
        .iter()
        .flat_map(|f| &f.blocks)
        .filter_map(|b| if let BlockKind::Question { fallback, .. } = &b.kind { Some((b.id, fallback)) } else { None })
        .collect();
    let returned = returned(graph);
    let reached: Vec<BTreeSet<BlockId>> = graph.flows().iter().map(|f| reach(f, &returned)).collect();
    // (bloc appelant, sous-parcours appelé) : un sous-parcours sert une fois par bloc, même dans un seul parcours ; un bloc non atteint ne
    // compte pas.
    let calls: BTreeSet<(BlockId, FlowId)> = graph
        .flows()
        .iter()
        .zip(&reached)
        .flat_map(|(flow, seen)| flow.blocks.iter().filter(move |b| seen.contains(&b.id)))
        .filter_map(|b| Some((b.id, b.kind.called()?)))
        .collect();
    let mut earlier: Vec<&Trigger> = Vec::new();
    let everything = Trigger { channels: Vec::new(), paths: Vec::new(), locales: Vec::new() };
    for (flow, seen) in graph.flows().iter().zip(&reached) {
        let place = GraphPlace::Flow(flow.id);
        let trigger = match &flow.kind {
            FlowKind::Main(t) => Some(t),
            FlowKind::Default => Some(&everything),
            FlowKind::Sub { .. } => None,
        };
        if let Some(t) = trigger {
            if t.paths.iter().any(|p| !served.pages.iter().any(|a| under(p, a))) {
                out.push(Level::Error, GraphCode::PathNotAllowed, place, None);
            }
            if earlier.iter().any(|e| covers(e, t)) {
                out.push(Level::Advice, GraphCode::Masked, place, None);
            }
            earlier.push(t);
        } else {
            match calls.iter().filter(|(_, called)| *called == flow.id).count() {
                0 => out.push(Level::Advice, GraphCode::SubUnused, place, None),
                1 => out.push(Level::Advice, GraphCode::SubCalledOnce, place, None),
                _ => {}
            }
            if let FlowKind::Sub { exits } = &flow.kind
                && returned.get(&flow.id).is_some_and(|r| r.len() < exits.len())
            {
                out.push(Level::Advice, GraphCode::SubExitUnused, place, None);
            }
        }
        if graph.depth(flow.id).is_some_and(|d| d.screens > limits::BOT_PATH_SCREENS_ADVICE) {
            out.push(Level::Advice, GraphCode::LongWalk, place, None);
        }
        if flow.blocks.len() > limits::BOT_FLOW_BLOCKS_ADVICE {
            out.push(Level::Advice, GraphCode::ManyBlocks, place, None);
        }
        for block in &flow.blocks {
            let place = GraphPlace::Block(block.id);
            if !seen.contains(&block.id) {
                out.push(Level::Error, GraphCode::Unreached, place, None);
                continue;
            }
            if block.kind.exits().contains(&None) {
                out.push(Level::Error, GraphCode::Unlinked, place, None);
            }
            let asked = asked.get(&block.id);
            if block.kind.cited().iter().any(|id| !asked.is_some_and(|asked| asked.contains(id))) {
                out.push(Level::Error, GraphCode::AnswerNotAsked, place, None);
            }
            if matches!(block.kind, BlockKind::List { .. }) && asked.is_none_or(BTreeSet::is_empty) {
                out.push(Level::Error, GraphCode::ListWithoutQuestion, place, None);
            }
            if let Some(text) = block.kind.text() {
                let hidden = |l: &Locale| {
                    let word = |id| words.get(&id).and_then(|word| word.get(l));
                    text.get(l).is_some_and(|text| text.hides_contact_details(word))
                };
                out.missing(GraphCode::HiddenContact, place, |l| !hidden(l));
            }
            check_block(&mut out, graph, served, block);
        }
    }
    out.0
}

/// Constats propres à la sorte d'un bloc atteint.
fn check_block(out: &mut Out, graph: &Graph, served: &Served, block: &Block) {
    let place = GraphPlace::Block(block.id);
    match &block.kind {
        BlockKind::Message { text, .. } => {
            out.missing(GraphCode::MissingText, place, |l| text.get(l).is_some());
        }
        BlockKind::Buttons { text, buttons } => {
            out.missing(GraphCode::MissingText, place, |l| text.get(l).is_some());
            let labels: Vec<&Texts<Label>> = buttons.iter().map(|b| &b.label).collect();
            out.missing(GraphCode::MissingLabel, place, |l| labels.iter().all(|t| t.get(l).is_some()));
            let long = |l: &Label| length(l.as_str()) > limits::BOT_LABEL_ADVICE_CHARS;
            out.advise(GraphCode::LongLabel, place, |l| labels.iter().any(|t| t.get(l).is_some_and(long)));
            if buttons.len() > limits::BOT_TOPICS_PER_THEME_ADVICE {
                out.push(Level::Advice, GraphCode::ManyButtons, place, None);
            }
        }
        BlockKind::Answer(id) => {
            out.answer(place, served.responses.iter().find(|(r, _)| r == id).map(|(_, u)| u));
        }
        BlockKind::Question { text, fallback, .. } => {
            out.missing(GraphCode::MissingText, place, |l| text.get(l).is_some());
            if !fallback.entries().is_empty() {
                out.advise(GraphCode::MissingFallback, place, |l| fallback.get(l).is_none());
            }
        }
        BlockKind::Mark { set: Filing::Tag(tag), .. } if !served.tags.contains(tag) => {
            out.push(Level::Error, GraphCode::TagUnavailable, place, None);
        }
        BlockKind::Mark { set: Filing::Product(product), .. } if !served.products.contains(product) => {
            out.push(Level::Error, GraphCode::ProductUnavailable, place, None);
        }
        BlockKind::Link { text, to, .. } => {
            out.missing(GraphCode::MissingText, place, |l| text.get(l).is_some());
            if !served.links.admits(to) {
                out.push(Level::Error, GraphCode::LinkNotAllowed, place, None);
            }
        }
        BlockKind::Video { title, .. } => {
            out.missing(GraphCode::MissingText, place, |l| title.get(l).is_some());
        }
        BlockKind::Image { image, text, .. } => {
            out.missing(GraphCode::MissingText, place, |l| text.get(l).is_some());
            if !served.images.contains(image) {
                out.push(Level::Error, GraphCode::ImageUnavailable, place, None);
            }
        }
        BlockKind::Article { article, .. } => {
            out.missing(GraphCode::ArticleUnavailable, place, |l| served.articles.contains(&(*article, *l)));
        }
        BlockKind::List { list, thanks } => {
            out.missing(GraphCode::MissingText, place, |l| thanks.get(l).is_some());
            if !served.lists.contains(list) {
                out.push(Level::Error, GraphCode::ListUnavailable, place, None);
            }
        }
        BlockKind::GoTo { flow: target, .. } if !graph.flows().iter().any(|f| f.id == *target) => {
            out.push(Level::Error, GraphCode::MissingSub, place, None);
        }
        BlockKind::Mark { .. }
        | BlockKind::GoTo { .. }
        | BlockKind::Start { .. }
        | BlockKind::Team
        | BlockKind::SubEnd { .. } => {}
    }
}

/// Sorties que chaque sous-parcours rend vraiment : celles de ses fins atteintes.
type Returned = BTreeMap<FlowId, BTreeSet<usize>>;

fn returned(graph: &Graph) -> Returned {
    let subs = graph.flows().iter().filter(|f| matches!(f.kind, FlowKind::Sub { .. }));
    subs.map(|sub| {
        // Un sous-parcours n'en appelle pas d'autre (`Graph::new`) : rien à connaître avant lui.
        let seen = reach(sub, &Returned::new());
        let end = |b: &Block| if let BlockKind::SubEnd { exit } = b.kind { Some(exit) } else { None };
        let ends = sub.blocks.iter().filter(|b| seen.contains(&b.id)).filter_map(end);
        (sub.id, ends.collect())
    })
    .collect()
}

/// Blocs atteints depuis le Début (premier bloc, garanti par `Graph::new`) ; chaque bloc n'est visité qu'une fois. Un
/// « Aller à » ne mène qu'aux suites des sorties rendues par son sous-parcours, à toutes s'il est absent.
fn reach(flow: &Flow, returned: &Returned) -> BTreeSet<BlockId> {
    let mut seen = BTreeSet::new();
    let mut todo: Vec<BlockId> = flow.blocks.first().map(|b| b.id).into_iter().collect();
    while let Some(id) = todo.pop() {
        if !seen.insert(id) {
            continue;
        }
        let Some(block) = flow.blocks.iter().find(|b| b.id == id) else { continue };
        let known = block.kind.called().and_then(|flow| returned.get(&flow));
        let exits = block.kind.exits().into_iter().enumerate();
        todo.extend(exits.filter(|(i, _)| known.is_none_or(|k| k.contains(i))).filter_map(|(_, to)| to));
    }
    seen
}

/// `path` est `allowed` ou sous lui, segment par segment : « /aidex » n'est pas sous « /aide ». Le choix du parcours
/// (P5-T1e4) reprend cette règle, pour que « masqué » et « page autorisée » disent la même chose que le serveur.
pub fn under(path: &PathPrefix, allowed: &PathPrefix) -> bool {
    match path.as_str().strip_prefix(allowed.as_str()) {
        Some(rest) => rest.is_empty() || rest.starts_with('/') || allowed.as_str().ends_with('/'),
        None => false,
    }
}

/// Tout visiteur choisi par `later` l'est déjà par `first` ; une liste vide ne filtre pas.
fn covers(first: &Trigger, later: &Trigger) -> bool {
    // Les deux canaux nommés valent « tous les canaux ».
    let all_channels = |t: &Trigger| if t.channels.len() == CHANNELS.len() { Vec::new() } else { t.channels.clone() };
    within(&all_channels(first), &all_channels(later), |x, y| x == y)
        && within(&first.locales, &later.locales, |x, y| x == y)
        && within(&first.paths, &later.paths, under)
}

/// Chaque élément de `inner` (non vide) est dans `outer`, ou `outer` est vide.
fn within<T>(outer: &[T], inner: &[T], inside: impl Fn(&T, &T) -> bool) -> bool {
    outer.is_empty() || (!inner.is_empty() && inner.iter().all(|x| outer.iter().any(|y| inside(x, y))))
}

/// Constats, et langues servies triées sans doublon.
struct Out(Vec<GraphFinding>, Vec<Locale>);

impl Out {
    fn push(&mut self, level: Level, code: GraphCode, place: GraphPlace, locale: Option<Locale>) {
        self.0.push(GraphFinding { level, code, place, locale });
    }

    fn missing(&mut self, code: GraphCode, place: GraphPlace, present: impl Fn(&Locale) -> bool) {
        for locale in self.1.clone().iter().filter(|l| !present(l)) {
            self.push(Level::Error, code, place, Some(*locale));
        }
    }

    /// Un conseil par langue servie où `doubtful` est vrai.
    fn advise(&mut self, code: GraphCode, place: GraphPlace, doubtful: impl Fn(&Locale) -> bool) {
        for locale in self.1.clone().iter().filter(|l| doubtful(l)) {
            self.push(Level::Advice, code, place, Some(*locale));
        }
    }

    fn answer(&mut self, place: GraphPlace, state: Option<&ResponseUse>) {
        let code = match state {
            None => GraphCode::ResponseMissing,
            Some(ResponseUse::AgentsOnly) => GraphCode::ResponseAgentsOnly,
            Some(ResponseUse::Archived) => GraphCode::ResponseArchived,
            Some(ResponseUse::EmailVariables) => GraphCode::ResponseEmailVariables,
            Some(ResponseUse::LinkRefused) => GraphCode::ResponseLinkRefused,
            Some(ResponseUse::Usable { lengths } | ResponseUse::Official { lengths }) => {
                for locale in self.1.clone() {
                    match lengths.iter().find(|(l, _)| *l == locale) {
                        None => self.push(Level::Error, GraphCode::MissingAnswerText, place, Some(locale)),
                        Some((_, n)) if *n > limits::BOT_ANSWER_ADVICE_CHARS => {
                            self.push(Level::Advice, GraphCode::LongAnswer, place, Some(locale));
                        }
                        Some(_) => {}
                    }
                }
                return;
            }
        };
        self.push(Level::Error, code, place, None);
    }
}
