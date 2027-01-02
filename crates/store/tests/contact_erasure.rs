//! P2-T8b (lot 1) : effacement d'un contact (SPEC F-CONTACT-4, AC-CONTACT-1 ; DATA_MODEL « Liste d'effacement RGPD »,
//! INV-7). Un test par ligne de la liste (`ac_p2_t8b_erasure_*`), l'audit sans donnée personnelle, les droits que la
//! base n'ouvre à l'application que pour un contact effacé. L'effacement tourne sous le rôle de l'application (`app_rw`).
//! Données inventées (`testkit::erasure`).

mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role};
use domain::authz::{CanErasePerson, can_erase_person};
use domain::ports::RawSha256;
use domain::search::{Query, SearchText};
use domain::threading::{ThreadDecision, TokenCheck, resolve_thread};
use domain::{AgentId, ContactId, Role, Timestamp};
use domain::{ConversationId, ConversationNumber};
use sqlx::{Connection, PgPool};
use store::conversation::RepoError;
use store::erasure::{self, Erased, ErasureError, ErasureReauth, Links, ListEntry, ListKey, Preview};
use store::sessions::SessionHash;
use testkit::erasure::{
    ADMIN, ADMIN_SESSION, ERASE_TOKEN, KARIM, KARIM_CONV, NADIA, NADIA_CONV, personal_data_left, reauthenticate_admin,
    replay_capability, seed,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Effacé, sans aucune autre fiche en jeu.
const ALONE: Erased = Erased::Now(Links { following: 0, kept: 0 });
/// Effacé, avec tant de fiches « ombres » à la suite.
const fn followed_by(following: usize) -> Erased {
    Erased::Now(Links { following, kept: 0 })
}

const NOW: i64 = 1_796_205_600;

fn admin_cap() -> TestResult<CanErasePerson> {
    let principal = testkit::active_principal(AgentId::parse(ADMIN)?, Role::Admin)?;
    Ok(can_erase_person(&principal)?)
}

fn at() -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW * 1_000_000)?)
}

fn admin_session() -> SessionHash {
    SessionHash::of_token(&ADMIN_SESSION)
}

/// Efface `contact` sous le rôle `app_rw`, comme l'application, avec la capacité et la ré-authentification données.
async fn erase_with(
    pool: &PgPool,
    cap: &CanErasePerson,
    reauth: Option<ErasureReauth<'_>>,
    contact: &str,
) -> TestResult<Result<Erased, ErasureError>> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let done = erasure::erase(&mut conn, cap, reauth, ContactId::parse(contact)?, at()?).await;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(done)
}

/// L'administrateur se ré-authentifie, puis efface `contact`.
async fn erase(pool: &PgPool, contact: &str) -> TestResult<Result<Erased, ErasureError>> {
    reauthenticate_admin(pool, contact, NOW * 1_000_000).await?;
    let session = admin_session();
    // Les fiches rangées dans la sienne, comme la page les a lues.
    let merged: Vec<String> =
        sqlx::query_scalar("SELECT id::text FROM contacts WHERE merged_into = $1::uuid ORDER BY id")
            .bind(contact)
            .fetch_all(pool)
            .await?;
    let merged = merged.iter().map(|id| ContactId::parse(id)).collect::<Result<Vec<_>, _>>()?;
    let reauth = ErasureReauth { session: &session, token: &ERASE_TOKEN, apart: &[], merged: &merged };
    erase_with(pool, &admin_cap()?, Some(reauth), contact).await
}

/// Une fiche notée, effacée à la suite comme par la tâche `effacement`, sous le rôle `app_rw`.
async fn erase_followup(pool: &PgPool, contact: ContactId) -> TestResult<Erased> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let refused = erasure::erase_followup(&mut conn, &admin_cap()?, contact, at()?).await;
    assert!(matches!(refused, Err(ErasureError::Reauth)), "un agent passe par `erase` et sa clé");
    let done = erasure::erase_followup(&mut conn, &replay_capability(), contact, at()?).await?;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(done)
}

/// Efface une à une les fiches notées.
async fn follow_up(pool: &PgPool) -> TestResult {
    for id in erasure::followups(pool).await? {
        assert_eq!(erase_followup(pool, id).await?, ALONE);
    }
    assert!(erasure::followups(pool).await?.is_empty());
    Ok(())
}

/// Joue `sqls` dans une transaction sous le rôle `app_rw`, puis la valide : SQLSTATE de la première erreur (requête ou
/// validation), `None` si tout passe.
async fn in_tx(pool: &PgPool, sqls: &[&'static str]) -> TestResult<Option<String>> {
    let mut conn = pool.acquire().await?;
    let mut tx = conn.begin().await?;
    sqlx::query("SET LOCAL ROLE app_rw").execute(&mut *tx).await?;
    for sql in sqls {
        if let Err(error) = sqlx::query(*sql).execute(&mut *tx).await {
            return Ok(code(&error));
        }
    }
    Ok(tx.commit().await.err().and_then(|error| code(&error)))
}

fn code(error: &sqlx::Error) -> Option<String> {
    error.as_database_error().and_then(|e| e.code()).map(|c| c.into_owned())
}

async fn seeded_and_erased() -> TestResult<(PgPool, testkit::db::TestDb)> {
    let (pool, db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    assert_eq!(erase(&pool, NADIA).await??, ALONE);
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

/// Ligne ajoutée à la liste par P6-T5b2 : les brouillons de l'IA de ses demandes, et ceux qui répondent à son message dans la
/// demande d'un autre ; rien de neuf ensuite.
#[tokio::test]
async fn ac_p6_t5_erasure_takes_the_ai_drafts() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    assert_eq!(texts(&pool, "SELECT body FROM ai_drafts").await?, ["karim-ia"]);
    assert_eq!(texts(&pool, "SELECT right(id::text, 3) FROM ai_runs").await?, ["503"], "la trace part aussi");
    assert_eq!(texts(&pool, "SELECT body FROM ai_texts").await?, ["karim-traduite"]);
    assert_eq!(
        texts(&pool, "SELECT right(conversation_id::text, 2) FROM ai_tags").await?,
        ["d2"],
        "ses étiquettes proposées (P6-T4)"
    );
    let mut conn = pool.acquire().await?;
    let hers = "INSERT INTO ai_runs (conversation_id, message_id, requested_by, requested_at, lang)
                SELECT conversation_id, id, '0190a8f0-0000-7000-8000-0000000000a1', now(), 'fr' FROM messages
                WHERE id = '0190a8f0-0000-7000-8000-0000000002e1'";
    let elsewhere = "INSERT INTO ai_runs (conversation_id, message_id, requested_by, requested_at, lang)
                SELECT conversation_id, id, '0190a8f0-0000-7000-8000-0000000000a1', now(), 'fr' FROM messages
                WHERE id = '0190a8f0-0000-7000-8000-0000000002e8'";
    let tagged = "INSERT INTO ai_tags (conversation_id, message_id, started_at, calls, input_used, output_used, model, rules_version)
                SELECT conversation_id, id, now(), 1, 1, 1, 'm', 1 FROM messages WHERE id = '0190a8f0-0000-7000-8000-0000000002e1'";
    for late in [hers, elsewhere, tagged] {
        assert_eq!(as_role(&mut conn, "app_rw", late).await?.as_deref(), Some("55000"), "{late}");
    }
    Ok(())
}

/// AC-BOT-23, ligne ajoutée à la liste par P5-T15d : les réponses qu'elle a données au bot, et elles seules ; l'application ne
/// supprime pas celles d'un contact en service, et n'en ajoute plus à une demande effacée.
#[tokio::test]
async fn ac_p5_t15_answers_erased_with_request() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    assert_eq!(texts(&pool, "SELECT value FROM bot_answers").await?, ["karim-prenom"]);
    let mut conn = pool.acquire().await?;
    let delete = "DELETE FROM bot_answers";
    assert_eq!(as_role(&mut conn, "app_rw", delete).await?.as_deref(), Some(INSUFFICIENT_PRIVILEGE));
    let late = "INSERT INTO bot_answers (conversation_id, rank, question, verified, value)
                VALUES ('0190a8f0-0000-7000-8000-0000000000d1', 1, 2, false, 'x')";
    assert_eq!(as_role(&mut conn, "app_rw", late).await?.as_deref(), Some("55000"));
    let changed = "UPDATE bot_answers SET value = 'x'";
    assert_eq!(as_role(&mut conn, "app_rw", changed).await?.as_deref(), Some(INSUFFICIENT_PRIVILEGE));
    Ok(())
}

/// Ligne ajoutée à la liste par P5-T16a : ce qu'elle a laissé dans les listes sans demande avec une de ses adresses, en entier, même
/// l'adresse qu'elle avait seulement déclarée. Un doublon rangé sous son entrée reste, et redevient une entrée.
#[tokio::test]
async fn ac_p5_t16_erasure_takes_her_list_entries() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::raw_sql(
        "UPDATE bot_list_entries SET merged_into = '0190a8f0-0000-7000-8000-000000000411'
          WHERE id = '0190a8f0-0000-7000-8000-000000000412';
         INSERT INTO bot_list_entries (id, list_id, bot_version, bot_at, locale, created_at, status_since) VALUES
          ('0190a8f0-0000-7000-8000-000000000413', '0190a8f0-0000-7000-8000-000000000401', 7, '1.3.0', 'fr', now(), now()),
          ('0190a8f0-0000-7000-8000-000000000414', '0190a8f0-0000-7000-8000-000000000401', 7, '1.3.0', 'fr', now(), now()),
          ('0190a8f0-0000-7000-8000-000000000415', '0190a8f0-0000-7000-8000-000000000401', 7, '1.3.0', 'fr', now(), now());
         INSERT INTO bot_list_answers (entry_id, rank, question, is_email, value) VALUES
          ('0190a8f0-0000-7000-8000-000000000413', 1, 3, true, 'nadia-pro@example.org'),
          ('0190a8f0-0000-7000-8000-000000000414', 1, 2, false, 'nadia-perso@example.net, écrit par un autre'),
          ('0190a8f0-0000-7000-8000-000000000415', 1, 2, false, 'nadia-perso@example.net')",
    )
    .execute(&pool)
    .await?;
    assert_eq!(erase(&pool, NADIA).await??, followed_by(0));
    let left = "SELECT right(id::text, 2) || coalesce(merged_into::text, '') FROM bot_list_entries ORDER BY id";
    assert_eq!(
        texts(&pool, left).await?,
        ["12", "14", "15"],
        "14 et 15 : son adresse dans un texte libre, à chercher à la main"
    );
    Ok(())
}

/// L'entrée devenue une demande de cette personne part avec elle, même quand la purge a déjà effacé son email (P5-T16c3).
#[tokio::test]
async fn ac_p5_t16_erasure_takes_the_entry_of_her_request() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::query("DELETE FROM bot_list_answers WHERE is_email").execute(&pool).await?;
    sqlx::query(
        "UPDATE bot_list_entries SET conversation_id = (SELECT id FROM conversations WHERE contact_id = $1::uuid LIMIT 1)
         WHERE id = '0190a8f0-0000-7000-8000-000000000412'",
    )
    .bind(NADIA)
    .execute(&pool)
    .await?;
    erase(&pool, NADIA).await??;
    assert_eq!(texts(&pool, "SELECT right(id::text, 2) FROM bot_list_entries ORDER BY id").await?, ["11"]);
    Ok(())
}

/// L'adresse qu'annonçaient ses emails, sans être sur sa fiche, compte aussi ; pas celle d'une autre fiche.
#[tokio::test]
async fn ac_p5_t16_erasure_takes_entries_of_announced_address() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::query("UPDATE bot_list_answers SET value = 'Ombre@example.net' WHERE value = 'nadia-perso@example.net'")
        .execute(&pool)
        .await?;
    let own = forged(&pool, 0x61, "ombre@Example.net").await?;
    let borrowed = forged(&pool, 0x62, "karim-perso@example.net").await?;
    let left = "SELECT right(id::text, 2) FROM bot_list_entries ORDER BY id";
    erase(&pool, &borrowed).await??;
    assert_eq!(texts(&pool, left).await?, ["11", "12"]);
    erase(&pool, &own).await??;
    assert_eq!(texts(&pool, left).await?, ["12"]);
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

/// `tracking_tokens` (P3-T1c) : les liens de suivi de ses demandes ne valent plus rien, puis ceux de ses fiches liées, dont
/// une demande du formulaire à la même adresse, effacées à la suite par la tâche ; ceux des autres restent.
#[tokio::test]
async fn ac_p2_t8b_erasure_tracking_tokens() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::raw_sql(SHADOWS).execute(&pool).await?;
    let form = "INSERT INTO conversations (id, contact_id, channel, status, status_since) VALUES
                ('0190a8f0-0000-7000-8000-0000000000d5', '0190a8f0-0000-7000-8000-0000000000c3', 'widget', 'open', now())";
    sqlx::query(form).execute(&pool).await?;
    sqlx::query(
        "INSERT INTO tracking_tokens (token_hash, conversation_id, created_at, expires_at)
         SELECT sha256(id::text::bytea), id, now(), now() + interval '90 days' FROM conversations",
    )
    .execute(&pool)
    .await?;
    assert_eq!(erase(&pool, NADIA).await??, followed_by(2));
    let live = "SELECT right(conversation_id::text, 2) FROM tracking_tokens WHERE revoked_at IS NULL ORDER BY 1";
    assert_eq!(texts(&pool, live).await?, ["d2", "d4", "d5"]);
    follow_up(&pool).await?;
    assert_eq!(texts(&pool, live).await?, ["d2"], "Karim seul");
    // Révoqué pour de bon : ni l'application ni le propriétaire de la table ne rend un lien à la vie.
    for revive in [
        "UPDATE tracking_tokens SET revoked_at = NULL WHERE revoked_at IS NOT NULL",
        "UPDATE tracking_tokens SET revoked_at = now() + interval '1 year' WHERE revoked_at IS NOT NULL",
    ] {
        assert_eq!(in_tx(&pool, &[revive]).await?.as_deref(), Some(CHECK_VIOLATION));
        let refused = sqlx::query(revive).execute(&pool).await.err().and_then(|error| code(&error));
        assert_eq!(refused.as_deref(), Some(CHECK_VIOLATION));
    }
    assert_eq!(texts(&pool, live).await?, ["d2"]);
    Ok(())
}

/// Un lien déjà révoqué (adresse reniée, lien remplacé) garde sa date : la base refuse d'y retoucher, et l'effacement ne
/// doit pas s'y heurter, sinon cette personne ne serait jamais effacée.
#[tokio::test]
async fn ac_p2_t8b_erasure_passes_an_already_revoked_link() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::query(
        "INSERT INTO tracking_tokens (token_hash, conversation_id, created_at, expires_at, revoked_at)
         VALUES (sha256('ancien'), $1::uuid, '2026-01-01Z', '2026-04-01Z', '2026-02-01Z'),
                (sha256('actuel'), $1::uuid, '2026-02-01Z', '2027-04-01Z', NULL)",
    )
    .bind(NADIA_CONV)
    .execute(&pool)
    .await?;
    assert_eq!(erase(&pool, NADIA).await??, ALONE);
    let revoked = "SELECT extract(epoch FROM revoked_at)::bigint::text FROM tracking_tokens ORDER BY created_at";
    assert_eq!(texts(&pool, revoked).await?, ["1769904000".to_owned(), NOW.to_string()]);
    Ok(())
}

/// Lignes « Prévu » de la liste : ces tables n'existent pas encore. Le jour où l'une est créée, ce test échoue tant que
/// l'effacement ne la traite pas (et son test `ac_p2_t8b_erasure_*` n'est pas écrit).
#[tokio::test]
async fn ac_p2_t8b_erasure_planned_tables_absent() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let present = texts(
        &pool,
        "SELECT name FROM unnest(ARRAY['ai_feedback', 'kb_feedback']) AS name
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

/// Colonnes des tables liées à une personne (clés étrangères suivies depuis `contacts`) qui ne portent jamais ce qu'elle
/// a écrit : codes, langues, réglages de l'outil, titres de l'équipe, empreintes. En ajouter une ici, c'est dire qu'elle
/// peut rester après un effacement (`conversations.bot_from` part quand même : `ac_p2_t8_erasure_takes_the_bot_step`).
const NOT_PERSONAL: &str = "ai_run_sources.kind ai_run_sources.title ai_runs.lang ai_runs.model ai_runs.proposal ai_runs.reason \
    ai_tags.model ai_texts.kind ai_texts.lang ai_texts.model ai_texts.read_mark ai_texts.reason \
    attachments.blob_sha256 attachments.rendered_sha256 attachments.sniffed_mime \
    bot_list_entries.bot_at bot_list_entries.locale bot_list_entries.status contact_form_replies.key_sha256 contact_form_replies.request_sha256 contacts.locale \
    conversation_events.actor_kind conversation_events.payload conversation_events.type \
    conversations.bot_from conversations.language conversations.product conversations.status_by_kind \
    conversations.topic email_meta.category email_meta.message_id_hash email_meta.raw_sha256 email_meta.suspicion \
    inbound_outcomes.outcome inbound_outcomes.refuse_reason inbound_outcomes.sender_sha256 \
    messages.language messages.raw_blob_sha256 outbound_emails.raw_sha256 \
    outbox.idempotency_key outbox.language outbox.send_error outbox.signatures outbox.tool_name \
    reply_actions.assign reply_actions.status reply_files.blob_sha256 reply_files.sniffed_mime tracking_tokens.token_hash";

/// Colonnes de texte, de JSON ou d'octets des tables liées à une personne, lues dans le schéma : (colonne, porte « nadia » ?).
const PERSON_COLUMNS: &str = "WITH RECURSIVE linked (id) AS (
       SELECT 'public.contacts'::regclass::oid
       UNION SELECT k.conrelid FROM pg_constraint k JOIN linked l ON k.confrelid = l.id WHERE k.contype = 'f')
     SELECT c.relname || '.' || a.attname,
            strpos(query_to_xml(format(CASE WHEN y.typname = 'bytea' THEN 'SELECT encode(%I, ''escape'') FROM public.%I'
                                            ELSE 'SELECT %I::text FROM public.%I' END, a.attname, c.relname), true, false, '')::text, 'nadia') > 0
     FROM linked l JOIN pg_class c ON c.oid = l.id JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
     JOIN pg_type y ON y.oid = a.atttypid LEFT JOIN pg_type item ON item.oid = y.typelem AND y.typcategory = 'A'
     WHERE coalesce(item.typname, y.typname) IN ('text', 'varchar', 'citext', 'json', 'jsonb', 'bytea', 'xml') ORDER BY 1";

/// INV-7 : les colonnes viennent du schéma, pas d'une liste. Une colonne nouvelle, dans une table liée à une personne,
/// fait échouer ce test tant qu'elle n'est ni remplie ici (donc vue effacée) ni rangée dans `NOT_PERSONAL`.
#[tokio::test]
async fn ac_p2_t8b_inv7_every_column_of_a_person_is_erased() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    // Ce que le jeu commun laisse vide.
    sqlx::raw_sql(
        "UPDATE contacts SET former_names = '{nadia-avant}' WHERE display_name = 'nadia-nom';
         UPDATE conversations SET reply_email = 'nadia-perso@example.net', bot_path = '{nadia}'
          WHERE subject = 'nadia-sujet';
         UPDATE attachments SET declared_mime = 'image/nadia', thumbnail = 'nadia-vignette' WHERE filename = 'nadia-photo.png';
         UPDATE email_meta SET to_addresses = to_addresses || '{nadia-pro@example.org}' WHERE from_address = 'nadia-perso@example.net';
         UPDATE bot_list_entries SET note = 'nadia-suivi' WHERE id = '0190a8f0-0000-7000-8000-000000000411';
         INSERT INTO ai_texts (kind, conversation_id, message_id, requested_by, requested_at, lang, source)
           SELECT 'reply', conversation_id, id, '0190a8f0-0000-7000-8000-0000000000a1', now(), 'ar', 'nadia-reponse'
             FROM messages WHERE body_text = 'nadia-texte'",
    )
    .execute(&pool)
    .await?;
    let columns: Vec<(String, bool)> = sqlx::query_as(PERSON_COLUMNS).fetch_all(&pool).await?;
    let unfilled: Vec<&str> = columns.iter().filter(|(_, hers)| !hers).map(|(name, _)| name.as_str()).collect();
    let judged: Vec<&str> = NOT_PERSONAL.split_whitespace().collect();
    assert_eq!(unfilled, judged, "colonne à remplir ici, ou à ranger dans NOT_PERSONAL");

    erase(&pool, NADIA).await??;
    let columns: Vec<(String, bool)> = sqlx::query_as(PERSON_COLUMNS).fetch_all(&pool).await?;
    let left: Vec<&str> = columns.iter().filter(|(_, hers)| *hers).map(|(name, _)| name.as_str()).collect();
    assert_eq!(left, Vec::<&str>::new(), "colonnes que l'effacement oublie");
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
    // Un email en attente dans une autre boîte est peut-être d'elle : refus aussi.
    sqlx::raw_sql(
        "INSERT INTO inbound_outcomes (inbound_id, outcome, refuse_reason)
           SELECT id, 'refused', 'too_many_parts' FROM inbound_emails WHERE uid = 9;
         INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
           VALUES ('0190a8f0-0000-7000-8000-0000000000b2', 'autre@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-autre');
         INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
           VALUES ('0190a8f0-0000-7000-8000-0000000000b2', 'inbox', 1, 1, 'stored', decode(repeat('0a', 32), 'hex'), 1)",
    )
    .execute(&pool)
    .await?;
    assert!(matches!(erase(&pool, NADIA).await?, Err(ErasureError::Busy)));
    // Personne ne traite une boîte désactivée : son email ne bloque pas l'effacement pour toujours.
    sqlx::query("UPDATE mailboxes SET enabled = false WHERE address = 'autre@example.org'").execute(&pool).await?;
    assert_eq!(erase(&pool, NADIA).await??, ALONE);
    // Un email en échec définitif non plus : il a son issue, il est sorti de la file.
    sqlx::raw_sql(
        "UPDATE mailboxes SET enabled = true WHERE address = 'autre@example.org';
         INSERT INTO inbound_outcomes (inbound_id, outcome) SELECT inbound_id, 'failed' FROM inbound_queue",
    )
    .execute(&pool)
    .await?;
    assert_eq!(erase(&pool, KARIM).await??, ALONE);
    Ok(())
}

/// P1-T9b3 : une copie en attente de dépôt dans « Envoyés » ne retient pas l'effacement et ne partira plus, même si son
/// travailleur a disparu ; un dépôt en cours fait attendre l'effacement. La copie d'un autre contact reste.
#[tokio::test]
async fn ac_p1_t9b_erasure_cancels_a_waiting_copy() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::raw_sql(
        "INSERT INTO outbox (kind, idempotency_key, payload, message_id) VALUES
           ('sent_copy', 'sent_copy:f1', '{}', '0190a8f0-0000-7000-8000-0000000002f1'),
           ('sent_copy', 'sent_copy:f4', '{}', '0190a8f0-0000-7000-8000-0000000002f4')",
    )
    .execute(&pool)
    .await?;
    let lease = |offset: i64| {
        sqlx::query("UPDATE outbox SET attempts = 1, lease_until = 'epoch'::timestamptz + $1 * interval '1 second' WHERE kind = 'sent_copy'")
            .bind(NOW + offset)
            .execute(&pool)
    };
    lease(1).await?;
    assert!(matches!(erase(&pool, NADIA).await?, Err(ErasureError::Busy)), "dépôt en cours");
    lease(0).await?;
    assert_eq!(erase(&pool, NADIA).await??, ALONE);
    let lines = "SELECT concat_ws('|', idempotency_key, cancelled_at IS NOT NULL, sent_at IS NOT NULL) FROM outbox
                 WHERE kind = 'sent_copy' ORDER BY 1";
    assert_eq!(texts(&pool, lines).await?, ["sent_copy:f1|t|f", "sent_copy:f4|f|f"]);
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
    // Relecture de sécurité de la PR 299 : se marquer « effacé » pour vider Karim, puis se remettre en service.
    const MARK: &str = "UPDATE contacts SET erased_at = now(), display_name = NULL, notes = NULL, mosque_ref = NULL
                        WHERE id = '0190a8f0-0000-7000-8000-0000000000c2'";
    const BLANK: &str = "UPDATE email_meta SET from_address = '', to_addresses = '{}', rfc_message_id = NULL,
                           in_reply_to = NULL, references_ids = '{}', auth_results = '{}'
                         WHERE message_id_pk = '0190a8f0-0000-7000-8000-0000000002e4'";
    const UNMARK: &str = "UPDATE contacts SET erased_at = NULL WHERE id = '0190a8f0-0000-7000-8000-0000000000c2'";
    const ONE_REQUEST: &str = "WITH marked AS (UPDATE contacts SET erased_at = now(), display_name = NULL, notes = NULL,
                                 mosque_ref = NULL WHERE id = '0190a8f0-0000-7000-8000-0000000000c2' RETURNING id),
                               blanked AS (DELETE FROM attachments WHERE message_id = '0190a8f0-0000-7000-8000-0000000002e4'
                                 RETURNING id)
                               UPDATE email_meta SET from_address = '', to_addresses = '{}', rfc_message_id = NULL,
                                 in_reply_to = NULL, references_ids = '{}', auth_results = '{}'
                               WHERE message_id_pk = '0190a8f0-0000-7000-8000-0000000002e4'";
    for attempt in [
        vec![ONE_REQUEST],
        vec![ONE_REQUEST, UNMARK],
        vec![MARK, BLANK],
        vec![MARK, BLANK, UNMARK],
        vec![
            "UPDATE conversations SET contact_id = '0190a8f0-0000-7000-8000-0000000000c1' WHERE id = '0190a8f0-0000-7000-8000-0000000000d2'",
        ],
        vec![
            "UPDATE contact_emails SET contact_id = '0190a8f0-0000-7000-8000-0000000000c1' WHERE email = 'karim-perso@example.net'",
        ],
        vec![
            "UPDATE messages SET author_contact_id = '0190a8f0-0000-7000-8000-0000000000c1' WHERE id = '0190a8f0-0000-7000-8000-0000000002e4'",
        ],
        vec!["UPDATE contacts SET erased_at = NULL WHERE id = '0190a8f0-0000-7000-8000-0000000000c1'"],
        vec![
            "INSERT INTO contact_erasures (contact_id, erased_at) VALUES ('0190a8f0-0000-7000-8000-0000000000c2', now())",
        ],
        // Sur une ligne effacée, seules les valeurs vides s'écrivent.
        vec![
            "UPDATE email_meta SET from_address = 'x@example.org' WHERE message_id_pk = '0190a8f0-0000-7000-8000-0000000002e1'",
        ],
    ] {
        assert!(in_tx(&pool, &attempt).await?.is_some(), "app_rw : {attempt:?}");
    }
    let karim = personal_data_left(&pool, None, "karim").await?;
    for table in ["public.contacts", "public.attachments", "public.email_meta"] {
        assert!(karim.iter().any(|t| t == table), "Karim garde {table}");
    }
    let erased: Vec<String> =
        sqlx::query_scalar("SELECT id::text FROM contacts WHERE erased_at IS NOT NULL").fetch_all(&pool).await?;
    assert_eq!(erased, [NADIA]);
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
        // Aucun message, de quelque genre, dans une demande effacée (relecture de sécurité de la PR 299).
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text) VALUES ('0190a8f0-0000-7000-8000-0000000000d1', 'inbound', '0190a8f0-0000-7000-8000-0000000000c2', 'x')",
        "INSERT INTO messages (conversation_id, kind, body_text) VALUES ('0190a8f0-0000-7000-8000-0000000000d1', 'system', 'x')",
        // Aucune demande neuve, même d'un autre contact, qui suit une demande effacée.
        "INSERT INTO conversations (contact_id, channel, status, status_since, previous_conversation_id) VALUES ('0190a8f0-0000-7000-8000-0000000000c2', 'email', 'open', now(), '0190a8f0-0000-7000-8000-0000000000d1')",
        // Aucune pièce jointe sur le message d'un contact effacé (seconde relecture de sécurité de la PR 299).
        "INSERT INTO attachments (message_id, blob_sha256, filename, sniffed_mime, size_bytes, expires_at) VALUES ('0190a8f0-0000-7000-8000-0000000002e1', decode(repeat('f3', 32), 'hex'), 'x.pdf', 'application/pdf', 1, now())",
    ] {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, refused, "app_rw : {sql}");
    }
    let allowed = [
        "INSERT INTO contact_emails (email, contact_id) VALUES ('nadia-perso@example.net', '0190a8f0-0000-7000-8000-0000000000c2')",
        "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text) VALUES ('0190a8f0-0000-7000-8000-0000000000d2', 'inbound', '0190a8f0-0000-7000-8000-0000000000c2', 'x')",
        "INSERT INTO attachments (message_id, blob_sha256, filename, sniffed_mime, size_bytes, expires_at) VALUES ('0190a8f0-0000-7000-8000-0000000002e4', decode(repeat('f3', 32), 'hex'), 'x.pdf', 'application/pdf', 1, now())",
    ];
    for sql in allowed {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, None, "app_rw : {sql}");
    }
    Ok(())
}

/// Rien ne se réécrit dans une demande effacée : brouillon, fichier joint, sujet, attributs, corps d'un message. Le
/// refus arrive à l'application comme une erreur typée, « demande effacée ».
#[tokio::test]
async fn ac_p2_t8b_erased_request_frozen() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    for sql in [
        "INSERT INTO drafts (conversation_id, agent_id, body, base_version, updated_at) VALUES ('0190a8f0-0000-7000-8000-0000000000d1', '0190a8f0-0000-7000-8000-0000000000a1', 'x', 0, now())",
        "INSERT INTO reply_files (conversation_id, agent_id, blob_sha256, filename, sniffed_mime, size_bytes, created_at) VALUES ('0190a8f0-0000-7000-8000-0000000000d1', '0190a8f0-0000-7000-8000-0000000000a1', decode(repeat('f2', 32), 'hex'), 'x.pdf', 'application/pdf', 1, now())",
        "UPDATE conversations SET subject = 'x' WHERE id = '0190a8f0-0000-7000-8000-0000000000d1'",
        "UPDATE conversations SET attributes = '{\"a\": 1}' WHERE id = '0190a8f0-0000-7000-8000-0000000000d1'",
        "UPDATE messages SET body_text = 'x' WHERE id = '0190a8f0-0000-7000-8000-0000000002e1'",
        "UPDATE messages SET body_html_clean = '<p>x</p>' WHERE id = '0190a8f0-0000-7000-8000-0000000002f2'",
        "UPDATE messages SET body_new_text = 'x' WHERE id = '0190a8f0-0000-7000-8000-0000000002e8'",
    ] {
        assert_eq!(in_tx(&pool, &[sql]).await?.as_deref(), Some("55000"), "app_rw : {sql}");
    }
    // Le reste de la demande vit encore (statut, priorité) ; Karim écrit dans la sienne.
    for sql in [
        "UPDATE conversations SET priority = priority, subject = '' WHERE id = '0190a8f0-0000-7000-8000-0000000000d1'",
        "UPDATE conversations SET subject = 'karim-autre' WHERE id = '0190a8f0-0000-7000-8000-0000000000d2'",
        "UPDATE messages SET body_text = 'karim-autre' WHERE id = '0190a8f0-0000-7000-8000-0000000002e4'",
    ] {
        assert_eq!(in_tx(&pool, &[sql]).await?, None, "app_rw : {sql}");
    }
    let refused = sqlx::query("UPDATE conversations SET subject = 'x' WHERE id = $1::uuid")
        .bind(NADIA_CONV)
        .execute(&pool)
        .await
        .err()
        .ok_or("refus attendu")?;
    let refused = RepoError::from(refused);
    assert!(matches!(refused, RepoError::Erased));
    assert!(refused.is_transient(), "repris au passage suivant");
    // Toute autre erreur garde son code.
    let other = sqlx::query("SELECT 1 / 0").execute(&pool).await.err().ok_or("erreur attendue")?;
    assert!(matches!(RepoError::from(other), RepoError::Database { sqlstate: Some(code) } if code == "22012"));
    Ok(())
}

/// Un email qui cite une demande effacée (numéro, jeton, en-têtes) ne s'y rattache pas : il ouvre une demande neuve.
#[tokio::test]
async fn ac_p2_t8b_mail_for_erased_request_opens_new() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let number: i64 = sqlx::query_scalar("SELECT number FROM conversations WHERE id = $1::uuid")
        .bind(NADIA_CONV)
        .fetch_one(&pool)
        .await?;
    let number = ConversationNumber::new(u64::try_from(number)?)?;
    let conversation = ConversationId::parse(NADIA_CONV)?;
    let headers = ["<nadia-id@example.net>".to_owned()];
    let lookup = async || -> TestResult<ThreadDecision> {
        let mut conn = pool.acquire().await?;
        let found =
            store::ingest::thread_index(&mut conn, TokenCheck::Valid(conversation), &headers, Some(number), None)
                .await?;
        Ok(resolve_thread(&found.input, &found.known))
    };
    assert!(matches!(lookup().await?, ThreadDecision::Attach { .. }), "avant l'effacement, rattaché");
    erase(&pool, NADIA).await??;
    assert_eq!(lookup().await?, ThreadDecision::New);
    Ok(())
}

/// Ré-authentification « clé » (D3) consommée dans la transaction : sans elle, ou avec un autre jeton ou la clé d'une
/// autre personne, ou déjà servie, rien ne change. Le rejeu de la liste n'en a pas besoin (`jobs/tests/erasure.rs`).
#[tokio::test]
async fn ac_p2_t8b_erasure_requires_reauth() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let session = admin_session();
    let cap = admin_cap()?;
    assert!(matches!(erase_with(&pool, &cap, None, NADIA).await?, Err(ErasureError::Reauth)));
    reauthenticate_admin(&pool, NADIA, NOW * 1_000_000).await?;
    let other = [0xe2; 32];
    let wrong = Some(ErasureReauth { session: &session, token: &other, apart: &[], merged: &[] });
    assert!(matches!(erase_with(&pool, &cap, wrong, NADIA).await?, Err(ErasureError::Reauth)));
    let aside = Some(ErasureReauth { session: &session, token: &ERASE_TOKEN, apart: &[], merged: &[] });
    let refused = erase_with(&pool, &cap, aside, KARIM).await?;
    assert!(matches!(refused, Err(ErasureError::Reauth)), "clé donnée pour une autre personne : {refused:?}");
    let good = || Some(ErasureReauth { session: &session, token: &ERASE_TOKEN, apart: &[], merged: &[] });
    assert_eq!(erase_with(&pool, &cap, good(), NADIA).await??, ALONE);
    assert!(matches!(erase_with(&pool, &cap, good(), NADIA).await?, Err(ErasureError::Reauth)), "déjà servie");
    let erased: Vec<String> =
        sqlx::query_scalar("SELECT id::text FROM contacts WHERE erased_at IS NOT NULL").fetch_all(&pool).await?;
    assert_eq!(erased, [NADIA]);
    Ok(())
}

fn sha(byte: u8) -> RawSha256 {
    RawSha256::from_bytes([byte; 32])
}

/// Ce que la tâche `effacement` lit et écrit en base : identifiants à copier dans la liste, contacts à effacer de
/// nouveau (ordre de la liste, sans doublon), contenus à supprimer, et la suppression elle-même sous verrou.
#[tokio::test]
async fn ac_p2_t8b_erasure_job_queries() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    let nadia = ContactId::parse(NADIA)?;
    assert_eq!(erasure::unlisted(&pool).await?, [nadia]);
    let later = Timestamp::from_unix_micros(NOW * 1_000_000 + 7)?;
    erasure::mark_listed(&pool, &[nadia], later).await?;
    assert_eq!(erasure::unlisted(&pool).await?, Vec::<ContactId>::new());
    let listed: i64 = sqlx::query_scalar(
        "SELECT ((extract(epoch FROM listed_at) * 1000000)::bigint) FROM contact_erasures WHERE contact_id = $1::uuid",
    )
    .bind(NADIA)
    .fetch_one(&pool)
    .await?;
    assert_eq!(listed, NOW * 1_000_000 + 7);
    // Ordre de la liste (pas celui des identifiants), sans doublon ; effacés et inconnus écartés.
    let third = ContactId::parse("0190a8f0-0000-7000-8000-0000000000c3")?;
    sqlx::query("INSERT INTO contacts (id) VALUES ($1::uuid)").bind(third.to_string()).execute(&pool).await?;
    let karim = ContactId::parse(KARIM)?;
    let unknown = ContactId::parse("0190a8f0-0000-7000-8000-0000000000c9")?;
    assert_eq!(erasure::not_erased(&pool, &[third, nadia, unknown, karim, third]).await?, [third, karim]);
    assert_eq!(erasure::due_blobs(&pool).await?, [sha(0x01), sha(0x02), sha(0xa1), sha(0xa2), sha(0xa3), sha(0xf1)]);
    // Contenu encore utile (pièce jointe de Karim) : gardé, ligne retirée. Inutile : supprimé. Échec : la ligne reste.
    let deleted = std::sync::Mutex::new(Vec::new());
    let record = async |sha: RawSha256| -> Result<(), RepoError> {
        deleted.lock().map_err(|_| RepoError::Corrupt)?.push(sha);
        Ok(())
    };
    erasure::clean_blob(&pool, sha(0xa3), record).await?;
    erasure::clean_blob(&pool, sha(0xa1), record).await?;
    let failed = erasure::clean_blob(&pool, sha(0xa2), async |_| Err::<(), _>(RepoError::Corrupt)).await;
    assert!(matches!(failed, Err(RepoError::Corrupt)));
    assert_eq!(*deleted.lock().map_err(|_| "verrou")?, [sha(0xa1)]);
    assert_eq!(erasure::due_blobs(&pool).await?, [sha(0x01), sha(0x02), sha(0xa2), sha(0xf1)]);
    Ok(())
}

/// Deux fiches « ombres » de Nadia (emails dont DMARC a échoué : sans adresse vérifiée), l'une par son adresse non
/// vérifiée, l'autre par l'expéditeur d'un de ses messages ; une fiche sans lien.
const SHADOWS: &str = "
INSERT INTO contacts (id, display_name, unverified_email) VALUES
  ('0190a8f0-0000-7000-8000-0000000000c3', 'nadia-ombre', 'NADIA-PERSO@example.net'),
  ('0190a8f0-0000-7000-8000-0000000000c4', 'nadia-ombre-2', NULL),
  ('0190a8f0-0000-7000-8000-0000000000c6', 'sans-lien', 'autre@example.net');
INSERT INTO conversations (id, contact_id, mailbox_id, channel, status, status_since, subject) VALUES
  ('0190a8f0-0000-7000-8000-0000000000d4', '0190a8f0-0000-7000-8000-0000000000c4', '0190a8f0-0000-7000-8000-0000000000b1',
   'email', 'open', now(), 'nadia-sujet-ombre');
INSERT INTO messages (id, conversation_id, kind, author_contact_id, body_text) VALUES
  ('0190a8f0-0000-7000-8000-0000000002e9', '0190a8f0-0000-7000-8000-0000000000d4', 'inbound',
   '0190a8f0-0000-7000-8000-0000000000c4', 'nadia-texte-ombre');
INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, to_addresses, auth_results, category) VALUES
  ('0190a8f0-0000-7000-8000-0000000002e9', decode(repeat('e9', 32), 'hex'), decode(repeat('09', 32), 'hex'),
   'nadia-pro@example.org', '{support@example.org}', '{}', 'human');
";

/// Fiches de la même personne (P2-T8b1-suite) : les ombres, notées avec elle, partent à la suite, chacune avec sa ligne d'audit ; une
/// fiche sans lien reste.
#[tokio::test]
async fn ac_p2_t8b_erasure_linked_shadow_contacts() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::raw_sql(SHADOWS).execute(&pool).await?;
    assert_eq!(erase(&pool, NADIA).await??, followed_by(2));
    follow_up(&pool).await?;
    assert_eq!(personal_data_left(&pool, None, "nadia").await?, Vec::<String>::new());
    let erased =
        texts(&pool, "SELECT right(id::text, 2) FROM contacts WHERE erased_at IS NOT NULL ORDER BY id").await?;
    assert_eq!(erased, ["c1", "c3", "c4"]);
    let audit =
        texts(&pool, "SELECT concat_ws('|', action, right(target, 2), details) FROM audit.audit_log ORDER BY seq")
            .await?;
    assert_eq!(
        audit,
        ["contact.erased|c1|{\"linked\": 2}", "contact.erasure.followup|c3|{}", "contact.erasure.followup|c4|{}"]
    );
    let kept =
        texts(&pool, "SELECT display_name FROM contacts WHERE id = '0190a8f0-0000-7000-8000-0000000000c6'").await?;
    assert_eq!(kept, ["sans-lien"]);
    Ok(())
}

/// Une autre fiche liée qui a ses propres adresses vérifiées : refus sans rien changer, en la nommant.
#[tokio::test]
async fn ac_p2_t8b_erasure_refused_with_linked_verified_contact() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::raw_sql(
        "INSERT INTO contacts (id, unverified_email) VALUES ('0190a8f0-0000-7000-8000-0000000000c5', 'nadia-pro@example.org');
         INSERT INTO contact_emails (email, contact_id) VALUES ('v@example.org', '0190a8f0-0000-7000-8000-0000000000c5')",
    )
    .execute(&pool)
    .await?;
    let refused = erase(&pool, NADIA).await?;
    let linked = ContactId::parse("0190a8f0-0000-7000-8000-0000000000c5")?;
    assert!(matches!(refused, Err(ErasureError::Linked(ref ids)) if ids == &[linked]), "{refused:?}");
    let erased: i64 =
        sqlx::query_scalar("SELECT count(*) FROM contacts WHERE erased_at IS NOT NULL").fetch_one(&pool).await?;
    assert_eq!(erased, 0);
    Ok(())
}

/// L'écran (P2-T8b2) dit qui et combien, sans rien changer ; une fiche liée montrée à l'agent n'empêche plus d'effacer :
/// elle reste entière, et le nombre de fiches laissées est à l'audit. Une fiche liée pas encore vue fait refuser.
#[tokio::test]
async fn ac_p2_t8b_erasure_spares_the_linked_contacts_shown() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let number: i64 = sqlx::query_scalar("SELECT number FROM conversations WHERE id = $1::uuid")
        .bind(NADIA_CONV)
        .fetch_one(&pool)
        .await?;
    let number = ConversationNumber::new(u64::try_from(number)?)?;
    let preview = async || -> TestResult<Preview> {
        let mut conn = pool.acquire().await?;
        sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
        let seen = erasure::preview(&mut conn, &admin_cap()?, number).await?;
        sqlx::query("RESET ROLE").execute(&mut *conn).await?;
        Ok(seen.ok_or("demande inconnue")?)
    };
    let alone = Preview {
        contact: ContactId::parse(NADIA)?,
        erased: false,
        name: Some("nadia-nom".into()),
        addresses: vec![("nadia-perso@example.net".into(), false), ("nadia-pro@example.org".into(), false)],
        conversations: 1,
        messages: 4,
        by_others: 0,
        elsewhere: 1,
        files: 3,
        following: 0,
        merged: Vec::new(),
        apart: Vec::new(),
    };
    assert_eq!(preview().await?, alone);
    sqlx::raw_sql(
        "INSERT INTO contacts (id, unverified_email) VALUES ('0190a8f0-0000-7000-8000-0000000000c5', 'nadia-pro@example.org'),
           ('0190a8f0-0000-7000-8000-0000000000c6', 'nadia-pro@example.org');
         INSERT INTO contact_emails (email, contact_id) VALUES ('v@example.org', '0190a8f0-0000-7000-8000-0000000000c5')",
    )
    .execute(&pool)
    .await?;
    let other = ContactId::parse("0190a8f0-0000-7000-8000-0000000000c5")?;
    let seen = preview().await?;
    assert_eq!(seen, Preview { following: 1, apart: vec![(other, None)], ..alone });

    let session = admin_session();
    let shadow = ContactId::parse("0190a8f0-0000-7000-8000-0000000000c6")?;
    for (apart, expected) in [
        (vec![ContactId::parse(KARIM)?], None),
        (vec![other, shadow], None),
        (vec![other], Some(Links { following: 1, kept: 1 })),
    ] {
        reauthenticate_admin(&pool, NADIA, NOW * 1_000_000).await?;
        let reauth = Some(ErasureReauth { session: &session, token: &ERASE_TOKEN, apart: &apart, merged: &[] });
        let done = erase_with(&pool, &admin_cap()?, reauth, NADIA).await?;
        assert_eq!(done.ok(), expected.map(Erased::Now));
    }
    let left = texts(&pool, "SELECT right(id::text, 2) FROM contacts WHERE erased_at IS NULL ORDER BY id").await?;
    assert_eq!(left, ["c2", "c5", "c6"], "c6 suit, par la tâche `effacement`");
    let after = preview().await?;
    assert_eq!((after.erased, after.name, after.addresses.len(), after.files), (true, None, 0, 0));
    Ok(())
}

/// L'écran montre d'où vient l'adresse : celle d'un email dont DMARC échoue n'est qu'annoncée, et la fiche qui la possède
/// est montrée, puis reste. Une adresse n'est prouvée que si tous ses emails le sont, ou si elle est vérifiée.
#[tokio::test]
async fn ac_p2_t8b_erasure_preview_tells_announced_from_proven() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let spoofed = forged(&pool, 0x11, "Karim-Perso@example.net").await?;
    let preview = async |contact: &str| -> TestResult<Preview> {
        let mut conn = pool.acquire().await?;
        let number: i64 = sqlx::query_scalar("SELECT number FROM conversations WHERE contact_id = $1::uuid")
            .bind(contact)
            .fetch_one(&mut *conn)
            .await?;
        let number = ConversationNumber::new(u64::try_from(number)?)?;
        Ok(erasure::preview(&mut conn, &admin_cap()?, number).await?.ok_or("demande inconnue")?)
    };
    let seen = preview(&spoofed).await?;
    assert_eq!(seen.addresses, [("Karim-Perso@example.net".to_owned(), false)]);
    let karim: i64 = sqlx::query_scalar("SELECT number FROM conversations WHERE contact_id = $1::uuid")
        .bind(KARIM)
        .fetch_one(&pool)
        .await?;
    assert_eq!(seen.apart, [(ContactId::parse(KARIM)?, Some(karim))]);
    assert_eq!(preview(KARIM).await?.by_others, 1, "nadia a écrit chez karim");

    let address = "karim-perso@example.net".to_owned();
    let pass = r#"{"dmarc": "pass", "dmarc_from": "example.net"}"#;
    for (auth, suspicion, status, proven) in [
        (pass, "{}", "unverified", true),
        (r#"{"dmarc": "none", "dmarc_from": "example.net"}"#, "{}", "unverified", false),
        (r#"{"dmarc": "pass", "dmarc_from": "example.org"}"#, "{}", "unverified", false),
        (pass, "{ambiguous_from}", "unverified", false),
        ("{}", "{}", "verified", true),
    ] {
        sqlx::query(
            "WITH e AS (UPDATE contact_emails SET status = $3::text::email_status WHERE email = 'karim-perso@example.net')
             UPDATE email_meta SET auth_results = $1::jsonb, suspicion = $2::text[]
              WHERE message_id_pk = '0190a8f0-0000-7000-8000-0000000002e4'",
        )
        .bind(auth)
        .bind(suspicion.trim_matches(['{', '}']).split(',').filter(|s| !s.is_empty()).collect::<Vec<_>>())
        .bind(status)
        .execute(&pool)
        .await?;
        assert_eq!(preview(KARIM).await?.addresses, [(address.clone(), proven)], "{auth} {suspicion} {status}");
    }
    sqlx::query("UPDATE contact_emails SET status = 'unverified'").execute(&pool).await?;
    sqlx::query("UPDATE email_meta SET auth_results = $1::jsonb, suspicion = '{}'").bind(pass).execute(&pool).await?;
    let conversation = "0190a8f0-0000-7000-8000-0000000000d2";
    announced(&pool, 0x12, "0190a8f0-0000-7000-8000-0000000ee012", conversation, KARIM, &address).await?;
    assert_eq!(preview(KARIM).await?.addresses, [(address, false)], "un seul email sans preuve suffit au doute");
    Ok(())
}

/// Ligne « Boîte IMAP » : chaque brut purgé par l'effacement inscrit son empreinte ; un email de même empreinte
/// enregistré ensuite (boîte relue après une restauration d'avant son arrivée) est purgé aussitôt, son fichier mis de
/// côté ; une empreinte rejouée depuis la liste purge les bruts déjà là. Un autre brut n'est pas touché.
#[tokio::test]
async fn ac_p2_t8b_erasure_imap_mailbox() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    let erased = texts(&pool, "SELECT encode(substr(raw_sha256, 1, 1), 'hex') FROM erased_raws ORDER BY 1").await?;
    assert_eq!(erased, ["01", "02"]);
    assert_eq!(erasure::unlisted_raws(&pool).await?, [sha(0x01), sha(0x02)]);
    erasure::mark_raws_listed(&pool, &[sha(0x01)], at()?).await?;
    assert_eq!(erasure::unlisted_raws(&pool).await?, [sha(0x02)]);
    // Empreinte rejouée sans brut en base, puis le brut relu de la boîte, sous le rôle de l'application.
    assert_eq!(erasure::restore_raws(&pool, &[sha(0x0b), sha(0x0b), sha(0x01)], at()?).await?, 1);
    let refetch = "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
                   VALUES ('0190a8f0-0000-7000-8000-0000000000b1', 'inbox', 2, 1, 'stored', decode(repeat('0b', 32), 'hex'), 1),
                          ('0190a8f0-0000-7000-8000-0000000000b1', 'inbox', 2, 2, 'stored', decode(repeat('0c', 32), 'hex'), 1)";
    assert_eq!(in_tx(&pool, &[refetch]).await?, None);
    let purged = texts(
        &pool,
        "SELECT encode(substr(i.raw_sha256, 1, 1), 'hex') || '|' || EXISTS (SELECT 1 FROM inbound_purges p
                WHERE p.inbound_id = i.id AND p.reason = 'erasure') FROM inbound_emails i WHERE i.uid_validity = 2 ORDER BY 1",
    )
    .await?;
    assert_eq!(purged, ["0b|true", "0c|false"]);
    assert!(erasure::due_blobs(&pool).await?.contains(&sha(0x0b)));
    Ok(())
}

/// Après une restauration, une empreinte de la liste purge le brut déjà en base : remise, puis balayage.
#[tokio::test]
async fn ac_p2_t8b_erasure_restored_raw_purged() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    assert_eq!(erasure::restore_raws(&pool, &[sha(0x02)], at()?).await?, 1);
    assert_eq!(erasure::restore_raws(&pool, &[sha(0x02)], at()?).await?, 0, "déjà là");
    erasure::sweep_raws(&pool, at()?).await?;
    let purged =
        texts(&pool, "SELECT right(inbound_id::text, 3) || '|' || reason FROM inbound_purges ORDER BY 1").await?;
    assert_eq!(purged, ["102|erasure"]);
    let listed = texts(&pool, "SELECT (listed_at IS NOT NULL)::text FROM erased_raws").await?;
    assert_eq!(listed, ["true"], "déjà dans la liste");
    assert_eq!(erasure::due_blobs(&pool).await?, [sha(0x02)]);
    assert_eq!(erasure::revived(&pool, &[sha(0x02)]).await?, 0, "aucun message n'en vient");
    assert_eq!(erasure::revived(&pool, &[sha(0x01), sha(0x02), sha(0x04)]).await?, 2, "Nadia et Karim, en service");
    Ok(())
}

/// La clé de la liste : sous-clé HMAC-SHA-256 du secret (contexte `waqf:erasure-list:v1`), lignes `contact <uuid>` et
/// `raw <empreinte>` suivies de leur signature ; une ligne modifiée, mal signée ou d'une autre clé ne s'ouvre pas.
#[test]
fn ac_p2_t8b_erasure_list_key() -> TestResult {
    use hmac::{Hmac, KeyInit, Mac};
    let secret = [0x5a_u8; 32];
    let key = ListKey::derive_from_hex(&format!("{}\n", "5A".repeat(32)))?;
    assert_eq!(format!("{key:?}"), "ListKey(<masquée>)");
    let mut parent = <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(&secret)?;
    parent.update(b"waqf:erasure-list:v1");
    let subkey = parent.finalize().into_bytes();
    let signature = |body: &str| -> TestResult<String> {
        let mut mac = <Hmac<sha2::Sha256> as KeyInit>::new_from_slice(&subkey)?;
        mac.update(body.as_bytes());
        Ok(data_encoding::HEXLOWER.encode(&mac.finalize().into_bytes()))
    };
    let nadia = ListEntry::Contact(ContactId::parse(NADIA)?);
    let raw = ListEntry::Raw(sha(0xab));
    let contact_line = format!("contact {NADIA} {}", signature(&format!("contact {NADIA}"))?);
    assert_eq!(key.seal(nadia), contact_line);
    let raw_body = format!("raw {}", "ab".repeat(32));
    assert_eq!(key.seal(raw), format!("{raw_body} {}", signature(&raw_body)?));
    assert_eq!(key.open(&contact_line), Some(nadia));
    assert_eq!(key.open(&key.seal(raw)), Some(raw));
    let other = ListKey::derive_from_hex(&"a5".repeat(32))?;
    let forged_kind = format!("autre {NADIA} {}", signature(&format!("autre {NADIA}"))?);
    let short_raw = format!("raw abcd {}", signature("raw abcd")?);
    let bad_id = format!("contact x {}", signature("contact x")?);
    for line in [
        other.seal(nadia),
        contact_line.replace("c1 ", "c2 "),
        format!("contact {NADIA}"),
        format!("contact {NADIA} zz"),
        forged_kind,
        short_raw,
        bad_id,
        String::new(),
    ] {
        assert_eq!(key.open(&line), None, "{line}");
    }
    for bad in ["5a".repeat(31), "zz".repeat(32), String::new()] {
        assert!(ListKey::derive_from_hex(&bad).is_err(), "{bad}");
    }
    Ok(())
}

/// Une demande effacée ne se rattache pas à un contact en service pour être réécrite ensuite, ni un message d'elle ou
/// d'un contact effacé (seconde relecture de sécurité de la PR 299) : rattachement, puis sujet, brouillon, corps ; et
/// un email qui la cite ouvre toujours une demande neuve.
#[tokio::test]
async fn ac_p2_t8b_erased_request_not_reattached() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    const REATTACH: &str = "UPDATE conversations SET contact_id = '0190a8f0-0000-7000-8000-0000000000c2' WHERE id = '0190a8f0-0000-7000-8000-0000000000d1'";
    for attempt in [
        vec![REATTACH],
        vec![REATTACH, "UPDATE conversations SET subject = 'x' WHERE id = '0190a8f0-0000-7000-8000-0000000000d1'"],
        vec![
            REATTACH,
            "INSERT INTO drafts (conversation_id, agent_id, body, base_version, updated_at) VALUES ('0190a8f0-0000-7000-8000-0000000000d1', '0190a8f0-0000-7000-8000-0000000000a1', 'x', 0, now())",
        ],
    ] {
        assert_eq!(in_tx(&pool, &attempt).await?.as_deref(), Some("55000"), "app_rw : {attempt:?}");
    }
    // L'application n'a pas le droit de déplacer un message ; le déclencheur vaut pour tout rôle, rejoué ici en
    // propriétaire.
    for attempt in [
        [
            "UPDATE messages SET author_contact_id = '0190a8f0-0000-7000-8000-0000000000c2' WHERE id = '0190a8f0-0000-7000-8000-0000000002e8'",
            "UPDATE messages SET body_text = 'x' WHERE id = '0190a8f0-0000-7000-8000-0000000002e8'",
        ],
        [
            "UPDATE messages SET conversation_id = '0190a8f0-0000-7000-8000-0000000000d2' WHERE id = '0190a8f0-0000-7000-8000-0000000002f2'",
            "UPDATE messages SET body_text = 'x' WHERE id = '0190a8f0-0000-7000-8000-0000000002f2'",
        ],
    ] {
        let mut tx = pool.begin().await?;
        let mut refused = None;
        for sql in attempt {
            if let Err(error) = sqlx::query(sql).execute(&mut *tx).await {
                refused = code(&error);
                break;
            }
        }
        assert_eq!(refused.as_deref(), Some("55000"), "{attempt:?}");
    }
    // Pas même pour un autre rôle : le rattachement reste refusé, et un email qui cite la demande en ouvre une neuve.
    assert!(sqlx::query(REATTACH).execute(&pool).await.is_err());
    let number: i64 = sqlx::query_scalar("SELECT number FROM conversations WHERE id = $1::uuid")
        .bind(NADIA_CONV)
        .fetch_one(&pool)
        .await?;
    let number = ConversationNumber::new(u64::try_from(number)?)?;
    let mut conn = pool.acquire().await?;
    let found = store::ingest::thread_index(
        &mut conn,
        TokenCheck::Valid(ConversationId::parse(NADIA_CONV)?),
        &[],
        Some(number),
        None,
    )
    .await?;
    assert_eq!(resolve_thread(&found.input, &found.known), ThreadDecision::New);
    Ok(())
}

/// La garde des droits d'effacement vaut pour tout rôle sauf le propriétaire des migrations (et un superutilisateur,
/// qui peut de toute façon couper un déclencheur) : un autre compte membre de `app_rw` ne la contourne pas.
#[tokio::test]
async fn ac_p2_t8b_guard_holds_for_app_rw_members() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    // Rôle de test sans connexion, commun au serveur de test (créé une fois).
    sqlx::query(
        "DO $$ BEGIN CREATE ROLE erasure_probe NOLOGIN IN ROLE app_rw;
         EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$",
    )
    .execute(&pool)
    .await?;
    let mut conn = pool.acquire().await?;
    for sql in [
        "DELETE FROM attachments WHERE message_id = '0190a8f0-0000-7000-8000-0000000002e4'",
        "UPDATE email_meta SET from_address = '' WHERE message_id_pk = '0190a8f0-0000-7000-8000-0000000002e4'",
        "INSERT INTO inbound_purges (inbound_id, reason) VALUES ('0190a8f0-0000-7000-8000-000000000104', 'erasure')",
    ] {
        assert_eq!(
            as_role(&mut conn, "erasure_probe", sql).await?.as_deref(),
            Some(INSUFFICIENT_PRIVILEGE),
            "membre de app_rw : {sql}"
        );
    }
    Ok(())
}

/// Un effacement pris dans un conflit de verrou passager (interblocage, sérialisation, attente trop longue) est
/// « occupé » : rien n'a changé, la tâche ou l'agent réessaie.
#[tokio::test]
async fn ac_p2_t8b_lock_conflict_is_busy() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    reauthenticate_admin(&pool, NADIA, NOW * 1_000_000).await?;
    let session = admin_session();
    let hold = "UPDATE contacts SET notes = 'tenu' WHERE id = '0190a8f0-0000-7000-8000-0000000000c1'";
    // Attente trop longue (55P03).
    let mut holder = pool.acquire().await?;
    let mut held = holder.begin().await?;
    sqlx::query(hold).execute(&mut *held).await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET lock_timeout = '50ms'").execute(&mut *conn).await?;
    let reauth = Some(ErasureReauth { session: &session, token: &ERASE_TOKEN, apart: &[], merged: &[] });
    let busy = erasure::erase(&mut conn, &admin_cap()?, reauth, ContactId::parse(NADIA)?, at()?).await;
    assert!(matches!(busy, Err(ErasureError::Busy)), "{busy:?}");
    held.rollback().await?;
    // Sérialisation (40001) : la fiche change après la photo de la transaction d'effacement.
    reauthenticate_admin(&pool, NADIA, NOW * 1_000_000).await?;
    let mut held = holder.begin().await?;
    sqlx::query(hold).execute(&mut *held).await?;
    sqlx::query("SET lock_timeout = 0").execute(&mut *conn).await?;
    sqlx::query("SET SESSION CHARACTERISTICS AS TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *conn)
        .await?;
    let cap = admin_cap()?;
    let waiting = async {
        let reauth = Some(ErasureReauth { session: &session, token: &ERASE_TOKEN, apart: &[], merged: &[] });
        erasure::erase(&mut conn, &cap, reauth, ContactId::parse(NADIA)?, at()?).await.map_err(Into::into)
    };
    let release = async {
        wait_for_lock_waiters(&pool, 1).await?;
        held.commit().await?;
        TestResult::Ok(())
    };
    let (busy, released): (TestResult<Erased>, TestResult) = tokio::join!(waiting, release);
    released?;
    let busy = busy.err().ok_or("refus attendu")?;
    assert!(matches!(busy.downcast_ref::<ErasureError>(), Some(ErasureError::Busy)), "{busy:?}");
    let erased: i64 =
        sqlx::query_scalar("SELECT count(*) FROM contacts WHERE erased_at IS NOT NULL").fetch_one(&pool).await?;
    assert_eq!(erased, 0, "rien n'a changé");
    // Une erreur durable de la base n'est pas « occupé » : elle garde son code.
    sqlx::raw_sql(
        "CREATE FUNCTION test_refuse() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN RAISE EXCEPTION 'refus de test' USING ERRCODE = 'XX000'; END $$;
         CREATE TRIGGER test_refuse BEFORE UPDATE ON contacts FOR EACH ROW EXECUTE FUNCTION test_refuse();",
    )
    .execute(&pool)
    .await?;
    let durable = erase(&pool, NADIA).await?;
    assert!(
        matches!(&durable, Err(ErasureError::Store(RepoError::Database { sqlstate: Some(code) })) if code == "XX000"),
        "{durable:?}"
    );
    Ok(())
}

/// Attend que `count` sessions de la base de test attendent un verrou (au plus quelques secondes).
async fn wait_for_lock_waiters(pool: &PgPool, count: i64) -> TestResult {
    for _ in 0..500 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await?;
        if waiting >= count {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    Err("aucune session n'attend de verrou".into())
}

/// Interblocage rejoué à trois sessions (seconde relecture de sécurité de la PR 299) : l'effacement de Karim attend sa
/// seconde demande, tenue ailleurs ; une demande neuve qui suit la première arrive entre-temps. Verrous dans le même
/// ordre (demandes, puis contact) : l'effacement passe, la demande neuve est refusée.
#[tokio::test]
async fn ac_p2_t8b_erasure_no_deadlock_with_follow_up() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::query(
        "INSERT INTO conversations (id, contact_id, channel, status, status_since)
         VALUES ('0190a8f0-0000-7000-8000-0000000000d3', '0190a8f0-0000-7000-8000-0000000000c2', 'email', 'open', now())",
    )
    .execute(&pool)
    .await?;
    let mut holder = pool.acquire().await?;
    let mut held = holder.begin().await?;
    sqlx::query("SELECT 1 FROM conversations WHERE id = '0190a8f0-0000-7000-8000-0000000000d3' FOR UPDATE")
        .execute(&mut *held)
        .await?;
    let erasing = erase(&pool, KARIM);
    let follow_up = async {
        wait_for_lock_waiters(&pool, 1).await?;
        let refused = in_tx(
            &pool,
            &["INSERT INTO conversations (contact_id, channel, status, status_since, previous_conversation_id)
               VALUES ('0190a8f0-0000-7000-8000-0000000000c2', 'email', 'open', now(), '0190a8f0-0000-7000-8000-0000000000d2')"],
        );
        let release = async {
            wait_for_lock_waiters(&pool, 2).await?;
            held.commit().await?;
            TestResult::Ok(())
        };
        let (refused, released) = tokio::join!(refused, release);
        released?;
        refused
    };
    let (erased, refused) = tokio::join!(erasing, follow_up);
    assert_eq!(erased?.map_err(|e| format!("{e:?}"))?, ALONE);
    assert_eq!(refused?.as_deref(), Some("55000"));
    Ok(())
}

/// La langue d'un contact, gardée après l'effacement, n'est qu'un code de langue : jamais un texte libre où une donnée
/// personnelle survivrait (seconde relecture de sécurité de la PR 299).
#[tokio::test]
async fn ac_p2_t8b_contact_locale_is_a_code() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let mut conn = pool.acquire().await?;
    for (sql, refused) in [
        (
            "UPDATE contacts SET locale = 'karim-perso@example.net' WHERE id = '0190a8f0-0000-7000-8000-0000000000c2'",
            true,
        ),
        ("UPDATE contacts SET locale = 'fr-FR' WHERE id = '0190a8f0-0000-7000-8000-0000000000c2'", true),
        ("UPDATE contacts SET locale = 'ckb' WHERE id = '0190a8f0-0000-7000-8000-0000000000c2'", false),
        ("UPDATE contacts SET locale = NULL WHERE id = '0190a8f0-0000-7000-8000-0000000000c2'", false),
    ] {
        let expected = refused.then(|| CHECK_VIOLATION.to_owned());
        assert_eq!(common::sqlstate(sqlx::query(sql).execute(&mut *conn).await)?, expected, "{sql}");
    }
    Ok(())
}

/// Un email dont DMARC échoue, tel que la réception l'écrit (relecture de la PR 321) : une fiche sans aucune adresse, sa
/// demande, son message, et l'adresse annoncée dans `email_meta` seulement. `n` : identifiants et empreinte du brut.
async fn forged(pool: &PgPool, n: u8, from: &str) -> TestResult<String> {
    let id = |kind: &str| format!("0190a8f0-0000-7000-8000-0000000{kind}{n:02x}");
    let (contact, conversation, message) = (id("0ec"), id("0ed"), id("0ee"));
    sqlx::query("INSERT INTO contacts (id, display_name) VALUES ($1::uuid, 'nadia-ombre')")
        .bind(&contact)
        .execute(pool)
        .await?;
    sqlx::query(
        "INSERT INTO conversations (id, contact_id, mailbox_id, channel, status, status_since)
         VALUES ($1::uuid, $2::uuid, '0190a8f0-0000-7000-8000-0000000000b1', 'email', 'open', now())",
    )
    .bind(&conversation)
    .bind(&contact)
    .execute(pool)
    .await?;
    announced(pool, n, &message, &conversation, &contact, from).await?;
    Ok(contact)
}

/// Un message reçu de `contact` qui annonce l'adresse `from`.
async fn announced(pool: &PgPool, n: u8, message: &str, conversation: &str, contact: &str, from: &str) -> TestResult {
    let raw = [n; 32];
    sqlx::query(
        "INSERT INTO messages (id, conversation_id, kind, author_contact_id, body_text, raw_blob_sha256)
         VALUES ($1::uuid, $2::uuid, 'inbound', $3::uuid, 'texte annoncé', $4)",
    )
    .bind(message)
    .bind(conversation)
    .bind(contact)
    .bind(&raw[..])
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category)
         VALUES ($1::uuid, $2, $2, $3, '{}', 'human')",
    )
    .bind(message)
    .bind(&raw[..])
    .bind(from)
    .execute(pool)
    .await?;
    Ok(())
}

async fn erased_ids(pool: &PgPool) -> TestResult<Vec<String>> {
    texts(pool, "SELECT id::text FROM contacts WHERE erased_at IS NOT NULL ORDER BY id").await
}

/// Effacer une fiche sans adresse vérifiée part des adresses qu'annoncent ses messages : les autres fiches de la même
/// adresse (casse ignorée) partent avec elle, et le brut refusé de cette adresse. Un expéditeur illisible ne relie
/// personne.
#[tokio::test]
async fn ac_p2_t8b_erasure_shadow_by_announced_address() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let first = forged(&pool, 0x11, "partage@example.org").await?;
    let second = forged(&pool, 0x12, "PARTAGE@example.org").await?;
    let other = forged(&pool, 0x13, "autre@example.org").await?;
    let (bounce, bounce_too) =
        (forged(&pool, 0x14, "MAILER-DAEMON").await?, forged(&pool, 0x15, "MAILER-DAEMON").await?);
    sqlx::raw_sql(
        "INSERT INTO inbound_emails (id, mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes) VALUES
           ('0190a8f0-0000-7000-8000-000000000116', '0190a8f0-0000-7000-8000-0000000000b1', 'inbox', 3, 1, 'stored',
            decode(repeat('16', 32), 'hex'), 1);
         INSERT INTO inbound_outcomes (inbound_id, outcome, refuse_reason, sender_sha256) VALUES
           ('0190a8f0-0000-7000-8000-000000000116', 'refused', 'unparsable', sha256('partage@example.org'))",
    )
    .execute(&pool)
    .await?;
    assert_eq!(erase(&pool, &second).await??, followed_by(1));
    follow_up(&pool).await?;
    assert_eq!(erased_ids(&pool).await?, [first, second.clone()]);
    let purged = texts(&pool, "SELECT right(inbound_id::text, 3) FROM inbound_purges").await?;
    assert_eq!(purged, ["116"], "brut refusé de la même adresse");
    assert_eq!(erase(&pool, &bounce).await??, ALONE);
    let left = erased_ids(&pool).await?;
    assert!(!left.contains(&bounce_too) && !left.contains(&other), "{left:?}");
    Ok(())
}

/// Une adresse d'un tiers, usurpée par un email dont DMARC échoue : effacer la fiche de cet email aboutit et laisse le
/// tiers intact, et l'audit le dit sans l'adresse. Effacer le tiers lui-même emporte la fiche qui annonce son adresse.
#[tokio::test]
async fn ac_p2_t8b_erasure_never_takes_a_spoofed_third_party() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let first = forged(&pool, 0x11, "Karim-Perso@example.net").await?;
    let second = forged(&pool, 0x12, "karim-perso@example.net").await?;
    assert_eq!(erase(&pool, &first).await??, Erased::Now(Links { following: 0, kept: 1 }));
    assert_eq!(erased_ids(&pool).await?, std::slice::from_ref(&first));
    let audit = texts(&pool, "SELECT details::text FROM audit.audit_log WHERE action = 'contact.erased'").await?;
    assert_eq!(audit, ["{\"kept\": 1}"]);
    assert_eq!(erase(&pool, KARIM).await??, followed_by(1));
    follow_up(&pool).await?;
    assert_eq!(erased_ids(&pool).await?, [KARIM.to_owned(), first, second]);
    Ok(())
}

/// Une fiche sans adresse vérifiée qui a aussi écrit sous une autre adresse (message, ou adresse non vérifiée) est
/// peut-être une autre personne : refus en la nommant.
#[tokio::test]
async fn ac_p2_t8b_erasure_ambiguous_shadow_named() -> TestResult {
    for mixed_by_message in [true, false] {
        let (pool, _db) = testkit::db::fresh().await?;
        seed(&pool).await?;
        let shadow = forged(&pool, 0x11, "nadia-perso@example.net").await?;
        if mixed_by_message {
            let message = "0190a8f0-0000-7000-8000-0000000ee012";
            announced(&pool, 0x12, message, "0190a8f0-0000-7000-8000-00000000ed11", &shadow, "tiers@example.org")
                .await?;
        } else {
            sqlx::query("UPDATE contacts SET unverified_email = 'tiers@example.org' WHERE id = $1::uuid")
                .bind(&shadow)
                .execute(&pool)
                .await?;
        }
        let refused = erase(&pool, NADIA).await?;
        let named = ContactId::parse(&shadow)?;
        assert!(matches!(refused, Err(ErasureError::Linked(ref ids)) if ids == &[named]), "{refused:?}");
        assert!(erased_ids(&pool).await?.is_empty());
    }
    Ok(())
}

/// Fiche notée relue sous verrou : si elle reçoit une adresse à elle pendant l'attente, elle reste entière et n'attend
/// plus. Déjà effacée, sa ligne disparaît de même. Celle qui résiste passe derrière les autres.
#[tokio::test]
async fn ac_p2_t8b_followup_rechecked_under_lock() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let first = ContactId::parse(&forged(&pool, 0x11, "nadia-perso@example.net").await?)?;
    let second = ContactId::parse(&forged(&pool, 0x12, "nadia-perso@example.net").await?)?;
    assert_eq!(erase(&pool, NADIA).await??, followed_by(2));
    assert_eq!(erasure::followups(&pool).await?, [first, second]);
    let later = Timestamp::from_unix_micros((NOW + 60) * 1_000_000)?;
    erasure::postpone(&pool, first, later).await?;
    assert_eq!(erasure::followups(&pool).await?, [second, first]);
    let mut held = pool.begin().await?;
    sqlx::query("INSERT INTO contact_emails (email, contact_id) VALUES ('tiers@example.org', $1::uuid)")
        .bind(first.to_string())
        .execute(&mut *held)
        .await?;
    let release = async {
        wait_for_lock_waiters(&pool, 1).await?;
        held.commit().await?;
        TestResult::Ok(())
    };
    let (done, released) = tokio::join!(erase_followup(&pool, first), release);
    released?;
    assert_eq!(done?, Erased::Already);
    assert_eq!(erased_ids(&pool).await?, [NADIA.to_owned()]);
    assert_eq!(erasure::followups(&pool).await?, [second]);
    assert_eq!(erase_followup(&pool, second).await?, ALONE);
    sqlx::query("INSERT INTO erasure_followups VALUES ($1::uuid, now())")
        .bind(second.to_string())
        .execute(&pool)
        .await?;
    assert_eq!(erase_followup(&pool, second).await?, Erased::Already, "déjà effacée");
    assert!(erasure::followups(&pool).await?.is_empty());
    Ok(())
}

/// La rétention passe entre l'effacement et sa suite (P2-T8b4) : la fiche notée reste notée et entière, seul son vieux
/// brut est purgé ; puis elle est effacée et l'empreinte de ce brut est connue de l'effacement, comme les autres.
#[tokio::test]
async fn ac_p2_t8b_retention_before_a_followup_loses_nothing() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let shadow = ContactId::parse(&forged(&pool, 0x11, "nadia-perso@example.net").await?)?;
    sqlx::raw_sql(
        "INSERT INTO inbound_emails (id, mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
           VALUES ('0190a8f0-0000-7000-8000-000000000111', '0190a8f0-0000-7000-8000-0000000000b1', 'inbox', 3, 1, 'stored',
                   decode(repeat('11', 32), 'hex'), 1);
         INSERT INTO inbound_outcomes (inbound_id, outcome, message_id)
           VALUES ('0190a8f0-0000-7000-8000-000000000111', 'ingested', '0190a8f0-0000-7000-8000-00000000ee11');",
    )
    .execute(&pool)
    .await?;
    assert_eq!(erase(&pool, NADIA).await??, followed_by(1));
    let contact = "SELECT to_jsonb(c)::text FROM contacts c WHERE display_name = 'nadia-ombre'";
    let before = texts(&pool, contact).await?;
    let far = Timestamp::from_unix_micros((NOW + 3_650 * 86_400) * 1_000_000)?;
    store::retention::purge_raws(&pool, far, at()?, &mut store::retention::RawCursor::default()).await?;
    store::retention::purge_sent_files(&pool, far, at()?).await?;
    let raw = "SELECT reason::text FROM inbound_purges WHERE inbound_id = '0190a8f0-0000-7000-8000-000000000111'";
    assert_eq!(texts(&pool, raw).await?, ["retention"]);
    assert_eq!((texts(&pool, contact).await?.len(), texts(&pool, contact).await?), (1, before), "fiche entière");
    assert_eq!(erasure::followups(&pool).await?, [shadow]);
    assert_eq!(erase_followup(&pool, shadow).await?, ALONE);
    let known =
        "SELECT left(encode(raw_sha256, 'hex'), 2) FROM erased_raws WHERE raw_sha256 = decode(repeat('11', 32), 'hex')";
    assert_eq!(texts(&pool, known).await?, ["11"]);
    Ok(())
}

/// L'application n'inscrit pas l'empreinte du message d'un contact en service (elle purgerait son brut) : refusé par la
/// base, et sautée par la remise de la liste. Une empreinte sans message passe.
#[tokio::test]
async fn ac_p2_t8b_live_fingerprint_refused_for_app_rw() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    let live = "INSERT INTO erased_raws (raw_sha256) VALUES (decode(repeat('04', 32), 'hex'))";
    assert_eq!(in_tx(&pool, &[live]).await?.as_deref(), Some(INSUFFICIENT_PRIVILEGE));
    let free = "INSERT INTO erased_raws (raw_sha256) VALUES (decode(repeat('0d', 32), 'hex'))";
    assert_eq!(in_tx(&pool, &[free]).await?, None);
    assert_eq!(erasure::restore_raws(&pool, &[sha(0x04), sha(0x0e)], at()?).await?, 1);
    let purged = texts(&pool, "SELECT right(inbound_id::text, 3) FROM inbound_purges ORDER BY 1").await?;
    assert_eq!(purged, ["101", "102"], "le brut de Karim reste");
    Ok(())
}

/// Purges d'effacement d'avant 0094 : leurs empreintes sont reprises par la migration (son `INSERT … SELECT`, rejoué
/// ici) ; une purge de rétention ne l'est pas.
#[tokio::test]
async fn ac_p2_t8b_past_purges_backfilled() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::raw_sql(
        "ALTER TABLE inbound_purges DISABLE TRIGGER inbound_purges_erased_raw;
         INSERT INTO inbound_purges (inbound_id, reason) VALUES
           ('0190a8f0-0000-7000-8000-000000000102', 'erasure'), ('0190a8f0-0000-7000-8000-000000000104', 'retention');",
    )
    .execute(&pool)
    .await?;
    let migration = include_str!("../migrations/0094_erasure_followup.sql");
    let start = migration.find("INSERT INTO public.erased_raws (raw_sha256)\n  SELECT i.").ok_or("reprise absente")?;
    let backfill: &'static str = migration[start..].split_inclusive(';').next().ok_or("reprise")?;
    sqlx::raw_sql(backfill).execute(&pool).await?;
    assert_eq!(erasure::unlisted_raws(&pool).await?, [sha(0x02)]);
    Ok(())
}

/// File des emails à traiter (0093) : un brut effacé dès son enregistrement, balayé après coup ou purgé par l'effacement
/// d'un contact n'y est plus, le contrôle quotidien ne l'y remet pas, et le traitement ne le voit pas ; un autre attend
/// toujours.
#[tokio::test]
async fn ac_p2_t8b_erased_raw_leaves_the_queue() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let queued = "SELECT encode(substr(i.raw_sha256, 1, 1), 'hex') FROM inbound_queue q
                  JOIN inbound_emails i ON i.id = q.inbound_id ORDER BY 1";
    // Effacé dès son enregistrement (0b), balayé après coup (0c), étranger à tout effacement (0d).
    erasure::restore_raws(&pool, &[sha(0x0b)], at()?).await?;
    let arrive = "INSERT INTO inbound_emails (mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes)
                  SELECT '0190a8f0-0000-7000-8000-0000000000b1', 'inbox', 2, n, 'stored', decode(repeat(s, 32), 'hex'), 1
                    FROM (VALUES (1, '0b'), (2, '0c'), (3, '0d')) AS v (n, s)";
    assert_eq!(in_tx(&pool, &[arrive]).await?, None);
    assert_eq!(texts(&pool, queued).await?, ["0c", "0d"], "0b n'attend pas");
    erasure::restore_raws(&pool, &[sha(0x0c)], at()?).await?;
    erasure::sweep_raws(&pool, at()?).await?;
    assert_eq!(texts(&pool, queued).await?, ["0d"]);
    let later = Timestamp::from_unix_micros(4_000_000_000_000_000)?;
    assert_eq!(store::ingest::requeue_lost(&pool, later, 100).await?, 0, "rien de perdu");
    // Brut purgé par l'effacement d'un contact (02, refusé de Nadia, encore dans la file) : il en sort, et n'y revient pas
    // si son issue disparaît.
    sqlx::query("INSERT INTO inbound_outcomes (inbound_id, outcome) SELECT inbound_id, 'failed' FROM inbound_queue")
        .execute(&pool)
        .await?;
    sqlx::query(
        "INSERT INTO inbound_queue SELECT id, mailbox_id, received_at FROM inbound_emails
         WHERE raw_sha256 = decode(repeat('02', 32), 'hex')",
    )
    .execute(&pool)
    .await?;
    assert_eq!(erase(&pool, NADIA).await??, ALONE);
    assert!(texts(&pool, queued).await?.is_empty(), "02 n'attend plus");
    sqlx::query("DELETE FROM inbound_outcomes WHERE outcome = 'refused'").execute(&pool).await?;
    assert_eq!(store::ingest::requeue_lost(&pool, later, 100).await?, 0);
    let mailbox = domain::ids::MailboxId::parse("0190a8f0-0000-7000-8000-0000000000b1")?;
    assert!(store::ingest::pending(&mut *pool.acquire().await?, &[mailbox], 10).await?.is_empty());
    Ok(())
}

/// L'adresse non vérifiée de Nadia est en fait celle de Karim : elle ne relie personne. Nadia s'efface, avec la fiche qui
/// annonce sa propre adresse ; Karim et l'email sans preuve venu de son adresse restent entiers.
#[tokio::test]
async fn ac_p2_t8b_erasure_spares_another_contacts_address() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::query("UPDATE contacts SET unverified_email = 'Karim-Perso@example.net' WHERE id = $1::uuid")
        .bind(NADIA)
        .execute(&pool)
        .await?;
    let before = "SELECT concat_ws('|', c.display_name, c.notes, e.email) FROM contacts c JOIN contact_emails e
                    ON e.contact_id = c.id WHERE c.id = '0190a8f0-0000-7000-8000-0000000000c2' ORDER BY 1";
    let karim = texts(&pool, before).await?;
    let third = forged(&pool, 0x11, "karim-perso@example.net").await?;
    let hers = forged(&pool, 0x12, "nadia-perso@example.net").await?;
    assert_eq!(erase(&pool, NADIA).await??, Erased::Now(Links { following: 1, kept: 1 }));
    follow_up(&pool).await?;
    let erased = erased_ids(&pool).await?;
    assert_eq!(erased, [NADIA.to_owned(), hers]);
    assert!(!erased.contains(&third));
    assert_eq!(texts(&pool, before).await?, karim);
    let audit = texts(&pool, "SELECT details::text FROM audit.audit_log WHERE action = 'contact.erased'").await?;
    assert_eq!(audit, ["{\"kept\": 1, \"linked\": 1}"], "des nombres, aucune adresse");
    Ok(())
}

/// Un email usurpé traité pendant que l'effacement attend ses verrous part avec elle : les liens sont relus après.
#[tokio::test]
async fn ac_p2_t8b_mail_processed_while_erasure_waits_is_seen() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let mut held = pool.begin().await?;
    sqlx::query("SELECT 1 FROM contacts WHERE id = $1::uuid FOR UPDATE").bind(NADIA).execute(&mut *held).await?;
    let arrive = async {
        wait_for_lock_waiters(&pool, 1).await?;
        let late = forged(&pool, 0x11, "nadia-perso@example.net").await?;
        held.commit().await?;
        TestResult::Ok(late)
    };
    let (done, late) = tokio::join!(erase(&pool, NADIA), arrive);
    assert_eq!(done??, followed_by(1));
    follow_up(&pool).await?;
    assert_eq!(erased_ids(&pool).await?, [NADIA.to_owned(), late?]);
    Ok(())
}

/// L'email validé entre la lecture de la file et celle des fiches liées : la file est lue d'abord, donc ou bien il
/// attend encore (refus), ou bien sa fiche est déjà là. Rejoué en tenant la table de la file au moment de sa lecture.
#[tokio::test]
async fn ac_p2_t8b_queue_read_before_linked_contacts() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let mut held = pool.begin().await?;
    sqlx::query("LOCK TABLE inbound_queue IN ACCESS EXCLUSIVE MODE").execute(&mut *held).await?;
    let arrive = async {
        wait_for_lock_waiters(&pool, 1).await?;
        let late = forged(&pool, 0x11, "nadia-perso@example.net").await?;
        held.commit().await?;
        TestResult::Ok(late)
    };
    let (done, late) = tokio::join!(erase(&pool, NADIA), arrive);
    assert_eq!(done??, followed_by(1));
    follow_up(&pool).await?;
    assert_eq!(erased_ids(&pool).await?, [NADIA.to_owned(), late?]);
    Ok(())
}

/// P1-T16a : un accusé de réception encore en file ne retarde pas l'effacement. Il est annulé, et son adresse disparaît ;
/// celui d'un autre contact reste.
#[tokio::test]
async fn ac_p1_t16_erased_contact_gets_no_ack() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::raw_sql(
        "INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient) VALUES
           ('ack_email', 'ack:01', '{}', '0190a8f0-0000-7000-8000-0000000002e1', 'nadia@example.net'),
           ('ack_email', 'ack:02', '{}', '0190a8f0-0000-7000-8000-0000000002e4', 'karim@example.net')",
    )
    .execute(&pool)
    .await?;
    assert_eq!(erase(&pool, NADIA).await??, ALONE);
    let acks: Vec<(String, bool)> = sqlx::query_as(
        "SELECT recipient, cancelled_at IS NOT NULL FROM outbox WHERE kind = 'ack_email' ORDER BY idempotency_key",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(acks, [("erased@invalid".to_owned(), true), ("karim@example.net".to_owned(), false)]);
    Ok(())
}

/// P3-T3 : une demande du formulaire de la personne effacée part avec elle, que son lien soit confirmé avant ou entre
/// l'effacement et sa suite (la confirmation est alors refusée). Rien ne reste d'elle.
#[tokio::test]
async fn ac_p3_t3_confirm_never_escapes_an_erasure() -> TestResult {
    for confirmed_first in [true, false] {
        let (pool, _db) = testkit::db::fresh().await?;
        seed(&pool).await?;
        sqlx::query(
            "WITH k AS (INSERT INTO contacts (unverified_email) VALUES ('nadia-perso@example.net') RETURNING id),
                  c AS (INSERT INTO conversations (contact_id, channel, status, status_since) SELECT id, 'widget', 'open', now() FROM k RETURNING id),
                  m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text) SELECT c.id, 'inbound', k.id, 'nadia-formulaire' FROM c, k)
             INSERT INTO tracking_tokens (token_hash, conversation_id, created_at, expires_at)
             SELECT sha256(decode(repeat('01', 16), 'hex')), id, now(), now() + interval '90 days' FROM c",
        )
        .execute(&pool)
        .await?;
        let link = domain::tracking::TrackingToken::from_bytes([1; 16]);
        if confirmed_first {
            assert!(store::tracking::confirm(&pool, &link, at()?).await?);
            // La fiche provisoire, rangée dans la sienne par le lien, suit (P1-T16b).
            assert_eq!(erase(&pool, NADIA).await??, followed_by(1));
            follow_up(&pool).await?;
        } else {
            assert_eq!(erase(&pool, NADIA).await??, followed_by(1));
            assert!(store::tracking::read(&pool, &link, at()?).await?.is_none());
            assert!(!store::tracking::confirm(&pool, &link, at()?).await?, "l'effacement est en cours");
            follow_up(&pool).await?;
        }
        assert_eq!(
            personal_data_left(&pool, None, "nadia").await?,
            Vec::<String>::new(),
            "confirmée d'abord : {confirmed_first}"
        );
    }
    Ok(())
}

/// Le chemin suivi dans le bot part avec la personne, comme ses réponses au bot ; celui des autres reste.
#[tokio::test]
async fn ac_p2_t8_erasure_takes_the_bot_path() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::query("UPDATE conversations SET bot_path = '{0,1}'").execute(&pool).await?;
    assert_eq!(erase(&pool, NADIA).await??, ALONE);
    let kept = "SELECT DISTINCT (contact_id = '0190a8f0-0000-7000-8000-0000000000c1')::text || array_to_string(bot_path, '.') \
                FROM conversations ORDER BY 1";
    assert_eq!(texts(&pool, kept).await?, ["false0.1", "true"]);
    Ok(())
}

/// Le dernier bloc du bot, sa version et la mention d'une réponse perdue partent aussi ; ceux des autres restent.
#[tokio::test]
async fn ac_p2_t8_erasure_takes_the_bot_step() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::query("UPDATE conversations SET bot_version = 7, bot_from = '1.4.0.b', bot_answers_lost = true")
        .execute(&pool)
        .await?;
    assert_eq!(erase(&pool, NADIA).await??, ALONE);
    assert_eq!(texts(&pool, BOT_STEPS).await?, ["c1 f", "c2 7 1.4.0.b t"]);
    Ok(())
}

const BOT_STEPS: &str = "SELECT concat_ws(' ', right(contact_id::text, 2), bot_version, bot_from, bot_answers_lost) FROM conversations ORDER BY 1";

/// L'application ne peut que vider l'étape du bot, et seulement dans la demande d'une personne effacée.
#[tokio::test]
async fn ac_p2_t8_bot_step_only_cleared_by_an_erasure() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let step = "UPDATE conversations SET bot_version = 7, bot_from = '1.4.0.b', bot_answers_lost = true";
    sqlx::query(step).execute(&pool).await?;
    let mut conn = pool.acquire().await?;
    let clear = "UPDATE conversations SET bot_version = NULL, bot_from = NULL, bot_answers_lost = false";
    for sql in
        [clear, "UPDATE conversations SET bot_from = '1.5.0.b'", "UPDATE conversations SET bot_answers_lost = false"]
    {
        assert_eq!(
            as_role(&mut conn, "app_rw", sql).await?.as_deref(),
            Some(INSUFFICIENT_PRIVILEGE),
            "en service : {sql}"
        );
    }
    assert_eq!(erase(&pool, NADIA).await??, ALONE);
    for sql in [
        "UPDATE conversations SET bot_version = 7, bot_from = '1.4.0.b' WHERE bot_version IS NULL",
        "UPDATE conversations SET bot_answers_lost = true WHERE bot_version IS NULL",
    ] {
        assert_eq!(
            as_role(&mut conn, "app_rw", sql).await?.as_deref(),
            Some(INSUFFICIENT_PRIVILEGE),
            "effacée : {sql}"
        );
    }
    assert_eq!(texts(&pool, BOT_STEPS).await?, ["c1 f", "c2 7 1.4.0.b t"]);
    Ok(())
}

/// Les personnes effacées avant la migration 0209 perdent leur étape à la mise à jour ; les autres gardent la leur.
#[tokio::test]
async fn ac_p2_t8_bot_steps_of_past_erasures_cleared() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    sqlx::query(
        "UPDATE conversations SET bot_version = 7, bot_from = '1.4.0.b', bot_answers_lost = true, bot_path = '{0,1}'",
    )
    .execute(&pool)
    .await?;
    let migration = include_str!("../migrations/0209_bot_step_erasure.sql");
    let start = migration.find("UPDATE public.conversations v").ok_or("reprise")?;
    let backfill: &'static str = migration[start..].split_inclusive(';').next().ok_or("reprise")?;
    sqlx::raw_sql(backfill).execute(&pool).await?;
    assert_eq!(texts(&pool, BOT_STEPS).await?, ["c1 f", "c2 7 1.4.0.b t"]);
    let paths = "SELECT array_to_string(bot_path, '.') FROM conversations ORDER BY contact_id";
    assert_eq!(texts(&pool, paths).await?, ["", "0.1"]);
    Ok(())
}

/// Ce qui manque à la liste hors base est compté et redevient à écrire ; ce qui y est ne bouge pas.
#[tokio::test]
async fn ac_p2_t8b_what_the_lost_list_misses_is_counted() -> TestResult {
    let (pool, _db) = seeded_and_erased().await?;
    let now = Timestamp::from_unix_micros(4_000_000_000_000_000)?;
    let contacts = erasure::unlisted(&pool).await?;
    let raws = erasure::unlisted_raws(&pool).await?;
    assert!(contacts.len() == 1 && !raws.is_empty(), "une personne, ses emails");
    erasure::mark_listed(&pool, &contacts, now).await?;
    erasure::mark_raws_listed(&pool, &raws, now).await?;
    assert_eq!(erasure::relist(&pool, &contacts, &raws).await?, 0, "liste entière");
    assert_eq!(erasure::relist(&pool, &[], &raws).await?, 1, "la personne manque");
    assert_eq!(erasure::relist(&pool, &[], &[]).await?, raws.len(), "ses emails aussi");
    assert_eq!((erasure::unlisted(&pool).await?, erasure::unlisted_raws(&pool).await?), (contacts, raws));
    Ok(())
}
