//! Écrans d'un parcours dans une langue, avec leurs textes (P5-T4a, BOT §3 et §9, ADR 0024) : tout ce que la page publique
//! et l'aperçu montrent, calculé en une fois par le moteur de [`super::walk`]. La page n'a donc aucune règle à suivre.
//!
//! Un écran traversé par deux chemins aux messages différents compte pour deux. Tout ou rien : un texte absent refuse le
//! parcours entier. Le poids majore ce que la page écrit ; `web` vérifie ses constantes sur le vrai gabarit.

use std::collections::BTreeMap;

use super::walk::{Arrival, At, Origin, Screen, Tap, start, step};
use super::{AnswerKind, Block, BlockId, BlockKind, FlowId, Graph};
use crate::bot::{Label, Message, Piece, Texts};
use crate::response::{LinkParts, ResponseText};
use crate::richtext::{self, Inline, Line, authored_blocks};
use crate::youtube::YouTube;
use crate::{ArticleId, ArticleImageId, Locale, ResponseId, limits};

// Balises écrites autour des textes, en octets au plus : un écran, un paragraphe ou une ligne, un gras, un lien (adresse
// à part), un bouton du parcours, un bouton fixe, un bouton vers le formulaire et ce qu'il dit du parcours, la place d'une
// réponse du visiteur, le champ d'une question et ses aides, l'envoi vers une liste et ses phrases,
// un bloc Lien ou Vidéo, une image (adresse comprise), une carte d'article (langue comprise).
const VIEW: usize = 296;
const LINE: usize = 16;
const BOLD: usize = 17;
const LINK: usize = 64;
const OWN: usize = 48;
const FIXED: usize = 96;
const FORM: usize = 96;
const CITE: usize = 40;
const ASK: usize = 900;
const LIST: usize = 1600;
const OUTSIDE: usize = 128;
const IMAGE: usize = 160;
const ARTICLE: usize = 128;
/// Une carte à sa plus grande taille : ses deux adresses, puis titre et résumé faits de caractères à échapper. Elle est lue
/// après ce calcul, donc un article corrigé ne rend jamais la page trop lourde.
const CARD: usize = ARTICLE
    + 2 * limits::ARTICLE_SLUG_MAX_BYTES
    + 5 * (limits::ARTICLE_TITLE_MAX_CHARS + limits::HELP_DESCRIPTION_MAX_CHARS);

/// Morceau d'un texte à montrer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Word {
    Text(String),
    /// La réponse à la question du bloc `ask`, ou `fallback` si le chemin suivi n'en a pas.
    Answer {
        ask: BlockId,
        answer: AnswerKind,
        fallback: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// Bouton du bloc, avec son rang et son libellé.
    Own(usize, String),
    /// « Continuer », après une question.
    Received,
    /// « Passer » une question.
    Skipped,
    DontKnow,
    WriteTeam,
    Solved,
    Restart,
    /// « Écrire à l'équipe » sur l'écran qui y mène déjà : ce n'est pas une sortie de plus.
    Form,
}

impl Choice {
    /// La sortie prise, comme `trail::replay` la suit ; `None` : la suite des sorties repart du début, ou reste la même.
    pub fn tap(&self) -> Option<Tap> {
        match self {
            Self::Own(rank, _) => Some(Tap::Choice(*rank)),
            Self::Received => Some(Tap::Received),
            Self::Skipped => Some(Tap::Skipped),
            Self::DontKnow => Some(Tap::DontKnow),
            Self::WriteTeam => Some(Tap::WriteTeam),
            Self::Solved => Some(Tap::Solved),
            Self::Restart | Self::Form => None,
        }
    }

    /// [`Choice::tap`], tel que la page l'écrit.
    pub fn code(&self) -> Option<String> {
        self.tap().and_then(Tap::code)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Go {
    /// Rang de l'écran dans [`Screens::views`].
    Screen(usize),
    Form(Origin),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    /// Texte d'un bloc Boutons.
    Buttons(Vec<Word>),
    /// Question au visiteur : le bloc qui la pose, la forme de la réponse, l'intitulé.
    Question { id: BlockId, answer: AnswerKind, text: Vec<Word> },
    /// Le libellé que touche le visiteur pour y venir, s'il est le même par tous les chemins, et le texte de la réponse.
    Answer(Option<String>, Vec<richtext::Block>),
    /// Les réponses à relire et à envoyer vers une liste, puis ce remerciement.
    List(Vec<Word>),
    /// Après « C'est réglé ».
    Solved,
    /// Le formulaire attend derrière un message, ou dès le début du parcours.
    Team,
}

/// Ce que montre un bloc traversé, avant l'écran qui suit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    Text(Vec<Word>),
    /// Le libellé, et le site où il mène.
    Link(String, LinkParts),
    Video(String, YouTube),
    /// L'image, et ce qu'elle dit à qui ne la voit pas.
    Image(ArticleImageId, String),
    /// L'original de l'article : sa carte se lit à part, et peut manquer.
    Article(ArticleId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    /// Le bloc que cet écran montre, celui que comptent les chiffres (`bot::count`). Après « C'est réglé », la réponse quittée.
    pub block: BlockId,
    /// Les blocs montrés ici, dans l'ordre ; ni « C'est réglé » ni le formulaire n'en ont un à eux.
    pub blocks: Vec<BlockId>,
    /// Messages, liens, vidéos, images et articles traversés pour arriver ici, dans l'ordre.
    pub said: Vec<Said>,
    pub body: Body,
    pub choices: Vec<(Choice, Go)>,
}

/// Les écrans d'un parcours, le premier en tête.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screens {
    views: Vec<View>,
    weight: usize,
}

impl Screens {
    pub fn views(&self) -> &[View] {
        &self.views
    }
    /// Octets que la page écrit pour ces écrans, au plus.
    pub fn weight(&self) -> usize {
        self.weight
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ScreensError {
    #[error("parcours inconnu ou sous-parcours")]
    NoFlow,
    /// Texte absent dans cette langue, réponse de la bibliothèque absente, ou citation d'une question qui n'existe pas.
    #[error("bloc {0:?} impossible à montrer")]
    Unshowable(BlockId),
    /// Plus de `BOT_TABLE_MAX_BYTES`, ou de `BOT_SCREEN_IMAGES_MAX` images avec un même écran.
    #[error("parcours trop lourd pour une page")]
    TooLarge,
}

/// Un écran et ce qui se montre avant lui.
type Key = (Screen, Vec<BlockId>);

/// Écrans découverts : chacun n'entre qu'une fois.
#[derive(Default)]
struct Found {
    order: Vec<Key>,
    rank: BTreeMap<Key, usize>,
}

impl Found {
    fn rank(&mut self, key: Key) -> usize {
        let next = self.order.len();
        *self.rank.entry(key).or_insert_with_key(|key| {
            self.order.push(key.clone());
            next
        })
    }
}

/// Les écrans du parcours `root` dans `locale` ; `answer` donne le texte d'une réponse dans cette langue.
pub fn screens<'a>(
    graph: &Graph,
    root: FlowId,
    locale: &Locale,
    answer: impl Fn(ResponseId) -> Option<&'a ResponseText>,
) -> Result<Screens, ScreensError> {
    let blocks: BTreeMap<BlockId, &Block> = graph.flows().iter().flat_map(|f| &f.blocks).map(|b| (b.id, b)).collect();
    let shown = |id: &BlockId| blocks.get(id).is_some_and(|b| shows(&b.kind));
    let key = |arrival: Arrival| -> Key { (arrival.screen, arrival.passed.into_iter().filter(shown).collect()) };
    let mut found = Found::default();
    found.rank(key(start(graph, root).ok_or(ScreensError::NoFlow)?));
    let (mut views, mut weight) = (Vec::new(), 0);
    // Le bouton de l'équipe qui mène à chaque écran ; aucun si un chemin y va autrement ou par un autre libellé.
    let mut names: BTreeMap<usize, Option<String>> = BTreeMap::from([(0, None)]);
    // Finit : chaque écran pèse au moins `VIEW`, et le poids est borné.
    while let Some((screen, passed)) = found.order.get(views.len()).cloned() {
        let here = views.len();
        let one = |id: &BlockId| said(&blocks, *id, *locale).ok_or(ScreensError::Unshowable(*id));
        let said = passed.iter().map(one).collect::<Result<Vec<_>, _>>()?;
        let labels = match screen {
            Screen::Block(At { block, .. }) => labels(&blocks, block, *locale)?,
            Screen::Solved(_) | Screen::Team(_) => Vec::new(),
        };
        let body = match screen {
            Screen::Block(at) => body(&blocks, at.block, *locale, &answer).ok_or(ScreensError::Unshowable(at.block))?,
            Screen::Solved(_) => Body::Solved,
            Screen::Team(_) => Body::Team,
        };
        let own = labels.into_iter().enumerate().map(|(i, label)| (Tap::Choice(i), Choice::Own(i, label)));
        // Dans l'ordre d'affichage (BOT §3) ; `step` ne suit que ceux que l'écran montre.
        let fixed = [
            (Tap::Received, Choice::Received),
            (Tap::Skipped, Choice::Skipped),
            (Tap::DontKnow, Choice::DontKnow),
            (Tap::Solved, Choice::Solved),
            (Tap::WriteTeam, Choice::WriteTeam),
            (Tap::Restart, Choice::Restart),
        ];
        let mut choices = Vec::new();
        for (tap, choice) in own.chain(fixed) {
            let Some(arrival) = step(graph, root, screen, tap) else { continue };
            let go = match key(arrival) {
                (Screen::Team(origin), passed) if passed.is_empty() => Go::Form(origin),
                next => Go::Screen(found.rank(next)),
            };
            if go != Go::Screen(here) {
                if let Go::Screen(to) = go {
                    let label = if let Choice::Own(_, label) = &choice { Some(label.clone()) } else { None };
                    let name = names.entry(to).or_insert_with(|| label.clone());
                    if *name != label {
                        *name = None;
                    }
                }
                choices.push((choice, go));
            }
        }
        if let Screen::Team(origin) = screen {
            choices.push((Choice::Form, Go::Form(origin)));
            if here > 0 {
                choices.push((Choice::Restart, Go::Screen(0)));
            }
        }
        let block = match screen {
            Screen::Block(at) | Screen::Solved(at) => at.block,
            Screen::Team(origin) => origin.at().block,
        };
        let own = if let Screen::Block(at) = screen { Some(at.block) } else { None };
        let view = View { block, blocks: passed.into_iter().chain(own).collect(), said, body, choices };
        weight += weigh(&view);
        let images = view.said.iter().filter(|said| matches!(said, Said::Image(..))).count();
        if weight > limits::BOT_TABLE_MAX_BYTES || images > limits::BOT_SCREEN_IMAGES_MAX {
            return Err(ScreensError::TooLarge);
        }
        views.push(view);
    }
    for (rank, view) in views.iter_mut().enumerate() {
        if let Body::Answer(title, _) = &mut view.body {
            let says = |name: &String| name.chars().count() >= limits::BOT_ANSWER_TITLE_MIN_CHARS;
            *title = names.remove(&rank).flatten().filter(says);
            weight += title.as_deref().map_or(0, written);
        }
    }
    if weight > limits::BOT_TABLE_MAX_BYTES {
        return Err(ScreensError::TooLarge);
    }
    Ok(Screens { views, weight })
}

/// Un texte et la place de chaque réponse qu'il cite. `None` : absent dans cette langue, ou question citée introuvable.
fn phrase(blocks: &BTreeMap<BlockId, &Block>, text: &Texts<Message>, locale: Locale) -> Option<Vec<Word>> {
    let word = |piece: Piece| match piece {
        Piece::Text(text) => Some(Word::Text(text)),
        Piece::Answer(ask) => {
            let BlockKind::Question { answer, fallback, .. } = &blocks.get(&ask)?.kind else { return None };
            let fallback = fallback.get(&locale).map_or_default(|word| word.as_str().to_owned());
            Some(Word::Answer { ask, answer: *answer, fallback })
        }
    };
    text.get(&locale)?.pieces().into_iter().map(word).collect()
}

/// Un bloc traversé qui se montre avec l'écran qui suit.
fn shows(kind: &BlockKind) -> bool {
    match kind {
        BlockKind::Message { .. }
        | BlockKind::Link { .. }
        | BlockKind::Video { .. }
        | BlockKind::Image { .. }
        | BlockKind::Article { .. } => true,
        BlockKind::Start { .. }
        | BlockKind::Buttons { .. }
        | BlockKind::Answer(_)
        | BlockKind::Question { .. }
        | BlockKind::Team
        | BlockKind::Mark { .. }
        | BlockKind::List { .. }
        | BlockKind::GoTo { .. }
        | BlockKind::SubEnd { .. } => false,
    }
}

/// Ce que montre ce bloc. `None` : rien, ou texte impossible à montrer dans cette langue.
fn said(blocks: &BTreeMap<BlockId, &Block>, id: BlockId, locale: Locale) -> Option<Said> {
    let label = |text: &Texts<Label>| text.get(&locale).map(|label| label.as_str().to_owned());
    match &blocks.get(&id)?.kind {
        BlockKind::Message { text, .. } => phrase(blocks, text, locale).map(Said::Text),
        BlockKind::Link { text, to, .. } => Some(Said::Link(label(text)?, to.clone())),
        BlockKind::Video { title, video, .. } => Some(Said::Video(label(title)?, video.clone())),
        BlockKind::Image { image, text, .. } => Some(Said::Image(*image, text.get(&locale)?.as_str().to_owned())),
        BlockKind::Article { article, .. } => Some(Said::Article(*article)),
        BlockKind::Start { .. }
        | BlockKind::Buttons { .. }
        | BlockKind::Answer(_)
        | BlockKind::Question { .. }
        | BlockKind::Team
        | BlockKind::Mark { .. }
        | BlockKind::List { .. }
        | BlockKind::GoTo { .. }
        | BlockKind::SubEnd { .. } => None,
    }
}

fn labels(blocks: &BTreeMap<BlockId, &Block>, id: BlockId, locale: Locale) -> Result<Vec<String>, ScreensError> {
    let label = |b: &super::Button| b.label.get(&locale).map(|l| l.as_str().to_owned());
    let buttons = blocks.get(&id).map_or(&[][..], |b| b.kind.buttons());
    buttons.iter().map(|b| label(b).ok_or(ScreensError::Unshowable(id))).collect()
}

fn body<'a>(
    blocks: &BTreeMap<BlockId, &Block>,
    id: BlockId,
    locale: Locale,
    answer: impl Fn(ResponseId) -> Option<&'a ResponseText>,
) -> Option<Body> {
    match &blocks.get(&id)?.kind {
        BlockKind::Buttons { text, .. } => phrase(blocks, text, locale).map(Body::Buttons),
        BlockKind::Question { answer, text, .. } => {
            Some(Body::Question { id, answer: *answer, text: phrase(blocks, text, locale)? })
        }
        BlockKind::List { thanks, .. } => phrase(blocks, thanks, locale).map(Body::List),
        BlockKind::Answer(id) => Some(Body::Answer(None, authored_blocks(&answer(*id)?.authored()))),
        BlockKind::Start { .. }
        | BlockKind::Message { .. }
        | BlockKind::Team
        | BlockKind::Mark { .. }
        | BlockKind::Link { .. }
        | BlockKind::Video { .. }
        | BlockKind::Image { .. }
        | BlockKind::Article { .. }
        | BlockKind::GoTo { .. }
        | BlockKind::SubEnd { .. } => None,
    }
}

/// Octets d'un texte écrit dans la page : cinq pour un caractère échappé, `<br>` pour un retour à la ligne.
fn written(text: &str) -> usize {
    let one = |c: char| match c {
        '&' | '<' | '>' | '"' | '\'' => 5,
        '\n' => LINE,
        _ => c.len_utf8(),
    };
    text.chars().map(one).sum()
}

/// Une réponse citée compte à sa longueur maximale : le visiteur peut l'écrire, et la page la tient alors.
fn phrase_weight(words: &[Word]) -> usize {
    let one = |word: &Word| match word {
        Word::Text(text) => written(text),
        Word::Answer { answer, fallback, .. } => CITE + written(fallback).max(answer.max_bytes()),
    };
    words.iter().map(one).sum()
}

fn weigh(view: &View) -> usize {
    let line = |line: &Line| {
        let part = |part: &Inline| match part {
            Inline::Text(text) => written(text),
            Inline::Bold(text) => BOLD + written(text),
            Inline::Link(url) => LINK + 2 * written(url),
            Inline::Named { label, url } => LINK + written(label) + written(url),
        };
        LINE + line.iter().map(part).sum::<usize>()
    };
    let body = match &view.body {
        Body::Buttons(text) => phrase_weight(text),
        Body::Question { text, .. } => ASK + phrase_weight(text),
        Body::List(thanks) => LIST + phrase_weight(thanks),
        Body::Answer(name, blocks) => {
            let block = |block: &richtext::Block| match block {
                richtext::Block::Paragraph(lines)
                | richtext::Block::Bullets(lines)
                | richtext::Block::Numbered(lines) => LINE + lines.iter().map(line).sum::<usize>(),
            };
            name.as_deref().map_or(0, written) + blocks.iter().map(block).sum::<usize>()
        }
        Body::Solved | Body::Team => 0,
    };
    let choice = |(choice, go): &(Choice, Go)| {
        let label = if let Choice::Own(_, label) = choice { OWN + written(label) } else { FIXED };
        label + if matches!(go, Go::Form(_)) { FORM } else { 0 }
    };
    let said = |said: &Said| match said {
        Said::Text(text) => LINE + phrase_weight(text),
        Said::Link(text, to) => OUTSIDE + written(text) + to.url().len() + to.host().len(),
        Said::Video(title, video) => {
            OUTSIDE + written(title) + video.url().len() + video.clock().map_or(0, |c| c.len())
        }
        Said::Image(_, text) => IMAGE + written(text),
        Said::Article(_) => CARD,
    };
    VIEW + view.said.iter().map(said).sum::<usize>() + body + view.choices.iter().map(choice).sum::<usize>()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn says(text: &str) -> Vec<Word> {
        vec![Word::Text(text.to_owned())]
    }

    /// Le poids à l'octet près : une borne trop basse laisserait passer une page trop lourde.
    #[test]
    fn ac_p5_t4_weight_is_exact() {
        let block = BlockId::new(2).unwrap();
        let one = |body: Body| weigh(&View { block, blocks: Vec::new(), said: Vec::new(), body, choices: Vec::new() });
        assert_eq!(one(Body::Team), 296);
        assert_eq!(one(Body::Buttons(says("a\n&"))), 296 + 1 + 16 + 5);
        let cited = |answer, fallback: &str| Word::Answer {
            ask: BlockId::new(3).unwrap(),
            answer,
            fallback: fallback.to_owned(),
        };
        let long = &"m".repeat(60);
        let text = vec![cited(AnswerKind::Number, long), cited(AnswerKind::ShortText, long)];
        assert_eq!(one(Body::Buttons(text)), 296 + (40 + 60) + (40 + 480));
        let id = BlockId::new(2).unwrap();
        assert_eq!(one(Body::Question { id, answer: AnswerKind::Date, text: says("Quand ?") }), 296 + 900 + 7);
        let line = vec![
            Inline::Text("abc".to_owned()),
            Inline::Bold("de".to_owned()),
            Inline::Link("https://a.b".to_owned()),
            Inline::Named { label: "aide".to_owned(), url: "https://a.b/c".to_owned() },
        ];
        let written = 16 + 3 + (17 + 2) + (64 + 2 * 11) + (64 + 4 + 13);
        assert_eq!(one(Body::Answer(None, vec![richtext::Block::Paragraph(vec![line.clone()])])), 296 + 16 + written);
        let bullets = vec![richtext::Block::Bullets(vec![line.clone(), line])];
        assert_eq!(one(Body::Answer(Some("À <b".to_owned()), bullets)), 296 + (2 + 1 + 5 + 1) + 16 + 2 * written);

        let at = At { flow: FlowId::new(1).unwrap(), block: BlockId::new(2).unwrap(), call: None };
        let view = View {
            block: at.block,
            blocks: Vec::new(),
            said: vec![
                Said::Text(says("Bien")),
                Said::Link("L'aide".to_owned(), LinkParts::parse("https://a.org/b").unwrap()),
                Said::Video("Voir".to_owned(), YouTube::parse("https://youtu.be/dQw4w9_Wg-Q?t=90").unwrap()),
                Said::Image(
                    ArticleImageId::parse("0193b5f0-0000-7000-8000-0000000000c1").unwrap(),
                    "Écran \"noir\"".to_owned(),
                ),
                Said::Article(ArticleId::parse("0193b5f0-0000-7000-8000-0000000000a1").unwrap()),
            ],
            body: Body::Buttons(says("Quoi")),
            choices: vec![
                (Choice::Own(0, "Non".to_owned()), Go::Screen(0)),
                (Choice::Own(1, "Si".to_owned()), Go::Form(Origin::DontKnow(at))),
                (Choice::Restart, Go::Screen(0)),
                (Choice::WriteTeam, Go::Form(Origin::WriteTeam(at))),
            ],
        };
        let choices = (48 + 3) + (48 + 2 + 96) + 96 + (96 + 96);
        assert_eq!(
            weigh(&view),
            296 + (16 + 4) + (128 + 10 + 15 + 5) + (128 + 4 + 49 + 4) + (160 + 11 + 2 * 5) + 1_838 + 4 + choices
        );
    }
}
