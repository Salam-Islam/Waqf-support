//! Audit du 22 déc. 2026 (S1, D1, S12) : tout ce qui ouvre ou remplace une session prend le compte d'abord, comme sa
//! désactivation, le retrait d'une passkey ou la remise à zéro. Une connexion lancée au même moment attend, puis voit le
//! compte tel qu'il est devenu : ni session dormante, ni interblocage. Données inventées.

use std::error::Error;
use std::time::Duration;

use domain::audit::IpHash;
use domain::{AgentId, EmailAddress, Timestamp};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Postgres, Transaction};
use store::passkeys::{self, Removal};
use store::recovery::{self, RecoveryCodeHash, RecoveryLogin};
use store::sessions::{self, Login, Reauth, ReauthPurpose, ReauthTokenHash, SessionError, SessionHash};
use tokio::task::JoinHandle;

type R<T = ()> = Result<T, Box<dyn Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
/// 2026-11-30T00:00:00Z, en microsecondes.
const NOW: i64 = 1_796_000_000_000_000;
const CODE: [u8; 16] = [5; 16];
const LOGIN: u8 = 1;
const REAUTH: u8 = 2;
const CONSUME: u8 = 3;
const RECOVERY: u8 = 4;
const UPGRADE: u8 = 5;

fn now() -> Timestamp {
    Timestamp::from_unix_micros(NOW).unwrap_or(Timestamp::EPOCH)
}

fn session(n: u8) -> SessionHash {
    SessionHash::of_token(&[n; 32])
}

fn token() -> ReauthTokenHash {
    ReauthTokenHash::of(&[7; 32], ReauthPurpose::RemovePasskey)
}

/// Compte `AGENT` : deux passkeys, un code de récupération, une session complète ré-authentifiée (10) et une session
/// « recovery » (11).
async fn seed(pool: &PgPool) -> R<AgentId> {
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'a@example.org', 'A', 'agent')")
        .bind(AGENT)
        .execute(pool)
        .await?;
    sqlx::query(
        "INSERT INTO agent_passkeys (credential_id, agent_id, passkey_json, label)
         SELECT decode(repeat(n, 16), 'hex'), $1::uuid, '{}', n FROM unnest(ARRAY['01', '02']) AS n",
    )
    .bind(AGENT)
    .execute(pool)
    .await?;
    let agent = AgentId::parse(AGENT)?;
    let mut tx = pool.begin().await?;
    sessions::create(&mut tx, &session(10), agent, now()).await?;
    tx.commit().await?;
    sqlx::query(
        "UPDATE sessions SET reauth_at = 'epoch'::timestamptz + $1 * interval '1 microsecond', reauth_token_hash = $2",
    )
    .bind(NOW)
    .bind(token().as_bytes().as_slice())
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind)
         SELECT $1, $2::uuid, t, t, t + interval '10 minutes', 'recovery'
         FROM (SELECT 'epoch'::timestamptz + $3 * interval '1 microsecond' AS t) AS clock",
    )
    .bind(session(11).as_bytes().as_slice())
    .bind(AGENT)
    .bind(NOW)
    .execute(pool)
    .await?;
    sqlx::query("INSERT INTO agent_recovery_codes (agent_id, code_hash) VALUES ($1::uuid, $2)")
        .bind(AGENT)
        .bind(sheet_hash())
        .execute(pool)
        .await?;
    Ok(agent)
}

/// Empreinte d'un code de la feuille, telle que `recovery::replace` la range.
fn sheet_hash() -> Vec<u8> {
    use sha2::{Digest, Sha256};
    Sha256::digest(CODE).to_vec()
}

/// Un accès au compte, dans sa transaction ; `true` s'il a abouti.
async fn enter(tx: &mut Transaction<'_, Postgres>, agent: AgentId, door: u8) -> Result<bool, SessionError> {
    let (new, ip_hash) = (session(door), IpHash::from_bytes([7; 32]));
    match door {
        LOGIN => {
            let login = Login {
                agent,
                credential_id: &[1; 16],
                passkey_json: None,
                new_session: &new,
                old_session: None,
                ip_hash,
            };
            Ok(sessions::login(tx, login, now()).await?.is_some())
        }
        REAUTH => {
            let (old, token) = (session(10), token());
            let (credential_id, passkey_json) = (&[1; 16], None);
            let reauth = Reauth { session: &old, new_session: &new, token: &token, agent, credential_id, passkey_json };
            sessions::reauthenticate(tx, reauth, now()).await
        }
        CONSUME => sessions::consume_reauth(tx, &session(10), agent, &token(), now()).await,
        RECOVERY => {
            let email = EmailAddress::parse("a@example.org").map_err(|_| SessionError::Corrupt)?;
            let code = RecoveryCodeHash::of_code(&CODE);
            let login = RecoveryLogin { email: &email, code: &code, new_session: &new, old_session: None, ip_hash };
            Ok(recovery::consume(tx, login, now()).await?.is_some())
        }
        _ => sessions::upgrade_recovery(tx, &session(11), &new, agent, now()).await,
    }
}

/// Lance `enter` à part, sous le rôle de l'application, et attend que la base la montre arrêtée sur un verrou.
async fn entering(pool: &PgPool, agent: AgentId, door: u8) -> R<JoinHandle<Result<bool, SessionError>>> {
    let app = PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move { sqlx::query("SET ROLE app_rw").execute(conn).await.map(|_| ()) })
        })
        .connect_with((*pool.connect_options()).clone())
        .await?;
    let task = tokio::spawn(async move {
        let mut tx = app.begin().await?;
        let done = enter(&mut tx, agent, door).await?;
        tx.commit().await?;
        Ok(done)
    });
    for _ in 0..300 {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock')",
        )
        .fetch_one(pool)
        .await?;
        if waiting {
            return Ok(task);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Err(format!("accès {door} : aucune attente de verrou").into())
}

async fn holder(pool: &PgPool) -> R<Transaction<'static, Postgres>> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT 1 FROM agents WHERE id = $1::uuid FOR UPDATE").bind(AGENT).execute(&mut *tx).await?;
    Ok(tx)
}

/// Compte désactivé pendant l'accès : tout est refusé, rien ne reste ouvert, la désactivation n'est jamais annulée.
#[tokio::test]
async fn ac_p2_t21b_access_during_a_deactivation_opens_nothing() -> R {
    for door in [LOGIN, REAUTH, CONSUME, RECOVERY, UPGRADE] {
        let (pool, _db) = testkit::db::fresh().await?;
        let agent = seed(&pool).await?;
        let mut admin = holder(&pool).await?;
        let task = entering(&pool, agent, door).await?;
        for sql in [
            "UPDATE agents SET disabled_at = now()",
            "UPDATE sessions SET revoked_at = now() WHERE revoked_at IS NULL",
            "DELETE FROM agent_recovery_codes",
        ] {
            sqlx::query(sql).execute(&mut *admin).await.map_err(|e| format!("accès {door} : {e}"))?;
        }
        admin.commit().await?;
        assert!(!task.await??, "accès {door} accepté");
        let open: i64 =
            sqlx::query_scalar("SELECT count(*) FROM sessions WHERE revoked_at IS NULL").fetch_one(&pool).await?;
        assert_eq!(open, 0, "accès {door} : session dormante");
    }
    Ok(())
}

/// Connexion avec la passkey qu'on retire au même moment : le retrait aboutit, la connexion est refusée.
#[tokio::test]
async fn ac_p2_t21b_login_with_a_passkey_being_removed_refused() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let agent = seed(&pool).await?;
    let mut owner = holder(&pool).await?;
    let task = entering(&pool, agent, LOGIN).await?;
    assert_eq!(passkeys::remove(&mut owner, agent, &[1; 16], now()).await?, Removal::Removed);
    owner.commit().await?;
    assert!(!task.await??);
    Ok(())
}

/// Sans rien en même temps, chaque accès aboutit : le compte pris d'abord ne change pas la règle.
#[tokio::test]
async fn ac_p2_t21b_access_alone_still_opens() -> R {
    for door in [LOGIN, REAUTH, CONSUME, RECOVERY, UPGRADE] {
        let (pool, _db) = testkit::db::fresh().await?;
        let agent = seed(&pool).await?;
        let mut tx = pool.begin().await?;
        assert!(enter(&mut tx, agent, door).await?, "accès {door} refusé");
        tx.commit().await?;
    }
    Ok(())
}

/// Relecture de l'audit du 22 déc. 2026 : ajouter ou retirer une passkey n'attend pas une écriture qui cite l'agent (une
/// note, une réponse). Le geste tient déjà le journal d'audit, que cette écriture prend en dernier : attendre finirait en
/// interblocage.
#[tokio::test]
async fn ac_p2_t21b_passkey_gestures_never_wait_for_a_citation() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let agent = seed(&pool).await?;
    let mut note = pool.begin().await?;
    sqlx::query("SELECT 1 FROM agents WHERE id = $1::uuid FOR KEY SHARE").bind(AGENT).execute(&mut *note).await?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout = '1s'").execute(&mut *tx).await?;
    assert!(passkeys::add(&mut tx, agent, &[3; 16], "{}", now(), passkeys::PasskeyCap::Enforced).await?);
    assert_eq!(passkeys::remove(&mut tx, agent, &[1; 16], now()).await?, Removal::Removed);
    tx.commit().await?;
    note.commit().await?;
    Ok(())
}
