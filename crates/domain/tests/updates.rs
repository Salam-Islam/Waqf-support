//! P2-T52b : numéros de version, et ce qu'il faut faire d'une version qui attend selon le choix du propriétaire.

use domain::updates::{Content, Install, Release, Step, UpdateMode, UpdateRule, Waiting, read_list};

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

const LIST: &str = "# Versions\n\n- **Sécurité** : oui, dans l'introduction\n\n\
## 0.11.0 (3 février 2027)\n\n- **Ce qui change** : pas encore publiée.\n- **Sécurité** : oui.\n\n\
## 0.10.1 (2 février 2027)\n\n- **Ce qui change** : corrections.\n- **Sécurité** : non.\n\n\
## 0.10.0 (1er février 2027)\n\n- **Sécurité** : oui, une faille.\n\n\
## 0.9.0 (30 décembre 2026)\n\n- **Sécurité** : non.\n";

/// P2-T53e : dans un cluster, la liste dit la version publiée, et si une faille est corrigée depuis celle en service. Jamais seule.
#[test]
fn ac_p2_t53_list_tells_what_is_newer() -> R {
    let release = |text: &str| Release::parse(text);
    let (plain, flaw) = (Content::Ordinary, Content::Security);
    for (published, running, expected) in [
        ("0.10.1", Some("0.10.0"), Some(plain)),
        ("0.10.1", Some("0.9.0"), Some(flaw)),
        ("0.10.1", None, Some(flaw)),
        ("0.10.0", Some("0.9.0"), Some(flaw)),
        ("0.9.0", None, Some(plain)),
        ("0.11.0", Some("0.10.1"), Some(flaw)),
        ("0.10.1", Some("0.10.1"), None),
        ("0.10.1", Some("0.11.0"), None),
    ] {
        let running = running.map(release).transpose()?;
        let waiting = read_list(&format!("publiee {published}\n{LIST}"), running)?;
        let expected = expected.map(|content| {
            Ok::<_, domain::updates::ReleaseError>(Waiting {
                release: release(published)?,
                content,
                install: Install::ByHand,
            })
        });
        assert_eq!(waiting, expected.transpose()?, "{published} {running:?}");
    }
    let word =
        |line: &str| read_list(&format!("publiee 1.0.0\n## 1.0.0 (x)\n{line}\n"), None).map(|w| w.map(|w| w.content));
    for (line, content) in [
        ("- **Sécurité** : oui", flaw),
        ("- **Sécurité** : oui, deux", flaw),
        ("- **Sécurité** : ouistiti", plain),
        ("- **Sécurité** : non", plain),
        ("Sécurité : oui", plain),
    ] {
        assert_eq!(word(line)?, Some(content), "{line}");
    }
    for wrong in [
        String::new(),
        "publiee 0.9.0".to_owned(),
        LIST.to_owned(),
        format!("publiee v0.9.0\n{LIST}"),
        format!("publiee 0.12.0\n{LIST}"),
        "publiee 1.0.0\n## 1.0.0\n".to_owned(),
        "publiee 1.0.0\n## 1.0.0 ()\n".to_owned(),
        "publiee 1.0.0\n## 1.0.0 (x\n".to_owned(),
        "publiee 1.0.0\n# 1.0.0 (x)\n".to_owned(),
    ] {
        assert!(read_list(&wrong, None).is_err(), "{wrong:?}");
    }
    Ok(())
}

#[test]
fn ac_p2_t53_nothing_installs_alone_in_a_cluster() {
    let kept = UpdateMode::ALL.map(UpdateMode::without_install);
    assert_eq!(kept, [UpdateMode::Tell, UpdateMode::Tell, UpdateMode::Tell, UpdateMode::Frozen]);
}
