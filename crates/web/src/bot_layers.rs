//! Couches du dessin du bot (P5-T11d, BOT §16) : une ligne de plus sur chaque bloc, et ce que la page en dit. « Traductions » : les
//! langues servies où un texte du bloc manque, ou ne suit plus l'original. « Changements » : ce qu'une mise en ligne changerait,
//! avec le détail dans le panneau. « Chiffres » (P5-T8b, `bot_figures`) : les visites de chaque écran. Pur.

use std::collections::BTreeMap;

use domain::bot::Texts;
use domain::bot::graph::risk::Shown;
use domain::bot::graph::{Block, BlockId, BlockKind, Graph};
use domain::{Locale, ResponseId};
use store::responses::LateTranslation;

use crate::bot_canvas::Reader;
use crate::bot_changes::{Change, Target, changes, show_drawn};
use crate::bot_faults::languages;
use crate::bot_figures::Told;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Layer {
    Texts,
    Translations,
    Changes,
    Figures,
}

impl Layer {
    pub(crate) const ALL: [Self; 4] = [Self::Texts, Self::Translations, Self::Changes, Self::Figures];
    /// Pour la version en ligne : elle ne se compare à rien.
    pub(crate) const ONLINE: [Self; 2] = [Self::Texts, Self::Figures];

    /// Son nom dans l'adresse ; un nom inconnu montre les textes seuls.
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Texts => "texts",
            Self::Translations => "translations",
            Self::Changes => "changes",
            Self::Figures => "figures",
        }
    }

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Texts => "layer-texts",
            Self::Translations => "layer-translations",
            Self::Changes => "layer-changes",
            Self::Figures => "layer-figures",
        }
    }
}

/// La ligne d'un bloc : un signe, puis sa phrase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mark {
    pub(crate) sign: &'static str,
    pub(crate) text: String,
    /// Reste à faire.
    pub(crate) todo: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Shades {
    pub(crate) marks: BTreeMap<BlockId, Mark>,
    /// Une phrase pour tout le parcours ; aucune sans couche.
    pub(crate) says: Vec<String>,
    /// Le détail des changements de chaque bloc.
    pub(crate) blocks: BTreeMap<u32, Vec<Change>>,
    /// Les changements qu'aucun bloc de ce parcours ne montre : langues, parcours, blocs retirés.
    pub(crate) elsewhere: Vec<Change>,
    /// Les chiffres de chaque écran.
    pub(crate) figures: BTreeMap<u32, Told>,
}

fn spoken<T: AsRef<str>>(texts: &Texts<T>) -> Vec<Locale> {
    texts.entries().iter().map(|(locale, _)| *locale).collect()
}

/// Ce que l'on compare : les changements en attente à la version désignée, ou une version à celle d'avant (P5-T12c).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Compared {
    Draft,
    Version(u64),
}

impl Compared {
    /// La page de cette comparaison, côté « Après ».
    pub(crate) fn address(self) -> String {
        match self {
            Self::Draft => format!("/bot?layer={}", Layer::Changes.code()),
            Self::Version(number) => format!("/bot?version={number}"),
        }
    }

    /// Rien avant ; avant ne se lit plus ; rien ne change ; combien de changements.
    fn says(self) -> [&'static str; 4] {
        match self {
            Self::Draft => ["layer-never-online", "bot-log-unreadable", "layer-no-change", "layer-change-count"],
            Self::Version(_) => ["drawn-first", "bot-log-uncompared", "bot-log-same", "drawn-count"],
        }
    }
}

/// Ce à quoi se compare le contenu.
pub(crate) enum Before<'a> {
    /// Aucune version avant.
    Nothing,
    /// Réécrite en base, ou qui ne se lit plus.
    Unreadable,
    /// Un texte du jour ne se lit plus.
    Library,
    Version(Shown<'a>),
}

impl Reader<'_> {
    /// Les langues de chaque texte du bloc ; aucun texte : rien à traduire. Une réponse ou un article introuvable est une erreur, pas
    /// une traduction qui manque.
    fn written(&self, kind: &BlockKind) -> Vec<Vec<Locale>> {
        let mut texts: Vec<Vec<Locale>> = kind.buttons().iter().map(|button| spoken(&button.label)).collect();
        texts.extend(kind.text().map(spoken));
        texts.extend(kind.outside().map(|(label, _)| spoken(label)));
        texts.extend(kind.picture().map(|(_, described)| spoken(described)));
        if let BlockKind::Question { fallback, .. } = kind {
            // Facultatif : à traduire seulement s'il est écrit.
            texts.extend((!fallback.entries().is_empty()).then(|| spoken(fallback)));
        }
        if let BlockKind::Article { article, .. } = kind {
            texts.extend(self.names.pages.get(article).cloned());
        }
        let response = kind.response().and_then(|id| self.names.texts.get(&id));
        texts.extend(response.map(|texts| texts.iter().map(|(locale, _)| *locale).collect()));
        texts
    }

    /// `late` : `None` si l'âge des traductions n'a pas pu être lu.
    pub(crate) fn translations(&self, served: &[Locale], late: Option<&[LateTranslation]>) -> Shades {
        let mut shades = Shades::default();
        let (mut lacking, mut old) = (0_usize, 0_usize);
        for block in &self.flow.blocks {
            let written = self.written(&block.kind);
            if written.is_empty() {
                continue;
            }
            let lacks = |locale: &&Locale| written.iter().any(|locales| !locales.contains(locale));
            let missing: Vec<Locale> = served.iter().filter(lacks).copied().collect();
            let behind = |locale: &&Locale| {
                let same = |l: &LateTranslation| Some(l.response) == block.kind.response() && l.locale == **locale;
                late.unwrap_or_default().iter().any(same)
            };
            let late: Vec<Locale> = served.iter().filter(behind).copied().collect();
            lacking += usize::from(!missing.is_empty());
            old += usize::from(!late.is_empty());
            let part =
                |key, locales: &[Locale]| (!locales.is_empty()).then(|| self.tr.with(key, languages(locales, self.tr)));
            let todo: Vec<String> =
                [part("layer-missing", &missing), part("layer-late", &late)].into_iter().flatten().collect();
            let mark = if todo.is_empty() {
                Mark { sign: "✓", text: self.tr.msg("layer-translated"), todo: false }
            } else {
                Mark { sign: "!", text: todo.join(" · "), todo: true }
            };
            shades.marks.insert(block.id, mark);
        }
        let count = |key, count: usize| (count > 0).then(|| self.tr.with(key, count));
        shades
            .says
            .extend([count("layer-missing-count", lacking), count("layer-late-count", old)].into_iter().flatten());
        if shades.says.is_empty() {
            shades.says.push(self.tr.msg("layer-all-translated"));
        }
        if late.is_none() {
            shades.says.push(self.tr.msg("layer-age-unknown"));
        }
        shades
    }

    /// Le bloc que ce changement concerne : lui-même, ou celui qui montre la réponse.
    fn concerned(&self, change: &Change) -> Vec<&Block> {
        let shows = |block: &&Block| match change.of {
            Target::Block(id) => block.id == id,
            Target::Response(id) => block.kind.response() == Some::<ResponseId>(id),
            Target::Languages | Target::Flow(_) => false,
        };
        self.flow.blocks.iter().filter(shows).collect()
    }

    /// Son titre, avec le parcours où trouver ce bloc.
    fn placed(&self, change: &Change, [after, before]: [&Graph; 2]) -> String {
        let Target::Block(id) = change.of else { return change.title.clone() };
        let mut flows = after.flows().iter().chain(before.flows());
        match flows.find(|flow| flow.blocks.iter().any(|block| block.id == id)) {
            Some(flow) => format!("{} › {}", flow.name.as_str(), change.title),
            None => change.title.clone(),
        }
    }

    /// Le parcours lu est l'un des deux côtés : `after`, ou `before` pour montrer ce qui disparaît.
    pub(crate) fn changed(&self, before: Before<'_>, after: Shown<'_>, compared: Compared) -> Shades {
        let mut shades = Shades::default();
        let [first, unreadable, same, count] = compared.says();
        let before = match before {
            Before::Version(before) => before,
            Before::Nothing => {
                shades.says.push(self.tr.msg(first));
                return shades;
            }
            Before::Unreadable => {
                shades.says.push(self.tr.msg(unreadable));
                return shades;
            }
            Before::Library => {
                shades.says.push(self.tr.msg("layer-not-comparable"));
                return shades;
            }
        };
        let mut found = changes(Some(before), after, self.names, self.tr);
        shades.says.push(match found.len() {
            0 => self.tr.msg(same),
            changes => self.tr.with(count, changes),
        });
        show_drawn(&mut found, &compared.address(), Some(before.graph), after.graph);
        for change in found {
            let blocks = self.concerned(&change);
            for block in &blocks {
                shades.blocks.entry(block.id.get()).or_default().push(Change { see: None, ..change.clone() });
            }
            if blocks.is_empty() {
                let title = self.placed(&change, [after.graph, before.graph]);
                shades.elsewhere.push(Change { title, ..change });
            }
        }
        for block in &self.flow.blocks {
            let Some(found) = shades.blocks.get(&block.id.get()) else { continue };
            let own = |state| found.iter().any(|c| c.of == Target::Block(block.id) && c.state == state);
            let mut labels: Vec<&str> = Vec::new();
            for line in found.iter().flat_map(|change| &change.lines) {
                if !labels.contains(&line.label.as_str()) {
                    labels.push(&line.label);
                }
            }
            let comma = crate::bot_changes::separators(self.tr).0;
            let (sign, text) = if own("bot-log-added") {
                ("+", self.tr.msg("layer-added"))
            } else if own("bot-log-removed") {
                ("−", self.tr.msg("layer-removed"))
            } else if labels.is_empty() {
                ("±", self.tr.msg("layer-changed"))
            } else {
                ("±", self.tr.with("layer-changed-what", labels.join(comma)))
            };
            let mark = Mark { sign, text, todo: false };
            shades.marks.insert(block.id, mark);
        }
        shades
    }
}

#[cfg(test)]
mod tests {
    use domain::bot::graph::risk::Shown;
    use domain::bot::graph::{AnswerKind, AnswerName, BlockId, BlockKind, FlowId, Skip};
    use domain::{ArticleId, Locale, ResponseId};
    use store::responses::LateTranslation;

    use super::{Before, Compared};
    use crate::bot_canvas::{Names, Reader};

    type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

    /// Chaque texte du bloc compte : intitulé et mot de remplacement, réponse de la bibliothèque, article.
    #[test]
    fn ac_p5_t11_translations_of_each_text() -> R {
        let (fr, en) = (Locale::parse("fr")?, Locale::parse("en")?);
        let (answer, article) = (
            ResponseId::parse("0190a8f0-0000-7000-8000-00000000000a")?,
            ArticleId::parse("0193b5f0-0000-7000-8000-0000000000a1")?,
        );
        let to = |n: u32| -> R<_> { Ok(Some(BlockId::new(n)?)) };
        let question = |fallback, next| -> R<_> {
            Ok(BlockKind::Question {
                name: AnswerName::parse(if next == 3 { "Ville" } else { "Prénom" })?,
                answer: AnswerKind::ShortText,
                text: testkit::bot::message(&[fr, en], "Quoi ?")?,
                fallback,
                received: to(next)?,
                skipped: Skip::Never,
            })
        };
        let draft = testkit::bot::single_flow(vec![
            BlockKind::Start { next: to(2)? },
            question(domain::bot::Texts::new(Vec::new())?, 3)?,
            question(testkit::bot::label(&[fr], "vous")?, 4)?,
            BlockKind::Article { article, next: to(5)? },
            BlockKind::Answer(answer),
        ])?;
        let i18n = crate::i18n::I18n::load()?;
        let tr = i18n.of_address("fr");
        let mut names = Names::default();
        names.pages.insert(article, vec![fr, en]);
        names.texts.insert(answer, vec![(fr, "Oui".into()), (en, "Yes".into())]);
        let reader = Reader::new(draft.graph(), FlowId::new(1)?, &names, &tr).ok_or("parcours")?;
        let late = |response, locale| LateTranslation { response, locale, since: None };
        let other = ResponseId::parse("0190a8f0-0000-7000-8000-00000000000b")?;
        let shades = reader.translations(&[fr, en], Some(&[late(answer, en), late(other, fr)]));
        let told: Vec<_> = shades.marks.iter().map(|(id, mark)| (id.get(), mark.text.as_str(), mark.todo)).collect();
        let wanted = [
            (2, "Traduit", false),
            (3, "Manque : Anglais", true),
            (4, "Traduit", false),
            (5, "À revoir : Anglais", true),
        ];
        assert_eq!(told, wanted);
        let says = [
            "Blocs à traduire : 1.",
            "Traductions qui ne suivent plus le texte d’origine, passage par passage, à revoir : 1.",
        ];
        assert_eq!(shades.says, says);
        let shades = reader.translations(&[fr], Some(&[]));
        assert_eq!(shades.says, ["Tous les textes de ce parcours sont traduits."]);
        let shades = reader.translations(&[fr, en], None);
        assert_eq!(shades.says.len(), 2, "l'âge des réponses n'est pas connu : {:?}", shades.says);
        Ok(())
    }

    /// Une réponse montrée par deux blocs se dit sur les deux ; ce qui change dans un autre parcours dit lequel.
    #[test]
    fn ac_p5_t11_changes_told_where_they_are() -> R {
        const ANSWER: &str = "0190a8f0-0000-7000-8000-00000000000a";
        let graph = |other: &str| {
            let file = format!(
                r#"{{"format":3,"flows":[{{"id":1,"name":"Accueil","kind":"default","blocks":[{{"id":1,"type":"start","next":2}},
                {{"id":2,"type":"buttons","text":{{"fr":"Quoi ?"}},"buttons":[{{"label":{{"fr":"A"}},"next":3}},{{"label":{{"fr":"B"}},"next":4}}]}},
                {{"id":3,"type":"answer","response":"{ANSWER}"}},{{"id":4,"type":"answer","response":"{ANSWER}"}}]}},
                {{"id":2,"name":"Suite","kind":"sub","exits":["Fin"],"blocks":[{{"id":5,"type":"start","next":6}},
                {{"id":6,"type":"message","text":{{"fr":"{other}"}},"next":null}}]}}],"responses":[]}}"#
            );
            kb::bot_format::read_graph_for_compare(file.as_bytes()).map(|(graph, ..)| graph)
        };
        let (old, new, languages, id) =
            (graph("Avant")?, graph("Après")?, [Locale::parse("fr")?], ResponseId::parse(ANSWER)?);
        let (was, is) =
            ([(id, vec![(languages[0], "Un".to_owned())])], [(id, vec![(languages[0], "Deux".to_owned())])]);
        let (i18n, names) = (crate::i18n::I18n::load()?, Names::default());
        let tr = i18n.of_address("fr");
        let reader = Reader::new(&new, FlowId::new(1)?, &names, &tr).ok_or("parcours")?;
        let after = Shown { graph: &new, languages: &languages, responses: &is, official: &[] };
        let before = Shown { graph: &old, languages: &languages, responses: &was, official: &[] };
        let shades = reader.changed(Before::Version(before), after, Compared::Draft);
        let told: Vec<_> = shades.marks.iter().map(|(id, mark)| (id.get(), mark.text.as_str())).collect();
        assert_eq!(told, [(3, "Modifié : Texte"), (4, "Modifié : Texte")]);
        let elsewhere: Vec<_> = shades.elsewhere.iter().map(|change| change.title.as_str()).collect();
        assert_eq!(elsewhere, ["Suite › Message « Après »"]);
        let shades = reader.changed(Before::Library, after, Compared::Draft);
        assert_eq!((shades.marks.len(), shades.says.len()), (0, 1));
        Ok(())
    }
}
