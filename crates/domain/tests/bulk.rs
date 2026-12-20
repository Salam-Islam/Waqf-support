//! P1-T21e2 : lignes cochées de la page « Demandes » (SPEC F-SEARCH-3). Numéros inventés.
use domain::search::{Pick, PicksError, picks};
use domain::{ConversationNumber, ConversationPrefix, Version, limits};

fn texts(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| (*v).to_owned()).collect()
}

type R = Result<(), Box<dyn std::error::Error>>;

fn pick(number: u64, version: u64) -> Result<Pick, Box<dyn std::error::Error>> {
    Ok(Pick { number: ConversationNumber::new(number)?, version: Version::new(version)? })
}

#[test]
fn ac_p1_t21_bulk_picks_parse_and_bound() -> R {
    let ws = ConversationPrefix::parse("WS")?;
    assert_eq!(picks(&texts(&["WS-12:3", "WS-7:0"]), &ws), Ok(vec![pick(12, 3)?, pick(7, 0)?]));
    // Une ligne de deux groupes : la même case deux fois ne compte qu'une fois, à sa première place.
    assert_eq!(picks(&texts(&["WS-12:3", "WS-7:0", "WS-12:3"]), &ws), Ok(vec![pick(12, 3)?, pick(7, 0)?]));
    assert_eq!(picks(&[], &ws), Err(PicksError::Empty));
    // Deux versions pour une même demande : la page ne peut pas l'avoir envoyé.
    assert_eq!(picks(&texts(&["WS-12:3", "WS-12:4"]), &ws), Err(PicksError::Conflict));
    for bad in [
        "",
        "WS-12",
        "WS-12:",
        ":3",
        "WS-12:3:4",
        "XX-12:3",
        "WS-012:3",
        "WS-12:03",
        "WS-12:-1",
        "WS-12:+3",
        "WS-12: 3",
        "WS-0:1",
    ] {
        assert_eq!(picks(&texts(&[bad]), &ws), Err(PicksError::Malformed), "{bad:?}");
    }
    let too_big = format!("WS-1:{}", limits::VERSION_MAX + 1);
    assert_eq!(picks(&[too_big], &ws), Err(PicksError::Malformed));
    let most: Vec<String> = (1..=limits::BULK_PICKS_MAX).map(|n| format!("WS-{n}:1")).collect();
    assert_eq!(picks(&most, &ws).map(|p| p.len()), Ok(limits::BULK_PICKS_MAX));
    let mut over = most.clone();
    over.push(format!("WS-{}:1", limits::BULK_PICKS_MAX + 1));
    assert_eq!(picks(&over, &ws), Err(PicksError::TooMany));
    // Les doublons ne comptent pas dans la borne.
    let mut doubled = most.clone();
    doubled.extend(most);
    assert_eq!(picks(&doubled, &ws).map(|p| p.len()), Ok(limits::BULK_PICKS_MAX));
    Ok(())
}
