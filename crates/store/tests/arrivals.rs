//! P2-T12g : nouvelles demandes à annoncer dans le navigateur d'un agent (F-NOTIF-3). Données inventées, domaines `example.*`.

use domain::{AgentId, Timestamp, limits};
use sqlx::PgPool;
use store::arrivals;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const OTHER: &str = "0190a8f0-0000-7000-8000-00000000000b";
const VIEWER: &str = "0190a8f0-0000-7000-8000-00000000000c";
/// 28 décembre 2026, 21 h 00 UTC : 22 h 00 à Paris.
const NOW: &str = "2026-12-28 21:00:00+00";

async fn fixture(pool: &PgPool) -> R<Timestamp> {
    sqlx::raw_sql(
        "INSERT INTO agents (id, email, display_name, role) VALUES
           ('0190a8f0-0000-7000-8000-00000000000a', 'a@example.org', 'Aïcha', 'agent'),
           ('0190a8f0-0000-7000-8000-00000000000b', 'b@example.org', 'Bilal', 'agent'),
           ('0190a8f0-0000-7000-8000-00000000000c', 'c@example.org', 'Celia', 'viewer');
         INSERT INTO contacts (id) VALUES ('0190a8f0-0000-7000-8000-0000000000d1')",
    )
    .execute(pool)
    .await?;
    let micros: i64 = sqlx::query_scalar("SELECT (extract(epoch FROM $1::timestamptz) * 1000000)::bigint")
        .bind(NOW)
        .fetch_one(pool)
        .await?;
    Ok(Timestamp::from_unix_micros(micros)?)
}

/// Demande ouverte il y a `age` secondes, avec son premier message ; `category` : celle de l'email, aucune pour le formulaire.
async fn arrive(pool: &PgPool, age: i64, assignee: Option<&str>, category: Option<&str>) -> R<i64> {
    let (number, message): (i64, String) = sqlx::query_as(
        "WITH c AS (INSERT INTO conversations (contact_id, channel, status, status_since, assignee_id, created_at)
             VALUES ('0190a8f0-0000-7000-8000-0000000000d1', 'email', 'open', now(), $1::uuid, $2::timestamptz - $3 * interval '1 second')
             RETURNING id, number, contact_id),
           m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
             SELECT id, 'inbound', contact_id, 'x' FROM c RETURNING id)
         SELECT c.number, m.id::text FROM c, m",
    )
    .bind(assignee)
    .bind(NOW)
    .bind(age)
    .fetch_one(pool)
    .await?;
    if let Some(category) = category {
        sqlx::query(
            "INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category)
             VALUES ($1::uuid, sha256($1::bytea), sha256($1::bytea), 'x@example.net', '{}', $2)",
        )
        .bind(&message)
        .bind(category)
        .execute(pool)
        .await?;
    }
    Ok(number)
}

async fn told(pool: &PgPool, agent: &str, now: Timestamp) -> R<Vec<i64>> {
    let found = arrivals::recent(pool, AgentId::parse(agent)?, now).await?;
    Ok(found.into_iter().map(|number| i64::try_from(number.get()).unwrap_or(-1)).collect())
}

/// Une nouvelle demande libre ou donnée à l'agent lui est dite, la plus récente d'abord ; pas celle d'un collègue, ni une
/// ancienne, ni un email automatique, ni une demande déjà traitée ou indésirable.
#[tokio::test]
async fn ac_p2_t12_arrivals_are_new_free_or_mine() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let now = fixture(&pool).await?;
    assert_eq!(told(&pool, AGENT, now).await?, Vec::<i64>::new());
    let window = i64::try_from(limits::ARRIVALS_WINDOW.as_secs())?;
    let free = arrive(&pool, 30, None, Some("human")).await?;
    let mine = arrive(&pool, 20, Some(AGENT), None).await?;
    let theirs = arrive(&pool, 10, Some(OTHER), Some("human")).await?;
    let edge = arrive(&pool, window - 1, None, None).await?;
    arrive(&pool, window, None, None).await?;
    for category in ["bulk", "bounce", "auto_reply_header", "auto_reply_subject"] {
        arrive(&pool, 5, None, Some(category)).await?;
    }
    for (status, by) in [("spam", Some("system")), ("resolved", Some("system")), ("pending", None)] {
        let done = arrive(&pool, 5, None, None).await?;
        sqlx::query("UPDATE conversations SET status = $2::conv_status, status_by_kind = $3 WHERE number = $1")
            .bind(done)
            .bind(status)
            .bind(by)
            .execute(&pool)
            .await?;
    }
    assert_eq!(told(&pool, AGENT, now).await?, [mine, free, edge]);
    assert_eq!(told(&pool, OTHER, now).await?, [theirs, free, edge]);
    // Lecture seule : il ne reçoit aucun avis de demande.
    assert_eq!(told(&pool, VIEWER, now).await?, Vec::<i64>::new());
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid").bind(AGENT).execute(&pool).await?;
    assert_eq!(told(&pool, AGENT, now).await?, Vec::<i64>::new());
    Ok(())
}

/// Heures calmes (F-NOTIF-2) : rien n'est dit pendant, à l'heure du fuseau de l'agent ; un fuseau que la base a oublié ne fait
/// rien taire. Celles d'un collègue ne comptent pas.
#[tokio::test]
async fn ac_p2_t12_arrivals_respect_quiet_hours() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let now = fixture(&pool).await?;
    let number = arrive(&pool, 30, None, None).await?;
    // 22 h 00 à Paris.
    for (from, until, zone, quiet) in [
        ("22:00", "07:00", "Europe/Paris", true),
        ("22:01", "07:00", "Europe/Paris", false),
        ("21:00", "22:00", "Europe/Paris", false),
        ("21:00", "22:01", "Europe/Paris", true),
        ("22:00", "07:00", "UTC", false),
        ("22:00", "07:00", "Europe/Oubliee", false),
    ] {
        sqlx::query(
            "UPDATE agents SET quiet_from = $2::time, quiet_until = $3::time, quiet_zone = $4 WHERE id = $1::uuid",
        )
        .bind(AGENT)
        .bind(from)
        .bind(until)
        .bind(zone)
        .execute(&pool)
        .await?;
        let expected = if quiet { vec![] } else { vec![number] };
        assert_eq!(told(&pool, AGENT, now).await?, expected, "{from} {until} {zone}");
        assert_eq!(told(&pool, OTHER, now).await?, [number]);
    }
    Ok(())
}

/// Un afflux reste borné : les plus récentes seulement.
#[tokio::test]
async fn ac_p2_t12_arrivals_are_bounded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let now = fixture(&pool).await?;
    let max = i64::from(limits::ARRIVALS_MAX);
    arrive(&pool, max + 1, None, None).await?;
    let mut recent = Vec::new();
    for age in (1..=max).rev() {
        recent.insert(0, arrive(&pool, age, None, None).await?);
    }
    assert_eq!(told(&pool, AGENT, now).await?, recent);
    Ok(())
}
