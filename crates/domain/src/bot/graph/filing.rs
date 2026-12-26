//! « Classer la demande » (P5-T15e, BOT §17) : ce qu'un bloc pose sur la demande de qui l'a traversé. Le visiteur n'en voit rien
//! et n'en envoie rien : le serveur le déduit du chemin rejoué.

use super::{BlockId, BlockKind, Graph};
use crate::TagId;
use crate::catalogue::CatalogueCode;
use crate::conversation::Priority;

/// Une chose par bloc. Un thème se pose par une étiquette : la demande n'a pas de thème à elle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Filing {
    Tag(TagId),
    Product(CatalogueCode),
    Priority(Priority),
}

/// Le classement d'un chemin : chaque étiquette une fois, dans l'ordre ; le dernier produit et la dernière priorité
/// rencontrés.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filed {
    pub tags: Vec<TagId>,
    pub product: Option<CatalogueCode>,
    pub priority: Option<Priority>,
}

/// Ce que posent les blocs `path`, dans l'ordre où ils ont été traversés.
pub(super) fn filed(graph: &Graph, path: &[BlockId]) -> Filed {
    let mut filed = Filed::default();
    for id in path {
        let Some(BlockKind::Mark { set, .. }) = graph.block(*id).map(|b| &b.kind) else { continue };
        match set {
            Filing::Tag(tag) => {
                if !filed.tags.contains(tag) {
                    filed.tags.push(*tag);
                }
            }
            Filing::Product(product) => filed.product = Some(product.clone()),
            Filing::Priority(priority) => filed.priority = Some(*priority),
        }
    }
    filed
}
