//! P1-T7c2 : lecture des réponses de l'antivirus. Seul un « sain » exact, donné par des signatures récentes, ouvre un fichier.

use std::time::Duration;

use domain::Timestamp;
use domain::antivirus::{Antivirus, Original, Verdict, original, outdated, signatures_date, verdict};
use domain::attachment::{Retention, Scan};

type R = Result<(), Box<dyn std::error::Error>>;

#[test]
fn ac_p1_t7_only_an_exact_reply_is_clean() {
    assert_eq!(verdict("stream: OK"), Some(Verdict::Clean));
    assert_eq!(verdict("stream: Eicar-Test-Signature FOUND"), Some(Verdict::Infected));
    assert_eq!(verdict("stream: Heuristics.Phishing.Email.SpoofedDomain FOUND"), Some(Verdict::Infected));
    // Pas lu en entier : ni sain, ni infecté.
    for other in [
        "stream: Heuristics.Limits.Exceeded.MaxScanSize FOUND",
        "stream: Heuristics.Encrypted.PDF FOUND",
        "",
        "OK",
        "stream: ",
        "stream: OK ",
        "stream: ok",
        "stream: X OK",
        "INSTREAM size limit exceeded. ERROR",
    ] {
        assert_eq!(verdict(other), None, "{other:?}");
    }
}

#[test]
fn ac_p1_t7_signatures_date_read_from_the_version() -> R {
    let at = |line: &str| signatures_date(line).map(|t| t.as_unix_micros() / 1_000_000);
    // Dates vérifiées avec `date -u -d … +%s`.
    assert_eq!(at("ClamAV 1.5.5/28224/Mon Dec 28 06:25:39 2026"), Some(1_798_439_139));
    assert_eq!(at("ClamAV 1.5.5/1/Thu Feb 29 23:59:59 2024"), Some(1_709_251_199));
    assert_eq!(at("ClamAV 1.5.5/1/Fri Mar  1 00:00:00 2024"), Some(1_709_251_200));
    assert_eq!(at("ClamAV 1.5.5/1/Sat Jan  1 00:00:00 2000"), Some(946_684_800));
    for broken in [
        "ClamAV 1.5.5",
        "ClamAV 1.5.5/28224",
        "ClamAV 1.5.5/28224/",
        "ClamAV 1.5.5/28224/Mon Dex 28 06:25:39 2026",
        "ClamAV 1.5.5/28224/Mon Dec 32 06:25:39 2026",
        "ClamAV 1.5.5/28224/Mon Dec 28 06:61:39 2026",
        "ClamAV 1.5.5/28224/Mon Dec 28 06:25 2026",
        "ClamAV 1.5.5/28224/Mon Dec 28 06:25:39 99999999999",
    ] {
        assert_eq!(at(broken), None, "{broken:?}");
    }
    let (day, week) = (Duration::from_hours(24), Duration::from_hours(7 * 24));
    let signed = Timestamp::from_unix_micros(1_798_439_139_000_000)?;
    assert!(!outdated(signed, signed.checked_add(week)?, week), "sept jours tout juste");
    assert!(outdated(signed, signed.checked_add(week + Duration::from_secs(1))?, week));
    assert!(!outdated(signed, signed.checked_sub(day)?, week), "horloge en retard");
    Ok(())
}

#[test]
fn ac_p1_t7_original_opens_only_when_clean() {
    let every = [Antivirus::Pending, Antivirus::Clean, Antivirus::Infected, Antivirus::Error];
    for (name, status) in ["pending", "clean", "infected", "error"].into_iter().zip(every) {
        assert_eq!(Antivirus::parse(name), Some(status));
    }
    assert_eq!(Antivirus::parse("OK"), None);
    // L'état de la copie n'y change rien : une image illisible peut avoir un original sain.
    for scan in [Scan::Pending, Scan::Clean, Scan::Error] {
        let said = every.map(|status| original(scan, status, Retention::Kept));
        assert_eq!(said, [Original::Checking, Original::Open, Original::Closed, Original::Unchecked], "{scan:?}");
    }
    for status in every {
        assert_eq!(original(Scan::Rejected, status, Retention::Kept), Original::Closed);
        assert_eq!(original(Scan::Infected, status, Retention::Kept), Original::Closed);
        assert_eq!(original(Scan::Clean, status, Retention::Ended), Original::Closed);
    }
}
