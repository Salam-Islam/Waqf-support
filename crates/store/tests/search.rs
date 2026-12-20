//! P1-T21e1 : recherche de demandes (SPEC F-SEARCH-2), au niveau de la requête. Données inventées.

use domain::search::SearchText;
use domain::{Timestamp, limits};
use sqlx::PgPool;
use store::search;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-0000000000a1";
/// Dernière activité des demandes du jeu, en secondes depuis l'epoch ; la plus ancienne date de 40 jours avant.
const NOW: i64 = 1_796_205_600;

/// Une demande de `name` (`email` : son adresse), avec cet objet et ce statut, active `age` secondes avant `NOW`.
async fn conv(
    pool: &PgPool,
    name: &str,
    email: &str,
    subject: &str,
    status: &str,
    age: i64,
) -> TestResult<(i64, String)> {
    let (number, id): (i64, String) = sqlx::query_as(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES (NULLIF($1, '')) RETURNING id),
         e AS (INSERT INTO contact_emails (email, contact_id) SELECT $2, id FROM c WHERE $2 <> '')
         INSERT INTO conversations (contact_id, channel, status, status_since, status_by_kind, subject, updated_at)
         SELECT c.id, 'email', $3::conv_status, now(), CASE WHEN $3 IN ('resolved', 'spam') THEN 'system' END, $4,
                to_timestamp($5::bigint) FROM c RETURNING number, id::text",
    )
    .bind(name)
    .bind(email)
    .bind(status)
    .bind(subject)
    .bind(NOW - age)
    .fetch_one(pool)
    .await?;
    Ok((number, id))
}

async fn message(pool: &PgPool, conversation: &str, kind: &str, delivery: &str, body: &str) -> TestResult {
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, author_agent_id, body_text, delivery)
         SELECT c.id, $2::message_kind, CASE WHEN $2 = 'inbound' THEN c.contact_id END,
                CASE WHEN $2 <> 'inbound' THEN $5::uuid END, $3, $4::message_delivery
         FROM conversations c WHERE c.id = $1::uuid",
    )
    .bind(conversation)
    .bind(kind)
    .bind(body)
    .bind(delivery)
    .bind(AGENT)
    .execute(pool)
    .await?;
    Ok(())
}

async fn found(pool: &PgPool, text: &str, since: Option<i64>) -> TestResult<Vec<i64>> {
    let text = SearchText::parse(text)?;
    let since = since.map(|s| Timestamp::from_unix_micros(s * 1_000_000)).transpose()?;
    let mut conn = pool.acquire().await?;
    let page = search::find(&mut conn, text.as_ref(), since).await?;
    let mut numbers: Vec<i64> = page.rows.iter().map(|row| row.number).collect();
    numbers.sort_unstable();
    Ok(numbers)
}

#[sqlx::test]
async fn ac_p1_t21_search_matches_subject_contact_and_messages(pool: PgPool) -> TestResult {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'agent@example.org', 'Agent', 'agent')",
    )
    .bind(AGENT)
    .execute(&pool)
    .await?;
    let (subject, _) = conv(&pool, "Omar", "omar@example.net", "ÉCRAN éteint depuis hier", "open", 60).await?;
    let (name, _) = conv(&pool, "Mosquée An-Nour", "", "Question", "resolved", 120).await?;
    let (address, _) = conv(&pool, "", "Imam.Lille@Example.org", "Question", "pending", 180).await?;
    let (inbound, id) = conv(&pool, "Bilal", "bilal@example.net", "Panne", "open", 240).await?;
    message(&pool, &id, "inbound", "none", "Le boîtier ne s'allume plus, l'écran reste noir").await?;
    // Un tiers écrit ensuite dans la même demande : l'aperçu reste le dernier message du contact.
    sqlx::query(
        "WITH t AS (INSERT INTO contacts (display_name) VALUES ('Tiers') RETURNING id)
         INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
         SELECT $1::uuid, 'inbound', t.id, 'Message du tiers', now() + interval '1 hour' FROM t",
    )
    .bind(&id)
    .execute(&pool)
    .await?;
    let (reply, id) = conv(&pool, "Inès", "ines@example.net", "Merci", "open", 300).await?;
    message(&pool, &id, "public_reply", "sent", "Débranchez l'écran puis rebranchez-le").await?;
    let (queued, id) = conv(&pool, "Hafsa", "hafsa@example.net", "Merci", "open", 330).await?;
    message(&pool, &id, "public_reply", "queued", "Rallumez l'écran").await?;
    // Ne font pas trouver : une note interne, une réponse annulée (elle n'a pas atteint le contact), un indésirable.
    let (_, id) = conv(&pool, "Salma", "salma@example.net", "Autre", "open", 360).await?;
    message(&pool, &id, "internal_note", "none", "écran à vérifier").await?;
    message(&pool, &id, "public_reply", "cancelled", "écran annulé").await?;
    message(&pool, &id, "public_reply", "failed", "écran en échec").await?;
    conv(&pool, "Spam", "spam@example.net", "Écran pas cher", "spam", 420).await?;
    // Plus vieille que la période : trouvée seulement sur toute la période.
    let (old, _) =
        conv(&pool, "Yanis", "yanis@example.net", "écran d'il y a longtemps", "resolved", 40 * 86_400).await?;
    let recent = Some(NOW - 30 * 86_400);
    assert_eq!(found(&pool, "écran", recent).await?, [subject, inbound, reply, queued]);
    assert_eq!(found(&pool, "Écran", None).await?, [subject, inbound, reply, queued, old]);
    assert_eq!(found(&pool, "an-nour", recent).await?, [name]);
    assert_eq!(found(&pool, "IMAM.LILLE@", recent).await?, [address]);
    assert_eq!(found(&pool, "boîtier ne", recent).await?, [inbound]);
    // Les signes de LIKE ne sont que des caractères.
    assert!(found(&pool, "%", None).await?.is_empty());
    assert!(found(&pool, "_", None).await?.is_empty());
    // Rien à chercher : toute la période, sans les indésirables.
    assert_eq!(found(&pool, "", recent).await?.len(), 7);
    // La ligne porte de quoi l'afficher et la ranger.
    // … et la version qu'un geste en lot devra retrouver (P1-T21e2).
    sqlx::query("UPDATE conversations SET version = 7 WHERE number = $1").bind(inbound).execute(&pool).await?;
    let mut conn = pool.acquire().await?;
    let page = search::find(&mut conn, SearchText::parse("boîtier")?.as_ref(), None).await?;
    let row = page.rows.first().ok_or("aucune ligne")?;
    assert_eq!((row.contact_name.as_deref(), row.contact_email.as_deref()), (Some("Bilal"), Some("bilal@example.net")));
    assert_eq!(
        (row.status.as_str(), row.messages, row.preview.as_deref()),
        ("open", 2, Some("Le boîtier ne s'allume plus, l'écran reste noir"))
    );
    assert!(row.tags.is_empty() && row.assignee_id.is_none() && !page.more);
    assert_eq!(row.version, 7);
    Ok(())
}

#[sqlx::test]
async fn ac_p1_t21_search_results_bounded_newest_first(pool: PgPool) -> TestResult {
    let total = i64::from(limits::SEARCH_RESULTS_MAX) + 1;
    sqlx::query(
        "WITH c AS (INSERT INTO contacts (display_name) SELECT 'Contact ' || n FROM generate_series(1, $1) AS n RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since, subject, updated_at)
         SELECT id, 'email', 'open', now(), 'Écran', to_timestamp($2 - row_number() OVER (ORDER BY id)) FROM c",
    )
    .bind(i32::try_from(total)?)
    .bind(NOW)
    .execute(&pool)
    .await?;
    let mut conn = pool.acquire().await?;
    let page = search::find(&mut conn, SearchText::parse("écran")?.as_ref(), None).await?;
    assert_eq!(page.rows.len(), usize::from(limits::SEARCH_RESULTS_MAX));
    assert!(page.more);
    // Les plus récentes : seule la plus ancienne manque.
    let oldest = page.rows.iter().map(|row| row.updated_us).min();
    assert_eq!(oldest, Some((NOW - i64::from(limits::SEARCH_RESULTS_MAX)) * 1_000_000));
    assert!(page.rows.windows(2).all(|w| matches!(w, [a, b] if a.updated_us >= b.updated_us)));
    // Juste la borne : tout est là, rien d'autre n'est annoncé.
    sqlx::query("UPDATE conversations SET subject = 'Autre' WHERE number = (SELECT min(number) FROM conversations)")
        .execute(&pool)
        .await?;
    let page = search::find(&mut conn, SearchText::parse("écran")?.as_ref(), None).await?;
    assert_eq!((page.rows.len(), page.more), (usize::from(limits::SEARCH_RESULTS_MAX), false));
    Ok(())
}
