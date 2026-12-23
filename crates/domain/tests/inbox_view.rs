//! P1-T8a : les vues de la liste et leur nom dans l'URL (`?view=`), lu aussi par la requête SQL.

use domain::inbox::InboxView;

#[test]
fn ac_p1_t8a_view_names_are_fixed_and_round_trip() {
    let names: Vec<&str> = InboxView::ALL.iter().map(|view| view.as_str()).collect();
    assert_eq!(
        names,
        [
            "unassigned",
            "mine",
            "pending",
            "open",
            "resolved",
            "spam",
            "snoozed",
            "mentions",
            "late",
            "soon",
            "mine-pending",
            "mine-snoozed"
        ]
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

/// P1-T22c : « À moi » et « Toutes » ont chacune trois onglets (À traiter, En attente, En pause) ; les autres vues n'en
/// ont pas. Une vue sans entrée propre dans la navigation se range sous « Toutes », jamais sous « À moi ».
#[test]
fn ac_p1_t22_views_have_three_tabs_and_one_place() {
    let mine = [InboxView::Mine, InboxView::MinePending, InboxView::MineSnoozed];
    let all = [InboxView::Open, InboxView::Pending, InboxView::Snoozed];
    for view in InboxView::ALL {
        let (tabs, place) = match view {
            InboxView::Mine | InboxView::MinePending | InboxView::MineSnoozed => (Some(mine), InboxView::Mine),
            InboxView::Open | InboxView::Pending | InboxView::Snoozed => (Some(all), InboxView::Open),
            InboxView::Unassigned | InboxView::Mentions => (None, view),
            InboxView::Late | InboxView::Soon | InboxView::Resolved | InboxView::Spam => (None, InboxView::Open),
        };
        assert_eq!((view.tabs(), view.place()), (tabs, place), "{view:?}");
    }
}
