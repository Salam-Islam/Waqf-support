//! P1-T8a : les vues de la liste et leur nom dans l'URL (`?view=`), lu aussi par la requête SQL.

use domain::inbox::InboxView;

#[test]
fn ac_p1_t8a_view_names_are_fixed_and_round_trip() {
    let names: Vec<&str> = InboxView::ALL.iter().map(|view| view.as_str()).collect();
    assert_eq!(
        names,
        ["unassigned", "mine", "pending", "open", "resolved", "spam", "snoozed", "mentions", "late", "soon"]
    );
    for view in InboxView::ALL {
        assert_eq!(InboxView::parse(view.as_str()), Some(view));
    }
    assert_eq!(InboxView::parse("sensitive"), None, "la vue Sensibles est retirée");
}

/// P2-T4c (F-INBOX-1, F-SLA-1) : « En retard (SLA) » et « Bientôt en retard » ont leur nom fixe dans l'URL.
#[test]
fn ac_p2_t4_sla_views_named() {
    assert_eq!(InboxView::parse("late"), Some(InboxView::Late));
    assert_eq!(InboxView::parse("soon"), Some(InboxView::Soon));
    assert_eq!(InboxView::Late.as_str(), "late");
    assert_eq!(InboxView::Soon.as_str(), "soon");
}
