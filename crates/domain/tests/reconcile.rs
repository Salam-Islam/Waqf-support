//! P2-T10b : rapprochement d'une boîte avec le registre des emails reçus, la partie pure (`domain::reconcile`).

use domain::limits::{
    RECONCILE_FETCH_BATCH, RECONCILE_MAX_SPAN, RECONCILE_MAX_UIDS, RECONCILE_OVERLAP, RECONCILE_PERIOD,
};
use domain::mailbox::{ImapUid, MailCursor, SourceError, UidValidity};
use domain::reconcile::{
    Compared, Listing, PendingMark, Seen, Window, carry, check_listed, compare, fetch_sets, imap_date, search_date,
    window,
};
use domain::timestamp::Timestamp;

type R = Result<(), Box<dyn std::error::Error>>;

fn validity(value: u32) -> Result<UidValidity, &'static str> {
    UidValidity::new(value).ok_or("UIDVALIDITY nulle")
}

fn uid(value: u32) -> Result<ImapUid, &'static str> {
    ImapUid::new(value).ok_or("UID nul")
}

fn seen(value: u32, registered: bool, known_message_id: bool) -> Result<Seen, &'static str> {
    Ok(Seen { uid: uid(value)?, registered, known_message_id, arrived: Timestamp::EPOCH })
}

fn mark(validity_value: u32, last_uid: u32, since: Timestamp) -> Result<PendingMark, &'static str> {
    Ok(PendingMark { uid_validity: validity(validity_value)?, last_uid: uid(last_uid)?, since })
}

fn cursor(validity_value: u32, last_uid: u32) -> Result<Option<MailCursor>, &'static str> {
    Ok(Some(MailCursor { uid_validity: validity(validity_value)?, last_uid }))
}

#[test]
fn ac_p2_t10_email_passed_by_the_releve_without_registry_is_missing() -> R {
    let compared = compare(validity(7)?, cursor(7, 2)?, &[seen(2, false, false)?]);
    assert_eq!(compared, Compared { missing: vec![uid(2)?], pending: 0, mark: None });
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
    assert_eq!(compared, Compared { missing: vec![], pending: 1, mark: Some(mark(7, 3, Timestamp::EPOCH)?) });
    Ok(())
}

#[test]
fn ac_p2_t10_renumbered_folder_is_pending() -> R {
    let compared = compare(validity(8)?, cursor(7, 2)?, &[seen(1, false, false)?]);
    assert_eq!(compared, Compared { missing: vec![], pending: 1, mark: Some(mark(8, 1, Timestamp::EPOCH)?) });
    Ok(())
}

#[test]
fn ac_p2_t10_folder_never_read_is_pending() -> R {
    let compared = compare(validity(7)?, None, &[seen(1, false, false)?]);
    assert_eq!(compared, Compared { missing: vec![], pending: 1, mark: Some(mark(7, 1, Timestamp::EPOCH)?) });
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
        SourceError::TooLarge,
        SourceError::MoveUnsupported,
        SourceError::MoveRefused,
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
            "too_many",
            "protocol",
            "move_unsupported",
            "move_refused"
        ]
    );
}

const NOW: i64 = 1_798_675_200_000_000;

fn hours(n: u64) -> std::time::Duration {
    std::time::Duration::from_hours(n)
}

/// Premier rapport d'une boîte : la dernière période.
#[test]
fn ac_p2_t10_first_window_is_one_period() -> R {
    let now = Timestamp::from_unix_micros(NOW)?;
    assert_eq!(window(now, None), Window { since: now.checked_sub(RECONCILE_PERIOD)?, partial: false });
    Ok(())
}

/// Les rapports suivants repartent du précédent, moins une marge : un email arrivé juste avant un rapport (encore dans
/// sa grâce) est revu par le suivant.
#[test]
fn ac_p2_t10_window_starts_before_the_last_report() -> R {
    let now = Timestamp::from_unix_micros(NOW)?;
    let last = now.checked_sub(hours(30))?;
    assert_eq!(window(now, Some(last)), Window { since: last.checked_sub(RECONCILE_OVERLAP)?, partial: false });
    Ok(())
}

/// Après une longue panne, la fenêtre est plafonnée et le rapport le dit (`partial`) ; au plafond juste, il est entier.
#[test]
fn ac_p2_t10_window_is_capped_and_says_so() -> R {
    let now = Timestamp::from_unix_micros(NOW)?;
    let floor = now.checked_sub(RECONCILE_MAX_SPAN)?;
    let long_ago = now.checked_sub(hours(24 * 10))?;
    assert_eq!(window(now, Some(long_ago)), Window { since: floor, partial: true });
    let edge = floor.checked_add(RECONCILE_OVERLAP)?;
    assert_eq!(window(now, Some(edge)), Window { since: floor, partial: false });
    Ok(())
}

/// La recherche IMAP `SINCE` compte en jours du fuseau du serveur : un jour de marge avant le début de la fenêtre.
#[test]
fn ac_p2_t10_search_date_has_a_day_of_margin() -> R {
    let since = Timestamp::from_unix_micros(NOW)?;
    assert_eq!(search_date(since).as_deref(), Some("30-Dec-2026"));
    Ok(())
}

/// Les UID trouvés sont lus par paquets d'au plus `RECONCILE_FETCH_BATCH`, jamais par intervalle `premier:dernier`.
#[test]
fn ac_p2_t10_fetch_only_found_uids_in_batches() {
    assert_eq!(fetch_sets(&[]), Vec::<String>::new());
    assert_eq!(fetch_sets(&[3, 900, 4_000]), ["3,900,4000"]);
    let many: Vec<u32> = (1..=u32::try_from(RECONCILE_FETCH_BATCH).unwrap_or(0) + 1).collect();
    let sets = fetch_sets(&many);
    assert_eq!(sets.len(), 2);
    assert_eq!(sets.last().map(String::as_str), Some("201"));
    assert_eq!(sets.first().map(|s| s.split(',').count()), Some(RECONCILE_FETCH_BATCH));
}

/// Le plus ancien email pas encore relevé, par sa date d'arrivée dans la boîte : le prochain rapport repart de là.
#[test]
fn ac_p2_t10_oldest_pending_arrival_is_kept() -> R {
    let at = |micros: i64| Timestamp::from_unix_micros(micros);
    let emails = [
        Seen { uid: uid(1)?, registered: true, known_message_id: false, arrived: at(10)? },
        Seen { uid: uid(3)?, registered: false, known_message_id: false, arrived: at(50)? },
        Seen { uid: uid(4)?, registered: false, known_message_id: false, arrived: at(30)? },
    ];
    let compared = compare(validity(7)?, cursor(7, 2)?, &emails);
    assert_eq!(compared, Compared { missing: vec![], pending: 2, mark: Some(mark(7, 4, at(30)?)?) });
    Ok(())
}

/// Un rapport qui doit repartir d'un instant inconnu (email sans date d'arrivée : `EPOCH`) repart du plafond, partiel ;
/// la période ne peut pas échouer (une erreur arrêterait le rapprochement de toutes les boîtes).
#[test]
fn ac_p2_t10_window_from_an_unknown_arrival_is_capped() -> R {
    let now = Timestamp::from_unix_micros(NOW)?;
    let floor = now.checked_sub(RECONCILE_MAX_SPAN)?;
    assert_eq!(window(now, Some(Timestamp::EPOCH)), Window { since: floor, partial: true });
    Ok(())
}

/// Le repère d'un dossier pas encore relevé au rapport précédent est gardé, même si ses emails ne sont plus listés
/// (sortis de la recherche) : le plus grand UID et la plus ancienne arrivée des deux. Un dossier renuméroté ne le fait
/// pas tomber : il passe à la nouvelle UIDVALIDITY avec son arrivée et le plus grand UID du dossier (à défaut le plus
/// grand listé, à défaut 1). Il tombe quand le curseur de la relève a cette UIDVALIDITY et a atteint cet UID.
#[test]
fn ac_p2_t10_pending_mark_is_carried() -> R {
    let at = |micros: i64| Timestamp::from_unix_micros(micros);
    let held = mark(7, 3, at(10)?)?;
    let folder = |v: u32, top: Option<u32>| -> Result<Listing, &'static str> {
        Ok(Listing { uid_validity: validity(v)?, last_uid: top.map(uid).transpose()?, emails: Vec::new() })
    };
    let seven = folder(7, Some(9))?;
    assert_eq!(carry(&seven, None, None, Some(held)), Some(held));
    assert_eq!(carry(&seven, None, Some(mark(7, 9, at(50)?)?), Some(held)), Some(mark(7, 9, at(10)?)?));
    assert_eq!(carry(&seven, None, Some(mark(7, 2, at(5)?)?), Some(held)), Some(mark(7, 3, at(5)?)?));
    assert_eq!(carry(&seven, None, None, None), None);
    // Renuméroté : le repère prend le plus grand UID du dossier (UIDNEXT − 1), ou à défaut le plus grand listé, ou 1.
    assert_eq!(carry(&folder(8, Some(400))?, None, None, Some(held)), Some(mark(8, 400, at(10)?)?));
    assert_eq!(
        carry(&folder(8, Some(400))?, None, Some(mark(8, 9, at(50)?)?), Some(held)),
        Some(mark(8, 400, at(10)?)?)
    );
    assert_eq!(carry(&folder(8, None)?, None, Some(mark(8, 9, at(50)?)?), Some(held)), Some(mark(8, 9, at(10)?)?));
    let listed = Listing { emails: vec![(uid(12)?, None, None), (uid(5)?, None, None)], ..folder(8, None)? };
    assert_eq!(carry(&listed, None, None, Some(held)), Some(mark(8, 12, at(10)?)?));
    assert_eq!(carry(&folder(8, None)?, None, None, Some(held)), Some(mark(8, 1, at(10)?)?));
    // Une relève qui a adopté la nouvelle numérotation sans aller jusqu'au bout le garde ; jusqu'au bout, il tombe.
    let at_20 = cursor(8, 20)?;
    assert_eq!(carry(&folder(8, Some(400))?, at_20, None, Some(held)), Some(mark(8, 400, at(10)?)?));
    assert_eq!(carry(&folder(8, Some(400))?, cursor(8, 400)?, None, Some(held)), None);
    Ok(())
}
