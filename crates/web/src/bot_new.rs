//! Un bloc neuf du bot (P5-T7b, BOT §17) : ce que la palette sait ajouter, et comment chaque sorte arrive. Un bloc arrive sans
//! texte : la vérification dit ce qu'il reste à écrire. Ce qui mène ailleurs demande son adresse d'abord. Pur.

use std::collections::BTreeSet;

use domain::bot::Texts;
use domain::bot::graph::{AnswerKind, AnswerName, BlockKind, Button, Graph, Skip};
use domain::limits;
use domain::response::AllowedLinks;

use crate::bot_fields::{Refused, link, video};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum New {
    Message,
    Question,
    Buttons,
    Link,
    Video,
    Team,
}

impl New {
    pub(crate) const ALL: [Self; 6] =
        [Self::Message, Self::Buttons, Self::Question, Self::Link, Self::Video, Self::Team];

    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::Question => "question",
            Self::Buttons => "buttons",
            Self::Link => "link",
            Self::Video => "video",
            Self::Team => "team",
        }
    }

    pub(crate) fn parse(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|new| new.code() == code)
    }

    /// Icône, nom, et à quoi il sert.
    pub(crate) fn face(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Message => ("block-message", "canvas-block-message", "new-message"),
            Self::Question => ("block-question", "canvas-block-question", "new-question"),
            Self::Buttons => ("block-buttons", "canvas-block-buttons", "new-buttons"),
            Self::Link => ("link", "canvas-block-link", "new-link"),
            Self::Video => ("block-video", "canvas-block-video", "new-video"),
            Self::Team => ("mail", "canvas-block-team", "new-team"),
        }
    }

    pub(crate) fn wants_address(self) -> bool {
        matches!(self, Self::Link | Self::Video)
    }

    /// Le parcours finit là : rien ne se pose après, donc jamais entre deux blocs.
    pub(crate) fn ends(self) -> bool {
        matches!(self, Self::Team)
    }

    /// `name` : le nom d'une réponse dans la langue de l'écran, numéroté s'il est pris.
    pub(crate) fn block(
        self,
        address: &str,
        name: &str,
        (graph, allowed): (&Graph, &AllowedLinks),
    ) -> Result<BlockKind, Refused> {
        let button = || Ok::<_, Refused>(Button { label: Texts::new(Vec::new())?, next: None });
        Ok(match self {
            Self::Message => BlockKind::Message { text: Texts::new(Vec::new())?, next: None },
            Self::Question => BlockKind::Question {
                name: free_name(graph, name)?,
                answer: AnswerKind::ShortText,
                text: Texts::new(Vec::new())?,
                fallback: Texts::new(Vec::new())?,
                received: None,
                skipped: Skip::Never,
            },
            Self::Buttons => BlockKind::Buttons {
                text: Texts::new(Vec::new())?,
                buttons: (0..limits::BOT_BUTTONS_MIN).map(|_| button()).collect::<Result<_, _>>()?,
            },
            Self::Link => BlockKind::Link { text: Texts::new(Vec::new())?, to: link(address, allowed)?, next: None },
            Self::Video => BlockKind::Video { title: Texts::new(Vec::new())?, video: video(address)?, next: None },
            Self::Team => BlockKind::Team,
        })
    }
}

/// `name`, sinon « name 2 », « name 3 »… : deux questions ne portent pas le même nom.
fn free_name(graph: &Graph, name: &str) -> Result<AnswerName, Refused> {
    let taken: BTreeSet<String> = graph
        .flows()
        .iter()
        .flat_map(|flow| &flow.blocks)
        .filter_map(|block| match &block.kind {
            BlockKind::Question { name, .. } => Some(name.as_str().to_lowercase()),
            _ => None,
        })
        .collect();
    let numbered = (2..=taken.len() + 1).map(|n| format!("{name} {n}"));
    let free = std::iter::once(name.to_owned()).chain(numbered).find(|name| !taken.contains(&name.to_lowercase()));
    Ok(AnswerName::parse(&free.ok_or(Refused("gesture-refused"))?)?)
}

#[cfg(test)]
mod tests {
    use super::New;

    #[test]
    fn ac_p5_t7_palette_kinds_read_back() {
        for new in New::ALL {
            assert_eq!(New::parse(new.code()), Some(new));
            assert_eq!(new.ends(), new == New::Team, "{new:?}");
            assert_eq!(new.wants_address(), [New::Link, New::Video].contains(&new), "{new:?}");
        }
        assert_eq!(New::parse("start"), None);
    }
}
