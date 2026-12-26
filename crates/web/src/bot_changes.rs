//! Ce qui diffère entre deux versions du bot (P5-T5c, BOT §13), en mots. Pur. `domain::bot::graph::compare` dit quels
//! parcours et quels blocs ont changé ; chacun est alors décrit en entier des deux côtés, et seules les lignes différentes
//! restent : textes de chaque langue, réglages, et où mène chaque sortie. Un écart que rien ne décrit garde son titre.

use std::collections::BTreeSet;

use domain::Locale;
use domain::bot::graph::{
    AnswerKind, Block, BlockId, BlockKind, Channel, Flow, FlowId, FlowKind, Graph, GraphChange, compare,
};
use domain::bot::{Piece, Texts};
use store::bot_history::Content;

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
    pub(crate) title: String,
    /// `bot-log-added`, `bot-log-removed` ou `bot-log-changed`.
    pub(crate) state: &'static str,
    pub(crate) lines: Vec<Line>,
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
    /// Bloc où mène une sortie : le même, dont seul le texte change, n'est pas un écart de plus.
    target: Option<BlockId>,
}

impl Fact {
    fn same(&self, other: &Self) -> bool {
        self.value == other.value || (self.target.is_some() && self.target == other.target)
    }
}

fn spoken(tr: &Tr<'_>, about: About) -> Option<Spoken> {
    let (About::Text(locale) | About::Fallback(locale) | About::Button(_, locale)) = about else { return None };
    let code = locale.as_str().to_owned();
    Some(Spoken { name: language_name(tr, &code), dir: direction(&code), code })
}

/// Les lignes qui diffèrent. Un côté absent : ajouté ou retiré, sa sorte est déjà dans le titre.
fn change(tr: &Tr<'_>, title: String, old: Option<Vec<Fact>>, new: Option<Vec<Fact>>) -> Change {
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
        if !before.as_ref().is_some_and(|was| was.same(&fact)) {
            let Fact { about, label, value, .. } = fact;
            let before = before.map(|was| was.value);
            lines.push((about, Line { label, lang: spoken(tr, about), before, after: Some(value) }));
        }
    }
    lines.extend(old.into_iter().map(|Fact { about, label, value, .. }| {
        (about, Line { label, lang: spoken(tr, about), before: Some(value), after: None })
    }));
    let lines = lines.into_iter().filter(|(about, _)| whole || *about != About::Kind).map(|(_, line)| line);
    Change { title, state, lines: lines.collect() }
}

fn each<T: AsRef<str>>(
    about: impl Fn(Locale) -> About,
    label: &str,
    texts: &Texts<T>,
    text: impl Fn(&T) -> String,
) -> Vec<Fact> {
    let fact = |(locale, said): &(Locale, T)| Fact {
        about: about(*locale),
        label: label.to_owned(),
        value: text(said),
        target: None,
    };
    texts.entries().iter().map(fact).collect()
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
            Some((end, _)) => format!("{sort} « {}… »", said.get(..end).unwrap_or_default()),
            None => format!("{sort} « {said} »"),
        }
    }

    fn block_title(&self, id: BlockId) -> Option<String> {
        self.block(id).map(|(flow, block)| self.title(flow, &block.kind))
    }

    fn fact(&self, about: About, label: &str, value: String) -> Fact {
        Fact { about, label: self.tr.msg(label), value, target: None }
    }

    fn block_facts(&self, id: BlockId) -> Option<Vec<Fact>> {
        let (flow, block) = self.block(id)?;
        let (kind, reader, tr) = (&block.kind, self.reader(flow), self.tr);
        let mut facts = vec![
            self.fact(About::Kind, "bot-log-kind", tr.msg(face(kind).1)),
            self.fact(About::Flow, "bot-log-flow", flow.name.as_str().to_owned()),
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
            facts.extend((!held.is_empty()).then(|| self.fact(About::Held, "bot-log-held", held)));
        }
        for (rank, button) in kind.buttons().iter().enumerate() {
            let label = tr.with("bot-log-button", rank + 1);
            facts.extend(each(|l| About::Button(rank, l), &label, &button.label, |t| t.as_str().to_owned()));
        }
        let mut named = reader.exits(kind).into_iter();
        for (rank, target) in kind.exits().into_iter().enumerate() {
            let label = named.next().map_or_else(|| tr.msg("bot-log-next"), |exit| tr.with("bot-log-exit", exit));
            let value = target.and_then(|id| self.block_title(id)).unwrap_or_else(|| tr.msg("bot-log-nowhere"));
            facts.push(Fact { about: About::Exit(rank), label, value, target });
        }
        Some(facts)
    }

    fn flow_facts(&self, id: FlowId) -> Option<Vec<Fact>> {
        let (rank, flow) = self.flow(id)?;
        Some(vec![
            self.fact(About::Name, "bot-log-name", flow.name.as_str().to_owned()),
            self.fact(About::Seen, "bot-log-seen", self.seen(&flow.kind)),
            self.fact(About::Rank, "bot-log-rank", (rank + 1).to_string()),
        ])
    }

    /// Qui voit le parcours.
    fn seen(&self, kind: &FlowKind) -> String {
        let trigger = match kind {
            FlowKind::Default => return self.tr.msg("bot-log-seen-default"),
            FlowKind::Sub { exits } => {
                let exits: Vec<&str> = exits.iter().map(|exit| exit.as_str()).collect();
                return self.tr.with("bot-log-seen-sub", exits.join(", "));
            }
            FlowKind::Main(trigger) => trigger,
        };
        let channel = |channel: &Channel| match channel {
            Channel::Site => self.tr.msg("bot-log-site"),
            Channel::App => self.tr.msg("bot-log-app"),
        };
        let lists = [
            ("bot-log-seen-channels", trigger.channels.iter().map(channel).collect::<Vec<_>>()),
            ("bot-log-seen-pages", trigger.paths.iter().map(|path| path.as_str().to_owned()).collect()),
            ("bot-log-seen-languages", trigger.locales.iter().map(|l| language_name(self.tr, l.as_str())).collect()),
        ];
        let said = lists.into_iter().filter(|(_, list)| !list.is_empty());
        let said: Vec<String> = said.map(|(key, list)| self.tr.with(key, list.join(", "))).collect();
        if said.is_empty() { self.tr.msg("bot-log-seen-all") } else { said.join(" ; ") }
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Target {
    Flow(FlowId),
    Block(BlockId),
}

/// Ce qui change de `before` à `after` ; sans `before`, tout ce que `after` contient.
pub(crate) fn changes(before: Option<&Content>, after: &Content, names: &Names, tr: &Tr<'_>) -> Vec<Change> {
    let side = |content| Side { graph: content, names, tr };
    let (old, new) = (before.map(|content| side(&content.graph)), side(&after.graph));
    let mut out = Vec::new();
    let served = |content: &Content| {
        let names: Vec<String> = content.languages.iter().map(|l| language_name(tr, l.as_str())).collect();
        vec![new.fact(About::Languages, "bot-log-languages", names.join(", "))]
    };
    if before.is_none_or(|old| old.languages != after.languages) {
        out.push(change(tr, tr.msg("bot-log-languages"), before.map(served), Some(served(after))));
    }
    for target in touched(before.map(|content| &content.graph), &after.graph) {
        let (title, was, is) = match target {
            Target::Flow(id) => {
                let name = |side: &Side<'_>| side.flow(id).map(|(_, flow)| flow.name.as_str().to_owned());
                let title = name(&new).or_else(|| old.as_ref().and_then(name)).unwrap_or_default();
                let was = old.as_ref().and_then(|side| side.flow_facts(id));
                (tr.with("bot-log-flow-title", title), was, new.flow_facts(id))
            }
            Target::Block(id) => {
                let title = new.block_title(id).or_else(|| old.as_ref().and_then(|side| side.block_title(id)));
                (title.unwrap_or_default(), old.as_ref().and_then(|side| side.block_facts(id)), new.block_facts(id))
            }
        };
        out.push(change(tr, title, was, is));
    }
    let ids: BTreeSet<_> =
        before.into_iter().chain([after]).flat_map(|c| c.responses.iter().map(|(id, _)| *id)).collect();
    for id in ids {
        let facts = |content: &Content| {
            let (_, texts) = content.responses.iter().find(|(known, _)| *known == id)?;
            let text = |(locale, text): &(Locale, String)| Fact {
                about: About::Text(*locale),
                label: tr.msg("bot-log-text"),
                value: text.clone(),
                target: None,
            };
            let official = content.official.contains(&id);
            let official = official.then(|| new.fact(About::Official, "bot-log-official", tr.msg("bot-log-yes")));
            Some(texts.iter().map(text).chain(official).collect::<Vec<_>>())
        };
        let title = names.responses.get(&id).cloned().unwrap_or_else(|| tr.msg("canvas-lost"));
        let found = change(tr, tr.with("bot-log-response-title", title), before.and_then(facts), facts(after));
        out.extend((!found.lines.is_empty()).then_some(found));
    }
    out
}

#[cfg(test)]
mod tests {
    use domain::{Locale, ResponseId};
    use store::bot_history::Content;
    use store::bot_review::ContentDigest;

    use super::{Change, changes};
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
        Ok(changes(Some(before), after, &names, &i18n.of_address("fr")))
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
        let found = flat(&changes(Some(&before), &after, &names, &i18n.of_address("fr")));
        assert_eq!(found, ["Article « Créer un compte » / bot-log-changed / Contenu : Introuvable > Créer un compte"]);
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
                "Parcours « Outil » / bot-log-added / Qui le voit : - > Seulement depuis un autre parcours ; sorties : Réglé, Non",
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
        let (names, tr) = (Names::default(), i18n.of_address("fr"));
        let first = content(&before.join(","), "")?;
        let seen = super::Side { graph: &first.graph, names: &names, tr: &tr };
        let kind = &first.graph.flows().first().ok_or("parcours")?.kind;
        assert_eq!(seen.seen(kind), "Depuis : le site ; Pages : /aide ; Langues : Arabe");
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
        assert_eq!(flat(&said(&order(2, 3)?, &order(3, 2)?)?), ["Parcours « Accueil » / bot-log-changed"]);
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
}
