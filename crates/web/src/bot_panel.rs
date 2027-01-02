//! Panneau d'un bloc (P5-T5a, BOT §17) : tout ce que l'équipe a écrit dans le bloc, dans chaque langue, où il mène et d'où
//! l'on y vient ; en champs pour qui modifie le bot (P5-T7a, `web::bot_fields`), en lecture pour les autres. Pur, comme `web::bot_canvas`, qui donne le nom et l'icône d'un bloc.

use std::collections::{BTreeMap, BTreeSet};

use domain::article_image::address;
use domain::bot::Texts;
use domain::bot::graph::{Block, BlockId, BlockKind, Channel, FlowId, FlowKind, Graph, Skip, is_subject};
use domain::richtext::{Inline, authored_line};
use domain::{Locale, ResponseId, limits};

use crate::bot_canvas::{Look, Part, Reader, named_exit};
use crate::bot_faults::{Faults, Told};
use crate::bot_fields::{ANSWERS, Field, Questions, SKIPS, content_seal, seal, value as field_value};
use crate::bot_gesture::{NOTE, targets};
use crate::bot_new::New;
use crate::response_list::language_name;

/// Un texte écrit par l'équipe ; sans langue : une valeur (adresse, étiquette, nom).
pub(crate) struct Said {
    pub(crate) lang: Option<Lang>,
    pub(crate) parts: Vec<Part>,
    /// Écrit par l'équipe : la recherche le lit ; faux pour un mot de l'écran (« Texte court », « Oui »).
    pub(crate) own: bool,
}

pub(crate) struct Lang {
    pub(crate) code: String,
    pub(crate) name: String,
    pub(crate) dir: &'static str,
}

/// Comment se remplit un champ.
pub(crate) enum Control {
    /// Une ligne, et sa longueur au plus.
    Line(usize),
    Lines,
    /// La note de l'équipe, dans sa langue à elle.
    Note,
    /// Une adresse web, toujours de gauche à droite.
    Address,
    /// Code et nom de chaque choix.
    Choice(Vec<(&'static str, String)>),
}

/// Un champ du panneau (`Field::code`), avec ce qu'il contient.
pub(crate) struct Input {
    pub(crate) code: String,
    pub(crate) lang: Option<Lang>,
    pub(crate) value: String,
    pub(crate) control: Control,
}

impl Input {
    /// Le texte que le bloc montre : son message, son libellé, ou la description de son image.
    pub(crate) fn is_told(&self) -> bool {
        self.code.starts_with("text-") || self.code.starts_with("label-")
    }
}

/// Parmi les langues d'un même texte, celle que le dessin montre (`bot_canvas::spoken`) : celle de l'écran, sinon le français, sinon une
/// langue écrite ; rien d'écrit : la première, à remplir.
pub(crate) fn shown(inputs: &[Input]) -> Option<&Input> {
    let written = |input: &&Input| !input.value.is_empty();
    let french = |input: &&Input| input.lang.as_ref().is_some_and(|lang| lang.code == "fr");
    let first = inputs.first();
    first
        .filter(written)
        .or_else(|| inputs.iter().filter(written).find(french))
        .or_else(|| inputs.iter().find(written))
        .or(first)
}

/// Ce que dit le bloc, sous un titre ; aucun texte : encore à écrire.
pub(crate) struct Fact {
    pub(crate) label: String,
    pub(crate) said: Vec<Said>,
    /// Les mêmes textes à modifier ; vide : ce fait se lit seulement.
    pub(crate) inputs: Vec<Input>,
    /// Réponses du visiteur que ce texte peut citer : leur nom, et ce qui s'écrit.
    pub(crate) cites: Vec<(String, String)>,
}

/// Un autre bloc du même parcours.
pub(crate) struct Go {
    pub(crate) id: u32,
    pub(crate) title: String,
    /// Ce qu'il dit, sans sa sorte : une liste étroite montrerait sinon « Boutons : » et rien d'autre.
    pub(crate) short: String,
}

/// Une sortie, son nom dans chaque langue (aucun pour une suite seule), et le bloc où elle mène.
pub(crate) struct Way {
    pub(crate) said: Vec<Said>,
    /// Le texte du bouton, à modifier.
    pub(crate) inputs: Vec<Input>,
    /// Rang de la sortie.
    pub(crate) rank: usize,
    /// Son nom, pour une sortie de sous-parcours : `bot_gesture` le compare.
    pub(crate) name: Option<String>,
    pub(crate) to: Option<Go>,
}

pub(crate) struct Sheet {
    pub(crate) id: u32,
    pub(crate) icon: &'static str,
    pub(crate) title: String,
    pub(crate) short: String,
    pub(crate) told: Told,
    pub(crate) facts: Vec<Fact>,
    /// Réponse de la bibliothèque et sous-parcours, à ouvrir ailleurs.
    pub(crate) response: Option<ResponseId>,
    pub(crate) called: Option<FlowId>,
    pub(crate) ways: Vec<Way>,
    pub(crate) from: Vec<Go>,
    pub(crate) starts: bool,
    /// Ses suites, telles que le serveur les relira pour retirer le bloc.
    pub(crate) next: String,
    /// Ce qu'il contient, tel que le serveur le relira pour le copier ; aucun pour le Début, ou pour qui lit seulement.
    pub(crate) seal: Option<String>,
    /// Ce que le bloc va chercher ailleurs, à remplacer : la sorte du bloc et le choix d'aujourd'hui.
    pub(crate) choice: Option<(&'static str, String)>,
    /// L'adresse de son image, pour qui peut la revoir avant la mise en ligne.
    pub(crate) picture: Option<String>,
    /// L'état de ses boutons, et s'il y a encore place pour un de plus, puis pour un de moins ; `None` : pas de boutons.
    pub(crate) buttons: Option<(String, bool, bool)>,
    /// La note de l'équipe : un champ pour qui modifie le bot, sinon à lire.
    pub(crate) note: Option<Fact>,
    /// Un visiteur y lit quelque chose : il se signale (P5-T5d).
    pub(crate) seen: bool,
    /// Il peut mener à l'équipe à la place (P5-T6).
    pub(crate) leaves: bool,
}

/// Le visiteur y lit-il quelque chose ? Les autres rangent, aiguillent ou ouvrent le formulaire, sans texte de l'équipe.
pub(crate) fn seen(kind: &BlockKind) -> bool {
    match kind {
        BlockKind::Message { .. }
        | BlockKind::Question { .. }
        | BlockKind::Buttons { .. }
        | BlockKind::Answer(_)
        | BlockKind::Link { .. }
        | BlockKind::Video { .. }
        | BlockKind::Image { .. }
        | BlockKind::Article { .. }
        | BlockKind::List { .. } => true,
        BlockKind::Start { .. }
        | BlockKind::Team
        | BlockKind::Mark { .. }
        | BlockKind::GoTo { .. }
        | BlockKind::SubEnd { .. } => false,
    }
}

/// Ce que sait le panneau de qui modifie le bot : les langues à écrire, et les réponses que l'on peut citer.
pub(crate) struct Edits<'a> {
    languages: &'a [Locale],
    questions: Questions,
    /// Questions posées avant chaque bloc.
    asked: BTreeMap<BlockId, BTreeSet<BlockId>>,
}

impl<'a> Edits<'a> {
    pub(crate) fn new(graph: &Graph, languages: &'a [Locale]) -> Self {
        Self { languages, questions: Questions::of(graph), asked: graph.asked_before() }
    }
}

fn value(text: String) -> Vec<Said> {
    vec![Said { lang: None, parts: vec![Part::plain(text)], own: false }]
}

fn wrote(text: String) -> Vec<Said> {
    vec![Said { lang: None, parts: vec![Part::plain(text)], own: true }]
}

/// Texte d'une réponse tel que le visiteur le lit : un lien montre son libellé, et le site où il mène.
fn written(text: &str) -> Vec<Part> {
    let mut parts: Vec<Part> = Vec::new();
    for (rank, line) in text.split('\n').enumerate() {
        if rank > 0 {
            parts.push(Part::plain("\n".to_owned()));
        }
        parts.extend(authored_line(line).into_iter().map(|piece| match piece {
            // Une adresse nue n'entre pas dans une réponse (`ResponseText`).
            Inline::Text(text) | Inline::Link(text) => Part::plain(text),
            Inline::Bold(text) => Part { text, look: Look::Bold },
            Inline::Named { label, url } => {
                let site = url.split('/').nth(2).unwrap_or_default().to_owned();
                Part { text: label, look: Look::Link { url, site } }
            }
        }));
    }
    parts
}

impl Reader<'_> {
    pub(crate) fn go(&self, block: &Block) -> Go {
        Go { id: block.id.get(), title: self.title(block), short: self.short(block) }
    }

    fn lang(&self, locale: &Locale) -> Lang {
        Lang {
            code: locale.as_str().to_owned(),
            name: language_name(self.tr, locale.as_str()),
            dir: if locale.is_rtl() { "rtl" } else { "ltr" },
        }
    }

    fn each<T: AsRef<str>>(&self, texts: &Texts<T>, parts: impl Fn(&T) -> Vec<Part>) -> Vec<Said> {
        let said = |(l, text): &(Locale, T)| Said { lang: Some(self.lang(l)), parts: parts(text), own: true };
        self.mine_first(texts.entries().iter().map(said).collect())
    }

    /// La langue de l'écran d'abord, les autres dans leur ordre.
    fn mine_first(&self, mut said: Vec<Said>) -> Vec<Said> {
        said.sort_by_key(|said| said.lang.as_ref().is_none_or(|lang| lang.code != self.tr.lang()));
        said
    }

    fn plain<T: AsRef<str>>(&self, texts: &Texts<T>) -> Vec<Said> {
        self.each(texts, |text| vec![Part::plain(text.as_ref().to_owned())])
    }

    /// Quand le parcours s'ouvre : chaque critère sur sa ligne.
    fn trigger(&self) -> Vec<Said> {
        let list = |key: &str, values: Vec<String>| {
            (!values.is_empty()).then(|| value(format!("{}{}{}", self.tr.msg(key), self.tr.colon(), values.join(", "))))
        };
        match &self.flow.kind {
            FlowKind::Default => value(self.tr.msg("panel-trigger-default")),
            FlowKind::Sub { .. } => value(self.tr.msg("panel-trigger-sub")),
            FlowKind::Main(trigger) => {
                let channel = |channel: &Channel| match channel {
                    Channel::Site => self.tr.msg("panel-channel-site"),
                    Channel::App => self.tr.msg("panel-channel-app"),
                };
                let all = [
                    list("panel-channels", trigger.channels.iter().map(channel).collect()),
                    list("panel-paths", trigger.paths.iter().map(crate::bot_changes::address).collect()),
                    list("panel-languages", trigger.locales.iter().map(|l| self.lang(l).name).collect()),
                ];
                let all: Vec<Said> = all.into_iter().flatten().flatten().collect();
                if all.is_empty() { value(self.tr.msg("panel-trigger-always")) } else { all }
            }
        }
    }

    fn input(&self, kind: &BlockKind, field: Field, edits: &Edits<'_>) -> Option<Input> {
        let names = |choices: &[(&'static str, &str)]| {
            Control::Choice(choices.iter().map(|(code, key)| (*code, self.tr.msg(key))).collect())
        };
        let (lang, control) = match field {
            Field::Text(l) => (Some(l), Control::Lines),
            Field::Label(l) if kind.picture().is_some() => (Some(l), Control::Lines),
            Field::Label(l) | Field::Button(_, l) | Field::Fallback(l) => {
                (Some(l), Control::Line(limits::BOT_LABEL_MAX_CHARS))
            }
            Field::Name => (None, Control::Line(limits::BOT_ANSWER_NAME_MAX_CHARS)),
            Field::Answer => (None, names(&ANSWERS.map(|(_, code, key)| (code, key)))),
            Field::Skip => (None, names(&SKIPS)),
            Field::Address => (None, Control::Address),
            // Choisi dans une fenêtre, jamais tapé.
            Field::Cited => return None,
        };
        let value = field_value(kind, field, &edits.questions)?;
        Some(Input { code: field.code(), lang: lang.map(|l| self.lang(&l)), value, control })
    }

    /// Un champ par langue : celle de l'écran, les autres langues servies, puis celles déjà écrites.
    fn inputs(&self, kind: &BlockKind, edits: Option<&Edits<'_>>, field: impl Fn(Locale) -> Field) -> Vec<Input> {
        let Some(edits) = edits else { return Vec::new() };
        let written = |l: &Locale| field_value(kind, field(*l), &edits.questions).is_some_and(|text| !text.is_empty());
        let mut languages = edits.languages.to_vec();
        languages.extend(self.locales(kind).into_iter().filter(|l| !edits.languages.contains(l) && written(l)));
        languages.sort_by_key(|l| l.as_str() != self.tr.lang());
        languages.into_iter().filter_map(|l| self.input(kind, field(l), edits)).collect()
    }

    /// Toutes les langues écrites quelque part dans le bloc.
    fn locales(&self, kind: &BlockKind) -> BTreeSet<Locale> {
        fn of<T: AsRef<str>>(texts: &Texts<T>) -> impl Iterator<Item = Locale> {
            texts.entries().iter().map(|(l, _)| *l)
        }
        let mut found: BTreeSet<Locale> = kind.text().into_iter().flat_map(of).collect();
        found.extend(kind.outside().into_iter().flat_map(|(text, _)| of(text)));
        found.extend(kind.picture().into_iter().flat_map(|(_, text)| of(text)));
        found.extend(kind.buttons().iter().flat_map(|button| of(&button.label)));
        if let BlockKind::Question { fallback, .. } = kind {
            found.extend(of(fallback));
        }
        found
    }

    pub(crate) fn facts(&self, block: &Block, edits: Option<&Edits<'_>>) -> Vec<Fact> {
        let mut facts = Vec::new();
        let kind = &block.kind;
        let one = |field| edits.and_then(|edits| self.input(kind, field, edits)).into_iter().collect::<Vec<_>>();
        let each = |field: fn(Locale) -> Field| self.inputs(kind, edits, field);
        let mut fact = |key: &str, said: Vec<Said>, inputs: Vec<Input>| {
            facts.push(Fact { label: self.tr.msg(key), said, inputs, cites: Vec::new() });
        };
        if kind.asks() {
            fact("panel-name", wrote(self.question(block.id)), one(Field::Name));
        }
        if let Some(texts) = kind.text() {
            fact("panel-text", self.each(texts, |text| self.parts(text)), each(Field::Text));
        }
        match kind {
            BlockKind::Start { .. } => fact("panel-trigger", self.trigger(), Vec::new()),
            BlockKind::Question { answer, fallback, skipped, .. } => {
                let answer =
                    ANSWERS.iter().find(|(known, ..)| known == answer).map(|(.., key)| value(self.tr.msg(key)));
                fact("panel-answer", answer.unwrap_or_default(), one(Field::Answer));
                let skips = if matches!(skipped, Skip::Never) { "panel-skip-never" } else { "panel-skip-may" };
                fact("panel-skip", value(self.tr.msg(skips)), one(Field::Skip));
                // Facultatif (BOT §17) : son absence n'est pas un texte à écrire.
                let fallback = self.plain(fallback);
                let fallback = if fallback.is_empty() { value(self.tr.msg("panel-none")) } else { fallback };
                fact("panel-fallback", fallback, each(Field::Fallback));
            }
            BlockKind::Answer(id) => {
                // Une version porte ses textes : ils se lisent même quand la réponse, et son titre, ne se lisent plus aujourd'hui.
                let title = self.names.responses.get(id).cloned().map_or_else(|| value(self.lost()), wrote);
                fact("panel-title", title, Vec::new());
                if !self.names.responses.contains_key(id) && !self.names.texts.contains_key(id) {
                    return facts;
                }
                let texts = self.names.texts.get(id).map_or(&[][..], Vec::as_slice).iter();
                let said =
                    |(l, text): &(Locale, String)| Said { lang: Some(self.lang(l)), parts: written(text), own: true };
                fact("panel-text", self.mine_first(texts.map(said).collect()), Vec::new());
            }
            // Le reste se dit d'un trait : libellé et adresse, image décrite, classement, article, sous-parcours, sortie.
            BlockKind::Link { .. } | BlockKind::Video { .. } | BlockKind::Image { .. } => {
                if let Some((label, address)) = kind.outside() {
                    fact("panel-label", self.plain(label), each(Field::Label));
                    fact("panel-address", wrote(address), one(Field::Address));
                }
                if let Some((_, described)) = kind.picture() {
                    fact("panel-described", self.plain(described), each(Field::Label));
                }
            }
            BlockKind::Mark { .. } | BlockKind::Article { .. } | BlockKind::GoTo { .. } | BlockKind::SubEnd { .. } => {
                let parts = self.body(kind).unwrap_or_default();
                fact("panel-what", vec![Said { lang: None, parts, own: true }], Vec::new());
            }
            BlockKind::List { .. } => fact("panel-list", self.name(block).map(wrote).unwrap_or_default(), Vec::new()),
            BlockKind::Message { .. } | BlockKind::Buttons { .. } | BlockKind::Team => {}
        }
        if let Some((edits, asked)) = edits.and_then(|edits| Some((edits, edits.asked.get(&block.id)?))) {
            let cites = asked.iter().map(|id| (self.question(*id), edits.questions.cite(*id)));
            if let Some(text) = facts.iter_mut().find(|fact| fact.inputs.iter().any(|i| i.code.starts_with("text-"))) {
                text.cites = cites.collect();
            }
        }
        facts
    }

    /// Le libellé de chaque bouton, que le panneau range avec ses sorties.
    pub(crate) fn buttons(&self, block: &Block) -> Vec<Fact> {
        let label = |n: usize| self.tr.with("bot-log-button", n.saturating_add(1).to_string());
        let buttons = block.kind.buttons().iter().enumerate();
        buttons
            .map(|(n, button)| Fact {
                label: label(n),
                said: self.plain(&button.label),
                inputs: Vec::new(),
                cites: Vec::new(),
            })
            .collect()
    }

    /// `None` : pas de note, pour qui ne peut pas en écrire.
    fn noted(&self, id: BlockId, edits: bool) -> Option<Fact> {
        let note = self.note(id);
        let label = self.tr.msg("bot-note-title");
        if edits {
            let value = note.unwrap_or_default();
            let input = Input { code: NOTE.to_owned(), lang: None, value, control: Control::Note };
            return Some(Fact { label, said: Vec::new(), inputs: vec![input], cites: Vec::new() });
        }
        note.map(|note| Fact { label, said: wrote(note), inputs: Vec::new(), cites: Vec::new() })
    }

    fn block(&self, id: BlockId) -> Option<Go> {
        self.flow.blocks.iter().find(|block| block.id == id).map(|block| self.go(block))
    }

    /// Le panneau de chaque bloc du parcours.
    pub(crate) fn sheets(&self, faults: &Faults, edits: Option<&Edits<'_>>) -> Vec<Sheet> {
        let sheet = |block: &Block| {
            let kind = &block.kind;
            let buttons: Vec<_> = kind.buttons().iter().map(|button| self.plain(&button.label)).collect();
            let names = if buttons.is_empty() { self.exits(kind).into_iter().map(value).collect() } else { buttons };
            let mut names = names.into_iter();
            let ways = kind.exits().into_iter().enumerate().map(|(rank, to)| Way {
                said: names.next().unwrap_or_default(),
                inputs: self.inputs(kind, edits, |l| Field::Button(rank, l)),
                rank,
                name: kind.called().and_then(|flow| named_exit(self.graph, flow, rank)).map(str::to_owned),
                to: to.and_then(|id| self.block(id)),
            });
            let leads_here = |other: &&Block| other.kind.exits().contains(&Some(block.id));
            let (icon, _) = self.face(kind);
            Sheet {
                id: block.id.get(),
                icon,
                title: self.title(block),
                short: self.short(block),
                told: faults.blocks.get(&block.id).cloned().unwrap_or_default(),
                facts: self.facts(block, edits),
                response: kind.response().filter(|id| self.names.responses.contains_key(id)),
                called: kind.called(),
                ways: ways.collect(),
                from: self.flow.blocks.iter().filter(leads_here).map(|other| self.go(other)).collect(),
                starts: matches!(kind, BlockKind::Start { .. }),
                next: targets(kind),
                seal: edits.filter(|_| !matches!(kind, BlockKind::Start { .. })).map(|_| content_seal(kind)),
                choice: edits.and_then(|edits| {
                    Some((New::chosen(kind)?.code(), field_value(kind, Field::Cited, &edits.questions)?))
                }),
                picture: edits.and_then(|_| kind.picture()).map(|(image, _)| address(image)),
                buttons: matches!(kind, BlockKind::Buttons { .. }).then(|| {
                    let count = kind.buttons().len();
                    (seal(kind.buttons()), count < limits::BOT_BUTTONS_MAX, count > limits::BOT_BUTTONS_MIN)
                }),
                note: self.noted(block.id, edits.is_some()),
                seen: seen(kind),
                leaves: is_subject(kind),
            }
        };
        self.flow.blocks.iter().map(sheet).collect()
    }
}
