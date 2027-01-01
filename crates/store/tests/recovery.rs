//! P0-T8b3a : codes de récupération (SPEC F-AUTH-3, AC-AUTH-4), sous le rôle de l'application. Seules les empreintes
//! SHA-256 sont en base ; un code ne sert qu'une fois et n'ouvre qu'une session « recovery » de 15 min.

mod common;

use std::error::Error;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role, sqlstate};
use domain::audit::IpHash;
use domain::{AgentId, DisplayName, EmailAddress, Role, Timestamp, limits};
use sqlx::pool::PoolConnection;
use sqlx::{Connection, PgPool, Postgres};
use store::invitations::{self, TokenHash};
use store::recovery::{self, CodesOwner, RecoveryCodeHash, RecoveryLogin};
use store::sessions::{self, ReauthPurpose, ReauthTokenHash, SessionHash, SessionKind};

type R<T> = Result<T, Box<dyn Error>>;

/// 2026-11-30T00:00:00Z, en microsecondes.
const NOW: i64 = 1_796_000_000_000_000;

async fn app_rw(pool: &PgPool) -> R<PoolConnection<Postgres>> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SELECT set_config('role', 'app_rw', false)").execute(&mut *conn).await?;
    Ok(conn)
}

/// Connexion du test, sans le rôle `app_rw` qu'une connexion rendue au pool peut garder.
async fn owner(pool: &PgPool) -> R<PoolConnection<Postgres>> {
    let mut conn = pool.acquire().await?;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(conn)
}

async fn count(pool: &PgPool, sql: &'static str) -> R<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(&mut *owner(pool).await?).await?)
}

async fn agent(pool: &PgPool, email: &str) -> R<AgentId> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, 'Aïcha', 'agent') RETURNING id::text",
    )
    .bind(email)
    .fetch_one(&mut *owner(pool).await?)
    .await?;
    Ok(AgentId::parse(&id)?)
}

fn at(micros: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(micros)?)
}

/// Les 10 codes de la série `serie` (octets distincts d'une série à l'autre).
fn codes(serie: u8) -> [RecoveryCodeHash; limits::RECOVERY_CODE_COUNT] {
    std::array::from_fn(|n| {
        RecoveryCodeHash::of_code(&[serie.wrapping_mul(16).wrapping_add(u8::try_from(n).unwrap_or(0)); 16])
    })
}

/// Nouvelle série émise depuis une session complète propre à `serie`, ré-authentifiée si `reauth` (P0-T8b4c2).
async fn regenerate(pool: &PgPool, agent: AgentId, serie: u8, reauth: bool) -> R<bool> {
    let mut conn = app_rw(pool).await?;
    let mut tx = conn.begin().await?;
    let token: [u8; 32] = std::array::from_fn(|i| if i == 0 { 0xEE } else { serie });
    let session = SessionHash::of_token(&token);
    if !sessions::find(&mut tx, &session, at(NOW)?).await?.is_some() {
        sessions::create(&mut tx, &session, agent, at(NOW)?).await?;
    }
    let proof = ReauthTokenHash::of(&[serie; 32], ReauthPurpose::RenewCodes);
    if reauth {
        sqlx::query("UPDATE sessions SET reauth_at = created_at, reauth_token_hash = $2 WHERE id_hash = sha256($1)")
            .bind(token.as_slice())
            .bind(proof.as_bytes().as_slice())
            .execute(&mut *tx)
            .await?;
    }
    let principal = testkit::active_principal(agent, Role::Agent)?;
    let owner = CodesOwner::Reauthenticated { principal: &principal, session: &session, token: &proof };
    let done = recovery::replace(&mut tx, owner, &codes(serie), at(NOW)?).await?;
    tx.commit().await?;
    Ok(done)
}

/// Série `serie` en place, sans trace de la session ni de l'alerte qui ont servi à l'émettre.
async fn issue(pool: &PgPool, agent: AgentId, serie: u8) -> R<()> {
    assert!(regenerate(pool, agent, serie, true).await?, "série {serie} refusée");
    let mut conn = owner(pool).await?;
    sqlx::query("DELETE FROM sessions").execute(&mut *conn).await?;
    sqlx::query("DELETE FROM outbox").execute(&mut *conn).await?;
    Ok(())
}

/// Régénérer les codes exige une ré-authentification récente de la session et la consomme (P0-T8b4c2) ; l'agent est
/// prévenu par email.
#[tokio::test]
async fn ac_p0_t8b_recovery_regeneration_needs_reauth() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "aicha@example.org").await?;
    issue(&pool, id, 1).await?;
    assert!(!regenerate(&pool, id, 2, false).await?, "sans ré-authentification");
    let renewed = "SELECT count(*) FROM outbox WHERE payload->>'template' = 'agent_recovery_codes_renewed' AND payload->>'about' = payload->>'agent_id'";
    assert_eq!(count(&pool, renewed).await?, 0, "rien d'écrit");
    assert!(regenerate(&pool, id, 2, true).await?);
    assert_eq!(count(&pool, renewed).await?, 1, "agent prévenu");
    assert_eq!(count(&pool, "SELECT count(*) FROM sessions WHERE reauth_at IS NOT NULL").await?, 0, "consommée");
    assert!(!regenerate(&pool, id, 2, false).await?, "une seule régénération par ré-authentification");
    assert_eq!(consume(&pool, "aicha@example.org", &[32; 16], 3).await?, Some(id), "la série 2 est en place");
    Ok(())
}

async fn consume(pool: &PgPool, email: &str, code: &[u8; 16], session: u8) -> R<Option<AgentId>> {
    consume_from(pool, email, code, session, None).await
}

/// Comme `consume`, depuis un navigateur qui a déjà la session `old`.
async fn consume_from(
    pool: &PgPool,
    email: &str,
    code: &[u8; 16],
    session: u8,
    old: Option<&SessionHash>,
) -> R<Option<AgentId>> {
    let mut conn = app_rw(pool).await?;
    let mut tx = conn.begin().await?;
    let new_session = SessionHash::of_token(&[session; 32]);
    let email = EmailAddress::parse(email)?;
    let login = RecoveryLogin {
        email: &email,
        code: &RecoveryCodeHash::of_code(code),
        new_session: &new_session,
        old_session: old,
        ip_hash: IpHash::from_bytes([7; 32]),
    };
    let found = recovery::consume(&mut tx, login, at(NOW)?).await?;
    tx.commit().await?;
    Ok(found)
}

#[tokio::test]
async fn ac_p0_t8b_recovery_codes_stored_hashed() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "aicha@example.org").await?;
    issue(&pool, id, 1).await?;
    let stored: Vec<Vec<u8>> = sqlx::query_scalar("SELECT code_hash FROM agent_recovery_codes ORDER BY code_hash")
        .fetch_all(&mut *owner(&pool).await?)
        .await?;
    assert_eq!(stored.len(), limits::RECOVERY_CODE_COUNT);
    assert!(stored.iter().all(|h| h.len() == 32 && !h.windows(16).any(|w| w.iter().all(|b| *b == w[0]))));
    let (action, details): (String, String) =
        sqlx::query_as("SELECT action, details::text FROM audit.audit_log ORDER BY seq DESC LIMIT 1")
            .fetch_one(&mut *owner(&pool).await?)
            .await?;
    assert_eq!((action.as_str(), details.as_str()), ("agent.recovery_codes.issued", "{}"));
    Ok(())
}

/// AC-AUTH-4 : un code ne fonctionne qu'une fois, même pour deux usages simultanés.
#[tokio::test]
async fn ac_p0_t8b_recovery_code_single_use() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "aicha@example.org").await?;
    issue(&pool, id, 1).await?;
    let code = [16u8; 16];
    let (a, b) =
        tokio::join!(consume(&pool, "aicha@example.org", &code, 1), consume(&pool, "Aicha@Example.org", &code, 2));
    let winners = [a?, b?].into_iter().flatten().collect::<Vec<_>>();
    assert_eq!(winners, vec![id], "un seul usage gagne");
    assert_eq!(consume(&pool, "aicha@example.org", &code, 3).await?, None, "déjà utilisé");
    assert_eq!(consume(&pool, "autre@example.org", &[17; 16], 4).await?, None, "code d'un autre compte");
    assert_eq!(count(&pool, "SELECT count(*) FROM sessions").await?, 1);

    let disabled = agent(&pool, "parti@example.org").await?;
    issue(&pool, disabled, 2).await?;
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid")
        .bind(disabled.as_uuid().to_string())
        .execute(&mut *owner(&pool).await?)
        .await?;
    assert_eq!(consume(&pool, "parti@example.org", &[32; 16], 5).await?, None, "compte désactivé");
    Ok(())
}

#[tokio::test]
async fn ac_p0_t8b_recovery_regeneration_invalidates_old() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "aicha@example.org").await?;
    issue(&pool, id, 1).await?;
    issue(&pool, id, 2).await?;
    assert_eq!(consume(&pool, "aicha@example.org", &[16; 16], 1).await?, None, "ancienne série supprimée");
    assert_eq!(consume(&pool, "aicha@example.org", &[32; 16], 2).await?, Some(id));
    assert_eq!(count(&pool, "SELECT count(*) FROM agent_recovery_codes").await?, 10);

    // Migration 0009 : l'application ne peut changer d'un code que sa date d'usage.
    let mut conn = app_rw(&pool).await?;
    for update in
        ["UPDATE agent_recovery_codes SET code_hash = code_hash", "UPDATE agent_recovery_codes SET agent_id = agent_id"]
    {
        assert_eq!(as_role(&mut conn, "app_rw", update).await?.as_deref(), Some(INSUFFICIENT_PRIVILEGE), "{update}");
    }
    Ok(())
}

/// Un code ouvre une session « recovery » de 15 min, révoque les autres sessions de l'agent (appareil perdu ou code
/// volé), prévient l'agent par l'outbox et s'inscrit à l'audit, sans donnée personnelle.
#[tokio::test]
async fn ac_p0_t8b_recovery_code_revokes_sessions_audited_and_notified() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "aicha@example.org").await?;
    let other = agent(&pool, "autre@example.org").await?;
    issue(&pool, id, 1).await?;
    let mut conn = app_rw(&pool).await?;
    for (n, who) in [(8, id), (9, other)] {
        let mut tx = conn.begin().await?;
        sessions::create(&mut tx, &SessionHash::of_token(&[n; 32]), who, at(NOW - 1)?).await?;
        tx.commit().await?;
    }
    assert_eq!(consume(&pool, "aicha@example.org", &[16; 16], 1).await?, Some(id));

    let now = at(NOW + 1)?;
    assert!(sessions::find(&mut conn, &SessionHash::of_token(&[8; 32]), now).await?.is_none(), "ancienne session");
    assert!(sessions::find(&mut conn, &SessionHash::of_token(&[9; 32]), now).await?.is_some(), "autre agent");
    let found = sessions::find(&mut conn, &SessionHash::of_token(&[1; 32]), now).await?.ok_or("session absente")?;
    assert_eq!((found.agent, found.kind), (id, SessionKind::Recovery));
    let end = at(NOW)?.checked_add(limits::RECOVERY_SESSION_VALIDITY)?;
    assert!(sessions::find(&mut conn, &SessionHash::of_token(&[1; 32]), end).await?.is_none(), "15 min au plus");

    let (actor, action, ip): (String, String, Vec<u8>) =
        sqlx::query_as("SELECT actor_id::text, action, ip_hash FROM audit.audit_log ORDER BY seq DESC LIMIT 1")
            .fetch_one(&mut *owner(&pool).await?)
            .await?;
    assert_eq!((actor, action.as_str(), ip), (id.as_uuid().to_string(), "agent.login.recovery_code", vec![7; 32]));
    let payload: String = sqlx::query_scalar("SELECT payload::text FROM outbox WHERE kind = 'notify_agent'")
        .fetch_one(&mut *owner(&pool).await?)
        .await?;
    assert_eq!(
        payload,
        format!(r#"{{"about": "{0}", "agent_id": "{0}", "template": "agent_recovery_code"}}"#, id.as_uuid())
    );

    // Une session « recovery » ne dure jamais plus de 15 min, et l'application ne peut pas en changer le genre.
    let too_long = sqlx::query(
        "INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind)
         VALUES ($1, $2::uuid, now(), now(), now() + interval '16 minutes', 'recovery')",
    )
    .bind([5u8; 32].as_slice())
    .bind(id.as_uuid().to_string())
    .execute(&mut *conn)
    .await;
    assert_eq!(sqlstate(too_long)?.as_deref(), Some(CHECK_VIOLATION));
    let upgraded = as_role(&mut conn, "app_rw", "UPDATE sessions SET kind = 'full'").await?;
    assert_eq!(upgraded.as_deref(), Some(INSUFFICIENT_PRIVILEGE));
    Ok(())
}

/// Demande de l'architecte (relecture de #45) : les codes émis en fin d'enrôlement vont à l'agent que crée
/// l'invitation acceptée (`NewAgent`, preuve rendue par `agents::create_with_passkey`), jamais à un agent désigné par la
/// requête. Qu'on ne puisse ni fabriquer ni copier cette preuve : `ac_p0_t8b_recovery_codes_owner_from_proof` (testkit).
#[tokio::test]
async fn ac_p0_t8b_recovery_codes_issued_at_enrolment() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let admin = agent(&pool, "admin@example.org").await?;
    sqlx::query("UPDATE agents SET role = 'admin'").execute(&mut *owner(&pool).await?).await?;
    let invited = EmailAddress::parse("invitee@example.org")?;
    let token = TokenHash::of_token(&[3; 32]);
    let mut conn = app_rw(&pool).await?;
    invitations::create(&mut conn, &token, &invited, Role::Agent, admin, at(NOW)?).await?;
    let mut tx = conn.begin().await?;
    let accepted = invitations::accept(&mut tx, &token, at(NOW)?).await?;
    let id = AgentId::parse("0193a0f8-0000-7000-8000-000000000001")?;
    let name = DisplayName::parse("Aïcha")?;
    let new = store::agents::create_with_passkey(&mut tx, accepted, id, &name, &[1; 16], "{}", at(NOW)?).await?;
    assert_eq!(new.agent(), id);
    recovery::replace(&mut tx, CodesOwner::NewAgent(&new), &codes(1), at(NOW)?).await?;
    tx.commit().await?;
    let owners: Vec<String> = sqlx::query_scalar("SELECT DISTINCT agent_id::text FROM agent_recovery_codes")
        .fetch_all(&mut *owner(&pool).await?)
        .await?;
    assert_eq!(owners, vec![id.as_uuid().to_string()]);
    assert_eq!(consume(&pool, "invitee@example.org", &[16; 16], 1).await?, Some(id));
    Ok(())
}

/// Demande de l'architecte (relecture de #47) : comme la connexion par passkey, la connexion par code révoque la session
/// déjà présente dans ce navigateur, même celle d'un autre agent (poste partagé), dans la même transaction.
#[tokio::test]
async fn ac_p0_t8b_recovery_login_revokes_browser_session() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "aicha@example.org").await?;
    let other = agent(&pool, "autre@example.org").await?;
    issue(&pool, id, 1).await?;
    let mut conn = app_rw(&pool).await?;
    let (shared, kept) = (SessionHash::of_token(&[9; 32]), SessionHash::of_token(&[8; 32]));
    for hash in [&shared, &kept] {
        let mut tx = conn.begin().await?;
        sessions::create(&mut tx, hash, other, at(NOW - 1)?).await?;
        tx.commit().await?;
    }
    assert_eq!(consume_from(&pool, "aicha@example.org", &[99; 16], 1, Some(&kept)).await?, None, "code faux");
    assert_eq!(consume_from(&pool, "aicha@example.org", &[16; 16], 2, Some(&shared)).await?, Some(id));
    let now = at(NOW + 1)?;
    assert!(sessions::find(&mut conn, &shared, now).await?.is_none(), "session du navigateur révoquée");
    assert!(sessions::find(&mut conn, &kept, now).await?.is_some(), "rien n'est révoqué sur un échec");
    Ok(())
}

/// Renouveler sa feuille n'efface que ses propres codes : ceux d'un collègue ouvrent toujours sa session de récupération.
#[tokio::test]
async fn ac_p0_t8b_recovery_regeneration_spares_other_accounts() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "aicha@example.org").await?;
    let other = agent(&pool, "bilal@example.org").await?;
    issue(&pool, other, 3).await?;
    issue(&pool, id, 1).await?;
    assert!(regenerate(&pool, id, 2, true).await?);
    assert_eq!(count(&pool, "SELECT count(*) FROM agent_recovery_codes").await?, 20, "une feuille entière chacun");
    assert_eq!(consume(&pool, "bilal@example.org", &[48; 16], 9).await?, Some(other), "code du collègue");
    Ok(())
}
