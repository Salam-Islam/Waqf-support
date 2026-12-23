//! P1-T9b2a : les codes d'échec d'envoi tiennent dans le format de la colonne `outbox.send_error` (migration 0016).

use domain::ports::SendFailure;

/// `^(smtp_permanent|smtp_transient|network|tls|unknown_result|no_recipient)(:[245][0-9]{2})?$`
fn fits_schema(code: &str) -> bool {
    let (kind, smtp) = code.split_once(':').map_or((code, None), |(k, c)| (k, Some(c)));
    let kind_ok =
        ["smtp_permanent", "smtp_transient", "network", "tls", "unknown_result", "no_recipient"].contains(&kind);
    let smtp_ok =
        smtp.is_none_or(|c| c.len() == 3 && c.starts_with(['2', '4', '5']) && c.chars().all(|d| d.is_ascii_digit()));
    kind_ok && smtp_ok
}

#[test]
fn ac_p1_t9b_send_error_codes_match_schema() {
    let all = [
        SendFailure::Permanent { code: Some(550) },
        SendFailure::Permanent { code: None },
        SendFailure::Transient { code: Some(451) },
        SendFailure::Transient { code: None },
        SendFailure::Network,
        SendFailure::Tls,
        SendFailure::Auth { code: Some(535) },
        SendFailure::Auth { code: None },
        SendFailure::Unknown,
    ];
    for failure in all {
        assert!(fits_schema(&failure.error_code()), "{failure:?} : {}", failure.error_code());
    }
    // Un code SMTP hors des familles prévues (3xx, 1xx, hors plage) est omis plutôt que stocké de travers.
    for odd in [100, 354, 600, 0, 9999] {
        assert_eq!(SendFailure::Permanent { code: Some(odd) }.error_code(), "smtp_permanent", "{odd}");
    }
    assert!(!fits_schema("smtp_permanent:354") && !fits_schema("autre"));
}

/// Relances : 1 min, 5 min, 15 min, 1 h ; jamais après un refus définitif ni après `OUTBOX_MAX_ATTEMPTS` tentatives.
#[test]
fn ac_p1_t9b_retry_schedule_bounded() {
    use std::time::Duration;
    let secs = |failure: SendFailure, attempts| failure.retry_after(attempts).map(|d| d.as_secs());
    assert_eq!(secs(SendFailure::Transient { code: Some(451) }, 1), Some(60));
    assert_eq!(secs(SendFailure::Network, 2), Some(300));
    assert_eq!(secs(SendFailure::Tls, 3), Some(900));
    assert_eq!(secs(SendFailure::Network, 4), Some(3_600));
    assert_eq!(SendFailure::Network.retry_after(domain::limits::OUTBOX_MAX_ATTEMPTS), None);
    assert_eq!(SendFailure::Unknown.retry_after(1), None, "un résultat inconnu n'est jamais relancé");
    assert_eq!(SendFailure::Unknown.error_code(), "unknown_result");
    assert_eq!(SendFailure::Network.retry_after(0), Some(Duration::from_secs(60)));
    for attempts in 0..10 {
        assert_eq!(SendFailure::Permanent { code: Some(550) }.retry_after(attempts), None);
    }
}

/// Audit du 22 déc. 2026 (E4, T6) : une boîte inutilisable (identifiants, chiffrement) ou un serveur en panne (réseau,
/// 421) garde la réponse en file jusqu'à `OUTBOX_HOLD_MAX`, un essai par heure après le barème ; tout autre échec suit le
/// barème et s'y arrête.
#[test]
fn ac_p1_t9c_mailbox_trouble_holds_the_reply() {
    use std::time::Duration;
    let max = domain::limits::OUTBOX_MAX_ATTEMPTS;
    let hold = domain::limits::OUTBOX_HOLD_MAX;
    let secs =
        |failure: SendFailure, attempts, waited| failure.reply_retry_after(attempts, waited).map(|d| d.as_secs());
    let troubles = [
        SendFailure::Auth { code: Some(535) },
        SendFailure::Tls,
        SendFailure::Network,
        SendFailure::Transient { code: Some(421) },
    ];
    for failure in troubles {
        assert_eq!(secs(failure, 1, Duration::ZERO), Some(60), "{failure:?}");
        assert_eq!(secs(failure, 1, hold), Some(60), "le barème reste dû : {failure:?}");
        assert_eq!(secs(failure, max, hold.saturating_sub(Duration::from_secs(1))), Some(3_600), "{failure:?}");
        assert_eq!(secs(failure, max, hold), None, "{failure:?}");
    }
    assert_eq!(secs(SendFailure::Network, 2, Duration::ZERO), Some(300));
    for code in [Some(420), Some(422), Some(450), Some(451), None] {
        assert_eq!(secs(SendFailure::Transient { code }, max, Duration::ZERO), None, "refus du message : {code:?}");
    }
    for failure in [SendFailure::Permanent { code: Some(550) }, SendFailure::Unknown] {
        assert_eq!(secs(failure, 1, Duration::ZERO), None, "{failure:?}");
    }
}
