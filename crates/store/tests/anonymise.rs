//! P2-T8b5 (SPEC F-GDPR-1) : demandes anciennes rendues anonymes, sous le rôle de l'application (`app_rw`). La règle
//! (`aged_contact`) cas par cas, puis l'anonymisation d'une personne. Données inventées (`testkit::erasure`).

use domain::ports::RawSha256;
use domain::{ContactId, Timestamp, limits};
use sqlx::{Connection, PgPool};
use store::anonymise::{aged, anonymise, due};
use store::erasure::{self, ErasureError};
use testkit::erasure::{KARIM, NADIA, age_capability, personal_data_left, replay_capability, seed};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// 1er janvier 2024 : tout ce qui a bougé depuis est récent.
const BEFORE: i64 = 1_704_067_200_000_000;
const NOW: i64 = 1_796_205_600_000_000;
const THIRD: &str = "0190a8f0-0000-7000-8000-0000000000c3";

/// Les deux demandes sont finies en 2020, avec leurs messages et leurs emails ; aucune idée du bot n'est gardée.
const OLD: &str = "
UPDATE conversations SET status = 'closed', status_since = '2020-01-01Z';
UPDATE messages SET created_at = '2020-01-01Z';
UPDATE inbound_emails SET received_at = '2020-01-01Z';
DELETE FROM bot_list_entries;
UPDATE drafts SET updated_at = '2020-01-01Z';
UPDATE service_settings SET anonymise_months = 24, auto_close_hours = 0, raw_days = 0, sent_file_days = 0;
";

/// Une troisième fiche, et sa demande ouverte.
const OTHER: &str = "
INSERT INTO contacts (id, display_name) VALUES ('0190a8f0-0000-7000-8000-0000000000c3', 'troisieme');
INSERT INTO conversations (id, contact_id, mailbox_id, channel, status, status_since) VALUES
  ('0190a8f0-0000-7000-8000-0000000000d3', '0190a8f0-0000-7000-8000-0000000000c3', '0190a8f0-0000-7000-8000-0000000000b1', 'email', 'open', now());
";

const WAITING: &str = "
INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery, created_at) VALUES
  ('0190a8f0-0000-7000-8000-0000000002f9', '0190a8f0-0000-7000-8000-0000000000d1', 'public_reply',
   '0190a8f0-0000-7000-8000-0000000000a1', 'nadia-file', 'queued', '2020-01-01Z');
INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient) VALUES
  ('send_email', 'send_email:f9', '{}', '0190a8f0-0000-7000-8000-0000000002f9', 'nadia-perso@example.net');
";

const IDEA: &str = "
INSERT INTO bot_list_entries (id, list_id, bot_version, bot_at, locale, created_at, status_since)
  VALUES ('0190a8f0-0000-7000-8000-000000000413', '0190a8f0-0000-7000-8000-000000000401', 7, '1.3.0', 'fr', now(), now());
";

fn at(micros: i64) -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros(micros)?)
}

async fn old() -> TestResult<(PgPool, testkit::db::TestDb)> {
    let (pool, db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::raw_sql(OLD).execute(&pool).await?;
    Ok((pool, db))
}

/// Rend `contact` anonyme sous `app_rw`.
async fn run(pool: &PgPool, contact: &str) -> TestResult<Result<bool, ErasureError>> {
    let mut conn = pool.acquire().await?.detach();
    sqlx::query("SET ROLE app_rw").execute(&mut conn).await?;
    Ok(anonymise(&mut conn, &age_capability(), ContactId::parse(contact)?, at(NOW)?).await)
}

async fn texts(pool: &PgPool, sql: &'static str) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar(sql).fetch_all(pool).await?)
}

/// Dans le doute, faux : chaque cas change une seule chose à une personne dont tout est fini depuis longtemps.
#[tokio::test]
async fn ac_p2_t8b_old_request_rule_case_by_case() -> TestResult {
    let (pool, _db) = old().await?;
    let mut conn = pool.acquire().await?;
    let cutoff = "'2024-01-01Z'::timestamptz";
    let nadia = "id = '0190a8f0-0000-7000-8000-0000000000d1'";
    let refused = "id = '0190a8f0-0000-7000-8000-000000000102'";
    let shadow =
        format!("{OTHER} UPDATE contacts SET unverified_email = 'NADIA-PERSO@example.net' WHERE id = '{THIRD}';");
    let writes = |contact: &str, from: &str| {
        format!(
            "INSERT INTO messages (id, conversation_id, kind, author_contact_id, body_text, created_at) VALUES
               ('0190a8f0-0000-7000-8000-0000000002e9', '0190a8f0-0000-7000-8000-0000000000d3', 'inbound', '{contact}', 'x', '2020-01-01Z');
             INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category) VALUES
               ('0190a8f0-0000-7000-8000-0000000002e9', decode(repeat('e9', 32), 'hex'), decode(repeat('09', 32), 'hex'), '{from}', '{{}}', 'human');"
        )
    };
    let merged = "INSERT INTO contacts (id, display_name, merged_into) VALUES
                    ('0190a8f0-0000-7000-8000-0000000000c4', 'rangee', '0190a8f0-0000-7000-8000-0000000000c1');";
    let status = |to: &str| {
        let by = if matches!(to, "resolved" | "spam") { "'system'" } else { "NULL" };
        let until = if to == "snoozed" { ", snoozed_until = now()" } else { "" };
        format!("UPDATE conversations SET status = '{to}', status_by_kind = {by}{until} WHERE {nadia}")
    };
    let outbox = |set: &str| format!("{WAITING} UPDATE outbox SET {set} WHERE idempotency_key = 'send_email:f9'");
    let in_hers = format!(
        "INSERT INTO messages (id, conversation_id, kind, author_contact_id, body_text, created_at) VALUES
           ('0190a8f0-0000-7000-8000-0000000002ea', '0190a8f0-0000-7000-8000-0000000000d1', 'inbound', '{THIRD}', 'x', '2020-01-01Z');"
    );
    let group = |to: &str, mode: &str| {
        format!(
            "WITH b AS (INSERT INTO bulletins (severity, status, published_at, created_by, created_at)
               SELECT 1, 'investigating', now(), id, now() FROM agents LIMIT 1 RETURNING id)
             UPDATE conversations SET bulletin_id = b.id FROM b WHERE conversations.{nadia};
             UPDATE mailboxes SET send_mode = '{mode}'; {}",
            status(to)
        )
    };
    let queued = |kind: &str| WAITING.replace("('send_email', 'send_email:", &format!("('{kind}', '{kind}:"));
    let answer = |email: bool, value: &str| {
        format!(
            "{IDEA} INSERT INTO bot_list_answers (entry_id, rank, question, is_email, value) VALUES ('0190a8f0-0000-7000-8000-000000000413', 1, 2, {email}, '{value}')"
        )
    };
    let cases: Vec<(&str, String, bool)> = vec![
        ("tout est fini depuis longtemps", "SELECT 1".into(), true),
        ("résolue", status("resolved"), true),
        ("indésirable", status("spam"), true),
        ("ouverte", status("open"), false),
        ("en attente", status("pending"), false),
        ("en pause", status("snoozed"), false),
        ("finie à la date même", format!("UPDATE conversations SET status_since = {cutoff} WHERE {nadia}"), false),
        (
            "finie juste avant",
            format!("UPDATE conversations SET status_since = {cutoff} - interval '1 microsecond' WHERE {nadia}"),
            true,
        ),
        (
            "un message à la date même",
            format!("UPDATE messages SET created_at = {cutoff} WHERE conversation_{nadia}"),
            false,
        ),
        (
            "un message juste avant",
            format!("UPDATE messages SET created_at = {cutoff} - interval '1 microsecond' WHERE conversation_{nadia}"),
            true,
        ),
        (
            "elle a écrit dans une demande ouverte d'un autre",
            "UPDATE conversations SET status = 'open' WHERE subject = 'karim-sujet'".into(),
            false,
        ),
        ("un autre a une demande ouverte sans elle", OTHER.into(), true),
        ("une réponse attend son envoi", WAITING.into(), false),
        ("la réponse est annulée", outbox("cancelled_at = now()"), true),
        ("la réponse est partie", outbox("sent_at = now()"), true),
        ("la réponse a échoué pour de bon", outbox("dead_at = now()"), true),
        ("un accusé attend", queued("ack_email"), true),
        ("une copie attend", queued("sent_copy"), true),
        (
            "un email refusé à la date même",
            format!("UPDATE inbound_emails SET received_at = {cutoff} WHERE {refused}"),
            false,
        ),
        (
            "un email refusé juste avant",
            format!("UPDATE inbound_emails SET received_at = {cutoff} - interval '1 microsecond' WHERE {refused}"),
            true,
        ),
        (
            "cette adresse refusée est aussi à un autre",
            format!(
                "UPDATE inbound_emails SET received_at = {cutoff} WHERE {refused};
           INSERT INTO contact_emails (email, contact_id) VALUES ('nadia-pro@example.org', '{KARIM}')"
            ),
            false,
        ),
        ("son adresse, sur une autre fiche en cours", shadow.clone(), false),
        (
            "l'adresse qu'elle annonce est celle d'une personne qui a une demande en cours",
            format!("{OTHER} INSERT INTO contact_emails (email, contact_id) VALUES ('nadia-pro@example.org', '{THIRD}')"),
            false,
        ),
        (
            "un autre a écrit dans sa demande, et sa demande à lui est en cours",
            format!("{OTHER} {in_hers}"),
            false,
        ),
        (
            "un autre a écrit dans sa demande, et tout est fini pour lui",
            format!("{OTHER} {in_hers} UPDATE conversations SET status = 'closed', status_since = '2020-01-01Z'"),
            true,
        ),
        (
            "la fiche rangée d'un autre a écrit dans sa demande, et celui-ci a une demande en cours",
            format!(
                "{OTHER} {in_hers} INSERT INTO contacts (id) VALUES ('0190a8f0-0000-7000-8000-0000000000c5');
                 UPDATE conversations SET contact_id = '0190a8f0-0000-7000-8000-0000000000c5' WHERE id = '0190a8f0-0000-7000-8000-0000000000d3';
                 UPDATE contacts SET merged_into = '0190a8f0-0000-7000-8000-0000000000c5' WHERE id = '{THIRD}'"
            ),
            false,
        ),
        ("un brouillon à la date même", format!("UPDATE drafts SET updated_at = {cutoff} WHERE conversation_{nadia}"), false),
        ("un brouillon déjà parti", format!("UPDATE drafts SET updated_at = {cutoff}, body = NULL WHERE conversation_{nadia}"), true),
        ("la réponse groupée d'un bulletin est à envoyer", group("resolved", "live"), false),
        ("la demande du bulletin est fermée", group("closed", "live"), true),
        (
            "son adresse, sur une autre fiche finie",
            format!("{shadow} UPDATE conversations SET status = 'closed', status_since = '2020-01-01Z'"),
            true,
        ),
        ("un email récent annonce son adresse", format!("{OTHER} {}", writes(THIRD, "Nadia-Perso@example.net")), false),
        ("un email récent annonce une autre adresse", format!("{OTHER} {}", writes(THIRD, "autre@example.net")), true),
        (
            "sa fiche rangée a écrit dans une demande ouverte",
            format!("{OTHER} {merged} {}", writes("0190a8f0-0000-7000-8000-0000000000c4", "rangee@example.net")),
            false,
        ),
        ("une fiche rangée sans rien de récent", merged.into(), true),
        (
            "l'idée de sa demande est gardée",
            format!("{IDEA} UPDATE bot_list_entries SET conversation_id = '0190a8f0-0000-7000-8000-0000000000d1'"),
            false,
        ),
        ("une idée laissée avec son adresse", answer(true, "NADIA-perso@example.net"), false),
        ("une idée laissée avec une autre adresse", answer(true, "autre@example.net"), true),
        ("son adresse citée dans une idée, sans être le contact", answer(false, "nadia-perso@example.net"), true),
        (
            "la fiche est rangée dans une autre",
            format!("{OTHER} UPDATE contacts SET merged_into = '{THIRD}' WHERE id = '{NADIA}'"),
            false,
        ),
    ];
    let mut wrong = Vec::new();
    for (name, sql, expected) in cases {
        let mut tx = conn.begin().await?;
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&mut *tx).await.map_err(|error| format!("{name} : {error}"))?;
        let found: bool =
            sqlx::query_scalar("SELECT aged_contact($1::uuid, '2024-01-01Z')").bind(NADIA).fetch_one(&mut *tx).await?;
        if found != expected {
            wrong.push(name);
        }
        tx.rollback().await?;
    }
    assert_eq!(wrong, Vec::<&str>::new());
    // Six mois au moins, quelle que soit la date demandée.
    for (floor, expected) in [("182 days", true), ("181 days", false), ("-1 day", false)] {
        let found: bool = sqlx::query_scalar("SELECT aged_contact($1::uuid, now() - $2::text::interval)")
            .bind(NADIA)
            .bind(floor.to_owned())
            .fetch_one(&mut *conn)
            .await?;
        assert_eq!(found, expected, "{floor}");
    }
    // Une fiche sans demande n'est pas une vieille demande.
    sqlx::query("INSERT INTO contacts (id) VALUES ($1::uuid)").bind(THIRD).execute(&mut *conn).await?;
    let alone: bool =
        sqlx::query_scalar("SELECT aged_contact($1::uuid, '2024-01-01Z')").bind(THIRD).fetch_one(&mut *conn).await?;
    assert!(!alone);
    Ok(())
}

/// Rien de la personne ne reste (INV-7) ; la demande garde de quoi compter, l'autre personne est intacte. La liste hors base, bornée,
/// ne la reçoit pas, mais ses fichiers attendent leur suppression.
#[tokio::test]
async fn ac_p2_t8b_old_request_made_anonymous() -> TestResult {
    let (pool, _db) = old().await?;
    let bot = "UPDATE conversations SET bot_version = 7, bot_from = '1.4.0.b', bot_answers_lost = true";
    sqlx::query(bot).execute(&pool).await?;
    let facts = "SELECT concat_ws('|', number, status, status_since, created_at, channel, language, priority) FROM conversations
                  WHERE id = '0190a8f0-0000-7000-8000-0000000000d1'";
    let before = texts(&pool, facts).await?;
    // Un effacement demandé, pas encore dans la liste, doit y entrer : la personne et ses emails.
    sqlx::query("INSERT INTO erased_raws (raw_sha256) VALUES (decode(repeat('0f', 32), 'hex'))").execute(&pool).await?;
    sqlx::query(
        "WITH c AS (INSERT INTO contacts (id, erased_at) VALUES ($1::uuid, now()) RETURNING id)
         INSERT INTO contact_erasures (contact_id, erased_at) SELECT id, now() FROM c",
    )
    .bind(THIRD)
    .execute(&pool)
    .await?;
    let karim = personal_data_left(&pool, None, "karim").await?;
    assert_eq!(due(&pool, at(BEFORE)?).await?, 2, "les demandes, pas les personnes");
    assert!(run(&pool, NADIA).await??);
    assert_eq!(personal_data_left(&pool, None, "nadia").await?, Vec::<String>::new());
    assert_eq!((texts(&pool, facts).await?, personal_data_left(&pool, None, "karim").await?), (before, karim));
    let steps = "SELECT concat_ws(' ', bot_version, bot_from, bot_answers_lost) FROM conversations ORDER BY id";
    assert_eq!(texts(&pool, steps).await?, ["f", "7 1.4.0.b t"], "l'étape du bot part, celle d'un autre reste");
    assert_eq!(due(&pool, at(BEFORE)?).await?, 1);
    let audit =
        texts(&pool, "SELECT concat_ws('|', actor_kind, actor_id, action, target, details) FROM audit.audit_log")
            .await?;
    assert_eq!(audit, [format!("system|contact.anonymised|contact:{NADIA}|{{}}")]);
    assert_eq!(erasure::unlisted(&pool).await?, [ContactId::parse(THIRD)?]);
    assert_eq!(erasure::unlisted_raws(&pool).await?, [RawSha256::from_bytes([0x0f; 32])]);
    assert_eq!(erasure::due_blobs(&pool).await?.len(), 6);
    // Une deuxième fois : rien.
    assert!(!run(&pool, NADIA).await??);
    assert_eq!(texts(&pool, "SELECT action FROM audit.audit_log").await?.len(), 1);
    Ok(())
}

/// Une fiche rangée dans la sienne part avec elle, et n'entre pas non plus dans la liste hors base.
#[tokio::test]
async fn ac_p2_t8b_old_request_takes_the_merged_card() -> TestResult {
    let (pool, _db) = old().await?;
    sqlx::query("INSERT INTO contacts (id, display_name, merged_into) VALUES ($1::uuid, 'nadia-rangee', $2::uuid)")
        .bind(THIRD)
        .bind(NADIA)
        .execute(&pool)
        .await?;
    assert!(run(&pool, NADIA).await??);
    assert_eq!(personal_data_left(&pool, None, "nadia").await?, Vec::<String>::new());
    let audit =
        texts(&pool, "SELECT concat_ws('|', action, target, details) FROM audit.audit_log ORDER BY seq").await?;
    assert_eq!(
        audit,
        [
            format!("contact.anonymised|contact:{NADIA}|{{\"linked\": 1}}"),
            format!("contact.anonymised|contact:{THIRD}|{{}}")
        ]
    );
    assert_eq!((erasure::followups(&pool).await?, erasure::unlisted(&pool).await?), (vec![], vec![]));
    assert_eq!(erasure::unlisted_raws(&pool).await?, []);
    Ok(())
}

/// Relue sous verrou : une personne qui vient d'écrire garde tout. Un email attend son traitement : il est peut-être d'elle. Une autre
/// capacité ne passe pas par ici, et celle-ci n'efface pas à la main.
#[tokio::test]
async fn ac_p2_t8b_old_request_refused_changes_nothing() -> TestResult {
    let (pool, _db) = old().await?;
    let mut conn = pool.acquire().await?;
    let (nadia, now) = (ContactId::parse(NADIA)?, at(NOW)?);
    let other = anonymise(&mut conn, &replay_capability(), nadia, now).await;
    assert!(matches!(other, Err(ErasureError::Reauth)), "{other:?}");
    let by_hand = erasure::erase(&mut conn, &age_capability(), None, nadia, now).await;
    assert!(matches!(by_hand, Err(ErasureError::Reauth)), "{by_hand:?}");
    sqlx::query("UPDATE conversations SET status = 'open' WHERE subject = 'nadia-sujet'").execute(&pool).await?;
    assert!(!run(&pool, NADIA).await??);
    // Le réglage est relu pour chaque personne : décoché, ou allongé, il l'arrête.
    sqlx::query("UPDATE conversations SET status = 'closed'").execute(&pool).await?;
    for months in [0, 120] {
        sqlx::query("UPDATE service_settings SET anonymise_months = $1").bind(months).execute(&pool).await?;
        assert!(!run(&pool, NADIA).await??, "{months}");
    }
    sqlx::query("UPDATE service_settings SET anonymise_months = 24").execute(&pool).await?;
    sqlx::raw_sql(
        "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
         VALUES ('0190a8f0-0000-7000-8000-0000000000b1', 'inbox', 1, 9, 'stored', decode(repeat('09', 32), 'hex'), 1)",
    )
    .execute(&pool)
    .await?;
    let waiting = run(&pool, NADIA).await?;
    assert!(matches!(waiting, Err(ErasureError::Busy)), "{waiting:?}");
    assert_eq!(texts(&pool, "SELECT id::text FROM contacts WHERE erased_at IS NOT NULL").await?, Vec::<String>::new());
    assert_eq!(texts(&pool, "SELECT action FROM audit.audit_log").await?, Vec::<String>::new());
    Ok(())
}

/// Les suivants, dans l'ordre et par lots bornés, après le dernier vu.
#[tokio::test]
async fn ac_p2_t8b_old_requests_come_in_batches() -> TestResult {
    let (pool, _db) = old().await?;
    let before = at(BEFORE)?;
    let ids = |found: Vec<ContactId>| found.iter().map(ToString::to_string).collect::<Vec<_>>();
    assert_eq!(ids(aged(&pool, before, None).await?), [NADIA, KARIM]);
    assert_eq!(ids(aged(&pool, before, Some(ContactId::parse(NADIA)?)).await?), [KARIM]);
    sqlx::raw_sql(
        "INSERT INTO contacts (id) SELECT ('0190a8f0-0000-7000-8000-000000009' || lpad(n::text, 3, '0'))::uuid FROM generate_series(1, 30) AS n;
         INSERT INTO conversations (contact_id, mailbox_id, channel, status, status_since)
           SELECT id, '0190a8f0-0000-7000-8000-0000000000b1', 'email', 'closed', '2020-01-01Z' FROM contacts WHERE display_name IS NULL;
         UPDATE conversations SET status = 'open' WHERE subject = 'nadia-sujet'",
    )
    .execute(&pool)
    .await?;
    let batch = aged(&pool, before, None).await?;
    assert_eq!(
        (batch.len(), batch.first().map(ToString::to_string)),
        (usize::from(limits::ANONYMISE_BATCH_MAX), Some("0190a8f0-0000-7000-8000-000000009001".into()))
    );
    assert_eq!(aged(&pool, before, batch.last().copied()).await?.len(), 10);
    assert_eq!(due(&pool, before).await?, 30, "Karim attend Nadia, qui a écrit chez lui");
    Ok(())
}
