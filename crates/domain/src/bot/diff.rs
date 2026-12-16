//! Comparaison de deux plans du bot (P5-T1d, BOT §6) : ce que les visiteurs verront de différent, en codes et en
//! identifiants, jamais en texte (l'écran insère les libellés). Ordre fixe : l'accueil, puis les lignes du plan d'arrivée
//! dans l'ordre (ajout, ou déplacement puis textes par langue puis sorte), puis les retraits dans l'ordre du plan de
//! départ. Deux plans égaux ne donnent rien.

use super::edit::line_id;
use super::{Line, Outline, Texts, TopicId};
use crate::Locale;

/// Quel texte a changé.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAt {
    Welcome,
    Label(TopicId),
    Message(TopicId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Added(TopicId),
    Removed(TopicId),
    /// Changé de thème, ou d'ordre parmi les voisins présents dans les deux plans.
    Moved(TopicId),
    Text {
        at: TextAt,
        locale: Locale,
    },
    /// Sujet devenu une autre sorte, ou lié à une autre réponse.
    Kind(TopicId),
    /// Sujet marqué autrement (demande délicate, pour tout le reste).
    Mark(TopicId),
}

/// Chaque thème et sujet avec son thème (`None` pour un thème), dans l'ordre du plan.
fn places(outline: &Outline) -> Vec<(TopicId, Option<TopicId>)> {
    let mut out = Vec::new();
    for theme in outline.themes() {
        out.push((theme.id, None));
        out.extend(theme.topics().iter().map(|t| (t.id, Some(theme.id))));
    }
    out
}

fn texts<T: AsRef<str> + PartialEq>(before: &Texts<T>, after: &Texts<T>, at: TextAt, out: &mut Vec<Change>) {
    let mut locales: Vec<Locale> = before.entries().iter().chain(after.entries()).map(|(l, _)| *l).collect();
    locales.sort();
    locales.dedup();
    out.extend(locales.into_iter().filter(|l| before.get(l) != after.get(l)).map(|locale| Change::Text { at, locale }));
}

/// Les différences de `before` à `after`.
pub fn diff(before: &Outline, after: &Outline) -> Vec<Change> {
    let (old, new) = (places(before), places(after));
    let parent =
        |list: &[(TopicId, Option<TopicId>)], id: TopicId| list.iter().find(|(i, _)| *i == id).map(|(_, p)| *p);
    // Rang de `id` parmi les voisins (même thème des deux côtés) présents dans les deux plans.
    let rank = |list: &[(TopicId, Option<TopicId>)], id: TopicId, p: Option<TopicId>| {
        let shared = |i: &TopicId| parent(&old, *i) == Some(p) && parent(&new, *i) == Some(p);
        list.iter().filter(|(i, _)| shared(i)).position(|(i, _)| *i == id)
    };
    let mut out = Vec::new();
    texts(before.welcome(), after.welcome(), TextAt::Welcome, &mut out);
    let before_lines = before.lines();
    for line in after.lines() {
        let Some(id) = line_id(&line) else { continue };
        let Some(old_line) = before_lines.iter().find(|l| line_id(l) == Some(id)) else {
            out.push(Change::Added(id));
            continue;
        };
        let p = parent(&new, id).flatten();
        if parent(&old, id) != parent(&new, id) || rank(&old, id, p) != rank(&new, id, p) {
            out.push(Change::Moved(id));
        }
        // Un même identifiant ne change pas de sorte par un geste, mais deux versions quelconques (import, retour) le
        // peuvent : le libellé est toujours comparé, et un changement de sorte est signalé.
        match (old_line, &line) {
            (Line::Theme { label: l1, message: m1, .. }, Line::Theme { label: l2, message: m2, .. }) => {
                texts(l1, l2, TextAt::Label(id), &mut out);
                texts(m1, m2, TextAt::Message(id), &mut out);
            }
            (Line::Topic { label: l1, kind: k1, mark: m1, .. }, Line::Topic { label: l2, kind: k2, mark: m2, .. }) => {
                texts(l1, l2, TextAt::Label(id), &mut out);
                if k1 != k2 {
                    out.push(Change::Kind(id));
                }
                if m1 != m2 {
                    out.push(Change::Mark(id));
                }
            }
            (
                Line::Theme { label: l1, .. } | Line::Topic { label: l1, .. },
                Line::Theme { label: l2, .. } | Line::Topic { label: l2, .. },
            ) => {
                texts(l1, l2, TextAt::Label(id), &mut out);
                out.push(Change::Kind(id));
            }
            _ => {}
        }
    }
    out.extend(old.iter().filter(|(i, _)| parent(&new, *i).is_none()).map(|(i, _)| Change::Removed(*i)));
    out
}
