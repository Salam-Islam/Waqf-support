//! P2-T37b : ce qui part vraiment, selon le serveur et l'écran.

use domain::outgoing::{Chosen, Ground, Lock, Outgoing, Sending};

const HERE: &str = "https://support.example.org";
const ALL_ON: Outgoing = Outgoing { sending: Sending::RepliesAndAcks, canary: true };
const NOTHING: Outgoing = Outgoing { sending: Sending::Off, canary: false };

fn ground(start: Outgoing, lock: Option<Lock>) -> Ground {
    Ground { start, lock, origin: HERE.to_owned() }
}

fn decided(outgoing: Outgoing, origin: &str) -> Chosen {
    Chosen { outgoing, origin: origin.to_owned() }
}

#[test]
fn ac_p2_t37_screen_wins_over_the_file_but_not_over_a_lock() {
    assert_eq!(ground(ALL_ON, None).in_force(None), ALL_ON, "jamais enregistré : le fichier");
    assert_eq!(ground(ALL_ON, None).in_force(Some(&decided(NOTHING, HERE))), NOTHING);
    assert_eq!(ground(NOTHING, None).in_force(Some(&decided(ALL_ON, HERE))), ALL_ON);
    let only_canary = Outgoing { sending: Sending::Off, canary: true };
    for (lock, left) in [(Lock::Server, only_canary), (Lock::ReplyKey, only_canary), (Lock::Secrets, NOTHING)] {
        assert_eq!(ground(NOTHING, Some(lock)).in_force(Some(&decided(ALL_ON, HERE))), left, "{lock:?}");
        assert_eq!(ground(ALL_ON, Some(lock)).in_force(None), left, "{lock:?}");
        assert_eq!(ground(NOTHING, Some(lock)).in_force(None), NOTHING, "{lock:?}");
    }
}

/// Une base restaurée sur une autre installation n'écrit à personne, même si le fichier de celle-ci envoie.
#[test]
fn ac_p2_t37_copied_database_sends_nothing() {
    let elsewhere = decided(ALL_ON, "https://essai.example.org");
    let ground = ground(ALL_ON, None);
    assert_eq!(ground.in_force(Some(&elsewhere)), NOTHING);
    assert!(ground.is_elsewhere(Some(&elsewhere)));
    assert!(!ground.is_elsewhere(Some(&decided(ALL_ON, HERE))) && !ground.is_elsewhere(None));
}

/// « Rien » à l'écran laisse partir les annonces à l'équipe ; un verrou, une autre adresse ou une installation jamais réglée, non.
#[test]
fn ac_p2_t37_nothing_to_people_still_warns_the_team() {
    let (off, on) = (ground(NOTHING, None), ground(ALL_ON, None));
    assert!(off.serves_team(Some(&decided(NOTHING, HERE))) && on.serves_team(None));
    assert!(!off.serves_team(None) && !on.serves_team(Some(&decided(ALL_ON, "https://essai.example.org"))));
    for lock in [Lock::Server, Lock::Secrets, Lock::ReplyKey] {
        assert!(!ground(ALL_ON, Some(lock)).serves_team(Some(&decided(ALL_ON, HERE))), "{lock:?}");
    }
}

#[test]
fn ac_p2_t37_sending_more_is_told_from_sending_less() {
    let replies = |canary| Outgoing { sending: Sending::Replies, canary };
    for (new, old, more) in [
        (ALL_ON, NOTHING, true),
        (ALL_ON, replies(true), true),
        (replies(true), replies(false), true),
        (replies(true), Outgoing { sending: Sending::RepliesAndAcks, canary: false }, true),
        (NOTHING, ALL_ON, false),
        (replies(false), replies(false), false),
        (replies(false), ALL_ON, false),
    ] {
        assert_eq!(new.sends_more_than(old), more, "{old:?} vers {new:?}");
    }
    assert!(ALL_ON.acks() && !replies(true).acks());
    for mode in Sending::ALL {
        assert_eq!(Sending::parse(mode.as_str()), Some(mode));
    }
    assert_eq!(Sending::parse("on"), None);
}
