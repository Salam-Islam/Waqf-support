//! Ce qui diffère entre deux versions du bot (P5-T5c, BOT §13), en mots. Pur. `domain::bot::graph::compare` dit quels
//! parcours et quels blocs ont changé ; chacun est alors décrit en entier des deux côtés, et seules les lignes différentes
//! restent : textes de chaque langue, réglages, et où mène chaque sortie. Deux valeurs se comparent par ce qu'elles sont
//! (numéro, adresse, texte écrit), jamais par le nom affiché ; un écart que rien ne décrit garde son titre et le dit.

use std::collections::BTreeSet;

use domain::bot::graph::risk::Shown;
use domain::bot::graph::{
    AnswerKind, Block, BlockId, BlockKind, Button, Channel, Filing, Flow, FlowId, FlowKind, Graph, GraphChange,
    PathPrefix, compare,
};
use domain::bot::{Piece, Texts};
use domain::{Locale, ResponseId};

use crate::bot_canvas::{Names, Reader, face};
use crate::help_article::direction;
use crate::i18n::Tr;
use crate::response_list::language_name;

/// Début du texte d'un bloc, qui le désigne.
const EXCERPT_CHARS: usize = 60;

/// Langue d'un texte du bot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Spoken {
    pub(crate) code: String,
    pub(crate) name: String,
    pub(crate) dir: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line {
    pub(crate) label: String,
    pub(crate) lang: Option<Spoken>,
    pub(crate) before: Option<String>,
    pub(crate) after: Option<String>,
}

/// Un parcours, un bloc, une réponse ou les langues servies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Change {
    pub(crate) of: Target,
    pub(crate) title: String,
    /// `bot-log-added`, `bot-log-removed` ou `bot-log-changed`.
    pub(crate) state: &'static str,
    pub(crate) lines: Vec<Line>,
    /// Phrase à montrer quand aucune ligne ne décrit l'écart.
    pub(crate) quiet: &'static str,
    /// « Annuler ce changement » : l'adresse du geste ; `None` : pas d'annulation ici.
    pub(crate) take: Option<String>,
    /// « Mettre en ligne seulement ce changement » : l'élément, comme l'adresse de sa page le dit.
    pub(crate) alone: Option<String>,
    /// Où le voir sur le dessin ([`show_drawn`]).
    pub(crate) see: Option<String>,
}

/// De quoi parle une ligne : la même des deux côtés, même si son libellé change (nom d'un bouton).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum About {
    Kind,
    Flow,
    Name,
    Seen,
    Rank,
    Asked,
    Held,
    Address,
    Image,
    Text(Locale),
    Fallback(Locale),
    Button(usize, Locale),
    Exit(usize),
    Languages,
    Official,
}

struct Fact {
    about: About,
    label: String,
    value: String,
    /// Ce que la valeur est vraiment : un bloc visé dont seul le texte change n'est pas un écart de plus, et deux choses de
    /// même nom restent deux choses.
    key: String,
    /// Dit à la place de `value` quand les deux côtés s'affichent pareil.
    exact: String,
}

impl Fact {
    fn new(about: About, label: String, value: String, key: String) -> Self {
        let exact = format!("{value} ({key})");
        Self { about, label, value, key, exact }
    }

    /// Une valeur affichée telle quelle.
    fn plain(about: About, label: String, value: String) -> Self {
        Self { about, label, key: value.clone(), exact: value.clone(), value }
    }
}

/// Les deux côtés d'un écart, que l'on puisse les distinguer à la lecture.
fn told(before: Fact, after: Fact) -> (String, String) {
    if before.value == after.value { (before.exact, after.exact) } else { (before.value, after.value) }
}

/// Entre guillemets ; l'arabe n'y met pas d'espaces.
pub(crate) fn quoted(tr: &Tr<'_>, text: &str) -> String {
    if tr.lang() == "ar" { format!("«{text}»") } else { format!("« {text} »") }
}

/// Séparateurs d'une liste et de deux phrases, dans la langue de l'écran.
pub(crate) fn separators(tr: &Tr<'_>) -> (&'static str, &'static str) {
    match tr.lang() {
        "ar" => ("، ", "؛ "),
        "fr" => (", ", " ; "),
        _ => (", ", "; "),
    }
}

fn spoken(tr: &Tr<'_>, about: About) -> Option<Spoken> {
    let (About::Text(locale) | About::Fallback(locale) | About::Button(_, locale)) = about else { return None };
    let code = locale.as_str().to_owned();
    Some(Spoken { name: language_name(tr, &code), dir: direction(&code), code })
}

/// Les lignes qui diffèrent. Un côté absent : ajouté ou retiré, sa sorte est déjà dans le titre.
fn change(tr: &Tr<'_>, of: Target, title: String, old: Option<Vec<Fact>>, new: Option<Vec<Fact>>) -> Change {
    let state = match (&old, &new) {
        (None, _) => "bot-log-added",
        (_, None) => "bot-log-removed",
        _ => "bot-log-changed",
    };
    let whole = old.is_some() && new.is_some();
    let (mut old, new) = (old.unwrap_or_default(), new.unwrap_or_default());
    let mut lines = Vec::new();
    for fact in new {
        let before = old.iter().position(|was| was.about == fact.about).map(|i| old.remove(i));
        let (about, label) = (fact.about, fact.label.clone());
        let (before, after) = match before {
            Some(was) if was.key == fact.key => continue,
            Some(was) => {
                let (before, after) = told(was, fact);
                (Some(before), after)
            }
            None => (None, fact.value),
        };
        lines.push((about, Line { label, lang: spoken(tr, about), before, after: Some(after) }));
    }
    lines.extend(old.into_iter().map(|Fact { about, label, value, .. }| {
        (about, Line { label, lang: spoken(tr, about), before: Some(value), after: None })
    }));
    let lines = lines.into_iter().filter(|(about, _)| whole || *about != About::Kind).map(|(_, line)| line);
    Change { of, title, state, lines: lines.collect(), quiet: "bot-log-other", take: None, alone: None, see: None }
}

fn each<T: AsRef<str>>(
    about: impl Fn(Locale) -> About,
    label: &str,
    texts: &Texts<T>,
    text: impl Fn(&T) -> String,
) -> Vec<Fact> {
    let fact = |(locale, said): &(Locale, T)| {
        let written = said.as_ref().to_owned();
        Fact { exact: written.clone(), key: written, ..Fact::plain(about(*locale), label.to_owned(), text(said)) }
    };
    texts.entries().iter().map(fact).collect()
}

/// Ce que désigne un bloc sans texte à lui, quel que soit le nom affiché.
fn identity(kind: &BlockKind) -> String {
    if let Some(id) = kind.response() {
        return id.as_uuid().to_string();
    }
    if let Some(id) = kind.called() {
        return id.get().to_string();
    }
    match kind {
        BlockKind::Article { article, .. } => article.as_uuid().to_string(),
        BlockKind::List { list, .. } => list.as_uuid().to_string(),
        BlockKind::Mark { set: Filing::Tag(tag), .. } => tag.as_uuid().to_string(),
        BlockKind::Mark { set: Filing::Product(product), .. } => product.as_str().to_owned(),
        BlockKind::Mark { set: Filing::Priority(priority), .. } => priority.as_str().to_owned(),
        BlockKind::SubEnd { exit } => exit.to_string(),
        _ => String::new(),
    }
}

/// Le rang d'aujourd'hui de chaque bouton d'avant. Un bouton ajouté ou retiré décale les suivants sans les changer : ceux
/// de même libellé se retrouvent d'abord (plus longue suite commune), les autres vont ensemble dans l'ordre. Un bouton
/// retiré prend un rang qu'aucun autre n'a.
fn became(old: &[Button], new: &[Button]) -> Vec<usize> {
    if old.len() == new.len() {
        return (0..old.len()).collect();
    }
    let same = |i: usize, j: usize| old.get(i).zip(new.get(j)).is_some_and(|(a, b)| a.label == b.label);
    // `best[i][j]` : combien se retrouvent à partir de `i` et `j` ; rien au-delà des bords.
    let mut best = vec![vec![0_usize; new.len()]; old.len()];
    let at = |best: &[Vec<usize>], i: usize, j: usize| best.get(i).and_then(|row| row.get(j)).copied().unwrap_or(0);
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            let found =
                if same(i, j) { at(&best, i + 1, j + 1) + 1 } else { at(&best, i + 1, j).max(at(&best, i, j + 1)) };
            if let Some(cell) = best.get_mut(i).and_then(|row| row.get_mut(j)) {
                *cell = found;
            }
        }
    }
    // Les retrouvés, dans l'ordre : un bouton d'avant est laissé de côté quand le passer ne fait perdre personne.
    let (mut kept, mut next) = (Vec::new(), 0);
    for i in 0..old.len() {
        let needed = at(&best, i, next) > at(&best, i + 1, next);
        if let Some(j) = (next..new.len()).find(|j| same(i, *j)).filter(|j| *j == next || needed) {
            kept.push((i, j));
            next = j + 1;
        }
    }
    let mut out: Vec<usize> = (0..old.len()).map(|i| new.len() + i).collect();
    let (mut from, mut into) = (0, 0);
    // La fin des deux listes ferme le dernier écart, comme un bouton retrouvé.
    for (i, j) in kept.into_iter().chain([(old.len(), new.len())]) {
        for (was, is) in (from..i).zip(into..j).chain([(i, j)]) {
            if let Some(rank) = out.get_mut(was) {
                *rank = is;
            }
        }
        (from, into) = (i + 1, j + 1);
    }
    out
}

/// Un côté de la comparaison.
struct Side<'a> {
    graph: &'a Graph,
    names: &'a Names,
    tr: &'a Tr<'a>,
}

impl Side<'_> {
    fn flow(&self, id: FlowId) -> Option<(usize, &Flow)> {
        self.graph.flows().iter().enumerate().find(|(_, flow)| flow.id == id)
    }

    fn block(&self, id: BlockId) -> Option<(&Flow, &Block)> {
        let blocks = self.graph.flows().iter().flat_map(|flow| flow.blocks.iter().map(move |block| (flow, block)));
        blocks.into_iter().find(|(_, block)| block.id == id)
    }

    fn reader<'r>(&'r self, flow: &'r Flow) -> Reader<'r> {
        Reader { graph: self.graph, flow, names: self.names, tr: self.tr }
    }

    fn held(&self, flow: &Flow, kind: &BlockKind) -> String {
        let parts = self.reader(flow).body(kind).unwrap_or_default();
        parts.into_iter().map(|part| part.text).collect()
    }

    /// Sorte du bloc et début de ce qu'il dit.
    fn title(&self, flow: &Flow, kind: &BlockKind) -> String {
        let sort = self.tr.msg(face(kind).1);
        let said = self.held(flow, kind).replace('\n', " ");
        match said.char_indices().nth(EXCERPT_CHARS) {
            _ if said.is_empty() => sort,
            Some((end, _)) => {
                format!("{sort} {}", quoted(self.tr, &format!("{}…", said.get(..end).unwrap_or_default())))
            }
            None => format!("{sort} {}", quoted(self.tr, &said)),
        }
    }

    fn block_title(&self, id: BlockId) -> Option<String> {
        self.block(id).map(|(flow, block)| self.title(flow, &block.kind))
    }

    fn fact(&self, about: About, label: &str, value: String) -> Fact {
        Fact::plain(about, self.tr.msg(label), value)
    }

    fn keyed(&self, about: About, label: &str, value: String, key: String) -> Fact {
        Fact::new(about, self.tr.msg(label), value, key)
    }

    /// `other` : l'autre côté, quand `self` est celui d'avant. Un bouton y garde le rang de celui qu'il est devenu.
    fn block_facts(&self, id: BlockId, other: Option<&Side<'_>>) -> Option<Vec<Fact>> {
        let (flow, block) = self.block(id)?;
        let (kind, reader, tr) = (&block.kind, self.reader(flow), self.tr);
        let mut facts = vec![
            self.fact(About::Kind, "bot-log-kind", tr.msg(face(kind).1)),
            self.keyed(About::Flow, "bot-log-flow", flow.name.as_str().to_owned(), flow.id.get().to_string()),
        ];
        if let BlockKind::Question { name, answer, fallback, .. } = kind {
            let asked = match answer {
                AnswerKind::ShortText => "bot-log-ask-short",
                AnswerKind::LongText => "bot-log-ask-long",
                AnswerKind::Number => "bot-log-ask-number",
                AnswerKind::Date => "bot-log-ask-date",
                AnswerKind::Email => "bot-log-ask-email",
                AnswerKind::Identifier => "bot-log-ask-identifier",
            };
            facts.push(self.fact(About::Name, "bot-log-name", name.as_str().to_owned()));
            facts.push(self.fact(About::Asked, "bot-log-asked", tr.msg(asked)));
            facts.extend(each(About::Fallback, &tr.msg("bot-log-fallback"), fallback, |t| t.as_str().to_owned()));
        }
        if let (BlockKind::List { .. }, Some(name)) = (kind, reader.name(block)) {
            facts.push(self.keyed(About::Held, "bot-log-list", name, identity(kind)));
        }
        let text = tr.msg("bot-log-text");
        if let Some(texts) = kind.text() {
            let piece = |piece| match piece {
                Piece::Text(text) => text,
                Piece::Answer(id) => format!("[{}]", reader.question(id)),
            };
            facts.extend(each(About::Text, &text, texts, |said| said.pieces().into_iter().map(piece).collect()));
        } else if let Some((texts, url)) = kind.outside() {
            facts.extend(each(About::Text, &text, texts, |t| t.as_str().to_owned()));
            facts.push(self.fact(About::Address, "bot-log-address", url));
        } else if let Some((image, texts)) = kind.picture() {
            facts.extend(each(About::Text, &text, texts, |t| t.as_str().to_owned()));
            facts.push(self.fact(About::Image, "bot-log-image", image.as_uuid().to_string()));
        } else {
            let held = self.held(flow, kind);
            facts.extend((!held.is_empty()).then(|| self.keyed(About::Held, "bot-log-held", held, identity(kind))));
        }
        let now = other.and_then(|side| side.block(id)).map(|(_, block)| block.kind.buttons()).unwrap_or_default();
        let became = became(kind.buttons(), now);
        let place = |rank: usize| became.get(rank).copied().unwrap_or(rank);
        for (rank, button) in kind.buttons().iter().enumerate() {
            let label = tr.with("bot-log-button", rank + 1);
            facts.extend(each(|l| About::Button(place(rank), l), &label, &button.label, |t| t.as_str().to_owned()));
        }
        let mut named = reader.exits(kind).into_iter();
        for (rank, target) in kind.exits().into_iter().enumerate() {
            let label = named.next().map_or_else(|| tr.msg("bot-log-next"), |exit| tr.with("bot-log-exit", exit));
            let value = target.and_then(|id| self.block_title(id)).unwrap_or_else(|| tr.msg("bot-log-nowhere"));
            let key = target.map_or_else(String::new, |id| id.get().to_string());
            facts.push(Fact::new(About::Exit(place(rank)), label, value, key));
        }
        Some(facts)
    }

    /// `other` : l'autre côté. Le rang compte parmi les parcours des deux côtés, comme pour `compare` : un parcours retiré
    /// devant ne déplace pas les suivants.
    fn flow_facts(&self, id: FlowId, other: Option<&Graph>) -> Option<Vec<Fact>> {
        let (rank, flow) = self.flow(id)?;
        let ahead = self.graph.flows().iter().take(rank);
        let names: Vec<String> = ahead.clone().map(|flow| quoted(self.tr, flow.name.as_str())).collect();
        let shared = |id: FlowId| other.is_none_or(|graph| graph.flows().iter().any(|flow| flow.id == id));
        let common = ahead.filter(|flow| shared(flow.id)).count();
        let place = self.keyed(About::Rank, "bot-log-rank", (rank + 1).to_string(), common.to_string());
        let after = self.tr.with("bot-log-rank-after", names.join(separators(self.tr).0));
        Some(vec![
            self.fact(About::Name, "bot-log-name", flow.name.as_str().to_owned()),
            self.keyed(About::Seen, "bot-log-seen", seen(self.tr, &flow.kind), format!("{:?}", flow.kind)),
            Fact { exact: format!("{} ({after})", rank + 1), ..place },
        ])
    }
}

/// Début de chemin isolé : dans une phrase arabe, ses « / » restent à leur place.
pub(crate) fn address(page: &PathPrefix) -> String {
    format!("\u{2066}{}\u{2069}", page.as_str())
}

/// Qui voit le parcours.
pub(crate) fn seen(tr: &Tr<'_>, kind: &FlowKind) -> String {
    let (comma, stop) = separators(tr);
    let trigger = match kind {
        FlowKind::Default => return tr.msg("bot-log-seen-default"),
        FlowKind::Sub { exits } => {
            let exits: Vec<String> = exits.iter().map(|exit| quoted(tr, exit.as_str())).collect();
            return tr.with("bot-log-seen-sub", exits.join(comma));
        }
        FlowKind::Main(trigger) => trigger,
    };
    let channel = |channel: &Channel| match channel {
        Channel::Site => tr.msg("bot-log-site"),
        Channel::App => tr.msg("bot-log-app"),
    };
    let lists = [
        ("bot-log-seen-channels", trigger.channels.iter().map(channel).collect::<Vec<_>>()),
        ("bot-log-seen-pages", trigger.paths.iter().map(address).collect()),
        ("bot-log-seen-languages", trigger.locales.iter().map(|l| language_name(tr, l.as_str())).collect()),
    ];
    let said = lists.into_iter().filter(|(_, list)| !list.is_empty());
    let said: Vec<String> = said.map(|(key, list)| tr.with(key, list.join(comma))).collect();
    if said.is_empty() { tr.msg("bot-log-seen-all") } else { said.join(stop) }
}

/// Parcours et blocs touchés, une fois chacun, dans l'ordre de la comparaison. Un parcours ajouté ou retiré touche tous
/// ses blocs.
fn touched(before: Option<&Graph>, after: &Graph) -> Vec<Target> {
    let whole = |graph: Option<&Graph>, id: FlowId| {
        let flow = graph.and_then(|graph| graph.flows().iter().find(|flow| flow.id == id));
        let blocks = flow.into_iter().flat_map(|flow| &flow.blocks).map(|block| Target::Block(block.id));
        [Target::Flow(id)].into_iter().chain(blocks).collect::<Vec<_>>()
    };
    let found = match before {
        None => after.flows().iter().flat_map(|flow| whole(Some(after), flow.id)).collect(),
        Some(old) => compare(old, after)
            .into_iter()
            .flat_map(|change| match change {
                GraphChange::FlowAdded(id) => whole(Some(after), id),
                GraphChange::FlowRemoved(id) => whole(before, id),
                GraphChange::FlowMoved(id)
                | GraphChange::FlowName(id)
                | GraphChange::FlowKind(id)
                | GraphChange::BlockOrder(id) => vec![Target::Flow(id)],
                GraphChange::BlockAdded(id)
                | GraphChange::BlockRemoved(id)
                | GraphChange::Kind(id)
                | GraphChange::Links(id)
                | GraphChange::Text { block: id, .. } => vec![Target::Block(id)],
            })
            .collect::<Vec<_>>(),
    };
    let mut seen = BTreeSet::new();
    found.into_iter().filter(|target| seen.insert(*target)).collect()
}

/// Où chaque changement se voit sur le dessin (P5-T12c) : son bloc dans `after`, sinon « Avant », où ce qui est retiré se montre encore.
/// `base` : la page du dessin et ce qu'elle compare.
pub(crate) fn show_drawn(changes: &mut [Change], base: &str, before: Option<&Graph>, after: &Graph) {
    let place = |graph: &Graph, of: Target| {
        let shows = |block: &Block| match of {
            Target::Block(id) => block.id == id,
            Target::Response(id) => block.kind.response() == Some(id),
            Target::Languages | Target::Flow(_) => false,
        };
        graph.flows().iter().find_map(|flow| {
            let here = format!("flow={}", flow.id.get());
            if of == Target::Flow(flow.id) {
                return Some(here);
            }
            flow.blocks.iter().find(|block| shows(block)).map(|block| format!("{here}#ouvrir-{}", block.id.get()))
        })
    };
    for change in changes {
        let now = place(after, change.of).map(|at| format!("{base}&{at}"));
        let was = || Some(format!("{base}&side=before&{}", place(before?, change.of)?));
        change.see = now.or_else(was);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Target {
    Languages,
    Flow(FlowId),
    Block(BlockId),
    Response(ResponseId),
}

/// Ce qui change de `before` à `after` ; sans `before`, tout ce que `after` contient.
pub(crate) fn changes(before: Option<Shown<'_>>, after: Shown<'_>, names: &Names, tr: &Tr<'_>) -> Vec<Change> {
    let side = |graph| Side { graph, names, tr };
    let (old, new) = (before.map(|content| side(content.graph)), side(after.graph));
    let mut out = Vec::new();
    let served = |content: Shown<'_>| {
        let names: Vec<String> = content.languages.iter().map(|l| language_name(tr, l.as_str())).collect();
        vec![new.fact(About::Languages, "bot-log-languages", names.join(separators(tr).0))]
    };
    // L'ordre ne change rien pour les visiteurs : une version les garde triées, la relecture dans celui de la page.
    let set = |content: Shown<'_>| content.languages.iter().copied().collect::<BTreeSet<Locale>>();
    if before.is_none_or(|old| set(old) != set(after)) {
        out.push(change(tr, Target::Languages, tr.msg("bot-log-languages"), before.map(served), Some(served(after))));
    }
    for target in touched(before.map(|content| content.graph), after.graph) {
        let (title, was, is) = match target {
            Target::Flow(id) => {
                let name = |side: &Side<'_>| side.flow(id).map(|(_, flow)| flow.name.as_str().to_owned());
                let title = name(&new).or_else(|| old.as_ref().and_then(name)).unwrap_or_default();
                let was = old.as_ref().and_then(|side| side.flow_facts(id, Some(after.graph)));
                (tr.with("bot-log-flow-title", title), was, new.flow_facts(id, before.map(|content| content.graph)))
            }
            // `touched` ne rend que des parcours et des blocs.
            Target::Languages | Target::Response(_) => continue,
            Target::Block(id) => {
                let title = new.block_title(id).or_else(|| old.as_ref().and_then(|side| side.block_title(id)));
                (
                    title.unwrap_or_default(),
                    old.as_ref().and_then(|side| side.block_facts(id, Some(&new))),
                    new.block_facts(id, None),
                )
            }
        };
        let found = change(tr, target, title, was, is);
        // Un nom, un public ou un rang changé a sa ligne : sans aucune, seul l'ordre des blocs diffère, que nul ne voit.
        let quiet = if matches!(target, Target::Flow(_)) { "bot-log-order" } else { found.quiet };
        out.push(Change { quiet, ..found });
    }
    let ids: BTreeSet<_> =
        before.into_iter().chain([after]).flat_map(|c| c.responses.iter().map(|(id, _)| *id)).collect();
    for id in ids {
        let facts = |content: Shown<'_>| {
            let (_, texts) = content.responses.iter().find(|(known, _)| *known == id)?;
            let text = |(locale, text): &(Locale, String)| {
                Fact::plain(About::Text(*locale), tr.msg("bot-log-text"), text.clone())
            };
            let official = content.official.contains(&id);
            let official = official.then(|| new.fact(About::Official, "bot-log-official", tr.msg("bot-log-yes")));
            Some(texts.iter().map(text).chain(official).collect::<Vec<_>>())
        };
        let title = names.responses.get(&id).cloned().unwrap_or_else(|| tr.msg("canvas-lost"));
        let found = change(
            tr,
            Target::Response(id),
            tr.with("bot-log-response-title", title),
            before.and_then(facts),
            facts(after),
        );
        out.extend((!found.lines.is_empty()).then_some(found));
    }
    out
}

#[cfg(test)]
mod tests {
    use domain::{Locale, ResponseId};
    use store::bot_history::Content;
    use store::bot_review::ContentDigest;

    use super::{Button, Change, became, changes};
    use crate::bot_canvas::Names;

    type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const ANSWER: &str = "0190a8f0-0000-7000-8000-00000000000a";

    fn content(flows: &str, responses: &str) -> R<Content> {
        let file = format!(r#"{{"format":3,"flows":[{flows}],"responses":[{responses}]}}"#);
        let (graph, raw, official) = kb::bot_format::read_graph_for_compare(file.as_bytes())?;
        let mut responses = Vec::new();
        for (id, texts) in raw {
            let texts = texts.into_iter().map(|(l, t)| Ok((Locale::parse(&l)?, t))).collect::<R<Vec<_>>>()?;
            responses.push((id, texts));
        }
        let digest = ContentDigest::parse_hex(&"00".repeat(32))?;
        Ok(Content { digest, languages: vec![Locale::parse("fr")?], graph, responses, official })
    }

    fn said(before: &Content, after: &Content) -> R<Vec<Change>> {
        let i18n = crate::i18n::I18n::load()?;
        let mut names = Names::default();
        names.responses.insert(ResponseId::parse(ANSWER)?, "Retrouver son accès".to_owned());
        Ok(changes(Some(before.shown()), after.shown(), &names, &i18n.of_address("fr")))
    }

    /// Une ligne par écart : « titre / état / libellé : avant > après ».
    fn flat(changes: &[Change]) -> Vec<String> {
        let side = |text: &Option<String>| text.clone().unwrap_or_else(|| "-".to_owned());
        let mut out = Vec::new();
        for change in changes {
            let head = format!("{} / {}", change.title, change.state);
            if change.lines.is_empty() {
                out.push(head.clone());
            }
            for line in &change.lines {
                let lang = line.lang.as_ref().map(|lang| format!(" ({})", lang.code)).unwrap_or_default();
                out.push(format!("{head} / {}{lang} : {} > {}", line.label, side(&line.before), side(&line.after)));
            }
        }
        out
    }

    fn flow(id: u32, name: &str, kind: &str, blocks: &str) -> String {
        format!(r#"{{"id":{id},"name":"{name}",{kind},"blocks":[{blocks}]}}"#)
    }

    const DEFAULT: &str = r#""kind":"default""#;

    #[test]
    fn ac_p5_t5_changes_of_articles() -> R {
        const KNOWN: &str = "0193b5f0-0000-7000-8000-0000000000a1";
        let with = |article: &str| {
            let blocks = format!(
                r#"{{"id":1,"type":"start","next":2}},{{"id":2,"type":"article","article":"{article}","next":3}},{{"id":3,"type":"team"}}"#
            );
            content(&flow(1, "Un", DEFAULT, &blocks), "")
        };
        let i18n = crate::i18n::I18n::load()?;
        let mut names = Names::default();
        names.articles.insert(domain::ArticleId::parse(KNOWN)?, "Créer un compte".to_owned());
        let (before, after) = (with("0193b5f0-0000-7000-8000-0000000000a2")?, with(KNOWN)?);
        let found = flat(&changes(Some(before.shown()), after.shown(), &names, &i18n.of_address("fr")));
        assert_eq!(found, ["Article « Créer un compte » / bot-log-changed / Contenu : Introuvable > Créer un compte"]);
        Ok(())
    }

    /// Un bouton par lettre : où va chacun quand on en ajoute, retire, récrit ou déplace. Un rang au-delà de la nouvelle
    /// liste veut dire « retiré ».
    #[test]
    fn ac_p5_t18_each_button_is_found_again() -> R {
        let buttons = |letters: &str| -> R<Vec<Button>> {
            // Un bloc d'une autre sorte n'a pas de bouton.
            if letters.is_empty() {
                return Ok(Vec::new());
            }
            let button = |letter: char| format!(r#"{{"label":{{"fr":"{letter}"}},"next":3}}"#);
            let list = letters.chars().map(button).collect::<Vec<_>>().join(",");
            let blocks = format!(
                r#"{{"id":1,"type":"start","next":2}},{{"id":2,"type":"buttons","text":{{"fr":"Quoi ?"}},"buttons":[{list}]}},{{"id":3,"type":"team"}}"#
            );
            let graph = content(&flow(1, "Un", DEFAULT, &blocks), "")?.graph;
            let block = graph.flows().iter().flat_map(|flow| &flow.blocks).find(|block| block.id.get() == 2);
            Ok(block.ok_or("bloc")?.kind.buttons().to_vec())
        };
        for (old, new, wanted) in [
            ("ab", "xy", vec![0, 1]),
            ("ab", "xab", vec![1, 2]),
            ("ab", "axb", vec![0, 2]),
            ("ab", "", vec![0, 1]),
            ("abc", "bc", vec![2, 0, 1]),
            ("abc", "ac", vec![0, 3, 1]),
            ("abc", "xy", vec![0, 1, 4]),
            ("aqb", "azwb", vec![0, 1, 3]),
            ("abcz", "acy", vec![0, 4, 1, 2]),
            // Deux du même nom : le premier reste le premier.
            ("aab", "ab", vec![0, 3, 1]),
            // Déplacé : on garde ce qui en retrouve le plus.
            ("ab", "bax", vec![3, 0]),
            ("abc", "cxab", vec![2, 3, 6]),
            ("ab", "baa", vec![3, 0]),
            ("axb", "bayz", vec![4, 5, 0]),
            ("aa", "bac", vec![0, 1]),
        ] {
            assert_eq!(became(&buttons(old)?, &buttons(new)?), wanted, "{old} > {new}");
        }
        Ok(())
    }

    /// Deux listes de même nom restent deux listes, et le bloc dit laquelle il remplit.
    #[test]
    fn ac_p5_t16_history_names_the_list() -> R {
        const KNOWN: &str = "0193b5f0-0000-7000-8000-0000000000b1";
        let with = |list: &str| {
            let blocks = format!(
                r#"{{"id":1,"type":"start","next":2}},{{"id":2,"type":"list","list":"{list}","text":{{"fr":"Merci."}}}}"#
            );
            content(&flow(1, "Un", DEFAULT, &blocks), "")
        };
        let i18n = crate::i18n::I18n::load()?;
        let mut names = Names::default();
        names.lists.insert(domain::BotListId::parse(KNOWN)?, "Idées".to_owned());
        let (before, after) = (with("0193b5f0-0000-7000-8000-0000000000b2")?, with(KNOWN)?);
        let found = flat(&changes(Some(before.shown()), after.shown(), &names, &i18n.of_address("fr")));
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found.iter().all(|line| line.ends_with("Liste : Introuvable > Idées")), "{found:?}");
        names.lists.insert(domain::BotListId::parse("0193b5f0-0000-7000-8000-0000000000b2")?, "Idées".to_owned());
        let same = flat(&changes(Some(before.shown()), after.shown(), &names, &i18n.of_address("fr")));
        let [line] = same.as_slice() else { return Err(format!("{same:?}").into()) };
        let (old, new) = line.split_once("Liste : ").and_then(|(_, said)| said.split_once(" > ")).ok_or("écart")?;
        assert!(old != new && old.contains("Idées") && new.contains("Idées"), "{line}");
        Ok(())
    }

    /// Un bouton retiré ou ajouté au milieu ne fait pas croire que les suivants ont changé.
    #[test]
    fn ac_p5_t18_removed_button_leaves_the_others_alone() -> R {
        let with = |buttons: &[&str]| {
            let buttons = buttons.iter().map(|said| format!(r#"{{"label":{{"fr":"{said}"}},"next":3}}"#));
            let blocks = format!(
                r#"{{"id":1,"type":"start","next":2}},{{"id":2,"type":"buttons","text":{{"fr":"Quoi ?"}},"buttons":[{}]}},{{"id":3,"type":"team"}}"#,
                buttons.collect::<Vec<_>>().join(",")
            );
            content(&flow(1, "Un", DEFAULT, &blocks), "")
        };
        let lines = |before: &[&str], after: &[&str]| -> R<Vec<String>> {
            let found = flat(&said(&with(before)?, &with(after)?)?);
            Ok(found.iter().filter_map(|line| line.rsplit_once(" / ").map(|(_, said)| said.to_owned())).collect())
        };
        let team = "Écrire à l’équipe";
        let (all, less) = (["Compte", "Horaires", "Son", "Autre"], ["Compte", "Horaires", "Autre"]);
        assert_eq!(lines(&all, &less)?, ["Bouton 3 (fr) : Son > -".to_owned(), format!("« Son » mène à : {team} > -")]);
        assert_eq!(lines(&less, &all)?, ["Bouton 3 (fr) : - > Son".to_owned(), format!("« Son » mène à : - > {team}")]);
        // Un retiré, un autre réécrit : chacun sa ligne.
        assert_eq!(
            lines(&all, &["Compte", "Heures", "Autre"])?,
            [
                "Bouton 2 (fr) : Horaires > Heures".to_owned(),
                "Bouton 3 (fr) : Son > -".to_owned(),
                format!("« Son » mène à : {team} > -"),
            ]
        );
        Ok(())
    }

    #[test]
    fn ac_p5_t5_changes_of_flows() -> R {
        let end =
            |start: u32| format!(r#"{{"id":{start},"type":"start","next":{0}}},{{"id":{0},"type":"team"}}"#, start + 1);
        let main = |trigger: &str| format!(r#""kind":"main","trigger":{trigger}"#);
        let site = main(r#"{"channels":["site"],"paths":["/aide"],"locales":["ar"]}"#);
        let all = main(r#"{"channels":[],"paths":[],"locales":[]}"#);
        let before = [flow(1, "Un", &site, &end(1)), flow(2, "Deux", &all, &end(3)), flow(3, "Fin", DEFAULT, &end(5))];
        let after = [
            flow(2, "Deux", &main(r#"{"channels":["app"],"paths":[],"locales":[]}"#), &end(3)),
            flow(1, "Premier", &site, &end(1)),
            flow(4, "Fin", DEFAULT, &end(7)),
            flow(
                5,
                "Outil",
                r#""kind":"sub","exits":["Réglé","Non"]"#,
                r#"{"id":9,"type":"start","next":10},{"id":10,"type":"sub_end","exit":1}"#,
            ),
        ];
        let found = said(&content(&before.join(","), "")?, &content(&after.join(","), "")?)?;
        assert_eq!(
            flat(&found),
            [
                "Parcours « Deux » / bot-log-changed / Qui le voit : Tous les visiteurs > Depuis : l’application",
                "Parcours « Deux » / bot-log-changed / Rang dans la liste : 2 > 1",
                "Parcours « Premier » / bot-log-changed / Nom : Un > Premier",
                "Parcours « Premier » / bot-log-changed / Rang dans la liste : 1 > 2",
                "Parcours « Fin » / bot-log-added / Nom : - > Fin",
                "Parcours « Fin » / bot-log-added / Qui le voit : - > Tous les autres visiteurs",
                "Parcours « Fin » / bot-log-added / Rang dans la liste : - > 3",
                "Début / bot-log-added / Parcours : - > Fin",
                "Début / bot-log-added / Suite : - > Écrire à l’équipe",
                "Écrire à l’équipe / bot-log-added / Parcours : - > Fin",
                "Parcours « Outil » / bot-log-added / Nom : - > Outil",
                "Parcours « Outil » / bot-log-added / Qui le voit : - > Seulement depuis un autre parcours ; sorties : « Réglé », « Non »",
                "Parcours « Outil » / bot-log-added / Rang dans la liste : - > 4",
                "Début / bot-log-added / Parcours : - > Outil",
                "Début / bot-log-added / Suite : - > Fin du sous-parcours « Non »",
                "Fin du sous-parcours « Non » / bot-log-added / Parcours : - > Outil",
                "Fin du sous-parcours « Non » / bot-log-added / Contenu : - > Non",
                "Parcours « Fin » / bot-log-removed / Nom : Fin > -",
                "Parcours « Fin » / bot-log-removed / Qui le voit : Tous les autres visiteurs > -",
                "Parcours « Fin » / bot-log-removed / Rang dans la liste : 3 > -",
                "Début / bot-log-removed / Parcours : Fin > -",
                "Début / bot-log-removed / Suite : Écrire à l’équipe > -",
                "Écrire à l’équipe / bot-log-removed / Parcours : Fin > -",
            ]
        );
        let i18n = crate::i18n::I18n::load()?;
        let tr = i18n.of_address("fr");
        let first = content(&before.join(","), "")?;
        let kind = &first.graph.flows().first().ok_or("parcours")?.kind;
        assert_eq!(super::seen(&tr, kind), "Depuis : le site ; Pages : \u{2066}/aide\u{2069} ; Langues : Arabe");
        Ok(())
    }

    /// Chaque réglage d'un bloc se voit : question, adresse, image, sorte, et l'ordre seul.
    #[test]
    fn ac_p5_t5_changes_of_blocks() -> R {
        let of = |blocks: &str| content(&flow(1, "Accueil", DEFAULT, blocks), "");
        let long = "a".repeat(61);
        let before = of(&format!(
            r#"{{"id":1,"type":"start","next":2}},
            {{"id":2,"type":"question","name":"Jour","answer":"short_text","text":{{"fr":"Quel jour ?"}},"fallback":{{"fr":"ce jour"}},"received":3,"skipped":4}},
            {{"id":3,"type":"message","text":{{"fr":"Merci {{{{2}}}}, {long}."}},"next":4}},
            {{"id":4,"type":"link","text":{{"fr":"Voir"}},"url":"https://aide.example.org/a","next":5}},
            {{"id":5,"type":"image","text":{{"fr":"Écran"}},"image":"0190a8f0-0000-7000-8000-0000000000d1","next":6}},
            {{"id":6,"type":"message","text":{{"fr":"Fin"}},"next":7}},
            {{"id":7,"type":"team"}}"#
        ))?;
        let after = of(&format!(
            r#"{{"id":1,"type":"start","next":2}},
            {{"id":2,"type":"question","name":"Date","answer":"date","text":{{"fr":"Quel jour ?"}},"fallback":{{"fr":"ce jour-là"}},"received":3}},
            {{"id":3,"type":"message","text":{{"fr":"Merci {{{{2}}}}, {long}."}},"next":4}},
            {{"id":4,"type":"link","text":{{"fr":"Voir"}},"url":"https://aide.example.org/b","next":5}},
            {{"id":5,"type":"image","text":{{"fr":"Écran"}},"image":"0190a8f0-0000-7000-8000-0000000000d2","next":6}},
            {{"id":6,"type":"team"}},
            {{"id":7,"type":"team"}}"#
        ))?;
        assert_eq!(
            flat(&said(&before, &after)?),
            [
                "Question « Quel jour ? » / bot-log-changed / Nom : Jour > Date",
                "Question « Quel jour ? » / bot-log-changed / Réponse attendue : Texte court > Date",
                "Question « Quel jour ? » / bot-log-changed / Mot de remplacement (fr) : ce jour > ce jour-là",
                "Question « Quel jour ? » / bot-log-changed / « Passé » mène à : Lien « Voir » > -",
                "Lien « Voir » / bot-log-changed / Adresse : https://aide.example.org/a > https://aide.example.org/b",
                "Image « Écran » / bot-log-changed / Numéro de l’image : 0190a8f0-0000-7000-8000-0000000000d1 > 0190a8f0-0000-7000-8000-0000000000d2",
                "Écrire à l’équipe / bot-log-changed / Sorte de bloc : Message > Écrire à l’équipe",
                "Écrire à l’équipe / bot-log-changed / Texte (fr) : Fin > -",
                "Écrire à l’équipe / bot-log-changed / Suite : Écrire à l’équipe > -",
            ]
        );
        // Une réponse citée se lit par son nom ; un long texte est coupé dans le titre, jamais dans la ligne.
        let gone = of(r#"{"id":1,"type":"start","next":7},{"id":7,"type":"team"}"#)?;
        let removed = flat(&said(&before, &gone)?);
        let cut = format!("Message « Merci Jour, {}… »", "a".repeat(48));
        assert!(
            removed.contains(&format!("{cut} / bot-log-removed / Texte (fr) : Merci [Jour], {long}. > -")),
            "{removed:?}"
        );

        let order = |a: u32, b: u32| {
            of(&format!(r#"{{"id":1,"type":"start","next":2}},{{"id":{a},"type":"team"}},{{"id":{b},"type":"team"}}"#))
        };
        let ordered = said(&order(2, 3)?, &order(3, 2)?)?;
        assert_eq!(flat(&ordered), ["Parcours « Accueil » / bot-log-changed"]);
        assert!(ordered.iter().all(|change| change.quiet == "bot-log-order"));
        assert!(said(&before, &before)?.is_empty());
        Ok(())
    }

    #[test]
    fn ac_p5_t5_changes_of_answers() -> R {
        let flows = flow(
            1,
            "Accueil",
            DEFAULT,
            &format!(r#"{{"id":1,"type":"start","next":2}},{{"id":2,"type":"answer","response":"{ANSWER}"}}"#),
        );
        let of = |official: bool, texts: &str| {
            content(&flows, &format!(r#"{{"id":"{ANSWER}","title":"T","official":{official},"texts":{texts}}}"#))
        };
        let before = of(false, r#"{"fr":"Ancien","en":"Same"}"#)?;
        let after = of(true, r#"{"fr":"Nouveau","en":"Same"}"#)?;
        let title = "Texte de la réponse « Retrouver son accès » / bot-log-changed";
        assert_eq!(
            flat(&said(&before, &after)?),
            [format!("{title} / Texte (fr) : Ancien > Nouveau"), format!("{title} / Procédure officielle : - > oui")]
        );
        Ok(())
    }

    /// Deux choses différentes qui s'affichent pareil : l'écart se voit quand même, et se distingue.
    #[test]
    fn ac_p5_t5_changes_behind_the_same_words() -> R {
        const ONE: &str = "0193b5f0-0000-7000-8000-0000000000a1";
        const TWO: &str = "0193b5f0-0000-7000-8000-0000000000a2";
        let of = |blocks: &str| content(&flow(1, "Accueil", DEFAULT, blocks), "");
        let start = |next: u32| {
            of(&format!(r#"{{"id":1,"type":"start","next":{next}}},{{"id":3,"type":"team"}},{{"id":7,"type":"team"}}"#))
        };
        assert_eq!(
            flat(&said(&start(3)?, &start(7)?)?),
            ["Début / bot-log-changed / Suite : Écrire à l’équipe (3) > Écrire à l’équipe (7)"]
        );
        let held = |block: &str| of(&format!(r#"{{"id":1,"type":"start","next":2}},{{"id":2,{block}}}"#));
        let article = |id: &str| held(&format!(r#""type":"article","article":"{id}","next":null"#));
        assert_eq!(
            flat(&said(&article(ONE)?, &article(TWO)?)?),
            [format!(
                "Article « Introuvable » / bot-log-changed / Contenu : Introuvable ({ONE}) > Introuvable ({TWO})"
            )]
        );
        let asks = |text: &str| {
            let question = r#"{"id":1,"type":"start","next":2},{"id":2,"type":"question","name":"Jour","answer":"date","text":{"fr":"Quand ?"},"fallback":{"fr":"ce jour"},"received":3,"skipped":3}"#;
            of(&format!(r#"{question},{{"id":3,"type":"message","text":{{"fr":"{text}"}},"next":null}}"#))
        };
        assert_eq!(
            flat(&said(&asks("Le [Jour]")?, &asks("Le {{2}}")?)?),
            ["Message « Le Jour » / bot-log-changed / Texte (fr) : Le [Jour] > Le {{2}}"]
        );
        Ok(())
    }

    /// Ce que désigne chaque sorte de bloc compte, pas son nom : rien n'est nommé ici.
    #[test]
    fn ac_p5_t5_changes_of_what_a_block_points_to() -> R {
        let sub = r#""kind":"sub","exits":["Oui","Non"]"#;
        let of = |block: &str, end: u32| {
            let tool = |id: u32, exit: u32| {
                let (start, stop) = (id * 10, id * 10 + 1);
                flow(
                    id,
                    "Outil",
                    sub,
                    &format!(
                        r#"{{"id":{start},"type":"start","next":{stop}}},{{"id":{stop},"type":"sub_end","exit":{exit}}}"#
                    ),
                )
            };
            let main =
                flow(1, "Accueil", DEFAULT, &format!(r#"{{"id":1,"type":"start","next":2}},{{"id":2,{block}}}"#));
            content(&[main, tool(2, end), tool(3, 0)].join(","), "")
        };
        let (a, b) = ("0193b5f0-0000-7000-8000-0000000000a1", "0193b5f0-0000-7000-8000-0000000000a2");
        let mark = |field: &str, value: &str| format!(r#""type":"mark","{field}":"{value}","next":null"#);
        let answer = |id: &str| format!(r#""type":"answer","response":"{id}""#);
        let call = |id: u32| format!(r#""type":"go_to","flow":{id},"exits":[null,null]"#);
        for (before, after, value) in [
            (mark("tag", a), mark("tag", b), format!("Étiquette : Introuvable ({a}) > Étiquette : Introuvable ({b})")),
            (
                mark("product", "un"),
                mark("product", "deux"),
                "Produit : Introuvable (un) > Produit : Introuvable (deux)".into(),
            ),
            (mark("priority", "low"), mark("priority", "high"), "Priorité : basse > Priorité : haute".into()),
            (answer(a), answer(b), format!("Introuvable ({a}) > Introuvable ({b})")),
            (call(2), call(3), "Outil (2) > Outil (3)".into()),
        ] {
            let found = flat(&said(&of(&before, 0)?, &of(&after, 0)?)?);
            assert_eq!(found.len(), 1, "{found:?}");
            assert!(found.iter().all(|line| line.ends_with(&format!("/ Contenu : {value}"))), "{found:?}");
        }
        let team = r#""type":"team""#;
        let found = flat(&said(&of(team, 0)?, &of(team, 1)?)?);
        assert!(found.iter().any(|line| line.ends_with("/ Contenu : Oui > Non")), "{found:?}");
        Ok(())
    }

    #[test]
    fn ac_p5_t5_changes_of_a_button() -> R {
        let of = |second: &str| {
            let buttons = format!(r#"{{"label":{{"fr":"Oui"}},"next":3}},{{"label":{{"fr":"{second}"}},"next":3}}"#);
            let blocks = format!(
                r#"{{"id":1,"type":"start","next":2}},{{"id":2,"type":"buttons","text":{{"fr":"Encore ?"}},"buttons":[{buttons}]}},{{"id":3,"type":"team"}}"#
            );
            content(&flow(1, "Accueil", DEFAULT, &blocks), "")
        };
        let found = flat(&said(&of("Non")?, &of("Plus tard")?)?);
        assert_eq!(found, ["Boutons « Encore ? » / bot-log-changed / Bouton 2 (fr) : Non > Plus tard"]);
        Ok(())
    }

    #[test]
    fn ac_p5_t5_changes_lists_in_each_language() -> R {
        let i18n = crate::i18n::I18n::load()?;
        let of = |lang: &str| super::separators(&i18n.of_address(lang));
        assert_eq!([of("fr"), of("en"), of("ar")], [(", ", " ; "), (", ", "; "), ("، ", "؛ ")]);
        Ok(())
    }

    /// Le rang d'un parcours décide de celui que voit le visiteur : son changement est dit, même au même numéro.
    #[test]
    fn ac_p5_t5_changes_of_flow_priority() -> R {
        let all = r#""kind":"main","trigger":{"channels":[],"paths":[],"locales":[]}"#;
        let of = |flows: &[(u32, &str)]| {
            let one = |(id, name): &(u32, &str)| {
                let kind = if *name == "Fin" { DEFAULT } else { all };
                flow(*id, name, kind, &format!(r#"{{"id":{id},"type":"start","next":null}}"#))
            };
            content(&flows.iter().map(one).collect::<Vec<_>>().join(","), "")
        };
        let before = of(&[(9, "X"), (1, "Un"), (2, "Deux"), (5, "Fin")])?;
        let moved = flat(&said(&before, &of(&[(2, "Deux"), (1, "Un"), (5, "Fin")])?)?);
        assert!(
            moved.contains(
                &"Parcours « Un » / bot-log-changed / Rang dans la liste : 2 (après « X ») > 2 (après « Deux »)"
                    .to_owned()
            ),
            "{moved:?}"
        );
        // Un parcours retiré devant ne déplace personne.
        let gone = flat(&said(&before, &of(&[(1, "Un"), (2, "Autre"), (5, "Fin")])?)?);
        assert!(gone.contains(&"Parcours « Autre » / bot-log-changed / Nom : Deux > Autre".to_owned()), "{gone:?}");
        assert!(!gone.iter().any(|line| line.contains("bot-log-changed / Rang")), "{gone:?}");
        Ok(())
    }

    /// Un parcours renommé ne déplace pas ses blocs ; entre deux parcours de même nom, le déplacement se voit.
    #[test]
    fn ac_p5_t5_changes_of_a_renamed_flow() -> R {
        let sub = r#""kind":"sub","exits":["Fin"]"#;
        let of = |name: &str, text: &str, here: bool| {
            let message = format!(r#",{{"id":3,"type":"message","text":{{"fr":"{text}"}},"next":null}}"#);
            let (one, two) = if here { (message.as_str(), "") } else { ("", message.as_str()) };
            let one = flow(1, name, DEFAULT, &format!(r#"{{"id":1,"type":"start","next":null}}{one}"#));
            let two = flow(2, "Un", sub, &format!(r#"{{"id":2,"type":"start","next":null}}{two}"#));
            content(&[one, two].join(","), "")
        };
        assert_eq!(
            flat(&said(&of("Un", "Avant", true)?, &of("Premier", "Après", true)?)?),
            [
                "Parcours « Premier » / bot-log-changed / Nom : Un > Premier",
                "Message « Après » / bot-log-changed / Texte (fr) : Avant > Après",
            ]
        );
        assert_eq!(
            flat(&said(&of("Un", "Avant", true)?, &of("Un", "Avant", false)?)?),
            ["Message « Avant » / bot-log-changed / Parcours : Un (1) > Un (2)"]
        );
        Ok(())
    }

    /// Un bloc passé dans un autre parcours, sinon identique : dit une fois, avec les deux parcours.
    #[test]
    fn ac_p5_t5_changes_of_a_block_moved_to_another_flow() -> R {
        let sub = r#""kind":"sub","exits":["Fin"]"#;
        let of =
            |one: &str, two: &str| content(&[flow(1, "Un", DEFAULT, one), flow(2, "Deux", sub, two)].join(","), "");
        let (start, other) = (r#"{"id":1,"type":"start","next":null}"#, r#"{"id":2,"type":"start","next":null}"#);
        let team = r#",{"id":3,"type":"team"}"#;
        let found = said(&of(&format!("{start}{team}"), other)?, &of(start, &format!("{other}{team}"))?)?;
        assert_eq!(flat(&found), ["Écrire à l’équipe / bot-log-changed / Parcours : Un > Deux"]);
        Ok(())
    }

    /// Une réponse réécrite mène au bloc qui la cite, pas à celui qui en cite une autre.
    #[test]
    fn ac_p5_t12_rewritten_answer_leads_to_its_block() -> R {
        const OTHER: &str = "0190a8f0-0000-7000-8000-00000000000b";
        let blocks = format!(
            r#"{{"id":1,"type":"start","next":2}},{{"id":2,"type":"buttons","text":{{"fr":"Quoi ?"}},"buttons":[{{"label":{{"fr":"Un"}},"next":3}},{{"label":{{"fr":"Deux"}},"next":4}}]}},{{"id":3,"type":"answer","response":"{OTHER}"}},{{"id":4,"type":"answer","response":"{ANSWER}"}}"#
        );
        let with = |text: &str| {
            let answer = |id: &str, text: &str| {
                format!(r#"{{"id":"{id}","title":"T","official":false,"texts":{{"fr":"{text}"}}}}"#)
            };
            content(&flow(1, "Un", DEFAULT, &blocks), &format!("{},{}", answer(ANSWER, text), answer(OTHER, "Pareil.")))
        };
        let (before, after) = (with("Avant.")?, with("Après.")?);
        let mut found = said(&before, &after)?;
        super::show_drawn(&mut found, "/bot?version=2", Some(&before.graph), &after.graph);
        let see: Vec<_> = found.iter().map(|change| change.see.as_deref()).collect();
        assert_eq!(see, [Some("/bot?version=2&flow=1#ouvrir-4")]);
        Ok(())
    }
}
