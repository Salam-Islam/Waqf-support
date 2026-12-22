//! P1-T2 : emails non traités (`store::inbound::unprocessed`), lus par un admin, sans donnée personnelle.

use domain::AgentId;
use domain::authz::{CanReception, can_reception};
use domain::mailbox::MailFolder;
use domain::role::Role;
use sqlx::PgPool;
use store::inbound::{self, Unprocessed, UnprocessedIssue};

type R<T> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";

/// Les 8 derniers caractères : la tête d'un UUID v7 est l'horodatage, identique pour des emails voisins.
fn tail(id: &str) -> &str {
    &id[id.len() - 8..]
}

async fn admin() -> R<CanReception> {
    Ok(can_reception(&testkit::active_principal(AgentId::parse(AGENT)?, Role::Admin)?)?)
}

async fn mailbox(pool: &PgPool) -> R<String> {
    Ok(sqlx::query_scalar(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('support@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-support') RETURNING id::text",
    )
    .fetch_one(pool)
    .await?)
}

/// Insère un email du registre reçu à `at` (UTC) et renvoie son identifiant. `reject` : rejeté avec ce motif ; sinon stocké.
async fn email(pool: &PgPool, mb: &str, uid: i64, at: &str, folder: &str, reject: Option<&str>) -> R<String> {
    let sha: Option<Vec<u8>> = reject.is_none().then(|| vec![u8::try_from(uid).unwrap_or(0); 32]);
    let status = if reject.is_some() { "rejected" } else { "stored" };
    Ok(sqlx::query_scalar(
        "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, reject_reason, raw_sha256, size_bytes, received_at)
         VALUES ($1::uuid, $2, 1, $3, $4, $5, $6, 2048, $7::timestamptz) RETURNING id::text",
    )
    .bind(mb)
    .bind(folder)
    .bind(uid)
    .bind(status)
    .bind(reject)
    .bind(sha)
    .bind(at)
    .fetch_one(pool)
    .await?)
}

async fn outcome(pool: &PgPool, id: &str, outcome: &str, reason: Option<&str>) -> R<()> {
    // Issue sans message : jamais `ingested` ici (elle exige un message, posé à part dans le test).
    sqlx::query("INSERT INTO inbound_outcomes (inbound_id, outcome, refuse_reason) VALUES ($1::uuid, $2, $3)")
        .bind(id)
        .bind(outcome)
        .bind(reason)
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn ac_p1_t2_unprocessed_lists_only_unprocessed() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let mb = mailbox(&pool).await?;
    let admin = admin().await?;
    let rejected = email(&pool, &mb, 1, "2026-12-01 10:00:00+00", "inbox", Some("too_large")).await?;
    let headers = email(&pool, &mb, 2, "2026-12-01 11:00:00+00", "junk", Some("headers_too_large")).await?;
    let refused = email(&pool, &mb, 3, "2026-12-02 09:30:00+00", "inbox", None).await?;
    outcome(&pool, &refused, "refused", Some("mime_too_deep")).await?;
    let failed = email(&pool, &mb, 4, "2026-12-03 08:05:00+00", "inbox", None).await?;
    outcome(&pool, &failed, "failed", None).await?;
    let duplicate = email(&pool, &mb, 5, "2026-12-04 00:00:00+00", "inbox", None).await?;
    outcome(&pool, &duplicate, "duplicate", None).await?;
    email(&pool, &mb, 6, "2026-12-05 00:00:00+00", "inbox", None).await?; // sans issue
    // En échec puis purgé (effacement, 0027) : n'est plus listé.
    let purged = email(&pool, &mb, 8, "2026-12-07 00:00:00+00", "inbox", None).await?;
    outcome(&pool, &purged, "failed", None).await?;
    sqlx::query("INSERT INTO inbound_purges (inbound_id, reason) VALUES ($1::uuid, 'erasure')")
        .bind(&purged)
        .execute(&pool)
        .await?;
    let ingested = email(&pool, &mb, 7, "2026-12-06 00:00:00+00", "inbox", None).await?;
    sqlx::query("INSERT INTO contacts (display_name) VALUES ('Contact')").execute(&pool).await?;
    sqlx::query(
        "INSERT INTO conversations (contact_id, channel, status, status_since)
         SELECT id, 'email', 'open', now() FROM contacts",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
         SELECT v.id, 'inbound', c.id, 'Salam' FROM conversations v, contacts c",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO inbound_outcomes (inbound_id, outcome, message_id)
         SELECT $1::uuid, 'ingested', id FROM messages",
    )
    .bind(&ingested)
    .execute(&pool)
    .await?;

    let list = inbound::unprocessed(&pool, &admin, 200).await?;
    let got: Vec<(&str, UnprocessedIssue, MailFolder)> =
        list.iter().map(|u| (u.id_tail.as_str(), u.issue, u.folder)).collect();
    assert_eq!(
        got,
        [
            (tail(&failed), UnprocessedIssue::Failed, MailFolder::Inbox),
            (tail(&refused), UnprocessedIssue::MimeTooDeep, MailFolder::Inbox),
            (tail(&headers), UnprocessedIssue::HeadersTooLarge, MailFolder::Junk),
            (tail(&rejected), UnprocessedIssue::TooLarge, MailFolder::Inbox),
        ]
    );
    let first: &Unprocessed = list.first().ok_or("liste vide")?;
    assert_eq!(first.received_at, "2026-12-03 08:05");
    assert_eq!((first.mailbox.as_str(), first.size_bytes), ("support@example.org", 2048));

    // Borne : au plus `limit` lignes, les plus récentes.
    let two = inbound::unprocessed(&pool, &admin, 2).await?;
    assert_eq!(two.iter().map(|u| u.id_tail.as_str()).collect::<Vec<_>>(), [tail(&failed), tail(&refused)]);
    Ok(())
}
