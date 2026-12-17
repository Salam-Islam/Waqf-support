//! P1-T9c5 : délai d'annulation d'une réponse réglable (demande du propriétaire, 16 déc.) : de 0 (pas d'annulation) à
//! `REPLY_CANCEL_WINDOW_MAX_SECS` secondes ; 10 s sans réglage.

use domain::limits;
use domain::reply::CancelWindow;

#[test]
fn ac_p1_t9c_cancel_window_bounded() {
    assert_eq!(CancelWindow::default().secs(), limits::REPLY_CANCEL_WINDOW_SECS);
    assert_eq!(limits::REPLY_CANCEL_WINDOW_SECS, 10);
    for secs in [0, 3, limits::REPLY_CANCEL_WINDOW_MAX_SECS] {
        assert_eq!(CancelWindow::parse(secs).map(CancelWindow::secs), Ok(secs));
    }
    assert!(CancelWindow::parse(limits::REPLY_CANCEL_WINDOW_MAX_SECS + 1).is_err());
    assert!(CancelWindow::parse(u64::MAX).is_err());
    // La pastille de la page est relue assez longtemps pour le délai le plus long et la première relance.
    let first_retry = limits::OUTBOX_BACKOFF_SECS.first().copied().unwrap_or(u64::MAX);
    assert!(limits::REPLY_CANCEL_WINDOW_MAX_SECS + first_retry < limits::DELIVERY_REFRESH_WINDOW_SECS);
}
