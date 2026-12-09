//! P1-T8d : « Demandes récentes » du panneau de détails, au niveau de la requête : le sujet d'une conversation sensible
//! ne sort jamais de la base, et une portée sans lecture des sensibles n'en reçoit aucune.

use domain::authz::ReadScope;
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
async fn conversation(pool: &PgPool, contact: &str, subject: &str, sensitive: bool) -> TestResult<String> {
    Ok(sqlx::query_scalar(
        "INSERT INTO conversations (contact_id, channel, subject, status, status_since, sensitive)
         VALUES ($1::uuid, 'email', $2, 'open', now(), $3) RETURNING id::text",
    )
    .bind(contact)
    .bind(subject)
    .bind(sensitive)
    .fetch_one(pool)
    .await?)
}

#[sqlx::test]
async fn ac_p1_t8d_recent_requests_never_return_sensitive_subject(pool: PgPool) -> TestResult {
    let nadia = contact(&pool, "Nadia").await?;
    let omar = contact(&pool, "Omar").await?;
    let current = conversation(&pool, &nadia, "courante", false).await?;
    conversation(&pool, &nadia, "ordinaire", false).await?;
    conversation(&pool, &nadia, "sujet-confidentiel", true).await?;
    conversation(&pool, &omar, "autre-contact", false).await?;
    conversation(&pool, &omar, "autre-contact-sensible", true).await?;
    let mut conn = pool.acquire().await?;
    let me = domain::AgentId::parse("0190a8f0-0000-7000-8000-00000000000a")?;
    // Portée complète : la conversation sensible est listée, mais sans sujet.
    let all = recent_requests(&mut conn, &current, ReadScope::All, me).await?;
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(
        all.iter().all(|r| r.sensitive == r.subject.is_none()),
        "sujet absent si et seulement si sensible : {all:?}"
    );
    assert!(all.iter().any(|r| r.sensitive) && !format!("{all:?}").contains("sujet-confidentiel"), "{all:?}");
    // Autre portée : aucune conversation sensible, et toujours aucun sujet sensible.
    let other = recent_requests(&mut conn, &current, ReadScope::NonSensitive, me).await?;
    assert_eq!(other.len(), 1, "{other:?}");
    assert!(other.iter().all(|r| !r.sensitive && r.subject.as_deref() == Some("ordinaire")), "{other:?}");
    // Jamais la conversation d'un autre contact, ni la conversation courante.
    for list in [&all, &other] {
        assert!(
            !format!("{list:?}").contains("autre-contact") && !format!("{list:?}").contains("courante"),
            "{list:?}"
        );
    }
    Ok(())
}
