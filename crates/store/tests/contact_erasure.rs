//! P2-T8b (lot 1) : effacement d'un contact (SPEC F-CONTACT-4, AC-CONTACT-1 ; DATA_MODEL « Liste d'effacement RGPD »,
//! INV-7). Un test par ligne de la liste (`ac_p2_t8b_erasure_*`), l'audit sans donnée personnelle, les droits que la
//! base n'ouvre à l'application que pour un contact effacé. L'effacement tourne sous le rôle de l'application (`app_rw`).
//! Données inventées (`testkit::erasure`).

mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role};
use domain::authz::{CanErasePerson, can_erase_person};
use domain::search::{Query, SearchText};
use domain::{AgentId, ContactId, Role, Timestamp};
use sqlx::PgPool;
use store::erasure::{self, Erased, ErasureError};
use testkit::erasure::{ADMIN, KARIM, KARIM_CONV, NADIA, NADIA_CONV, personal_data_left, seed};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_205_600;

fn admin_cap() -> TestResult<CanErasePerson> {
    let principal = testkit::active_principal(AgentId::parse(ADMIN)?, Role::Admin)?;
    Ok(can_erase_person(&principal)?)
}

/// Efface `contact` sous le rôle `app_rw`, comme l'application.
async fn erase(pool: &PgPool, contact: &str) -> TestResult<Result<Erased, ErasureError>> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let done = erasure::erase(
        &mut conn,
        &admin_cap()?,
        ContactId::parse(contact)?,
        Timestamp::from_unix_micros(NOW * 1_000_000)?,
    )
    .await;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(done)
}

async fn seeded_and_erased() -> TestResult<(PgPool, testkit::db::TestDb)> {
    let (pool, db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    assert_eq!(erase(&pool, NADIA).await??, Erased::Now);
    Ok((pool, db))
}

async fn texts(pool: &PgPool, sql: &'static str) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar(sql).fetch_all(pool).await?)
}

#[tokio::test]
async fn ac_p2_t8b_erasure_contacts() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    let rows = texts(
        &pool,
        "SELECT concat_ws('|', id, display_name, notes, mosque_ref, unverified_email, erased_at IS NOT NULL)
         FROM contacts ORDER BY id",
    )
    .await?;
    assert_eq!(rows, [format!("{NADIA}|t"), format!("{KARIM}|karim-nom|karim-note|f")]);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t8b_erasure_contact_emails() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    assert_eq!(texts(&pool, "SELECT email::text FROM contact_emails ORDER BY 1").await?, ["karim-perso@example.net"]);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t8b_erasure_messages() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    // Sa demande (reçu, réponse, note) et son message chez Karim ; Karim garde les siens.
    let rows = texts(
        &pool,
        "SELECT concat_ws('|', right(id::text, 3), body_text, body_new_text, body_html_clean) FROM messages ORDER BY id",
    )
    .await?;
    assert_eq!(
        rows,
        ["2e1|[effacé]", "2e4|karim-texte", "2e8|[effacé]", "2f1|[effacé]", "2f2|[effacé]", "2f4|karim-reponse"]
    );
    Ok(())
}

#[tokio::test]
async fn ac_p2_t8b_erasure_conversations() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    let rows =
        texts(&pool, "SELECT concat_ws('|', id, subject, attributes::text) FROM conversations ORDER BY id").await?;
    assert_eq!(rows, [format!("{NADIA_CONV}||{{}}"), format!("{KARIM_CONV}|karim-sujet|{{}}")]);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t8b_erasure_email_meta() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    let rows = texts(
        &pool,
        "SELECT concat_ws('|', right(message_id_pk::text, 3), rfc_message_id, in_reply_to, references_ids::text,
                          from_address::text, to_addresses::text, auth_results::text,
                          encode(message_id_hash, 'hex') = repeat(right(message_id_pk::text, 2), 32),
                          octet_length(raw_sha256))
         FROM email_meta ORDER BY 1",
    )
    .await?;
    // Empreintes gardées (idempotence, non réversibles) ; tout le reste vidé.
    assert_eq!(
        rows,
        ["2e1|{}||{}|{}|t|32", "2e4|<karim-id@example.net>|{}|karim-perso@example.net|{support@example.org}|{}|t|32"]
    );
    Ok(())
}

#[tokio::test]
async fn ac_p2_t8b_erasure_attachments() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    assert_eq!(texts(&pool, "SELECT filename FROM attachments").await?, ["karim-commun.pdf"]);
    // Contenus de ses pièces (et de la copie) à supprimer s'ils ne servent plus : la tâche `effacement` en décide.
    let queued = texts(&pool, "SELECT left(encode(blob_sha256, 'hex'), 2) FROM erasure_blobs ORDER BY 1").await?;
    assert_eq!(queued, ["01", "02", "a1", "a2", "a3", "f1"]);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t8b_erasure_drafts() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    assert_eq!(texts(&pool, "SELECT body FROM drafts").await?, ["karim-brouillon"]);
    Ok(())
}

/// Ligne ajoutée à la liste par P2-T8b : les fichiers joints aux réponses de ses demandes (nom de fichier, contenu).
#[tokio::test]
async fn ac_p2_t8b_erasure_reply_files() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    assert!(texts(&pool, "SELECT filename FROM reply_files").await?.is_empty());
    assert_eq!(texts(&pool, "SELECT left(encode(blob_sha256, 'hex'), 2) FROM reply_file_cleanups").await?, ["f1"]);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t8b_erasure_outbox_and_outbound_emails() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    let outbox = texts(&pool, "SELECT concat_ws('|', recipient, payload::text) FROM outbox ORDER BY id").await?;
    assert_eq!(outbox, ["erased@invalid|{}", "karim-perso@example.net|{}"]);
    let outbound = texts(&pool, "SELECT recipient FROM outbound_emails ORDER BY outbox_id").await?;
    assert_eq!(outbound, ["erased@invalid", "karim-perso@example.net"]);
    Ok(())
}

#[tokio::test]
async fn ac_p2_t8b_erasure_inbound_emails() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    // Son brut reçu et le brut refusé de son adresse non vérifiée : purgés ; celui de Karim reste.
    let purged =
        texts(&pool, "SELECT concat_ws('|', right(inbound_id::text, 3), reason) FROM inbound_purges ORDER BY 1")
            .await?;
    assert_eq!(purged, ["101|erasure", "102|erasure"]);
    // Plus aucune empreinte de ses adresses.
    let senders =
        texts(&pool, "SELECT right(inbound_id::text, 3) FROM inbound_outcomes WHERE sender_sha256 IS NOT NULL").await?;
    assert_eq!(senders, ["104"]);
    Ok(())
}

/// Lignes « Prévu » de la liste : ces tables n'existent pas encore. Le jour où l'une est créée, ce test échoue tant que
/// l'effacement ne la traite pas (et son test `ac_p2_t8b_erasure_*` n'est pas écrit).
#[tokio::test]
async fn ac_p2_t8b_erasure_planned_tables_absent() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let present = texts(
        &pool,
        "SELECT name FROM unnest(ARRAY['tracking_tokens', 'ai_runs', 'ai_feedback', 'kb_feedback']) AS name
         WHERE to_regclass('public.' || name) IS NOT NULL",
    )
    .await?;
    assert!(present.is_empty(), "table de la liste d'effacement créée sans être effacée : {present:?}");
    Ok(())
}

/// `conversation_events` et `audit_log` : rien à faire (INV-11). L'audit de l'effacement : l'auteur, le geste et
/// l'identifiant du contact, sans détail.
#[tokio::test]
async fn ac_p2_t8b_erasure_audit_without_personal_data() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    let audit = texts(
        &pool,
        "SELECT concat_ws('|', actor_kind, actor_id, action, target, details::text) FROM audit.audit_log ORDER BY seq",
    )
    .await?;
    assert_eq!(audit, [format!("agent|{ADMIN}|contact.erased|contact:{NADIA}|{{}}")]);
    Ok(())
}

/// INV-7 : plus aucune trace de Nadia, dans aucune colonne d'aucune table ; Karim est intact (la recherche marche).
#[tokio::test]
async fn ac_p2_t8b_inv7_no_personal_data_left() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    assert!(!personal_data_left(&pool, None, "nadia").await?.is_empty(), "le marqueur se trouve avant");
    erase(&pool, NADIA).await??;
    assert_eq!(personal_data_left(&pool, None, "nadia").await?, Vec::<String>::new());
    let karim = personal_data_left(&pool, None, "karim").await?;
    for table in ["public.contacts", "public.contact_emails", "public.messages", "public.email_meta", "public.drafts"] {
        assert!(karim.iter().any(|t| t == table), "Karim garde {table}");
    }
    Ok(())
}

/// AC-CONTACT-1 : la recherche ne trouve plus rien par son nom, son adresse ou ses textes ; Karim, si.
#[tokio::test]
async fn ac_p2_t8b_search_finds_nothing_after_erasure() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    let mut conn = pool.acquire().await?;
    for (text, hits) in [("nadia-nom", 0), ("nadia-perso", 0), ("nadia-pro", 0), ("nadia-texte", 0), ("karim-nom", 1)] {
        let query = Query::parse(&SearchText::parse(text)?.ok_or("vide")?)?;
        assert_eq!(store::search::find(&mut conn, &query, None).await?.rows.len(), hits, "{text}");
    }
    Ok(())
}

/// D3 : administrateur et propriétaire seulement.
#[test]
fn ac_p2_t8b_erasure_requires_person_data_right() -> TestResult {
    let agent = AgentId::parse(ADMIN)?;
    for (role, allowed) in [(Role::Viewer, false), (Role::Agent, false), (Role::Admin, true), (Role::Owner, true)] {
        let principal = testkit::active_principal(agent, role)?;
        assert_eq!(can_erase_person(&principal).is_ok(), allowed, "{role:?}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p2_t8b_erasure_is_done_once() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    assert_eq!(erase(&pool, NADIA).await??, Erased::Already);
    let lines: i64 = sqlx::query_scalar("SELECT count(*) FROM audit.audit_log").fetch_one(&pool).await?;
    assert_eq!(lines, 1, "aucune seconde ligne d'audit");
    assert!(matches!(erase(&pool, "0190a8f0-0000-7000-8000-0000000000c9").await?, Err(ErasureError::NotFound)));
    Ok(())
}

/// Une réponse encore en file ou un email pas encore traité : refus, rien n'a changé.
#[tokio::test]
async fn ac_p2_t8b_erasure_refused_while_busy() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::raw_sql(
        "INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery) VALUES
           ('0190a8f0-0000-7000-8000-0000000002f9', '0190a8f0-0000-7000-8000-0000000000d1', 'public_reply',
            '0190a8f0-0000-7000-8000-0000000000a1', 'En file', 'queued');
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient) VALUES ('send_email', 'send_email:f9',
           '{}', '0190a8f0-0000-7000-8000-0000000002f9', 'nadia-perso@example.net')",
    )
    .execute(&pool)
    .await?;
    assert!(matches!(erase(&pool, NADIA).await?, Err(ErasureError::Busy)));
    sqlx::query("UPDATE outbox SET cancelled_at = now() WHERE idempotency_key = 'send_email:f9'")
        .execute(&pool)
        .await?;
    sqlx::query(
        "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
         VALUES ('0190a8f0-0000-7000-8000-0000000000b1', 'inbox', 1, 9, 'stored', decode(repeat('09', 32), 'hex'), 1)",
    )
    .execute(&pool)
    .await?;
    assert!(matches!(erase(&pool, NADIA).await?, Err(ErasureError::Busy)));
    let erased: i64 =
        sqlx::query_scalar("SELECT count(*) FROM contacts WHERE erased_at IS NOT NULL").fetch_one(&pool).await?;
    assert_eq!(erased, 0);
    Ok(())
}

/// Les droits ouverts à l'application ne valent que pour un contact effacé : Karim ne se vide pas.
#[tokio::test]
async fn ac_p2_t8b_app_rw_cannot_blank_a_contact_in_service() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    let mut conn = pool.acquire().await?;
    let denied = Some(INSUFFICIENT_PRIVILEGE.to_owned());
    for sql in [
        "UPDATE email_meta SET from_address = '' WHERE message_id_pk = '0190a8f0-0000-7000-8000-0000000002e4'",
        "DELETE FROM attachments WHERE message_id = '0190a8f0-0000-7000-8000-0000000002e4'",
        "UPDATE outbound_emails SET recipient = 'erased@invalid' WHERE message_id = '0190a8f0-0000-7000-8000-0000000002f4'",
        "INSERT INTO inbound_purges (inbound_id, reason) VALUES ('0190a8f0-0000-7000-8000-000000000104', 'erasure')",
        "UPDATE inbound_outcomes SET sender_sha256 = NULL WHERE inbound_id = '0190a8f0-0000-7000-8000-000000000104'",
        "UPDATE email_meta SET message_id_hash = message_id_hash",
        "DELETE FROM contact_erasures",
        "UPDATE outbound_emails SET recipient = 'autre@example.org' WHERE message_id = '0190a8f0-0000-7000-8000-0000000002f1'",
    ] {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, denied, "app_rw : {sql}");
    }
    // La fiche effacée ne reprend pas de nom (contrainte de 0002).
    let renamed = "UPDATE contacts SET display_name = 'x' WHERE id = '0190a8f0-0000-7000-8000-0000000000c1'";
    assert_eq!(as_role(&mut conn, "app_rw", renamed).await?, Some(CHECK_VIOLATION.to_owned()));
    let frozen =
        "UPDATE outbox SET recipient = 'erased@invalid' WHERE message_id = '0190a8f0-0000-7000-8000-0000000002f4'";
    assert_eq!(as_role(&mut conn, "app_rw", frozen).await?, Some("23000".to_owned()));
    let definer: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_proc WHERE prosecdef AND proname = 'erase_contact'")
        .fetch_one(&pool)
        .await?;
    assert_eq!(definer, 0, "droits de l'appelant, jamais SECURITY DEFINER");
    Ok(())
}

/// Rien de neuf pour un contact effacé ; un nouvel email de la même adresse ouvre un autre contact.
#[tokio::test]
async fn ac_p2_t8b_nothing_new_for_erased_contact() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    let mut conn = pool.acquire().await?;
    let refused = Some("55000".to_owned());
    for sql in [
        "INSERT INTO contact_emails (email, contact_id) VALUES ('nadia2@example.net', '0190a8f0-0000-7000-8000-0000000000c1')",
        "INSERT INTO conversations (contact_id, channel, status, status_since) VALUES ('0190a8f0-0000-7000-8000-0000000000c1', 'email', 'open', now())",
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text) VALUES ('0190a8f0-0000-7000-8000-0000000000d2', 'inbound', '0190a8f0-0000-7000-8000-0000000000c1', 'x')",
        "INSERT INTO messages (conversation_id, kind, author_agent_id, body_text) VALUES ('0190a8f0-0000-7000-8000-0000000000d1', 'internal_note', '0190a8f0-0000-7000-8000-0000000000a1', 'x')",
    ] {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, refused, "app_rw : {sql}");
    }
    let allowed = [
        "INSERT INTO contact_emails (email, contact_id) VALUES ('nadia-perso@example.net', '0190a8f0-0000-7000-8000-0000000000c2')",
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text) VALUES ('0190a8f0-0000-7000-8000-0000000000d1', 'inbound', '0190a8f0-0000-7000-8000-0000000000c2', 'x')",
    ];
    for sql in allowed {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, None, "app_rw : {sql}");
    }
    Ok(())
}
