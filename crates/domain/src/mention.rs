//! Mentions d'un collègue dans une note interne (P1-T10b, SPEC F-COLLAB-2) : `@` suivi du nom affiché d'un membre de
//! l'équipe, sans tenir compte de la casse. Seuls les noms de la liste donnée comptent : un texte ne crée jamais de
//! personne. Le `@` ne suit pas une lettre ou un chiffre (une adresse email n'est pas une mention) et le nom n'est pas
//! suivi d'une lettre ou d'un chiffre (`@Nourine` ne nomme pas Nour). Quand deux noms conviennent, le plus long gagne
//! (`@Nour Amine` plutôt que `@Nour`).

use crate::ids::AgentId;
use crate::limits;

/// Les membres nommés, dans l'ordre du texte, chacun une fois, au plus `NOTE_MENTIONS_MAX`.
#[must_use]
pub fn mentions(text: &str, members: &[(AgentId, &str)]) -> Vec<AgentId> {
    let mut found: Vec<AgentId> = Vec::new();
    let mut before: Option<char> = None;
    for (at, c) in text.char_indices() {
        let starts = c == '@' && !before.is_some_and(char::is_alphanumeric);
        before = Some(c);
        if !starts || found.len() >= limits::NOTE_MENTIONS_MAX {
            continue;
        }
        let rest = text.get(at + c.len_utf8()..).unwrap_or_default();
        let named = members
            .iter()
            .filter_map(|(id, name)| named_at(rest, name).map(|chars| (chars, *id)))
            .max_by_key(|(chars, _)| *chars);
        if let Some((_, id)) = named
            && !found.contains(&id)
        {
            found.push(id);
        }
    }
    found
}

/// Nombre de caractères du nom si `rest` commence par lui (sans tenir compte de la casse) et qu'aucune lettre ni aucun
/// chiffre ne le suit.
fn named_at(rest: &str, name: &str) -> Option<usize> {
    let wanted = name.chars().count();
    if wanted == 0 {
        return None;
    }
    let mut chars = rest.chars();
    for expected in name.chars() {
        let got = chars.next()?;
        if !got.to_lowercase().eq(expected.to_lowercase()) {
            return None;
        }
    }
    if chars.next().is_some_and(char::is_alphanumeric) {
        return None;
    }
    Some(wanted)
}
