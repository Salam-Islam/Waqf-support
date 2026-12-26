//! Écrans d'un parcours dans une langue, avec leurs textes (P5-T4a, BOT §3 et §9, ADR 0024) : tout ce que la page publique
//! et l'aperçu montrent, calculé en une fois par le moteur de [`super::walk`]. La page n'a donc aucune règle à suivre.
//!
//! Un écran traversé par deux chemins aux messages différents compte pour deux. Tout ou rien : un texte absent refuse le
//! parcours entier. Le poids majore ce que la page écrit ; `web` vérifie ses constantes sur le vrai gabarit.

use std::collections::BTreeMap;

use super::walk::{Arrival, At, Origin, Screen, Tap, start, step};
use super::{Block, BlockId, BlockKind, FlowId, Graph};
use crate::bot::{Message, Piece, Texts};
use crate::response::ResponseText;
use crate::richtext::{self, Inline, Line, authored_blocks};
use crate::{Locale, ResponseId, limits};

// Balises écrites autour des textes, en octets au plus : un écran, un paragraphe ou une ligne, un gras, un lien (adresse
// à part), un bouton du parcours, un bouton fixe, un bouton vers le formulaire et son adresse.
const VIEW: usize = 272;
const LINE: usize = 16;
const BOLD: usize = 17;
const LINK: usize = 64;
const OWN: usize = 48;
const FIXED: usize = 96;
const FORM: usize = 96;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// Bouton du bloc, avec son libellé.
    Own(String),
    DontKnow,
    WriteTeam,
    Solved,
    Restart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Go {
    /// Rang de l'écran dans [`Screens::views`].
    Screen(usize),
    Form(Origin),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    Question(String),
    Answer(Vec<richtext::Block>),
    /// Après « C'est réglé ».
    Solved,
    /// Le formulaire attend derrière un message, ou dès le début du parcours.
    Team,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    /// Messages traversés pour arriver ici, dans l'ordre.
    pub said: Vec<String>,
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
    /// Texte absent dans cette langue, réponse absente, ou question au visiteur et réponse citée, que la page ne
    /// sait pas encore montrer (P5-T15c).
    #[error("bloc {0:?} impossible à montrer")]
    Unshowable(BlockId),
    /// Plus de `BOT_TABLE_MAX_BYTES`.
    #[error("parcours trop lourd pour une page")]
    TooLarge,
}

/// Un écran et les messages lus avant lui.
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
    let message = |id: BlockId| blocks.get(&id).and_then(|b| said(&b.kind));
    let key = |arrival: Arrival| -> Key {
        (arrival.screen, arrival.passed.into_iter().filter(|id| message(*id).is_some()).collect())
    };
    let mut found = Found::default();
    found.rank(key(start(graph, root).ok_or(ScreensError::NoFlow)?));
    let (mut views, mut weight) = (Vec::new(), 0);
    // Finit : chaque écran pèse au moins `VIEW`, et le poids est borné.
    while let Some((screen, passed)) = found.order.get(views.len()).cloned() {
        let here = views.len();
        let said =
            |id: &BlockId| message(*id).and_then(|text| plain(text, *locale)).ok_or(ScreensError::Unshowable(*id));
        let said = passed.iter().map(said).collect::<Result<Vec<_>, _>>()?;
        let labels = match screen {
            Screen::Block(At { block, .. }) => labels(&blocks, block, *locale)?,
            Screen::Solved(_) | Screen::Team(_) => Vec::new(),
        };
        let body = match screen {
            Screen::Block(at) => body(&blocks, at.block, *locale, &answer).ok_or(ScreensError::Unshowable(at.block))?,
            Screen::Solved(_) => Body::Solved,
            Screen::Team(_) => Body::Team,
        };
        let own = labels.into_iter().enumerate().map(|(i, label)| (Tap::Choice(i), Choice::Own(label)));
        // Dans l'ordre d'affichage (BOT §3) ; `step` ne suit que ceux que l'écran montre.
        let fixed = [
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
                choices.push((choice, go));
            }
        }
        if let Screen::Team(origin) = screen {
            choices.push((Choice::WriteTeam, Go::Form(origin)));
            if here > 0 {
                choices.push((Choice::Restart, Go::Screen(0)));
            }
        }
        let view = View { said, body, choices };
        weight += weigh(&view);
        if weight > limits::BOT_TABLE_MAX_BYTES {
            return Err(ScreensError::TooLarge);
        }
        views.push(view);
    }
    Ok(Screens { views, weight })
}

/// Texte sans réponse citée : la citation ne doit jamais s'afficher telle quelle.
fn plain(text: &Texts<Message>, locale: Locale) -> Option<String> {
    let text = text.get(&locale)?;
    let cites = text.pieces().iter().any(|piece| matches!(piece, Piece::Answer(_)));
    (!cites).then(|| text.as_str().to_owned())
}

/// Texte d'un bloc traversé, montré avec l'écran qui suit.
fn said(kind: &BlockKind) -> Option<&Texts<Message>> {
    match kind {
        BlockKind::Message { text, .. } => Some(text),
        BlockKind::Start { .. }
        | BlockKind::Buttons { .. }
        | BlockKind::Answer(_)
        | BlockKind::Question { .. }
        | BlockKind::Team
        | BlockKind::Mark { .. }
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
        BlockKind::Buttons { text, .. } => plain(text, locale).map(Body::Question),
        BlockKind::Answer(id) => Some(Body::Answer(authored_blocks(&answer(*id)?.authored()))),
        BlockKind::Start { .. }
        | BlockKind::Message { .. }
        | BlockKind::Question { .. }
        | BlockKind::Team
        | BlockKind::Mark { .. }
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
        Body::Question(text) => written(text),
        Body::Answer(blocks) => blocks
            .iter()
            .map(|block| match block {
                richtext::Block::Paragraph(lines)
                | richtext::Block::Bullets(lines)
                | richtext::Block::Numbered(lines) => LINE + lines.iter().map(line).sum::<usize>(),
            })
            .sum(),
        Body::Solved | Body::Team => 0,
    };
    let choice = |(choice, go): &(Choice, Go)| {
        let label = if let Choice::Own(label) = choice { OWN + written(label) } else { FIXED };
        label + if matches!(go, Go::Form(_)) { FORM } else { 0 }
    };
    VIEW + view.said.iter().map(|text| LINE + written(text)).sum::<usize>()
        + body
        + view.choices.iter().map(choice).sum::<usize>()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Le poids à l'octet près : une borne trop basse laisserait passer une page trop lourde.
    #[test]
    fn ac_p5_t4_weight_is_exact() {
        let one = |body: Body| weigh(&View { said: Vec::new(), body, choices: Vec::new() });
        assert_eq!(one(Body::Team), 272);
        assert_eq!(one(Body::Question("a\n&".to_owned())), 272 + 1 + 16 + 5);
        let line = vec![
            Inline::Text("abc".to_owned()),
            Inline::Bold("de".to_owned()),
            Inline::Link("https://a.b".to_owned()),
            Inline::Named { label: "aide".to_owned(), url: "https://a.b/c".to_owned() },
        ];
        let written = 16 + 3 + (17 + 2) + (64 + 2 * 11) + (64 + 4 + 13);
        assert_eq!(one(Body::Answer(vec![richtext::Block::Paragraph(vec![line.clone()])])), 272 + 16 + written);
        assert_eq!(one(Body::Answer(vec![richtext::Block::Bullets(vec![line.clone(), line])])), 272 + 16 + 2 * written);

        let at = At { flow: FlowId::new(1).unwrap(), block: BlockId::new(2).unwrap(), call: None };
        let view = View {
            said: vec!["Bien".to_owned(), "Oui".to_owned()],
            body: Body::Question("Quoi".to_owned()),
            choices: vec![
                (Choice::Own("Non".to_owned()), Go::Screen(0)),
                (Choice::Own("Si".to_owned()), Go::Form(Origin::DontKnow(at))),
                (Choice::Restart, Go::Screen(0)),
                (Choice::WriteTeam, Go::Form(Origin::WriteTeam(at))),
            ],
        };
        let choices = (48 + 3) + (48 + 2 + 96) + 96 + (96 + 96);
        assert_eq!(weigh(&view), 272 + (16 + 4) + (16 + 3) + 4 + choices);
    }
}
