//! Audit typé (P0-T6b) : l'application écrit une `AuditEntry` dans sa propre transaction, par `audit.audit_append`.

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditTarget, AuditValue, IpHash};
use domain::{AgentId, ContactId};
use sqlx::{PgPool, Postgres, Transaction};
use store::audit;

const AGENT: &str = "0190a8f0-0000-7000-8000-000000000001";
const CONTACT: &str = "0190a8f0-0000-7000-8000-000000000002";

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;
/// actor_kind, actor_id, action, target, ip_hash en hexadécimal, details en texte.
type AuditRow = (String, Option<String>, String, Option<String>, Option<String>, String);

fn code(text: &'static str) -> TestResult<AuditCode> {
    Ok(AuditCode::from_static(text)?)
}

/// Des entrées variées : tous les genres d'acteur, avec ou sans cible, IP et détails.
fn entries() -> TestResult<Vec<AuditEntry>> {
    let agent = AgentId::parse(AGENT)?;
    let mut details = AuditDetails::new();
    details.insert(code("passkeys")?, AuditValue::Int(2))?;
    details.insert(code("first")?, AuditValue::Bool(true))?;
    details.insert(code("method")?, AuditValue::Code(code("passkey")?))?;
    details.insert(code("by")?, AuditValue::Id(agent.as_uuid()))?;
    let bare = |actor, action| AuditEntry { actor, action, target: None, ip_hash: None, details: AuditDetails::new() };
    Ok(vec![
        AuditEntry {
            actor: AuditActor::Agent(agent),
            action: code("agent.login")?,
            target: Some(AuditTarget::new("agent", agent.as_uuid())?),
            ip_hash: Some(IpHash::from_bytes([9; 32])),
            details,
        },
        bare(AuditActor::Contact(ContactId::parse(CONTACT)?), code("contact.erased")?),
        bare(AuditActor::System, code("audit.exported")?),
        bare(AuditActor::Bot, code("bot.handoff")?),
    ])
}

async fn as_role(pool: &PgPool, role: &str) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT set_config('role', $1, true)").bind(role).execute(&mut *tx).await?;
    Ok(tx)
}

/// Écrit `entries` en `app_rw`, dans une seule transaction validée.
async fn append_all(pool: &PgPool, entries: &[AuditEntry]) -> TestResult<Vec<i64>> {
    let mut tx = as_role(pool, "app_rw").await?;
    let mut seqs = Vec::new();
    for entry in entries {
        seqs.push(audit::append(&mut tx, entry).await?);
    }
    tx.commit().await?;
    Ok(seqs)
}

#[tokio::test]
async fn ac_p0_t6_append_typed_entries() -> TestResult<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    // Chaque genre d'acteur s'écrit tel quel, dans la transaction de l'application, et la chaîne reste intacte.
    let all = entries()?;
    let seqs = append_all(&pool, &all).await?;
    assert_eq!(seqs.len(), 4);
    let rows: Vec<AuditRow> = sqlx::query_as(
        "SELECT actor_kind, actor_id::text, action, target, encode(ip_hash, 'hex'), details::text
         FROM audit.audit_log ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    let first = rows.first().ok_or("aucune ligne")?;
    assert_eq!((first.0.as_str(), first.1.as_deref(), first.2.as_str()), ("agent", Some(AGENT), "agent.login"));
    assert_eq!(first.3, Some(format!("agent:{AGENT}")));
    assert_eq!(first.4, Some("09".repeat(32)));
    assert_eq!(first.5, format!("{{\"by\": \"{AGENT}\", \"first\": true, \"method\": \"passkey\", \"passkeys\": 2}}"));
    let kinds: Vec<(&str, Option<&str>)> = rows.iter().map(|r| (r.0.as_str(), r.1.as_deref())).collect();
    assert_eq!(kinds, [("agent", Some(AGENT)), ("contact", Some(CONTACT)), ("system", None), ("bot", None)]);
    let broken: Option<i64> = sqlx::query_scalar("SELECT audit.verify_chain()").fetch_one(&pool).await?;
    assert_eq!(broken, None);

    // L'audit suit la transaction de l'application : annulée, la ligne disparaît.
    let mut tx = as_role(&pool, "app_rw").await?;
    audit::append(&mut tx, all.first().ok_or("aucune entrée")?).await?;
    tx.rollback().await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM audit.audit_log").fetch_one(&pool).await?;
    assert_eq!(count, 4);
    Ok(())
}

#[tokio::test]
async fn ac_p0_t6_largest_rust_details_accepted_by_database() -> TestResult<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    // Les plus gros détails que les types Rust permettent passent `audit.details_ok` : relever une borne d'un seul côté
    // ferait échouer l'audit en production, donc la transaction métier qui le contient.
    let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    let segment = "z".repeat(32);
    let value = code(leak([segment.as_str(); 4].join(".")))?;
    let mut details = AuditDetails::new();
    for n in 0..domain::limits::AUDIT_DETAILS_MAX_ENTRIES {
        details.insert(code(leak(format!("k{n:0>31}")))?, AuditValue::Code(value))?;
    }
    let mut entry = entries()?.remove(0);
    entry.details = details;
    append_all(&pool, &[entry]).await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM audit.audit_log").fetch_one(&pool).await?;
    assert_eq!(count, 1);
    Ok(())
}

#[tokio::test]
async fn ac_p0_t6_store_errors_keep_only_sqlstate() -> TestResult<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    // app_ro ne peut pas écrire dans l'audit : l'erreur ne garde que le SQLSTATE, jamais le message ni le DETAIL de PostgreSQL.
    let mut tx = as_role(&pool, "app_ro").await?;
    let error = audit::append(&mut tx, &entries()?.remove(0)).await.err();
    assert_eq!(error.as_ref().map(ToString::to_string).as_deref(), Some("base de données (SQLSTATE 42501)"));
    assert!(!format!("{error:?}").contains("audit_append"), "{error:?}");
    Ok(())
}
