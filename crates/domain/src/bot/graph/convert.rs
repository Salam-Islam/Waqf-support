//! Conversion d'un plan indenté (format 1) en graphe (P5-T1e4c, ADR 0019, AC-BOT-14) : un seul parcours par défaut,
//! Début → accueil (Boutons des thèmes) → thème (Boutons des sujets) → Réponse ou Équipe. Un bloc porte le numéro de sa
//! ligne plus 2 (1 pour le Début, 2 pour l'accueil) : les chiffres par sujet se suivent d'un format à l'autre. Un
//! sujet sans réponse choisie garde une sortie sans suite : le graphe n'est pas « prêt », comme le plan. Refus, pour
//! ne rien perdre : un seul thème (l'accueil ne peut pas être un bloc Boutons d'un seul bouton), un thème de moins de
//! 2 sujets, un sujet marqué « délicat » (F-SENSITIVE-3 n'a pas encore d'équivalent dans le graphe). La marque « pour
//! tout le reste » n'est qu'un conseil : elle n'est pas portée.

use super::{Block, BlockId, BlockKind, Button, Flow, FlowId, FlowKind, Graph, GraphDraft, GraphError};
use crate::bot::{Label, Outline, TopicId, TopicKind, TopicMark};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ConvertError {
    #[error("plan sans thème")]
    Empty,
    #[error("un seul thème")]
    SingleTheme,
    #[error("sujet délicat")]
    Sensitive,
    #[error("numéro de ligne trop grand")]
    Id,
    #[error("graphe refusé : {0}")]
    Graph(GraphError),
}

fn id_of(topic: TopicId) -> Result<BlockId, ConvertError> {
    let n = topic.get().checked_add(2).ok_or(ConvertError::Id)?;
    BlockId::new(n).map_err(ConvertError::Graph)
}

/// Le graphe d'un plan, relu par [`Graph::new`], en attente à la révision 0 ; `name` nomme l'unique parcours. Le
/// prochain bloc suit le prochain numéro du plan : un numéro de sujet retiré n'est jamais rendu.
pub fn from_outline(outline: &Outline, name: Label) -> Result<GraphDraft, ConvertError> {
    let fixed = |n| BlockId::new(n).map_err(ConvertError::Graph);
    let (start, welcome) = (fixed(1)?, fixed(2)?);
    let themes = outline.themes();
    match themes.len() {
        0 => return Err(ConvertError::Empty),
        1 => return Err(ConvertError::SingleTheme),
        _ => {}
    }
    if themes.iter().flat_map(crate::bot::Theme::topics).any(|t| t.mark == TopicMark::Sensitive) {
        return Err(ConvertError::Sensitive);
    }
    let mut blocks = vec![Block { id: start, kind: BlockKind::Start { next: Some(welcome) } }];
    blocks.push(Block {
        id: welcome,
        kind: BlockKind::Buttons {
            text: outline.welcome().clone(),
            buttons: themes
                .iter()
                .map(|t| Ok(Button { label: t.label.clone(), next: Some(id_of(t.id)?) }))
                .collect::<Result<_, ConvertError>>()?,
        },
    });
    for theme in themes {
        let mut buttons = Vec::new();
        let mut ends = Vec::new();
        for topic in theme.topics() {
            let id = id_of(topic.id)?;
            let kind = match &topic.kind {
                TopicKind::Answer(response) => Some(BlockKind::Answer(*response)),
                TopicKind::Team => Some(BlockKind::Team),
                TopicKind::Unanswered => None,
            };
            buttons.push(Button { label: topic.label.clone(), next: kind.as_ref().map(|_| id) });
            ends.extend(kind.map(|kind| Block { id, kind }));
        }
        blocks.push(Block { id: id_of(theme.id)?, kind: BlockKind::Buttons { text: theme.message.clone(), buttons } });
        blocks.extend(ends);
    }
    let flow = Flow { id: FlowId::new(1).map_err(ConvertError::Graph)?, name, kind: FlowKind::Default, blocks };
    let graph = Graph::new(vec![flow]).map_err(ConvertError::Graph)?;
    let next_block = outline.next_id().checked_add(2).ok_or(ConvertError::Id)?;
    // Les numéros du plan sont tous sous son prochain numéro : le compteur couvre le graphe.
    GraphDraft::new(graph, 0, next_block, 2).map_err(|_| ConvertError::Id)
}
