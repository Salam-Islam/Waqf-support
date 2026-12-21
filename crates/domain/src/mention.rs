//! Mentions d'un collègue dans une note interne (P1-T10b, SPEC F-COLLAB-2) : `@` suivi du nom affiché d'un membre de
//! l'équipe, sans tenir compte de la casse. Seuls les noms de la liste donnée comptent : un texte ne crée jamais de
//! personne. Le `@` ne suit pas une lettre ou un chiffre (une adresse email n'est pas une mention) et le nom n'est pas
//! suivi d'une lettre ou d'un chiffre (`@Nourine` ne nomme pas Nour). Quand deux noms conviennent, le plus long gagne
//! (`@Nour Amine` plutôt que `@Nour`). Deux membres de même nom : personne n'est nommé (on ne devine pas lequel). Un
//! `@` après une barre oblique ou un souligné (adresse web) ne compte pas ; les signes diacritiques qui suivent un nom
//! (voyelles arabes, accents combinants) en font partie.

use std::cmp::Ordering;

use crate::ids::AgentId;
use crate::limits;

/// Les membres nommés, dans l'ordre du texte, chacun une fois, au plus `NOTE_MENTIONS_MAX`.
#[must_use]
pub fn mentions(text: &str, members: &[(AgentId, &str)]) -> Vec<AgentId> {
    let mut found: Vec<AgentId> = Vec::new();
    let mut before: Option<char> = None;
    for (at, c) in text.char_indices() {
        let starts = c == '@' && !before.is_some_and(|b| b.is_alphanumeric() || b == '/' || b == '_' || is_mark(b));
        before = Some(c);
        if !starts || found.len() >= limits::NOTE_MENTIONS_MAX {
            continue;
        }
        let rest = text.get(at + c.len_utf8()..).unwrap_or_default();
        let mut best: Option<(usize, AgentId)> = None;
        let mut tied = false;
        for (id, name) in members {
            let Some(chars) = named_at(rest, name) else { continue };
            match best.map(|(longest, other)| (chars.cmp(&longest), other)) {
                Some((Ordering::Less, _)) => {}
                Some((Ordering::Equal, other)) => tied |= other != *id,
                _ => {
                    best = Some((chars, *id));
                    tied = false;
                }
            }
        }
        if let Some((_, id)) = best
            && !tied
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
    if chars.find(|c| !is_mark(*c)).is_some_and(char::is_alphanumeric) {
        return None;
    }
    Some(wanted)
}

/// Signe diacritique qui se pose sur la lettre d'avant : accents combinants, voyelles et signes coraniques arabes.
fn is_mark(c: char) -> bool {
    matches!(c, '\u{0300}'..='\u{036F}' | '\u{0610}'..='\u{061A}' | '\u{064B}'..='\u{065F}' | '\u{0670}' | '\u{06D6}'..='\u{06ED}')
}
