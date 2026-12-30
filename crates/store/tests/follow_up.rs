//! P1-T17b, P1-T22o : la suite d'une demande déjà ouverte par le même expéditeur (`store::ingest::open_follow_up`). Données
//! inventées, domaines `example.*`.

use domain::{ConversationId, EmailAddress};
use sqlx::PgPool;
use store::ingest::{open_follow_up, spoken_before};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const FIRST: &str = "0190a8f0-0000-7000-8000-0000000000c1";
const OLDER: &str = "0190a8f0-0000-7000-8000-0000000000c2";
const NEWER: &str = "0190a8f0-0000-7000-8000-0000000000c3";
const COLLEAGUE: &str = "0190a8f0-0000-7000-8000-0000000000c4";

async fn found(pool: &PgPool, previous: &str, sender: &str) -> TestResult<Option<String>> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let found = open_follow_up(&mut conn, ConversationId::parse(previous)?, &EmailAddress::parse(sender)?).await;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(found?.map(|id| id.to_string()))
}

/// Seule compte une suite de cette demande-là, ouverte par cet expéditeur, où un message entre encore ; la plus récente.
#[tokio::test]
async fn ac_p1_t17_open_follow_up_of_the_same_sender_only() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::raw_sql(
        "INSERT INTO contacts (id) VALUES ('0190a8f0-0000-7000-8000-0000000000d1'), ('0190a8f0-0000-7000-8000-0000000000d2');
         INSERT INTO contact_emails (email, contact_id)
           VALUES ('nadia@example.net', '0190a8f0-0000-7000-8000-0000000000d1'),
                  ('collegue@example.net', '0190a8f0-0000-7000-8000-0000000000d2');
         INSERT INTO conversations (id, contact_id, channel, status, status_since, previous_conversation_id, created_at)
           VALUES ('0190a8f0-0000-7000-8000-0000000000c1', '0190a8f0-0000-7000-8000-0000000000d1', 'email', 'closed', now(), NULL, now()),
                  ('0190a8f0-0000-7000-8000-0000000000c2', '0190a8f0-0000-7000-8000-0000000000d1', 'email', 'pending', now(),
                   '0190a8f0-0000-7000-8000-0000000000c1', now() + interval '1 hour'),
                  ('0190a8f0-0000-7000-8000-0000000000c3', '0190a8f0-0000-7000-8000-0000000000d1', 'email', 'open', now(),
                   '0190a8f0-0000-7000-8000-0000000000c1', now() + interval '2 hours'),
                  ('0190a8f0-0000-7000-8000-0000000000c4', '0190a8f0-0000-7000-8000-0000000000d2', 'email', 'open', now(),
                   '0190a8f0-0000-7000-8000-0000000000c1', now() + interval '3 hours')",
    )
    .execute(&pool)
    .await?;
    let nadia = "Nadia@Example.net";
    assert_eq!(found(&pool, FIRST, nadia).await?.as_deref(), Some(NEWER), "la plus récente, casse ignorée");
    assert_eq!(found(&pool, FIRST, "collegue@example.net").await?.as_deref(), Some(COLLEAGUE));
    assert_eq!(found(&pool, FIRST, "autre@example.net").await?, None);
    assert_eq!(found(&pool, OLDER, nadia).await?, None, "la suite d'une autre demande");
    let set = "UPDATE conversations SET status = $2::conv_status, status_by_kind = $3 WHERE id = $1::uuid";
    sqlx::query(set).bind(NEWER).bind("spam").bind("system").execute(&pool).await?;
    assert_eq!(found(&pool, FIRST, nadia).await?.as_deref(), Some(OLDER), "une suite en spam ne compte pas");
    sqlx::query(set).bind(OLDER).bind("resolved").bind("system").execute(&pool).await?;
    assert_eq!(found(&pool, FIRST, nadia).await?.as_deref(), Some(OLDER), "une suite résolue se rouvre");
    sqlx::query(set).bind(OLDER).bind("closed").bind(None::<&str>).execute(&pool).await?;
    assert_eq!(found(&pool, FIRST, nadia).await?, None, "une suite fermée ne compte pas");
    Ok(())
}

/// La langue d'une demande fermée ne passe à sa suite que pour le même contact ; inconnue, elle le reste.
#[tokio::test]
async fn ac_p1_t22_language_of_the_closed_request_for_its_contact_only() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let [contact, other] = ["0190a8f0-0000-7000-8000-0000000000d1", "0190a8f0-0000-7000-8000-0000000000d2"];
    sqlx::raw_sql(
        "INSERT INTO contacts (id) VALUES ('0190a8f0-0000-7000-8000-0000000000d1'), ('0190a8f0-0000-7000-8000-0000000000d2');
         INSERT INTO conversations (id, contact_id, channel, status, status_since, language)
           VALUES ('0190a8f0-0000-7000-8000-0000000000c1', '0190a8f0-0000-7000-8000-0000000000d1', 'email', 'closed', now(), 'ar'),
                  ('0190a8f0-0000-7000-8000-0000000000c2', '0190a8f0-0000-7000-8000-0000000000d1', 'email', 'closed', now(), NULL)",
    )
    .execute(&pool)
    .await?;
    let mut conn = pool.acquire().await?;
    let spoken = spoken_before(&mut conn, ConversationId::parse(FIRST)?, contact).await?;
    assert_eq!(spoken.map(|l| l.to_string()).as_deref(), Some("ar"));
    assert_eq!(spoken_before(&mut conn, ConversationId::parse(FIRST)?, other).await?, None, "un tiers");
    assert_eq!(spoken_before(&mut conn, ConversationId::parse(OLDER)?, contact).await?, None, "langue inconnue");
    Ok(())
}
