//! P2-T6c : chiffres de priorité 2 (SPEC F-REPORT-3), calcul pur. Faits inventés.

use domain::Timestamp;
use domain::report::Period;
use domain::report_improve::{Exchange, Slot, automation_candidates, median_replies, slot, weekly};

fn many(topic: &str, n: usize, replies: u64, from_library: bool) -> Vec<Exchange> {
    vec![Exchange { topic: Some(topic.to_owned()), replies, from_library }; n]
}

#[test]
fn ac_p2_t6c_automation_candidates_listed() {
    let mut all = many("horaires", 11, 1, true);
    all.extend(many("horaires", 9, 3, false));
    // La moitié pile n'est pas une majorité.
    all.extend(many("compte", 10, 1, true));
    all.extend(many("compte", 10, 1, false));
    // Une réponse de la bibliothèque suivie d'autres ne compte pas.
    all.extend(many("adresse", 20, 2, true));
    // Trop rare.
    all.extend(many("rare", 19, 1, true));
    all.extend(vec![Exchange { topic: None, replies: 1, from_library: true }; 30]);
    assert_eq!(automation_candidates(&all), vec!["horaires".to_owned()]);
}

#[test]
fn ac_p2_t6c_median_replies_by_topic() {
    // Trois demandes dans le désordre : la médiane demande un tri et un rang arrondi au-dessus.
    let mut all = many("a", 1, 5, false);
    all.extend(many("a", 1, 1, false));
    all.extend(many("a", 1, 3, false));
    all.extend(many("b", 1, 0, false));
    let medians = median_replies(&all);
    assert_eq!(medians.get(&Some("a".to_owned())), Some(&(3, 3)));
    assert_eq!(medians.get(&Some("b".to_owned())), Some(&(1, 0)));
    assert_eq!(medians.len(), 2);
}

#[test]
fn ac_p2_t6c_load_slot_by_day_and_four_hours() -> Result<(), Box<dyn std::error::Error>> {
    // Lundi 7 décembre 2026, 0 h UTC.
    let monday = 1_796_601_600_000_000;
    let at = Timestamp::from_unix_micros;
    assert_eq!(slot(at(monday)?, 0), Slot { day: 0, band: 0 });
    assert_eq!(slot(at(monday - 1)?, 0), Slot { day: 6, band: 5 });
    assert_eq!(slot(at(monday - 1)?, 3600), Slot { day: 0, band: 0 });
    assert_eq!(slot(at(monday + 4 * 3_600_000_000)?, 0), Slot { day: 0, band: 1 });
    assert_eq!(slot(at(monday)?, -3600), Slot { day: 6, band: 5 });
    Ok(())
}

/// Sous 5 demandes, la médiane d'un thème ne se montre pas ; chaque fait reste dans sa semaine.
#[test]
fn ac_p2_t6c_weekly_masks_small_topics() -> Result<(), Box<dyn std::error::Error>> {
    let monday = 1_796_601_600_000_000;
    let at = Timestamp::from_unix_micros;
    let period = Period::ending_before(at(monday + 7 * 86_400_000_000)?, 1)?;
    let mut resolved: Vec<_> = many("a", 5, 2, false).into_iter().map(|e| (monday, e)).collect();
    resolved.extend(many("b", 4, 2, false).into_iter().map(|e| (monday, e)));
    resolved.extend(many("a", 9, 7, false).into_iter().map(|e| (monday - 1, e)));
    let resolved = resolved.into_iter().map(|(t, e)| at(t).map(|t| (t, e))).collect::<Result<Vec<_>, _>>()?;
    // Lundi 23 h UTC, mardi 1 h là-bas : la charge se lit à l'heure du fuseau.
    let mut opened = vec![(at(monday)?, 0); 5];
    opened.push((at(monday - 1)?, 0));
    opened.extend(vec![(at(monday + 23 * 3_600_000_000)?, 7_200); 6]);
    let weeks = weekly(&period, &resolved, &opened);
    let [week] = weeks.as_slice() else { return Err("une semaine".into()) };
    let medians: Vec<_> = week.medians.values().copied().collect();
    assert_eq!(medians, [Some(2), None]);
    assert_eq!(week.load.get(&Slot { day: 0, band: 0 }), Some(&5));
    assert_eq!(week.load.get(&Slot { day: 1, band: 0 }), Some(&6));
    Ok(())
}
