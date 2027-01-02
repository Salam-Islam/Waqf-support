//! P2-T56d et e : les lectures que les tâches de fond répètent toute la journée passent par un index, quelle que soit la
//! taille des tables qu'elles lisent.
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

/// Le plan de `query` une fois le parcours complet et les autres lectures découragés : il ne nomme l'index que si ses
/// conditions couvrent celles de la requête.
async fn plan(conn: &mut sqlx::PgConnection, query: &'static str) -> Result<String, sqlx::Error> {
    let lines: Vec<String> = sqlx::query_scalar(query).fetch_all(conn).await?;
    Ok(lines.join("\n"))
}

/// La lecture de `access_purge`.
const TOKENS: &str = "EXPLAIN SELECT t.token_hash FROM tracking_tokens t, (SELECT 'epoch'::timestamptz + 1 * interval '1 microsecond' AS at) cut
    WHERE t.revoked_at < cut.at
       OR (t.expires_at < cut.at
           AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.conversation_id = t.conversation_id
                             AND m.kind IN ('inbound', 'public_reply') AND m.created_at >= cut.at - 1 * interval '1 second'))
    LIMIT 1000";

#[tokio::test]
async fn ac_p2_t56_background_reads_have_their_index() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL enable_seqscan = off").execute(&mut *tx).await?;
    for (index, query) in [
        ("outbox_notices_sent", "EXPLAIN SELECT min(sent_at) FROM outbox WHERE kind = 'notify_agent'"),
        (
            "outbox_send_errors",
            "EXPLAIN SELECT r.id FROM outbox r WHERE r.kind IN ('send_email', 'ack_email', 'notify_agent')
               AND r.sent_at IS NULL AND r.send_error ~ '^smtp_transient(:5[0-9]{2})?$'
               AND ((r.cancelled_at IS NULL AND r.dead_at IS NULL) OR r.next_attempt_at > now())",
        ),
        (
            "outbox_send_errors",
            "EXPLAIN SELECT o.id FROM outbox o WHERE o.kind = 'send_email' AND o.send_error = 'unknown_result'
               AND o.dead_at IS NOT NULL AND o.sent_at IS NULL AND o.settle_checks < 3",
        ),
        (
            "attachments_copy_pending",
            "EXPLAIN SELECT id FROM attachments WHERE scan = 'pending' AND purged_at IS NULL
               AND sniffed_mime = ANY(ARRAY['image/png', 'application/pdf']) AND expires_at > now()",
        ),
        (
            "conversation_events_replies_sent",
            "EXPLAIN SELECT s.id FROM conversation_events s WHERE s.type = 'PublicReplySent'
               AND s.at >= now() - interval '28 days' AND s.at < now()",
        ),
        (
            "inbound_emails_mailbox_received",
            "EXPLAIN SELECT b.id, i.at FROM mailboxes b
               CROSS JOIN LATERAL (SELECT max(received_at) AS at FROM inbound_emails WHERE mailbox_id = b.id) i",
        ),
        ("conversation_tags_tag", "EXPLAIN SELECT count(*) FROM conversation_tags WHERE tag_id = gen_random_uuid()"),
        ("tracking_tokens_revoked", TOKENS),
        ("tracking_tokens_expires", TOKENS),
        (
            "outbox_held",
            "EXPLAIN SELECT o.id FROM outbox o WHERE o.kind = 'send_email' AND o.held_at > now() - interval '14 days'",
        ),
    ] {
        let read = plan(&mut tx, query).await?;
        assert!(read.contains(index), "{index} : {read}");
    }
    Ok(())
}
