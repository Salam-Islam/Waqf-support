//! P0-T8b3b : codes de récupération côté web (SPEC F-AUTH-3) : 128 bits d'aléa affichés en base32 par groupes de 4 ;
//! la saisie est normalisée (casse, espaces, tirets) avant le hachage (avis de l'architecte, correction D).

use std::collections::BTreeSet;
use std::error::Error;

use domain::limits;
use store::recovery::RecoveryCodeHash;
use web::recovery_code::{AccessResetLink, RecoveryCodes, format_code, parse_code};

type R<T> = Result<T, Box<dyn Error>>;

#[test]
fn ac_p0_t8b_recovery_code_input_normalized() {
    let code = [0xA5; limits::RECOVERY_CODE_BYTES];
    let shown = format_code(&code);
    let groups: Vec<usize> = shown.split('-').map(str::len).collect();
    assert_eq!(groups, [4, 4, 4, 4, 4, 4, 2], "{shown}");
    assert!(shown.chars().all(|c| c == '-' || c.is_ascii_uppercase() || ('2'..='7').contains(&c)), "{shown}");

    for typed in [
        shown.clone(),
        shown.to_lowercase(),
        shown.replace('-', ""),
        shown.replace('-', " "),
        format!(" \t{} ", shown.replace('-', " - ")),
    ] {
        assert_eq!(parse_code(&typed), Some(code), "{typed:?}");
    }
    let too_long = format!("{shown}{}", " ".repeat(limits::RECOVERY_CODE_INPUT_MAX_BYTES));
    let mut chars: Vec<char> = shown.chars().collect();
    chars[0] = '0';
    for bad in [
        String::new(),
        "ABCD-EFGH".to_owned(),
        shown[..shown.len() - 1].to_owned(),
        format!("{shown}A"),
        chars.into_iter().collect(),
        format!("É{}", &shown[1..]),
        shown.replace('-', "_"),
        too_long,
    ] {
        assert_eq!(parse_code(&bad), None, "{bad:?}");
    }
}

/// Les codes montrés sont ceux dont l'empreinte est enregistrée ; ils n'apparaissent pas dans `Debug` (journaux).
/// Qu'ils ne soient montrés qu'une fois, en fin d'enrôlement : `ac_p0_t8a_invitation_to_passkey_e2e`.
#[test]
fn ac_p0_t8b_recovery_codes_shown_once_and_hashed() -> R<()> {
    let codes = RecoveryCodes::generate().ok_or("aléa indisponible")?;
    assert_eq!(codes.shown().len(), limits::RECOVERY_CODE_COUNT);
    let distinct: BTreeSet<&String> = codes.shown().iter().collect();
    assert_eq!(distinct.len(), limits::RECOVERY_CODE_COUNT, "codes tous différents");
    for (shown, hash) in codes.shown().iter().zip(codes.hashes()) {
        let raw = parse_code(shown).ok_or("code illisible")?;
        assert_eq!(&RecoveryCodeHash::of_code(&raw), hash);
    }
    let debug = format!("{codes:?}");
    assert!(codes.shown().iter().all(|code| !debug.contains(code.as_str())), "{debug}");
    Ok(())
}

/// Lien de remise à zéro (`app agent-reset`) : le code est après `#`, que le navigateur n'envoie jamais (ni journal, ni
/// `Referer`) ; relu comme un code saisi, c'est celui dont l'empreinte est enregistrée ; masqué dans `Debug`.
#[test]
fn ac_p5_t14_access_reset_code_read_back() -> R<()> {
    let origin = web::PublicOrigin::parse("https://support.example.org")?;
    let (link, hash) = AccessResetLink::generate(&origin).ok_or("aléa indisponible")?;
    assert_eq!(format!("{link:?}"), "AccessResetLink(<masqué>)");
    let code = link.as_str().strip_prefix("https://support.example.org/login#recovery=").ok_or("lien inattendu")?;
    assert_eq!(RecoveryCodeHash::of_code(&parse_code(code).ok_or("code illisible")?), hash);
    assert!(!format!("{link:?}").contains(code));
    let (other, _) = AccessResetLink::generate(&origin).ok_or("aléa indisponible")?;
    assert_ne!(other.as_str(), link.as_str(), "un code neuf à chaque lien");
    Ok(())
}
