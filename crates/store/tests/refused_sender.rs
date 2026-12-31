//! P2-T40a7 : la surveillance dit bloquée une boîte dont le serveur d'envoi refuse définitivement (5xx) les réponses et les
//! accusés. Ces lignes sont closes au premier refus : rien n'attend en file, seul leur nombre le montre.
use domain::outgoing::Sending;
use domain::timestamp::Timestamp;
use store::send::blocked_by_mailbox;

type R<T> = Result<T, Box<dyn std::error::Error>>;

const T0: i64 = 1_796_205_600_000_000;
const REFUSED: Option<&str> = Some("smtp_permanent:550");

/// Une ligne d'outbox finie : genre, boîte (1 ou 2), destinataire, minute, code (`None` : partie).
type Row<'a> = (&'a str, i64, &'a str, i64, Option<&'a str>);

const fn reply<'a>(to: &'a str, minute: i64) -> Row<'a> {
    ("send_email", 1, to, minute, REFUSED)
}

async fn blocked(rows: &[Row<'_>], change: &str, sending: Sending, minute: i64) -> R<bool> {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::raw_sql(
        "INSERT INTO agents (id, email, display_name, role) VALUES ('0190a8f0-0000-7000-8000-00000000000a', 'a@example.org', 'Aïcha', 'agent');
         INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
           SELECT ('0190a8f0-0000-7000-8000-0000000000b' || n)::uuid, 'b' || n || '@example.org', 'reply.example.org',
                  'imap.example.org', 993, 'smtp.example.org', 587, 'mailbox-b' || n FROM generate_series(1, 2) n;
         INSERT INTO contacts (id) VALUES ('0190a8f0-0000-7000-8000-0000000000d1');
         INSERT INTO conversations (id, contact_id, mailbox_id, channel, status, status_since)
           SELECT ('0190a8f0-0000-7000-8000-0000000000c' || n)::uuid, '0190a8f0-0000-7000-8000-0000000000d1',
                  ('0190a8f0-0000-7000-8000-0000000000b' || n)::uuid, 'email', 'open', now() FROM generate_series(1, 2) n;
         INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery)
           SELECT ('0190a8f0-0000-7000-8000-0000000000e' || n)::uuid, ('0190a8f0-0000-7000-8000-0000000000c' || n)::uuid,
                  'public_reply', '0190a8f0-0000-7000-8000-00000000000a', 'x', 'failed' FROM generate_series(1, 2) n;",
    )
    .execute(&pool)
    .await?;
    for (rank, (kind, mailbox, to, minute, error)) in (0_i64..).zip(rows) {
        sqlx::query(
            "INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, send_error, sent_at, dead_at)
             SELECT $1::outbox_kind, 'essai:' || $2, '{}',
                    CASE WHEN $1 <> 'notify_agent' THEN ('0190a8f0-0000-7000-8000-0000000000e' || $3)::uuid END,
                    CASE WHEN $1 <> 'notify_agent' THEN $4 END, $5,
                    CASE WHEN $5 IS NULL THEN t.at END, CASE WHEN $5 IS NOT NULL THEN t.at END
             FROM (SELECT 'epoch'::timestamptz + $6::bigint * interval '1 microsecond' AS at) t",
        )
        .bind(*kind)
        .bind(rank)
        .bind(*mailbox)
        .bind(*to)
        .bind(*error)
        .bind(T0 + minute * 60_000_000)
        .execute(&pool)
        .await?;
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(change.to_owned())).execute(&pool).await?;
    Ok(blocked_by_mailbox(&pool, sending, Timestamp::from_unix_micros(T0 + minute * 60_000_000)?).await?)
}

/// Trois destinataires refusés de suite, réponses et accusés confondus : la boîte est dite bloquée, pendant un jour. Ni deux
/// adresses, ni la même essayée trois fois, ni des non-remises, ni deux boîtes mêlées ne le prouvent.
#[tokio::test]
async fn ac_p2_t40_refused_sender_is_told_by_the_watch() -> R<()> {
    let three = [reply("a@example.net", 0), reply("b@example.net", 1), reply("c@example.net", 2)];
    let mixed = [three[0], three[1], ("ack_email", 1, "c@example.net", 2, REFUSED)];
    let acks = three.map(|(_, mailbox, to, minute, error)| ("ack_email", mailbox, to, minute, error));
    let same = [three[0], three[1], reply("A@example.net", 2), reply("b@example.net", 3)];
    let boxes = [three[0], three[1], ("send_email", 2, "c@example.net", 2, REFUSED)];
    let bounced = [three[0], three[1], ("send_email", 1, "c@example.net", 2, Some("smtp_permanent"))];
    let off = "UPDATE mailboxes SET enabled = false";
    for (name, rows, change, sending, minute, expected) in [
        ("trois réponses", &three[..], "", Sending::Replies, 3, true),
        ("accusés seuls", &acks, "", Sending::Replies, 3, false),
        ("avec un accusé", &mixed, "", Sending::Replies, 3, true),
        ("deux seulement", &three[..2], "", Sending::Replies, 3, false),
        ("même adresse", &same, "", Sending::Replies, 4, false),
        ("deux boîtes", &boxes, "", Sending::Replies, 3, false),
        ("non-remise", &bounced, "", Sending::Replies, 3, false),
        ("presque un jour", &three, "", Sending::Replies, 1_439, true),
        ("un jour après la première", &three, "", Sending::Replies, 1_440, false),
        ("rien ne part vers les personnes", &three, "", Sending::Off, 3, false),
        ("boîte arrêtée", &three, off, Sending::Replies, 3, false),
    ] {
        assert_eq!(blocked(rows, change, sending, minute).await?, expected, "{name}");
    }
    Ok(())
}

/// Un email parti de la même boîte après les refus prouve qu'elle envoie : ce sont les adresses. Parti avant, ou d'une autre
/// boîte, il ne prouve rien ; une annonce à l'équipe non plus.
#[tokio::test]
async fn ac_p2_t40_a_sent_email_clears_the_refused_sender() -> R<()> {
    for (name, sent, expected) in [
        ("réponse partie", ("send_email", 1, "d@example.net", 3, None), false),
        ("accusé parti", ("ack_email", 1, "d@example.net", 3, None), false),
        ("annonce partie", ("notify_agent", 1, "", 3, None), true),
        ("partie entre deux refus", ("send_email", 1, "d@example.net", 1, None), false),
        ("partie avant", ("send_email", 1, "d@example.net", -1, None), true),
        ("autre boîte", ("send_email", 2, "d@example.net", 3, None), true),
    ] {
        let rows = [reply("a@example.net", 0), reply("b@example.net", 1), reply("c@example.net", 2), sent];
        assert_eq!(blocked(&rows, "", Sending::Replies, 5).await?, expected, "{name}");
    }
    Ok(())
}
