//! P1-T21f3 (ADR 0022) : passages d'une réponse type et leur état, déduit, jamais écrit.

use domain::limits;
use domain::response::{AllowedLinks, ResponseError, ResponseText, TextKind};
use domain::response_passage::{PassageRow, PassageState, compare, split, validated};
use proptest::prelude::*;

fn v(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

fn states(rows: &[PassageRow]) -> Vec<PassageState> {
    rows.iter().map(|r| r.state).collect()
}

#[test]
fn ac_p1_t21_passages_split_on_blank_lines() {
    assert_eq!(split("Bonjour,\nmerci.\n\nVoici la réponse."), v(&["Bonjour,\nmerci.", "Voici la réponse."]));
    // Ligne faite d'espaces, lignes vides en tête, en queue ou en série : une seule séparation, rien de vide.
    assert_eq!(split("\n\nUn\n \t \n\n\nDeux\n\n"), v(&["Un", "Deux"]));
    // Les espaces d'une ligne non vide sont gardés tels quels.
    assert_eq!(split("  - point\n  - autre"), v(&["  - point\n  - autre"]));
    assert_eq!(split(""), Vec::<String>::new());
    // Au-delà de la borne (texte enregistré avant elle) : le reste entre dans le dernier passage, rien ne se perd.
    let many: Vec<String> = (1..=limits::RESPONSE_PASSAGES_MAX + 3).map(|n| format!("P{n}")).collect();
    let got = split(&many.join("\n\n"));
    assert_eq!(got.len(), limits::RESPONSE_PASSAGES_MAX);
    assert_eq!(got.last().map(String::as_str), Some("P20\n\nP21\n\nP22\n\nP23"));
}

#[test]
fn ac_p1_t21_text_with_too_many_passages_refused() {
    let allowed = AllowedLinks::parse(&[]).unwrap_or_default();
    let text = |n: usize| (1..=n).map(|i| format!("P{i}")).collect::<Vec<_>>().join("\n\n");
    assert!(ResponseText::parse(&text(limits::RESPONSE_PASSAGES_MAX), TextKind::Common, &allowed).is_ok());
    assert_eq!(
        ResponseText::parse(&text(limits::RESPONSE_PASSAGES_MAX + 1), TextKind::Common, &allowed).err(),
        Some(ResponseError::TooManyPassages)
    );
    // Un texte déjà enregistré se relit quand même (aucune réponse ne devient illisible).
    let stored = ResponseText::from_stored(&text(limits::RESPONSE_PASSAGES_MAX + 1), &[], TextKind::Common);
    assert!(stored.is_ok());
}

/// Scénarios de l'ADR 0022 : chaque passage de la traduction (`translation[i]`) traduit `sources[i]`, le texte du
/// passage de l'original tel qu'il était quand une personne l'a écrit ou validé.
#[test]
fn ac_p1_t21_passage_states_follow_adr_scenarios() {
    use PassageState::{Orphan, ToReview, ToTranslate, UpToDate};
    let original = v(&["Bonjour.", "Ouvrez les réglages.", "Merci."]);
    let translation = v(&["Hello.", "Open the settings.", "Thanks."]);
    // Rien n'a changé : tout est à jour, la langue est validée.
    let rows = compare(&original, &translation, &original);
    assert_eq!(states(&rows), [UpToDate, UpToDate, UpToDate]);
    assert!(validated(&rows));
    // On corrige le 2e paragraphe : seul le 2e est à revoir, avec l'ancien et le nouveau texte de l'original.
    let edited = v(&["Bonjour.", "Ouvrez les réglages de l'écran.", "Merci."]);
    let rows = compare(&edited, &translation, &original);
    assert_eq!(states(&rows), [UpToDate, ToReview, UpToDate]);
    let second = rows.get(1);
    assert_eq!(
        second.map(|r| (r.original.clone(), r.translation.clone(), r.source.clone())),
        Some((
            Some("Ouvrez les réglages de l'écran.".to_owned()),
            Some("Open the settings.".to_owned()),
            Some("Ouvrez les réglages.".to_owned())
        ))
    );
    assert!(!validated(&rows));
    // On ajoute un paragraphe : il est à traduire, le reste garde son état.
    let added = v(&["Bonjour.", "Ouvrez les réglages.", "Redémarrez l'écran.", "Merci."]);
    assert_eq!(states(&compare(&added, &translation, &original)), [UpToDate, UpToDate, ToTranslate, UpToDate]);
    // On retire un paragraphe : sa traduction reste, à retirer.
    let removed = v(&["Bonjour.", "Merci."]);
    assert_eq!(states(&compare(&removed, &translation, &original)), [UpToDate, Orphan, UpToDate]);
    // On revient à l'ancien texte : la traduction redevient à jour d'elle-même.
    assert!(validated(&compare(&original, &translation, &original)));
    // Une traduction sans source connue pour un passage : jamais à jour.
    assert_eq!(states(&compare(&original, &translation, &original[..2])), [UpToDate, UpToDate, ToReview]);
}

fn passages() -> impl Strategy<Value = Vec<String>> {
    prop::collection::vec(prop_oneof![Just("a"), Just("b"), Just("c"), Just("d")].prop_map(str::to_owned), 0..8)
}

proptest! {
    /// L'état ne ment pas : la langue est validée si et seulement si chaque passage traduit exactement le passage de
    /// l'original à la même place ; chaque passage de l'original et de la traduction paraît une fois, dans l'ordre.
    #[test]
    fn prop_p1_t21_passage_state_is_honest(original in passages(), sources in passages(), extra in 0usize..3) {
        let translation: Vec<String> = (0..sources.len() + extra).map(|i| format!("t{i}")).collect();
        let rows = compare(&original, &translation, &sources);
        let equal = sources == original && extra == 0;
        prop_assert_eq!(validated(&rows), equal);
        let seen_original: Vec<String> = rows.iter().filter_map(|r| r.original.clone()).collect();
        prop_assert_eq!(seen_original, original.clone());
        let seen_translation: Vec<String> = rows.iter().filter_map(|r| r.translation.clone()).collect();
        prop_assert_eq!(seen_translation, translation);
        for row in &rows {
            let up = row.state == PassageState::UpToDate;
            prop_assert_eq!(up, row.original.is_some() && row.original == row.source);
        }
    }
}
