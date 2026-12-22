//! P1-T6c : HTML nettoyé d'un message, lu seulement par le numéro de SA conversation. Données inventées.

use domain::ConversationNumber;
use sqlx::PgPool;
use store::inbox;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Une conversation et son message reçu (avec HTML ou non) ; rend son numéro et l'id du message.
async fn message(pool: &PgPool, html: Option<&str>) -> TestResult<(ConversationNumber, String)> {
    let (number, id): (i64, String) = sqlx::query_as(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
              v AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since)
                    SELECT id, 'email', 'Écran', 'open', now() FROM c RETURNING id, number, contact_id)
         INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, body_html_clean)
         SELECT v.id, 'inbound', v.contact_id, 'Salam', $1 FROM v RETURNING (SELECT number FROM v), id::text",
    )
    .bind(html)
    .fetch_one(pool)
    .await?;
    Ok((ConversationNumber::new(u64::try_from(number)?)?, id))
}

#[tokio::test]
async fn ac_p1_t6c_message_html_only_from_its_conversation() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let (first, with_html) = message(&pool, Some("<p>Salam</p>")).await?;
    let (second, without_html) = message(&pool, None).await?;
    let mut conn = pool.acquire().await?;
    let found = inbox::message_html(&mut conn, first, &with_html).await?;
    assert_eq!(found.as_deref(), Some("<p>Salam</p>"));
    assert_eq!(inbox::message_html(&mut conn, second, &with_html).await?, None, "autre conversation");
    assert_eq!(inbox::message_html(&mut conn, second, &without_html).await?, None, "sans HTML");
    Ok(())
}
