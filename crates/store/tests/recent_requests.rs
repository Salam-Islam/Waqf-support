//! P1-T8d : « Demandes récentes » du panneau de détails, au niveau de la requête : les autres demandes du même contact
//! seulement, avec leur sujet. Données inventées.

use sqlx::PgPool;
use store::inbox::recent_requests;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Un contact `name` (identifiant renvoyé).
async fn contact(pool: &PgPool, name: &str) -> TestResult<String> {
    Ok(sqlx::query_scalar("INSERT INTO contacts (display_name) VALUES ($1) RETURNING id::text")
        .bind(name)
        .fetch_one(pool)
        .await?)
}

/// Une conversation du contact `contact` (identifiant renvoyé).
async fn conversation(pool: &PgPool, contact: &str, subject: &str) -> TestResult<String> {
    Ok(sqlx::query_scalar(
        "INSERT INTO conversations (contact_id, channel, subject, status, status_since)
         VALUES ($1::uuid, 'email', $2, 'open', now()) RETURNING id::text",
    )
    .bind(contact)
    .bind(subject)
    .fetch_one(pool)
    .await?)
}

#[sqlx::test]
async fn ac_p1_t8d_recent_requests_same_contact_only(pool: PgPool) -> TestResult {
    let nadia = contact(&pool, "Nadia").await?;
    let omar = contact(&pool, "Omar").await?;
    let current = conversation(&pool, &nadia, "courante").await?;
    conversation(&pool, &nadia, "ordinaire").await?;
    conversation(&pool, &nadia, "changement-admin").await?;
    conversation(&pool, &omar, "autre-contact").await?;
    let mut conn = pool.acquire().await?;
    let all = recent_requests(&mut conn, &current).await?;
    let mut subjects: Vec<&str> = all.iter().map(|r| r.subject.as_str()).collect();
    subjects.sort_unstable();
    // Jamais la conversation d'un autre contact, ni la conversation courante.
    assert_eq!(subjects, ["changement-admin", "ordinaire"], "{all:?}");
    Ok(())
}
