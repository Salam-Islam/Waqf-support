//! Codes de risque d'une mise en ligne (P5-T3b4c, X48) : ce que l'alerte aux administrateurs dit de la nouvelle version
//! comparée à celle qui était en ligne, en codes et en langues, jamais en texte. Seules les langues servies comptent :
//! une langue ajoutée compte comme des textes tous neufs. Les boutons se comparent rang par rang, comme `compare`.

use std::collections::{BTreeMap, BTreeSet};

use super::{BlockId, BlockKind, Graph, GraphChange, compare};
use crate::{ArticleImageId, Locale, ResponseId};

/// Ce qu'une version montre au public : graphe, langues servies, texte de chaque réponse citée, liens écrits
/// `[libellé](adresse)`.
#[derive(Debug, Clone, Copy)]
pub struct Shown<'a> {
    pub graph: &'a Graph,
    pub languages: &'a [Locale],
    pub responses: &'a [(ResponseId, Vec<(Locale, String)>)],
    /// Réponses citées marquées « procédure officielle ».
    pub official: &'a [ResponseId],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Risk {
    /// Traduction changée alors que le français du même texte ne l'est pas.
    TranslationOnly,
    /// Suite de chiffres nouvelle ou déplacée dans un texte (numéro de téléphone, montant).
    Digits,
    /// Lien ajouté, retiré ou modifié.
    Link,
    /// Parcours public changé : bloc ou parcours ajouté, retiré ou déplacé, suite, réponse citée, déclencheur.
    Structure,
    /// L'ancienne version est illisible : rien n'a pu être comparé.
    Uncompared,
}

impl Risk {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TranslationOnly => "translation_only",
            Self::Digits => "digits",
            Self::Link => "link",
            Self::Structure => "structure",
            Self::Uncompared => "uncompared",
        }
    }
}

/// Codes de risque et langues touchées, chacun une fois, dans un ordre fixe.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Risks {
    pub codes: BTreeSet<Risk>,
    pub languages: BTreeSet<Locale>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Place {
    Block(BlockId),
    Button(BlockId, usize),
    /// Mot de remplacement d'une question.
    Fallback(BlockId),
    Response(ResponseId),
}

pub(super) type Texts<'a> = BTreeMap<(Place, Locale), &'a str>;

pub(super) fn texts<'a>(shown: &Shown<'a>) -> Texts<'a> {
    let mut out = Texts::new();
    for block in shown.graph.flows().iter().flat_map(|f| &f.blocks) {
        match &block.kind {
            BlockKind::Message { text, .. } | BlockKind::List { thanks: text, .. } => {
                out.extend(text.entries().iter().map(|(l, t)| ((Place::Block(block.id), *l), t.as_ref())));
            }
            BlockKind::Buttons { text, buttons } => {
                out.extend(text.entries().iter().map(|(l, t)| ((Place::Block(block.id), *l), t.as_ref())));
                for (rank, button) in buttons.iter().enumerate() {
                    let at = Place::Button(block.id, rank);
                    out.extend(button.label.entries().iter().map(|(l, t)| ((at, *l), t.as_ref())));
                }
            }
            BlockKind::Question { text, fallback, .. } => {
                out.extend(text.entries().iter().map(|(l, t)| ((Place::Block(block.id), *l), t.as_ref())));
                out.extend(fallback.entries().iter().map(|(l, t)| ((Place::Fallback(block.id), *l), t.as_ref())));
            }
            BlockKind::Link { text, .. } | BlockKind::Video { title: text, .. } => {
                out.extend(text.entries().iter().map(|(l, t)| ((Place::Block(block.id), *l), t.as_ref())));
            }
            BlockKind::Image { text, .. } => {
                out.extend(text.entries().iter().map(|(l, t)| ((Place::Block(block.id), *l), t.as_ref())));
            }
            BlockKind::Start { .. }
            | BlockKind::Answer(_)
            | BlockKind::Team
            | BlockKind::Mark { .. }
            | BlockKind::Article { .. }
            | BlockKind::GoTo { .. }
            | BlockKind::SubEnd { .. } => {}
        }
    }
    for (id, list) in shown.responses {
        out.extend(list.iter().map(|(l, t)| ((Place::Response(*id), *l), t.as_str())));
    }
    out.retain(|(_, locale), _| shown.languages.contains(locale));
    out
}

/// Libellé et adresse de chaque bloc Lien ou Vidéo, par langue servie.
pub(super) fn outside<'a>(shown: &Shown<'a>) -> BTreeMap<(BlockId, Locale), (&'a str, String)> {
    let mut out = BTreeMap::new();
    for block in shown.graph.flows().iter().flat_map(|f| &f.blocks) {
        let Some((text, url)) = block.kind.outside() else { continue };
        let served = text.entries().iter().filter(|(l, _)| shown.languages.contains(l));
        out.extend(served.map(|(l, t)| ((block.id, *l), (t.as_str(), url.clone()))));
    }
    out
}

/// Description et numéro de chaque image, par langue servie.
pub(super) fn pictures<'a>(shown: &Shown<'a>) -> BTreeMap<(BlockId, Locale), (&'a str, ArticleImageId)> {
    let mut out = BTreeMap::new();
    for block in shown.graph.flows().iter().flat_map(|f| &f.blocks) {
        let Some((image, text)) = block.kind.picture() else { continue };
        let served = text.entries().iter().filter(|(l, _)| shown.languages.contains(l));
        out.extend(served.map(|(l, t)| ((block.id, *l), (t.as_str(), image))));
    }
    out
}

/// Suites de chiffres, de toute écriture, dans l'ordre du texte.
fn digits(text: &str) -> Vec<&str> {
    text.split(|c: char| !c.is_numeric()).filter(|run| !run.is_empty()).collect()
}

/// Vrai si `after` a une suite de chiffres que `before` n'a pas au même ordre ; en retirer n'est pas en ajouter.
fn digits_added(before: &str, after: &str) -> bool {
    let mut old = digits(before).into_iter();
    digits(after).into_iter().any(|run| !old.any(|o| o == run))
}

/// Adresses des liens `](adresse)`, dans l'ordre du texte.
pub(super) fn links(text: &str) -> Vec<&str> {
    text.split("](").skip(1).map(|rest| rest.split(')').next().unwrap_or(rest)).collect()
}

/// Libellé et adresse de chaque lien, dans l'ordre du texte.
pub(super) fn labelled(text: &str) -> Vec<(&str, &str)> {
    let labels = text.split("](").map(|part| part.rsplit('[').next().unwrap_or(part));
    labels.zip(links(text)).collect()
}

/// Les risques de `after` par rapport à la version en ligne `before` ; sans elle, tout est neuf. Aucun code
/// ne veut pas dire aucun risque : la marque « procédure officielle » d'une réponse, par exemple, n'est comparée
/// que par [`super::second_person`].
#[must_use]
pub fn risks(before: Option<&Shown<'_>>, after: &Shown<'_>, french: Locale) -> Risks {
    let (old, new) = (before.map_or_default(texts), texts(after));
    let mut out = Risks::default();
    let cosmetic =
        |c: &GraphChange| matches!(c, GraphChange::Text { .. } | GraphChange::FlowName(_) | GraphChange::BlockOrder(_));
    if before.is_none_or(|b| compare(b.graph, after.graph).iter().any(|c| !cosmetic(c))) {
        out.codes.insert(Risk::Structure);
    }
    if before.map_or_default(outside) != outside(after) {
        out.codes.insert(Risk::Link);
    }
    let served = before.map_or(&[][..], |b| b.languages);
    out.languages.extend(served.iter().filter(|l| !after.languages.contains(l)));
    out.languages.extend(after.languages.iter().filter(|l| !served.contains(l)));
    let keys: BTreeSet<&(Place, Locale)> = old.keys().chain(new.keys()).collect();
    for key in keys {
        let (place, locale) = *key;
        let (was, is) = (old.get(key).copied(), new.get(key).copied());
        if was == is {
            continue;
        }
        out.languages.insert(locale);
        let same_french = old.get(&(place, french)).is_some_and(|t| new.get(&(place, french)) == Some(t));
        if was.is_some() && is.is_some() && locale != french && same_french {
            out.codes.insert(Risk::TranslationOnly);
        }
        let (was, is) = (was.unwrap_or_default(), is.unwrap_or_default());
        if digits_added(was, is) {
            out.codes.insert(Risk::Digits);
        }
        if links(was) != links(is) {
            out.codes.insert(Risk::Link);
        }
    }
    out
}
