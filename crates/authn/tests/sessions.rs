//! P0-T8b1 : sessions vérifiées par la couche d'authentification, sur une vraie base, sous le rôle de l'application
//! (SPEC F-AUTH-4, F-AUTH-5, AC-AUTH-3 avec des instants choisis par le test, comme une horloge simulée).

use std::error::Error;
use std::time::Duration;

use domain::audit::IpHash;
use domain::{AgentId, EmailAddress, Role, Timestamp, limits};
use sqlx::pool::PoolConnection;
use sqlx::{Connection, PgConnection, PgPool, Postgres};
use store::recovery::{self, RecoveryCodeHash, RecoveryLogin};
use store::sessions::{self, Activity, SessionHash, SessionKind};

type R<T> = Result<T, Box<dyn Error>>;

/// 2026-11-30T00:00:00Z, en microsecondes.
const NOW: i64 = 1_796_000_000_000_000;
const MICRO: Duration = Duration::from_micros(1);

fn at(micros: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(micros)?)
}

fn after(start: Timestamp, elapsed: Duration) -> R<Timestamp> {
    Ok(start.checked_add(elapsed)?)
}

/// Code SQLSTATE du refus de la base : un refus pour une autre cause (faute dans la requête) se voit.
fn code<T>(result: &Result<T, sqlx::Error>) -> Option<String> {
    result.as_ref().err()?.as_database_error()?.code().map(|c| c.into_owned())
}

async fn agent(pool: &PgPool, email: &str) -> R<AgentId> {
    let id: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ($1, 'Aïcha', 'agent') RETURNING id::text",
    )
    .bind(email)
    .fetch_one(pool)
    .await?;
    Ok(AgentId::parse(&id)?)
}

/// Connexion sous le rôle de l'application.
async fn app_rw(pool: &PgPool) -> R<PoolConnection<Postgres>> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SELECT set_config('role', 'app_rw', false)").execute(&mut *conn).await?;
    Ok(conn)
}

async fn open(conn: &mut PgConnection, n: u8, agent: AgentId, now: Timestamp) -> R<SessionHash> {
    let hash = SessionHash::of_token(&[n; 32]);
    let mut tx = conn.begin().await?;
    sessions::create(&mut tx, &hash, agent, now).await?;
    tx.commit().await?;
    Ok(hash)
}

async fn usable(conn: &mut PgConnection, hash: &SessionHash, now: Timestamp) -> R<bool> {
    Ok(authn::authenticate_for(conn, hash, now, Activity::Agent).await?.is_some())
}

#[tokio::test]
async fn ac_p0_t8b_session_expires_after_idle() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "a@example.org").await?;
    let mut conn = app_rw(&pool).await?;
    let start = at(NOW)?;
    let hash = open(&mut conn, 1, id, start).await?;
    let principal =
        authn::authenticate_for(&mut conn, &hash, start, Activity::Agent).await?.ok_or("session refusée")?;
    assert_eq!((principal.agent(), principal.role()), (id, Role::Agent), "agent et rôle lus en base");

    // Une activité juste avant 12 h d'inactivité prolonge la session d'autant.
    let active = after(start, limits::SESSION_IDLE_TIMEOUT - MICRO)?;
    assert!(usable(&mut conn, &hash, active).await?);
    assert!(usable(&mut conn, &hash, after(active, limits::SESSION_IDLE_TIMEOUT - MICRO)?).await?);
    let idle = after(after(active, limits::SESSION_IDLE_TIMEOUT - MICRO)?, limits::SESSION_IDLE_TIMEOUT)?;
    assert!(!usable(&mut conn, &hash, idle).await?, "12 h sans activité : refusée");
    assert!(!usable(&mut conn, &SessionHash::of_token(&[9; 32]), start).await?, "session inconnue");
    Ok(())
}

#[tokio::test]
async fn ac_p0_t8b_session_expires_after_7_days() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "a@example.org").await?;
    let mut conn = app_rw(&pool).await?;
    let start = at(NOW)?;
    let hash = open(&mut conn, 1, id, start).await?;
    // Activité toutes les 11 h : jamais inactive, mais jamais plus de 7 jours.
    for step in 1..=15 {
        assert!(usable(&mut conn, &hash, after(start, Duration::from_hours(11) * step)?).await?, "étape {step}");
    }
    assert!(usable(&mut conn, &hash, after(start, limits::SESSION_MAX_LIFETIME - MICRO)?).await?);
    assert!(!usable(&mut conn, &hash, after(start, limits::SESSION_MAX_LIFETIME)?).await?, "7 jours : refusée");

    // L'application ne peut ni repousser l'échéance, ni créer une session de plus de 7 jours.
    let extend =
        sqlx::query("UPDATE sessions SET expires_at = expires_at + interval '1 day'").execute(&mut *conn).await;
    assert_eq!(code(&extend).as_deref(), Some("42501"), "UPDATE de expires_at refusé à app_rw");
    let too_long = sqlx::query(
        "INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at)
         VALUES ($1, $2::uuid, now(), now(), now() + interval '7 days 1 second')",
    )
    .bind([7u8; 32].as_slice())
    .bind(id.as_uuid().to_string())
    .execute(&mut *conn)
    .await;
    assert_eq!(code(&too_long).as_deref(), Some("23514"), "contrainte des 7 jours");
    Ok(())
}

#[tokio::test]
async fn ac_p0_t8b_disabled_agent_loses_sessions() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let (id, other) = (agent(&pool, "a@example.org").await?, agent(&pool, "b@example.org").await?);
    let mut conn = app_rw(&pool).await?;
    let hash = open(&mut conn, 1, id, at(NOW)?).await?;
    let kept = open(&mut conn, 2, other, at(NOW)?).await?;
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid")
        .bind(id.as_uuid().to_string())
        .execute(&mut *conn)
        .await?;
    assert!(!usable(&mut conn, &hash, at(NOW + 1)?).await?, "compte désactivé : session refusée");
    let revoked: bool = sqlx::query_scalar("SELECT revoked_at IS NOT NULL FROM sessions WHERE agent_id = $1::uuid")
        .bind(id.as_uuid().to_string())
        .fetch_one(&mut *conn)
        .await?;
    assert!(revoked, "désactiver un compte révoque ses sessions dans la même requête");
    assert!(usable(&mut conn, &kept, at(NOW + 1)?).await?, "les sessions des autres agents restent valides");

    // Même une session restée ouverte (créée après coup) ne donne rien : l'état du compte est passé à `Principal::new`.
    let late = open(&mut conn, 3, id, at(NOW + 2)?).await?;
    assert!(!usable(&mut conn, &late, at(NOW + 3)?).await?);
    Ok(())
}

/// P2-T39 : le tableau des droits est relu à chaque requête ; une session déjà ouverte gagne et perd un droit aussitôt.
#[tokio::test]
async fn ac_p2_t39_open_session_follows_the_table() -> R<()> {
    use domain::rights::Right;
    let (pool, _db) = testkit::db::shipped().await?;
    let id = agent(&pool, "a@example.org").await?;
    let mut conn = app_rw(&pool).await?;
    let now = at(NOW)?;
    let hash = open(&mut conn, 1, id, now).await?;
    let mut may = async |when: Timestamp| -> R<[bool; 2]> {
        let found = authn::authenticate_for(&mut conn, &hash, when, Activity::Agent).await?.ok_or("session")?;
        Ok([found.allows(Right::EditBot), found.allows(Right::AuditLog)])
    };
    assert_eq!(may(now).await?, [true, false], "valeurs de départ");
    sqlx::query("UPDATE role_rights SET agent_rights = '{audit_log}'").execute(&pool).await?;
    assert_eq!(may(now).await?, [false, true]);
    sqlx::query(
        "UPDATE role_rights SET next_agent_rights = '{}', next_admin_rights = '{}', next_at = to_timestamp($1 / 1e6)",
    )
    .bind(NOW + 1_000_000)
    .execute(&pool)
    .await?;
    assert_eq!(may(now).await?, [false, true]);
    assert_eq!(may(at(NOW + 1_000_000)?).await?, [false, false]);
    // Sans tableau lisible, personne n'entre.
    sqlx::query("DELETE FROM role_rights").execute(&pool).await?;
    assert!(may(now).await.is_err());
    Ok(())
}

#[tokio::test]
async fn ac_p0_t8b_sessions_per_agent_bounded() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "a@example.org").await?;
    let mut conn = app_rw(&pool).await?;
    let max = u8::try_from(limits::SESSIONS_PER_AGENT_MAX)?;
    let mut hashes = Vec::new();
    for n in 0..=max {
        hashes.push(open(&mut conn, n, id, at(NOW + i64::from(n))?).await?);
    }
    let now = at(NOW + 1_000)?;
    let oldest = hashes.first().ok_or("aucune session")?;
    assert!(!usable(&mut conn, oldest, now).await?, "au-delà du maximum, la plus ancienne est révoquée");
    for hash in hashes.iter().skip(1) {
        assert!(usable(&mut conn, hash, now).await?);
    }
    let active: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sessions WHERE revoked_at IS NULL").fetch_one(&mut *conn).await?;
    assert_eq!(active, i64::from(max));
    Ok(())
}

/// Demande de l'architecte (relecture de #39) : une session d'un compte désactivé n'enregistre plus d'activité.
#[tokio::test]
async fn ac_p0_t8b_disabled_agent_session_not_touched() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "a@example.org").await?;
    let mut conn = app_rw(&pool).await?;
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid")
        .bind(id.as_uuid().to_string())
        .execute(&mut *conn)
        .await?;
    // Session restée ouverte (créée après la désactivation, donc pas révoquée par le déclencheur).
    let hash = open(&mut conn, 1, id, at(NOW)?).await?;
    let later = after(at(NOW)?, limits::SESSION_TOUCH_INTERVAL * 2)?;
    let found = sessions::find(&mut conn, &hash, later).await?.ok_or("session introuvable")?;
    assert_eq!(found.state, domain::authz::AccountState::Disabled);
    let last_seen: i64 =
        sqlx::query_scalar("SELECT (extract(epoch FROM last_seen_at) * 1000000)::bigint FROM sessions")
            .fetch_one(&mut *conn)
            .await?;
    assert_eq!(last_seen, NOW, "aucune écriture pour un compte désactivé");
    Ok(())
}

/// Demande de l'architecte (T8b3) : la session ouverte par un code de récupération ne sert qu'à ajouter une passkey.
/// `authenticate_for` la refuse, donc toute route qui exige un agent authentifié ; seule `can_add_passkey` l'accepte.
#[tokio::test]
async fn ac_p0_t8b_recovery_session_restricted() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "a@example.org").await?;
    let mut conn = app_rw(&pool).await?;
    sqlx::query("INSERT INTO agent_recovery_codes (agent_id, code_hash) VALUES ($1::uuid, sha256($2))")
        .bind(id.as_uuid().to_string())
        .bind([0u8; 16].as_slice())
        .execute(&pool)
        .await?;
    let (email, recovery) = (EmailAddress::parse("a@example.org")?, SessionHash::of_token(&[5; 32]));
    let mut tx = conn.begin().await?;
    let login = RecoveryLogin {
        email: &email,
        code: &RecoveryCodeHash::of_code(&[0; 16]),
        new_session: &recovery,
        old_session: None,
        ip_hash: IpHash::from_bytes([7; 32]),
    };
    assert_eq!(recovery::consume(&mut tx, login, at(NOW)?).await?, Some(id));
    tx.commit().await?;

    let now = at(NOW + 1)?;
    assert!(!usable(&mut conn, &recovery, now).await?, "session recovery refusée partout");
    let allowed = authn::can_add_passkey(&mut conn, &recovery, now).await?.ok_or("ajout de passkey refusé")?;
    assert_eq!((allowed.agent(), allowed.kind()), (id, SessionKind::Recovery));

    let full = open(&mut conn, 1, id, now).await?;
    assert!(usable(&mut conn, &full, now).await?);
    // Session complète : ajout seulement après une ré-authentification récente (P0-T8b4c).
    assert!(
        authn::can_add_passkey(&mut conn, &full, now).await?.is_none(),
        "session complète sans ré-authentification"
    );
    sqlx::query(
        "UPDATE sessions SET reauth_at = last_seen_at, reauth_token_hash = sha256('jeton') WHERE kind = 'full'",
    )
    .execute(&mut *conn)
    .await?;
    let allowed = authn::can_add_passkey(&mut conn, &full, now).await?.ok_or("ajout de passkey refusé")?;
    assert_eq!((allowed.agent(), allowed.kind()), (id, SessionKind::Full));

    let end = after(at(NOW)?, limits::RECOVERY_SESSION_VALIDITY)?;
    assert!(authn::can_add_passkey(&mut conn, &recovery, end).await?.is_none(), "15 min au plus");
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid")
        .bind(id.as_uuid().to_string())
        .execute(&mut *conn)
        .await?;
    let late = open(&mut conn, 2, id, now).await?;
    assert!(authn::can_add_passkey(&mut conn, &late, now).await?.is_none(), "compte désactivé");
    Ok(())
}

/// P1-T12e3 : droits de l'auteur d'actions de macro en file, relus sur son compte : actif, droit de tri selon le rôle ;
/// observateur, pas de droit de tri ; désactivé ou inconnu, rien.
#[tokio::test]
async fn ac_p1_t12_queued_actor_read_from_account() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = agent(&pool, "a@example.org").await?;
    let mut conn = app_rw(&pool).await?;
    let actor = authn::for_queued_actions(&mut conn, id).await?.ok_or("compte actif")?;
    assert!(actor.can_assign().is_ok());
    sqlx::query("UPDATE agents SET role = 'viewer' WHERE id = $1::uuid").bind(id.to_string()).execute(&pool).await?;
    let viewer = authn::for_queued_actions(&mut conn, id).await?.ok_or("observateur actif")?;
    assert!(viewer.can_assign().is_err());
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid")
        .bind(id.to_string())
        .execute(&pool)
        .await?;
    assert!(authn::for_queued_actions(&mut conn, id).await?.is_none(), "désactivé");
    let unknown = AgentId::parse("0190a8f0-0000-7000-8000-0000000000ff")?;
    assert!(authn::for_queued_actions(&mut conn, unknown).await?.is_none(), "inconnu");
    Ok(())
}

/// P5-T14c1 : le `Principal` d'une session porte les droits en plus actifs à `now`, relus à chaque requête : un droit
/// arrivé à sa fin ne donne plus rien ; une combinaison incohérente en base (D11 sans D10) ne donne aucun `Principal`.
#[tokio::test]
async fn ac_p5_t14_session_carries_active_grants() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    use domain::rights::Right;
    let id = agent(&pool, "a@example.org").await?;
    let admin = agent(&pool, "b@example.org").await?;
    let mut conn = app_rw(&pool).await?;
    let now = at(NOW)?;
    let hash = open(&mut conn, 1, id, now).await?;
    let plain = authn::authenticate_for(&mut conn, &hash, now, Activity::Agent).await?.ok_or("session")?;
    assert!(!plain.allows(Right::EditBot) && !plain.allows(Right::ResumeBot));
    // « Modifier le bot » sans fin, « relancer » pour un jour.
    sqlx::query(
        "INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at, ends_at) VALUES
           ($1::uuid, 'bot_edit', $2::uuid, to_timestamp($3 / 1e6), NULL),
           ($1::uuid, 'bot_resume', $2::uuid, to_timestamp($3 / 1e6), to_timestamp($3 / 1e6) + interval '24 hours')",
    )
    .bind(id.to_string())
    .bind(admin.to_string())
    .bind(NOW)
    .execute(&pool)
    .await?;
    let granted = authn::authenticate_for(&mut conn, &hash, now, Activity::Agent).await?.ok_or("session")?;
    assert!(granted.allows(Right::EditBot) && granted.allows(Right::ResumeBot));
    let later = after(now, Duration::from_hours(24))?;
    let fresh = open(&mut conn, 2, id, later).await?;
    let ended = authn::authenticate_for(&mut conn, &fresh, later, Activity::Agent).await?.ok_or("session")?;
    assert!(ended.allows(Right::EditBot) && !ended.allows(Right::ResumeBot), "fin du droit de relance");
    // D11 sans D10 : la base l'admet, le domaine le refuse ; la session ne donne rien.
    sqlx::query("DELETE FROM agent_grants WHERE grant_name = 'bot_edit'").execute(&pool).await?;
    sqlx::query("INSERT INTO agent_grants VALUES ($1::uuid, 'bot_publish', $2::uuid, now(), NULL)")
        .bind(id.to_string())
        .bind(admin.to_string())
        .execute(&pool)
        .await?;
    assert!(authn::authenticate_for(&mut conn, &hash, now, Activity::Agent).await?.is_none(), "droits incohérents");
    // Un droit en plus sur un autre rôle qu'agent : refusé aussi.
    sqlx::query("DELETE FROM agent_grants").execute(&pool).await?;
    sqlx::query("INSERT INTO agent_grants VALUES ($1::uuid, 'tag_catalog', $2::uuid, now(), NULL)")
        .bind(id.to_string())
        .bind(admin.to_string())
        .execute(&pool)
        .await?;
    assert!(
        authn::authenticate_for(&mut conn, &hash, now, Activity::Agent).await?.is_some(),
        "agent avec un droit en plus"
    );
    sqlx::query("UPDATE agents SET role = 'viewer' WHERE id = $1::uuid").bind(id.to_string()).execute(&pool).await?;
    assert!(
        authn::authenticate_for(&mut conn, &hash, now, Activity::Agent).await?.is_none(),
        "droit en plus sur un observateur"
    );
    Ok(())
}
