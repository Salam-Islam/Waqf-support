//! Accès d'un compte fermé puis rouvert (audit du 22 déc. 2026, E1 et S2) : la fiche d'urgence R1 ferme toutes les portes,
//! la remise à zéro du serveur (`app agent-reset`) les ferme aussi et ouvre un seul accès, à usage unique.

use domain::audit::IpHash;
use domain::{AgentId, EmailAddress, Timestamp, limits};
use sqlx::pool::PoolConnection;
use sqlx::{Connection, PgPool, Postgres};
use store::access_reset;
use store::invitations::{self, TokenHash};
use store::owners::OwnerError;
use store::passkeys;
use store::recovery::{self, RecoveryCodeHash, RecoveryLogin};
use store::sessions::{self, SessionHash, SessionKind};

type R<T> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_796_000_000_000_000;
const LOST: &str = "0190a8f0-0000-7000-8000-00000000000a";
const OTHER: &str = "0190a8f0-0000-7000-8000-00000000000b";
/// Codes d'essai : une feuille par compte, puis les liens de remise à zéro.
const OLD_CODE: [u8; 16] = [1; 16];
const OTHER_CODE: [u8; 16] = [2; 16];
const LINK: [u8; 16] = [3; 16];
const SECOND_LINK: [u8; 16] = [4; 16];

fn at(micros: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(micros)?)
}

fn email(local: &str) -> R<EmailAddress> {
    Ok(EmailAddress::parse(&format!("{local}@example.org"))?)
}

async fn app_rw(pool: &PgPool) -> R<PoolConnection<Postgres>> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SELECT set_config('role', 'app_rw', false)").execute(&mut *conn).await?;
    Ok(conn)
}

/// Connexion du test, sans le rôle `app_rw` qu'une connexion rendue au pool peut garder.
async fn superuser(pool: &PgPool) -> R<PoolConnection<Postgres>> {
    let mut conn = pool.acquire().await?;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(conn)
}

fn invitation(n: u8) -> TokenHash {
    TokenHash::of_token(&[n; 32])
}

fn session(n: u8) -> SessionHash {
    SessionHash::of_token(&[n; 32])
}

/// Deux propriétaires, `lost` et `other`, chacun avec une passkey, un code, une session et une invitation envoyée.
async fn seed(pool: &PgPool) -> R<()> {
    let mut conn = superuser(pool).await?;
    for (id, local, code, n) in [(LOST, "lost", OLD_CODE, 1_u8), (OTHER, "other", OTHER_CODE, 2)] {
        sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, $2, 'Aïcha', 'owner')")
            .bind(id)
            .bind(email(local)?.as_str())
            .execute(&mut *conn)
            .await?;
        sqlx::query(
            "INSERT INTO agent_passkeys (credential_id, agent_id, passkey_json, label) VALUES ($1, $2::uuid, '{}', 'Clé')",
        )
        .bind([n].as_slice())
        .bind(id)
        .execute(&mut *conn)
        .await?;
        sqlx::query("INSERT INTO agent_recovery_codes (agent_id, code_hash) VALUES ($1::uuid, sha256($2))")
            .bind(id)
            .bind(code.as_slice())
            .execute(&mut *conn)
            .await?;
        let mut tx = conn.begin().await?;
        sessions::create(&mut tx, &session(n), AgentId::parse(id)?, at(NOW)?).await?;
        let guest = email(&format!("guest-{local}"))?;
        invitations::create(&mut tx, &invitation(n), &guest, domain::Role::Admin, AgentId::parse(id)?, at(NOW)?)
            .await?;
        tx.commit().await?;
    }
    Ok(())
}

/// Les accès encore ouverts du compte `local`, dont les objets de `seed` portent le numéro `n`.
async fn open_doors(pool: &PgPool, local: &str, n: u8, now: i64) -> R<Vec<&'static str>> {
    let mut conn = app_rw(pool).await?;
    let mut open = Vec::new();
    if passkeys::for_login(&mut conn, &email(local)?).await?.is_some() {
        open.push("passkey");
    }
    if sessions::find(&mut conn, &session(n), at(now)?).await?.is_some() {
        open.push("session");
    }
    if invitations::peek(&mut conn, &invitation(n), at(now)?).await?.is_some() {
        open.push("invitation");
    }
    if consume(pool, local, &[n; 16], 100 + n, now).await?.is_some() {
        open.push("code");
    }
    Ok(open)
}

async fn consume(pool: &PgPool, local: &str, code: &[u8; 16], new: u8, now: i64) -> R<Option<AgentId>> {
    let mut conn = app_rw(pool).await?;
    let mut tx = conn.begin().await?;
    let login = RecoveryLogin {
        email: &email(local)?,
        code: &RecoveryCodeHash::of_code(code),
        new_session: &session(new),
        old_session: None,
        ip_hash: IpHash::from_bytes([7; 32]),
    };
    let found = recovery::consume(&mut tx, login, at(now)?).await?;
    tx.commit().await?;
    Ok(found)
}

async fn reset(pool: &PgPool, local: &str, code: &[u8; 16], now: i64) -> R<Result<AgentId, OwnerError>> {
    let mut conn = app_rw(pool).await?;
    Ok(access_reset::reset(&mut conn, &email(local)?, &RecoveryCodeHash::of_code(code), at(now)?).await)
}

async fn strings(pool: &PgPool, sql: &'static str) -> R<Vec<String>> {
    Ok(sqlx::query_scalar(sql).fetch_all(&mut *superuser(pool).await?).await?)
}

fn after(delay: std::time::Duration) -> R<i64> {
    Ok(at(NOW)?.checked_add(delay)?.as_unix_micros())
}

/// Les blocs SQL de la fiche R1, dans l'ordre, tels qu'ils sont écrits dans `docs/OPERATIONS.md`.
fn runbook_sql(address: &str) -> R<Vec<String>> {
    let doc = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/OPERATIONS.md"))?;
    let card = doc.split("**R1 — ").nth(1).and_then(|rest| rest.split("**R2 — ").next()).ok_or("fiche R1 absente")?;
    let blocks: Vec<&str> = card.split("```sql").skip(1).filter_map(|rest| rest.split("```").next()).collect();
    assert!(blocks.iter().all(|sql| sql.contains("<adresse>")), "la fiche ne vise plus une adresse");
    Ok(blocks.iter().map(|sql| sql.replace("<adresse>", address)).collect())
}

/// Propriétaire volé, désactivé puis réactivé par le SQL de la fiche (aucun écran ne touche un propriétaire) : rien de
/// ce que tenait le voleur ne rouvre, la réactivation est journalisée, et `agent-reset` lui rend un accès.
#[tokio::test]
async fn ac_p0_t8b_compromised_account_runbook_closes_every_door() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::query(
        "INSERT INTO agent_grants SELECT a.id, 'bot_edit', b.id, now() FROM agents a, agents b WHERE a.id <> b.id",
    )
    .execute(&mut *superuser(&pool).await?)
    .await?;
    let sql = runbook_sql("lost@example.org")?;
    let [close, reopen] = sql.as_slice() else { return Err(format!("{} blocs SQL au lieu de 2", sql.len()).into()) };
    sqlx::raw_sql(sqlx::AssertSqlSafe(close.clone())).execute(&mut *superuser(&pool).await?).await?;
    assert_eq!(
        strings(&pool, "SELECT email::text FROM agents WHERE disabled_at IS NOT NULL").await?,
        ["lost@example.org"]
    );
    assert_eq!(strings(&pool, "SELECT agent_id::text FROM agent_grants").await?, [OTHER], "droits en plus retirés");
    // Rejouer la réactivation ne change ni n'écrit rien de plus.
    for _ in 0..2 {
        sqlx::raw_sql(sqlx::AssertSqlSafe(reopen.clone())).execute(&mut *superuser(&pool).await?).await?;
    }
    let disabled = "SELECT email::text FROM agents WHERE disabled_at IS NOT NULL";
    assert_eq!(strings(&pool, disabled).await?, Vec::<String>::new());
    let lines = "SELECT concat_ws(' ', action, actor_kind, target) FROM audit.audit_log ORDER BY seq";
    let line = |action: &str| format!("team.account.{action} system agent:{LOST}");
    assert_eq!(strings(&pool, lines).await?, [line("disabled"), line("enabled")]);
    let broken: Option<i64> =
        sqlx::query_scalar("SELECT audit.verify_chain()").fetch_one(&mut *superuser(&pool).await?).await?;
    assert_eq!(broken, None, "chaîne du journal intacte après le SQL de la fiche");
    assert_eq!(open_doors(&pool, "lost", 1, NOW + 1).await?, Vec::<&str>::new());
    assert_eq!(open_doors(&pool, "other", 2, NOW + 1).await?, ["passkey", "session", "invitation", "code"]);
    reset(&pool, "lost", &LINK, NOW).await??;
    assert_eq!(consume(&pool, "lost", &LINK, 50, NOW + 1).await?, Some(AgentId::parse(LOST)?));
    Ok(())
}

/// Un lien pas encore utilisé tombe avec la désactivation : réactivé dans l'heure, le compte ne se rouvre pas avec. Les
/// codes de la feuille, eux, restent ceux de la personne.
#[tokio::test]
async fn ac_p5_t14_access_reset_link_dies_with_the_account() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::query("UPDATE agents SET role = 'agent' WHERE id = $1::uuid")
        .bind(LOST)
        .execute(&mut *superuser(&pool).await?)
        .await?;
    let owner =
        domain::authz::can_manage_team(&testkit::active_principal(AgentId::parse(OTHER)?, domain::Role::Owner)?)?;
    let switch = async |disabled: bool| -> R<()> {
        let mut conn = app_rw(&pool).await?;
        Ok(store::team::set_disabled(&mut conn, &owner, AgentId::parse(LOST)?, disabled, at(NOW)?).await?)
    };
    switch(true).await?;
    switch(false).await?;
    assert_eq!(
        consume(&pool, "lost", &OLD_CODE, 50, NOW + 1).await?,
        Some(AgentId::parse(LOST)?),
        "code de la feuille"
    );
    reset(&pool, "lost", &LINK, NOW).await??;
    switch(true).await?;
    switch(false).await?;
    assert_eq!(consume(&pool, "lost", &LINK, 51, NOW + 1).await?, None, "lien d'avant la désactivation");
    Ok(())
}

/// Passkeys, codes, sessions et invitations en cours du compte tombent ; seul le lien ouvre, une seule fois, la session
/// de 15 min qui ajoute une passkey. Journal sans adresse, annonce à la personne et à l'administration.
#[tokio::test]
async fn ac_p5_t14_access_reset_closes_old_accesses_and_opens_one() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    // Une invitation déjà utilisée reste : elle dit d'où vient un compte.
    sqlx::query(
        "INSERT INTO agent_invitations VALUES (sha256('x'), 'venu@example.org', 'agent', $1::uuid, now(), now())",
    )
    .bind(LOST)
    .execute(&mut *superuser(&pool).await?)
    .await?;
    assert_eq!(reset(&pool, "lost", &LINK, NOW).await??, AgentId::parse(LOST)?);
    assert_eq!(open_doors(&pool, "lost", 1, NOW + 1).await?, Vec::<&str>::new());
    assert_eq!(
        strings(&pool, "SELECT email::text FROM agent_invitations ORDER BY 1").await?,
        ["guest-other@example.org", "venu@example.org"]
    );
    let line = "SELECT concat_ws(' ', actor_kind, target, details::text) FROM audit.audit_log
                WHERE action = 'agent.access.reset'";
    assert_eq!(strings(&pool, line).await?, [format!(r#"system agent:{LOST} {{"role": "owner"}}"#)]);
    let told = "SELECT payload->>'agent_id' FROM outbox WHERE payload->>'template' = 'agent_access_reset'
                AND payload->>'about' = '0190a8f0-0000-7000-8000-00000000000a' ORDER BY 1";
    assert_eq!(strings(&pool, told).await?, [LOST, OTHER]);

    assert_eq!(consume(&pool, "other", &LINK, 50, NOW + 1).await?, None, "le lien ne vaut que pour son compte");
    assert_eq!(consume(&pool, "lost", &LINK, 51, NOW + 1).await?, Some(AgentId::parse(LOST)?));
    assert_eq!(consume(&pool, "lost", &LINK, 52, NOW + 2).await?, None, "une seule fois");
    let opened =
        sessions::find(&mut *app_rw(&pool).await?, &session(51), at(NOW + 2)?).await?.ok_or("pas de session")?;
    assert_eq!(opened.kind, SessionKind::Recovery);
    assert_eq!(open_doors(&pool, "other", 2, NOW + 1).await?, ["passkey", "session", "invitation", "code"]);
    Ok(())
}

/// Le lien vaut `ACCESS_RESET_VALIDITY`, un code de la feuille n'expire pas ; un nouveau lien remplace le précédent.
#[tokio::test]
async fn ac_p5_t14_access_reset_expires_and_is_replaced() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let end = after(limits::ACCESS_RESET_VALIDITY)?;
    reset(&pool, "lost", &LINK, NOW).await??;
    assert_eq!(consume(&pool, "lost", &LINK, 50, end).await?, None, "expiré");
    assert_eq!(consume(&pool, "lost", &LINK, 50, end - 1).await?, Some(AgentId::parse(LOST)?), "dernier instant");
    reset(&pool, "lost", &LINK, NOW).await??;
    reset(&pool, "lost", &SECOND_LINK, NOW + 1).await??;
    assert_eq!(consume(&pool, "lost", &LINK, 53, NOW + 2).await?, None, "remplacé");
    assert_eq!(consume(&pool, "lost", &SECOND_LINK, 54, NOW + 2).await?, Some(AgentId::parse(LOST)?));
    // Code de la feuille, écrit bien avant : toujours bon.
    sqlx::query("UPDATE agent_recovery_codes SET created_at = 'epoch'").execute(&mut *superuser(&pool).await?).await?;
    assert_eq!(consume(&pool, "other", &OTHER_CODE, 55, end).await?, Some(AgentId::parse(OTHER)?));
    Ok(())
}

/// Adresse inconnue, compte désactivé (il le reste) ou base en erreur : rien n'est fermé, journalisé ni annoncé.
#[tokio::test]
async fn ac_p5_t14_access_reset_refused_writes_nothing() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    assert!(matches!(reset(&pool, "nobody", &LINK, NOW).await?, Err(OwnerError::NoAccount)));
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid")
        .bind(LOST)
        .execute(&mut *superuser(&pool).await?)
        .await?;
    assert!(matches!(reset(&pool, "lost", &LINK, NOW).await?, Err(OwnerError::Disabled)));
    // Échec de la dernière écriture (l'annonce) : tout ce qui précède est annulé avec elle.
    sqlx::raw_sql("ALTER TABLE outbox ADD CONSTRAINT refuse CHECK (payload->>'template' <> 'agent_access_reset')")
        .execute(&mut *superuser(&pool).await?)
        .await?;
    let refused = reset(&pool, "other", &LINK, NOW).await?;
    assert!(matches!(&refused, Err(OwnerError::Database { code: Some(code) }) if code == "23514"), "{refused:?}");
    sqlx::raw_sql("UPDATE agents SET disabled_at = NULL").execute(&mut *superuser(&pool).await?).await?;
    let audited = "SELECT action FROM audit.audit_log WHERE action = 'agent.access.reset'";
    assert_eq!(strings(&pool, audited).await?, Vec::<String>::new());
    // La désactivation de `lost`, elle, a fermé ses sessions (F-AUTH-5).
    assert_eq!(open_doors(&pool, "lost", 1, NOW + 1).await?, ["passkey", "invitation", "code"]);
    assert_eq!(open_doors(&pool, "other", 2, NOW + 1).await?, ["passkey", "session", "invitation", "code"]);
    Ok(())
}

/// Un voleur régénère ses codes (ou se connecte) pendant la remise à zéro : ce qu'il a fait avant tombe avec le reste.
#[tokio::test]
async fn ac_p5_t14_access_reset_waits_for_a_login_in_progress() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    let mut thief = app_rw(&pool).await?;
    let mut tx = thief.begin().await?;
    sessions::create(&mut tx, &session(60), AgentId::parse(LOST)?, at(NOW)?).await?;
    // La base montre que la remise à zéro attend le verrou (pas une simple pause), puis la connexion du voleur aboutit.
    let waiting = "SELECT 1 FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'";
    let finish = async {
        while sqlx::query(waiting).fetch_optional(&pool).await?.is_none() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        tx.commit().await
    };
    let limit = std::time::Duration::from_secs(20);
    let (done, committed) = tokio::join!(reset(&pool, "lost", &LINK, NOW + 1), tokio::time::timeout(limit, finish));
    committed??;
    done??;
    assert!(sessions::find(&mut thief, &session(60), at(NOW + 2)?).await?.is_none(), "session ouverte entre-temps");
    Ok(())
}

/// Désactiver un compte n'efface que son propre lien : celui qu'un collègue vient de recevoir ouvre toujours.
#[tokio::test]
async fn ac_p5_t14_access_reset_link_survives_another_disable() -> R<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    seed(&pool).await?;
    sqlx::query("INSERT INTO agents (email, display_name, role) VALUES ('leaver@example.org', 'Bilal', 'agent')")
        .execute(&mut *superuser(&pool).await?)
        .await?;
    let leaver: String = sqlx::query_scalar("SELECT id::text FROM agents WHERE email = 'leaver@example.org'")
        .fetch_one(&mut *superuser(&pool).await?)
        .await?;
    reset(&pool, "lost", &LINK, NOW).await??;
    let owner =
        domain::authz::can_manage_team(&testkit::active_principal(AgentId::parse(OTHER)?, domain::Role::Owner)?)?;
    let mut conn = app_rw(&pool).await?;
    store::team::set_disabled(&mut conn, &owner, AgentId::parse(&leaver)?, true, at(NOW)?).await?;
    drop(conn);
    assert_eq!(consume(&pool, "lost", &LINK, 50, NOW + 1).await?, Some(AgentId::parse(LOST)?));
    Ok(())
}
