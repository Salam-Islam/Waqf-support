//! Pourquoi le bot a passé la main à l'équipe (P6-T8, F-AI-GAPS, AC-AI-2, BOT §11) : une raison par demande, prise dans une liste
//! fermée, déduite de l'endroit d'où le visiteur a quitté le bot. Pur.

use super::graph::BlockKind;
use super::graph::walk::Origin;

/// `NotHelpful` et `Other` sont des manques : le bot aurait pu répondre, ou mieux répondre. Les autres n'en sont jamais.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// Il a demandé l'équipe sans que le bot ait répondu, ou après « C'est réglé ».
    Asked,
    /// L'équipe attend ce sujet : le bot l'a classé d'une étiquette avant de le lui passer.
    Reserved,
    /// Il a lu une réponse, puis écrit quand même.
    NotHelpful,
    /// « Je ne sais pas », ou un sujet que le bot passe à l'équipe sans même le nommer : l'« Autre demande » du plan.
    Other,
}

impl Reason {
    /// `kind` : le bloc d'où part `origin` ; `filed` : le bot a posé une étiquette sur la demande.
    pub fn of(origin: Origin, kind: &BlockKind, filed: bool) -> Self {
        match origin {
            Origin::WriteTeam(_) if matches!(kind, BlockKind::Answer(_)) => Self::NotHelpful,
            Origin::WriteTeam(_) | Origin::Solved(_) => Self::Asked,
            Origin::Block(_) if filed => Self::Reserved,
            Origin::Block(_) | Origin::DontKnow(_) | Origin::Gap(_) => Self::Other,
        }
    }
}
