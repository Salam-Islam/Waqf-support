//! P1-T1b, condition D de l'architecte : un serveur IMAP qui ment ne fait jamais réserver ni lire plus que la limite.
//! async-imap réserverait la place d'un littéral `{N}` dès son annonce (jusqu'à 512 Mio) : la garde coupe avant.

use domain::limits;
use mail::imap::{Guard, uid_window};
use tokio::io::AsyncReadExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Lit tout le flux à travers la garde ; `Err` si elle coupe.
async fn read_through(bytes: &[u8]) -> (std::io::Result<Vec<u8>>, bool) {
    let mut guard = Guard::new(bytes);
    let mut out = Vec::new();
    let result = guard.read_to_end(&mut out).await.map(|_| out);
    (result, guard.tripped())
}

#[tokio::test]
async fn ac_p1_t1_imap_literal_over_limit_refused() -> TestResult {
    let over = limits::MAX_RAW_EMAIL_BYTES + 1;
    let lie = format!("* 1 FETCH (UID 7 BODY[] {{{over}}}\r\nSubject: a\r\n");
    let (result, tripped) = read_through(lie.as_bytes()).await;
    assert!(result.is_err() && tripped);
    // Un nombre démesuré ne déborde pas : il est refusé aussi.
    let (result, tripped) = read_through(b"* 1 FETCH (BODY[] {99999999999999999999999999}\r\n").await;
    assert!(result.is_err() && tripped);
    Ok(())
}

/// Un littéral admis est sauté sans être examiné : un email qui contient du texte en forme de littéral passe.
#[tokio::test]
async fn ac_p1_t1_imap_literal_content_not_scanned() -> TestResult {
    let body = format!("Subject: {{{}}}\r\n\r\n{{99999999999}}\r\n", limits::MAX_RAW_EMAIL_BYTES + 1);
    let response = format!("* 1 FETCH (UID 7 BODY[] {{{}}}\r\n{body})\r\nA3 OK fini\r\n", body.len());
    let (result, tripped) = read_through(response.as_bytes()).await;
    assert_eq!(result?, response.as_bytes());
    assert!(!tripped);
    // Juste à la limite : admis.
    let at_limit = format!("* 1 FETCH (BODY[] {{{}}}\r\n", limits::MAX_RAW_EMAIL_BYTES);
    assert!(read_through(at_limit.as_bytes()).await.0.is_ok());
    Ok(())
}

/// Une commande ne lit jamais plus que l'email maximal et la marge des réponses, même sans littéral.
#[tokio::test]
async fn ac_p1_t1_imap_read_budget_per_command() -> TestResult {
    let budget = limits::MAX_RAW_EMAIL_BYTES + limits::IMAP_RESPONSE_SLACK_BYTES;
    let flood = vec![b'a'; budget + 1];
    let (result, tripped) = read_through(&flood).await;
    assert!(result.is_err() && tripped);
    let mut guard = Guard::new(&flood[..budget]);
    let mut sink = Vec::new();
    guard.read_to_end(&mut sink).await?;
    guard.reset();
    assert_eq!(sink.len(), budget);
    Ok(())
}

/// Audit du 7 déc. (S7) : la relève ne demande jamais `n:*` (toute la boîte) mais une fenêtre bornée d'UID, y compris
/// tout en haut de l'espace des UID.
#[test]
fn ac_p1_t1_imap_uid_window_bounded() {
    assert_eq!(uid_window(1), (1, limits::IMAP_UID_WINDOW));
    assert_eq!(uid_window(4_000), (4_000, 3_999 + limits::IMAP_UID_WINDOW));
    assert_eq!(uid_window(u32::MAX - 3), (u32::MAX - 3, u32::MAX));
    assert_eq!(uid_window(u32::MAX), (u32::MAX, u32::MAX));
}
