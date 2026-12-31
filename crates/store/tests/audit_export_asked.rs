//! P2-T24 : export du journal d'audit à la demande (D21) : clé du geste, fichier signé, ligne d'audit. Données inventées.

use domain::authz::{CanExportAudit, can_export_audit};
use domain::limits::AUDIT_EXPORT_MAX_BYTES;
use domain::role::Role;
use domain::{AgentId, Timestamp};
use sqlx::postgres::PgPoolOptions;
use sqlx::{Executor, PgPool};
use store::audit::{AuditExport, AuditExportKey, AuditStoreError, verify_export};
use store::audit_export::{Asked, AuditExportError, Last, export, last};
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};
use testkit::erasure::{ADMIN, ADMIN_SESSION, ERASE_TOKEN, NADIA, reauthenticate_admin};

const NOW: i64 = 1_796_000_000_000_000;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn owner() -> R<CanExportAudit> {
    Ok(can_export_audit(&testkit::active_principal(AgentId::parse(ADMIN)?, Role::Owner)?)?)
}

fn key() -> R<AuditExportKey> {
    Ok(AuditExportKey::derive(&[0x21; 32])?)
}

/// Un groupe de connexions au rôle `role`.
async fn as_role(pool: &PgPool, role: &'static str) -> R<PgPool> {
    let options = pool.connect_options().as_ref().clone().options([("role", role)]);
    Ok(PgPoolOptions::new().max_connections(2).connect_with(options).await?)
}

async fn base(lines: i32) -> R<(PgPool, testkit::db::TestDb)> {
    let (pool, db) = testkit::db::fresh().await?;
    testkit::erasure::seed(&pool).await?;
    sqlx::query(
        "SELECT audit.audit_append('system', NULL, 'tag.created', NULL, NULL, '{}'::jsonb) FROM generate_series(1, $1)",
    )
    .bind(lines)
    .execute(&pool)
    .await?;
    Ok((pool, db))
}

async fn sign(pool: &PgPool, purpose: ReauthPurpose) -> R {
    reauthenticate_admin(pool, NADIA, NOW).await?;
    sqlx::query("UPDATE sessions SET reauth_token_hash = $1 WHERE id_hash = sha256($2)")
        .bind(ReauthTokenHash::of(&ERASE_TOKEN, purpose).as_bytes().as_slice())
        .bind(ADMIN_SESSION.as_slice())
        .execute(pool)
        .await?;
    Ok(())
}

/// Demande avec les vrais rôles : lecture par `app_ro`, clé et audit par `app_rw`.
async fn ask(pool: &PgPool, after: i64, max_bytes: usize) -> R<Result<AuditExport, AuditExportError>> {
    let (ro, rw) = (as_role(pool, "app_ro").await?, as_role(pool, "app_rw").await?);
    let token = ReauthTokenHash::of(&ERASE_TOKEN, ReauthPurpose::ExportAudit);
    let session = SessionHash::of_token(&ADMIN_SESSION);
    let asked = Asked { session: &session, token: &token, after, max_bytes };
    Ok(export(&ro, &rw, &owner()?, asked, &key()?, Timestamp::from_unix_micros(NOW)?).await)
}

async fn written(pool: &PgPool) -> R<Vec<String>> {
    let sql = "SELECT concat_ws('|', actor_kind, actor_id, details) FROM audit.audit_log
               WHERE action = 'audit.exported' ORDER BY seq";
    Ok(sqlx::query_scalar(sql).fetch_all(pool).await?)
}

/// Sans clé, ou avec celle d'un autre geste, rien n'est lu ni écrit. Une ligne de départ absente laisse la clé servir ; elle
/// ne sert qu'une fois.
#[tokio::test]
async fn ac_p2_t24_export_consumes_the_key_of_this_gesture() -> R {
    let (pool, _db) = base(3).await?;
    let max = AUDIT_EXPORT_MAX_BYTES;
    assert!(matches!(ask(&pool, 0, max).await?, Err(AuditExportError::Reauth)), "sans clé");
    for other in [ReauthPurpose::ExportEverything, ReauthPurpose::SensitiveSettings] {
        sign(&pool, other).await?;
        assert!(matches!(ask(&pool, 0, max).await?, Err(AuditExportError::Reauth)), "{other:?}");
        assert!(matches!(ask(&pool, 9_999, max).await?, Err(AuditExportError::Reauth)), "la clé d'abord");
    }
    sign(&pool, ReauthPurpose::ExportAudit).await?;
    let absent = ask(&pool, 9_999, max).await?;
    assert!(matches!(absent, Err(AuditExportError::Store(AuditStoreError::AnchorMissing))), "{absent:?}");
    assert_eq!(written(&pool).await?, Vec::<String>::new());
    assert_eq!(last(&pool, &owner()?).await?, None);

    let file = ask(&pool, 0, max).await??;
    let verified = verify_export(&file.jsonl, &key()?, &[0; 32])?;
    assert!(verified.complete && !file.jsonl.contains("audit.exported"), "la ligne de l'export le suit");
    let (rows, seq) = (verified.rows, verified.last_seq);
    let line = format!("agent|{ADMIN}|{{\"last\": {seq}, \"rows\": {rows}, \"after\": 0, \"complete\": true}}");
    assert_eq!(written(&pool).await?, [line]);
    assert_eq!(last(&pool, &owner()?).await?, Some(Last { seq, complete: true }));
    let other = testkit::active_principal(AgentId::parse("0190a8f0-0000-7000-8000-0000000000b7")?, Role::Owner)?;
    assert_eq!(last(&pool, &can_export_audit(&other)?).await?, None, "un autre propriétaire n'a pas ce fichier");
    assert!(matches!(ask(&pool, 0, max).await?, Err(AuditExportError::Reauth)), "déjà utilisée");
    Ok(())
}

/// Coupé par la borne, le journal continue dans un deuxième fichier raccroché au premier : ensemble, toutes les lignes.
#[tokio::test]
async fn ac_p2_t24_export_goes_on_from_the_last_file() -> R {
    let (pool, _db) = base(20).await?;
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM audit.audit_log").fetch_one(&pool).await?;
    sign(&pool, ReauthPurpose::ExportAudit).await?;
    let first = ask(&pool, 0, 4_096).await??;
    let one = verify_export(&first.jsonl, &key()?, &[0; 32])?;
    assert!(!one.complete && one.rows > 0);
    let left = last(&pool, &owner()?).await?.ok_or("aucun export")?;
    assert_eq!(left, Last { seq: one.last_seq, complete: false });

    sign(&pool, ReauthPurpose::ExportAudit).await?;
    let second = ask(&pool, left.seq, AUDIT_EXPORT_MAX_BYTES).await??;
    let two = verify_export(&second.jsonl, &key()?, &one.last_hash)?;
    // Le deuxième contient aussi la ligne du premier export.
    assert_eq!(i64::try_from(one.rows + two.rows)?, total + 1);
    assert_eq!(last(&pool, &owner()?).await?, Some(Last { seq: two.last_seq, complete: true }));
    Ok(())
}

/// Un compte désactivé après avoir confirmé n'emporte rien.
#[tokio::test]
async fn ac_p2_t24_export_is_refused_to_a_disabled_account() -> R {
    let (pool, _db) = base(1).await?;
    sign(&pool, ReauthPurpose::ExportAudit).await?;
    pool.execute("UPDATE agents SET disabled_at = now() WHERE role = 'admin'").await?;
    assert!(matches!(ask(&pool, 0, AUDIT_EXPORT_MAX_BYTES).await?, Err(AuditExportError::Reauth)));
    assert_eq!(written(&pool).await?, Vec::<String>::new());
    Ok(())
}

/// La clé est relue après la lecture : reprise entre-temps, le fichier déjà lu ne sort pas et rien n'est écrit.
#[tokio::test]
async fn ac_p2_t24_export_checks_the_key_again_after_reading() -> R {
    let (pool, _db) = base(1).await?;
    sign(&pool, ReauthPurpose::ExportAudit).await?;
    let mut hold = pool.begin().await?;
    hold.execute("LOCK TABLE audit.audit_log IN ACCESS EXCLUSIVE MODE").await?;
    let taken = async {
        // La lecture attend ce verrou : la première vérification est passée.
        testkit::db::wait_for_locks(&pool, 1).await?;
        hold.execute("UPDATE sessions SET reauth_at = NULL, reauth_token_hash = NULL").await?;
        hold.commit().await?;
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    let (asked, taken) = tokio::join!(ask(&pool, 0, AUDIT_EXPORT_MAX_BYTES), taken);
    taken?;
    assert!(matches!(asked?, Err(AuditExportError::Reauth)));
    assert_eq!(written(&pool).await?, Vec::<String>::new());
    Ok(())
}
