//! Chiffres anonymes du bot (P5-T8a, F-BOT-10, BOT §11) : ce que la page publique dit de ses écrans, lu à la frontière. **Déclaré par le
//! visiteur** : liste fermée, bornée, et comparée au bloc par [`Subjects`]. Ni texte, ni réponse, ni rien d'une personne.

use std::collections::{BTreeMap, BTreeSet};

use super::graph::trail::VersionMark;
use super::graph::{BlockId, BlockKind, Channel, Graph};
use crate::{Locale, limits};

/// Un écran vu, ou la façon dont le visiteur l'a quitté. Vu sans suite : il est parti sans répondre.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Event {
    Shown,
    /// Vers un autre écran du bot.
    Next,
    /// « C'est réglé ».
    Solved,
    /// Vers le formulaire ; la demande n'est pas forcément envoyée.
    Team,
    /// Réponses rangées dans une liste sans demande.
    Listed,
}

impl Event {
    pub const ALL: [Self; 5] = [Self::Shown, Self::Next, Self::Solved, Self::Team, Self::Listed];

    pub fn code(self) -> &'static str {
        match self {
            Self::Shown => "shown",
            Self::Next => "next",
            Self::Solved => "solved",
            Self::Team => "team",
            Self::Listed => "listed",
        }
    }

    pub fn parse(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|event| event.code() == code)
    }
}

/// Un envoi de la page : une version, une langue, un canal, et chaque événement une seule fois.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    version: VersionMark,
    locale: Locale,
    channel: Channel,
    events: BTreeSet<(BlockId, Event)>,
}

impl Batch {
    /// `events` : « bloc.événement ». Un événement mal écrit ou hors liste est laissé de côté. `None` : version, langue ou canal
    /// illisible, ou plus de `BOT_EVENTS_MAX` événements.
    pub fn read(version: &str, locale: &str, channel: &str, events: &[String]) -> Option<Self> {
        if events.len() > limits::BOT_EVENTS_MAX {
            return None;
        }
        let (version, locale) = (VersionMark::parse(version)?, Locale::parse(locale).ok()?);
        let channel = Channel::parse(channel)?;
        let events = events.iter().filter_map(|event| one(event)).collect();
        Some(Self { version, locale, channel, events })
    }

    pub fn version(&self) -> VersionMark {
        self.version
    }
    pub fn locale(&self) -> Locale {
        self.locale
    }
    pub fn channel(&self) -> Channel {
        self.channel
    }
    pub fn events(&self) -> &BTreeSet<(BlockId, Event)> {
        &self.events
    }
}

/// Une seule écriture par événement.
fn one(input: &str) -> Option<(BlockId, Event)> {
    let (block, event) = input.split_once('.')?;
    let id = BlockId::new(block.parse().ok()?).ok()?;
    (id.get().to_string() == block).then_some((id, Event::parse(event)?))
}

/// Ce que chaque bloc d'une version peut compter : seulement ceux qui ont un écran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subjects(BTreeMap<BlockId, &'static [Event]>);

impl Subjects {
    pub fn of(graph: &Graph) -> Self {
        let blocks = graph.flows().iter().flat_map(|flow| &flow.blocks);
        Self(blocks.map(|block| (block.id, possible(&block.kind))).collect())
    }

    pub fn counts(&self, block: BlockId, event: Event) -> bool {
        self.0.get(&block).is_some_and(|possible| possible.contains(&event))
    }
}

/// Ce que ce bloc peut compter ; rien s'il n'a pas d'écran.
pub fn possible(kind: &BlockKind) -> &'static [Event] {
    match kind {
        BlockKind::Buttons { .. } | BlockKind::Question { .. } | BlockKind::Team => {
            &[Event::Shown, Event::Next, Event::Team]
        }
        BlockKind::Answer(_) => &[Event::Shown, Event::Next, Event::Solved, Event::Team],
        BlockKind::List { .. } => &[Event::Shown, Event::Next, Event::Team, Event::Listed],
        BlockKind::Start { .. }
        | BlockKind::Message { .. }
        | BlockKind::Mark { .. }
        | BlockKind::Link { .. }
        | BlockKind::Video { .. }
        | BlockKind::Image { .. }
        | BlockKind::Article { .. }
        | BlockKind::GoTo { .. }
        | BlockKind::SubEnd { .. } => &[],
    }
}
