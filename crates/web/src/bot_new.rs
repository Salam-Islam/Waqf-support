//! Un bloc neuf du bot (P5-T7b, BOT §17) : ce que la palette sait ajouter, et comment chaque sorte arrive. Un bloc arrive sans
//! texte : la vérification dit ce qu'il reste à écrire. Ce qui mène ailleurs demande son adresse d'abord. Pur.

use std::collections::BTreeSet;

use domain::bot::Texts;
use domain::bot::graph::{AnswerKind, AnswerName, BlockKind, Button, Flow, FlowKind, Graph, Skip};
use domain::response::AllowedLinks;
use domain::{ArticleId, ArticleImageId, BotListId, ResponseId, limits};

use crate::bot_fields::{NOT_OFFERED, Refused, filing, link, video};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum New {
    Message,
    Question,
    Buttons,
    Link,
    Video,
    Image,
    Team,
    Answer,
    Article,
    List,
    Mark,
    Call,
    End,
}

impl New {
    pub(crate) const ALL: [Self; 13] = [
        Self::Message,
        Self::Buttons,
        Self::Question,
        Self::Answer,
        Self::Article,
        Self::Image,
        Self::Video,
        Self::Link,
        Self::Mark,
        Self::List,
        Self::Call,
        Self::Team,
        Self::End,
    ];

    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::Question => "question",
            Self::Buttons => "buttons",
            Self::Link => "link",
            Self::Video => "video",
            Self::Image => "image",
            Self::Team => "team",
            Self::Answer => "answer",
            Self::Article => "article",
            Self::List => "list",
            Self::Mark => "mark",
            Self::Call => "call",
            Self::End => "end",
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
            Self::Image => ("block-image", "canvas-block-image", "new-image"),
            Self::Team => ("mail", "canvas-block-team", "new-team"),
            Self::Answer => ("check", "canvas-block-answer", "new-answer"),
            Self::Article => ("book", "canvas-block-article", "new-article"),
            Self::List => ("list", "canvas-block-list", "new-list"),
            Self::Mark => ("tag", "canvas-block-file", "new-mark"),
            Self::Call => ("pass", "canvas-block-goto", "new-call"),
            Self::End => ("block-end", "canvas-block-end", "new-end"),
        }
    }

    pub(crate) fn wants_address(self) -> bool {
        matches!(self, Self::Link | Self::Video)
    }

    /// Il va chercher ce qu'il montre ou ce qu'il pose : on le choisit d'abord (`web::bot_choices`).
    pub(crate) fn chooses(self) -> bool {
        matches!(self, Self::Answer | Self::Article | Self::List | Self::Mark | Self::Call | Self::End)
    }

    /// Un fichier à envoyer d'abord, par `POST /kb/images`.
    pub(crate) fn sends(self) -> bool {
        matches!(self, Self::Image)
    }

    /// La sorte d'un bloc qui va chercher quelque chose.
    pub(crate) fn chosen(kind: &BlockKind) -> Option<Self> {
        match kind {
            BlockKind::Answer(_) => Some(Self::Answer),
            BlockKind::Article { .. } => Some(Self::Article),
            BlockKind::List { .. } => Some(Self::List),
            BlockKind::Mark { .. } => Some(Self::Mark),
            BlockKind::Image { .. } => Some(Self::Image),
            BlockKind::SubEnd { .. } => Some(Self::End),
            _ => None,
        }
    }

    /// A-t-il sa place dans ce parcours ? Un sous-parcours s'appelle depuis un parcours, et finit par une de ses sorties.
    pub(crate) fn fits(self, flow: &Flow, graph: &Graph) -> bool {
        let sub = matches!(flow.kind, FlowKind::Sub { .. });
        match self {
            Self::Call => !sub && graph.flows().iter().any(|flow| matches!(flow.kind, FlowKind::Sub { .. })),
            Self::End => sub,
            _ => true,
        }
    }

    /// Le parcours finit là : rien ne se pose après, donc jamais entre deux blocs.
    pub(crate) fn ends(self) -> bool {
        matches!(self, Self::Team | Self::Answer | Self::List | Self::End)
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
            Self::Image => {
                let image = ArticleImageId::parse(address).map_err(|_| NOT_OFFERED)?;
                BlockKind::Image { image, text: Texts::new(Vec::new())?, next: None }
            }
            Self::Team => BlockKind::Team,
            Self::Answer => BlockKind::Answer(ResponseId::parse(address).map_err(|_| NOT_OFFERED)?),
            Self::Article => {
                BlockKind::Article { article: ArticleId::parse(address).map_err(|_| NOT_OFFERED)?, next: None }
            }
            Self::List => {
                let list = BotListId::parse(address).map_err(|_| NOT_OFFERED)?;
                BlockKind::List { list, thanks: Texts::new(Vec::new())? }
            }
            Self::Mark => BlockKind::Mark { set: filing(address)?, next: None },
            Self::Call => {
                let called = graph.flows().iter().find(|flow| flow.id.get().to_string() == address);
                let Some(Flow { id, kind: FlowKind::Sub { exits }, .. }) = called else { return Err(NOT_OFFERED) };
                BlockKind::GoTo { flow: *id, exits: vec![None; exits.len()] }
            }
            Self::End => BlockKind::SubEnd { exit: address.parse().map_err(|_| NOT_OFFERED)? },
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
            assert_eq!(new.ends(), [New::Team, New::Answer, New::List, New::End].contains(&new), "{new:?}");
            let picked = [New::Answer, New::Article, New::List, New::Mark, New::Call, New::End];
            assert_eq!(new.chooses(), picked.contains(&new), "{new:?}");
            assert_eq!(new.sends(), new == New::Image);
            assert_eq!(new.wants_address(), [New::Link, New::Video].contains(&new), "{new:?}");
        }
        assert_eq!(New::parse("start"), None);
    }
}
