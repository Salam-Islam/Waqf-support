//! P2-T8b4 (F-GDPR-1) : durées de conservation réglables. Absente : jamais supprimé ; trop courte : refusée.

use std::time::Duration;

use domain::limits;
use domain::retention::{RetentionError, RetentionMode, RetentionPolicy};

const DAY: u64 = 24;

#[test]
fn ac_p2_t8b_retention_durations_have_safe_bounds() {
    let policy = |raw, sent| RetentionPolicy::from_days(RetentionMode::Delete, raw, sent);
    let both = policy(Some(45), Some(90)).unwrap();
    assert_eq!(both.raw(), Some(Duration::from_hours(45 * DAY)));
    assert_eq!(both.sent_files(), Some(Duration::from_hours(90 * DAY)));
    assert_eq!(both.mode(), RetentionMode::Delete);
    let one = policy(None, Some(3_650)).unwrap();
    assert_eq!((one.raw(), one.sent_files()), (None, Some(Duration::from_hours(3_650 * DAY))));
    assert_eq!(policy(Some(365), None).unwrap().sent_files(), None);
    for (raw, sent) in
        [(Some(44), None), (Some(3_651), None), (None, Some(89)), (None, Some(3_651)), (Some(0), Some(90))]
    {
        assert_eq!(policy(raw, sent), Err(RetentionError::OutOfRange), "{raw:?} {sent:?}");
    }
    assert_eq!(policy(None, None), Err(RetentionError::Empty));
}

#[test]
fn ac_p2_t8b_retention_mode_is_spelled_out() {
    assert_eq!(RetentionMode::parse("count"), Some(RetentionMode::Count));
    assert_eq!(RetentionMode::parse("delete"), Some(RetentionMode::Delete));
    for text in ["", "Delete", "on", "true"] {
        assert_eq!(RetentionMode::parse(text), None, "{text}");
    }
}

/// Le plancher du brut dépasse les sauvegardes (35 jours) ; ce que la tâche met en file part au même rythme.
#[test]
fn ac_p2_t8b_retention_limits_are_coherent() {
    assert_eq!(limits::RAW_RETENTION_MIN_DAYS, 45);
    assert_eq!(limits::SENT_FILE_RETENTION_MIN_DAYS, 90);
    assert_eq!(limits::RETENTION_MAX_DAYS, 3_650);
    assert_eq!(limits::RETENTION_BATCH_MAX, 40);
    assert_eq!(limits::RETENTION_BATCH_PAUSE, Duration::from_secs(60));
    assert_eq!(limits::RETENTION_PERIOD, Duration::from_hours(24));
    let (queued, cleaned) = (2 * limits::RETENTION_BATCH_MAX, limits::ERASURE_BATCH_MAX);
    assert!(queued < cleaned, "la file des contenus à supprimer ne grossit pas");
    assert!(limits::RETENTION_BATCH_PAUSE >= limits::ERASURE_POLL_INTERVAL);
    let floor = Duration::from_hours(u64::from(limits::RAW_RETENTION_MIN_DAYS) * DAY);
    assert!(limits::RECONCILE_MAX_SPAN < floor, "le rapprochement ne regarde jamais un brut purgé");
}
