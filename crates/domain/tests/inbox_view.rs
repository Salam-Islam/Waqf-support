//! P1-T8a : les vues de la liste et leur nom dans l'URL (`?view=`), lu aussi par la requête SQL.

use domain::inbox::InboxView;

#[test]
fn ac_p1_t8a_view_names_are_fixed_and_round_trip() {
    let names: Vec<&str> = InboxView::ALL.iter().map(|view| view.as_str()).collect();
    assert_eq!(names, ["unassigned", "mine", "pending", "open", "resolved", "spam", "snoozed", "mentions"]);
    for view in InboxView::ALL {
        assert_eq!(InboxView::parse(view.as_str()), Some(view));
    }
    assert_eq!(InboxView::parse("sensitive"), None, "la vue Sensibles est retirée");
}
