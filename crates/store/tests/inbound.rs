//! P1-T2 : registre de réception `inbound_emails` (migration 0013), `store::inbound` et `store::mailboxes`.

mod common;

use std::time::Duration;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role, sqlstate};
use domain::ids::MailboxId;
use domain::mailbox::{ImapUid, MailCursor, MailFolder, RejectReason, UidValidity};
use domain::ports::RawSha256;
use sqlx::PgPool;
use store::inbound::{self, InboundError, Outcome, Recorded};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const UNIQUE_VIOLATION: &str = "23505";

/// Une ligne à inscrire : dossier, UIDVALIDITY, UID, statut, motif, empreinte, taille, puis le SQLSTATE attendu.
type Case = (&'static str, i64, i64, &'static str, Option<&'static str>, Option<Vec<u8>>, i64, Option<String>);

/// La boîte relevée par les tests.
async fn mailbox(pool: &PgPool) -> Result<MailboxId, Box<dyn std::error::Error>> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
         VALUES ('support@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-support') RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    Ok(MailboxId::parse(&id)?)
}

fn validity(n: u32) -> Result<UidValidity, &'static str> {
    UidValidity::new(n).ok_or("UIDVALIDITY nulle")
}

fn cursor(validity_: u32, last_uid: u32) -> Result<Option<MailCursor>, &'static str> {
    Ok(Some(MailCursor { uid_validity: validity(validity_)?, last_uid }))
}

/// Email stocké d'UID `uid`, dont le contenu (fictif) a pour empreinte `[seed; 32]`.
fn stored(uid: u32, seed: u8) -> Result<Recorded, &'static str> {
    Ok(Recorded {
        uid: ImapUid::new(uid).ok_or("UID nul")?,
        size: 100,
        outcome: Outcome::Stored(RawSha256::from_bytes([seed; 32])),
    })
}

/// Enregistre un lot dans sa propre transaction, validée.
async fn record(
    pool: &PgPool,
    id: MailboxId,
    folder: MailFolder,
    v: u32,
    records: &[Recorded],
) -> Result<u64, Box<dyn std::error::Error>> {
    let mut tx = pool.begin().await?;
    let inserted = inbound::record_batch(&mut tx, id, folder, validity(v)?, records).await?;
    tx.commit().await?;
    Ok(inserted)
}

async fn count(pool: &PgPool) -> sqlx::Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM inbound_emails").fetch_one(pool).await
}

#[tokio::test]
async fn ac_p1_t2_inbound_schema_checks() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool).await?;
    let insert = "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, reject_reason, raw_sha256, size_bytes)
                  VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, $8)";
    let sha = vec![1u8; 32];
    let check = Some(CHECK_VIOLATION.to_string());
    let cases: Vec<Case> = vec![
        ("inbox", 1, 1, "stored", None, Some(sha.clone()), 0, None),
        ("junk", 4_294_967_295, 4_294_967_295, "rejected", Some("too_large"), None, 30, None),
        ("junk", 7, 2, "rejected", Some("headers_too_large"), None, 30, None),
        ("spam", 7, 3, "stored", None, Some(vec![2; 32]), 1, check.clone()),
        ("inbox", 0, 4, "stored", None, Some(vec![3; 32]), 1, check.clone()),
        ("inbox", 7, 0, "stored", None, Some(vec![4; 32]), 1, check.clone()),
        ("inbox", 7, 4_294_967_296, "stored", None, Some(vec![5; 32]), 1, check.clone()),
        ("inbox", 7, 5, "stored", None, None, 1, check.clone()),
        ("inbox", 7, 6, "stored", None, Some(vec![6; 31]), 1, check.clone()),
        ("inbox", 7, 7, "stored", Some("too_large"), Some(vec![7; 32]), 1, check.clone()),
        ("inbox", 7, 8, "rejected", None, None, 1, check.clone()),
        ("inbox", 7, 9, "rejected", Some("too_large"), Some(vec![8; 32]), 1, check.clone()),
        ("inbox", 7, 10, "rejected", Some("virus"), None, 1, check.clone()),
        ("inbox", 7, 11, "parsed", None, Some(vec![9; 32]), 1, check.clone()),
        ("inbox", 7, 12, "stored", None, Some(vec![10; 32]), -1, check.clone()),
        // Même contenu, ou même email IMAP : une seule ligne.
        ("inbox", 7, 13, "stored", None, Some(sha.clone()), 0, Some(UNIQUE_VIOLATION.to_string())),
        ("inbox", 1, 1, "stored", None, Some(vec![11; 32]), 0, Some(UNIQUE_VIOLATION.to_string())),
    ];
    for (n, (folder, v, uid, status, reason, raw_sha256, size, expected)) in cases.into_iter().enumerate() {
        let result = sqlx::query(insert)
            .bind(id.to_string())
            .bind(folder)
            .bind(v)
            .bind(uid)
            .bind(status)
            .bind(reason)
            .bind(raw_sha256)
            .bind(size)
            .execute(&pool)
            .await;
        assert_eq!(sqlstate(result)?, expected, "cas {n}");
    }
    Ok(())
}

/// Le registre ne contient aucune donnée personnelle : liste blanche des colonnes et de leurs types.
#[tokio::test]
async fn ac_p1_t2_inbound_has_no_personal_data() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let columns: Vec<(String, String)> = sqlx::query_as(
        "SELECT column_name::text, data_type::text FROM information_schema.columns
         WHERE table_schema = 'public' AND table_name = 'inbound_emails' ORDER BY ordinal_position",
    )
    .fetch_all(&pool)
    .await?;
    let expected = [
        ("id", "uuid"),
        ("mailbox_id", "uuid"),
        ("folder", "text"),
        ("uid_validity", "bigint"),
        ("uid", "bigint"),
        ("status", "text"),
        ("reject_reason", "text"),
        ("raw_sha256", "bytea"),
        ("size_bytes", "bigint"),
        ("received_at", "timestamp with time zone"),
    ];
    let expected: Vec<(String, String)> = expected.iter().map(|(c, t)| ((*c).to_string(), (*t).to_string())).collect();
    assert_eq!(columns, expected);
    Ok(())
}

/// `app_rw` inscrit et lit, sans rien modifier ni supprimer ; `app_ro` ne voit ni l'empreinte ni l'UID.
#[tokio::test]
async fn ac_p1_t2_inbound_app_rw_privileges() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    mailbox(&pool).await?;
    let mut conn = pool.acquire().await?;
    let insert = "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
                  SELECT id, 'inbox', 7, 1, 'stored', decode(repeat('ab', 32), 'hex'), 10 FROM mailboxes";
    for (role, sql) in [
        ("app_rw", insert),
        ("app_rw", "SELECT * FROM inbound_emails"),
        ("app_ro", "SELECT mailbox_id, folder, status, reject_reason, size_bytes, received_at FROM inbound_emails"),
    ] {
        assert_eq!(as_role(&mut conn, role, sql).await?, None, "{role} : {sql}");
    }
    let denied = Some(INSUFFICIENT_PRIVILEGE.to_string());
    for (role, sql) in [
        ("app_rw", "UPDATE inbound_emails SET status = 'stored'"),
        ("app_rw", "DELETE FROM inbound_emails"),
        (
            "app_rw",
            "INSERT INTO inbound_emails (id, mailbox_id, folder, uid_validity, uid, status, reject_reason, size_bytes)
             SELECT uuidv7(), id, 'inbox', 7, 2, 'rejected', 'too_large', 10 FROM mailboxes",
        ),
        ("app_ro", "SELECT raw_sha256 FROM inbound_emails"),
        ("app_ro", "SELECT uid FROM inbound_emails"),
    ] {
        assert_eq!(as_role(&mut conn, role, sql).await?, denied, "{role} : {sql}");
    }
    Ok(())
}

/// Panne avant le COMMIT (transaction abandonnée) : ni ligne, ni curseur.
#[tokio::test]
async fn ac_p1_t2_record_batch_atomic() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool).await?;
    {
        let mut tx = pool.begin().await?;
        let records = [stored(1, 1)?, stored(2, 2)?];
        assert_eq!(inbound::record_batch(&mut tx, id, MailFolder::Inbox, validity(7)?, &records).await?, 2);
    }
    assert_eq!(count(&pool).await?, 0);
    assert_eq!(inbound::cursor(&pool, id, MailFolder::Inbox).await?, None);
    // Boîte inconnue : refus typé, rien d'écrit.
    let ghost = MailboxId::parse("01890000-0000-7000-8000-000000000000")?;
    let mut tx = pool.begin().await?;
    let result = inbound::record_batch(&mut tx, ghost, MailFolder::Inbox, validity(7)?, &[stored(1, 1)?]).await;
    assert!(matches!(result, Err(InboundError::MailboxMissing)), "{result:?}");
    Ok(())
}

/// Un même contenu (relu, ou reçu dans deux dossiers) n'est inscrit qu'une fois ; les rejetés sont inscrits aussi.
#[tokio::test]
async fn ac_p1_t2_same_raw_recorded_once() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool).await?;
    let rejected = Recorded {
        uid: ImapUid::new(3).ok_or("UID nul")?,
        size: 30 * 1024 * 1024,
        outcome: Outcome::Rejected(RejectReason::TooLarge),
    };
    let batch = [stored(1, 1)?, stored(2, 2)?, rejected];
    assert_eq!(record(&pool, id, MailFolder::Inbox, 7, &batch).await?, 3);
    assert_eq!(record(&pool, id, MailFolder::Inbox, 7, &batch).await?, 0);
    assert_eq!(record(&pool, id, MailFolder::Junk, 9, &[stored(1, 1)?]).await?, 0);
    assert_eq!(count(&pool).await?, 3);
    let reason: Option<String> =
        sqlx::query_scalar("SELECT reject_reason FROM inbound_emails WHERE uid = 3").fetch_one(&pool).await?;
    assert_eq!(reason.as_deref(), Some("too_large"));
    Ok(())
}

#[tokio::test]
async fn ac_p1_t2_uid_validity_change_resets_cursor() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool).await?;
    record(&pool, id, MailFolder::Inbox, 7, &[stored(1, 1)?, stored(3, 3)?]).await?;
    assert_eq!(inbound::cursor(&pool, id, MailFolder::Inbox).await?, cursor(7, 3)?);
    // Renumérotation : le curseur repart sous la nouvelle UIDVALIDITY, même avec des UID plus petits.
    record(&pool, id, MailFolder::Inbox, 8, &[stored(1, 1)?, stored(2, 4)?]).await?;
    assert_eq!(inbound::cursor(&pool, id, MailFolder::Inbox).await?, cursor(8, 2)?);
    // Chaque dossier a son curseur ; un lot vide ne change rien.
    record(&pool, id, MailFolder::Junk, 5, &[stored(4, 5)?]).await?;
    record(&pool, id, MailFolder::Junk, 6, &[]).await?;
    assert_eq!(inbound::cursor(&pool, id, MailFolder::Junk).await?, cursor(5, 4)?);
    assert_eq!(inbound::cursor(&pool, id, MailFolder::Inbox).await?, cursor(8, 2)?);
    Ok(())
}

/// Condition F de l'architecte : deux relèves concurrentes ne font jamais reculer le curseur.
#[tokio::test]
async fn ac_p1_t2_cursor_never_moves_backwards() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool).await?;
    record(&pool, id, MailFolder::Inbox, 7, &[stored(5, 5)?]).await?;
    record(&pool, id, MailFolder::Inbox, 7, &[stored(3, 3)?]).await?;
    assert_eq!(inbound::cursor(&pool, id, MailFolder::Inbox).await?, cursor(7, 5)?);
    // A enregistre l'UID 10 et tarde à valider ; B, plus lent à relever, enregistre l'UID 7 pendant ce temps. Sans
    // verrou, B lirait le curseur 5, puis l'écraserait par 7 après le COMMIT de A.
    let first = async {
        let mut tx = pool.begin().await?;
        inbound::record_batch(&mut tx, id, MailFolder::Inbox, validity(7)?, &[stored(10, 10)?]).await?;
        tokio::time::sleep(Duration::from_millis(200)).await;
        tx.commit().await?;
        Ok::<(), Box<dyn std::error::Error>>(())
    };
    let second = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        record(&pool, id, MailFolder::Inbox, 7, &[stored(7, 7)?]).await?;
        Ok::<(), Box<dyn std::error::Error>>(())
    };
    let (a, b) = tokio::join!(first, second);
    a?;
    b?;
    assert_eq!(inbound::cursor(&pool, id, MailFolder::Inbox).await?, cursor(7, 10)?);
    assert_eq!(count(&pool).await?, 4);
    Ok(())
}

/// Un email gardé que la relève revoit ailleurs (déplacé dans les indésirables) garde son brut : seul un brut déjà purgé
/// repart à l'effacement.
#[tokio::test]
async fn ac_p1_t2_raw_seen_again_is_erased_only_if_purged() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = mailbox(&pool).await?;
    let to_erase = "SELECT count(*) FROM erasure_blobs";
    record(&pool, id, MailFolder::Inbox, 1, &[stored(1, 1)?]).await?;
    record(&pool, id, MailFolder::Junk, 1, &[stored(1, 1)?]).await?;
    assert_eq!(sqlx::query_scalar::<_, i64>(to_erase).fetch_one(&pool).await?, 0, "email gardé");
    sqlx::query("INSERT INTO inbound_purges (inbound_id, reason) SELECT id, 'erasure' FROM inbound_emails")
        .execute(&pool)
        .await?;
    record(&pool, id, MailFolder::Junk, 1, &[stored(2, 1)?]).await?;
    assert_eq!(sqlx::query_scalar::<_, i64>(to_erase).fetch_one(&pool).await?, 1, "email purgé");
    Ok(())
}
