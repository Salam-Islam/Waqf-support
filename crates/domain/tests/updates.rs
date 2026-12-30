//! P2-T52b : numéros de version, et ce qu'il faut faire d'une version qui attend selon le choix du propriétaire.

use domain::updates::{Content, Install, Release, Step, UpdateMode, UpdateRule, Waiting};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[test]
fn ac_p2_t52_release_parsed_and_ordered() -> R {
    let ordered = ["0.9.0", "0.9.1", "0.10.0", "1.0.0", "1.0.10", "999999.0.0"];
    let releases = ordered.iter().map(|text| Release::parse(text)).collect::<Result<Vec<_>, _>>()?;
    assert!(releases.windows(2).all(|pair| pair[0] < pair[1]), "{releases:?}");
    assert_eq!(releases.iter().map(Release::to_string).collect::<Vec<_>>(), ordered);
    for wrong in [
        "",
        "1",
        "1.2",
        "1.2.3.4",
        "1..3",
        "01.2.3",
        "1.2.03",
        "v1.2.3",
        "1.2.3+a",
        " 1.2.3",
        "1.2.1000000",
        "1.-2.3",
        "1.2.٣",
    ] {
        assert!(Release::parse(wrong).is_err(), "{wrong}");
    }
    Ok(())
}

/// Jamais installée seule : une version qui demande un geste, ou que le choix ne couvre pas. Une faille corrigée se dit toujours.
#[test]
fn ac_p2_t52_step_follows_the_choice() -> R {
    let release = Release::parse("1.2.3")?;
    let (plain, flaw) = (Content::Ordinary, Content::Security);
    for (mode, content, alone, by_hand) in [
        (UpdateMode::Frozen, plain, Step::Quiet, Step::Quiet),
        (UpdateMode::Frozen, flaw, Step::Tell, Step::Tell),
        (UpdateMode::Tell, plain, Step::Tell, Step::Tell),
        (UpdateMode::Tell, flaw, Step::Tell, Step::Tell),
        (UpdateMode::Security, plain, Step::Tell, Step::Tell),
        (UpdateMode::Security, flaw, Step::Install, Step::Tell),
        (UpdateMode::Every, plain, Step::Install, Step::Tell),
        (UpdateMode::Every, flaw, Step::Install, Step::Tell),
    ] {
        for (install, expected) in [(Install::Alone, alone), (Install::ByHand, by_hand)] {
            assert_eq!(Waiting { release, content, install }.step(mode), expected, "{mode:?} {content:?} {install:?}");
        }
    }
    Ok(())
}

/// Au départ, l'outil prévient et n'installe rien.
#[test]
fn ac_p2_t52_rule_starts_by_telling_only() -> R {
    let start = UpdateRule::default();
    assert_eq!((start.mode(), start.hour()), (UpdateMode::Tell, 3));
    for mode in UpdateMode::ALL {
        assert_eq!(UpdateMode::parse(mode.as_str()), Some(mode));
    }
    assert_eq!(UpdateMode::parse("all"), None);
    let night = UpdateRule::new(UpdateMode::Every, 23)?;
    assert_eq!((night.mode(), night.hour()), (UpdateMode::Every, 23));
    assert!(UpdateRule::new(UpdateMode::Every, 0).is_ok() && UpdateRule::new(UpdateMode::Every, 24).is_err());
    Ok(())
}
