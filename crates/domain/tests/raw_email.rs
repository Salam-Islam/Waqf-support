//! P1-T2 : bornes du brut d'un email, vérifiées avant tout stockage (EMAIL §2, étape 1). Sans parseur MIME : la taille
//! totale, et la taille des en-têtes (jusqu'à la première ligne vide).

use domain::limits::{MAX_HEADERS_BYTES, MAX_RAW_EMAIL_BYTES};
use domain::mailbox::{RejectReason, check_raw_email};
use proptest::prelude::*;

/// Des en-têtes de `headers` octets (fin de ligne comprise), une ligne vide `blank`, puis un corps.
fn email(headers: usize, blank: &[u8]) -> Vec<u8> {
    let mut raw = vec![b'a'; headers.saturating_sub(1)];
    raw.push(b'\n');
    raw.extend_from_slice(blank);
    raw.extend_from_slice(b"corps");
    raw
}

#[test]
fn ac_p1_t2_headers_over_1mib_rejected() {
    for blank in [&b"\n"[..], b"\r\n"] {
        assert_eq!(check_raw_email(&email(MAX_HEADERS_BYTES, blank)), Ok(()));
        assert_eq!(check_raw_email(&email(MAX_HEADERS_BYTES + 1, blank)), Err(RejectReason::HeadersTooLarge));
    }
    // Sans ligne vide, tout l'email est en-tête.
    assert_eq!(check_raw_email(&vec![b'a'; MAX_HEADERS_BYTES]), Ok(()));
    assert_eq!(check_raw_email(&vec![b'a'; MAX_HEADERS_BYTES + 1]), Err(RejectReason::HeadersTooLarge));
    assert_eq!(check_raw_email(b"Subject: a\r\n\r\nx"), Ok(()));
    assert_eq!(check_raw_email(b""), Ok(()));
}

#[test]
fn ac_p1_t2_raw_email_over_25mib_rejected() {
    assert_eq!(check_raw_email(&email(10, b"\n")), Ok(()));
    let mut raw = email(10, b"\r\n");
    raw.resize(MAX_RAW_EMAIL_BYTES, b'x');
    assert_eq!(check_raw_email(&raw), Ok(()));
    raw.push(b'x');
    assert_eq!(check_raw_email(&raw), Err(RejectReason::TooLarge));
}

/// Où se trouve la ligne vide : près de zéro, ou autour de la limite (les cas qui comptent).
fn blank_line_position() -> impl Strategy<Value = usize> {
    prop_oneof![0..64usize, (MAX_HEADERS_BYTES - 8)..(MAX_HEADERS_BYTES + 8)]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Ne panique jamais, et ne lit pas au-delà de `MAX_HEADERS_BYTES + 2` octets : ce qui suit n'y change rien.
    #[test]
    fn prop_raw_email_bounds_never_panic_and_bounded_read(
        headers in blank_line_position(),
        crlf in any::<bool>(),
        tail in prop::collection::vec(prop_oneof![Just(b'\r'), Just(b'\n'), Just(b'a')], 0..64),
        noise in prop::collection::vec(any::<u8>(), 0..256),
    ) {
        prop_assert!(check_raw_email(&noise).is_ok());
        let raw = email(headers.max(1), if crlf { b"\r\n" } else { b"\n" });
        let expected = if headers.max(1) <= MAX_HEADERS_BYTES { Ok(()) } else { Err(RejectReason::HeadersTooLarge) };
        prop_assert_eq!(check_raw_email(&raw), expected);
        // Au-delà de la fenêtre, n'importe quelle suite donne le même verdict.
        let window = raw.len().min(MAX_HEADERS_BYTES + 2);
        let mut other = raw.get(..window).unwrap_or_default().to_vec();
        if window == MAX_HEADERS_BYTES + 2 {
            other.extend_from_slice(&tail);
            prop_assert_eq!(check_raw_email(&other), expected);
        }
    }
}
