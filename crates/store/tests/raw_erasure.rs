//! Audit du 9 déc. 2026 (G7) : effacement des traces email d'un contact (migration 0027). Tout brut qui peut le concerner
//! se retrouve (conversations du contact, messages qu'il a écrits ailleurs, emails non rattachés à son adresse), est marqué
//! purgé dans `inbound_purges`, et ses adresses de destinataire sont remplacées. La procédure est hors de `app_rw`.

mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role};
use domain::ids::MailboxId;
use sqlx::{PgConnection, PgPool};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const MAILBOX: &str = "0190a8f0-0000-7000-8000-0000000000b1";
const NADIA: &str = "0190a8f0-0000-7000-8000-0000000000c1";

/// Nadia (deux adresses, dont une non vérifiée sur la fiche) et Karim, chacun sa conversation.
/// Bruts : 01 reçu de Nadia ; 02 refusé, de Nadia ; 03 doublon, de Nadia (casse différente) ; 04 refusé, de Karim ;
/// 05 en attente ; 06 en attente puis purgé ; 07 écrit par Karim dans la conversation de Nadia ; 08 écrit par Nadia
/// dans la conversation de Karim ; 09 refusé, de l'adresse non vérifiée de Nadia ; 0a refusé, expéditeur illisible.
const SEED: &str = "
INSERT INTO agents (id, email, display_name, role) VALUES ('0190a8f0-0000-7000-8000-0000000000a1', 'agent@example.org', 'Agent', 'agent');
INSERT INTO contacts (id, display_name, unverified_email) VALUES
  ('0190a8f0-0000-7000-8000-0000000000c1', 'Nadia', 'nadia.pro@example.org'),
  ('0190a8f0-0000-7000-8000-0000000000c2', 'Karim', NULL);
INSERT INTO contact_emails (email, contact_id) VALUES ('Nadia@Example.net', '0190a8f0-0000-7000-8000-0000000000c1'),
  ('karim@example.net', '0190a8f0-0000-7000-8000-0000000000c2');
INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
  VALUES ('0190a8f0-0000-7000-8000-0000000000b1', 'support@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-support');
INSERT INTO conversations (id, contact_id, mailbox_id, channel, status, status_since) VALUES
  ('0190a8f0-0000-7000-8000-0000000000d1', '0190a8f0-0000-7000-8000-0000000000c1', '0190a8f0-0000-7000-8000-0000000000b1', 'email', 'open', now()),
  ('0190a8f0-0000-7000-8000-0000000000d2', '0190a8f0-0000-7000-8000-0000000000c2', '0190a8f0-0000-7000-8000-0000000000b1', 'email', 'open', now());
INSERT INTO inbound_emails (id, mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
  SELECT ('0190a8f0-0000-7000-8000-0000000001' || lpad(to_hex(n), 2, '0'))::uuid, '0190a8f0-0000-7000-8000-0000000000b1',
         'inbox', 1, n, 'stored', decode(repeat(lpad(to_hex(n), 2, '0'), 32), 'hex'), 100
  FROM generate_series(1, 10) AS n;
INSERT INTO messages (id, conversation_id, kind, author_contact_id, body_text, raw_blob_sha256) VALUES
  ('0190a8f0-0000-7000-8000-0000000002e1', '0190a8f0-0000-7000-8000-0000000000d1', 'inbound', '0190a8f0-0000-7000-8000-0000000000c1', 'Salam', decode(repeat('01', 32), 'hex')),
  ('0190a8f0-0000-7000-8000-0000000002e7', '0190a8f0-0000-7000-8000-0000000000d1', 'inbound', '0190a8f0-0000-7000-8000-0000000000c2', 'Moi aussi', decode(repeat('07', 32), 'hex')),
  ('0190a8f0-0000-7000-8000-0000000002e8', '0190a8f0-0000-7000-8000-0000000000d2', 'inbound', '0190a8f0-0000-7000-8000-0000000000c1', 'Pour Karim', decode(repeat('08', 32), 'hex'));
INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery) VALUES
  ('0190a8f0-0000-7000-8000-0000000002f1', '0190a8f0-0000-7000-8000-0000000000d1', 'public_reply', '0190a8f0-0000-7000-8000-0000000000a1', 'Réponse', 'sent'),
  ('0190a8f0-0000-7000-8000-0000000002f2', '0190a8f0-0000-7000-8000-0000000000d2', 'public_reply', '0190a8f0-0000-7000-8000-0000000000a1', 'Réponse', 'sent');
INSERT INTO inbound_outcomes (inbound_id, outcome, refuse_reason, message_id, sender_sha256) VALUES
  ('0190a8f0-0000-7000-8000-000000000101', 'ingested', NULL, '0190a8f0-0000-7000-8000-0000000002e1', NULL),
  ('0190a8f0-0000-7000-8000-000000000102', 'refused', 'too_many_parts', NULL, sha256(convert_to('nadia@example.net', 'UTF8'))),
  ('0190a8f0-0000-7000-8000-000000000103', 'duplicate', NULL, NULL, sha256(convert_to(lower('NADIA@example.NET'), 'UTF8'))),
  ('0190a8f0-0000-7000-8000-000000000104', 'refused', 'too_many_parts', NULL, sha256(convert_to('karim@example.net', 'UTF8'))),
  ('0190a8f0-0000-7000-8000-000000000107', 'ingested', NULL, '0190a8f0-0000-7000-8000-0000000002e7', NULL),
  ('0190a8f0-0000-7000-8000-000000000108', 'ingested', NULL, '0190a8f0-0000-7000-8000-0000000002e8', NULL),
  ('0190a8f0-0000-7000-8000-000000000109', 'refused', 'mime_too_deep', NULL, sha256(convert_to('nadia.pro@example.org', 'UTF8'))),
  ('0190a8f0-0000-7000-8000-00000000010a', 'refused', 'unparsable', NULL, NULL);
INSERT INTO outbox (id, kind, idempotency_key, payload, message_id, recipient, sent_at) VALUES
  ('0190a8f0-0000-7000-8000-0000000003a1', 'send_email', 'send_email:f1', '{\"message_id\": \"0190a8f0-0000-7000-8000-0000000002f1\"}', '0190a8f0-0000-7000-8000-0000000002f1', 'nadia@example.net', now()),
  ('0190a8f0-0000-7000-8000-0000000003a2', 'send_email', 'send_email:f2', '{\"message_id\": \"0190a8f0-0000-7000-8000-0000000002f2\"}', '0190a8f0-0000-7000-8000-0000000002f2', 'karim@example.net', now());
INSERT INTO outbound_emails (outbox_id, message_id, recipient, raw_sha256, size_bytes, attempt, handed_at) VALUES
  ('0190a8f0-0000-7000-8000-0000000003a1', '0190a8f0-0000-7000-8000-0000000002f1', 'nadia@example.net', decode(repeat('aa', 32), 'hex'), 10, 1, now()),
  ('0190a8f0-0000-7000-8000-0000000003a2', '0190a8f0-0000-7000-8000-0000000002f2', 'karim@example.net', decode(repeat('bb', 32), 'hex'), 10, 1, now());
";

async fn seed(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(SEED).execute(pool).await?;
    Ok(())
}

/// Les bruts en attente (05, 06) reçoivent une issue sans expéditeur : plus rien n'attend son traitement.
async fn drain(pool: &PgPool) -> TestResult {
    sqlx::query(
        "INSERT INTO inbound_outcomes (inbound_id, outcome) VALUES ('0190a8f0-0000-7000-8000-000000000105', 'failed'),
           ('0190a8f0-0000-7000-8000-000000000106', 'failed')",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Lance l'effacement sous le rôle `migrator` (celui de l'exploitation) : empreintes des bruts à supprimer, en hexa.
async fn erase(conn: &mut PgConnection, contact: &str) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query("SET ROLE migrator").execute(&mut *conn).await?;
    let hashes = sqlx::query_scalar("SELECT encode(h, 'hex') FROM erase_mail_traces($1::uuid) AS h ORDER BY 1")
        .bind(contact)
        .fetch_all(&mut *conn)
        .await;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    hashes
}

const OBJECT_IN_USE: &str = "55006";

fn raw(byte: &str) -> String {
    byte.repeat(32)
}

#[tokio::test]
async fn ac_p1_t2_erasure_finds_every_raw_of_contact() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    drain(&pool).await?;
    let mut conn = pool.acquire().await?;
    // Reçu, refusé, doublon, écrit par un tiers dans sa conversation, écrit par elle ailleurs, adresse non vérifiée.
    assert_eq!(erase(&mut conn, NADIA).await?, ["01", "02", "03", "07", "08", "09"].map(raw));
    let purged: Vec<(String, String)> =
        sqlx::query_as("SELECT right(inbound_id::text, 2), reason FROM inbound_purges ORDER BY 1")
            .fetch_all(&pool)
            .await?;
    let wanted = ["01", "02", "03", "07", "08", "09"].map(|n| (n.to_owned(), "erasure".to_owned()));
    assert_eq!(purged, wanted);
    // Adresses de destinataire remplacées pour elle seule ; la charge utile vidée.
    let outbox: Vec<(String, String)> =
        sqlx::query_as("SELECT recipient, payload::text FROM outbox ORDER BY id").fetch_all(&pool).await?;
    assert_eq!(outbox.first().map(|o| (o.0.as_str(), o.1.as_str())), Some(("erased@invalid", "{}")));
    assert_eq!(outbox.get(1).map(|o| o.0.as_str()), Some("karim@example.net"));
    let outbound: Vec<String> =
        sqlx::query_scalar("SELECT recipient FROM outbound_emails ORDER BY outbox_id").fetch_all(&pool).await?;
    assert_eq!(outbound, ["erased@invalid", "karim@example.net"]);
    // Rejouée : rien de plus.
    assert!(erase(&mut conn, NADIA).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn ac_p1_t2_erasure_refused_while_reply_queued() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::raw_sql(
        "INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery) VALUES
           ('0190a8f0-0000-7000-8000-0000000002f3', '0190a8f0-0000-7000-8000-0000000000d1', 'public_reply',
            '0190a8f0-0000-7000-8000-0000000000a1', 'En file', 'queued');
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient) VALUES ('send_email', 'send_email:f3',
           '{}', '0190a8f0-0000-7000-8000-0000000002f3', 'nadia@example.net')",
    )
    .execute(&pool)
    .await?;
    // Les bruts en attente (05, 06) ont leur issue : seul le refus pour la réponse en file reste à voir.
    drain(&pool).await?;
    let mut conn = pool.acquire().await?;
    assert_eq!(
        refusal(&mut conn).await?,
        Some(OBJECT_IN_USE.to_owned()),
        "une réponse en file se termine ou s'annule d'abord"
    );
    sqlx::query("UPDATE outbox SET cancelled_at = now() WHERE idempotency_key = 'send_email:f3'")
        .execute(&pool)
        .await?;
    assert_eq!(erase(&mut conn, NADIA).await?.len(), 6, "possible une fois la réponse annulée");
    Ok(())
}

/// Un brut stocké sans issue : son expéditeur n'est pas encore connu, il échapperait à l'effacement.
#[tokio::test]
async fn ac_p1_t2_erasure_refused_while_raw_pending() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let mut conn = pool.acquire().await?;
    assert_eq!(refusal(&mut conn).await?, Some(OBJECT_IN_USE.to_owned()));
    let unchanged: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM inbound_purges) + (SELECT count(*) FROM outbox WHERE recipient = 'erased@invalid')",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(unchanged, 0, "refus sans aucun changement");
    Ok(())
}

/// SQLSTATE du refus de `erase_mail_traces` pour Nadia.
async fn refusal(conn: &mut PgConnection) -> Result<Option<String>, sqlx::Error> {
    match erase(conn, NADIA).await {
        Ok(_) => Ok(None),
        Err(sqlx::Error::Database(e)) => Ok(e.code().map(|c| c.into_owned())),
        Err(e) => Err(e),
    }
}

#[tokio::test]
async fn ac_p1_t2_erasure_rights() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    drain(&pool).await?;
    let mut conn = pool.acquire().await?;
    let denied = Some(INSUFFICIENT_PRIVILEGE.to_string());
    let frozen = Some("23000".to_string());
    for (sql, expected) in [
        (
            "INSERT INTO inbound_purges (inbound_id, reason) VALUES ('0190a8f0-0000-7000-8000-000000000105', 'erasure')",
            denied.clone(),
        ),
        ("SELECT * FROM erase_mail_traces('0190a8f0-0000-7000-8000-0000000000c1')", denied.clone()),
        ("SELECT count(*) FROM inbound_purges", None),
        // L'application ne remplace pas une adresse figée, même par la valeur d'effacement.
        ("UPDATE outbox SET recipient = 'erased@invalid' WHERE recipient IS NOT NULL", frozen),
    ] {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, expected, "app_rw : {sql}");
    }
    erase(&mut conn, NADIA).await?;
    let unknown =
        "INSERT INTO inbound_purges (inbound_id, reason) VALUES ('0190a8f0-0000-7000-8000-000000000105', 'oubli')";
    assert_eq!(as_role(&mut conn, "migrator", unknown).await?, Some(CHECK_VIOLATION.to_string()), "raisons fermées");
    for (sql, expected) in [
        ("UPDATE inbound_purges SET reason = 'retention'", denied.clone()),
        ("DELETE FROM inbound_purges", denied.clone()),
    ] {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, expected, "app_rw : {sql}");
    }
    // Le déclencheur laisse `migrator` seul écrire la valeur d'effacement : aucune fonction `SECURITY DEFINER` à lui ne
    // doit exister, sinon l'application pourrait l'appeler et écrire sous son nom.
    let definer: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_proc WHERE prosecdef AND proowner = (SELECT oid FROM pg_roles WHERE rolname = 'migrator')",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(definer, 0, "fonction SECURITY DEFINER de migrator");
    for (sql, expected) in [
        ("SELECT sender_sha256 FROM inbound_outcomes", denied),
        ("SELECT inbound_id, reason, purged_at FROM inbound_purges", None),
    ] {
        assert_eq!(as_role(&mut conn, "app_ro", sql).await?, expected, "app_ro : {sql}");
    }
    Ok(())
}

/// Un brut purgé avant d'avoir été traité n'est plus proposé au traitement (son fichier n'existe plus).
#[tokio::test]
async fn ac_p1_t2_purged_raw_not_pending() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::query(
        "INSERT INTO inbound_purges (inbound_id, reason) VALUES ('0190a8f0-0000-7000-8000-000000000106', 'retention')",
    )
    .execute(&pool)
    .await?;
    let mut conn = pool.acquire().await?;
    let pending = store::ingest::pending(&mut conn, &[MailboxId::parse(MAILBOX)?], 100).await?;
    let ids: Vec<&str> = pending.iter().map(|p| p.id()).collect();
    assert_eq!(ids, ["0190a8f0-0000-7000-8000-000000000105"]);
    Ok(())
}
