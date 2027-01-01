//! P2-T16 : ce que la base sait des vieux emails de la boîte (`store::mail_archive`). Rôle `app_rw`. Données inventées.

use domain::ids::MailboxId;
use domain::mailbox::{ImapUid, UidValidity};
use store::mail_archive::{mailboxes, settled};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const LIVE: &str = "0190a8f0-0000-7000-8000-0000000000b1";
const OTHER: &str = "0190a8f0-0000-7000-8000-0000000000b2";

/// Réception de la boîte, UIDVALIDITY 7 : 1 traité, 2 doublon, 3 sonde, 4 refusé, 5 en échec, 6 sans issue, 7 rejeté à la
/// relève, 8 en échec puis purgé, 9 copie connue du 1. Aux indésirables, 20 et l'UID 10, copie connue du 1 : le 10 de la
/// réception est un autre email, encore inconnu. L'autre boîte a l'UID 21.
const SEED: &str = "
INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled, send_mode) VALUES
  ('0190a8f0-0000-7000-8000-0000000000b1', 'support@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-support', true, 'live'),
  ('0190a8f0-0000-7000-8000-0000000000b2', 'autre@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-autre', true, 'live'),
  ('0190a8f0-0000-7000-8000-0000000000b3', 'essai@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-essai', true, 'parallel'),
  ('0190a8f0-0000-7000-8000-0000000000b4', 'fermee@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-fermee', false, 'live');
INSERT INTO inbound_emails (id, mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
  SELECT ('0190a8f0-0000-7000-8000-0000000001' || lpad(to_hex(n), 2, '0'))::uuid,
         CASE WHEN n = 21 THEN '0190a8f0-0000-7000-8000-0000000000b2' ELSE '0190a8f0-0000-7000-8000-0000000000b1' END::uuid,
         CASE WHEN n = 20 THEN 'junk' ELSE 'inbox' END, 7, n, 'stored', decode(repeat(lpad(to_hex(n), 2, '0'), 32), 'hex'), 100
  FROM unnest(ARRAY[1, 2, 3, 4, 5, 6, 8, 20, 21]) AS n;
INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, reject_reason, size_bytes)
  VALUES ('0190a8f0-0000-7000-8000-0000000000b1', 'inbox', 7, 7, 'rejected', 'too_large', 99999999);
INSERT INTO contacts (id, display_name) VALUES ('0190a8f0-0000-7000-8000-0000000000c1', 'Nadia');
INSERT INTO conversations (id, contact_id, mailbox_id, channel, status, status_since) VALUES
  ('0190a8f0-0000-7000-8000-0000000000d1', '0190a8f0-0000-7000-8000-0000000000c1', '0190a8f0-0000-7000-8000-0000000000b1', 'email', 'open', now());
INSERT INTO messages (id, conversation_id, kind, author_contact_id, body_text, raw_blob_sha256) VALUES
  ('0190a8f0-0000-7000-8000-0000000002e1', '0190a8f0-0000-7000-8000-0000000000d1', 'inbound', '0190a8f0-0000-7000-8000-0000000000c1', 'Salam', decode(repeat('01', 32), 'hex'));
INSERT INTO inbound_outcomes (inbound_id, outcome, refuse_reason, message_id, sender_sha256) VALUES
  ('0190a8f0-0000-7000-8000-000000000101', 'ingested', NULL, '0190a8f0-0000-7000-8000-0000000002e1', NULL),
  ('0190a8f0-0000-7000-8000-000000000102', 'duplicate', NULL, NULL, sha256('a')),
  ('0190a8f0-0000-7000-8000-000000000103', 'canary', NULL, NULL, NULL),
  ('0190a8f0-0000-7000-8000-000000000104', 'refused', 'too_many_parts', NULL, NULL),
  ('0190a8f0-0000-7000-8000-000000000105', 'failed', NULL, NULL, NULL),
  ('0190a8f0-0000-7000-8000-000000000108', 'failed', NULL, NULL, NULL),
  ('0190a8f0-0000-7000-8000-000000000114', 'duplicate', NULL, NULL, sha256('a')),
  ('0190a8f0-0000-7000-8000-000000000115', 'duplicate', NULL, NULL, sha256('a'));
INSERT INTO inbound_purges (inbound_id, reason) VALUES ('0190a8f0-0000-7000-8000-000000000108', 'erasure');
INSERT INTO inbound_copies (mailbox_id, folder, uid_validity, uid, inbound_id) VALUES
  ('0190a8f0-0000-7000-8000-0000000000b1', 'inbox', 7, 9, '0190a8f0-0000-7000-8000-000000000101'),
  ('0190a8f0-0000-7000-8000-0000000000b1', 'junk', 7, 10, '0190a8f0-0000-7000-8000-000000000101');
";

fn numbers(uids: Vec<ImapUid>) -> Vec<u32> {
    uids.into_iter().map(ImapUid::get).collect()
}

/// Seul un email de cette réception que l'application a fini de traiter peut être rangé : ce qui attend, a échoué ou a
/// été refusé reste sous les yeux d'une personne.
#[tokio::test]
async fn ac_p2_t16_only_settled_emails_can_move() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::raw_sql(SEED).execute(&pool).await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let uids: Vec<ImapUid> = (1..=30).rev().filter_map(ImapUid::new).collect();
    let seven = UidValidity::new(7).ok_or("nulle")?;
    let live = MailboxId::parse(LIVE)?;
    assert_eq!(numbers(settled(&mut *conn, live, seven, &uids).await?), [1, 2, 3, 8, 9]);
    assert_eq!(numbers(settled(&mut *conn, MailboxId::parse(OTHER)?, seven, &uids).await?), [21]);
    // Dossier renuméroté : les anciens UID ne désignent plus les mêmes emails.
    let eight = UidValidity::new(8).ok_or("nulle")?;
    assert_eq!(numbers(settled(&mut *conn, live, eight, &uids).await?), [0; 0]);
    assert_eq!(numbers(settled(&mut *conn, live, seven, uids.get(28..).ok_or("court")?).await?), [1, 2]);
    Ok(())
}

/// Une boîte en marche parallèle sert encore à l'ancien outil : rien n'y bouge. Une boîte désactivée non plus.
#[tokio::test]
async fn ac_p2_t16_parallel_mailbox_left_alone() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::raw_sql(SEED).execute(&pool).await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    assert_eq!(mailboxes(&mut *conn).await?, [MailboxId::parse(LIVE)?, MailboxId::parse(OTHER)?]);
    Ok(())
}
