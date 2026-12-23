//! Audit du 22 déc. 2026 (B9) : `requeue_lost` rend le nombre exact d'emails remis en file, dans la limite demandée.
//! Données inventées.

use domain::Timestamp;
use store::ingest::requeue_lost;

#[tokio::test]
async fn ac_p1_t5_requeue_lost_counts_what_it_puts_back() -> Result<(), Box<dyn std::error::Error>> {
    let (pool, _db) = testkit::db::fresh().await?;
    for sql in [
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('support@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-support')",
        "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes, received_at)
         SELECT b.id, 'inbox', 1, n, 'stored', sha256(n::text::bytea), 100, 'epoch'::timestamptz + n * interval '1 second'
           FROM mailboxes b, generate_series(1, 4) n",
        "DELETE FROM inbound_queue",
    ] {
        sqlx::query(sql).execute(&pool).await?;
    }
    // Le 4e est à la limite de temps, donc laissé.
    let before = Timestamp::from_unix_micros(4_000_000)?;
    assert_eq!(requeue_lost(&pool, before, 2).await?, 2);
    assert_eq!(requeue_lost(&pool, before, 2).await?, 1);
    assert_eq!(requeue_lost(&pool, before, 2).await?, 0);
    Ok(())
}
