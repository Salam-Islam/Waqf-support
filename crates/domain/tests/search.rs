//! P2-T5 (lot a) : normalisation des mots cherchés et syntaxe `tag:` `lang:` `from:` (SPEC F-SEARCH-1).

use domain::search::{Filter, Query, QueryError, SearchText, Words, normalize};
use proptest::prelude::*;

/// `None` : rien à chercher (texte vide ou trop long).
fn query(text: &str) -> Option<Result<Query, QueryError>> {
    SearchText::parse(text).ok().flatten().map(|t| Query::parse(&t))
}

#[test]
fn ac_p2_t5_harakat_and_tatweel_removed() {
    // « المَسْجِدُ » avec ses voyelles, et un tatweel au milieu de « مسـجد ».
    assert_eq!(normalize("المَسْجِدُ"), "المسجد");
    assert_eq!(normalize("مسـجد"), "مسجد");
    assert_eq!(normalize("الصَّلاة"), "الصلاه");
    // Alif suscrit et signes coraniques.
    assert_eq!(normalize("رَحْمٰن"), "رحمن");
}

#[test]
fn ac_p2_t5_arabic_letters_folded() {
    assert_eq!(normalize("أذان"), "اذان");
    assert_eq!(normalize("إمام"), "امام");
    assert_eq!(normalize("آية"), "ايه");
    assert_eq!(normalize("ٱلله"), "الله");
    assert_eq!(normalize("مستشفى"), "مستشفي");
    assert_eq!(normalize("مؤذن"), "موذن");
    assert_eq!(normalize("مسائل"), "مسايل");
    assert_eq!(normalize("٠١٢٣٤٥٦٧٨٩ ۰۱۲۳۴۵۶۷۸۹"), "0123456789 0123456789");
    // Hamza seule et lettres persanes : laissées telles quelles.
    assert_eq!(normalize("ءیک"), "ءیک");
}

#[test]
fn ac_p2_t5_latin_lowercased_without_accents() {
    assert_eq!(normalize("Mosquée"), "mosquee");
    assert_eq!(normalize("ÉCRAN ÀÇÎÔÛ Ñ Ÿ"), "ecran aciou n y");
    assert_eq!(normalize("Łódź Şişli Ţară Øresund"), "lodz sisli tara oresund");
    // Accent combinant (forme décomposée) et i turc pointé.
    assert_eq!(normalize("Mosque\u{0301}e İstanbul"), "mosquee istanbul");
    // Sigma final : une seule forme.
    assert_eq!(normalize("ΟΔΟΣ οδος"), "οδοσ οδοσ");
    // Ligatures non décomposées (décision P2-T5a) : la chaîne ne grandit jamais.
    assert_eq!(normalize("Cœur Straße"), "cœur straße");
}

#[test]
fn ac_p2_t5_query_words_normalized() {
    let q = query("  Mosquée   أَذان ").unwrap().unwrap();
    assert_eq!(q.words(), Some("mosquee اذان"));
    assert_eq!((q.tag(), q.lang(), q.from()), (None, None, None));
    // Un filtre seul : pas de mots.
    assert_eq!(query("tag:panne").unwrap().unwrap().words(), None);
}

#[test]
fn ac_p2_t5_query_filters_parsed() {
    let q = query("écran tag:panne-ecran lang:AR from:Imam.Lille@Example.org noir").unwrap().unwrap();
    assert_eq!(q.words(), Some("ecran noir"));
    assert_eq!(q.tag().map(domain::tag::TagSlug::as_str), Some("panne-ecran"));
    assert_eq!(q.lang().map(domain::Locale::as_str), Some("ar"));
    assert_eq!(q.from().map(domain::EmailAddress::as_str), Some("imam.lille@example.org"));
    let only = query("lang:fr-FR").unwrap().unwrap();
    assert_eq!((only.words(), only.lang().map(domain::Locale::as_str)), (None, Some("fr")));
    // Un préfixe inconnu ou en majuscules reste un mot ; un deux-points au milieu aussi.
    assert_eq!(query("TAG:x sujet:panne 10:30").unwrap().unwrap().words(), Some("tag:x sujet:panne 10:30"));
}

#[test]
fn ac_p2_t5_malformed_filter_refused() {
    assert_eq!(query("tag:").unwrap().unwrap_err(), QueryError::Malformed(Filter::Tag));
    assert_eq!(query("tag:Panne").unwrap().unwrap_err(), QueryError::Malformed(Filter::Tag));
    assert_eq!(query("tag:-x").unwrap().unwrap_err(), QueryError::Malformed(Filter::Tag));
    assert_eq!(query("lang:").unwrap().unwrap_err(), QueryError::Malformed(Filter::Lang));
    assert_eq!(query("lang:arabe").unwrap().unwrap_err(), QueryError::Malformed(Filter::Lang));
    assert_eq!(query("lang:a1").unwrap().unwrap_err(), QueryError::Malformed(Filter::Lang));
    assert_eq!(query("from:").unwrap().unwrap_err(), QueryError::Malformed(Filter::From));
    assert_eq!(query("from:omar").unwrap().unwrap_err(), QueryError::Malformed(Filter::From));
    assert_eq!(query("from:a@b@c").unwrap().unwrap_err(), QueryError::Malformed(Filter::From));
}

#[test]
fn ac_p2_t5_repeated_filter_refused() {
    assert_eq!(query("tag:a tag:b").unwrap().unwrap_err(), QueryError::Repeated(Filter::Tag));
    assert_eq!(query("tag:a tag:a").unwrap().unwrap_err(), QueryError::Repeated(Filter::Tag));
    assert_eq!(query("lang:ar mot lang:fr").unwrap().unwrap_err(), QueryError::Repeated(Filter::Lang));
    assert_eq!(query("from:a@b.org from:c@d.org").unwrap().unwrap_err(), QueryError::Repeated(Filter::From));
    // La première erreur dans l'ordre du texte l'emporte.
    assert_eq!(query("lang:x1 tag:a tag:b").unwrap().unwrap_err(), QueryError::Malformed(Filter::Lang));
}

/// Texte mêlant arabe (lettres, voyelles, tatweel, chiffres), latin accentué, accents combinants et blancs.
fn mixed() -> impl Strategy<Value = String> {
    let chars = prop_oneof![
        proptest::char::range('\u{0600}', '\u{06FF}'),
        proptest::char::range('\u{0020}', '\u{024F}'),
        proptest::char::range('\u{0300}', '\u{036F}'),
        proptest::char::range('\u{0370}', '\u{04FF}'),
        Just('İ'),
        Just('Σ'),
        Just(' '),
    ];
    proptest::collection::vec(chars, 0..64).prop_map(|v| v.into_iter().collect())
}

proptest! {
    #[test]
    fn prop_arabic_normalize_idempotent(text in mixed()) {
        let once = normalize(&text);
        prop_assert_eq!(normalize(&once), once.clone(), "texte : {:?}", text);
    }

    /// Jamais plus de caractères qu'à l'entrée : la borne `SEARCH_TEXT_MAX_CHARS` tient après normalisation.
    #[test]
    fn prop_p2_t5_normalize_never_grows(text in mixed()) {
        let out = normalize(&text);
        prop_assert!(out.chars().count() <= text.chars().count(), "{:?} -> {:?}", text, out);
    }

    #[test]
    fn prop_p2_t5_normalize_never_grows_any_char(text in "\\PC{0,64}") {
        let out = normalize(&text);
        prop_assert!(out.chars().count() <= text.chars().count(), "{:?} -> {:?}", text, out);
    }
}

#[test]
fn ac_p2_t5_fold_table_pairs_each_letter_once() {
    use domain::search::{FOLD_FROM, FOLD_TO};
    let from: Vec<char> = FOLD_FROM.chars().collect();
    assert_eq!(from.len(), FOLD_TO.chars().count());
    let mut unique = from.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), from.len(), "lettre en double dans {FOLD_FROM}");
    // Aucune cible n'est elle-même remplacée : c'est ce qui rend la normalisation idempotente.
    assert!(FOLD_TO.chars().all(|c| !from.contains(&c)), "{FOLD_TO}");
}

#[test]
fn ac_p2_t5_invisibles_removed_and_blanks_collapsed() {
    assert_eq!(normalize("شاشة\u{200F} سوداء"), "شاشه سوداء");
    assert_eq!(normalize("écran\n\n\téteint\u{00A0}noir\r\n"), "ecran eteint noir ");
    assert_eq!(normalize("a\u{FEFF}b\u{200B}c\u{061C}d\u{200C}e\u{200D}f\u{200E}g"), "abcdefg");
    assert_eq!(normalize("a \u{200B} b\u{2003}\u{3000}c"), "a b c");
    // Contrôles de direction : retirés aussi.
    assert_eq!(normalize("\u{202E}abc\u{202C}\u{2066}d\u{2069}"), "abcd");
}

#[test]
fn ac_p2_t5_nothing_to_search_refused() {
    // Seulement des voyelles ou un tatweel : rien à chercher, la page le dit au lieu de tout montrer.
    assert_eq!(query("َ ُ").unwrap().unwrap_err(), QueryError::Empty);
    assert_eq!(query("tag:panne ـ").unwrap().unwrap_err(), QueryError::Empty);
    assert_eq!(query("\u{200B}x").unwrap().unwrap().words(), Some("x"));
}

/// P4-T2b : mots cherchés par le public.
#[test]
fn ac_p4_t2b_words_normalized_once_each() {
    let words = |text: &str| SearchText::parse(text).ok().flatten().and_then(|t| Words::parse(&t));
    let list = |text: &str| words(text).map(|w| w.as_slice().join("|"));
    assert_eq!(list("  L'ÉCRAN  noir écran l'ecran ").as_deref(), Some("l'ecran|noir|ecran"));
    assert_eq!(list("أَوْقَاتُ الصَّلاة اوقات").as_deref(), Some("اوقات|الصلاه"));
    assert_eq!(list("tag:x 100%").as_deref(), Some("tag:x|100%"), "aucun filtre");
    assert_eq!(list("\u{064E} \u{0640}"), None, "rien ne reste");
    assert_eq!(list("ecran \u{064E}").as_deref(), Some("ecran"), "un mot vide ne compte pas");
}

/// P1-T22j : les mots qui sont, à eux seuls, le numéro d'une demande la font trouver ; le préfixe de l'instance est
/// facultatif, en majuscules ou non, et les chiffres peuvent être arabes.
#[test]
fn ac_p1_t22_words_may_be_a_request_number() {
    let prefix = domain::ConversationPrefix::parse("WS").unwrap();
    let number = |text: &str| query(text).unwrap().unwrap().or_number(&prefix).number().map(|n| n.get());
    for text in ["WS-1003", "ws-1003", " 1003 ", "WS-١٠٠٣", "1003 lang:fr"] {
        assert_eq!(number(text), Some(1003), "{text}");
    }
    for text in [
        "AB-1003",
        "WS1003",
        "WS-",
        "WS-01003",
        "0",
        "-1003",
        "WS-WS-1003",
        "WS-1003 écran",
        "lang:fr",
        "99999999999999999999",
    ] {
        assert_eq!(number(text), None, "{text}");
    }
    assert_eq!(query("WS-1003").unwrap().unwrap().number(), None);
}
