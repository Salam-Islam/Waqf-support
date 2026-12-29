//! P2-T42a : où en est la première mise en route.

use domain::first_setup::Step::{Form, Languages, Mailbox, Name, Profile};
use domain::first_setup::{Progress, Standing, Step};

fn progress(done: &[Step], passed: &[Step], ended: bool) -> Progress {
    Progress { done: done.to_vec(), passed: passed.to_vec(), ended }
}

#[test]
fn ac_p2_t42_step_names_round_trip() {
    assert_eq!(Step::ALL.map(Step::as_str), ["name", "profile", "languages", "mailbox", "form"]);
    for step in Step::ALL {
        assert_eq!(Step::parse(step.as_str()), Some(step));
    }
    assert_eq!((Step::parse(""), Step::parse("Name")), (None, None));
}

/// Fait l'emporte sur passé ; le guide en est à la première étape qui reste ; fermé, il n'en montre plus.
#[test]
fn ac_p2_t42_progress_follows_done_and_passed() {
    let start = progress(&[], &[], false);
    assert_eq!((start.current(), start.left()), (Some(Name), Some(5)));
    let some = progress(&[Name, Mailbox], &[Name, Profile], false);
    assert_eq!(
        Step::ALL.map(|step| some.standing(step)),
        [Standing::Done, Standing::Passed, Standing::Todo, Standing::Done, Standing::Todo]
    );
    assert_eq!((some.current(), some.left()), (Some(Languages), Some(2)));
    let all = progress(&[Name, Languages, Form], &[Profile, Mailbox], false);
    assert_eq!((all.current(), all.left()), (None, Some(0)));
    let ended = progress(&[Name], &[], true);
    assert_eq!((ended.current(), ended.left()), (None, None));
}
