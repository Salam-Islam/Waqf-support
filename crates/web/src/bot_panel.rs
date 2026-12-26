//! Panneau d'un bloc (P5-T5a, BOT §17) : tout ce que l'équipe a écrit dans le bloc, dans chaque langue, où il mène et d'où
//! l'on y vient. En lecture. Pur, comme `web::bot_canvas`, qui donne le nom et l'icône d'un bloc.

use domain::bot::Texts;
use domain::bot::graph::{AnswerKind, Block, BlockId, BlockKind, Channel, FlowId, FlowKind, Skip};
use domain::{Locale, ResponseId};

use crate::bot_canvas::{Part, Reader};
use crate::bot_faults::{Faults, Told};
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

/// Ce que dit le bloc, sous un titre ; aucun texte : encore à écrire.
pub(crate) struct Fact {
    pub(crate) label: String,
    pub(crate) said: Vec<Said>,
}

/// Un autre bloc du même parcours.
pub(crate) struct Go {
    pub(crate) id: u32,
    pub(crate) title: String,
}

/// Une sortie, son nom dans chaque langue (aucun pour une suite seule), et le bloc où elle mène.
pub(crate) struct Way {
    pub(crate) said: Vec<Said>,
    pub(crate) to: Option<Go>,
}

pub(crate) struct Sheet {
    pub(crate) id: u32,
    pub(crate) icon: &'static str,
    pub(crate) title: String,
    pub(crate) told: Told,
    pub(crate) facts: Vec<Fact>,
    /// Réponse de la bibliothèque et sous-parcours, à ouvrir ailleurs.
    pub(crate) response: Option<ResponseId>,
    pub(crate) called: Option<FlowId>,
    pub(crate) ways: Vec<Way>,
    pub(crate) from: Vec<Go>,
    pub(crate) starts: bool,
}

fn value(text: String) -> Vec<Said> {
    vec![Said { lang: None, parts: vec![Part { text, cited: false }], own: false }]
}

fn wrote(text: String) -> Vec<Said> {
    vec![Said { lang: None, parts: vec![Part { text, cited: false }], own: true }]
}

impl Reader<'_> {
    pub(crate) fn go(&self, block: &Block) -> Go {
        Go { id: block.id.get(), title: self.title(block) }
    }

    fn lang(&self, locale: &Locale) -> Lang {
        Lang {
            code: locale.as_str().to_owned(),
            name: language_name(self.tr, locale.as_str()),
            dir: if locale.is_rtl() { "rtl" } else { "ltr" },
        }
    }

    fn each<T: AsRef<str>>(&self, texts: &Texts<T>, parts: impl Fn(&T) -> Vec<Part>) -> Vec<Said> {
        texts
            .entries()
            .iter()
            .map(|(l, text)| Said { lang: Some(self.lang(l)), parts: parts(text), own: true })
            .collect()
    }

    fn plain<T: AsRef<str>>(&self, texts: &Texts<T>) -> Vec<Said> {
        self.each(texts, |text| vec![Part { text: text.as_ref().to_owned(), cited: false }])
    }

    /// Quand le parcours s'ouvre : chaque critère sur sa ligne.
    fn trigger(&self) -> Vec<Said> {
        let list = |key: &str, values: Vec<String>| {
            (!values.is_empty()).then(|| value(format!("{} : {}", self.tr.msg(key), values.join(", "))))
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
                    list("panel-paths", trigger.paths.iter().map(|path| path.as_str().to_owned()).collect()),
                    list("panel-languages", trigger.locales.iter().map(|l| self.lang(l).name).collect()),
                ];
                let all: Vec<Said> = all.into_iter().flatten().flatten().collect();
                if all.is_empty() { value(self.tr.msg("panel-trigger-always")) } else { all }
            }
        }
    }

    fn facts(&self, block: &Block) -> Vec<Fact> {
        let mut facts = Vec::new();
        let mut fact = |key: &str, said: Vec<Said>| facts.push(Fact { label: self.tr.msg(key), said });
        let kind = &block.kind;
        if kind.asks() {
            fact("panel-name", wrote(self.question(block.id)));
        }
        if let Some(texts) = kind.text() {
            fact("panel-text", self.each(texts, |text| self.parts(text)));
        }
        match kind {
            BlockKind::Start { .. } => fact("panel-trigger", self.trigger()),
            BlockKind::Question { answer, fallback, skipped, .. } => {
                let answer = match answer {
                    AnswerKind::ShortText => "panel-answer-short",
                    AnswerKind::LongText => "panel-answer-long",
                    AnswerKind::Number => "panel-answer-number",
                    AnswerKind::Date => "panel-answer-date",
                    AnswerKind::Email => "panel-answer-email",
                    AnswerKind::Identifier => "panel-answer-identifier",
                };
                fact("panel-answer", value(self.tr.msg(answer)));
                let skips = if matches!(skipped, Skip::Never) { "panel-skip-never" } else { "panel-skip-may" };
                fact("panel-skip", value(self.tr.msg(skips)));
                // Facultatif (BOT §17) : son absence n'est pas un texte à écrire.
                let fallback = self.plain(fallback);
                fact("panel-fallback", if fallback.is_empty() { value(self.tr.msg("panel-none")) } else { fallback });
            }
            BlockKind::Answer(id) => {
                let Some(title) = self.names.responses.get(id) else {
                    fact("panel-title", value(self.lost()));
                    return facts;
                };
                fact("panel-title", wrote(title.clone()));
                let texts = self.names.texts.get(id).map_or(&[][..], Vec::as_slice).iter();
                let said = |(l, text): &(Locale, String)| Said {
                    lang: Some(self.lang(l)),
                    parts: vec![Part { text: text.clone(), cited: false }],
                    own: true,
                };
                fact("panel-text", texts.map(said).collect());
            }
            // Le reste se dit d'un trait : libellé et adresse, image décrite, classement, article, sous-parcours, sortie.
            BlockKind::Link { .. } | BlockKind::Video { .. } | BlockKind::Image { .. } => {
                if let Some((label, address)) = kind.outside() {
                    fact("panel-label", self.plain(label));
                    fact("panel-address", wrote(address));
                }
                if let Some((_, described)) = kind.picture() {
                    fact("panel-described", self.plain(described));
                }
            }
            BlockKind::Mark { .. } | BlockKind::Article { .. } | BlockKind::GoTo { .. } | BlockKind::SubEnd { .. } => {
                let parts = self.body(kind).unwrap_or_default();
                fact("panel-what", vec![Said { lang: None, parts, own: true }]);
            }
            BlockKind::List { .. } => fact("panel-list", self.name(block).map(wrote).unwrap_or_default()),
            BlockKind::Message { .. } | BlockKind::Buttons { .. } | BlockKind::Team => {}
        }
        facts
    }

    fn block(&self, id: BlockId) -> Option<Go> {
        self.flow.blocks.iter().find(|block| block.id == id).map(|block| self.go(block))
    }

    /// Le panneau de chaque bloc du parcours.
    pub(crate) fn sheets(&self, faults: &Faults) -> Vec<Sheet> {
        let sheet = |block: &Block| {
            let kind = &block.kind;
            let buttons: Vec<_> = kind.buttons().iter().map(|button| self.plain(&button.label)).collect();
            let names = if buttons.is_empty() { self.exits(kind).into_iter().map(value).collect() } else { buttons };
            let mut names = names.into_iter();
            let ways = kind
                .exits()
                .into_iter()
                .map(|to| Way { said: names.next().unwrap_or_default(), to: to.and_then(|id| self.block(id)) });
            let leads_here = |other: &&Block| other.kind.exits().contains(&Some(block.id));
            let (icon, _) = self.face(kind);
            Sheet {
                id: block.id.get(),
                icon,
                title: self.title(block),
                told: faults.blocks.get(&block.id).cloned().unwrap_or_default(),
                facts: self.facts(block),
                response: kind.response().filter(|id| self.names.responses.contains_key(id)),
                called: kind.called(),
                ways: ways.collect(),
                from: self.flow.blocks.iter().filter(leads_here).map(|other| self.go(other)).collect(),
                starts: matches!(kind, BlockKind::Start { .. }),
            }
        };
        self.flow.blocks.iter().map(sheet).collect()
    }
}
