//! P1-T25b : le menu fermé donné au modèle.

use std::collections::HashSet;
use std::time::Duration;

use domain::limits::{AI_ORDER_TIMEOUT, AI_ORDERS_KEEP, PAROLE_MAX_CHARS};
use domain::parole::{Gesture, Order, Page};
use domain::parole_menu::menu;

#[test]
fn ac_p1_t25_model_menu_is_closed_and_never_sends() {
    let all = menu("je m'occupe de celle-là");
    assert_eq!(all.len(), 28);
    assert!(all.contains(&(
        Order::Do(Gesture::AssignMe),
        "sur la demande affichée : me l'attribuer, je m'en occupe moi-même"
    )));
    assert!(all.iter().any(|(order, _)| *order == Order::Open(Page::Bot)));
    // Ni envoi, ni texte libre : rien que des ordres sans paramètre.
    for (order, line) in &all {
        assert!(matches!(order, Order::Go(_) | Order::Open(_) | Order::Do(_) | Order::PassToTeam), "{order:?}");
        assert!(!line.is_empty() && !line.contains(['\n', '<', '>']), "{line}");
    }
    assert_eq!(all.iter().map(|(_, line)| *line).collect::<HashSet<_>>().len(), all.len());
}

/// « occupe-toi de la 1010 » : le geste irait à la demande affichée, peut-être une autre.
#[test]
fn ac_p1_t25_model_menu_without_gestures_on_a_number_or_a_negation() {
    for phrase in [
        "finis-en avec la 1010",
        "انته من الطلب ١٠١٠",
        "ce n'est pas un spam",
        "ليس مزعجا",
        "it isn't spam",
        "jamais de pause",
        "هذا غير مزعج",
    ] {
        let lines = menu(phrase);
        assert_eq!(lines.len(), 16, "{phrase}");
        assert!(lines.iter().all(|(order, _)| matches!(order, Order::Go(_) | Order::Open(_))), "{phrase}");
    }
}

#[test]
fn ac_p1_t25_model_menu_is_empty_without_a_usable_phrase() {
    assert_eq!(menu("  "), []);
    assert_eq!(menu(&"a".repeat(PAROLE_MAX_CHARS + 1)), []);
    assert_eq!(menu(&"a".repeat(PAROLE_MAX_CHARS)).len(), 28);
}

#[test]
fn ac_p1_t25_model_reading_limits() {
    assert_eq!((AI_ORDER_TIMEOUT, AI_ORDERS_KEEP), (Duration::from_mins(1), Duration::from_hours(48)));
}
