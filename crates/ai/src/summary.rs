//! Sommaire des fiches (ADR 0029, P6-T2b) : une ligne numérotée par fiche, que le modèle lit pour choisir celles qui aident.
//! Pur : l'appelant donne les fiches ([`Source`], lues par `store::sources::cards`).
//!
//! Consignes et sommaire forment le début de chaque conversation, **identique d'une demande à l'autre** : le serveur du modèle
//! le lit une fois (environ 5 minutes sur un petit serveur) puis le garde. D'où l'ordre des lignes, celui de création : une
//! fiche ajoutée va à la fin et ne change pas ce qui la précède. Ni date, ni nonce, ni nom du contact ici.

use domain::limits;
use domain::source::{Source, SourceId};
use serde_json::{Value, json};

use crate::context::{neutral, weight};
use crate::profile::Profile;
use crate::verify::visible;

/// Consignes et sommaire, à garder d'une demande à l'autre tant que les fiches et le profil ne changent pas.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    text: String,
    ids: Vec<SourceId>,
    left_out: usize,
}

/// Ordre de création : les identifiants (UUID v7) commencent par leur date. Les sections d'un article se suivent. Les
/// bulletins, qui ne durent pas, viennent après tout le reste : leur départ ne fait relire que la fin,
/// sauf si le sommaire était plein : leur place revient à d'autres fiches.
fn created(id: SourceId) -> (bool, u128, Option<u16>) {
    match id {
        SourceId::Response(id) => (false, id.as_uuid().as_u128(), None),
        SourceId::Article { id, section, .. } => (false, id.as_uuid().as_u128(), section),
        SourceId::Bulletin(id) => (true, id.as_uuid().as_u128(), None),
    }
}

/// Titre, puis le début du texte tel qu'il s'affiche, sur une seule ligne et sans chevron.
fn line(card: &Source) -> String {
    let text = visible(card.subject());
    let telling = |line: &&str| line.chars().count() >= limits::AI_SUMMARY_LINE_MIN_CHARS;
    let start = text.lines().find(telling).or_else(|| text.lines().next()).unwrap_or_default();
    let start: String = start.chars().take(limits::AI_SUMMARY_EXCERPT_CHARS).collect();
    format!("{} : {}", card.title(), start.trim()).chars().map(neutral).collect()
}

impl Summary {
    /// `cards` : la plus importante d'abord. Une fiche dont la ligne ne tient pas dans la place du profil est laissée de côté
    /// et comptée ([`Summary::left_out`]), jamais coupée.
    pub fn build(profile: &Profile, rules: &'static str, cards: &[Source]) -> Self {
        let mut text = format!("{rules}\n\nSommaire des fiches :\n");
        let mut spent = weight(&text);
        let widest = weight(&format!("{}. \n", cards.len()));
        let mut kept = Vec::new();
        for card in cards {
            let line = line(card);
            let cost = widest + weight(&line);
            if spent + cost <= profile.summary_max_chars() {
                spent += cost;
                kept.push((card.id(), line));
            }
        }
        kept.sort_by_key(|(id, _)| created(*id));
        for (number, (_, line)) in (1..).zip(&kept) {
            text.push_str(&format!("{number}. {line}\n"));
        }
        let left_out = cards.len() - kept.len();
        Self { text, ids: kept.into_iter().map(|(id, _)| id).collect(), left_out }
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Fiches du sommaire.
    #[must_use]
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// Fiches qui n'ont pas trouvé de place : à dire à l'équipe, car l'IA ne les connaît pas.
    #[must_use]
    pub fn left_out(&self) -> usize {
        self.left_out
    }

    /// Lit le choix du modèle, `{"fiches": [3, 12]}` : au plus `AI_CHOICE_MAX` numéros du sommaire, sans rien d'autre. Rend les
    /// fiches dans leur ordre, sans doublon (aucune si le modèle n'en trouve pas), et ce choix réécrit par nous : la suite de la
    /// conversation ne reprend aucun texte du modèle. `None` : choix illisible.
    pub(crate) fn chosen(&self, reply: &str) -> Option<(Vec<SourceId>, String)> {
        let Ok(Value::Object(map)) = serde_json::from_str::<Value>(reply) else { return None };
        let numbers = map.get("fiches")?.as_array().filter(|n| map.len() == 1 && n.len() <= limits::AI_CHOICE_MAX)?;
        let (mut ids, mut picked) = (Vec::new(), Vec::new());
        for number in numbers {
            let number = number.as_u64()?;
            let at = usize::try_from(number).ok()?.checked_sub(1)?;
            let id = *self.ids.get(at)?;
            if !ids.contains(&id) {
                ids.push(id);
                picked.push(number);
            }
        }
        Some((ids, json!({ "fiches": picked }).to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain::response::{AllowedLinks, ResponseText, ResponseTitle, TextKind};
    use domain::{Locale, ResponseId};

    #[test]
    fn ac_p6_t2_choice_is_numbers_of_the_summary_only() -> Result<(), Box<dyn std::error::Error>> {
        let allowed = AllowedLinks::parse(&["example.org/aide"])?;
        let card = |n: u32| -> Result<Source, Box<dyn std::error::Error>> {
            Ok(Source::response(
                ResponseId::parse(&format!("0190a8f0-0000-7000-8000-{n:012x}"))?,
                Locale::parse("fr")?,
                &ResponseTitle::parse("Titre")?,
                &ResponseText::parse("Texte", TextKind::Common, &allowed)?,
            ))
        };
        let cards = (1..=6).map(card).collect::<Result<Vec<_>, _>>()?;
        let ids: Vec<SourceId> = cards.iter().map(|card| card.id()).collect();
        let summary = Summary::build(&Profile::local(), "Consignes.", &cards);
        assert_eq!(
            summary.chosen(r#"{"fiches": [6, 1, 6]}"#),
            Some((vec![ids[5], ids[0]], r#"{"fiches":[6,1]}"#.into()))
        );
        assert_eq!(summary.chosen(r#"{"fiches": [1, 2, 3, 4, 5]}"#).map(|(ids, _)| ids.len()), Some(5));
        assert_eq!(summary.chosen(r#"{"fiches": []}"#), Some((vec![], r#"{"fiches":[]}"#.into())));
        // Une clé en double cacherait un texte libre : il ne revient pas.
        let hidden = summary.chosen(r#"{"fiches": ["texte"], "fiches": [2]}"#);
        assert_eq!(hidden, Some((vec![ids[1]], r#"{"fiches":[2]}"#.into())));
        for refused in [
            "",
            "[1]",
            r#"{"fiches": [0]}"#,
            r#"{"fiches": [7]}"#,
            r#"{"fiches": [-1]}"#,
            r#"{"fiches": [1.5]}"#,
            r#"{"fiches": ["1"]}"#,
            r#"{"fiches": [1, 2, 3, 4, 5, 6]}"#,
            r#"{"fiches": [1], "note": "x"}"#,
            r#"{"autres": [1]}"#,
            r#"Voici : {"fiches": [1]}"#,
        ] {
            assert_eq!(summary.chosen(refused), None, "{refused}");
        }
        Ok(())
    }
}
