//! P2-T34 : l'association montrée par la politique de confidentialité, entière ou absente.

use domain::limits;
use domain::organisation::{Organisation, OrganisationError as E, Typed};

fn typed() -> Typed {
    Typed {
        name: " Association Exemple ".into(),
        address: "1 rue des Exemples\r\n\r\n75000 Paris, France".into(),
        contact: " Donnees@example.org ".into(),
        host: "Hébergeur Exemple, France".into(),
        mail_host: "Courrier Exemple, Suisse".into(),
        backup_days: " 35 ".into(),
        outside_eu: true,
    }
}

#[test]
fn ac_p2_t34_organisation_cleaned_and_round_trips() {
    let org = Organisation::parse(&typed()).ok().flatten();
    let back = org.as_ref().map(Organisation::typed);
    let clean = Typed {
        name: "Association Exemple".into(),
        address: "1 rue des Exemples\n75000 Paris, France".into(),
        contact: "donnees@example.org".into(),
        backup_days: "35".into(),
        ..typed()
    };
    assert_eq!(back.as_ref(), Some(&clean));
    assert_eq!(org.as_ref().map(Organisation::backup_days), Some(35));
    assert_eq!(Organisation::parse(&clean), Ok(org));
}

type Clear = fn(&mut Typed);

#[test]
fn ac_p2_t34_organisation_is_whole_or_absent() {
    let blank = Typed { name: "  ".into(), address: "\r\n".into(), ..Typed::default() };
    assert_eq!(Organisation::parse(&Typed::default()), Ok(None));
    assert_eq!(Organisation::parse(&blank), Ok(None));
    // Une case cochée est une saisie : on ne retire pas la politique par oubli.
    assert_eq!(Organisation::parse(&Typed { outside_eu: true, ..blank }), Err(("name", E::Missing)));
    let empty: [(&str, Clear); 6] = [
        ("name", |t| t.name.clear()),
        ("address", |t| t.address.clear()),
        ("contact", |t| t.contact.clear()),
        ("host", |t| t.host.clear()),
        ("mail_host", |t| t.mail_host.clear()),
        ("backup_days", |t| t.backup_days.clear()),
    ];
    for (name, clear) in empty {
        let mut typed = typed();
        clear(&mut typed);
        assert_eq!(Organisation::parse(&typed), Err((name, E::Missing)));
    }
}

#[test]
fn ac_p2_t34_organisation_bounds() {
    let line = "é".repeat(limits::ORGANISATION_LINE_MAX_CHARS);
    assert!(Organisation::parse(&Typed { name: line.clone(), host: line.clone(), ..typed() }).is_ok());
    let long = line + "é";
    let day = |days: &str| Typed { backup_days: days.into(), ..typed() };
    for good in ["1", "3650"] {
        assert!(Organisation::parse(&day(good)).is_ok(), "{good}");
    }
    for (bad, refused) in [
        (Typed { name: long.clone(), ..typed() }, ("name", E::TooLong)),
        (Typed { host: long.clone(), ..typed() }, ("host", E::TooLong)),
        (Typed { mail_host: long, ..typed() }, ("mail_host", E::TooLong)),
        (Typed { name: "a\nb".into(), ..typed() }, ("name", E::TooManyLines)),
        (Typed { address: "1\n2\n3\n4\n5".into(), ..typed() }, ("address", E::TooManyLines)),
        (Typed { address: "x".repeat(301), ..typed() }, ("address", E::TooLong)),
        (Typed { host: "a\u{202E}b".into(), ..typed() }, ("host", E::Forbidden)),
        (Typed { contact: "pas une adresse".into(), ..typed() }, ("contact", E::Email)),
        (day("0"), ("backup_days", E::Days)),
        (day("3651"), ("backup_days", E::Days)),
        (day("trente"), ("backup_days", E::Days)),
    ] {
        assert_eq!(Organisation::parse(&bad), Err(refused), "{bad:?}");
    }
}
