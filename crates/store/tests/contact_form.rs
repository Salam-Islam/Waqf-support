//! P3-T1a : un défi de preuve de travail ne sert qu'une fois (F-WIDGET-6), en `app_rw` comme l'application. Horloge
//! simulée, hachage de remplacement (toujours résolu).

use std::time::Duration;

use domain::proof_of_work::{ChallengeCrypto, Difficulty, SolvedChallenge, issue, verify};
use domain::{Timestamp, limits};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::contact_form::{Spend, purge_spent, spend};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Easy;

impl ChallengeCrypto for Easy {
    fn mac(&self, _: &[u8]) -> [u8; 32] {
        [1; 32]
    }
    fn sha256(&self, _: &[u8]) -> [u8; 32] {
        [0; 32]
    }
}

fn now() -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros(1_798_000_000_000_000)?)
}

fn solved(n: u8, at: Timestamp) -> TestResult<SolvedChallenge> {
    Ok(verify(&issue([n; 16], Difficulty::default(), at, &Easy)?, "0", at, &Easy)?)
}

/// Le pool tel que l'application le verra : chaque connexion agit en `app_rw`.
async fn app_pool(pool: &PgPool) -> TestResult<PgPool> {
    let options = (*pool.connect_options()).clone();
    Ok(PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app_rw").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await?)
}

async fn kept(pool: &PgPool) -> TestResult<i64> {
    Ok(sqlx::query_scalar("SELECT count(*) FROM contact_form_challenges").fetch_one(pool).await?)
}

#[tokio::test]
async fn ac_p3_t1_challenge_spent_once() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let challenge = solved(1, now()?)?;
    let mut tx = pool.begin().await?;
    assert_eq!(spend(&mut tx, &challenge).await?, Spend::First);
    assert_eq!(spend(&mut tx, &challenge).await?, Spend::AlreadySpent);
    tx.commit().await?;
    let mut tx = pool.begin().await?;
    assert_eq!(spend(&mut tx, &challenge).await?, Spend::AlreadySpent);
    assert_eq!(spend(&mut tx, &solved(2, now()?)?).await?, Spend::First);
    Ok(())
}

/// Création annulée : le visiteur peut renvoyer sa demande avec le même défi.
#[tokio::test]
async fn ac_p3_t1_challenge_kept_when_creation_fails() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let challenge = solved(1, now()?)?;
    let mut tx = pool.begin().await?;
    assert_eq!(spend(&mut tx, &challenge).await?, Spend::First);
    tx.rollback().await?;
    let mut tx = pool.begin().await?;
    assert_eq!(spend(&mut tx, &challenge).await?, Spend::First);
    Ok(())
}

/// Deux demandes en même temps avec le même défi : une seule passe.
#[tokio::test]
async fn ac_p3_t1_challenge_concurrent_spend_one_winner() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let challenge = solved(1, now()?)?;
    let mut first = pool.begin().await?;
    assert_eq!(spend(&mut first, &challenge).await?, Spend::First);
    let (other_pool, other_challenge) = (pool.clone(), challenge.clone());
    let second = tokio::spawn(async move {
        let mut tx = other_pool.begin().await?;
        spend(&mut tx, &other_challenge).await
    });
    // La seconde attend l'issue de la première : le verrou refusé se voit dans `pg_locks`.
    let mut waiting = false;
    for _ in 0..200 {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(&admin)
        .await?;
        waiting = count == 1;
        if waiting {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(waiting, "la seconde demande devait attendre la première");
    first.commit().await?;
    assert_eq!(second.await??, Spend::AlreadySpent);
    Ok(())
}

/// Un défi reste inscrit jusqu'à une heure après son échéance incluse, puis s'oublie, par lots bornés.
#[tokio::test]
async fn ac_p3_t1_spent_challenges_purged_late_and_bounded() -> TestResult {
    let (admin, _db) = testkit::db::fresh().await?;
    let pool = app_pool(&admin).await?;
    let batch = u8::try_from(limits::WIDGET_SPENT_PURGE_MAX)?;
    let mut tx = pool.begin().await?;
    for n in 0..=batch {
        assert_eq!(spend(&mut tx, &solved(n, now()?)?).await?, Spend::First);
    }
    tx.commit().await?;
    let edge = now()?.checked_add(limits::WIDGET_POW_VALIDITY + limits::WIDGET_SPENT_GRACE)?;
    assert_eq!(purge_spent(&pool, edge).await?, 0);
    let after = edge.checked_add(Duration::from_micros(1))?;
    assert_eq!(purge_spent(&pool, after).await?, u64::from(batch));
    assert_eq!(kept(&pool).await?, 1);
    assert_eq!(purge_spent(&pool, after).await?, 1);
    Ok(())
}
