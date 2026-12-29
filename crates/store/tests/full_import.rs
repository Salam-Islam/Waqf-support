//! P2-T13c : import d'un export complet dans une base neuve (SPEC F-GDPR-3). Données inventées.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

use domain::authz::can_export_everything;
use domain::ports::{BlobStore, RawSha256};
use domain::{AgentId, Role, Timestamp};
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, Executor, PgPool};
use store::blobs::{FsBlobStore, sha256};
use store::conversation::RepoError;
use store::full_export::{Guard, TABLES, export};
use store::full_import::{FullImportError, Imported, import};
use store::setup::SetupError;
use testkit::articles::{Page, publish};
use testkit::db::TestDb;
use testkit::erasure::{ADMIN, SEED, SHAS, content, import_capability};
use testkit::send_worker_capability;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// 1er décembre 2026, en microsecondes.
const NOW: i64 = 1_796_205_600_000_000;
const DAY: i64 = 86_400_000_000;

fn at(micros: i64) -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros(micros)?)
}

/// Un dossier fermé, effacé à la fin.
struct Room(PathBuf);

impl Room {
    fn new(name: &str) -> TestResult<Self> {
        let dir = std::env::temp_dir().join(format!("waqf-import-{name}-{}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(Self(dir))
    }

    fn blobs(&self, name: &str) -> TestResult<FsBlobStore> {
        let dir = self.0.join(name);
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(FsBlobStore::open(&dir)?)
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Ce que `SEED` n'a pas : envois en attente de chaque sorte, personne effacée, demandes liées, tables à compteur, bot en ligne.
/// Le rôle `replica` évite les garde-fous d'écriture ; `RESUME` vérifie ensuite ces lignes, comme toutes les autres.
const EXTRA: &str = "SET LOCAL session_replication_role = replica;
INSERT INTO contacts (id, erased_at) VALUES ('0190a8f0-0000-7000-8000-0000000000c9', now());
INSERT INTO contact_erasures (contact_id, erased_at, listed_at) VALUES ('0190a8f0-0000-7000-8000-0000000000c9', now(), now());
INSERT INTO erased_raws (raw_sha256, listed_at) VALUES (decode(repeat('ee', 32), 'hex'), now());
UPDATE conversations SET previous_conversation_id = '0190a8f0-0000-7000-8000-0000000000d2' WHERE id = '0190a8f0-0000-7000-8000-0000000000d1';
INSERT INTO conversations (id, contact_id, mailbox_id, channel, status, status_since, subject, number) VALUES
  ('0190a8f0-0000-7000-8000-0000000000d3', '0190a8f0-0000-7000-8000-0000000000c2', '0190a8f0-0000-7000-8000-0000000000b1', 'email', 'open', now(), 'neuve', 8000);
INSERT INTO messages (id, conversation_id, kind, author_contact_id, body_text) VALUES
  ('0190a8f0-0000-7000-8000-000000000504', '0190a8f0-0000-7000-8000-0000000000d3', 'inbound', '0190a8f0-0000-7000-8000-0000000000c2', 'neuve');
INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery) VALUES
  ('0190a8f0-0000-7000-8000-000000000501', '0190a8f0-0000-7000-8000-0000000000d2', 'public_reply', '0190a8f0-0000-7000-8000-0000000000a1', 'en file', 'queued'),
  ('0190a8f0-0000-7000-8000-000000000502', '0190a8f0-0000-7000-8000-0000000000d2', 'public_reply', '0190a8f0-0000-7000-8000-0000000000a1', 'en cours', 'queued'),
  ('0190a8f0-0000-7000-8000-000000000503', '0190a8f0-0000-7000-8000-0000000000d2', 'public_reply', '0190a8f0-0000-7000-8000-0000000000a1', 'partie', 'sent');
INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient, lease_until) VALUES
  ('send_email', 'send_email:01', '{}', '0190a8f0-0000-7000-8000-000000000501', 'karim-perso@example.net', NULL),
  ('send_email', 'send_email:02', '{}', '0190a8f0-0000-7000-8000-000000000502', 'karim-perso@example.net', to_timestamp(1796205600)),
  ('ack_email', 'ack:02', '{}', '0190a8f0-0000-7000-8000-000000000504', 'autre@example.net', to_timestamp(1796205600)),
  ('notify_agent', 'notify:02', '{\"template\": \"owner_named\", \"agent_id\": \"0190a8f0-0000-7000-8000-0000000000a1\", \"about\": \"0190a8f0-0000-7000-8000-0000000000a1\"}', NULL, NULL, to_timestamp(1796205600)),
  ('ack_email', 'ack:01', '{}', '0190a8f0-0000-7000-8000-000000000504', 'karim-perso@example.net', NULL),
  ('sent_copy', 'sent_copy:01', '{}', '0190a8f0-0000-7000-8000-000000000503', NULL, NULL),
  ('sent_copy', 'sent_copy:02', '{}', '0190a8f0-0000-7000-8000-0000000002f4', NULL, to_timestamp(1796205600)),
  ('notify_agent', 'notify:01', '{\"template\": \"owner_named\", \"agent_id\": \"0190a8f0-0000-7000-8000-0000000000a1\", \"about\": \"0190a8f0-0000-7000-8000-0000000000a1\"}', NULL, NULL, NULL),
  ('webhook', 'webhook:01', '{}', NULL, NULL, NULL);
UPDATE outbox SET created_at = to_timestamp(1796205000), not_before = to_timestamp(1796205000), next_attempt_at = to_timestamp(1796205000) WHERE sent_at IS NULL;
ALTER TABLE outbox DROP CONSTRAINT outbox_send_email_message_link;
INSERT INTO outbox (kind, idempotency_key, payload, sent_at) VALUES ('send_email', 'send_email:00', '{}', now());
ALTER TABLE outbox ADD CONSTRAINT outbox_send_email_message_link CHECK (kind <> 'send_email' OR message_id IS NOT NULL) NOT VALID;
INSERT INTO redirects (from_path, article_id) VALUES ('/fr/articles/1', '0190a8f0-0000-7000-8000-000000000601');
INSERT INTO article_feedback (id, article_id, version_number, locale, useful, created_at) OVERRIDING SYSTEM VALUE
  VALUES (30, '0190a8f0-0000-7000-8000-000000000601', 1, 'fr', true, now());
INSERT INTO bot_draft_ops (id, op_id, revision, gesture, author_id, created_at) OVERRIDING SYSTEM VALUE
  VALUES (41, uuidv7(), 1, 'label', '0190a8f0-0000-7000-8000-0000000000a1', now());
INSERT INTO bot_discarded (id, version, change, lang) OVERRIDING SYSTEM VALUE VALUES (52, 7, 'language', 'fr');
UPDATE bot_live SET version = 7, state = 'running', instance = '1/1/1';
UPDATE service_settings SET routing_on = false;
UPDATE conversations SET number = 9000 WHERE id = '0190a8f0-0000-7000-8000-0000000000d1';";

/// Une base remplie et ses contenus, rangés sous leur vraie empreinte (`SEED` en cite de fausses).
async fn source(room: &Room) -> TestResult<(PgPool, TestDb, FsBlobStore)> {
    let (pool, db) = empty().await?;
    let blobs = room.blobs("contenus-source")?;
    let mut seed = SEED.to_owned();
    for sha in SHAS {
        let key = blobs.put(content(sha).as_bytes())?;
        seed = seed.replace(&format!("repeat('{sha}', 32)"), &format!("'{}'", key.to_hex()));
    }
    sqlx::raw_sql(AssertSqlSafe(seed)).execute(&pool).await?;
    let page = "0190a8f0-0000-7000-8000-000000000601";
    let french = Page { id: page, original: page, lang: "fr", slug: "ecran", title: "Écran", body: "Texte." };
    publish(&pool, ADMIN, french).await?;
    let id = "0190a8f0-0000-7000-8000-000000000602";
    publish(&pool, ADMIN, Page { id, lang: "ar", title: "شاشة", ..french }).await?;
    sqlx::raw_sql(EXTRA).execute(&pool).await?;
    Ok((pool, db, blobs))
}

async fn export_to(pool: &PgPool, blobs: &FsBlobStore, dir: &Path) -> TestResult {
    let owner = testkit::active_principal(AgentId::parse(ADMIN)?, Role::Owner)?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    export(
        &mut conn,
        blobs,
        &can_export_everything(&owner)?,
        dir,
        (None, Guard { stop: &std::sync::atomic::AtomicBool::new(false), free: |_| Ok(u64::MAX) }),
        at(NOW)?,
    )
    .await?;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(())
}

/// Une base neuve. En service, la table de suivi des migrations est à `migrator` ; le modèle des tests la laisse au superutilisateur.
async fn empty() -> TestResult<(PgPool, TestDb)> {
    let (pool, db) = testkit::db::fresh().await?;
    sqlx::query("ALTER TABLE _sqlx_migrations OWNER TO migrator").execute(&pool).await?;
    Ok((pool, db))
}

/// L'import comme la commande du serveur : `migrator` pour les données, le rôle de l'application pour l'audit.
async fn import_as(
    pool: &PgPool,
    role: &str,
    blobs: &FsBlobStore,
    dir: &Path,
) -> TestResult<Result<Imported, FullImportError>> {
    let (mut conn, mut app) = (pool.acquire().await?.detach(), pool.acquire().await?.detach());
    sqlx::query("SELECT set_config('role', $1, false)").bind(role).execute(&mut conn).await?;
    sqlx::query("SET ROLE app_rw").execute(&mut app).await?;
    Ok(import(&mut conn, &mut app, blobs, &import_capability(), dir, at(NOW)?).await)
}

fn rows(dir: &Path, table: &str) -> TestResult<Vec<Value>> {
    let text = fs::read_to_string(dir.join(format!("{table}.jsonl")))?;
    let mut rows = text.lines().map(serde_json::from_str).collect::<Result<Vec<Value>, _>>()?;
    rows.sort_by_key(Value::to_string);
    Ok(rows)
}

/// Les déclencheurs et les contraintes du schéma, avec leur état.
async fn guards(pool: &PgPool) -> TestResult<Vec<String>> {
    let sql = "SELECT concat_ws('|', tgrelid::regclass, tgname, tgenabled) FROM pg_trigger WHERE NOT tgisinternal
               UNION ALL SELECT concat_ws('|', conrelid::regclass, conname, convalidated, conenforced, condeferrable, condeferred,
                                          pg_get_constraintdef(oid)) FROM pg_constraint
               UNION ALL SELECT concat_ws('|', tgrelid::regclass, tgfoid::regproc, tgenabled, count(*)) FROM pg_trigger
                          WHERE tgisinternal GROUP BY tgrelid, tgfoid, tgenabled ORDER BY 1";
    Ok(sqlx::query_scalar(sql).fetch_all(pool).await?)
}

/// Export, puis import sur une base neuve : mêmes comptes, mêmes lignes, mêmes contenus ; la base garde ses protections.
#[tokio::test]
async fn ac_p2_t13_export_roundtrip() -> TestResult {
    let room = Room::new("aller-retour")?;
    let (from, _from_db, blobs) = source(&room).await?;
    let (first, second) = (room.0.join("export"), room.0.join("encore"));
    export_to(&from, &blobs, &first).await?;
    let (to, _to_db) = empty().await?;
    let (before, stored) = (guards(&to).await?, room.blobs("contenus-cible")?);
    let done = import_as(&to, "migrator", &stored, &first).await??;
    assert_eq!(guards(&to).await?, before);

    export_to(&to, &stored, &second).await?;
    let mut total = 0;
    for table in TABLES {
        let (mut left, mut right) = (rows(&first, table.name)?, rows(&second, table.name)?);
        assert_eq!(left.len(), right.len(), "{}", table.name);
        total += left.len();
        // Ce que l'import change exprès, vérifié dans les autres tests.
        let changed: &[&str] = match table.name {
            "outbox" => &["cancelled_at", "held_at", "lease_until"],
            "messages" => &["delivery"],
            "mailboxes" => &["send_mode"],
            "contact_erasures" | "erased_raws" => &["listed_at"],
            _ => &[],
        };
        for row in left.iter_mut().chain(right.iter_mut()) {
            let row = row.as_object_mut().ok_or("ligne")?;
            changed.iter().for_each(|column| drop(row.remove(*column)));
        }
        left.sort_by_key(Value::to_string);
        right.sort_by_key(Value::to_string);
        assert_eq!(left, right, "{}", table.name);
    }
    assert_eq!(done, Imported { rows: u64::try_from(total)?, files: 7, missing: 0, held: 6 });
    for sha in SHAS {
        assert_eq!(stored.get(sha256(content(sha).as_bytes()))?, Some(content(sha).into_bytes()));
    }
    let audit = "SELECT concat_ws('|', actor_kind, details) FROM audit.audit_log WHERE action = 'data.imported'";
    let audit: Vec<String> = sqlx::query_scalar(audit).fetch_all(&to).await?;
    let details = format!("system|{{\"held\": 6, \"rows\": {total}, \"files\": 7, \"missing\": 0}}");
    assert_eq!(audit, [details]);
    // La liste des effacements hors base est à réécrire sur le nouveau serveur.
    let listed = "SELECT (SELECT count(listed_at) FROM contact_erasures) + (SELECT count(listed_at) FROM erased_raws)";
    assert_eq!(sqlx::query_scalar::<_, i64>(listed).fetch_one(&to).await?, 0);
    // Les garde-fous sont revenus : la personne effacée ne revient pas.
    let back = "INSERT INTO contact_emails (email, contact_id) VALUES ('retour@example.net', '0190a8f0-0000-7000-8000-0000000000c9')";
    assert!(sqlx::query(back).execute(&to).await.is_err());
    Ok(())
}

/// Aucun envoi en attente à l'export ne part du nouveau serveur, même une fois l'envoi rallumé, des jours après.
#[tokio::test]
async fn ac_p2_t13_nothing_waiting_is_sent_after_the_import() -> TestResult {
    let room = Room::new("attente")?;
    let (from, _from_db, blobs) = source(&room).await?;
    let cap = send_worker_capability();
    let dir = room.0.join("export");
    export_to(&from, &blobs, &dir).await?;
    // Sur l'ancien serveur, chacun de ces envois partirait.
    assert!(store::send::claim(&from, &cap, at(NOW)?).await?.is_some());
    assert!(store::ack::claim(&from, &cap, at(NOW)?).await?.is_some());
    assert!(store::notices::claim(&from, &cap, at(NOW)?).await?.is_some());
    assert!(store::sent_copy::claim(&from, &cap, at(NOW)?).await?.is_some());

    let (to, _to_db) = empty().await?;
    import_as(&to, "migrator", &room.blobs("cible")?, &dir).await??;
    let state = "SELECT string_agg(concat_ws(' ', idempotency_key, held_at IS NOT NULL, cancelled_at IS NOT NULL, lease_until IS NOT NULL), ', '
                                   ORDER BY idempotency_key) FROM outbox WHERE sent_at IS NULL";
    let state: String = sqlx::query_scalar(state).fetch_one(&to).await?;
    assert_eq!(
        state,
        "ack:01 t t f, ack:02 f f t, notify:01 f t f, notify:02 f f t, send_email:01 t t f, send_email:02 f f t, sent_copy:01 f t f, sent_copy:02 f t f, webhook:01 f t f"
    );
    let modes: Vec<String> = sqlx::query_scalar("SELECT DISTINCT send_mode FROM mailboxes").fetch_all(&to).await?;
    assert_eq!(modes, ["parallel"], "rien ne part sans un geste sur le serveur");
    sqlx::query("UPDATE mailboxes SET send_mode = 'live'").execute(&to).await?;
    for later in [NOW, NOW + 1, NOW + DAY / 24, NOW + DAY, NOW + 30 * DAY] {
        assert!(store::send::claim(&to, &cap, at(later)?).await?.is_none());
        assert!(store::send::claim_overdue(&to, &cap, "support@example.org", at(later)?).await?.is_empty());
        assert!(store::ack::claim(&to, &cap, at(later)?).await?.is_none());
        assert!(store::notices::claim(&to, &cap, at(later)?).await?.is_none());
        assert!(store::sent_copy::claim(&to, &cap, at(later)?).await?.is_none());
    }
    // L'envoi en cours pendant l'export finit en « résultat inconnu », devant l'équipe, sans renvoi.
    let lost = store::send::lost(&to, &cap, at(NOW + DAY)?).await?;
    assert_eq!(lost.len(), 1);
    store::send::finish_lost(&to, send_worker_capability(), &lost[0], at(NOW + DAY)?).await?;
    assert!(store::send::claim(&to, &cap, at(NOW + 2 * DAY)?).await?.is_none());
    let told = "SELECT string_agg(delivery::text, ',' ORDER BY id) FROM messages WHERE body_text IN ('en file', 'en cours', 'partie')";
    assert_eq!(sqlx::query_scalar::<_, String>(told).fetch_one(&to).await?, "held,failed,sent");
    Ok(())
}

/// Chaque requête d'import pose toutes les colonnes de sa table, sauf les calculées, et PostgreSQL l'accepte.
#[tokio::test]
async fn ac_p2_t13_each_insert_covers_its_table() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let mut conn = pool.acquire().await?;
    for table in TABLES {
        let columns: Vec<(String, bool)> = sqlx::query_as(
            "SELECT attname::text, attgenerated <> '' FROM pg_attribute
              WHERE attrelid = to_regclass('public.' || $1) AND attnum > 0 AND NOT attisdropped ORDER BY attnum",
        )
        .bind(table.name)
        .fetch_all(&mut *conn)
        .await?;
        let name = |computed: bool| columns.iter().filter(move |c| c.1 == computed).map(|c| c.0.as_str());
        let computed: String = name(true).map(|column| format!(" - '{column}'")).collect();
        let (list, picked) = if computed.is_empty() {
            (String::new(), "*".to_owned())
        } else {
            let list = name(false).collect::<Vec<_>>().join(", ");
            (format!("({list}) "), list)
        };
        let expected = format!(
            "INSERT INTO public.{0} AS t {list}OVERRIDING SYSTEM VALUE SELECT {picked} FROM jsonb_populate_record(NULL::public.{0}, $1::jsonb) \
             RETURNING to_jsonb(t){computed} = $1::jsonb{computed}",
            table.name
        );
        assert_eq!(table.insert, expected);
        conn.prepare(sqlx::SqlStr::from_static(table.insert)).await?;
    }
    Ok(())
}

/// Chaque compteur de la base repart après les lignes importées.
#[tokio::test]
async fn ac_p2_t13_counters_start_after_the_imported_rows() -> TestResult {
    let room = Room::new("compteurs")?;
    let (from, _from_db, blobs) = source(&room).await?;
    let dir = room.0.join("export");
    export_to(&from, &blobs, &dir).await?;
    let (to, _to_db) = empty().await?;
    import_as(&to, "migrator", &room.blobs("cible")?, &dir).await??;
    let counters = "SELECT sequencename || ' ' || last_value FROM pg_sequences WHERE schemaname = 'public' ORDER BY 1";
    let counters: Vec<String> = sqlx::query_scalar(counters).fetch_all(&to).await?;
    let expected = [
        "article_feedback_id_seq 30",
        "bot_discarded_id_seq 52",
        "bot_draft_ops_id_seq 41",
        "conversation_number_seq 9000",
    ];
    assert_eq!(counters, expected, "un compteur nouveau se recale dans `COUNTERS`");
    Ok(())
}

/// Copie d'un export, à abîmer.
fn copy(from: &Path, to: &Path) -> TestResult {
    fs::DirBuilder::new().mode(0o700).create(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy(&entry.path(), &target)?
        } else {
            fs::copy(entry.path(), target).map(|_| ())?
        }
    }
    Ok(())
}

fn edit_manifest(dir: &Path, change: impl Fn(&mut Value)) -> TestResult {
    let path = dir.join("manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path)?)?;
    change(&mut manifest);
    Ok(fs::write(path, manifest.to_string())?)
}

/// Récrit une table avec un manifeste d'accord : un dossier falsifié, ou une base d'origine incohérente.
fn rewrite(dir: &Path, table: &str, from: &str, to: &str) -> TestResult {
    let path = dir.join(format!("{table}.jsonl"));
    let text = fs::read_to_string(&path)?;
    assert!(text.contains(from), "{from}");
    let text = text.replace(from, to);
    fs::write(&path, &text)?;
    let sha: RawSha256 = sha256(text.as_bytes());
    edit_manifest(dir, |manifest| {
        for noted in manifest["tables"].as_array_mut().into_iter().flatten() {
            if noted["table"] == table {
                noted["sha256"] = json!(sha.to_hex());
            }
        }
    })
}

/// Un dossier abîmé, incomplet ou d'une autre version ne laisse rien ; le même dossier intact s'importe ensuite.
#[tokio::test]
async fn ac_p2_t13_a_damaged_export_leaves_the_base_empty() -> TestResult {
    let room = Room::new("abime")?;
    let (from, _from_db, blobs) = source(&room).await?;
    let good = room.0.join("export");
    export_to(&from, &blobs, &good).await?;
    let (to, _to_db) = empty().await?;
    let stored = room.blobs("cible")?;
    let one = sha256(content("a1").as_bytes()).to_hex();

    type Break<'a> = Box<dyn Fn(&Path) -> TestResult + 'a>;
    type Refused = fn(&FullImportError) -> bool;
    let damaged: Refused = |e| matches!(e, FullImportError::Damaged(_));
    let cases: Vec<(&str, Break<'_>, Refused)> = vec![
        (
            "octet-change",
            Box::new(|d| {
                let path = d.join("contacts.jsonl");
                Ok(fs::write(&path, fs::read_to_string(&path)?.replace("karim-nom", "karim-non"))?)
            }),
            damaged,
        ),
        (
            "ligne-coupee",
            Box::new(|d| {
                let path = d.join("contacts.jsonl");
                let text = fs::read_to_string(&path)?;
                Ok(fs::write(&path, text.trim_end())?)
            }),
            damaged,
        ),
        ("compte-faux", Box::new(|d| edit_manifest(d, |m| m["tables"][0]["rows"] = json!(9))), damaged),
        ("colonne-inconnue", Box::new(|d| rewrite(d, "contacts", "{\"id\"", "{\"de_trop\": 1, \"id\"")), damaged),
        ("lien-casse", Box::new(|d| rewrite(d, "contact_emails", "0000000000c2", "0000000000cf")), |e| {
            matches!(e, FullImportError::Store(RepoError::Database { .. }))
        }),
        ("contenu-change", Box::new(|d| Ok(fs::write(d.join("files").join(&one), "autre")?)), damaged),
        ("contenu-absent", Box::new(|d| Ok(fs::remove_file(d.join("files").join(&one))?)), |e| {
            matches!(e, FullImportError::Files(std::io::ErrorKind::NotFound))
        }),
        (
            "chemin",
            Box::new(|d| {
                let path = d.join("files.jsonl");
                Ok(fs::write(&path, fs::read_to_string(&path)?.replace(&one, "../manifest.json"))?)
            }),
            damaged,
        ),
        ("fichiers-oublies", Box::new(|d| Ok(fs::write(d.join("files.jsonl"), "")?)), damaged),
        ("manques-tus", Box::new(|d| edit_manifest(d, |m| m["files"]["missing"] = json!(1))), damaged),
        ("table-oubliee", Box::new(|d| edit_manifest(d, |m| drop(m["tables"].as_array_mut().map(Vec::pop)))), |e| {
            matches!(e, FullImportError::Manifest)
        }),
        ("table-renommee", Box::new(|d| edit_manifest(d, |m| m["tables"][0]["table"] = json!("autre"))), |e| {
            matches!(e, FullImportError::Manifest)
        }),
        ("format", Box::new(|d| edit_manifest(d, |m| m["format"] = json!("full-export-v0"))), |e| {
            matches!(e, FullImportError::Manifest)
        }),
        ("version", Box::new(|d| edit_manifest(d, |m| m["schema_version"] = json!(1))), |e| {
            matches!(e, FullImportError::Version)
        }),
        ("ouvert", Box::new(|d| Ok(fs::set_permissions(d, fs::Permissions::from_mode(0o750))?)), |e| {
            matches!(e, FullImportError::Folder)
        }),
    ];
    let before = guards(&to).await?;
    for (name, spoil, expected) in cases {
        let dir = room.0.join(name);
        copy(&good, &dir)?;
        spoil(&dir)?;
        let refused = import_as(&to, "migrator", &stored, &dir).await?;
        assert!(refused.as_ref().is_err_and(expected), "{name} : {refused:?}");
        let left = "SELECT (SELECT count(*) FROM agents) + (SELECT count(*) FROM audit.audit_log)";
        assert_eq!(sqlx::query_scalar::<_, i64>(left).fetch_one(&to).await?, 0, "{name}");
    }
    assert_eq!(guards(&to).await?, before);
    import_as(&to, "migrator", &stored, &good).await??;
    Ok(())
}

/// Jamais par-dessus une base déjà utilisée, même par une seule invitation ; seulement sous le rôle `migrator`.
#[tokio::test]
async fn ac_p2_t13_import_wants_an_empty_base_and_its_own_role() -> TestResult {
    let room = Room::new("vide")?;
    let (from, _from_db, blobs) = source(&room).await?;
    let dir = room.0.join("export");
    export_to(&from, &blobs, &dir).await?;
    let again = import_as(&from, "migrator", &blobs, &dir).await?;
    assert!(matches!(again, Err(FullImportError::NotEmpty(_))), "{again:?}");

    let (to, _to_db) = empty().await?;
    let stored = room.blobs("cible")?;
    for role in ["app_rw", "postgres"] {
        let refused = import_as(&to, role, &stored, &dir).await?;
        assert!(matches!(refused, Err(FullImportError::Setup(SetupError::NotMigrator))), "{role} : {refused:?}");
    }
    // Son propre relevé d'empreintes, commencé avant l'import, ne gêne pas ; toute autre ligne, si.
    let anchor = "INSERT INTO audit_anchors (seq, hash, sent_at) VALUES (1, sha256('x'), now())";
    sqlx::query(anchor).execute(&to).await?;
    let invite = "INSERT INTO bot_lists (name, created_at) VALUES ('Idées', now())";
    sqlx::query(invite).execute(&to).await?;
    let refused = import_as(&to, "migrator", &stored, &dir).await?;
    assert!(matches!(&refused, Err(FullImportError::NotEmpty(table)) if table == "bot_lists"), "{refused:?}");
    // Une base d'une autre version que l'outil.
    sqlx::raw_sql("DELETE FROM bot_lists; DELETE FROM _sqlx_migrations WHERE version = (SELECT max(version) FROM _sqlx_migrations)")
        .execute(&to)
        .await?;
    let refused = import_as(&to, "migrator", &stored, &dir).await?;
    assert!(matches!(refused, Err(FullImportError::Version)), "{refused:?}");
    let tables: BTreeSet<&str> = TABLES.iter().map(|table| table.name).collect();
    assert!(!tables.contains("audit_anchors"), "relevé du journal d'audit d'un autre serveur : fausse alerte");
    Ok(())
}
