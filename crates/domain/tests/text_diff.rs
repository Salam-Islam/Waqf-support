//! P4-T1g1 : différences par lignes entre deux versions d'un texte (SPEC F-KB-2).

use domain::limits;
use domain::text_diff::{DiffLine, DiffPart, diff, hunks};
use proptest::prelude::*;

fn same(line: &str) -> DiffLine {
    DiffLine::Same(line.to_owned())
}

fn removed(line: &str) -> DiffLine {
    DiffLine::Removed(line.to_owned())
}

fn added(line: &str) -> DiffLine {
    DiffLine::Added(line.to_owned())
}

/// Reconstruit l'ancien texte (`old`) ou le nouveau.
fn side(lines: &[DiffLine], old: bool) -> String {
    let kept: Vec<&str> = lines
        .iter()
        .filter_map(|line| match line {
            DiffLine::Same(text) => Some(text.as_str()),
            DiffLine::Removed(text) => old.then_some(text.as_str()),
            DiffLine::Added(text) => (!old).then_some(text.as_str()),
        })
        .collect();
    kept.join("\n")
}

#[test]
fn ac_p4_t1g_diff_by_lines() {
    assert_eq!(diff("a\nb\nc", "a\nB\nc"), [same("a"), removed("b"), added("B"), same("c")]);
    assert_eq!(diff("a", "a\nb"), [same("a"), added("b")]);
    assert_eq!(diff("a\nb", "b"), [removed("a"), same("b")]);
    assert_eq!(
        diff("a\nb\nc\nd", "x\nb\ny\nd"),
        [removed("a"), added("x"), same("b"), removed("c"), added("y"), same("d")]
    );
    // Deux lignes retirées se suivent, puis les deux ajoutées.
    assert_eq!(diff("a\nb", "c\nd"), [removed("a"), removed("b"), added("c"), added("d")]);
    assert_eq!(diff("a", "a"), [same("a")]);
    assert_eq!(diff("", ""), []);
    assert_eq!(diff("", "a"), [added("a")]);
    assert_eq!(diff("a", ""), [removed("a")]);
    assert_eq!(diff("a\n", "a"), [same("a"), removed("")]);
    // Des lignes répétées : préfixe et suffixe communs ne se chevauchent pas.
    assert_eq!(diff("a\na", "a\na\na"), [same("a"), same("a"), added("a")]);
}

/// Cas où la plus longue sous-suite commune est au milieu (ni préfixe ni suffixe).
#[test]
fn ac_p4_t1g_diff_keeps_common_middle() {
    let got = diff("1\nk\nl\n2", "3\n4\nk\n5\nl\n6");
    assert_eq!(got, [removed("1"), added("3"), added("4"), same("k"), added("5"), same("l"), removed("2"), added("6")]);
}

/// Milieu de `rows` lignes distinctes, avec la ligne commune `k` à la place `at`.
fn block(prefix: &str, rows: usize, at: usize) -> String {
    let lines: Vec<String> = (0..rows).map(|n| if n == at { "k".to_owned() } else { format!("{prefix}{n}") }).collect();
    lines.join("\n")
}

/// Au plus `ARTICLE_DIFF_MAX_CELLS` cases, la ligne commune du milieu est trouvée ; une ligne de plus, le milieu entier
/// est retiré puis ajouté. Le préfixe et le suffixe communs restent `Same` dans les deux cas et ne comptent pas.
#[test]
fn ac_p4_t1g_diff_cost_bounded() {
    assert_eq!(limits::ARTICLE_DIFF_MAX_CELLS, 2_000 * 2_000);
    let wrap = |middle: String| format!("début\n{middle}\nfin");
    for (rows, found) in [(2_000, true), (2_001, false)] {
        let (old, new) = (wrap(block("a", rows, 1_000)), wrap(block("b", 2_000, 900)));
        let got = diff(&old, &new);
        assert_eq!((got.first(), got.last()), (Some(&same("début")), Some(&same("fin"))));
        assert_eq!(got.contains(&same("k")), found, "{rows}");
        assert_eq!((side(&got, true), side(&got, false)), (old, new));
        if !found {
            let first_added = got.iter().position(|l| matches!(l, DiffLine::Added(_)));
            let last_removed = got.iter().rposition(|l| matches!(l, DiffLine::Removed(_)));
            assert!(last_removed < first_added);
        }
    }

    // Les pires textes d'un article (65 536 lignes vides) se comparent sans excès. Dans le même test, après la borne :
    // sans elle, ce cas prendrait plusieurs Gio.
    let blank = "\n".repeat(limits::ARTICLE_BODY_MAX_BYTES);
    let other = "x\n".repeat(limits::ARTICLE_BODY_MAX_BYTES / 2);
    for (old, new) in [(&blank, &other), (&other, &blank), (&blank, &blank)] {
        let got = diff(old, new);
        assert_eq!((&side(&got, true), &side(&got, false)), (old, new));
    }
    // Une seule ligne face à 65 536 : sous la borne, elle est retrouvée.
    let new = format!("a{blank}b");
    assert!(diff("z\n\ny", &new).contains(&same("")));
}

fn shown(lines: &[DiffLine]) -> impl Iterator<Item = DiffPart> {
    lines.iter().cloned().map(DiffPart::Line)
}

#[test]
fn ac_p4_t1g_hunks_fold_unchanged_lines() {
    let numbered = |from: usize, to: usize| (from..to).map(|n| same(&n.to_string())).collect::<Vec<_>>();
    let mut lines = numbered(0, 10);
    lines.push(added("+"));
    lines.extend(numbered(10, 17));
    lines.push(removed("-"));
    lines.extend(numbered(17, 22));
    let expected: Vec<DiffPart> = [DiffPart::Hidden(7)]
        .into_iter()
        // 3 avant l'ajout, l'ajout, 3 après ; 1 cachée ; 3 avant le retrait, le retrait, 3 après.
        .chain(shown(&lines[7..14]))
        .chain([DiffPart::Hidden(1)])
        .chain(shown(&lines[15..22]))
        .chain([DiffPart::Hidden(2)])
        .collect();
    assert_eq!(hunks(lines, 3), expected);

    // Deux changements proches : rien de caché entre eux.
    let mut near = vec![added("+")];
    near.extend(numbered(0, 6));
    near.push(removed("-"));
    assert_eq!(hunks(near.clone(), 3), shown(&near).collect::<Vec<_>>());
    // Sans changement, tout est caché ; sans ligne, rien.
    assert_eq!(hunks(numbered(0, 5), 3), [DiffPart::Hidden(5)]);
    assert_eq!(hunks(Vec::new(), 3), []);
    assert_eq!(
        hunks(vec![same("a"), added("b"), same("c")], 0),
        [DiffPart::Hidden(1), DiffPart::Line(added("b")), DiffPart::Hidden(1)]
    );
}

/// Longueur de la plus longue sous-suite commune, par la définition.
fn longest(a: &[&str], b: &[&str]) -> usize {
    match (a.split_first(), b.split_first()) {
        (Some((x, rest_a)), Some((y, rest_b))) => {
            if x == y {
                1 + longest(rest_a, rest_b)
            } else {
                longest(rest_a, b).max(longest(a, rest_b))
            }
        }
        _ => 0,
    }
}

fn lines_of(text: &str) -> Vec<&str> {
    if text.is_empty() { Vec::new() } else { text.split('\n').collect() }
}

proptest! {
    #[test]
    fn ac_p4_t1g_prop_diff_rebuilds_both_texts(old in "(?s).{0,200}", new in "(?s).{0,200}") {
        let got = diff(&old, &new);
        prop_assert_eq!(side(&got, true), old);
        prop_assert_eq!(side(&got, false), new);
    }

    #[test]
    fn ac_p4_t1g_prop_diff_is_minimal(old in "([abc]?\n){0,7}[abc]?", new in "([abc]?\n){0,7}[abc]?") {
        let got = diff(&old, &new);
        let kept = got.iter().filter(|l| matches!(l, DiffLine::Same(_))).count();
        prop_assert_eq!(kept, longest(&lines_of(&old), &lines_of(&new)));
        prop_assert_eq!(side(&got, true), old);
        prop_assert_eq!(side(&got, false), new);
    }

    #[test]
    fn ac_p4_t1g_prop_hunks_keep_changes(old in "([ab]\n){0,30}", new in "([ab]\n){0,30}", context in 0_usize..5) {
        let lines = diff(&old, &new);
        let parts = hunks(lines.clone(), context);
        let mut at = 0;
        for part in &parts {
            match part {
                DiffPart::Line(line) => {
                    prop_assert_eq!(lines.get(at), Some(line));
                    at += 1;
                }
                DiffPart::Hidden(n) => {
                    let hidden = lines.iter().skip(at).take(*n);
                    prop_assert!(*n > 0 && hidden.clone().count() == *n);
                    prop_assert!(hidden.into_iter().all(|l| matches!(l, DiffLine::Same(_))));
                    at += n;
                }
            }
        }
        prop_assert_eq!(at, lines.len());
    }
}
