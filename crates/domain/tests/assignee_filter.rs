//! P1-T14 : les filtres de la liste par agent et par ancienneté, et leur nom dans l'URL (`?assignee=`, `?older=`).

use std::time::Duration;

use domain::inbox::{AgeFilter, AssigneeFilter, InboxSort, ReplyFilter};
use domain::{AgentId, Timestamp};

#[test]
fn ac_p1_t14_assignee_filter_names_are_fixed_and_round_trip() -> Result<(), Box<dyn std::error::Error>> {
    let names: Vec<String> = AssigneeFilter::FIXED.iter().map(|filter| filter.param()).collect();
    assert_eq!(names, ["me", "unassigned"]);
    for filter in AssigneeFilter::FIXED {
        assert_eq!(AssigneeFilter::parse(&filter.param()), Some(filter));
    }
    for other in ["", "Me", "me ", "mine", "nobody", "00000000-0000-0000-0000-000000000000"] {
        assert_eq!(AssigneeFilter::parse(other), None, "{other:?}");
    }
    // Un agent précis : son identifiant, toujours réécrit sous sa forme canonique (minuscules, tirets).
    let id = "0195b7c2-7a10-7c3e-8f00-0123456789ab";
    let agent = AssigneeFilter::Agent(AgentId::parse(id)?);
    assert_eq!(AssigneeFilter::parse(id), Some(agent));
    assert_eq!(agent.param(), id);
    assert_eq!(AssigneeFilter::parse(&id.to_uppercase()).map(AssigneeFilter::param).as_deref(), Some(id));
    for other in [&id.replace('-', ""), &format!("{{{id}}}"), &format!("{id} ")] {
        assert_eq!(AssigneeFilter::parse(other), None, "{other:?}");
    }
    Ok(())
}

#[test]
fn ac_p1_t14_age_filter_names_and_cutoff() -> Result<(), Box<dyn std::error::Error>> {
    let names: Vec<&str> = AgeFilter::ALL.iter().map(|age| age.as_str()).collect();
    assert_eq!(names, ["1d", "3d", "7d", "30d"]);
    let days: Vec<u32> = AgeFilter::ALL.iter().map(|age| age.days()).collect();
    assert_eq!(days, [1, 3, 7, 30]);
    for age in AgeFilter::ALL {
        assert_eq!(AgeFilter::parse(age.as_str()), Some(age));
    }
    for other in ["", "3", "3D", "3d ", "2d", "72h", "-3d"] {
        assert_eq!(AgeFilter::parse(other), None, "{other:?}");
    }
    // Durée écoulée en UTC, sans calendrier : 3 jours valent 72 heures.
    let now = Timestamp::from_unix_micros(1_796_000_000_000_000)?;
    assert_eq!(AgeFilter::Days3.cutoff(now), now.checked_sub(Duration::from_hours(72))?);
    assert_eq!(AgeFilter::Day1.cutoff(now), now.checked_sub(Duration::from_hours(24))?);
    // Sous le plus petit instant représentable : le seuil s'y arrête, donc rien n'est plus ancien.
    assert_eq!(AgeFilter::Days30.cutoff(Timestamp::EPOCH), Timestamp::EPOCH);
    Ok(())
}

#[test]
fn ac_p1_t14_reply_filter_and_sort_names() {
    assert_eq!(ReplyFilter::Awaited.as_str(), "awaited");
    assert_eq!(ReplyFilter::parse("awaited"), Some(ReplyFilter::Awaited));
    assert_eq!(InboxSort::Recent.as_str(), "recent");
    assert_eq!(InboxSort::parse("recent"), Some(InboxSort::Recent));
    for other in ["", "Awaited", "awaited ", "1", "yes", "Recent", "priority", "oldest"] {
        assert_eq!((ReplyFilter::parse(other), InboxSort::parse(other)), (None, None), "{other:?}");
    }
}
