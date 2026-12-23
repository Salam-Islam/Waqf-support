//! Formulaire de contact (P3-T1a) : usage unique des défis de preuve de travail. La création de la demande viendra en
//! P3-T1b. L'heure vient de l'horloge injectée (`now`), jamais de celle de la base.

use domain::proof_of_work::SolvedChallenge;
use domain::{Timestamp, limits};
use sqlx::{PgConnection, PgPool};

use crate::conversation::RepoError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use = "un défi déjà utilisé doit faire refuser la demande"]
pub enum Spend {
    First,
    AlreadySpent,
}

/// Consomme `challenge` dans la transaction de l'appelant, celle qui crée la demande : si elle est annulée, le défi reste
/// utilisable. Une transaction concurrente sur le même défi attend l'issue de la première.
pub async fn spend(tx: &mut PgConnection, challenge: &SolvedChallenge) -> Result<Spend, RepoError> {
    let done = sqlx::query(
        "INSERT INTO contact_form_challenges (nonce, expires_at)
         VALUES ($1, 'epoch'::timestamptz + $2::bigint * interval '1 microsecond') ON CONFLICT (nonce) DO NOTHING",
    )
    .bind(challenge.nonce().as_slice())
    .bind(challenge.expires_at().as_unix_micros())
    .execute(tx)
    .await?;
    Ok(if done.rows_affected() == 1 { Spend::First } else { Spend::AlreadySpent })
}

/// Oublie au plus `WIDGET_SPENT_PURGE_MAX` défis échus depuis plus de `WIDGET_SPENT_GRACE` ; rend leur nombre. À appeler
/// après chaque création, hors de sa transaction : elle en ajoute un et en oublie jusqu'à 100, la table reste bornée.
pub async fn purge_spent(pool: &PgPool, now: Timestamp) -> Result<u64, RepoError> {
    let before = now.checked_sub(limits::WIDGET_SPENT_GRACE).map_err(|_| RepoError::Corrupt)?;
    let done = sqlx::query(
        "DELETE FROM contact_form_challenges WHERE nonce IN
           (SELECT nonce FROM contact_form_challenges
            WHERE expires_at < 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' ORDER BY expires_at LIMIT $2)",
    )
    .bind(before.as_unix_micros())
    .bind(i64::from(limits::WIDGET_SPENT_PURGE_MAX))
    .execute(pool)
    .await?;
    Ok(done.rows_affected())
}
