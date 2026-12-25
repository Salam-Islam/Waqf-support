//! Petits graphes du bot pour les tests du stockage (textes inventés).

use domain::bot::graph::{Block, BlockId, BlockKind, Button, Flow, FlowId, FlowKind, Graph, GraphDraft, GraphOp};
use domain::bot::{Label, Message, Texts};
use domain::{Locale, ResponseId};

type Fail = Box<dyn std::error::Error>;

/// Un même texte dans chaque langue donnée.
pub fn label(langs: &[Locale], text: &str) -> Result<Texts<Label>, Fail> {
    Ok(Texts::new(langs.iter().map(|l| Ok((*l, Label::parse(text)?))).collect::<Result<_, Fail>>()?)?)
}

pub fn message(langs: &[Locale], text: &str) -> Result<Texts<Message>, Fail> {
    Ok(Texts::new(langs.iter().map(|l| Ok((*l, Message::parse(text)?))).collect::<Result<_, Fail>>()?)?)
}

/// Les blocs numérotés à partir de 1 (le premier est le Début), dans le seul parcours par défaut ; compteurs au plus juste.
pub fn single_flow(kinds: Vec<BlockKind>) -> Result<GraphDraft, Fail> {
    let next = u32::try_from(kinds.len())? + 1;
    let blocks =
        (1..next).zip(kinds).map(|(n, kind)| Ok(Block { id: BlockId::new(n)?, kind })).collect::<Result<_, Fail>>()?;
    let flow = Flow { id: FlowId::new(1)?, name: Label::parse("Accueil")?, kind: FlowKind::Default, blocks };
    Ok(GraphDraft::new(Graph::new(vec![flow])?, 0, next, 2)?)
}

/// Début (1), boutons « Connexion » et « Autre » (2), réponse citée (3), équipe (4), en français.
pub fn small(answer: &str) -> Result<GraphDraft, Fail> {
    let fr = [Locale::parse("fr")?];
    let to = |n| BlockId::new(n).map(Some);
    single_flow(vec![
        BlockKind::Start { next: to(2)? },
        BlockKind::Buttons {
            text: message(&fr, "Quel souci ?")?,
            buttons: vec![
                Button { label: label(&fr, "Connexion")?, next: to(3)? },
                Button { label: label(&fr, "Autre")?, next: to(4)? },
            ],
        },
        BlockKind::Answer(ResponseId::parse(answer)?),
        BlockKind::Team,
    ])
}

/// Geste qui change le libellé français du bouton de rang `rank` du bloc `id`, le reste gardé.
pub fn relabel(draft: &GraphDraft, id: u32, rank: usize, text: &str) -> Result<GraphOp, Fail> {
    let (id, fr) = (BlockId::new(id)?, Locale::parse("fr")?);
    let found = draft.graph().flows().iter().flat_map(|f| &f.blocks).find(|b| b.id == id).ok_or("bloc absent")?;
    let mut kind = found.kind.clone();
    if let BlockKind::Buttons { buttons, .. } = &mut kind {
        let button = buttons.get_mut(rank).ok_or("bouton absent")?;
        let mut all: Vec<_> = button.label.entries().iter().filter(|(l, _)| *l != fr).cloned().collect();
        all.push((fr, Label::parse(text)?));
        button.label = Texts::new(all)?;
    }
    Ok(GraphOp::SetBlock { id, kind })
}
