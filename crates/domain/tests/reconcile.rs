//! P2-T10b : rapprochement d'une boîte avec le registre des emails reçus, la partie pure (`domain::reconcile`).

use domain::limits::RECONCILE_MAX_UIDS;
use domain::mailbox::{ImapUid, MailCursor, SourceError, UidValidity};
use domain::reconcile::{Compared, Seen, check_listed, compare, imap_date};
use domain::timestamp::Timestamp;

type R = Result<(), Box<dyn std::error::Error>>;

fn validity(value: u32) -> Result<UidValidity, &'static str> {
    UidValidity::new(value).ok_or("UIDVALIDITY nulle")
}

fn uid(value: u32) -> Result<ImapUid, &'static str> {
    ImapUid::new(value).ok_or("UID nul")
}

fn seen(value: u32, registered: bool, known_message_id: bool) -> Result<Seen, &'static str> {
    Ok(Seen { uid: uid(value)?, registered, known_message_id })
}

fn cursor(validity_value: u32, last_uid: u32) -> Result<Option<MailCursor>, &'static str> {
    Ok(Some(MailCursor { uid_validity: validity(validity_value)?, last_uid }))
}

#[test]
fn ac_p2_t10_email_passed_by_the_releve_without_registry_is_missing() -> R {
    let compared = compare(validity(7)?, cursor(7, 2)?, &[seen(2, false, false)?]);
    assert_eq!(compared, Compared { missing: vec![uid(2)?], pending: 0 });
    Ok(())
}

#[test]
fn ac_p2_t10_registered_email_is_not_a_gap() -> R {
    let compared = compare(validity(7)?, cursor(7, 2)?, &[seen(1, true, false)?]);
    assert_eq!(compared, Compared::default());
    Ok(())
}

/// Une copie déplacée d'un dossier à l'autre n'a pas de ligne sous son UID (brut identique) : son `Message-ID` connu suffit.
#[test]
fn ac_p2_t10_moved_copy_with_known_message_id_is_not_a_gap() -> R {
    let compared = compare(validity(7)?, cursor(7, 2)?, &[seen(2, false, true)?]);
    assert_eq!(compared, Compared::default());
    Ok(())
}

#[test]
fn ac_p2_t10_email_after_the_cursor_is_pending() -> R {
    let compared = compare(validity(7)?, cursor(7, 2)?, &[seen(3, false, false)?]);
    assert_eq!(compared, Compared { missing: vec![], pending: 1 });
    Ok(())
}

#[test]
fn ac_p2_t10_renumbered_folder_is_pending() -> R {
    let compared = compare(validity(8)?, cursor(7, 2)?, &[seen(1, false, false)?]);
    assert_eq!(compared, Compared { missing: vec![], pending: 1 });
    Ok(())
}

#[test]
fn ac_p2_t10_folder_never_read_is_pending() -> R {
    let compared = compare(validity(7)?, None, &[seen(1, false, false)?]);
    assert_eq!(compared, Compared { missing: vec![], pending: 1 });
    Ok(())
}

#[test]
fn ac_p2_t10_imap_date_is_rfc3501() -> R {
    let day = 86_400_000_000_i64;
    assert_eq!(imap_date(Timestamp::from_unix_micros(0)?).as_deref(), Some("1-Jan-1970"));
    assert_eq!(imap_date(Timestamp::from_unix_micros(day - 1)?).as_deref(), Some("1-Jan-1970"));
    assert_eq!(imap_date(Timestamp::from_unix_micros(day)?).as_deref(), Some("2-Jan-1970"));
    // 29 février 2024 à midi UTC, 1er mars 2000, 31 décembre 2026.
    assert_eq!(imap_date(Timestamp::from_unix_micros(1_709_208_000_000_000)?).as_deref(), Some("29-Feb-2024"));
    assert_eq!(imap_date(Timestamp::from_unix_micros(951_868_800_000_000)?).as_deref(), Some("1-Mar-2000"));
    assert_eq!(imap_date(Timestamp::from_unix_micros(1_798_675_200_000_000)?).as_deref(), Some("31-Dec-2026"));
    Ok(())
}

/// Chaque mois a son nom (le 15 de chaque mois de 2026 à midi UTC).
#[test]
fn ac_p2_t10_imap_date_names_every_month() -> R {
    let days = [
        (1_776_254_400_000_000, "15-Apr-2026"),
        (1_778_846_400_000_000, "15-May-2026"),
        (1_781_524_800_000_000, "15-Jun-2026"),
        (1_784_116_800_000_000, "15-Jul-2026"),
        (1_786_795_200_000_000, "15-Aug-2026"),
        (1_789_473_600_000_000, "15-Sep-2026"),
        (1_792_065_600_000_000, "15-Oct-2026"),
        (1_794_744_000_000_000, "15-Nov-2026"),
    ];
    for (micros, expected) in days {
        assert_eq!(imap_date(Timestamp::from_unix_micros(micros)?).as_deref(), Some(expected), "{micros}");
    }
    Ok(())
}

/// Fins de cycles du calendrier : année bissextile, siècle non bissextile (2100), fin du cycle de 400 ans (2400).
#[test]
fn ac_p2_t10_imap_date_across_leap_cycles() -> R {
    let days = [
        (3_981_355_200_000_000, "29-Feb-2096"),
        (4_007_793_600_000_000, "31-Dec-2096"),
        (4_102_401_600_000_000, "31-Dec-2099"),
        (4_107_499_200_000_000, "28-Feb-2100"),
        (4_107_585_600_000_000, "1-Mar-2100"),
        (13_569_422_400_000_000, "31-Dec-2399"),
        (13_574_606_400_000_000, "29-Feb-2400"),
        (13_574_692_800_000_000, "1-Mar-2400"),
    ];
    for (micros, expected) in days {
        assert_eq!(imap_date(Timestamp::from_unix_micros(micros)?).as_deref(), Some(expected), "{micros}");
    }
    Ok(())
}

/// Une boîte qui rend plus de `RECONCILE_MAX_UIDS` emails sur la période n'est pas lue en partie : erreur `too_many`.
#[test]
fn ac_p2_t10_listing_is_bounded() {
    assert_eq!(check_listed(0), Ok(()));
    assert_eq!(check_listed(RECONCILE_MAX_UIDS), Ok(()));
    assert_eq!(check_listed(RECONCILE_MAX_UIDS + 1), Err(SourceError::TooMany));
}

#[test]
fn ac_p2_t10_source_error_codes_carry_no_data() {
    let codes = [
        SourceError::Unavailable,
        SourceError::AuthFailed,
        SourceError::FolderMissing,
        SourceError::Protocol,
        SourceError::Unreadable,
        SourceError::Blocked,
        SourceError::UidValidityMismatch,
        SourceError::SecretUnavailable,
        SourceError::TooMany,
    ]
    .map(|e| e.code());
    assert_eq!(
        codes,
        [
            "unavailable",
            "auth_failed",
            "folder_missing",
            "protocol",
            "protocol",
            "protocol",
            "protocol",
            "secret_unavailable",
            "too_many"
        ]
    );
}
