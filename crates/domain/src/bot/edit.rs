//! Modifications pures du plan du bot (P5-T1d, BOT §5) : décider, appliquer, et un événement qui ne porte qu'un code et
//! une cible, jamais un texte. Une modification est appliquée aux lignes du plan, puis le plan est relu par
//! [`Outline::from_lines`] : il reste bien formé par construction. Un nouvel identifiant est le prochain du plan, qui
//! n'est jamais rendu. Le conflit entre deux personnes (même texte changé entre-temps) se règle au stockage (P5-T6a).

use super::{BotError, Label, Line, Message, Outline, Texts, TopicId, TopicKind, TopicMark};
use crate::Locale;

/// Où se trouve un message : l'accueil ou un thème.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageAt {
    Welcome,
    Theme(TopicId),
}

/// Un geste sur le plan. Un nouveau thème va à la fin de l'accueil, un nouveau sujet ou un sujet déplacé à la fin de son
/// thème ; monter ou descendre garde un sujet dans son thème et déplace un thème avec ses sujets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    SetLabel { id: TopicId, locale: Locale, label: Label },
    SetMessage { at: MessageAt, locale: Locale, message: Message },
    SetKind { id: TopicId, kind: TopicKind },
    SetMark { id: TopicId, mark: TopicMark },
    AddTheme { label: Texts<Label>, message: Texts<Message> },
    AddTopic { theme: TopicId, label: Texts<Label>, kind: TopicKind },
    Remove { id: TopicId },
    MoveUp { id: TopicId },
    MoveDown { id: TopicId },
    MoveTo { id: TopicId, theme: TopicId },
}

impl Edit {
    /// Code de l'opération, pour l'événement et le journal (aucun texte du bot).
    pub fn code(&self) -> &'static str {
        match self {
            Self::SetLabel { .. } => "set_label",
            Self::SetMessage { .. } => "set_message",
            Self::SetKind { .. } => "set_kind",
            Self::SetMark { .. } => "set_mark",
            Self::AddTheme { .. } => "add_theme",
            Self::AddTopic { .. } => "add_topic",
            Self::Remove { .. } => "remove",
            Self::MoveUp { .. } => "move_up",
            Self::MoveDown { .. } => "move_down",
            Self::MoveTo { .. } => "move_to",
        }
    }

    /// Thème ou sujet visé ; `None` pour l'accueil et pour un nouveau thème.
    pub fn target(&self) -> Option<TopicId> {
        match self {
            Self::SetMessage { at: MessageAt::Welcome, .. } | Self::AddTheme { .. } => None,
            Self::SetMessage { at: MessageAt::Theme(id), .. }
            | Self::SetLabel { id, .. }
            | Self::SetKind { id, .. }
            | Self::SetMark { id, .. }
            | Self::AddTopic { theme: id, .. }
            | Self::Remove { id }
            | Self::MoveUp { id }
            | Self::MoveDown { id }
            | Self::MoveTo { id, .. } => Some(*id),
        }
    }
}

/// Plan en attente et son numéro de révision : une modification acceptée l'avance d'un, un refus ne change rien.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    outline: Outline,
    revision: u64,
}

pub(super) fn line_id(line: &Line) -> Option<TopicId> {
    match line {
        Line::Welcome { .. } => None,
        Line::Theme { id, .. } | Line::Topic { id, .. } => Some(*id),
    }
}

fn is_theme(line: &Line) -> bool {
    matches!(line, Line::Theme { .. })
}

/// Position de la ligne `id` dans le plan, si elle est de la sorte voulue (thème ou sujet).
fn find(lines: &[Line], id: TopicId, theme: bool) -> Result<usize, BotError> {
    lines.iter().position(|l| line_id(l) == Some(id) && is_theme(l) == theme).ok_or(BotError::Unknown)
}

/// Fin (exclue) du bloc d'un thème qui commence en `at` : la ligne du thème suivant, ou la fin du plan.
fn block_end(lines: &[Line], at: usize) -> usize {
    lines.iter().skip(at + 1).position(is_theme).map_or(lines.len(), |n| at + 1 + n)
}

/// Le thème qui contient la ligne `at` (la ligne de thème qui la précède).
fn owner(lines: &[Line], at: usize) -> Option<usize> {
    lines.iter().take(at).rposition(is_theme)
}

impl Draft {
    pub fn new(outline: Outline, revision: u64) -> Self {
        Self { outline, revision }
    }
    pub fn outline(&self) -> &Outline {
        &self.outline
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Décide une modification : le plan suivant et la révision suivante, ou un refus sans effet.
    pub fn decide(&self, edit: Edit) -> Result<Self, BotError> {
        let revision = self.revision.checked_add(1).ok_or(BotError::Exhausted)?;
        let mut lines = self.outline.lines();
        let mut next_id = self.outline.next_id();
        let mut fresh = || {
            // Un plan sans thème peut porter 0 comme prochain identifiant : le premier attribué est 1.
            let id = TopicId::new(next_id.max(1))?;
            next_id = id.get().checked_add(1).ok_or(BotError::Exhausted)?;
            Ok::<TopicId, BotError>(id)
        };
        match edit {
            Edit::SetLabel { id, locale, label } => {
                let at = lines.iter().position(|l| line_id(l) == Some(id)).ok_or(BotError::Unknown)?;
                if let Some(Line::Theme { label: texts, .. } | Line::Topic { label: texts, .. }) = lines.get_mut(at) {
                    *texts = texts.with(locale, label)?;
                }
            }
            Edit::SetMessage { at, locale, message } => {
                let at = match at {
                    MessageAt::Welcome => 0,
                    MessageAt::Theme(id) => find(&lines, id, true)?,
                };
                if let Some(Line::Welcome { message: texts } | Line::Theme { message: texts, .. }) = lines.get_mut(at) {
                    *texts = texts.with(locale, message)?;
                }
            }
            Edit::SetKind { id, kind } => {
                let at = find(&lines, id, false)?;
                if let Some(Line::Topic { kind: old, .. }) = lines.get_mut(at) {
                    *old = kind;
                }
            }
            Edit::SetMark { id, mark } => {
                let at = find(&lines, id, false)?;
                if let Some(Line::Topic { mark: old, .. }) = lines.get_mut(at) {
                    *old = mark;
                }
            }
            Edit::AddTheme { label, message } => lines.push(Line::Theme { id: fresh()?, label, message }),
            Edit::AddTopic { theme, label, kind } => {
                let end = block_end(&lines, find(&lines, theme, true)?);
                lines.insert(end, Line::Topic { id: fresh()?, label, kind, mark: TopicMark::Ordinary });
            }
            Edit::Remove { id } => {
                let at = lines.iter().position(|l| line_id(l) == Some(id)).ok_or(BotError::Unknown)?;
                if lines.get(at).is_some_and(is_theme) && block_end(&lines, at) > at + 1 {
                    return Err(BotError::NotEmpty);
                }
                lines.remove(at);
            }
            Edit::MoveUp { id } | Edit::MoveDown { id }
                if lines.iter().any(|l| line_id(l) == Some(id) && is_theme(l)) =>
            {
                let at = find(&lines, id, true)?;
                let up = matches!(edit, Edit::MoveUp { .. });
                // Échanger le bloc de ce thème avec celui du thème voisin.
                let (first, second) =
                    if up { (owner(&lines, at).ok_or(BotError::Edge)?, at) } else { (at, block_end(&lines, at)) };
                let end = block_end(&lines, second);
                if second >= lines.len() {
                    return Err(BotError::Edge);
                }
                lines.get_mut(first..end).ok_or(BotError::Edge)?.rotate_left(second - first);
            }
            Edit::MoveUp { id } | Edit::MoveDown { id } => {
                let at = find(&lines, id, false)?;
                let other = if matches!(edit, Edit::MoveUp { .. }) { at.checked_sub(1) } else { at.checked_add(1) };
                let other =
                    other.filter(|o| matches!(lines.get(*o), Some(Line::Topic { .. }))).ok_or(BotError::Edge)?;
                lines.swap(at, other);
            }
            Edit::MoveTo { id, theme } => {
                let at = find(&lines, id, false)?;
                let target = find(&lines, theme, true)?;
                if owner(&lines, at) == Some(target) {
                    return Err(BotError::AlreadyThere);
                }
                let line = lines.remove(at);
                let target = find(&lines, theme, true)?;
                lines.insert(block_end(&lines, target), line);
            }
        }
        Ok(Self { outline: Outline::from_lines(lines, next_id)?, revision })
    }
}
