//! Audit typé et export quotidien signé (P0-T6c) : l'application écrit l'audit dans sa transaction, l'export JSONL
//! est signé (HMAC-SHA-256) et sa chaîne se vérifie hors de la base, sans PostgreSQL.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget, AuditValue, IpHash};
use domain::limits::AUDIT_EXPORT_MAX_BYTES;
use domain::{AgentId, ContactId};
use sqlx::{PgPool, Postgres, Transaction};
use store::audit::{self, AuditExportKey, ExportError};

const AGENT: &str = "0190a8f0-0000-7000-8000-000000000001";
const CONTACT: &str = "0190a8f0-0000-7000-8000-000000000002";

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

fn code(text: &'static str) -> TestResult<AuditCode> {
    Ok(AuditCode::from_static(text)?)
}

fn export_key(byte: u8) -> TestResult<AuditExportKey> {
    Ok(AuditExportKey::from_bytes(&[byte; 32])?)
}

/// Des entrées variées : tous les genres d'acteur, avec ou sans cible, IP et détails.
fn entries() -> TestResult<Vec<AuditEntry>> {
    let agent = AgentId::parse(AGENT)?;
    let mut details = AuditDetails::new();
    details.insert(code("passkeys")?, AuditValue::Int(2))?;
    details.insert(code("first")?, AuditValue::Bool(true))?;
    details.insert(code("method")?, AuditValue::Code(code("passkey")?))?;
    details.insert(code("by")?, AuditValue::Id(agent.as_uuid()))?;
    Ok(vec![
        AuditEntry {
            actor: AuditActor::Agent(agent),
            action: code("agent.login")?,
            target: Some(AuditTarget::new("agent", agent.as_uuid())?),
            ip_hash: Some(IpHash::from_bytes([9; 32])),
            details,
        },
        AuditEntry {
            actor: AuditActor::Contact(ContactId::parse(CONTACT)?),
            action: code("contact.erased")?,
            target: None,
            ip_hash: None,
            details: AuditDetails::new(),
        },
        AuditEntry {
            actor: AuditActor::System,
            action: code("audit.exported")?,
            target: None,
            ip_hash: None,
            details: AuditDetails::new(),
        },
        AuditEntry {
            actor: AuditActor::Bot,
            action: code("bot.handoff")?,
            target: None,
            ip_hash: None,
            details: AuditDetails::new(),
        },
    ])
}

async fn as_role(pool: &PgPool, role: &str) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT set_config('role', $1, true)").bind(role).execute(&mut *tx).await?;
    Ok(tx)
}

/// Écrit `entries` en `app_rw`, dans une seule transaction validée.
async fn append_all(pool: &PgPool, entries: &[AuditEntry]) -> Result<Vec<i64>, Box<dyn std::error::Error>> {
    let mut tx = as_role(pool, "app_rw").await?;
    let mut seqs = Vec::new();
    for entry in entries {
        seqs.push(audit::append(&mut tx, entry).await?);
    }
    tx.commit().await?;
    Ok(seqs)
}

/// Exporte en `app_ro` (seul rôle qui lit le journal) les lignes qui suivent `after_seq`, dans la limite de `max_bytes`.
async fn export_bounded(
    pool: &PgPool,
    after_seq: i64,
    max_bytes: usize,
    key: &AuditExportKey,
) -> Result<audit::AuditExport, audit::AuditStoreError> {
    let mut tx = as_role(pool, "app_ro").await?;
    let export = audit::export_after(&mut tx, after_seq, max_bytes, key).await?;
    tx.rollback().await?;
    Ok(export)
}

async fn export(pool: &PgPool, after_seq: i64, key: &AuditExportKey) -> TestResult<audit::AuditExport> {
    Ok(export_bounded(pool, after_seq, AUDIT_EXPORT_MAX_BYTES, key).await?)
}

const ZERO: [u8; 32] = [0; 32];

#[tokio::test]
async fn ac_p0_t6_export_signed_and_chain_verifiable() -> Result<(), Box<dyn std::error::Error>> {
    let (pool, _db) = testkit::db::fresh().await?;
    let all = entries()?;
    let (day1, day2) = all.split_at(2);
    let seqs1 = append_all(&pool, day1).await?;
    let key = export_key(1)?;

    // Premier export : signé, et sa chaîne recalculée hors de la base donne les mêmes empreintes que PostgreSQL.
    let first = export(&pool, 0, &key).await?;
    assert_eq!((first.rows, Some(first.last_seq), first.complete), (2, seqs1.last().copied(), true));
    let verified1 = audit::verify_export(&first.jsonl, &key, &ZERO)?; // le premier export part de 32 octets nuls
    assert_eq!((verified1.rows, verified1.last_seq, verified1.complete), (2, first.last_seq, true));
    let db_last: Vec<u8> =
        sqlx::query_scalar("SELECT hash FROM audit.audit_log ORDER BY seq DESC LIMIT 1").fetch_one(&pool).await?;
    assert_eq!(verified1.last_hash.to_vec(), db_last);
    // L'en-tête dit le format, la clé, le point de départ et l'ancre ; la ligne de fin, le nombre de lignes.
    let lines: Vec<&str> = first.jsonl.lines().collect();
    let header: serde_json::Value = serde_json::from_str(lines.first().copied().unwrap_or_default())?;
    assert_eq!(header["format"], "audit-export-v1");
    assert_eq!((header["kid"].as_str(), header["after_seq"].as_i64()), (Some(key.kid()), Some(0)));
    assert_eq!(header["anchor"], "00".repeat(32));
    assert_eq!(lines.get(3).copied(), Some("{\"complete\":true,\"end\":true,\"rows\":2}"));
    assert_eq!(key.kid().len(), 16);
    assert_ne!(key.kid(), export_key(2)?.kid());
    // Seulement des codes, des identifiants et des empreintes : aucune IP en clair, aucun texte libre.
    let row: serde_json::Value = serde_json::from_str(lines.get(1).copied().unwrap_or_default())?;
    let fields: Vec<&str> = row.as_object().map(|o| o.keys().map(String::as_str).collect()).unwrap_or_default();
    assert_eq!(
        fields,
        ["action", "actor_id", "actor_kind", "at_us", "details", "hash", "ip_hash", "prev_hash", "seq", "target"]
    );
    assert_eq!((row["action"].as_str(), row["actor_id"].as_str()), (Some("agent.login"), Some(AGENT)));
    assert_eq!(row["ip_hash"], "09".repeat(32));

    // Second export (le lendemain) : il reprend exactement où le premier s'arrête, raccroché à sa dernière empreinte.
    append_all(&pool, day2).await?;
    let second = export(&pool, first.last_seq, &key).await?;
    let verified2 = audit::verify_export(&second.jsonl, &key, &verified1.last_hash)?;
    assert_eq!(verified2.rows, 2);

    // Rien de neuf : un export vide, signé lui aussi, reste attaché par son ancre.
    let empty = export(&pool, second.last_seq, &key).await?;
    assert_eq!((empty.rows, empty.last_seq, empty.complete), (0, second.last_seq, true));
    let verified3 = audit::verify_export(&empty.jsonl, &key, &verified2.last_hash)?;
    assert_eq!((verified3.rows, verified3.last_hash), (0, verified2.last_hash));

    // L'audit suit la transaction de l'application : annulée, la ligne disparaît.
    let mut tx = as_role(&pool, "app_rw").await?;
    audit::append(&mut tx, &all[0]).await?;
    tx.rollback().await?;
    assert_eq!(export(&pool, 0, &key).await?.rows, 4);
    Ok(())
}

#[tokio::test]
async fn ac_p0_t6_export_tamper_detected() -> Result<(), Box<dyn std::error::Error>> {
    let (pool, _db) = testkit::db::fresh().await?;
    append_all(&pool, &entries()?).await?;
    let key = export_key(1)?;
    let file = export(&pool, 0, &key).await?.jsonl;
    let lines: Vec<&str> = file.lines().collect();
    assert_eq!(lines.len(), 7, "en-tête, 4 lignes d'audit, fin et signature");
    let join = |picked: &[usize]| -> String {
        picked.iter().filter_map(|&i| lines.get(i)).map(|l| format!("{l}\n")).collect()
    };

    // Une autre clé, une ligne modifiée, une signature retirée : refusés.
    assert_eq!(audit::verify_export(&file, &export_key(2)?, &ZERO).err(), Some(ExportError::BadSignature));
    let edited = file.replacen("agent.login", "agent.logout", 1);
    assert_eq!(audit::verify_export(&edited, &key, &ZERO).err(), Some(ExportError::BadSignature));
    assert_eq!(
        audit::verify_export(&join(&[0, 1, 2, 3, 4, 5]), &key, &ZERO).err(),
        Some(ExportError::MissingSignature)
    );

    // Rien ne s'ajoute à la ligne de signature, que la signature ne couvre pas.
    let added = file.strip_suffix("\"}\n").map(|f| format!("{f}\",\"note\":\"ajout\"}}\n")).unwrap_or_default();
    assert_eq!(audit::verify_export(&added, &key, &ZERO).err(), Some(ExportError::BadSignature));

    // Même avec la clé (fichier re-signé), la chaîne trahit la modification, à la bonne ligne (l'en-tête est la ligne 1).
    let check = |body: String| audit::verify_export(&audit::sign_export(body, &key), &key, &ZERO).err();
    assert_eq!(check(edited_body(&edited)), Some(ExportError::BrokenChain { line: 2 }));
    assert_eq!(check(join(&[0, 1, 3, 4, 5])), Some(ExportError::BrokenChain { line: 3 }));
    // L'en-tête porte la bonne ancre : c'est le journal qui a perdu sa première ligne, pas un mauvais fichier précédent.
    assert_eq!(check(join(&[0, 2, 3, 4, 5])), Some(ExportError::BrokenChain { line: 2 }));
    // Fin retirée, lignes en moins ou en plus que la fin n'en annonce, ligne après la fin, en-tête ou ligne illisible.
    assert_eq!(check(join(&[0, 1, 2, 3, 4])), Some(ExportError::Malformed { line: 6 }));
    assert_eq!(check(join(&[0, 1, 2, 3, 5])), Some(ExportError::Malformed { line: 5 }));
    assert_eq!(check(join(&[0, 1, 2, 3, 4, 5, 5])), Some(ExportError::Malformed { line: 6 }));
    assert_eq!(check(join(&[1, 2, 3, 4, 5])), Some(ExportError::Malformed { line: 1 }));
    let bad_row = format!("{}\n{{\"seq\": \"x\"}}\n", lines.first().copied().unwrap_or_default());
    assert_eq!(check(bad_row), Some(ExportError::Malformed { line: 2 }));
    let reordered = join(&[0, 1, 2, 3, 4, 5]).replacen("\"seq\":2", "\"seq\":1", 1);
    assert_eq!(check(reordered), Some(ExportError::BrokenChain { line: 3 }), "seq strictement croissant");
    Ok(())
}

/// Corps d'un export sans sa ligne de signature.
fn edited_body(file: &str) -> String {
    let mut lines: Vec<&str> = file.lines().collect();
    lines.pop();
    lines.iter().map(|l| format!("{l}\n")).collect()
}

#[tokio::test]
async fn ac_p0_t6_export_anchored_to_previous() -> TestResult<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    // M1 : une fin de chaîne supprimée ou réécrite par un superutilisateur se voit à l'export suivant.
    let seqs = append_all(&pool, &entries()?).await?;
    let key = export_key(1)?;
    let first = audit::verify_export(&export(&pool, 0, &key).await?.jsonl, &key, &ZERO)?;
    let (last, before_last) = (first.last_seq, seqs.get(2).copied().unwrap_or_default());
    // Un fichier raccroché à une autre ancre (ici les zéros, ou une ancre réécrite) est refusé, même vide.
    let empty = export(&pool, last, &key).await?;
    assert_eq!(audit::verify_export(&empty.jsonl, &key, &ZERO).err(), Some(ExportError::Detached));

    // Le superutilisateur désactive les déclencheurs et réécrit la dernière ligne en recalculant son empreinte.
    sqlx::query("ALTER TABLE audit.audit_log DISABLE TRIGGER no_update_delete").execute(&pool).await?;
    sqlx::query(
        "UPDATE audit.audit_log SET details = '{\"forged\": true}',
                hash = audit.audit_hash(prev_hash, at, actor_kind, actor_id, action, target, ip_hash, '{\"forged\": true}')
         WHERE seq = $1",
    )
    .bind(last)
    .execute(&pool)
    .await?;
    let rewritten = export(&pool, last, &key).await?;
    assert_eq!(audit::verify_export(&rewritten.jsonl, &key, &first.last_hash).err(), Some(ExportError::Detached));

    // Il supprime la dernière ligne : l'export suivant ne trouve plus son ancre ; une ligne ajoutée ensuite n'y change rien.
    sqlx::query("DELETE FROM audit.audit_log WHERE seq = $1").bind(last).execute(&pool).await?;
    let missing = export_bounded(&pool, last, AUDIT_EXPORT_MAX_BYTES, &key).await;
    assert!(matches!(missing, Err(audit::AuditStoreError::AnchorMissing)), "{missing:?}");
    append_all(&pool, &entries()?.split_off(3)).await?;
    let missing = export_bounded(&pool, last, AUDIT_EXPORT_MAX_BYTES, &key).await;
    assert!(matches!(missing, Err(audit::AuditStoreError::AnchorMissing)), "{missing:?}");
    // Repartir de la ligne d'avant donne un fichier qui ne se raccroche pas à l'export déjà gravé.
    let resumed = export(&pool, before_last, &key).await?;
    assert_eq!(audit::verify_export(&resumed.jsonl, &key, &first.last_hash).err(), Some(ExportError::Detached));
    Ok(())
}

#[tokio::test]
async fn ac_p0_t6_export_bounded_in_bytes() -> TestResult<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    // M2 : l'export s'arrête avant de dépasser la borne en octets, le dit (`complete`), et la suite reprend sans trou.
    append_all(&pool, &entries()?).await?;
    let key = export_key(1)?;
    let full = export(&pool, 0, &key).await?;
    let lines: Vec<&str> = full.jsonl.lines().collect();
    let room: usize = lines.iter().take(3).map(|l| l.len() + 1).sum::<usize>() + 256; // en-tête et 2 lignes, plus la fin
    let part1 = export_bounded(&pool, 0, room, &key).await?;
    assert_eq!((part1.rows, part1.complete), (2, false));
    assert!(part1.jsonl.len() <= room);
    let verified1 = audit::verify_export(&part1.jsonl, &key, &ZERO)?;
    assert!(!verified1.complete);
    let part2 = export(&pool, part1.last_seq, &key).await?;
    let verified2 = audit::verify_export(&part2.jsonl, &key, &verified1.last_hash)?;
    assert_eq!((verified2.rows, verified2.complete, verified2.last_seq), (2, true, full.last_seq));
    // Une borne trop petite pour une seule ligne : export vide, incomplet, mais signé et raccroché.
    let tiny = export_bounded(&pool, 0, 300, &key).await?;
    assert_eq!((tiny.rows, tiny.complete), (0, false));
    assert_eq!(audit::verify_export(&tiny.jsonl, &key, &ZERO)?.last_seq, 0);
    // La vérification refuse d'emblée un fichier plus grand que la borne, avant tout calcul.
    let huge = "x".repeat(AUDIT_EXPORT_MAX_BYTES + 1);
    assert_eq!(audit::verify_export(&huge, &key, &ZERO).err(), Some(ExportError::TooLarge));
    Ok(())
}

#[test]
fn ac_p0_t6_export_matches_canonical_vector() {
    // Même entrée et même empreinte que `ac_p0_t6_canonical_hash_vector` (PostgreSQL) : Rust recalcule la même chaîne.
    let line = serde_json::json!({
        "seq": 1, "at_us": 1_796_205_600_000_000_i64, "actor_kind": "agent", "actor_id": AGENT, "action": "agent.login",
        "target": format!("agent:{AGENT}"), "ip_hash": "09".repeat(32),
        "details": format!("{{\"by\": \"{AGENT}\", \"first\": true, \"passkeys\": 2}}"),
        "prev_hash": "00".repeat(32), "hash": "e6209c5025229636703077fc88342bf8c00b461344ec4be2fbd56c396e9409e7",
    });
    let header = serde_json::json!({ "format": "audit-export-v1", "after_seq": 0, "anchor": "00".repeat(32) });
    let end = serde_json::json!({ "end": true, "rows": 1, "complete": true });
    let key = export_key(7).unwrap();
    let verified = audit::verify_export(&audit::sign_export(format!("{header}\n{line}\n{end}\n"), &key), &key, &ZERO);
    assert_eq!(verified.map(|v| v.rows), Ok(1));
}

#[test]
fn ac_p0_t6_export_key_is_long_and_hidden() {
    assert!(AuditExportKey::from_bytes(&[1; 31]).is_err(), "clé de moins de 256 bits refusée");
    let key = export_key(0x5a).unwrap();
    assert!(!format!("{key:?}").contains("90") && !format!("{key:?}").to_lowercase().contains("5a"));
}
