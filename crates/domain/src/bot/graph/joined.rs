//! Réponses du visiteur jointes à sa demande (P5-T15d, F-BOT-14, BOT §17, ADR 0027 §5) : ce que la page envoie, jugé sur la
//! version suivie. Le serveur rejoue les sorties prises : seule la réponse à une question que ce chemin a posée est gardée, lue
//! selon son type. Rien ici ne refuse une demande ; ce qui est écarté se dit par `lost`.

use std::fmt;

use super::filing::{Filed, filed};
use super::trail::{followed, reached};
use super::walk::{At, Origin, Screen, Tap};
use super::{Answer, AnswerKind, BlockId, BlockKind, Graph};
use crate::bot::Piece;
use crate::{BotListId, Locale, limits};

/// Sorties prises et réponses, telles que reçues : bornées, une réponse par question, pas encore vérifiées.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Joined {
    /// `None` : absentes, mal écrites ou trop nombreuses.
    taps: Option<Vec<Tap>>,
    answers: Vec<(BlockId, String)>,
    /// Une réponse au moins est déjà écartée.
    lost: bool,
}

impl fmt::Debug for Joined {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Joined(<{} réponses masquées>)", self.answers.len())
    }
}

/// Réponses à garder avec la demande, dans l'ordre du parcours. `lost` : une réponse au moins n'a pas pu être lue.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Told {
    pub answers: Vec<(BlockId, Answer)>,
    pub lost: bool,
    /// Ce que les blocs « Classer » du chemin posent sur la demande ; rien si le chemin n'est pas vérifié.
    pub filed: Filed,
    /// Les sorties prises, si le chemin est vérifié.
    pub taps: Option<Vec<Tap>>,
}

/// Ce que le visiteur envoie depuis un bloc Liste, vérifié sur la version suivie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub list: BotListId,
    /// Au moins une, dans l'ordre du parcours.
    pub answers: Vec<(BlockId, AnswerKind, Answer)>,
}

impl Joined {
    /// `path` : codes de [`Tap::code`] séparés par un point, `None` si le visiteur n'a rien touché (le parcours s'ouvre sur le
    /// formulaire) ; `answers` : numéro de la question et saisie, `None` si l'élément
    /// reçu n'en était pas une. Au plus `BOT_PATH_QUESTIONS_MAX` réponses, la première de chaque question.
    pub fn parse(path: Option<&str>, answers: impl IntoIterator<Item = Option<(u32, String)>>) -> Self {
        let mut joined = Self { taps: path.map_or_else(|| Some(Vec::new()), taps), ..Self::default() };
        for answer in answers {
            let known = |id: BlockId| joined.answers.iter().any(|(kept, _)| *kept == id);
            match answer.and_then(|(id, text)| Some((BlockId::new(id).ok()?, text))) {
                Some((id, text)) if joined.answers.len() < limits::BOT_PATH_QUESTIONS_MAX && !known(id) => {
                    joined.answers.push((id, text));
                }
                _ => joined.lost = true,
            }
        }
        joined
    }

    /// Rien n'est joint : il n'y a rien à garder ni à dire.
    pub fn is_empty(&self) -> bool {
        self.answers.is_empty() && !self.lost
    }

    /// Les réponses reçues, pour reconnaître un renvoi. Les sorties n'y sont pas : elles ne changent pas ce qui a été écrit.
    pub fn answers(&self) -> &[(BlockId, String)] {
        &self.answers
    }

    /// Les réponses que le chemin suivi jusqu'à `origin` explique, et son classement ; rien si les sorties n'y mènent pas.
    pub fn check(&self, graph: &Graph, origin: Origin) -> Told {
        let path = self.taps.as_ref().and_then(|taps| followed(graph, origin, taps));
        let taps = self.taps.clone().filter(|_| path.is_some());
        let (asked, blocks) = path.map_or_default(|path| (path.received, path.blocks));
        let told = self.told(asked.into_iter().filter_map(|id| {
            let BlockKind::Question { answer, .. } = &graph.block(id)?.kind else { return None };
            let (_, text) = self.answers.iter().find(|(asked, _)| *asked == id)?;
            Some((id, answer.read(text).ok()?))
        }));
        Told { filed: filed(graph, &blocks), taps, ..told }
    }

    /// L'envoi vers la liste du bloc `at`. Aucun humain ne démêlera une entrée : contrairement à [`Joined::check`], tout ou rien.
    /// `None` : sorties qui ne mènent pas à ce bloc, aucune réponse, ou une réponse illisible ou que ce chemin n'a pas demandée.
    pub fn listed(&self, graph: &Graph, at: At) -> Option<Listed> {
        let path = reached(graph, at, Screen::Block(at), self.taps.as_ref()?)?;
        let BlockKind::List { list, .. } = &graph.block(at.block)?.kind else { return None };
        let mut answers = Vec::new();
        for id in path.received {
            let BlockKind::Question { answer, .. } = &graph.block(id)?.kind else { return None };
            let Some((_, text)) = self.answers.iter().find(|(asked, _)| *asked == id) else { continue };
            answers.push((id, *answer, answer.read(text).ok()?));
        }
        let whole = !self.lost && !answers.is_empty() && answers.len() == self.answers.len();
        whole.then_some(Listed { list: *list, answers })
    }

    /// Sans version pour les vérifier (bot arrêté ou remplacé pendant la visite) : gardées comme du texte, dans les mêmes bornes.
    pub fn unverified(&self) -> Told {
        self.told(self.answers.iter().filter_map(|(id, text)| Some((*id, AnswerKind::LongText.read(text).ok()?))))
    }

    fn told(&self, kept: impl Iterator<Item = (BlockId, Answer)>) -> Told {
        let answers: Vec<_> = kept.collect();
        let lost = self.lost || answers.len() < self.answers.len();
        Told { answers, lost, ..Told::default() }
    }
}

fn taps(path: &str) -> Option<Vec<Tap>> {
    let codes = path.split('.').take(limits::BOT_PATH_TAPS_MAX + 1);
    let taps = codes.map(Tap::parse).collect::<Option<Vec<_>>>()?;
    (taps.len() <= limits::BOT_PATH_TAPS_MAX).then_some(taps)
}

/// L'intitulé de la question `id` dans chaque langue de la version, comme le visiteur l'a lu : chaque réponse citée est celle de
/// `given`, sinon le mot de remplacement. `None` : cette version ne pose pas cette question.
pub fn asked_as(graph: &Graph, id: BlockId, given: &[(BlockId, String)]) -> Option<Vec<(Locale, String)>> {
    let BlockKind::Question { text, .. } = &graph.block(id)?.kind else { return None };
    let cited = |ask: BlockId, locale: &Locale| {
        if let Some((_, value)) = given.iter().find(|(asked, _)| *asked == ask) {
            return value.clone();
        }
        match graph.block(ask).map(|b| &b.kind) {
            Some(BlockKind::Question { fallback, .. }) => {
                fallback.get(locale).map_or_default(|word| word.as_str().to_owned())
            }
            _ => String::new(),
        }
    };
    let filled = |(locale, text): &(Locale, crate::bot::Message)| {
        let word = |piece| match piece {
            Piece::Text(text) => text,
            Piece::Answer(ask) => cited(ask, locale),
        };
        (*locale, text.pieces().into_iter().map(word).collect())
    };
    Some(text.entries().iter().map(filled).collect())
}
