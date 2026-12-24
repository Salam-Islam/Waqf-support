//! Mesure du masquage (P6-T9e1, AI §5) sur le jeu fictif `masking/cases.txt`, qui dit en tête comment l'annoter. Le masque
//! est une fonction « texte → places masquées, en octets » : les règles aujourd'hui, un détecteur ensuite (P6-T9e3).
//!
//! Une donnée est **entière** si toutes ses lettres et tous ses chiffres sont masqués, **partielle** s'il en reste, **oubliée**
//! si aucun n'est masqué. Un **masquage à tort** est une place masquée qui ne touche aucune donnée ; un masque qui déborde
//! d'une donnée sur le texte voisin n'est pas compté. Tableau : `cargo test -p ai --test masking -- --nocapture`.

use std::collections::BTreeMap;
use std::ops::Range;

use ai::detector::{Category, Detection, redact_checked};
use ai::profile::Profile;
use ai::redact::{Redacted, redact};
use ai::scripted::ScriptedDetector;

const FIXTURE: &str = include_str!("masking/cases.txt");
/// Jamais regardé pour régler un détecteur : il vérifie que le réglage choisi sur l'autre jeu tient ailleurs.
const CONTROL: &str = include_str!("masking/control.txt");
const CATEGORIES: [&str; 7] = ["personne", "email", "téléphone", "adresse", "numéro", "secret", "ip"];
const LANGUAGES: [&str; 3] = ["fr", "ar", "en"];

/// Catégorie et place d'une donnée, en octets.
type Datum = (&'static str, Range<usize>);

struct Case {
    lang: String,
    trap: String,
    text: String,
    data: Vec<Datum>,
}

/// Retire les annotations d'un message et retient leurs places.
fn annotated(raw: &str) -> Result<(String, Vec<Datum>), String> {
    let (mut text, mut data, mut rest) = (String::new(), Vec::new(), raw);
    while let Some((before, after)) = rest.split_once('⟦') {
        text.push_str(before);
        let (inside, after) = after.split_once('⟧').ok_or("annotation non fermée")?;
        let (name, value) = inside.split_once(':').ok_or("annotation sans « : »")?;
        let category = CATEGORIES.into_iter().find(|&c| c == name).ok_or_else(|| format!("catégorie « {name} »"))?;
        if before.contains('⟧') || value.contains('⟦') || !value.chars().any(char::is_alphanumeric) {
            return Err(format!("annotation mal formée : {inside}"));
        }
        data.push((category, text.len()..text.len() + value.len()));
        text.push_str(value);
        rest = after;
    }
    if rest.contains('⟧') {
        return Err("« ⟧ » sans « ⟦ »".to_owned());
    }
    text.push_str(rest);
    Ok((text, data))
}

fn parse(fixture: &str) -> Result<Vec<Case>, String> {
    let mut blocks = fixture.split("\n=== ");
    let head = blocks.next().unwrap_or_default();
    if head.lines().any(|line| !line.starts_with('#') && !line.is_empty()) {
        return Err("seules des lignes « # » précèdent le premier cas".to_owned());
    }
    blocks
        .map(|block| {
            let (title, body) = block.split_once('\n').ok_or_else(|| format!("cas vide : {block}"))?;
            let (lang, trap) = title.split_once(' ').ok_or_else(|| format!("titre sans piège : {title}"))?;
            let body = body.trim_end();
            if !LANGUAGES.contains(&lang) || trap.is_empty() || body.is_empty() || body.contains("===") {
                return Err(format!("cas mal formé : {title}"));
            }
            let (text, data) = annotated(body).map_err(|error| format!("{title} : {error}"))?;
            if (trap == "sans-donnee") != data.is_empty() {
                return Err(format!("« sans-donnee » veut dire sans annotation, et l'inverse : {body}"));
            }
            Ok(Case { lang: lang.to_owned(), trap: trap.to_owned(), text, data })
        })
        .collect()
}

/// Premier repère (`[TEL_1]`) du texte masqué : ce qui le précède, le repère, la suite.
fn next_tag(masked: &str) -> Option<(&str, &str, &str)> {
    masked.match_indices('[').find_map(|(start, _)| {
        let (before, from) = masked.split_at_checked(start)?;
        let (tag, after) = from.split_at_checked(from.find(']')? + 1)?;
        let (word, number) = tag.strip_prefix('[')?.strip_suffix(']')?.split_once('_')?;
        let ours = !word.is_empty()
            && word.chars().all(|c| c.is_ascii_uppercase())
            && !number.is_empty()
            && number.chars().all(|c| c.is_ascii_digit());
        ours.then_some((before, tag, after))
    })
}

/// Places masquées par les règles (profil local, rien de connu).
fn rules(input: &str) -> Result<Vec<Range<usize>>, String> {
    places(input, &redact(&Profile::local(), input, &[]).map_err(|error| error.to_string())?)
}

/// Places masquées, retrouvées en alignant le texte masqué, par les règles ou avec le second filet, sur l'original.
fn places(input: &str, redacted: &Redacted) -> Result<Vec<Range<usize>>, String> {
    let lost = || format!("alignement impossible : {input} → {}", redacted.text());
    let value = |tag: &str| redacted.restore(tag).map_err(|_| lost());
    let (mut spans, mut at, mut masked) = (Vec::new(), 0, redacted.text());
    while let Some((before, tag, after)) = next_tag(masked) {
        if !input.get(at..).is_some_and(|rest| rest.starts_with(before)) {
            return Err(lost());
        }
        at += before.len();
        let original = value(tag)?;
        let end = if original == tag {
            // Un secret ne revient pas : il s'arrête où reprend ce qui le suit.
            let anchor = match next_tag(after) {
                Some(("", following, _)) => value(following)?,
                Some((literal, _, _)) => literal.to_owned(),
                None => after.to_owned(),
            };
            let skip = input.get(at..).and_then(|rest| rest.chars().next()).ok_or_else(lost)?.len_utf8();
            if anchor.is_empty() {
                input.len()
            } else if next_tag(after).is_none() {
                input.len().checked_sub(anchor.len()).ok_or_else(lost)?
            } else {
                at + skip + input.get(at + skip..).and_then(|rest| rest.find(&anchor)).ok_or_else(lost)?
            }
        } else if input.get(at..).is_some_and(|rest| rest.starts_with(&original)) {
            at + original.len()
        } else {
            return Err(lost());
        };
        spans.push(at..end);
        (at, masked) = (end, after);
    }
    if input.get(at..) != Some(masked) {
        return Err(lost());
    }
    Ok(spans)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Tally {
    full: usize,
    partial: usize,
    missed: usize,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Report {
    /// Par langue et catégorie.
    data: BTreeMap<(String, &'static str), Tally>,
    /// Par langue : places masquées à tort.
    false_alarms: BTreeMap<String, usize>,
    /// Par langue : cas sans donnée où quelque chose est masqué.
    plain_touched: BTreeMap<String, usize>,
    /// Ce qui n'est pas entièrement masqué et ce qui l'est à tort, pour l'affichage.
    details: Vec<String>,
}

impl Report {
    fn total(&self, lang: &str) -> Tally {
        self.data.iter().filter(|((of, _), _)| of == lang).fold(Tally::default(), |sum, (_, t)| Tally {
            full: sum.full + t.full,
            partial: sum.partial + t.partial,
            missed: sum.missed + t.missed,
        })
    }

    fn of(map: &BTreeMap<String, usize>, lang: &str) -> usize {
        map.get(lang).copied().unwrap_or(0)
    }

    fn table(&self) -> String {
        let mut table = "langue catégorie  total entières partielles oubliées\n".to_owned();
        for ((lang, category), t) in &self.data {
            let total = t.full + t.partial + t.missed;
            table += &format!("{lang:<6} {category:<10} {total:>5} {:>8} {:>10} {:>8}\n", t.full, t.partial, t.missed);
        }
        for lang in LANGUAGES {
            let t = self.total(lang);
            table += &format!(
                "{lang} : {} données, {} entières, {} partielles, {} oubliées ; {} masquages à tort ({} cas sans donnée touchés)\n",
                t.full + t.partial + t.missed,
                t.full,
                t.partial,
                t.missed,
                Self::of(&self.false_alarms, lang),
                Self::of(&self.plain_touched, lang),
            );
        }
        table
    }
}

fn measure(cases: &[Case], mask: impl Fn(&str) -> Result<Vec<Range<usize>>, String>) -> Result<Report, String> {
    let mut report = Report::default();
    for case in cases {
        let spans = mask(&case.text)?;
        let part = |range: &Range<usize>| case.text.get(range.clone()).unwrap_or_default().replace('\n', " ");
        for (category, range) in &case.data {
            let (mut covered, mut bare) = (0, 0);
            for (i, _) in case.text.char_indices().filter(|(i, c)| range.contains(i) && c.is_alphanumeric()) {
                if spans.iter().any(|span| span.contains(&i)) { covered += 1 } else { bare += 1 }
            }
            let tally = report.data.entry((case.lang.clone(), category)).or_default();
            let verdict = match (covered, bare) {
                (_, 0) => {
                    tally.full += 1;
                    continue;
                }
                (0, _) => {
                    tally.missed += 1;
                    "oubliée"
                }
                _ => {
                    tally.partial += 1;
                    "partielle"
                }
            };
            report.details.push(format!("{} {} {verdict} {category} : {}", case.lang, case.trap, part(range)));
        }
        let wrong: Vec<&Range<usize>> = spans
            .iter()
            .filter(|span| case.data.iter().all(|(_, data)| span.end <= data.start || data.end <= span.start))
            .collect();
        *report.false_alarms.entry(case.lang.clone()).or_default() += wrong.len();
        if case.data.is_empty() && !spans.is_empty() {
            *report.plain_touched.entry(case.lang.clone()).or_default() += 1;
        }
        for span in wrong {
            report.details.push(format!("{} {} à tort : {}", case.lang, case.trap, part(span)));
        }
    }
    Ok(report)
}

#[test]
fn ac_p6_t9_masking_measured_on_the_fixture() -> Result<(), String> {
    let cases = parse(FIXTURE)?;
    assert!(cases.len() >= 150, "{}", cases.len());
    assert!(cases.iter().filter(|case| case.data.is_empty()).count() >= 40);
    for lang in LANGUAGES {
        assert!(cases.iter().filter(|case| case.lang == lang).count() >= 50, "{lang}");
    }
    // Bornes de non-régression, mesurées le 24 déc. 2026 : oubliées, pas entièrement masquées, masquages à tort.
    within_bounds(&cases, [("fr", 29, 30, 1), ("ar", 28, 31, 0), ("en", 24, 27, 1)])?;
    within_bounds(&parse(CONTROL)?, [("fr", 18, 18, 0), ("ar", 15, 15, 0), ("en", 11, 13, 0)])
}

fn within_bounds(cases: &[Case], bounds: [(&str, usize, usize, usize); 3]) -> Result<(), String> {
    let report = measure(cases, rules)?;
    println!("{}\n{}", report.details.join("\n"), report.table());
    for (lang, missed, incomplete, false_alarms) in bounds {
        let t = report.total(lang);
        assert!(t.missed <= missed, "{lang} oubliées {}\n{}", t.missed, report.table());
        assert!(t.missed + t.partial <= incomplete, "{lang} incomplètes {}", t.missed + t.partial);
        let wrong = Report::of(&report.false_alarms, lang);
        assert!(wrong <= false_alarms, "{lang} à tort {wrong}");
    }
    Ok(())
}

#[test]
fn ac_p6_t9_masking_counter_on_hand_cases() -> Result<(), String> {
    let cases = parse(
        "# tête\n=== fr a\nx ⟦personne:Jean Dupont⟧ y\n=== fr b\n⟦personne:Jean Dupont⟧\n=== fr c\n⟦email:a@example.org⟧ zz\n\
         === en sans-donnee\nhello there\n",
    )?;
    // Un faux masque : ces mots, partout.
    let words = |words: &'static [&str]| {
        move |text: &str| {
            Ok(words.iter().flat_map(|w| text.match_indices(w).map(|(i, m)| i..i + m.len())).collect::<Vec<_>>())
        }
    };
    // Deux places qui laissent seulement l'espace : entière. Un seul mot : partielle. Rien : oubliée.
    let report = measure(&cases, words(&["Jean", "Dupont", "zz", "hello"]))?;
    assert_eq!(report.total("fr"), Tally { full: 2, partial: 0, missed: 1 });
    assert_eq!(Report::of(&report.false_alarms, "fr"), 1);
    assert_eq!(Report::of(&report.false_alarms, "en"), 1);
    assert_eq!(Report::of(&report.plain_touched, "en"), 1);
    assert_eq!(Report::of(&report.plain_touched, "fr"), 0);
    let report = measure(&cases, words(&["Jean", "example.org"]))?;
    assert_eq!(report.total("fr"), Tally { full: 0, partial: 3, missed: 0 });
    assert_eq!(report.data.get(&("fr".to_owned(), "email")), Some(&Tally { full: 0, partial: 1, missed: 0 }));
    // Un masque qui déborde d'une donnée n'est pas un masquage à tort.
    let report = measure(&cases, words(&["x Jean"]))?;
    assert_eq!(Report::of(&report.false_alarms, "fr"), 0);

    // Les places des règles, secret compris (il ne revient pas par `restore`).
    let found =
        |text: &str| Ok::<_, String>(rules(text)?.into_iter().filter_map(|r| text.get(r)).map(str::to_owned).collect());
    let cases: [(&str, &[&str]); 4] = [
        ("mdp : Soleil42, a@example.org fin", &["Soleil42", "a@example.org"]),
        ("mdp : Soleil42", &["Soleil42"]),
        ("mdp : Soleil42 merci", &["Soleil42"]),
        ("[x] a@example.org b@example.org", &["a@example.org", "b@example.org"]),
    ];
    for (text, expected) in cases {
        let found: Vec<String> = found(text)?;
        assert_eq!(found, expected, "{text}");
    }
    Ok(())
}

/// Le compteur mesure aussi les règles suivies du second filet (P6-T9e3 y mettra le vrai détecteur).
#[test]
fn ac_p6_t9_masking_counter_takes_a_detector() -> Result<(), String> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().map_err(|e| e.to_string())?;
    let cases = parse("#\n=== fr a\n⟦personne:Karim⟧ a écrit à ⟦email:a@example.org⟧\n")?;
    let report = measure(&cases, |input| {
        let found = vec![Detection { category: Category::Person, bytes: 0..5 }];
        let detector = ScriptedDetector::new(vec![Ok(found), Ok(vec![])]);
        let masked = runtime.block_on(redact_checked(&Profile::local(), &[input], &[], &detector));
        places(input, masked.map_err(|error| error.to_string())?.first().ok_or("un texte par message")?)
    })?;
    assert_eq!(report.total("fr"), Tally { full: 2, partial: 0, missed: 0 });
    assert_eq!(measure(&cases, rules)?.total("fr"), Tally { full: 1, partial: 0, missed: 1 });
    Ok(())
}

#[test]
fn ac_p6_t9_masking_malformed_annotation_refused() {
    for bad in [
        "⟦personne:Jean",
        "⟦personne Jean⟧",
        "⟦nom:Jean⟧",
        "⟦personne:⟧",
        "⟦personne:⟦Jean⟧",
        "Jean⟧",
        "Jean⟧ ⟦personne:Ali⟧",
    ] {
        assert!(annotated(bad).is_err(), "{bad}");
    }
    for bad in [
        "x\n=== fr a\n⟦ip:192.0.2.1⟧",
        "#\n=== de a\nx",
        "#\n=== fr\nx",
        "#\n=== fr a\n\n",
        "#\n=== fr a\nx",
        "#\n=== fr sans-donnee\n⟦ip:192.0.2.1⟧",
    ] {
        assert!(parse(bad).is_err(), "{bad}");
    }
}
