//! P1-T14 : le filtre de la liste par agent et son nom dans l'URL (`?assignee=`), lu aussi par la requête SQL.

use domain::inbox::AssigneeFilter;

#[test]
fn ac_p1_t14_assignee_filter_names_are_fixed_and_round_trip() {
    let names: Vec<&str> = AssigneeFilter::ALL.iter().map(|filter| filter.as_str()).collect();
    assert_eq!(names, ["me", "unassigned"]);
    for filter in AssigneeFilter::ALL {
        assert_eq!(AssigneeFilter::parse(filter.as_str()), Some(filter));
    }
    for other in ["", "Me", "me ", "mine", "nobody"] {
        assert_eq!(AssigneeFilter::parse(other), None, "{other:?}");
    }
}
