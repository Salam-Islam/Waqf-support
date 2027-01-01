//! P0-T8b4c1 : ré-authentification par passkey récente (SPEC F-AUTH-3), sous le rôle de l'application. Elle est
//! rattachée à une seule session complète, vaut `limits::REAUTH_VALIDITY` au plus et ne sert qu'une fois : l'action
//! sensible la consomme (`reauth_at` remis à zéro) dans sa propre transaction.
//! Relecture de sécurité de P0 (H1) : la ré-authentification remplace la session (rotation, même échéance) et pose un
//! jeton à usage unique, lié à l'action visée, que l'action sensible doit présenter.

use std::error::Error;

use domain::{AgentId, Timestamp, limits};
use sqlx::pool::PoolConnection;
use sqlx::{Connection, PgPool, Postgres};
use store::sessions::{self, Reauth, ReauthPurpose, ReauthTokenHash, SessionHash};

type R<T> = Result<T, Box<dyn Error>>;

/// 2026-11-30T00:00:00Z, en microsecondes.
const NOW: i64 = 1_796_000_000_000_000;

async fn app_rw(pool: &PgPool) -> R<PoolConnection<Postgres>> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SELECT set_config('role', 'app_rw', false)").execute(&mut *conn).await?;
    Ok(conn)
}

async fn owner(pool: &PgPool) -> R<PoolConnection<Postgres>> {
    let mut conn = pool.acquire().await?;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(conn)
}

/// Agent avec une passkey `[n; 16]` et une session complète `[n; 32]`.
async fn agent(pool: &PgPool, n: u8) -> R<(AgentId, SessionHash)> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, 'Aïcha', 'agent') RETURNING id::text",
    )
    .bind(format!("a{n}@example.org"))
    .fetch_one(&mut *owner(pool).await?)
    .await?;
    sqlx::query(
        "INSERT INTO agent_passkeys (credential_id, agent_id, passkey_json, label) VALUES ($1, $2::uuid, '{}', 'P')",
    )
    .bind([n; 16].as_slice())
    .bind(&id)
    .execute(&mut *owner(pool).await?)
    .await?;
    let id = AgentId::parse(&id)?;
    let session = SessionHash::of_token(&[n; 32]);
    open(pool, &session, id).await?;
    Ok((id, session))
}

async fn open(pool: &PgPool, session: &SessionHash, agent: AgentId) -> R<()> {
    let mut conn = app_rw(pool).await?;
    let mut tx = conn.begin().await?;
    sessions::create(&mut tx, session, agent, Timestamp::from_unix_micros(NOW)?).await?;
    tx.commit().await?;
    Ok(())
}

/// Jeton de ré-authentification de test, pour `purpose`.
fn token(purpose: ReauthPurpose) -> ReauthTokenHash {
    ReauthTokenHash::of(&[7; 32], purpose)
}

/// Ré-authentification de la session `old`, remplacée par `new` ; jeton pour l'ajout de passkey.
async fn reauth(
    pool: &PgPool,
    old: &SessionHash,
    new: &SessionHash,
    agent: AgentId,
    credential: u8,
    at: i64,
) -> R<bool> {
    let mut conn = app_rw(pool).await?;
    let mut tx = conn.begin().await?;
    let token = token(ReauthPurpose::AddPasskey);
    let request = Reauth {
        session: old,
        new_session: new,
        token: &token,
        agent,
        credential_id: &[credential; 16],
        passkey_json: None,
    };
    let done = sessions::reauthenticate(&mut tx, request, Timestamp::from_unix_micros(at)?).await?;
    tx.commit().await?;
    Ok(done)
}

async fn consume_with(
    pool: &PgPool,
    session: &SessionHash,
    agent: AgentId,
    token: &ReauthTokenHash,
    at: i64,
) -> R<bool> {
    let mut conn = app_rw(pool).await?;
    let mut tx = conn.begin().await?;
    let done = sessions::consume_reauth(&mut tx, session, agent, token, Timestamp::from_unix_micros(at)?).await?;
    tx.commit().await?;
    Ok(done)
}

async fn consume(pool: &PgPool, session: &SessionHash, agent: AgentId, at: i64) -> R<bool> {
    consume_with(pool, session, agent, &token(ReauthPurpose::AddPasskey), at).await
}

async fn fresh(pool: &PgPool, session: &SessionHash, at: i64) -> R<bool> {
    let found = sessions::find(&mut *app_rw(pool).await?, session, Timestamp::from_unix_micros(at)?).await?;
    Ok(found.ok_or("session introuvable")?.reauthenticated)
}

#[tokio::test]
async fn ac_p0_t8b_reauth_bound_to_session_and_consumed_once() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, old) = agent(&pool, 1).await?;
    let current = SessionHash::of_token(&[8; 32]);
    let other = SessionHash::of_token(&[9; 32]);
    open(&pool, &other, id).await?;
    assert!(!fresh(&pool, &old, NOW + 1).await?, "pas de ré-authentification à la connexion");

    assert!(reauth(&pool, &old, &current, id, 1, NOW + 1).await?);
    assert!(fresh(&pool, &current, NOW + 2).await?);
    assert!(!fresh(&pool, &other, NOW + 2).await?, "seule la session qui a signé est ré-authentifiée");
    assert!(!consume(&pool, &other, id, NOW + 2).await?, "une autre session de l'agent ne peut pas la consommer");

    assert!(consume(&pool, &current, id, NOW + 3).await?);
    assert!(!consume(&pool, &current, id, NOW + 4).await?, "une seule action sensible par ré-authentification");
    assert!(!fresh(&pool, &current, NOW + 4).await?, "reauth_at remis à zéro");

    let action: String = sqlx::query_scalar(
        "SELECT action FROM audit.audit_log WHERE action LIKE 'agent.reauth%' ORDER BY seq DESC LIMIT 1",
    )
    .fetch_one(&mut *owner(&pool).await?)
    .await?;
    assert_eq!(action, "agent.reauth");
    Ok(())
}

/// Relecture de sécurité de P0 (H1) : la ré-authentification révoque la session qui l'a demandée et en ouvre une neuve
/// avec la même échéance ; le jeton ne vaut que pour l'action visée.
#[tokio::test]
async fn ac_p0_t8b_reauth_rotates_session() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, old) = agent(&pool, 1).await?;
    let new = SessionHash::of_token(&[8; 32]);
    assert!(reauth(&pool, &old, &new, id, 1, NOW + 1).await?);
    let mut conn = app_rw(&pool).await?;
    assert!(
        sessions::find(&mut conn, &old, Timestamp::from_unix_micros(NOW + 2)?).await?.is_none(),
        "cookie copié : mort"
    );
    assert!(fresh(&pool, &new, NOW + 2).await?);
    let expiries: Vec<bool> = sqlx::query_scalar(
        "SELECT expires_at = (SELECT expires_at FROM sessions WHERE id_hash = $1) FROM sessions WHERE id_hash = $2",
    )
    .bind(old.as_bytes().as_slice())
    .bind(new.as_bytes().as_slice())
    .fetch_all(&mut *owner(&pool).await?)
    .await?;
    assert_eq!(expiries, vec![true], "la ré-authentification ne prolonge pas la session");
    assert!(!reauth(&pool, &old, &SessionHash::of_token(&[6; 32]), id, 1, NOW + 2).await?, "session déjà remplacée");

    assert!(
        !consume_with(&pool, &new, id, &token(ReauthPurpose::RenewCodes), NOW + 3).await?,
        "jeton d'une autre action"
    );
    assert!(
        !consume_with(&pool, &new, id, &ReauthTokenHash::of(&[8; 32], ReauthPurpose::AddPasskey), NOW + 3).await?,
        "autre jeton"
    );
    assert!(consume(&pool, &new, id, NOW + 3).await?);
    Ok(())
}

#[tokio::test]
async fn ac_p0_t8b_reauth_expires() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, session) = agent(&pool, 1).await?;
    let validity = i64::try_from(limits::REAUTH_VALIDITY.as_micros())?;
    let new = SessionHash::of_token(&[8; 32]);
    assert!(reauth(&pool, &session, &new, id, 1, NOW).await?);
    assert!(fresh(&pool, &new, NOW + validity - 1).await?);
    assert!(!fresh(&pool, &new, NOW + validity).await?, "au-delà de 5 min : à refaire");
    assert!(!consume(&pool, &new, id, NOW + validity).await?);
    assert!(!fresh(&pool, &new, NOW - 1).await?, "horloge revenue en arrière : pas récente, par prudence");
    Ok(())
}

#[tokio::test]
async fn ac_p0_t8b_reauth_needs_own_passkey_and_full_session() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, session) = agent(&pool, 1).await?;
    let (other, _) = agent(&pool, 2).await?;
    let new = SessionHash::of_token(&[8; 32]);
    assert!(!reauth(&pool, &session, &new, id, 2, NOW + 1).await?, "passkey d'un autre agent");
    assert!(!reauth(&pool, &session, &new, other, 2, NOW + 1).await?, "session d'un autre agent");
    assert!(!fresh(&pool, &session, NOW + 2).await?);

    // Session « recovery » : jamais de ré-authentification, même en écrivant directement en base.
    let recovery = SessionHash::of_token(&[5; 32]);
    sqlx::query(
        "INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind)
         VALUES ($1, $2::uuid, to_timestamp($3::bigint / 1000000), to_timestamp($3::bigint / 1000000),
                 to_timestamp($3::bigint / 1000000) + interval '10 minutes', 'recovery')",
    )
    .bind(recovery.as_bytes().as_slice())
    .bind(id.as_uuid().to_string())
    .bind(NOW)
    .execute(&mut *owner(&pool).await?)
    .await?;
    assert!(!reauth(&pool, &recovery, &new, id, 1, NOW + 1).await?, "session recovery");
    let opened: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions WHERE id_hash = $1")
        .bind(new.as_bytes().as_slice())
        .fetch_one(&mut *owner(&pool).await?)
        .await?;
    assert_eq!(opened, 0, "aucune session ouverte pour un refus");
    let forced = sqlx::query("UPDATE sessions SET reauth_at = expires_at WHERE kind = 'recovery'")
        .execute(&mut *owner(&pool).await?)
        .await;
    assert!(forced.is_err(), "contrainte de la base : pas de reauth_at sur une session recovery");
    let audited: i64 = sqlx::query_scalar("SELECT count(*) FROM audit.audit_log WHERE action = 'agent.reauth'")
        .fetch_one(&mut *owner(&pool).await?)
        .await?;
    assert_eq!(audited, 0, "rien d'écrit pour un refus");
    Ok(())
}

/// Audit du 22 déc. 2026 (S6) : passkey retirée ailleurs pendant la ré-authentification (simulée par un déclencheur,
/// entre l'ouverture de la nouvelle session et l'usage de la passkey) : refus, et rien n'est écrit. La session en
/// cours reste ouverte.
#[tokio::test]
async fn ac_p2_t21b_refused_reauth_keeps_the_session() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, old) = agent(&pool, 1).await?;
    let new = SessionHash::of_token(&[8; 32]);
    sqlx::raw_sql(
        "CREATE FUNCTION public.retire() RETURNS trigger LANGUAGE plpgsql SECURITY DEFINER AS
           'BEGIN DELETE FROM public.agent_passkeys WHERE agent_id = NEW.agent_id; RETURN NEW; END';
         CREATE TRIGGER retire AFTER INSERT ON public.sessions FOR EACH ROW EXECUTE FUNCTION public.retire()",
    )
    .execute(&mut *owner(&pool).await?)
    .await?;
    assert!(!reauth(&pool, &old, &new, id, 1, NOW + 1).await?);
    assert!(!fresh(&pool, &old, NOW + 2).await?, "session en cours gardée, sans ré-authentification");
    let left = sessions::find(&mut *app_rw(&pool).await?, &new, Timestamp::from_unix_micros(NOW + 2)?).await?;
    assert!(left.is_none(), "pas de nouvelle session");
    Ok(())
}

/// Une session fermée, expirée ou inactive depuis trop longtemps ne signe plus (F-AUTH-4), et la signature qu'elle portait
/// n'autorise plus aucune action sensible, même encore récente. Ni l'une ni l'autre ne valent pour un autre compte.
#[tokio::test]
async fn ac_p0_t8b_reauth_refused_on_unusable_session() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let dead = [
        "UPDATE sessions SET revoked_at = created_at",
        "UPDATE sessions SET expires_at = to_timestamp($1 / 1000000) + interval '1 second'",
        "UPDATE sessions SET last_seen_at = to_timestamp($1 / 1000000) - interval '13 hours'",
    ];
    for (n, change) in (1_u8..).zip(dead) {
        let (id, old) = agent(&pool, n).await?;
        let current = SessionHash::of_token(&[n + 100; 32]);
        assert!(reauth(&pool, &old, &current, id, n, NOW + 1).await?);
        let mut conn = owner(&pool).await?;
        let mut kill = sqlx::query(change);
        if change.contains("$1") {
            kill = kill.bind(NOW);
        }
        kill.execute(&mut *conn).await?;
        drop(conn);
        let later = NOW + 2_000_000;
        assert!(!consume(&pool, &current, id, later).await?, "signature consommée : {change}");
        let next = SessionHash::of_token(&[n + 200; 32]);
        assert!(!reauth(&pool, &current, &next, id, n, later).await?, "session signée de nouveau : {change}");
    }

    let (first, old) = agent(&pool, 11).await?;
    let (second, _) = agent(&pool, 12).await?;
    let (current, next) = (SessionHash::of_token(&[13; 32]), SessionHash::of_token(&[14; 32]));
    assert!(!reauth(&pool, &old, &next, second, 11, NOW + 1).await?, "session d'un autre compte");
    assert!(reauth(&pool, &old, &current, first, 11, NOW + 1).await?);
    assert!(!consume(&pool, &current, second, NOW + 2).await?, "signature d'un autre compte");
    assert!(consume(&pool, &current, first, NOW + 2).await?);
    Ok(())
}
