//! Dessin d'un parcours du bot (P5-T11, BOT §16 et §17) : la place de chaque bloc et le tracé de chaque lien, en pixels à
//! 100 %. Pur : `domain::bot::graph::layout` donne la case, ce module la taille et, en arabe, le miroir. Un bloc a une
//! hauteur fixe, que l'écran respecte (`.bloc` de `waqf.css`) : les liens tombent en face de leur sortie sans mesurer la page.
//!
//! Une sorte de bloc encore inconnue ici se dessine quand même, par ce que `BlockKind` dit de toutes (texte, adresse,
//! sorties) ; [`face`] ne fait que lui donner un nom et une icône.

use std::collections::{BTreeMap, BTreeSet};

use domain::bot::graph::layout::{Cell, layout};
use domain::bot::graph::{Block, BlockId, BlockKind, Filing, Flow, FlowId, FlowKind, Graph};
use domain::bot::{Message, Piece, Texts};
use domain::conversation::Priority;
use domain::{ArticleId, BotListId, Locale, ResponseId, TagId};
use store::bot_layout::{Offset, Offsets};
use store::bot_notes::Notes;

use crate::bot_faults::{Faults, Told};
use crate::bot_layers::{Mark, Shades};
use crate::i18n::Tr;

/// Largeur d'un bloc, puis vide entre deux colonnes, entre deux blocs d'une colonne, et autour du dessin.
const WIDTH: usize = 232;
const GAP: usize = 88;
const STACK: usize = 24;
const EDGE: usize = 40;
/// Hauteurs d'un bloc : bord compris dans l'en-tête, texte, une sortie nommée, bord du bas.
const HEAD: usize = 33;
const BODY: usize = 52;
const EXIT: usize = 28;
/// Ce que dit la couche choisie, puis ce qui est à corriger, puis la note de l'équipe, sous le texte.
const NOTE: usize = 28;
const FOOT: usize = 5;
/// D'une colonne à la suivante ; les deux marges ; bloc sans texte ni sortie nommée.
const STEP: usize = WIDTH + GAP;
const MARGINS: usize = 2 * EDGE;
const BARE: usize = HEAD + FOOT;
/// Où un lien touche un bloc : milieu de l'en-tête depuis le haut, et, sous le bas du bloc, d'où compter les sorties.
const HEAD_MIDDLE: usize = HEAD / 2;
const EXIT_BASE: usize = EXIT / 2 - FOOT;
/// Entre deux liens qui passent au même endroit ; moins s'ils sont nombreux.
const LANE: usize = 6;
/// Poids d'un bloc tiré par un lien, face à un bloc que rien ne tire.
const PULL: i32 = 16;
/// Au plus, en caractères, ce qu'un renvoi vers un bloc dit de son texte.
const EXCERPT: usize = 60;

/// Ce que le graphe ne porte pas : les titres et libellés de ce qu'il cite, dans la langue de l'écran.
#[derive(Default)]
pub(crate) struct Names {
    pub(crate) responses: BTreeMap<ResponseId, String>,
    /// Textes de ces réponses, par langue.
    pub(crate) texts: BTreeMap<ResponseId, Vec<(Locale, String)>>,
    pub(crate) tags: BTreeMap<TagId, String>,
    pub(crate) products: BTreeMap<String, String>,
    /// Par original ; un article sans page en ligne manque.
    pub(crate) articles: BTreeMap<ArticleId, String>,
    /// Langues où il a une page en ligne.
    pub(crate) pages: BTreeMap<ArticleId, Vec<Locale>>,
    pub(crate) lists: BTreeMap<BotListId, String>,
    /// Notes de l'équipe, par bloc.
    pub(crate) notes: Notes,
}

/// Morceau d'un texte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Part {
    pub(crate) text: String,
    pub(crate) look: Look,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Look {
    Plain,
    /// Le nom d'une réponse du visiteur, à la place de sa valeur.
    Cited,
    Bold,
    /// Un lien ; `site` se lit à côté, et se cherche.
    Link {
        url: String,
        site: String,
    },
}

impl Part {
    pub(crate) fn plain(text: String) -> Self {
        Self { text, look: Look::Plain }
    }
}

/// Une sortie nommée ; `leads` : où elle mène, en toutes lettres, pour qui ne voit pas le trait.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Exit {
    pub(crate) name: String,
    pub(crate) leads: String,
}

/// Un bloc dessiné : sa place, puis ce qu'il montre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Card {
    pub(crate) id: u32,
    pub(crate) x: usize,
    pub(crate) y: usize,
    /// Écart avec sa place calculée, dans le sens de lecture : ce que l'on voit, puis ce qui est gardé ; nul : jamais déplacé.
    pub(crate) offset: Offset,
    pub(crate) kept: Offset,
    pub(crate) height: usize,
    pub(crate) icon: &'static str,
    /// Sa famille, dite aussi par son nom et son icône.
    pub(crate) tone: &'static str,
    pub(crate) kind: String,
    /// Nom de la réponse que demande une question, ou de la liste où le bloc range.
    pub(crate) name: Option<String>,
    /// Vide avec `has_body` : texte à écrire.
    pub(crate) body: Vec<Part>,
    pub(crate) has_body: bool,
    /// Adresse d'un bloc qui mène hors du bot.
    pub(crate) address: Option<String>,
    /// Première chose à corriger dans ce bloc, et combien d'autres.
    pub(crate) fault: Option<(String, usize)>,
    /// Ce que dit la couche choisie.
    pub(crate) mark: Option<Mark>,
    pub(crate) note: Option<String>,
    /// Sorties nommées ; un bloc à une seule suite n'en a pas.
    pub(crate) exits: Vec<Exit>,
    /// Où mène la suite d'un bloc qui n'en a qu'une, sans nom.
    pub(crate) leads: Option<String>,
    /// Blocs où mènent ses sorties reliées, dans l'ordre, séparés par une espace : ce que suivent les flèches.
    pub(crate) next: String,
}

/// Un lien dessiné : ses deux blocs, le rang de la sortie d'où il part, la hauteur de son départ dans le premier, et son tracé (attribut `d`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Wire {
    pub(crate) from: u32,
    pub(crate) to: u32,
    pub(crate) rank: usize,
    pub(crate) out: usize,
    pub(crate) path: String,
}

/// Un parcours dessiné.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Canvas {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) card_width: usize,
    pub(crate) cards: Vec<Card>,
    /// Hauteur d'une arrivée dans son bloc.
    pub(crate) into: usize,
    pub(crate) links: Vec<Wire>,
}

/// Icône et nom d'une sorte de bloc.
pub(crate) fn face(kind: &BlockKind) -> (&'static str, &'static str) {
    match kind {
        BlockKind::Start { .. } => ("block-start", "canvas-block-start"),
        BlockKind::Message { .. } => ("block-message", "canvas-block-message"),
        BlockKind::Question { .. } => ("block-question", "canvas-block-question"),
        BlockKind::Buttons { .. } => ("block-buttons", "canvas-block-buttons"),
        BlockKind::Answer(_) => ("check", "canvas-block-answer"),
        BlockKind::Team => ("mail", "canvas-block-team"),
        BlockKind::Mark { .. } => ("tag", "canvas-block-file"),
        BlockKind::Link { .. } => ("link", "canvas-block-link"),
        BlockKind::Video { .. } => ("block-video", "canvas-block-video"),
        BlockKind::Image { .. } => ("block-image", "canvas-block-image"),
        BlockKind::Article { .. } => ("book", "canvas-block-article"),
        BlockKind::List { .. } => ("list", "canvas-block-list"),
        BlockKind::GoTo { .. } => ("pass", "canvas-block-goto"),
        BlockKind::SubEnd { .. } => ("block-end", "canvas-block-end"),
    }
}

/// La famille d'un bloc, sa couleur à l'écran : il dit, il demande, il répond, il passe à l'équipe, ou il range sans rien montrer.
fn tone(kind: &BlockKind) -> &'static str {
    match kind {
        BlockKind::Start { .. } => "debut",
        BlockKind::Message { .. }
        | BlockKind::Link { .. }
        | BlockKind::Video { .. }
        | BlockKind::Image { .. }
        | BlockKind::Article { .. } => "dit",
        BlockKind::Question { .. } | BlockKind::Buttons { .. } => "demande",
        BlockKind::Answer(_) => "repond",
        BlockKind::Team | BlockKind::List { .. } => "equipe",
        BlockKind::Mark { .. } | BlockKind::GoTo { .. } | BlockKind::SubEnd { .. } => "range",
    }
}

/// Le nom de la sortie de rang `exit` du sous-parcours `flow`.
pub(crate) fn named_exit(graph: &Graph, flow: FlowId, exit: usize) -> Option<&str> {
    match &graph.flows().iter().find(|other| other.id == flow)?.kind {
        FlowKind::Sub { exits } => exits.get(exit).map(|name| name.as_str()),
        FlowKind::Main(_) | FlowKind::Default => None,
    }
}

/// Le texte dans la langue de l'écran, sinon en français, sinon dans la première langue écrite.
fn spoken<'t, T: AsRef<str>>(texts: &'t Texts<T>, lang: &str) -> Option<&'t T> {
    let find = |code: &str| Locale::parse(code).ok().and_then(|locale| texts.get(&locale));
    find(lang).or_else(|| find("fr")).or_else(|| texts.entries().first().map(|(_, text)| text))
}

pub(crate) fn priority_key(priority: Priority) -> &'static str {
    match priority {
        Priority::Low => "priority-low",
        Priority::Normal => "priority-normal",
        Priority::High => "priority-high",
        Priority::Urgent => "priority-urgent",
    }
}

/// Un parcours lu dans la langue de l'écran : ce que disent ses blocs et leurs sorties.
pub(crate) struct Reader<'a> {
    pub(crate) graph: &'a Graph,
    pub(crate) flow: &'a Flow,
    pub(crate) names: &'a Names,
    pub(crate) tr: &'a Tr<'a>,
}

impl<'a> Reader<'a> {
    /// `None` pour un parcours inconnu.
    pub(crate) fn new(graph: &'a Graph, id: FlowId, names: &'a Names, tr: &'a Tr<'a>) -> Option<Self> {
        let flow = graph.flows().iter().find(|flow| flow.id == id)?;
        Some(Self { graph, flow, names, tr })
    }

    /// Icône et nom d'une sorte de bloc.
    pub(crate) fn face(&self, kind: &BlockKind) -> (&'static str, String) {
        let (icon, key) = face(kind);
        (icon, self.tr.msg(key))
    }

    /// Un texte, le nom d'une réponse du visiteur à la place de sa valeur.
    pub(crate) fn parts(&self, text: &Message) -> Vec<Part> {
        let part = |piece| match piece {
            Piece::Text(text) => Part::plain(text),
            Piece::Answer(id) => Part { text: self.question(id), look: Look::Cited },
        };
        text.pieces().into_iter().map(part).collect()
    }

    fn flow(&self, id: FlowId) -> Option<&Flow> {
        self.graph.flows().iter().find(|flow| flow.id == id)
    }

    /// Nom de la réponse que demande la question `id`, dans tout le bot : un parcours cite celle d'un sous-parcours.
    pub(crate) fn question(&self, id: BlockId) -> String {
        let blocks = self.graph.flows().iter().flat_map(|flow| &flow.blocks);
        let named = blocks.filter(|block| block.id == id).find_map(|block| match &block.kind {
            BlockKind::Question { name, .. } => Some(name.as_str().to_owned()),
            _ => None,
        });
        named.unwrap_or_else(|| self.lost())
    }

    /// La note de l'équipe sur un bloc.
    pub(crate) fn note(&self, id: BlockId) -> Option<String> {
        self.names.notes.get(&id).map(|note| note.as_str().to_owned())
    }

    pub(crate) fn lost(&self) -> String {
        self.tr.msg("canvas-lost")
    }

    /// Le nom que porte un bloc en plus de ce qu'il dit : la réponse que demande une question, la liste où ranger.
    pub(crate) fn name(&self, block: &Block) -> Option<String> {
        match &block.kind {
            BlockKind::List { list, .. } => Some(self.names.lists.get(list).cloned().unwrap_or_else(|| self.lost())),
            kind => kind.asks().then(|| self.question(block.id)),
        }
    }

    fn filing(&self, set: &Filing) -> String {
        let (key, value) = match set {
            Filing::Tag(id) => ("canvas-tag", self.names.tags.get(id).cloned()),
            Filing::Product(code) => ("canvas-product", self.names.products.get(code.as_str()).cloned()),
            Filing::Priority(priority) => ("canvas-priority", Some(self.tr.msg(priority_key(*priority)))),
        };
        format!("{}{}{}", self.tr.msg(key), self.tr.colon(), value.unwrap_or_else(|| self.lost()))
    }

    /// Ce que dit le bloc ; `None` : il n'a rien à dire. Une liste vide est un texte à écrire.
    pub(crate) fn body(&self, kind: &BlockKind) -> Option<Vec<Part>> {
        let plain = |text: String| Some(vec![Part::plain(text)]);
        if let Some(texts) = kind.text() {
            return Some(spoken(texts, self.tr.lang()).map(|text| self.parts(text)).unwrap_or_default());
        }
        if let Some((label, _)) = kind.outside() {
            let text = spoken(label, self.tr.lang()).map(|text| text.as_str().to_owned());
            return text.map_or_else(|| Some(Vec::new()), plain);
        }
        if let Some((_, described)) = kind.picture() {
            let text = spoken(described, self.tr.lang()).map(|text| text.as_str().to_owned());
            return text.map_or_else(|| Some(Vec::new()), plain);
        }
        if let Some(id) = kind.response() {
            return plain(self.names.responses.get(&id).cloned().unwrap_or_else(|| self.lost()));
        }
        if let Some(id) = kind.called() {
            return plain(self.flow(id).map_or_else(|| self.lost(), |flow| flow.name.as_str().to_owned()));
        }
        match kind {
            BlockKind::Mark { set, .. } => plain(self.filing(set)),
            BlockKind::Article { article, .. } => {
                plain(self.names.articles.get(article).cloned().unwrap_or_else(|| self.lost()))
            }
            BlockKind::SubEnd { exit } => plain(self.sub_exit(self.flow.id, *exit)),
            _ => None,
        }
    }

    /// Nom de la sortie de rang `exit` d'un sous-parcours, ou son numéro.
    fn sub_exit(&self, flow: FlowId, exit: usize) -> String {
        named_exit(self.graph, flow, exit).map_or_else(|| self.numbered(exit), str::to_owned)
    }

    fn numbered(&self, exit: usize) -> String {
        format!("{} {}", self.tr.msg("canvas-exit"), exit + 1)
    }

    /// Son nom, sinon ce qu'il dit ; `None` : il n'a que sa sorte.
    pub(crate) fn said(&self, block: &Block) -> Option<String> {
        self.name(block).or_else(|| {
            let parts = self.body(&block.kind)?;
            let written = !parts.is_empty();
            Some(if written {
                parts.into_iter().map(|part| part.text).collect()
            } else {
                self.tr.msg("canvas-to-write")
            })
        })
    }

    /// Un bloc en une ligne : sa sorte, puis le début de ce qu'il dit.
    pub(crate) fn title(&self, block: &Block) -> String {
        let kind = self.face(&block.kind).1;
        self.excerpt(block).map_or_else(|| kind.clone(), |said| format!("{kind}{}{said}", self.tr.colon()))
    }

    /// Le début de ce qu'il dit, ou sa sorte s'il ne dit rien.
    pub(crate) fn short(&self, block: &Block) -> String {
        self.excerpt(block).unwrap_or_else(|| self.face(&block.kind).1)
    }

    fn excerpt(&self, block: &Block) -> Option<String> {
        let said = self.said(block)?;
        Some(match said.char_indices().nth(EXCERPT) {
            Some((end, _)) => format!("{}…", said.get(..end).unwrap_or_default().trim_end()),
            None => said,
        })
    }

    fn leads(&self, target: Option<BlockId>) -> String {
        let block = target.and_then(|id| self.flow.blocks.iter().find(|block| block.id == id));
        block.map_or_else(
            || self.tr.msg("canvas-unlinked"),
            |block| format!("{} {}", self.tr.msg("canvas-leads"), self.title(block)),
        )
    }

    /// Nom de chaque sortie, dans l'ordre de `BlockKind::exits`.
    pub(crate) fn exits(&self, kind: &BlockKind) -> Vec<String> {
        if !kind.buttons().is_empty() {
            let label = |text: Option<&str>| text.map_or_else(|| self.tr.msg("canvas-to-write"), str::to_owned);
            let labels = kind.buttons().iter().map(|b| spoken(&b.label, self.tr.lang()).map(|text| text.as_str()));
            return labels.map(label).collect();
        }
        if let Some(flow) = kind.called() {
            return (0..kind.exits().len()).map(|exit| self.sub_exit(flow, exit)).collect();
        }
        if kind.asks() {
            return ["canvas-exit-answered", "canvas-exit-skipped"].map(|key| self.tr.msg(key)).to_vec();
        }
        Vec::new()
    }

    /// Le bloc sans sa place.
    fn card(&self, block: &Block, told: Option<&Told>, mark: Option<&Mark>) -> Card {
        let kind = &block.kind;
        let (icon, kind_name) = self.face(kind);
        let name = self.name(block);
        let (body, targets) = (self.body(kind), kind.exits());
        let exits: Vec<Exit> = self
            .exits(kind)
            .into_iter()
            .zip(&targets)
            .map(|(name, to)| Exit { name, leads: self.leads(*to) })
            .collect();
        let leads = if exits.is_empty() { targets.first().map(|to| self.leads(*to)) } else { None };
        let next: Vec<String> = targets.iter().flatten().map(|id| id.get().to_string()).collect();
        let has_body = body.is_some();
        let errors = told.map_or(&[][..], |told| told.errors.as_slice());
        let fault = errors.first().map(|first| (first.clone(), errors.len() - 1));
        let note = self.note(block.id);
        let lines = [fault.is_some(), mark.is_some(), note.is_some()].map(usize::from).iter().sum::<usize>();
        let height = BARE + if has_body { BODY } else { 0 } + lines * NOTE + exits.len() * EXIT;
        Card {
            id: block.id.get(),
            x: 0,
            y: 0,
            offset: Offset::default(),
            kept: Offset::default(),
            height,
            icon,
            tone: tone(kind),
            kind: kind_name,
            name,
            body: body.unwrap_or_default(),
            has_body,
            address: kind.outside().map(|(_, url)| url.trim_start_matches("https://").to_owned()),
            fault,
            mark: mark.cloned(),
            note,
            exits,
            leads,
            next: next.join(" "),
        }
    }
}

impl Canvas {
    /// Au moins un bloc est hors de sa place calculée : « Ranger » sert à quelque chose.
    pub(crate) fn moved(&self) -> bool {
        self.cards.iter().any(|card| card.kept != Offset::default())
    }
}

/// Où va chaque bloc déplacé, sans tenir compte des bords ; posé sur un autre, il va juste au-dessus ou juste au-dessous, au plus près. `cards` :
/// numéro, place calculée et hauteur.
fn settle(cards: &[(BlockId, (i32, i32), i32)], offsets: &Offsets) -> BTreeMap<BlockId, (i32, i32)> {
    let (wide, apart) = (signed(WIDTH), signed(STACK));
    let own = |id: &BlockId| offsets.get(id).filter(|offset| **offset != Offset::default());
    let still = cards.iter().filter(|(id, ..)| own(id).is_none());
    let mut taken: Vec<((i32, i32), i32)> = still.map(|(_, at, height)| (*at, *height)).collect();
    let mut out = BTreeMap::new();
    for (id, (x, y), height) in cards {
        let Some(offset) = own(id) else { continue };
        let x = x + offset.x();
        taken.sort_unstable_by_key(|((_, top), _)| *top);
        let wanted = y + offset.y();
        // Toujours dans le même sens, chaque bloc gêneur ne sert qu'une fois : on finit sous le dernier, ou au-dessus du premier.
        let over = |y: i32, top: i32, tall: i32| y < top + tall && top < y + height;
        let beside =
            || taken.iter().filter(|((left, _), _)| (left - x).abs() < wide).map(|((_, top), tall)| (*top, *tall));
        let (mut below, mut above) = (wanted, wanted);
        for (top, tall) in beside() {
            below = if over(below, top, tall) { top + tall + apart } else { below };
        }
        for (top, tall) in beside().rev() {
            above = if over(above, top, tall) { top - apart - height } else { above };
        }
        let y = if wanted - above < below - wanted { above } else { below };
        taken.push(((x, y), *height));
        out.insert(*id, (x, y));
    }
    out
}

fn signed(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

fn unsigned(n: i32) -> usize {
    usize::try_from(n).unwrap_or(0)
}

/// Un lien en cours de tracé, d'une colonne à la suivante ; tout est compté de gauche à droite, le miroir vient à l'écriture.
struct Link {
    source: BlockId,
    rank: usize,
    /// Hauteur du départ dans son bloc.
    out: usize,
    from: usize,
    to: usize,
    target: BlockId,
    /// Hauteur atteinte, puis hauteur de l'arrivée.
    y: usize,
    end: usize,
    path: String,
}

/// Écarte des liens rangés de haut en bas, entre deux hauteurs, au plus près de celles qu'ils veulent.
fn spread(wanted: &mut [usize], top: usize, bottom: usize) {
    let step = LANE.min((bottom - top) / (wanted.len() + 1));
    let mut least = top + step;
    for y in wanted.iter_mut() {
        *y = (*y).max(least);
        least = *y + step;
    }
    let mut most = bottom - step;
    for y in wanted.iter_mut().rev() {
        *y = (*y).min(most);
        most = y.saturating_sub(step);
    }
}

/// À quelle hauteur ces liens traversent une colonne : jamais sur un bloc, avec le moins de détour ; les liens vers un même bloc se
/// rejoignent. `gaps` : les vides de la colonne, bords du dessin compris.
fn lanes(links: &[&Link], gaps: &[(usize, usize)]) -> BTreeMap<BlockId, usize> {
    // Dans un vide, du haut vers le bas.
    let mut chosen: BTreeMap<(usize, usize), Vec<(usize, BlockId)>> = BTreeMap::new();
    let mut known = BTreeSet::new();
    for link in links {
        if !known.insert(link.target) {
            continue;
        }
        let near = |&(top, bottom): &(usize, usize)| link.y.clamp(top + STACK / 2, bottom - STACK / 2);
        let cost = |gap: &&(usize, usize)| {
            let y = near(gap);
            (link.y.abs_diff(y) + y.abs_diff(link.end), link.y.abs_diff(y))
        };
        if let Some(gap) = gaps.iter().min_by_key(cost) {
            chosen.entry(*gap).or_default().push((near(gap), link.target));
        }
    }
    let mut out = BTreeMap::new();
    for ((top, bottom), mut passing) in chosen {
        passing.sort_unstable();
        let mut heights: Vec<usize> = passing.iter().map(|(y, _)| *y).collect();
        spread(&mut heights, top, bottom);
        out.extend(passing.into_iter().map(|(_, target)| target).zip(heights));
    }
    out
}

/// D'où part la sortie de rang `rank`, depuis le haut du bloc.
fn port(card: &Card, rank: usize) -> usize {
    if card.exits.is_empty() { HEAD_MIDDLE } else { card.height + EXIT_BASE - (card.exits.len() - rank) * EXIT }
}

/// Un bloc et celui d'où l'on y vient d'abord ; à la même hauteur, `drop` pixels séparent leurs bords du haut et le lien est tout droit.
struct Tie {
    source: BlockId,
    target: BlockId,
    drop: i32,
    /// D'une colonne à la suivante.
    near: bool,
}

/// Le lien principal de chaque bloc : celui de son parent le plus haut, comme `layout` les range.
fn ties(placed: &[(Cell, Card, &Block)]) -> Vec<Tie> {
    let mut first: BTreeMap<BlockId, ((usize, usize), Tie)> = BTreeMap::new();
    let columns: BTreeMap<BlockId, usize> = placed.iter().map(|(cell, _, block)| (block.id, cell.column)).collect();
    for (cell, card, block) in placed {
        for (rank, target) in block.kind.exits().into_iter().enumerate() {
            let Some((target, to)) = target.and_then(|id| Some((id, columns.get(&id)?))) else { continue };
            let drop = signed(port(card, rank)) - signed(HEAD_MIDDLE);
            let tie = Tie { source: block.id, target, drop, near: cell.column + 1 == *to };
            let order = (cell.row, rank);
            if first.get(&target).is_none_or(|(known, _)| order < *known) {
                first.insert(target, (order, tie));
            }
        }
    }
    first.into_values().map(|(_, tie)| tie).collect()
}

/// Le haut de chaque bloc : une colonne garde son ordre et ses écarts, et chaque bloc va au plus près de ceux auxquels il est relié. Trois
/// passages : vers les suites, vers le parent, puis encore vers les suites.
fn align(columns: &[Vec<(BlockId, i32)>], ties: &[Tie]) -> BTreeMap<BlockId, i32> {
    let mut tops = BTreeMap::new();
    for column in columns {
        let mut y = 0;
        for (id, height) in column {
            tops.insert(*id, y);
            y += height + signed(STACK);
        }
    }
    for back in [true, false, true] {
        let mut order: Vec<_> = columns.iter().collect();
        if back {
            order.reverse();
        }
        for column in order {
            let wanted: Vec<Wish> = column
                .iter()
                .map(|(id, height)| {
                    let top = |id: &BlockId| tops.get(id).copied().unwrap_or(0);
                    let pulls: Vec<i32> = if back {
                        ties.iter().filter(|t| t.near && t.source == *id).map(|t| top(&t.target) - t.drop).collect()
                    } else {
                        ties.iter().filter(|t| t.target == *id).map(|t| top(&t.source) + t.drop).collect()
                    };
                    let all = signed(pulls.len());
                    // Sans lien de ce côté, il reste où il est, mais cède la place aux autres.
                    let (top, weight) = if all == 0 { (top(id), 1) } else { (pulls.iter().sum::<i32>() / all, PULL) };
                    Wish { top, weight, height: *height }
                })
                .collect();
            tops.extend(column.iter().map(|(id, _)| *id).zip(stacked(&wanted)));
        }
    }
    tops
}

/// Le haut que veut un bloc, combien il y tient, et sa taille.
struct Wish {
    top: i32,
    weight: i32,
    height: i32,
}

/// Des blocs l'un sous l'autre, dans cet ordre, au plus près de la hauteur que chacun veut : ceux qui se gênent se partagent l'écart.
fn stacked(wanted: &[Wish]) -> Vec<i32> {
    // Un groupe de blocs qui se touchent : la somme pesée des hauts voulus, comptés depuis le haut de la colonne, leur poids, leur nombre.
    let mut groups: Vec<(i32, i32, usize)> = Vec::new();
    let mut above = 0;
    for wish in wanted {
        let mut group = ((wish.top - above) * wish.weight, wish.weight, 1);
        // À égalité, réunir les deux groupes ou non donne les mêmes hauteurs.
        while let Some((sum, weight, count)) =
            groups.pop_if(|(sum, weight, _)| (*sum / *weight).cmp(&(group.0 / group.1)).is_gt())
        {
            group = (group.0 + sum, group.1 + weight, group.2 + count);
        }
        groups.push(group);
        above += wish.height + signed(STACK);
    }
    let starts = groups.iter().flat_map(|(sum, weight, count)| std::iter::repeat_n(sum / weight, *count));
    let mut above = 0;
    let mut out = Vec::new();
    for (start, wish) in starts.zip(wanted) {
        out.push(start + above);
        above += wish.height + signed(STACK);
    }
    out
}

/// Le parcours dessiné : une colonne par étape, chaque bloc près de ceux auxquels il est relié ; puis les blocs déplacés à la main, reliés tout droit.
pub(crate) fn draw(reader: &Reader<'_>, faults: &Faults, shades: &Shades, offsets: &Offsets) -> Option<Canvas> {
    let Reader { graph, flow, tr, .. } = reader;
    let mut placed: Vec<_> = layout(graph, flow.id)?
        .into_iter()
        .zip(&flow.blocks)
        .map(|((_, cell), block)| {
            (cell, reader.card(block, faults.blocks.get(&block.id), shades.marks.get(&block.id)), block)
        })
        .collect();
    placed.sort_by_key(|(cell, ..)| *cell);
    let mut columns: Vec<Vec<(BlockId, i32)>> = Vec::new();
    for (cell, card, block) in &mut placed {
        card.x = EDGE + cell.column * STEP;
        columns.resize_with(columns.len().max(cell.column + 1), Vec::new);
        if let Some(column) = columns.get_mut(cell.column) {
            column.push((block.id, signed(card.height)));
        }
    }
    let tops = align(&columns, &ties(&placed));
    let least = tops.values().copied().min().unwrap_or(0);
    for (_, card, block) in &mut placed {
        card.y = EDGE + unsigned(tops.get(&block.id).copied().unwrap_or(least) - least);
    }
    let tallest = placed.iter().map(|(_, card, _)| card.y + card.height).max().unwrap_or(EDGE);
    let grid = (MARGINS + columns.len() * STEP - GAP, tallest + EDGE);
    let sizes: Vec<_> = placed
        .iter()
        .map(|(_, card, block)| (block.id, (signed(card.x), signed(card.y)), signed(card.height)))
        .collect();
    let moved = settle(&sizes, offsets);
    // Un bloc sorti par le haut ou par le début pousse tout le dessin d'autant.
    let ends = |id: &BlockId| sizes.iter().find(|(known, ..)| known == id).map_or(0, |(.., height)| *height);
    let first = |least: Option<i32>| unsigned(signed(EDGE) - least.unwrap_or(i32::MAX).min(signed(EDGE)));
    let (sx, sy) = (first(moved.values().map(|(x, _)| *x).min()), first(moved.values().map(|(_, y)| *y).min()));
    let right = moved.values().map(|(x, _)| unsigned(x + signed(WIDTH + EDGE))).max().unwrap_or(0);
    let low = moved.iter().map(|(id, (_, y))| unsigned(y + ends(id) + signed(EDGE))).max().unwrap_or(0);
    let (width, height) = (grid.0.max(right) + sx, grid.1.max(low) + sy);
    // En arabe, tout se lit de droite à gauche : le dessin se retourne d'un bloc.
    let mirror = |x: usize| if tr.dir() == "rtl" { width - (x + sx) } else { x + sx };
    let left = |column: usize| EDGE + column * STEP;
    // Du bord d'une colonne à celui de la suivante : entre les deux, il n'y a jamais de bloc.
    let curve = |column: usize, from: usize, to: usize| {
        let (start, end) = (left(column) + WIDTH, left(column + 1));
        let [b, c, d] = [start + GAP / 2, end - GAP / 2, end].map(mirror);
        format!("C{b} {} {c} {} {d} {}", from + sy, to + sy, to + sy)
    };
    // Le même calcul que `waqf-canevas.js` pendant un glisser.
    let direct = |(x1, y1): (i32, i32), (x2, y2): (i32, i32)| {
        let bend = ((x2 - x1).abs() / 2).clamp(signed(GAP / 2), signed(STEP / 2));
        let flip = |x: i32| if tr.dir() == "rtl" { signed(width) - (x + signed(sx)) } else { x + signed(sx) };
        let (y1, y2) = (y1 + signed(sy), y2 + signed(sy));
        format!("M{} {y1}C{} {y1} {} {y2} {} {y2}", flip(x1), flip(x1 + bend), flip(x2 - bend), flip(x2))
    };
    let entry: BTreeMap<BlockId, (usize, usize)> =
        placed.iter().map(|(cell, card, block)| (block.id, (cell.column, card.y + HEAD_MIDDLE))).collect();
    let mut links = Vec::new();
    for (cell, card, block) in &placed {
        for (rank, target) in block.kind.exits().into_iter().enumerate() {
            let Some((target, &(to, end))) = target.and_then(|id| Some((id, entry.get(&id)?))) else { continue };
            let y = card.y + port(card, rank);
            let path = format!("M{} {}", mirror(card.x + WIDTH), y + sy);
            links.push(Link { source: block.id, rank, out: y - card.y, from: cell.column, to, target, y, end, path });
        }
    }
    // Un lien va toujours vers une colonne suivante (`layout`) ; celles qu'il traverse se passent entre deux blocs.
    for column in 1..columns.len() {
        let blocks = placed.iter().filter(|(cell, ..)| cell.column == column).map(|(_, card, _)| card);
        let mut gaps = Vec::new();
        let mut top = 0;
        for card in blocks {
            gaps.push((top, card.y));
            top = card.y + card.height;
        }
        gaps.push((top, height));
        let through: Vec<&Link> = links.iter().filter(|link| link.from < column && column < link.to).collect();
        let lanes = lanes(&through, &gaps);
        for link in links.iter_mut().filter(|link| link.from < column && column <= link.to) {
            let lane = if column == link.to { None } else { lanes.get(&link.target) };
            let y = lane.copied().unwrap_or(link.end);
            link.path.push_str(&curve(column - 1, link.y, y));
            if lane.is_some() {
                link.path.push_str(&format!("H{}", mirror(left(column) + WIDTH)));
            }
            link.y = y;
        }
    }
    let at = |id: BlockId| {
        let grid = || sizes.iter().find(|(known, ..)| *known == id).map(|(_, at, _)| *at);
        moved.get(&id).copied().or_else(grid).unwrap_or_default()
    };
    let links = links.into_iter().map(|link| {
        let ((x1, y1), (x2, y2)) = (at(link.source), at(link.target));
        let loose = moved.contains_key(&link.source) || moved.contains_key(&link.target);
        let path = if loose {
            direct((x1 + signed(WIDTH), y1 + signed(link.out)), (x2, y2 + signed(HEAD_MIDDLE)))
        } else {
            link.path
        };
        Wire { from: link.source.get(), to: link.target.get(), rank: link.rank, out: link.out, path }
    });
    let links = links.collect();
    let cards = placed.into_iter().map(|(_, card, block)| {
        let (x, y) = at(block.id);
        // Où il est vraiment : la page repart de là.
        let offset = Offset::new(x - signed(card.x), y - signed(card.y)).unwrap_or_default();
        let x = unsigned(x + signed(sx));
        let x = if tr.dir() == "rtl" { width - x - WIDTH } else { x };
        let kept = offsets.get(&block.id).copied().unwrap_or_default();
        Card { x, y: unsigned(y + signed(sy)), offset, kept, ..card }
    });
    Some(Canvas { width, height, card_width: WIDTH, cards: cards.collect(), into: HEAD_MIDDLE, links })
}

#[cfg(test)]
mod tests {
    use domain::bot::graph::{AnswerKind, AnswerName, BlockId, BlockKind, FlowId, GraphDraft, Skip};
    use domain::response::AllowedLinks;

    use store::bot_layout::{Offset, Offsets};

    use super::{
        Canvas, EXIT, HEAD, Link, Names, Reader, STACK, Tie, WIDTH, Wish, align, draw, lanes, settle, signed, spread,
        stacked, ties,
    };
    use crate::bot_faults::Faults;

    type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

    fn drawn(draft: &GraphDraft, lang: &str) -> R<Canvas> {
        drawn_with(draft, lang, &Faults::default())
    }

    fn drawn_with(draft: &GraphDraft, lang: &str, faults: &Faults) -> R<Canvas> {
        let i18n = crate::i18n::I18n::load()?;
        let (names, tr) = (Names::default(), i18n.of_address(lang));
        let reader = Reader::new(draft.graph(), FlowId::new(1)?, &names, &tr).ok_or("parcours inconnu")?;
        Ok(draw(&reader, faults, &crate::bot_layers::Shades::default(), &Offsets::new()).ok_or("sans dessin")?)
    }

    /// Un lien passe derrière un bloc : points de chaque trait, un tous les vingtièmes. Un bout de lien touche le bord, sans entrer.
    fn hidden(canvas: &Canvas) -> R<Vec<String>> {
        let mut found = Vec::new();
        for link in canvas.links.iter().map(|link| &link.path) {
            let mut at = (0.0_f64, 0.0_f64);
            let mut points = Vec::new();
            for step in link.replace('C', "|C").replace('H', "|H").split('|') {
                let (letter, rest) = step.split_at(1);
                let n = rest.split(' ').map(str::parse::<f64>).collect::<Result<Vec<_>, _>>()?;
                let [b, c, d] = match (letter, n.as_slice()) {
                    ("M", &[x, y]) => [(x, y); 3],
                    ("H", &[x]) => [at, (x, at.1), (x, at.1)],
                    ("C", &[bx, by, cx, cy, x, y]) => [(bx, by), (cx, cy), (x, y)],
                    _ => return Err(format!("tracé inconnu : {link}").into()),
                };
                let a = if letter == "M" { d } else { at };
                points.extend((0..=20).map(|t| {
                    let t = f64::from(t) / 20.0;
                    let mix = |a: f64, b: f64, c: f64, d: f64| {
                        let u = 1.0 - t;
                        u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
                    };
                    (mix(a.0, b.0, c.0, d.0), mix(a.1, b.1, c.1, d.1))
                }));
                at = d;
            }
            for card in &canvas.cards {
                let n = |v: usize| -> R<f64> { Ok(f64::from(u32::try_from(v)?)) };
                let (left, right) = (n(card.x)?, n(card.x + WIDTH)?);
                let (top, bottom) = (n(card.y)?, n(card.y + card.height)?);
                let inside =
                    |&(x, y): &(f64, f64)| x > left + 0.01 && x < right - 0.01 && y > top - 0.01 && y < bottom + 0.01;
                if points.iter().any(inside) {
                    found.push(format!("{link} passe sur {}", card.id));
                }
            }
        }
        Ok(found)
    }

    /// Des graphes tirés d'une suite fixe, avec beaucoup de liens longs : aucun ne passe derrière un bloc, dans les deux sens.
    #[test]
    fn ac_p5_t11_no_link_behind_a_block() -> R {
        let fr = [domain::Locale::parse("fr")?];
        let mut seed = 7_u32;
        let mut next = |below: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) % below
        };
        let mut long = 0;
        for size in 6..=40_u32 {
            let mut kinds = vec![BlockKind::Start { next: Some(BlockId::new(2)?) }];
            for id in 2..size {
                // Onze écrans au plus de suite : au-delà, tout mène à la fin.
                let mut to = |far: u32| -> R<_> {
                    let id = if id > 10 { size } else { (id + 1 + next(far)).min(size) };
                    Ok(Some(BlockId::new(id)?))
                };
                let mut button = |far| -> R<_> {
                    Ok(domain::bot::graph::Button { label: testkit::bot::label(&fr, "Oui")?, next: to(far)? })
                };
                let buttons = vec![button(1)?, button(4)?, button(30)?];
                kinds.push(BlockKind::Buttons { text: testkit::bot::message(&fr, "Quoi ?")?, buttons });
            }
            kinds.push(BlockKind::Team);
            let draft = testkit::bot::single_flow(kinds)?;
            // Un bloc sur trois a sa ligne d'erreur, qui le grandit.
            let mut faults = Faults::default();
            for id in (3..=size).step_by(3) {
                faults.blocks.entry(BlockId::new(id)?).or_default().errors.push("À corriger".into());
            }
            for lang in ["fr", "ar"] {
                let canvas = drawn_with(&draft, lang, &faults)?;
                sound(&canvas);
                assert!(canvas.cards.iter().all(|card| card.fault.is_some() == (card.id % 3 == 0)));
                assert_eq!(hidden(&canvas)?, Vec::<String>::new(), "{size} blocs, {lang}");
                long += canvas.links.iter().filter(|link| link.path.contains('H')).count();
            }
        }
        assert!(long > 500, "trop peu de liens longs : {long}");
        Ok(())
    }

    /// Des blocs qui se gênent se partagent l'écart selon leur poids ; les autres vont où ils veulent ; l'ordre et l'écart restent.
    #[test]
    fn ac_p5_t7_stacked_blocks_share_the_gap() {
        for (wanted, told) in [
            (vec![(10, 16), (200, 16)], vec![10, 200]),
            // 50 de haut et 24 d'écart : ils se touchent juste, puis veulent la même place, puis l'ordre inverse.
            (vec![(10, 16), (84, 16)], vec![10, 84]),
            (vec![(100, 16), (100, 16)], vec![63, 137]),
            (vec![(174, 16), (0, 16)], vec![50, 124]),
            // Celui que rien ne tire cède : 100 et 26, pesés 16 contre 1.
            (vec![(100, 16), (100, 1)], vec![95, 169]),
            (vec![(100, 1), (100, 16)], vec![30, 104]),
            // Trois en chaîne : le troisième pousse le deuxième, puis le premier.
            (vec![(0, 16), (80, 16), (74, 16)], vec![-22, 52, 126]),
            (vec![(-300, 16), (80, 16), (80, 16)], vec![-300, 43, 117]),
        ] {
            let wanted: Vec<_> = wanted.into_iter().map(|(top, weight)| Wish { top, weight, height: 50 }).collect();
            assert_eq!(stacked(&wanted), told);
        }
    }

    /// Un bloc suit son parent le plus haut, à égalité celui de gauche ; sans lien, une colonne garde ses écarts.
    #[test]
    fn ac_p5_t7_block_follows_its_first_parent() -> R {
        let fr = [domain::Locale::parse("fr")?];
        let to = |ids: &[u32]| -> R<BlockKind> {
            let button = |id: &u32| -> R<_> {
                Ok(domain::bot::graph::Button {
                    label: testkit::bot::label(&fr, "Oui")?,
                    next: Some(BlockId::new(*id)?),
                })
            };
            let buttons = ids.iter().map(button).collect::<R<Vec<_>>>()?;
            Ok(BlockKind::Buttons { text: testkit::bot::message(&fr, "Quoi ?")?, buttons })
        };
        let said = || -> R<_> {
            Ok(BlockKind::Message { text: testkit::bot::message(&fr, "Voici.")?, next: Some(BlockId::new(5)?) })
        };
        // Le 5 est visé par le 2 (deux colonnes avant), le 3 et le 4 : le 2 et le 3 sont en haut, le 4 dessous.
        let start = BlockKind::Start { next: Some(BlockId::new(2)?) };
        let draft = testkit::bot::single_flow(vec![start, to(&[5, 3, 4])?, said()?, said()?, BlockKind::Team])?;
        let (i18n, names) = (crate::i18n::I18n::load()?, Names::default());
        let tr = i18n.of_address("fr");
        let reader = Reader::new(draft.graph(), FlowId::new(1)?, &names, &tr).ok_or("parcours inconnu")?;
        let cells = domain::bot::graph::layout::layout(draft.graph(), FlowId::new(1)?).ok_or("sans cases")?;
        let mut placed: Vec<_> = cells
            .into_iter()
            .zip(&reader.flow.blocks)
            .map(|((_, cell), b)| (cell, reader.card(b, None, None), b))
            .collect();
        placed.sort_by_key(|(cell, ..)| *cell);
        let found: Vec<_> = ties(&placed).iter().map(|t| (t.source.get(), t.target.get(), t.near)).collect();
        assert_eq!(found, [(1, 2, true), (2, 3, true), (2, 4, true), (2, 5, false)]);
        let alone = [vec![(BlockId::new(1)?, 50), (BlockId::new(2)?, 30), (BlockId::new(3)?, 50)]];
        assert_eq!(align(&alone, &[]).into_values().collect::<Vec<_>>(), [0, 74, 128]);
        // Le 2 mène au 3 par une sortie dix pixels plus bas : le 3 est dix pixels sous le 2, qui repousse le 1.
        let columns = [vec![(BlockId::new(1)?, 50), (BlockId::new(2)?, 50)], vec![(BlockId::new(3)?, 50)]];
        let tie = Tie { source: BlockId::new(2)?, target: BlockId::new(3)?, drop: 10, near: true };
        assert_eq!(align(&columns, &[tie]).into_values().collect::<Vec<_>>(), [-79, -5, 5]);
        Ok(())
    }

    /// Chaque famille a sa couleur ; un bloc qui ne montre rien n'a pas celle d'un bloc qui parle.
    #[test]
    fn ac_p5_t7_block_family_follows_its_kind() -> R {
        let name = domain::bot::Label::parse("Exemple")?;
        let exchange = kb::bot_format::read_graph(crate::bot_page::EXAMPLE, &AllowedLinks::default(), &name)?;
        let canvas = drawn(exchange.draft(), "fr")?;
        let families: std::collections::BTreeSet<_> = canvas.cards.iter().map(|card| (card.icon, card.tone)).collect();
        let wanted = [
            ("block-start", "debut"),
            ("block-message", "dit"),
            ("block-buttons", "demande"),
            ("block-question", "demande"),
            ("check", "repond"),
            ("mail", "equipe"),
        ];
        assert_eq!(families, wanted.into());
        // Ceux que l'exemple n'a pas.
        let flow = FlowId::new(1)?;
        for kind in [BlockKind::GoTo { flow, exits: Vec::new() }, BlockKind::SubEnd { exit: 0 }] {
            assert_eq!(super::tone(&kind), "range");
        }
        Ok(())
    }

    /// Deux liens au même endroit s'écartent, sans sortir du vide.
    #[test]
    fn ac_p5_t11_links_side_by_side() {
        for (mut wanted, top, bottom, told) in [
            (vec![12], 0, 24, vec![12]),
            (vec![12, 12], 0, 24, vec![12, 18]),
            (vec![12, 12, 12], 0, 24, vec![6, 12, 18]),
            (vec![112, 112, 112, 112, 112], 100, 124, vec![104, 108, 112, 116, 120]),
            (vec![12, 12, 12, 12], 0, 24, vec![8, 12, 16, 20]),
            (vec![40, 41, 90], 0, 100, vec![40, 46, 90]),
            (vec![2, 99], 0, 100, vec![6, 94]),
        ] {
            spread(&mut wanted, top, bottom);
            assert_eq!(wanted, told);
        }
    }

    /// Un lien entre deux blocs prend le vide le plus proche, à mi-écart du bloc ; ceux qui partent de la colonne ne le poussent pas.
    #[test]
    fn ac_p5_t11_long_link_takes_the_nearest_gap() -> R {
        let target = BlockId::new(9)?;
        for (y, end, told) in [(110, 110, 88), (135, 135, 152), (110, 300, 152)] {
            let link = Link { source: target, rank: 0, out: 0, from: 0, to: 2, target, y, end, path: String::new() };
            assert_eq!(lanes(&[&link], &[(0, 100), (140, 300)]).get(&target), Some(&told));
        }
        let fr = [domain::Locale::parse("fr")?];
        let to = |id: u32| -> R<_> { Ok(Some(BlockId::new(id)?)) };
        let button =
            |id| -> R<_> { Ok(domain::bot::graph::Button { label: testkit::bot::label(&fr, "Oui")?, next: to(id)? }) };
        let text = || testkit::bot::message(&fr, "Quoi ?");
        let draft = testkit::bot::single_flow(vec![
            BlockKind::Start { next: to(2)? },
            BlockKind::Buttons { text: text()?, buttons: vec![button(3)?, button(6)?] },
            BlockKind::Buttons { text: text()?, buttons: vec![button(4)?, button(5)?] },
            BlockKind::Message { text: text()?, next: to(5)? },
            BlockKind::Message { text: text()?, next: to(6)? },
            BlockKind::Team,
        ])?;
        let canvas = drawn(&draft, "fr")?;
        let third = canvas.cards.iter().find(|card| card.id == 3).ok_or("bloc 3")?;
        let above = format!(" {}H{}", third.y - STACK / 2, third.x + WIDTH);
        assert!(canvas.links.iter().any(|link| link.path.contains(&above)), "{above} : {:?}", canvas.links);
        // Celui qui arrive dans la colonne par le même vide ne le pousse pas non plus.
        let message = |next| -> R<_> { Ok(BlockKind::Message { text: text()?, next: to(next)? }) };
        let draft = testkit::bot::single_flow(vec![
            BlockKind::Start { next: to(2)? },
            BlockKind::Buttons { text: text()?, buttons: vec![button(4)?, button(6)?, button(3)?] },
            message(5)?,
            BlockKind::Message { text: text()?, next: None },
            message(6)?,
            BlockKind::Team,
        ])?;
        let canvas = drawn(&draft, "fr")?;
        let upper = canvas.cards.iter().find(|card| card.id == 4).ok_or("bloc 4")?;
        let between = format!(" {}H{}", upper.y + upper.height + STACK / 2, upper.x + WIDTH);
        assert!(canvas.links.iter().any(|link| link.path.contains(&between)), "{between} : {:?}", canvas.links);
        Ok(())
    }

    /// Aucun bloc sur un autre, tous dans le dessin.
    fn sound(canvas: &Canvas) {
        for (i, a) in canvas.cards.iter().enumerate() {
            assert!(a.x + WIDTH <= canvas.width && a.y + a.height <= canvas.height, "hors du dessin : {a:?}");
            for b in canvas.cards.iter().skip(i + 1) {
                let apart = a.x + WIDTH <= b.x || b.x + WIDTH <= a.x || a.y + a.height <= b.y || b.y + b.height <= a.y;
                assert!(apart, "{a:?} touche {b:?}");
            }
        }
    }

    #[test]
    fn ac_p5_t11_canvas_places_blocks_and_links() -> R {
        let draft = testkit::bot::small("0190a8f0-0000-7000-8000-00000000000a")?;
        let canvas = drawn(&draft, "fr")?;
        sound(&canvas);
        // Trois colonnes. Le Début fait face aux boutons ; la réponse et l'équipe se partagent l'écart avec leur bouton : l'une 43 pixels
        // au-dessus, l'autre 43 pixels au-dessous.
        assert_eq!((canvas.width, canvas.height), (2 * 40 + 3 * 232 + 2 * 88, 194 + 38 + 40));
        let at: Vec<_> = canvas.cards.iter().map(|c| (c.id, c.x, c.y, c.height)).collect();
        assert_eq!(at, [(1, 40, 40, 38), (2, 360, 40, 146), (3, 680, 80, 90), (4, 680, 194, 38)]);
        // Du Début à l'en-tête des boutons, puis de chaque bouton, à mi-hauteur de sa ligne, à son bloc.
        assert_eq!(
            canvas.links.iter().map(|link| link.path.as_str()).collect::<Vec<_>>(),
            ["M272 56C316 56 316 56 360 56", "M592 139C636 139 636 96 680 96", "M592 167C636 167 636 210 680 210",]
        );
        Ok(())
    }

    /// Une note prend une ligne de plus, sur son bloc seulement.
    #[test]
    fn ac_p5_t7_note_takes_its_line() -> R {
        let draft = testkit::bot::small("0190a8f0-0000-7000-8000-00000000000a")?;
        let (bare, i18n) = (drawn(&draft, "fr")?, crate::i18n::I18n::load()?);
        let tr = i18n.of_address("fr");
        let note = domain::bot::note::BlockNote::parse("À revoir")?.ok_or("vide")?;
        let names = Names { notes: super::Notes::from([(BlockId::new(4)?, note)]), ..Names::default() };
        let reader = Reader::new(draft.graph(), FlowId::new(1)?, &names, &tr).ok_or("parcours inconnu")?;
        let noted = draw(&reader, &Faults::default(), &crate::bot_layers::Shades::default(), &Offsets::new())
            .ok_or("sans dessin")?;
        sound(&noted);
        for (before, after) in bare.cards.iter().zip(&noted.cards) {
            let (note, more) = if after.id == 4 { (Some("À revoir"), 28) } else { (None, 0) };
            assert_eq!((after.note.as_deref(), after.height), (note, before.height + more), "{}", after.id);
        }
        Ok(())
    }

    #[test]
    fn ac_p5_t11_rtl_mirrors_logical_positions() -> R {
        let draft = testkit::bot::small("0190a8f0-0000-7000-8000-00000000000a")?;
        let (fr, ar) = (drawn(&draft, "fr")?, drawn(&draft, "ar")?);
        sound(&ar);
        assert_eq!((fr.width, fr.height), (ar.width, ar.height));
        for (a, b) in fr.cards.iter().zip(&ar.cards) {
            assert_eq!((a.id, a.y, a.x + WIDTH), (b.id, b.y, fr.width - b.x));
        }
        assert_eq!(ar.links.first().map(|link| link.path.as_str()), Some("M680 56C636 56 636 56 592 56"));
        Ok(())
    }

    /// Une sortie sans nom connu garde son numéro, compté à partir de 1.
    #[test]
    fn ac_p5_t11_unnamed_exit_is_numbered() -> R {
        let draft = testkit::bot::small("0190a8f0-0000-7000-8000-00000000000a")?;
        let (i18n, names, id) = (crate::i18n::I18n::load()?, Names::default(), FlowId::new(1)?);
        let tr = i18n.of_address("fr");
        let reader = Reader::new(draft.graph(), id, &names, &tr).ok_or("parcours")?;
        assert_eq!(reader.sub_exit(id, 1), "Sortie 2");
        Ok(())
    }

    /// Une question qu'on ne peut pas passer n'a qu'une sortie, et une seule ligne.
    #[test]
    fn ac_p5_t11_question_never_skipped_has_one_exit() -> R {
        let fr = [domain::Locale::parse("fr")?];
        let question = |name, skipped| -> R<_> {
            Ok(BlockKind::Question {
                name: AnswerName::parse(name)?,
                answer: AnswerKind::ShortText,
                text: testkit::bot::message(&fr, "Votre prénom ?")?,
                fallback: domain::bot::Texts::new(Vec::new())?,
                received: None,
                skipped,
            })
        };
        let start = BlockKind::Start { next: Some(BlockId::new(2)?) };
        let kinds = vec![start, question("Prénom", Skip::Never)?, question("Ville", Skip::To(None))?];
        let canvas = drawn(&testkit::bot::single_flow(kinds)?, "fr")?;
        let mut rows: Vec<_> = canvas.cards.iter().map(|c| (c.id, c.exits.len(), c.height)).collect();
        rows.sort_unstable();
        assert_eq!(rows, [(1, 0, 38), (2, 1, 38 + 52 + 28), (3, 2, 38 + 52 + 56)]);
        Ok(())
    }

    /// Un renvoi vers un bloc au long texte n'en dit que le début.
    #[test]
    fn ac_p5_t11_long_text_is_cut_in_a_reference() -> R {
        let fr = [domain::Locale::parse("fr")?];
        for (length, wanted) in [(60, "é".repeat(60)), (61, format!("{}…", "é".repeat(60)))] {
            let text = testkit::bot::message(&fr, &"é".repeat(length))?;
            let start = BlockKind::Start { next: Some(BlockId::new(2)?) };
            let said = BlockKind::Message { text, next: None };
            let canvas = drawn(&testkit::bot::single_flow(vec![start, said])?, "fr")?;
            let leads: Vec<_> = canvas.cards.iter().map(|card| card.leads.clone().unwrap_or_default()).collect();
            assert_eq!(leads, [format!("mène à Message : {wanted}"), "à relier".to_owned()]);
        }
        Ok(())
    }

    /// Un renvoi vers un bloc sans texte le dit, plutôt que de finir sur « : ».
    #[test]
    fn ac_p5_t11_reference_to_a_block_without_text() -> R {
        let start = BlockKind::Start { next: Some(BlockId::new(2)?) };
        let empty = BlockKind::Message { text: domain::bot::Texts::new(Vec::new())?, next: None };
        let canvas = drawn(&testkit::bot::single_flow(vec![start, empty])?, "fr")?;
        let leads = canvas.cards.first().and_then(|card| card.leads.as_deref());
        assert_eq!(leads, Some("mène à Message : À écrire"));
        Ok(())
    }

    #[test]
    fn ac_p5_t11_canvas_of_the_largest_flow() -> R {
        let to = |n: usize| -> R<_> { Ok(Some(BlockId::new(u32::try_from(n)?)?)) };
        let mut kinds = vec![BlockKind::Start { next: to(2)? }];
        // Un arbre à huit boutons, large et peu profond, puis des fins.
        for n in 2..=19_usize {
            let text = testkit::bot::message(&[domain::Locale::parse("fr")?], "Quoi ?")?;
            let label = testkit::bot::label(&[domain::Locale::parse("fr")?], "Oui")?;
            let next = (0..8).map(|k| to((n - 2) * 8 + 3 + k)).collect::<R<Vec<_>>>()?;
            let buttons = next.into_iter().map(|next| {
                let next = next.filter(|id| id.get() <= 146);
                domain::bot::graph::Button { label: label.clone(), next }
            });
            kinds.push(BlockKind::Buttons { text, buttons: buttons.collect() });
        }
        kinds.resize(150, BlockKind::Team);
        let canvas = drawn(&testkit::bot::single_flow(kinds)?, "fr")?;
        assert_eq!(canvas.cards.len(), 150);
        assert_eq!(canvas.links.len(), 1 + 144);
        sound(&canvas);
        Ok(())
    }

    /// Le bot d'exemple : un lien par sortie reliée, une ligne par bouton, la hauteur suit.
    #[test]
    fn ac_p5_t11_canvas_of_the_example() -> R {
        let name = domain::bot::Label::parse("Exemple")?;
        let exchange = kb::bot_format::read_graph(crate::bot_page::EXAMPLE, &AllowedLinks::default(), &name)?;
        let canvas = drawn(exchange.draft(), "ar")?;
        sound(&canvas);
        let flow = exchange.draft().graph().flows().first().ok_or("parcours")?;
        let linked = flow.blocks.iter().flat_map(|b| b.kind.exits()).flatten().count();
        assert_eq!(canvas.links.len(), linked);
        for card in &canvas.cards {
            assert!(card.height >= HEAD + card.exits.len() * EXIT, "{card:?}");
        }
        Ok(())
    }

    /// Un bloc déplacé garde son écart, ses liens le suivent tout droit, et le dessin s'agrandit de tous les côtés.
    #[test]
    fn ac_p5_t7_moved_block_keeps_its_offset() -> R {
        let draft = testkit::bot::small("0190a8f0-0000-7000-8000-00000000000a")?;
        let (names, i18n) = (Names::default(), crate::i18n::I18n::load()?);
        let at = |id, x, y| -> R<Offsets> { Ok([(BlockId::new(id)?, Offset::new(x, y).ok_or("loin")?)].into()) };
        let place = |lang: &str, offsets: &Offsets| -> R<Canvas> {
            let tr = i18n.of_address(lang);
            let reader = Reader::new(draft.graph(), FlowId::new(1)?, &names, &tr).ok_or("parcours inconnu")?;
            let shades = crate::bot_layers::Shades::default();
            Ok(draw(&reader, &Faults::default(), &shades, offsets).ok_or("sans dessin")?)
        };
        let still = place("fr", &Offsets::new())?;
        let find = |canvas: &Canvas, id| canvas.cards.iter().find(|card| card.id == id).cloned().ok_or("bloc");
        // Le Début, par le haut et par la gauche : tout le reste descend et recule d'autant.
        let moved = place("fr", &at(1, -80, -200)?)?;
        let (start, next) = (find(&moved, 1)?, find(&moved, 2)?);
        assert_eq!((start.x, start.y, (start.offset.x(), start.offset.y())), (40, 40, (-80, -200)));
        assert_eq!((next.x, next.y, next.offset), (360 + 80, 40 + 200, Offset::default()));
        assert_eq!((moved.width, moved.height), (still.width + 80, still.height + 200));
        assert_eq!(moved.links.first().map(|l| l.path.as_str()), Some("M272 56C356 56 356 256 440 256"));
        assert!(moved.moved() && !still.moved());
        // Les liens que rien n'a touchés gardent leur tracé.
        assert_eq!(moved.links.get(1).map(|l| l.path.as_str()), Some("M672 339C716 339 716 296 760 296"));
        let turned = place("ar", &at(1, -80, -200)?)?;
        let paths: Vec<_> = turned.links.iter().take(2).map(|l| l.path.as_str()).collect();
        assert_eq!(paths, ["M760 56C676 56 676 256 592 256", "M360 339C316 339 316 296 272 296"]);
        // La hauteur ajoutée en bas est celle du bloc descendu, pas d'un autre.
        assert_eq!(place("fr", &at(2, 0, 400)?)?.height, 440 + 146 + 40);
        // Deux blocs tout proches : le lien garde sa courbe.
        let near = place("fr", &at(1, 40, 0)?)?;
        assert_eq!(near.links.first().map(|l| l.path.as_str()), Some("M312 56C356 56 316 56 360 56"));
        // Loin à droite et en bas ; en arabe, le même dessin retourné.
        let (fr, ar) = (place("fr", &at(4, 400, 304)?)?, place("ar", &at(4, 400, 304)?)?);
        assert_eq!((fr.width, fr.height), (1080 + 232 + 40, 498 + 38 + 40));
        for (a, b) in fr.cards.iter().zip(&ar.cards) {
            assert_eq!((a.id, a.y, a.x + WIDTH, a.offset), (b.id, b.y, fr.width - b.x, b.offset));
        }
        assert_eq!(ar.links.get(2).map(|l| l.path.as_str()), Some("M760 167C600 167 432 514 272 514"));
        // Posé sur un autre bloc, il va juste au-dessus ou juste au-dessous, au plus près ; la page repart de là, et la place
        // demandée reste gardée.
        let over = find(&place("fr", &at(4, -300, -20)?)?, 4)?;
        assert_eq!((over.x, over.y, over.offset.y(), over.kept.y()), (380, 40 + 146 + 24, 16, -20));
        let over = find(&place("fr", &at(4, -300, -130)?)?, 4)?;
        assert_eq!((over.y, over.offset.y(), over.kept.y()), (40, 40 - 24 - 38 - 194, -130));
        // Plusieurs blocs jetés au même endroit : aucun n'en cache un autre.
        for y in (-200..=200).step_by(40) {
            let heap: Offsets = [at(1, 640, y)?, at(2, 300, y / 2)?, at(4, 0, -y)?].into_iter().flatten().collect();
            let cards = place("fr", &heap)?.cards;
            for (n, a) in cards.iter().enumerate() {
                for b in cards.iter().skip(n + 1) {
                    let aside = a.x.abs_diff(b.x) >= WIDTH;
                    assert!(aside || a.y + a.height <= b.y || b.y + b.height <= a.y, "{y} : {a:?} {b:?}");
                }
            }
        }
        // Un bloc qui a seulement été poussé peut encore se ranger.
        assert!(place("fr", &at(4, 0, -40)?)?.moved());
        Ok(())
    }

    /// Un bloc de 40 posé près d'un bloc de 50, à 100 du haut : ce qui se touche ne se cache pas ; à égale distance, dessous.
    #[test]
    fn ac_p5_t7_moved_block_touches_without_hiding() -> R {
        let (one, two, wide) = (BlockId::new(1)?, BlockId::new(2)?, signed(WIDTH));
        let cards = [(one, (0, 0), 40), (two, (0, 100), 50)];
        for (x, y, top) in [
            (0, 150, 150),
            (0, 149, 174),
            (0, 60, 60),
            (0, 61, 36),
            (0, 104, 36),
            (0, 105, 174),
            (wide, 105, 105),
            (-wide, 105, 105),
            (wide - 1, 105, 174),
            (1 - wide, 105, 174),
        ] {
            let offsets = [(one, Offset::new(x, y).ok_or("loin")?)].into();
            assert_eq!(settle(&cards, &offsets), [(one, (x, top))].into(), "{x}, {y}");
        }
        Ok(())
    }
}
