//! Les petits graphes d'essai (P5-T3e) : rien de perdu en route, et le geste vise le bon bloc.

use domain::Locale;
use domain::bot::Label;
use domain::bot::graph::{Block, BlockKind, GraphOp};
use testkit::bot::{relabel, single_flow, small};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn ac_p5_t3_test_graph_keeps_every_block() -> TestResult {
    let kinds = vec![BlockKind::Start { next: None }, BlockKind::Team, BlockKind::Team];
    let draft = single_flow(kinds.clone())?;
    let blocks: &[Block] = &draft.graph().flows()[0].blocks;
    assert_eq!(blocks.iter().map(|b| b.id.get()).collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(blocks.iter().map(|b| b.kind.clone()).collect::<Vec<_>>(), kinds);
    Ok(())
}

#[test]
fn ac_p5_t3_test_relabel_targets_named_button() -> TestResult {
    let draft = small("0190a0b0-0000-7000-8000-000000000001")?;
    let GraphOp::SetBlock { id, kind: BlockKind::Buttons { buttons, .. } } = relabel(&draft, 2, 1, "Autre sujet")?
    else {
        return Err("le geste doit viser le bloc à boutons".into());
    };
    assert_eq!(id.get(), 2);
    let fr = Locale::parse("fr")?;
    let labels: Vec<_> = buttons.iter().map(|b| b.label.entries().to_vec()).collect();
    assert_eq!(labels, [vec![(fr.clone(), Label::parse("Connexion")?)], vec![(fr, Label::parse("Autre sujet")?)]]);
    Ok(())
}
