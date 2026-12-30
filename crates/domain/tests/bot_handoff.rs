//! P6-T8 (F-AI-GAPS, BOT §11) : pourquoi le bot a passé la main, et ce qui est un manque.

use domain::ResponseId;
use domain::bot::Texts;
use domain::bot::graph::walk::{At, Origin};
use domain::bot::graph::{BlockId, BlockKind, FlowId};
use domain::bot::handoff::Reason;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// AC-AI-2 : demander un humain, ou un sujet que l'équipe se réserve, n'est jamais un manque (`NotHelpful`, `Other`) ; tout le reste en est un.
#[test]
fn ac_p6_t8_intentional_handoffs_not_gaps() -> R {
    let at = At { flow: FlowId::new(1)?, block: BlockId::new(2)?, call: None };
    let answer = BlockKind::Answer(ResponseId::parse("0190a8f0-0000-7000-8000-000000000001")?);
    let buttons = BlockKind::Buttons { text: Texts::new(Vec::new())?, buttons: Vec::new() };
    let team = BlockKind::Team;
    for (origin, kind, filed, reason) in [
        (Origin::WriteTeam(at), &buttons, false, Reason::Asked),
        (Origin::WriteTeam(at), &buttons, true, Reason::Asked),
        (Origin::Solved(at), &answer, false, Reason::Asked),
        (Origin::Block(at), &team, true, Reason::Reserved),
        (Origin::Block(at), &team, false, Reason::Other),
        (Origin::Gap(at), &buttons, false, Reason::Other),
        (Origin::DontKnow(at), &buttons, false, Reason::Other),
        // Une étiquette posée en route ne dit pas que le choix cherché existait.
        (Origin::DontKnow(at), &buttons, true, Reason::Other),
        (Origin::WriteTeam(at), &answer, false, Reason::NotHelpful),
        (Origin::WriteTeam(at), &answer, true, Reason::NotHelpful),
    ] {
        assert_eq!(Reason::of(origin, kind, filed), reason, "{origin:?} {filed}");
    }
    Ok(())
}
