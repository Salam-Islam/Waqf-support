//! Santé lue par la sonde interne `/tasksz` (`jobs::health`) : boucles muettes, canari (P2-T17), empreinte d'audit (P2-T18).

use std::time::Duration;

use domain::ports::TaskHealth;
use domain::timestamp::Timestamp;
use jobs::health::Health;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn now() -> Result<Timestamp, domain::timestamp::TimestampError> {
    Timestamp::from_unix_micros(1_796_205_600_000_000)
}

/// La sonde interne nomme le canari perdu ou en panne, en plus des boucles muettes, et se tait dès qu'il revient.
#[test]
fn ac_p2_t17_health_names_a_lost_canary() -> TestResult {
    let health = Health::default();
    assert!(health.stalled(now()?).is_empty());
    health.canary.set(2, false);
    assert_eq!(health.stalled(now()?), ["canari_perdu"]);
    health.canary.set(0, true);
    assert_eq!(health.stalled(now()?), ["canari_en_panne"]);
    health.canary.set(0, false);
    assert!(health.stalled(now()?).is_empty());
    Ok(())
}

/// La sonde interne nomme l'écart d'audit et l'empreinte en panne ; avec tout le reste, dans un ordre fixe.
#[test]
fn ac_p2_t18_health_names_audit_alarms() -> TestResult {
    let health = Health::default();
    health.audit.set(1, false);
    assert_eq!(health.stalled(now()?), ["audit_ecart"]);
    health.audit.set(0, true);
    assert_eq!(health.stalled(now()?), ["empreinte_en_panne"]);
    health.audit.set(0, false);
    assert!(health.stalled(now()?).is_empty());
    let _beat = health.beats.beat("releve", now()?);
    health.canary.set(1, true);
    health.audit.set(3, true);
    assert_eq!(
        health.stalled(now()?.checked_add(Duration::from_hours(48))?),
        ["releve", "canari_perdu", "canari_en_panne", "audit_ecart", "empreinte_en_panne"]
    );
    Ok(())
}

/// P2-T10b : la sonde interne nomme l'écart du rapprochement, le rapport incomplet et le rapprochement en panne.
#[test]
fn ac_p2_t10_health_names_reconcile_alarms() -> TestResult {
    let health = Health::default();
    health.reconcile.set(store::reconcile::Latest { with_gaps: 1, failed: 0, partial: 0, waiting: 0, overdue: 0 });
    assert_eq!(health.stalled(now()?), ["rapprochement_ecart"]);
    health.reconcile.set(store::reconcile::Latest { with_gaps: 0, failed: 2, partial: 0, waiting: 0, overdue: 0 });
    assert_eq!(health.stalled(now()?), ["rapprochement_en_panne"]);
    health.reconcile.set(store::reconcile::Latest { with_gaps: 0, failed: 0, partial: 1, waiting: 0, overdue: 0 });
    assert_eq!(health.stalled(now()?), ["rapprochement_incomplet"]);
    health.reconcile.set(store::reconcile::Latest { waiting: 1, ..store::reconcile::Latest::default() });
    assert_eq!(health.stalled(now()?), ["rapprochement_en_attente"]);
    health.reconcile.set(store::reconcile::Latest { overdue: 1, ..store::reconcile::Latest::default() });
    assert_eq!(health.stalled(now()?), ["rapprochement_en_retard"]);
    health.reconcile.set(store::reconcile::Latest::default());
    assert!(health.stalled(now()?).is_empty());
    health.reconcile.set_broken();
    assert_eq!(health.stalled(now()?), ["rapprochement_en_panne"]);
    Ok(())
}

/// Audit du 22 déc. 2026 (E4) : la sonde interne nomme l'envoi bloqué par une boîte inutilisable.
#[tokio::test]
async fn ac_p1_t9c_health_names_a_blocked_mailbox() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload, attempts, send_error)
         VALUES ('send_email', 'send_email:b1', '{}', 2, 'smtp_transient:535')",
    )
    .execute(&pool)
    .await?;
    let health = Health::default();
    assert!(health.stalled(now()?).is_empty());
    health.sending.refresh(&pool).await?;
    assert_eq!(health.stalled(now()?), ["envoi_bloque"]);
    Ok(())
}
