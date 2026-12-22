//! P1-T15b : page d'historique de la même adresse, au niveau de la requête : toutes les demandes de la personne
//! (celle d'où l'on vient comprise), les plus récentes d'abord, par pages bornées. Données inventées.

use domain::{ConversationNumber, limits};
use sqlx::PgPool;
use store::inbox::{AddressHistory, address_history};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Un contact `name` qui porte l'adresse `email` (fiche).
async fn with_email(pool: &PgPool, name: &str, email: &str) -> TestResult<String> {
    let id: String = sqlx::query_scalar("INSERT INTO contacts (display_name) VALUES ($1) RETURNING id::text")
        .bind(name)
        .fetch_one(pool)
        .await?;
    sqlx::query("INSERT INTO contact_emails (email, contact_id) VALUES ($1, $2::uuid)")
        .bind(email)
        .bind(&id)
        .execute(pool)
        .await?;
    Ok(id)
}

/// Un contact provisoire (SPEC F-WIDGET-4b) : adresse non confirmée.
async fn provisional(pool: &PgPool, name: &str, email: &str) -> TestResult<String> {
    Ok(sqlx::query_scalar("INSERT INTO contacts (display_name, unverified_email) VALUES ($1, $2) RETURNING id::text")
        .bind(name)
        .bind(email)
        .fetch_one(pool)
        .await?)
}

/// Une conversation du contact, reçue il y a `hours_ago` heures (numéro renvoyé).
async fn conversation(pool: &PgPool, contact: &str, subject: &str, hours_ago: i32) -> TestResult<ConversationNumber> {
    let number: i64 = sqlx::query_scalar(
        "INSERT INTO conversations (contact_id, channel, subject, status, status_since, created_at)
         VALUES ($1::uuid, 'email', $2, 'open', now(), now() - make_interval(hours => $3)) RETURNING number",
    )
    .bind(contact)
    .bind(subject)
    .bind(hours_ago)
    .fetch_one(pool)
    .await?;
    Ok(ConversationNumber::new(u64::try_from(number)?)?)
}

/// Nombre total, (objet, adresse non confirmée) de chaque ligne, curseur suivant.
type Page = (i64, Vec<(String, bool)>, Option<i64>);

fn listed(found: Option<AddressHistory>) -> TestResult<Page> {
    match found {
        Some(AddressHistory::Listed { total, rows, next }) => {
            Ok((total, rows.into_iter().map(|r| (r.subject, r.unconfirmed)).collect(), next))
        }
        other => Err(format!("liste attendue : {other:?}").into()),
    }
}

#[tokio::test]
async fn ac_p1_t15_history_is_bounded_and_paginated() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let page = usize::from(limits::HISTORY_PAGE_MAX);
    let nadia = with_email(&pool, "Nadia", "nadia@example.org").await?;
    let widget = provisional(&pool, "Inconnu", "NADIA@example.org").await?;
    let omar = with_email(&pool, "Omar", "omar@example.org").await?;
    // `page + 2` demandes de Nadia, une par heure : la plus récente est `n-0`.
    let mut numbers = Vec::new();
    for i in 0..page + 2 {
        numbers.push(conversation(&pool, &nadia, &format!("n-{i}"), i32::try_from(i * 10)?).await?);
    }
    // Contact provisoire de la même adresse : listé, marqué non confirmé ; Omar : jamais.
    conversation(&pool, &widget, "provisoire", 15).await?;
    conversation(&pool, &omar, "omar", 1).await?;
    let current = *numbers.last().ok_or("demande")?;
    let mut conn = pool.acquire().await?;

    let (total, first, next) = listed(address_history(&mut conn, current, None).await?)?;
    assert_eq!(total, i64::try_from(page + 3)?, "toutes, celle d'où l'on vient comprise");
    assert_eq!(first.len(), page, "page bornée : {first:?}");
    assert_eq!(first.first(), Some(&("n-0".to_owned(), false)), "plus récente d'abord");
    assert_eq!(first.get(1), Some(&("n-1".to_owned(), false)));
    assert_eq!(first.get(2), Some(&("provisoire".to_owned(), true)), "adresse non confirmée marquée");
    let next = next.ok_or("page suivante attendue")?;
    let after = ConversationNumber::new(u64::try_from(next)?)?;

    let (total, second, next) = listed(address_history(&mut conn, current, Some(after)).await?)?;
    assert_eq!(total, i64::try_from(page + 3)?);
    assert_eq!(next, None, "dernière page");
    let mut all: Vec<String> = first.into_iter().chain(second).map(|(s, _)| s).collect();
    assert_eq!(all.len(), page + 3, "ni trou ni répétition : {all:?}");
    assert!(!all.contains(&"omar".to_owned()));
    all.sort_unstable();
    all.dedup();
    assert_eq!(all.len(), page + 3);

    // Exactement une page pleine : pas de page suivante.
    let solo = with_email(&pool, "Seule", "seule@example.org").await?;
    let mut last = None;
    for i in 0..page {
        last = Some(conversation(&pool, &solo, &format!("s-{i}"), i32::try_from(i)?).await?);
    }
    let (total, rows, next) = listed(address_history(&mut conn, last.ok_or("demande")?, None).await?)?;
    assert_eq!((total, rows.len(), next), (i64::try_from(page)?, page, None));

    // Curseur inconnu : page vide, jamais une erreur.
    let unknown = ConversationNumber::new(999_999)?;
    let (_, rows, next) = listed(address_history(&mut conn, current, Some(unknown)).await?)?;
    assert!(rows.is_empty() && next.is_none());
    // Demande inconnue : rien.
    assert_eq!(address_history(&mut conn, unknown, None).await?, None);
    Ok(())
}

#[tokio::test]
async fn ac_p1_t15_history_of_unverified_contact_is_count_only() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let nadia = with_email(&pool, "Nadia", "nadia@example.org").await?;
    conversation(&pool, &nadia, "secret-de-la-fiche", 2).await?;
    conversation(&pool, &nadia, "autre-secret", 3).await?;
    let widget = provisional(&pool, "Inconnu", "nadia@example.org").await?;
    let current = conversation(&pool, &widget, "courante", 1).await?;
    let mut conn = pool.acquire().await?;
    // Adresse non confirmée : le nombre des autres demandes seulement, comme sur la page de la demande.
    assert_eq!(address_history(&mut conn, current, None).await?, Some(AddressHistory::Hidden { others: 2 }));
    Ok(())
}

#[tokio::test]
async fn ac_p1_t15_history_cursor_is_stable_on_ties_and_new_arrivals() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let page = usize::from(limits::HISTORY_PAGE_MAX);
    let nadia = with_email(&pool, "Nadia", "nadia@example.org").await?;
    // `page + 5` demandes reçues au même instant : seul l'identifiant les départage.
    sqlx::query(
        "INSERT INTO conversations (contact_id, channel, subject, status, status_since, created_at)
         SELECT $1::uuid, 'email', 'meme-instant-' || g, 'open', now(), '2026-01-01T00:00:00Z'
         FROM generate_series(1, $2) g",
    )
    .bind(&nadia)
    .bind(i32::try_from(page + 5)?)
    .execute(&pool)
    .await?;
    let current = ConversationNumber::new(u64::try_from(
        sqlx::query_scalar::<_, i64>("SELECT min(number) FROM conversations").fetch_one(&pool).await?,
    )?)?;
    let mut conn = pool.acquire().await?;
    let (_, first, next) = listed(address_history(&mut conn, current, None).await?)?;
    let after = ConversationNumber::new(u64::try_from(next.ok_or("page suivante")?)?)?;
    // Une demande arrive entre deux pages : elle ne décale pas la page suivante.
    conversation(&pool, &nadia, "nouvelle", 0).await?;
    let (total, second, next) = listed(address_history(&mut conn, current, Some(after)).await?)?;
    assert_eq!(total, i64::try_from(page + 6)?);
    assert_eq!(next, None);
    let mut all: Vec<String> = first.into_iter().chain(second).map(|(s, _)| s).collect();
    assert!(!all.contains(&"nouvelle".to_owned()), "{all:?}");
    all.sort_unstable();
    all.dedup();
    assert_eq!(all.len(), page + 5, "ni trou ni répétition : {all:?}");
    Ok(())
}
