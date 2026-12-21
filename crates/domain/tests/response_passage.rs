//! P1-T21f3 (ADR 0022) : passages d'une réponse type et leur état, déduit, jamais écrit.

use domain::limits;
use domain::response::{AllowedLinks, ResponseError, ResponseText, TextKind};
use domain::response_passage::{PassageRow, PassageState, compare, count, split, validated};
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
    assert!(ResponseText::parse_input(&text(limits::RESPONSE_PASSAGES_MAX), TextKind::Common, &allowed).is_ok());
    assert_eq!(
        ResponseText::parse_input(&text(limits::RESPONSE_PASSAGES_MAX + 1), TextKind::Common, &allowed).err(),
        Some(ResponseError::TooManyPassages)
    );
    // Seule la saisie est bornée : un texte déjà enregistré, une version du bot ou un fichier d'échange se relisent.
    let long = text(limits::RESPONSE_PASSAGES_MAX + 1);
    assert!(ResponseText::parse(&long, TextKind::Common, &allowed).is_ok());
    assert!(ResponseText::from_stored(&long, &[], TextKind::Common).is_ok());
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
    // On retire un paragraphe : sa traduction reste, à retirer (après les passages de l'original).
    let removed = v(&["Bonjour.", "Merci."]);
    let rows = compare(&removed, &translation, &original);
    assert_eq!(states(&rows), [UpToDate, UpToDate, Orphan]);
    assert_eq!(rows.last().and_then(|r| r.translation.clone()).as_deref(), Some("Open the settings."));
    // On revient à l'ancien texte : la traduction redevient à jour d'elle-même.
    assert!(validated(&compare(&original, &translation, &original)));
    // Paragraphes échangés : un seul déplacé est à revoir à sa nouvelle place ; aucune bonne traduction « à retirer ».
    let swapped = v(&["Ouvrez les réglages.", "Bonjour.", "Merci."]);
    assert_eq!(states(&compare(&swapped, &translation, &original)), [ToReview, UpToDate, UpToDate]);
    let moved = v(&["Merci.", "Bonjour.", "Ouvrez les réglages."]);
    assert_eq!(states(&compare(&moved, &translation, &original)), [ToReview, UpToDate, UpToDate]);
    // La plus longue suite commune l'emporte sur la première rencontre : seul « Merci. », monté en tête, est à revoir.
    let raised = v(&["Merci.", "Bonjour.", "Ouvrez les réglages."]);
    let rows = compare(&original, &v(&["Thanks.", "Hello.", "Open the settings."]), &raised);
    assert_eq!(states(&rows), [UpToDate, UpToDate, ToReview]);
    // Un même passage cité deux fois, d'un côté ou de l'autre : une traduction ne sert qu'à un passage.
    let twice = v(&["Bonjour.", "Bonjour."]);
    let rows = compare(&v(&["Bonjour.", "Merci."]), &v(&["Hello.", "Hi."]), &twice);
    assert_eq!(states(&rows), [UpToDate, ToReview]);
    let rows = compare(&twice, &v(&["Hello.", "Thanks."]), &v(&["Bonjour.", "Merci."]));
    assert_eq!(states(&rows), [UpToDate, ToReview]);
    assert!(validated(&compare(&twice, &v(&["Hello.", "Hi."]), &twice)));
    // Une traduction sans source connue pour un passage : jamais à jour.
    assert_eq!(states(&compare(&original, &translation, &original[..2])), [UpToDate, UpToDate, ToReview]);
}

fn passages() -> impl Strategy<Value = Vec<String>> {
    prop::collection::vec(prop_oneof![Just("a"), Just("b"), Just("c"), Just("d")].prop_map(str::to_owned), 0..8)
}

/// Longueur de la plus longue suite commune, calculée sans table (référence pour de petites listes).
fn longest_common(a: &[String], b: &[String]) -> usize {
    match (a.split_first(), b.split_first()) {
        (Some((x, a_rest)), Some((y, b_rest))) if x == y => 1 + longest_common(a_rest, b_rest),
        (Some((_, a_rest)), Some((_, b_rest))) => longest_common(a_rest, b).max(longest_common(a, b_rest)),
        _ => 0,
    }
}

fn count_of(items: &[String], wanted: &str) -> usize {
    items.iter().filter(|item| *item == wanted).count()
}

proptest! {
    /// L'état ne ment pas : la langue est validée si et seulement si chaque passage traduit exactement le passage de
    /// l'original à la même place ; chaque passage de l'original paraît une fois, dans l'ordre, et chaque passage de la
    /// traduction une fois ; « à jour » veut dire que la source est le passage de l'original de la ligne (même texte sans
    /// être à jour : passage déplacé, à revoir), et il y en a autant que possible ; « à retirer »,
    /// que l'original n'a plus assez de passages de ce texte ; il n'y a jamais à la fois un passage à traduire et un
    /// passage à retirer (ils se répondraient).
    #[test]
    fn prop_p1_t21_passage_state_is_honest(original in passages(), sources in passages(), extra in 0usize..3) {
        let translation: Vec<String> = (0..sources.len() + extra).map(|i| format!("t{i}")).collect();
        let rows = compare(&original, &translation, &sources);
        prop_assert_eq!(validated(&rows), sources == original && extra == 0);
        let seen_original: Vec<String> = rows.iter().filter_map(|r| r.original.clone()).collect();
        prop_assert_eq!(seen_original, original.clone());
        let mut seen_translation: Vec<String> = rows.iter().filter_map(|r| r.translation.clone()).collect();
        seen_translation.sort();
        let mut all = translation.clone();
        all.sort();
        prop_assert_eq!(seen_translation, all);
        for row in &rows {
            // À jour : la source est le passage de la ligne ; même texte mais pas à jour : déplacé, donc à revoir.
            let same = row.original.is_some() && row.original == row.source;
            if row.state == PassageState::UpToDate {
                prop_assert!(same);
            } else if same {
                prop_assert_eq!(row.state, PassageState::ToReview);
            }
            if row.state == PassageState::Orphan {
                let source = row.source.clone().unwrap_or_default();
                prop_assert!(row.source.is_none() || count_of(&original, &source) < count_of(&sources, &source));
            }
        }
        // Le plus de passages à jour possible : autant que la plus longue suite commune, dans l'ordre.
        let up = rows.iter().filter(|r| r.state == PassageState::UpToDate).count();
        prop_assert_eq!(up, longest_common(&original, &sources));
        let has = |state| rows.iter().any(|r| r.state == state);
        prop_assert!(!(has(PassageState::ToTranslate) && has(PassageState::Orphan)));
    }

    /// Le découpage garde chaque passage, au plus `RESPONSE_PASSAGES_MAX`, et `count` dit combien il y en a.
    #[test]
    fn prop_p1_t21_split_matches_count(lines in prop::collection::vec(prop_oneof![
        Just(""), Just(" "), Just("\t"), Just("a"), Just("b c"), Just("  d")
    ], 0..60)) {
        let text = lines.join("\n");
        let parts = split(&text);
        prop_assert_eq!(parts.len(), count(&text).min(limits::RESPONSE_PASSAGES_MAX));
        prop_assert!(parts.iter().all(|p| !p.trim().is_empty()));
        let kept: String = text.split('\n').filter(|l| !l.trim().is_empty()).collect();
        let rebuilt: String = parts.iter().flat_map(|p| p.split('\n')).filter(|l| !l.trim().is_empty()).collect();
        prop_assert_eq!(rebuilt, kept);
    }
}
