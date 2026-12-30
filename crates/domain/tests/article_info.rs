//! P4-T1c : métadonnées d'un article (SPEC F-KB-3).

use domain::article_info::{AppRange, ArticleInfo, Authority, Codes, InfoError, Validity};
use domain::{Timestamp, limits};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[test]
fn ac_p4_t1c_codes_sorted_without_double() -> R {
    let max = "a".repeat(limits::ARTICLE_CODE_MAX_BYTES);
    assert_eq!(Codes::parse(&["web", "app-mobile", "web", &max])?.as_slice(), [max.as_str(), "app-mobile", "web"]);
    assert_eq!(Codes::parse(&[])?, Codes::default());
    for wrong in ["", "Web", "a b", "é", &format!("{max}a")] {
        assert_eq!(Codes::parse(&["web", wrong]), Err(InfoError::Code), "{wrong:?}");
    }
    let many: Vec<String> = (0..=limits::ARTICLE_CODES_MAX).map(|n| format!("p{n}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    assert_eq!(Codes::parse(&many), Err(InfoError::TooManyCodes));
    assert_eq!(Codes::parse(&many[1..])?.as_slice().len(), limits::ARTICLE_CODES_MAX);
    assert_eq!((limits::ARTICLE_CODES_MAX, limits::ARTICLE_CODE_MAX_BYTES), (10, 40));
    Ok(())
}

/// Une seule écriture par plage : ce qui est affiché se relit à l'identique.
#[test]
fn ac_p4_t1c_app_range_canonical() -> R {
    for (input, shown) in [
        (">=6.2,<7", ">=6.2,<7"),
        (">=6.2.0", ">=6.2"),
        (">=6.0.1", ">=6.0.1"),
        ("<7.0.0", "<7"),
        ("<0.65535", "<0.65535"),
        (">=6.9,<6.10", ">=6.9,<6.10"),
        (">=6,<6.0.1", ">=6,<6.0.1"),
    ] {
        let range = AppRange::parse(input)?;
        assert_eq!(range.to_string(), shown);
        assert_eq!(AppRange::parse(shown), Ok(range));
    }
    for wrong in [
        "",
        "6.2",
        ">6",
        "<=7",
        ">=",
        "<",
        ">=6,",
        ",<7",
        "<7,>=6",
        ">=7,<7",
        ">=7.0,<6.9",
        ">=6.2,<7,<8",
        ">=6.2.1.0",
        "<0",
        "<0.0.0",
        ">=6..2",
        ">=+6",
        ">= 6",
        ">=65536",
        ">=6.x",
        "<-1",
    ] {
        assert_eq!(AppRange::parse(wrong), Err(InfoError::AppRange), "{wrong:?}");
    }
    Ok(())
}

#[test]
fn ac_p4_t1c_validity_never_empty() -> R {
    let (one, two) = (Some(Timestamp::from_unix_micros(1)?), Some(Timestamp::from_unix_micros(2)?));
    for (from, until) in [(None, None), (one, None), (None, one), (one, two)] {
        let validity = Validity::new(from, until)?;
        assert_eq!((validity.from(), validity.until()), (from, until));
    }
    assert_eq!(Validity::new(one, one), Err(InfoError::Validity));
    assert_eq!(Validity::new(two, one), Err(InfoError::Validity));
    Ok(())
}

/// Un article est « de l'équipe » tant qu'une personne ne l'a pas dit officiel.
#[test]
fn ac_p4_t1c_authority_defaults_to_team() {
    assert_eq!(ArticleInfo::default().authority, Authority::Team);
    for authority in [Authority::Official, Authority::Team] {
        assert_eq!(Authority::parse(authority.as_str()), Ok(authority));
    }
    assert_eq!(Authority::parse("Official"), Err(InfoError::Authority));
}

/// Une période en jours UTC, le dernier compris ; une date hors du calendrier est refusée, jamais corrigée.
#[test]
fn ac_p4_t1f_validity_from_whole_days() -> Result<(), InfoError> {
    const DAY: i64 = 86_400_000_000;
    let micros = |at: Option<Timestamp>| at.map(|at| at.as_unix_micros());
    let open = Validity::from_days("", "")?;
    assert_eq!((open, open.last()), (Validity::default(), None));
    let year = Validity::from_days("2026-12-07", "2026-12-31")?;
    assert_eq!((micros(year.from()), micros(year.until())), (Some(20_794 * DAY), Some(20_819 * DAY)));
    assert_eq!(micros(year.last()), Some(20_819 * DAY - 1));
    let one = Validity::from_days("1970-01-01", "1970-01-01")?;
    assert_eq!((micros(one.from()), micros(one.until())), (Some(0), Some(DAY)));
    for (first, start) in
        [("2000-02-29", 11_016), ("2100-03-01", 47_541), ("2027-01-31", 20_849), ("1999-12-31", 10_956)]
    {
        assert_eq!(micros(Validity::from_days(first, "")?.from()), Some(start * DAY), "{first}");
    }
    for wrong in [
        "2026-02-29",
        "2100-02-29",
        "2026-13-01",
        "2026-00-10",
        "2026-04-31",
        "2026-04-00",
        "1969-12-31",
        "2026-4-01",
        "2026/04/01",
        "+026-04-01",
        "2026-04-01T00",
        "26-04-01",
        "é",
        "hier",
    ] {
        assert_eq!(Validity::from_days(wrong, ""), Err(InfoError::Validity), "{wrong}");
        assert_eq!(Validity::from_days("", wrong), Err(InfoError::Validity), "{wrong}");
    }
    assert_eq!(Validity::from_days("2026-12-08", "2026-12-07"), Err(InfoError::Validity));
    assert_eq!(Validity::from_days("", "9999-12-31"), Err(InfoError::Validity), "le lendemain n'est pas représentable");
    Ok(())
}

/// Identifiant d'un objet repris (P4-T3a) : il nomme aussi un fichier, et ne sort jamais de son dossier.
#[test]
fn ac_p4_t3_import_key_is_a_plain_name() {
    use domain::import_key::{ImportKey, ImportKeyError};
    let longest = "a".repeat(domain::limits::IMPORT_KEY_MAX_BYTES);
    for ok in ["1", "note-3", "a_b.PNG", "-", longest.as_str()] {
        assert_eq!(ImportKey::parse(ok).as_ref().map(ImportKey::as_str), Ok(ok));
    }
    let long = format!("{longest}a");
    for bad in ["", ".", "..", ".a", "a/b", "a b", "é", "a\\b", "a\n", long.as_str()] {
        assert_eq!(ImportKey::parse(bad), Err(ImportKeyError), "{bad}");
    }
}

/// Ancienne adresse (P4-T3b) : la même, écrite encodée ou non ; ni site, ni paramètre, ni adresse d'un autre serveur.
#[test]
fn ac_p4_t3_old_path_read_one_way() {
    use domain::old_path::{OldPath, OldPathError};
    let max = domain::limits::OLD_PATH_MAX_BYTES;
    let longest = format!("/{}", "a".repeat(max - 1));
    // Tout encodé, `/` compris : la plus longue écriture lue.
    let encoded = format!("%2F{}", "%61".repeat(max - 1));
    for (read, kept) in [
        ("/fr/articles/12-Écran", "/fr/articles/12-Écran"),
        ("/fr/articles/12-%C3%89cran/", "/fr/articles/12-Écran"),
        ("/a%2fb+c", "/a/b+c"),
        (longest.as_str(), longest.as_str()),
        (encoded.as_str(), longest.as_str()),
    ] {
        assert_eq!(OldPath::parse(read).as_ref().map(OldPath::as_str), Ok(kept));
    }
    let long = format!("{longest}a");
    let far = "/".to_owned() + &"%61".repeat(max);
    for bad in [
        "",
        "/",
        "//",
        "a/b",
        "/a//",
        "//e.org/a",
        "/%2Fe.org",
        "https://e.org/a",
        "/a?b",
        "/a#b",
        "/a%",
        "/a%4",
        "/a%zz",
        "/a%+1",
        "/a%FF",
        "/a%0Ab",
        "/a\nb",
        long.as_str(),
        far.as_str(),
    ] {
        assert_eq!(OldPath::parse(bad), Err(OldPathError), "{bad}");
    }
}
