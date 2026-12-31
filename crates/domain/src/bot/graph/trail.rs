//! D'où vient, dans le bot, la demande d'un visiteur (P5-T4c2, F-BOT-4, BOT §9) : la version suivie et le dernier bloc, tels
//! que le lien vers le formulaire les porte. **Déclaré par le visiteur** : rien ici ne prouve qu'il a suivi le parcours ;
//! [`way`] dit seulement si un visiteur a pu en venir, et par où au plus court. [`replay`] suit au contraire chaque sortie prise : deux chemins qui
//! se rejoignent y restent distincts (ADR 0027 §5). Aucun texte, aucun identifiant de personne.

use std::collections::BTreeMap;

use super::table::taps;
use super::walk::{Arrival, At, Origin, Screen, Tap, start, step};
use super::{Block, BlockId, BlockKind, Filing, FlowId, Graph};
use crate::bot::{Label, Texts};

/// Début de l'empreinte de l'enregistrement d'une version : la désigne sans dire son numéro au public.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VersionMark([u8; 8]);

impl VersionMark {
    /// `None` : empreinte trop courte.
    pub fn of(record_digest: &[u8]) -> Option<Self> {
        record_digest.first_chunk().copied().map(Self)
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Seize chiffres hexadécimaux.
    pub fn encode(self) -> String {
        format!("{:016x}", u64::from_be_bytes(self.0))
    }

    /// Seule l'écriture exacte de [`VersionMark::encode`].
    pub fn parse(input: &str) -> Option<Self> {
        let mark = Self(u64::from_str_radix(input, 16).ok()?.to_be_bytes());
        (mark.encode() == input).then_some(mark)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trail {
    pub version: VersionMark,
    pub origin: Origin,
}

impl Trail {
    /// « empreinte.parcours.bloc.appel.sorte », pour une adresse web : chiffres, lettres et points.
    pub fn encode(&self) -> String {
        format!("{}.{}", self.version.encode(), self.origin.code())
    }

    /// Seule l'écriture exacte de [`Trail::encode`] ; tout le reste est inconnu.
    pub fn parse(input: &str) -> Option<Self> {
        let (mark, origin) = input.split_once('.')?;
        Some(Self { version: VersionMark::parse(mark)?, origin: Origin::parse(origin)? })
    }
}

impl Tap {
    /// Une sortie prise, telle que la page l'écrit dans la suite qu'elle envoie avec la demande : le rang d'un bouton, ou une
    /// lettre. `None` : « Retour au début », qui n'y figure jamais (voir [`replay`]).
    pub fn code(self) -> Option<String> {
        let letter = match self {
            Self::Choice(rank) => return Some(rank.to_string()),
            Self::Received => "r",
            Self::Skipped => "p",
            Self::DontKnow => "d",
            Self::WriteTeam => "w",
            Self::Solved => "s",
            Self::Restart => return None,
        };
        Some(letter.to_owned())
    }

    /// Seule l'écriture exacte de [`Tap::code`].
    pub fn parse(input: &str) -> Option<Self> {
        let tap = match input {
            "r" => Self::Received,
            "p" => Self::Skipped,
            "d" => Self::DontKnow,
            "w" => Self::WriteTeam,
            "s" => Self::Solved,
            rank => Self::Choice(rank.parse().ok()?),
        };
        (tap.code().as_deref() == Some(input)).then_some(tap)
    }
}

impl At {
    /// « parcours.bloc.appel », `0` sans appel.
    pub fn code(self) -> String {
        format!("{}.{}.{}", self.flow.get(), self.block.get(), self.call.map_or(0, BlockId::get))
    }
}

impl Origin {
    pub fn at(self) -> At {
        match self {
            Self::Block(at) | Self::WriteTeam(at) | Self::DontKnow(at) | Self::Solved(at) | Self::Gap(at) => at,
        }
    }

    /// « parcours.bloc.appel.sorte », `0` sans appel : ce que la base garde.
    pub fn code(self) -> String {
        let kind = match self {
            Self::Block(_) => 'b',
            Self::WriteTeam(_) => 'w',
            Self::DontKnow(_) => 'd',
            Self::Solved(_) => 's',
            Self::Gap(_) => 'g',
        };
        format!("{}.{kind}", self.at().code())
    }

    /// Seule l'écriture exacte de [`Origin::code`].
    pub fn parse(input: &str) -> Option<Self> {
        let mut parts = input.split('.');
        let mut number = || parts.next()?.parse::<u32>().ok();
        let (flow, block, call) = (FlowId::new(number()?).ok()?, BlockId::new(number()?).ok()?, number()?);
        let at = At { flow, block, call: BlockId::new(call).ok() };
        let origin = match parts.next()? {
            "b" => Self::Block(at),
            "w" => Self::WriteTeam(at),
            "d" => Self::DontKnow(at),
            "s" => Self::Solved(at),
            "g" => Self::Gap(at),
            _ => return None,
        };
        (origin.code() == input).then_some(origin)
    }
}

/// Chemin d'un visiteur : l'écran où il s'arrête, et les blocs montrés, dits ou posés (Classer) jusque-là, dans l'ordre. Un
/// bloc d'un sous-parcours suivi deux fois y est deux fois.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Path {
    pub screen: Screen,
    pub blocks: Vec<BlockId>,
    /// Questions auxquelles il a répondu : « Continuer », pas « Passer ».
    pub received: Vec<BlockId>,
    /// Boutons du bot choisis : leur bloc et leur rang.
    pub chosen: Vec<(BlockId, usize)>,
}

impl Path {
    fn reach(&mut self, arrival: Arrival) {
        self.blocks.extend(arrival.passed);
        if let Screen::Block(at) = arrival.screen {
            self.blocks.push(at.block);
        }
        self.screen = arrival.screen;
    }
}

/// Rejoue la suite des sorties prises depuis le début du parcours `root`. `None` : parcours que personne ne peut
/// choisir, ou sortie que l'écran ne montrait pas (suite forgée, ou d'une autre version). « Retour au début » n'y figure
/// jamais : la page raccourcit la suite. S'arrête donc après `BOT_PATH_SCREENS_MAX` + 1 sorties au plus, quelle que
/// soit la longueur reçue.
pub fn replay(graph: &Graph, root: FlowId, taps: &[Tap]) -> Option<Path> {
    let first = start(graph, root)?;
    let mut path = Path { screen: first.screen, blocks: Vec::new(), received: Vec::new(), chosen: Vec::new() };
    path.reach(first);
    for tap in taps {
        if *tap == Tap::Restart {
            return None;
        }
        let next = step(graph, root, path.screen, *tap)?;
        match (path.screen, tap) {
            (Screen::Block(at), Tap::Received) => path.received.push(at.block),
            (Screen::Block(at), Tap::Choice(rank)) => path.chosen.push((at.block, *rank)),
            _ => {}
        }
        path.reach(next);
    }
    Some(path)
}

/// Le chemin `taps`. `None` : il ne mène pas au formulaire par `origin`.
pub(super) fn followed(graph: &Graph, origin: Origin, taps: &[Tap]) -> Option<Path> {
    reached(graph, origin.at(), Screen::Team(origin), taps)
}

/// Le chemin `taps` jusqu'à `screen`, montré en `at`. `None` : il ne s'y arrête pas.
pub(super) fn reached(graph: &Graph, at: At, screen: Screen, taps: &[Tap]) -> Option<Path> {
    let path = replay(graph, root(graph, at)?, taps)?;
    (path.screen == screen).then_some(path)
}

/// Le parcours choisi : celui du bloc ou, dans un sous-parcours, celui du bloc qui l'appelle.
fn root(graph: &Graph, at: At) -> Option<FlowId> {
    match at.call {
        None => Some(at.flow),
        Some(call) => Some(graph.flows().iter().find(|f| f.blocks.iter().any(|b| b.id == call))?.id),
    }
}

/// Les écrans et les boutons qui mènent au formulaire par `origin`, au plus court, dans l'ordre. `None` : aucun visiteur n'a pu
/// en venir (origine forgée, ou d'une autre version). Finit : chaque écran n'entre qu'une fois, et une version mise en ligne a
/// peu d'écrans (`BOT_TABLE_MAX_BYTES`).
fn shortest(graph: &Graph, root: FlowId, origin: Origin) -> Option<Vec<(Screen, Tap)>> {
    let first = start(graph, root)?.screen;
    let mut before: BTreeMap<Screen, Option<(Screen, Tap)>> = BTreeMap::from([(first, None)]);
    let mut todo = vec![first];
    let mut rank = 0;
    while let Some(screen) = todo.get(rank).copied() {
        rank += 1;
        if screen == Screen::Team(origin) {
            break;
        }
        for tap in taps() {
            let Some(next) = step(graph, root, screen, tap).map(|arrival| arrival.screen) else { continue };
            before.entry(next).or_insert_with(|| {
                todo.push(next);
                Some((screen, tap))
            });
        }
    }
    let mut steps = Vec::new();
    let mut here = before.get(&Screen::Team(origin))?;
    while let Some(taken) = here {
        steps.push(*taken);
        here = before.get(&taken.0)?;
    }
    steps.reverse();
    Some(steps)
}

/// Les boutons du bot sur le plus court chemin : pour dire comment on y vient, jamais ce qu'un visiteur a fait (voir
/// [`chosen`]). `None` : aucun visiteur n'a pu en venir.
pub fn way(graph: &Graph, origin: Origin) -> Option<Vec<&Texts<Label>>> {
    let mut labels = Vec::new();
    for (screen, tap) in shortest(graph, root(graph, origin.at())?, origin)? {
        if let (Screen::Block(at), Tap::Choice(rank)) = (screen, tap) {
            labels.push(label(graph, at.block, rank)?);
        }
    }
    Some(labels)
}

/// Une étiquette est posée sur ce chemin (« Classer la demande »), même si elle est archivée depuis. `false` aussi si personne n'a pu
/// en venir.
pub fn tagged(graph: &Graph, origin: Origin) -> bool {
    let Some(root) = root(graph, origin.at()) else { return false };
    let Some(taken) = shortest(graph, root, origin) else { return false };
    let steps = taken.into_iter().filter_map(|(screen, tap)| step(graph, root, screen, tap));
    let tag = |block: &Block| matches!(block.kind, BlockKind::Mark { set: Filing::Tag(_), .. });
    start(graph, root)
        .into_iter()
        .chain(steps)
        .flat_map(|arrival| arrival.passed)
        .any(|id| graph.block(id).is_some_and(tag))
}

/// Les boutons du bot que le visiteur a choisis, dans l'ordre, selon les sorties prises `taps`. `None` : elles ne mènent pas au
/// formulaire par `origin`, le chemin n'est pas connu.
pub fn chosen<'a>(graph: &'a Graph, origin: Origin, taps: &[Tap]) -> Option<Vec<&'a Texts<Label>>> {
    let path = followed(graph, origin, taps)?;
    path.chosen.into_iter().map(|(block, rank)| label(graph, block, rank)).collect()
}

/// Le dernier bloc que le visiteur a lu avant le formulaire. Le bloc Équipe et un classement ne disent rien. Chemin inconnu :
/// l'écran d'où il est venu écrire, s'il en a un. `None` : il n'a rien lu, ou cela ne se sait pas.
pub fn last_read(graph: &Graph, origin: Origin, taps: &[Tap]) -> Option<BlockId> {
    let told = |id: &BlockId| {
        graph.block(*id).is_some_and(|block| !matches!(block.kind, BlockKind::Mark { .. } | BlockKind::Team))
    };
    match followed(graph, origin, taps) {
        Some(path) => path.blocks.into_iter().rev().find(told),
        None => Some(origin.at().block).filter(told),
    }
}

fn label(graph: &Graph, block: BlockId, rank: usize) -> Option<&Texts<Label>> {
    graph.block(block)?.kind.buttons().get(rank).map(|button| &button.label)
}
