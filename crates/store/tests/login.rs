//! P0-T8b2b : ce qui suit une signature de passkey vérifiée (`sessions::login`), dans une seule transaction et sous
//! le rôle de l'application : passkey mise à jour, ancienne session révoquée, nouvelle session, alerte par email
//! (outbox `notify_agent`), puis l'audit `agent.login` en dernier (SPEC F-AUTH-3, F-AUTH-6, AC-AUTH-5).

use std::error::Error;

use domain::audit::IpHash;
use domain::{AgentId, Timestamp, limits};
use sqlx::pool::PoolConnection;
use sqlx::{Connection, PgPool, Postgres};
use store::sessions::{self, Login, SessionHash};

type R<T> = Result<T, Box<dyn Error>>;

/// 2026-11-30T00:00:00Z, en microsecondes.
const NOW: i64 = 1_796_000_000_000_000;

async fn app_rw(pool: &PgPool) -> R<PoolConnection<Postgres>> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SELECT set_config('role', 'app_rw', false)").execute(&mut *conn).await?;
    Ok(conn)
}

async fn agent(pool: &PgPool, email: &str, passkeys: &[u8]) -> R<AgentId> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, 'Aïcha', 'agent') RETURNING id::text",
    )
    .bind(email)
    .fetch_one(pool)
    .await?;
    for n in passkeys {
        sqlx::query(
            "INSERT INTO agent_passkeys (credential_id, agent_id, passkey_json, label) VALUES ($1, $2::uuid, '{}', 'P')",
        )
        .bind([*n; 16].as_slice())
        .bind(&id)
        .execute(pool)
        .await?;
    }
    Ok(AgentId::parse(&id)?)
}

fn login<'a>(agent: AgentId, credential: &'a [u8], new: &'a SessionHash, old: Option<&'a SessionHash>) -> Login<'a> {
    Login {
        agent,
        credential_id: credential,
        passkey_json: None,
        new_session: new,
        old_session: old,
        ip_hash: IpHash::from_bytes([7; 32]),
    }
}

async fn run(pool: &PgPool, request: Login<'_>) -> R<Option<sessions::LoggedIn>> {
    let mut conn = app_rw(pool).await?;
    let mut tx = conn.begin().await?;
    let done = sessions::login(&mut tx, request, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok(done)
}

/// Connexion du test, sans le rôle `app_rw` qu'une connexion rendue au pool peut garder (droits de l'audit).
async fn owner(pool: &PgPool) -> R<PoolConnection<Postgres>> {
    let mut conn = pool.acquire().await?;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(conn)
}

async fn count(pool: &PgPool, sql: &'static str) -> R<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(&mut *owner(pool).await?).await?)
}

#[tokio::test]
async fn ac_p0_t8b_login_rotates_session() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "aicha@example.org", &[1]).await?;
    let (first, second) = (SessionHash::of_token(&[1; 32]), SessionHash::of_token(&[2; 32]));
    run(&pool, login(id, &[1; 16], &first, None)).await?.ok_or("connexion refusée")?;
    run(&pool, login(id, &[1; 16], &second, Some(&first))).await?.ok_or("connexion refusée")?;
    let mut conn = app_rw(&pool).await?;
    let now = Timestamp::from_unix_micros(NOW + 1)?;
    assert!(sessions::find(&mut conn, &first, now).await?.is_none(), "l'ancienne session est révoquée");
    assert!(sessions::find(&mut conn, &second, now).await?.is_some(), "la nouvelle est utilisable");
    assert_eq!(count(&pool, "SELECT count(*) FROM sessions WHERE revoked_at IS NULL").await?, 1);
    Ok(())
}

#[tokio::test]
async fn ac_p0_t8b_login_audited_without_personal_data() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "aicha@example.org", &[1]).await?;
    let new = SessionHash::of_token(&[1; 32]);
    let mut request = login(id, &[1; 16], &new, None);
    request.passkey_json = Some(r#"{"counter": 8}"#);
    run(&pool, request).await?.ok_or("connexion refusée")?;

    let (actor, action, ip, details): (String, String, Vec<u8>, String) = sqlx::query_as(
        "SELECT actor_id::text, action, ip_hash, details::text FROM audit.audit_log ORDER BY seq DESC LIMIT 1",
    )
    .fetch_one(&mut *owner(&pool).await?)
    .await?;
    assert_eq!(
        (actor, action.as_str(), ip, details.as_str()),
        (id.as_uuid().to_string(), "agent.login", vec![7; 32], "{}")
    );
    let (payload, key): (String, String) =
        sqlx::query_as("SELECT payload::text, idempotency_key FROM outbox WHERE kind = 'notify_agent'")
            .fetch_one(&mut *owner(&pool).await?)
            .await?;
    assert_eq!(payload, format!(r#"{{"about": "{0}", "agent_id": "{0}", "template": "agent_login"}}"#, id.as_uuid()));
    assert!(!format!("{payload}{key}").contains('@'), "ni adresse ni autre donnée personnelle");
    let (json, used): (String, bool) =
        sqlx::query_as("SELECT passkey_json::text, last_used_at IS NOT NULL FROM agent_passkeys")
            .fetch_one(&mut *owner(&pool).await?)
            .await?;
    assert_eq!((json.as_str(), used), (r#"{"counter": 8}"#, true), "compteur de signatures enregistré");
    Ok(())
}

/// L'acteur est celui de la passkey vérifiée : une passkey d'un autre agent, ou un compte désactivé, n'ouvre rien.
#[tokio::test]
async fn ac_p0_t8b_audit_actor_from_verified_passkey() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "aicha@example.org", &[1]).await?;
    let other = agent(&pool, "autre@example.org", &[2]).await?;
    let new = SessionHash::of_token(&[1; 32]);
    assert!(run(&pool, login(id, &[2; 16], &new, None)).await?.is_none(), "passkey d'un autre agent");
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid")
        .bind(other.as_uuid().to_string())
        .execute(&pool)
        .await?;
    assert!(run(&pool, login(other, &[2; 16], &new, None)).await?.is_none(), "compte désactivé");
    assert_eq!(count(&pool, "SELECT count(*) FROM sessions").await?, 0);
    assert_eq!(count(&pool, "SELECT count(*) FROM outbox").await?, 0);
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'agent.login'").await?, 0);
    Ok(())
}

#[tokio::test]
async fn ac_p0_t8b_second_passkey_reminder() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let one = agent(&pool, "une@example.org", &[1]).await?;
    let two = agent(&pool, "deux@example.org", &[2, 3]).await?;
    for n in 1..=2u8 {
        let hash = SessionHash::of_token(&[n; 32]);
        let done = run(&pool, login(one, &[1; 16], &hash, None)).await?.ok_or("connexion refusée")?;
        assert!(done.remind_second_passkey, "une seule passkey : rappel à chaque connexion");
    }
    let hash = SessionHash::of_token(&[9; 32]);
    let done = run(&pool, login(two, &[3; 16], &hash, None)).await?.ok_or("connexion refusée")?;
    assert!(!done.remind_second_passkey, "deux passkeys : plus de rappel");
    Ok(())
}

/// Demande de l'architecte : une signature valide dont le compteur recule (passkey peut-être copiée) est refusée par
/// webauthn-rs, et le refus est inscrit à l'audit, au nom du système, avec l'agent visé et l'empreinte de l'IP.
#[tokio::test]
async fn ac_p0_t8b_counter_regression_audited() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "aicha@example.org", &[1]).await?;
    let mut conn = app_rw(&pool).await?;
    sessions::counter_regression(&mut conn, id, IpHash::from_bytes([7; 32])).await?;
    let (kind, action, target, ip, details): (String, String, String, Vec<u8>, String) = sqlx::query_as(
        "SELECT actor_kind, action, target, ip_hash, details::text FROM audit.audit_log ORDER BY seq DESC LIMIT 1",
    )
    .fetch_one(&mut *owner(&pool).await?)
    .await?;
    let expected = ("system", "agent.login.counter_regression", format!("agent:{}", id.as_uuid()), vec![7; 32], "{}");
    assert_eq!((kind.as_str(), action.as_str(), target, ip, details.as_str()), expected);
    assert_eq!(count(&pool, "SELECT count(*) FROM sessions").await?, 0, "aucune session");
    Ok(())
}

/// Audit du 9 déc. 2026 (relecture du lot 3) : la connexion attend la ligne de l'agent quand l'ajout ou le retrait
/// d'une passkey la tient (`FOR UPDATE`). Le verrou vient de la clé étrangère de la nouvelle session (`FOR KEY SHARE`,
/// incompatible avec `FOR UPDATE`) : une récupération en cours (qui retire les passkeys et ferme toutes les sessions)
/// passe avant ou après, jamais au milieu. Ce test garde cette propriété si le code change.
#[tokio::test]
async fn ac_p0_t8b_login_waits_for_account_lock() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "a@example.org", &[1]).await?;
    let mut holder = pool.begin().await?;
    sqlx::query("SELECT 1 FROM agents WHERE id = $1::uuid FOR UPDATE")
        .bind(id.as_uuid().to_string())
        .execute(&mut *holder)
        .await?;
    let new = SessionHash::of_token(&[2; 32]);
    let mut conn = app_rw(&pool).await?;
    let mut tx = conn.begin().await?;
    sqlx::query("SET LOCAL lock_timeout = '200ms'").execute(&mut *tx).await?;
    let blocked = sessions::login(&mut tx, login(id, &[1; 16], &new, None), Timestamp::from_unix_micros(NOW)?).await;
    let code = match blocked {
        Err(sessions::SessionError::Database { code }) => code,
        other => return Err(format!("attente du verrou attendue : {other:?}").into()),
    };
    assert_eq!(code.as_deref(), Some("55P03"), "la connexion attend le compte tenu ailleurs");
    tx.rollback().await?;
    holder.rollback().await?;
    assert_eq!(count(&pool, "SELECT count(*) FROM sessions").await?, 0);
    Ok(())
}

/// P5-T14e2 : « fermer mes autres sessions » rend le nombre fermé et prévient le compte lui-même (`about`), une fois ;
/// sans autre session, rien n'est écrit.
#[tokio::test]
async fn ac_p5_t14_sessions_revoked_alert_for_the_account() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "aicha@example.org", &[1]).await?;
    let hashes = [SessionHash::of_token(&[1; 32]), SessionHash::of_token(&[2; 32]), SessionHash::of_token(&[3; 32])];
    for hash in &hashes {
        run(&pool, login(id, &[1; 16], hash, None)).await?.ok_or("connexion refusée")?;
    }
    let principal = testkit::active_principal(id, domain::Role::Agent)?;
    let [_, _, current] = &hashes;
    for expected in [2, 0] {
        let mut conn = app_rw(&pool).await?;
        let mut tx = conn.begin().await?;
        let revoked =
            sessions::revoke_others(&mut tx, current, &principal, Timestamp::from_unix_micros(NOW + 1)?).await?;
        tx.commit().await?;
        assert_eq!(revoked, expected);
    }
    let alerts = "SELECT count(*) FROM outbox WHERE payload->>'template' = 'agent_sessions_revoked'
                  AND payload->>'about' = payload->>'agent_id'";
    assert_eq!(count(&pool, alerts).await?, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM sessions WHERE revoked_at IS NULL").await?, 1);
    Ok(())
}

/// Le maximum de sessions ouvertes se compte par personne : une connexion de plus ferme la plus ancienne de ce compte,
/// jamais celle d'un collègue.
#[tokio::test]
async fn ac_p0_t8b_session_cap_spares_other_accounts() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "aicha@example.org", &[1]).await?;
    let other = agent(&pool, "bilal@example.org", &[2]).await?;
    let colleague = SessionHash::of_token(&[200; 32]);
    run(&pool, login(other, &[2; 16], &colleague, None)).await?.ok_or("connexion refusée")?;
    // Plus ancienne que toutes celles d'Aïcha.
    sqlx::query(
        "UPDATE sessions SET created_at = created_at - interval '1 hour', expires_at = expires_at - interval '1 hour'",
    )
    .execute(&mut *owner(&pool).await?)
    .await?;
    for n in 0..=u8::try_from(limits::SESSIONS_PER_AGENT_MAX)? {
        run(&pool, login(id, &[1; 16], &SessionHash::of_token(&[n; 32]), None)).await?.ok_or("connexion refusée")?;
    }
    let open: Vec<(String, i64)> = sqlx::query_as(
        "SELECT a.email::text, count(*) FROM sessions s JOIN agents a ON a.id = s.agent_id
         WHERE s.revoked_at IS NULL GROUP BY 1 ORDER BY 1",
    )
    .fetch_all(&mut *owner(&pool).await?)
    .await?;
    let most = i64::try_from(limits::SESSIONS_PER_AGENT_MAX)?;
    assert_eq!(open, [("aicha@example.org".to_owned(), most), ("bilal@example.org".to_owned(), 1)]);
    Ok(())
}
