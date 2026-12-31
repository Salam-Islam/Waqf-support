//! P5-T3c : clé d'accès des gestes du bot (SECURITY §4bis, AC-BOT-4) et blocage de 24 heures (G6, AC-BOT-7,
//! AC-RBAC-5-2). Le jeton ne vaut que pour un geste et un contenu, une fois ; chacun des cinq événements bloque.

use domain::audit::IpHash;
use domain::authz::{can_edit_bot, can_manage_team, can_publish_bot, can_resume_bot};
use domain::bot::{Message, StopReason};
use domain::response::AllowedLinks;
use domain::rights::{Extra, GrantLength};
use domain::{AgentId, BotOpId, EmailAddress, Locale, Role, Timestamp, limits};
use sqlx::{Connection, PgPool};
use store::bot::{self, BotStoreError, Live};
use store::bot_approval::SecondPersonPolicy;
use store::bot_key::{self, BotKey};
use store::bot_review::{self, ContentDigest, Publish, Rules};
use store::bot_rollback::{self, Rollback};
use store::passkeys::PasskeyCap;
use store::recovery::{self, RecoveryCodeHash, RecoveryLogin};
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};
use store::{bot_live, owners, passkeys, team};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Rédacteur du bot, administrateur, propriétaire.
const KB: &str = "0190a8f0-0000-7000-8000-00000000000a";
const ADMIN: &str = "0190a8f0-0000-7000-8000-00000000000c";
const OWNER: &str = "0190a8f0-0000-7000-8000-00000000000d";
const R1: &str = "0193b5f0-0000-7000-8000-0000000000a1";
const NOW: i64 = 1_796_205_600_000_000;
/// Le blocage par défaut, en microsecondes.
const DAY: i64 = 86_400_000_000;
const TOKEN: [u8; 32] = [7; 32];
const SESSION: [u8; 32] = [9; 32];

fn at(micros: i64) -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(micros)?)
}

fn op(n: u32) -> R<BotOpId> {
    Ok(BotOpId::parse(&format!("0193b5f0-0000-7000-8000-{n:012}"))?)
}

fn fr() -> R<Locale> {
    Ok(Locale::parse("fr")?)
}

fn allowed() -> R<AllowedLinks> {
    Ok(AllowedLinks::parse(&["aide.example.org/compte"])?)
}

async fn accounts(pool: &PgPool) -> R {
    for (id, role) in [(KB, "agent"), (ADMIN, "admin"), (OWNER, "owner")] {
        sqlx::query(
            "INSERT INTO agents (id, email, display_name, role, security_changed_at)
             VALUES ($1::uuid, $1 || '@example.org', 'A', $2::agent_role, to_timestamp(0))",
        )
        .bind(id)
        .bind(role)
        .execute(pool)
        .await?;
    }
    // Droits en plus relus en base à chaque geste à clé.
    sqlx::query(
        "INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at)
         SELECT $1::uuid, g::agent_grant, $2::uuid, to_timestamp(0) FROM unnest(ARRAY['bot_edit', 'bot_publish']) AS g",
    )
    .bind(KB)
    .bind(ADMIN)
    .execute(pool)
    .await?;
    Ok(())
}

/// Comptes et première version ; le bouton « Connexion » renommé attend la mise en ligne.
async fn setup(pool: &PgPool) -> R {
    accounts(pool).await?;
    let editor = can_edit_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::KbEditor)?)?;
    let mut conn = pool.acquire().await?;
    let small = testkit::bot::small(R1)?;
    bot::start(&mut conn, &editor, op(1)?, &small, at(NOW)?).await?;
    sqlx::query(
        "INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at)
         VALUES ($1::uuid, 'Connexion', 'public', $2::uuid, now(), now())",
    )
    .bind(R1)
    .bind(KB)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, author_id, created_at)
         VALUES ($1::uuid, 'fr', 1, 'Texte.', '[]', $2::uuid, now())",
    )
    .bind(R1)
    .bind(KB)
    .execute(pool)
    .await?;
    let seen = bot_review::review(&mut conn, &[fr()?], &allowed()?).await?.digest.ok_or("pas prêt")?;
    bot_review::first_version(&mut conn, &[fr()?], &seen, &allowed()?, at(NOW)?).await?;
    let draft = bot::draft(&mut conn).await?.ok_or("aucun changement")?;
    let edit = testkit::bot::relabel(&draft, 2, 0, "Mot de passe")?;
    bot::apply(&mut conn, &editor, op(2)?, draft.revision(), edit, at(NOW)?).await?;
    Ok(())
}

/// La clé d'accès de `agent` vient de signer pour `purpose`, à `when`.
async fn sign(pool: &PgPool, agent: &str, purpose: ReauthPurpose, when: i64) -> R {
    let token = ReauthTokenHash::of(&TOKEN, purpose);
    sqlx::query("DELETE FROM sessions").execute(pool).await?;
    testkit::bot::signed(pool, agent, SessionHash::of_token(&SESSION).as_bytes(), token.as_bytes(), when).await?;
    Ok(())
}

async fn publish(pool: &PgPool, n: u32) -> R<Result<u64, BotStoreError>> {
    let by = can_publish_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::KbEditor)?)?;
    let session = SessionHash::of_token(&SESSION);
    let mut conn = pool.acquire().await?;
    let seen = bot_review::review(&mut conn, &[fr()?], &allowed()?).await?;
    let ask = Publish { op: op(n)?, served: vec![fr()?], seen, note: Message::parse("Essai.")? };
    let key = BotKey { session: &session, token: &TOKEN };
    Ok(bot_review::publish(
        &mut conn,
        &by,
        key,
        ask,
        Rules { allowed: &allowed()?, second: SecondPersonPolicy::Risky },
        at(NOW)?,
    )
    .await)
}

/// La version en ligne ; 0 sans version.
async fn live(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let live: i64 = sqlx::query_scalar("SELECT coalesce(version, 0) FROM bot_live").fetch_one(pool).await?;
    Ok(u64::try_from(live).unwrap_or(0))
}

async fn rollback(pool: &PgPool, n: u32, seen: ContentDigest) -> R<Result<u64, BotStoreError>> {
    let by = can_publish_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::KbEditor)?)?;
    let session = SessionHash::of_token(&SESSION);
    let ask = Rollback { op: op(n)?, target: 1, live: live(pool).await?, seen, note: Message::parse("Retour.")? };
    let key = BotKey { session: &session, token: &TOKEN };
    let mut conn = pool.acquire().await?;
    Ok(bot_rollback::rollback(
        &mut conn,
        None,
        &by,
        key,
        ask,
        Rules { allowed: &allowed()?, second: SecondPersonPolicy::Risky },
        at(NOW)?,
    )
    .await)
}

/// L'arrêt en cours, tel que la page le montrerait.
async fn seen(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT coalesce((extract(epoch FROM changed_at) * 1000000)::bigint, 0) FROM bot_live")
        .fetch_one(pool)
        .await
}

async fn resume(pool: &PgPool) -> R<Result<Live, BotStoreError>> {
    let by = can_resume_bot(&testkit::active_principal(AgentId::parse(ADMIN)?, Role::Admin)?)?;
    let session = SessionHash::of_token(&SESSION);
    let key = BotKey { session: &session, token: &TOKEN };
    let mut conn = pool.acquire().await?;
    let (allowed, second) = (allowed()?, SecondPersonPolicy::Risky);
    let rules = Rules { allowed: &allowed, second };
    Ok(bot_live::resume(&mut conn, None, &by, (key, seen(pool).await?), rules, at(NOW)?).await)
}

async fn confirm(pool: &PgPool, agent: &str, mark: i64, seen: u64, when: i64) -> R<Result<(), BotStoreError>> {
    let by = can_publish_bot(&testkit::active_principal(AgentId::parse(agent)?, Role::KbEditor)?)?;
    let session = SessionHash::of_token(&SESSION);
    let key = BotKey { session: &session, token: &TOKEN };
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let done = bot_rollback::confirm(&mut conn, &by, key, mark, seen, at(when)?).await;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(done)
}

async fn digest(pool: &PgPool, number: i64) -> R<ContentDigest> {
    let hex: String = sqlx::query_scalar("SELECT encode(content_digest, 'hex') FROM bot_versions WHERE number = $1")
        .bind(number)
        .fetch_one(pool)
        .await?;
    Ok(ContentDigest::parse_hex(&hex)?)
}

async fn reviewed(pool: &PgPool) -> R<ContentDigest> {
    let mut conn = pool.acquire().await?;
    Ok(bot_review::review(&mut conn, &[fr()?], &allowed()?).await?.digest.ok_or("pas prêt")?)
}

async fn revision(pool: &PgPool) -> R<u64> {
    Ok(bot::draft(&mut *pool.acquire().await?).await?.ok_or("aucun changement")?.revision())
}

/// Chaque geste à clé est refusé sans jeton, puis passe avec le sien ; le jeton ne sert qu'une fois.
#[tokio::test]
async fn ac_p5_t3_each_reauth_gesture_refused_without_token() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let (one, two) = (digest(&pool, 1).await?, reviewed(&pool).await?);
    assert_eq!(publish(&pool, 10).await?, Err(BotStoreError::KeyRequired));
    sign(&pool, KB, ReauthPurpose::BotPublish(two), NOW).await?;
    assert_eq!(publish(&pool, 10).await?, Ok(2));
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions WHERE reauth_token_hash IS NOT NULL")
        .fetch_one(&pool)
        .await?;
    assert_eq!(left, 0, "jeton consommé");
    // Réponse perdue : le rejeu de la même opération rend son numéro, sans nouvelle signature ni second effet.
    assert_eq!(rollback(&pool, 11, one).await?, Err(BotStoreError::KeyRequired));
    sign(&pool, KB, ReauthPurpose::BotRollback(one), NOW).await?;
    assert_eq!(rollback(&pool, 11, one).await?, Ok(3));
    assert_eq!(rollback(&pool, 11, one).await?, Ok(3));
    let mark = bot_rollback::discarded(&mut *pool.acquire().await?).await?.first().ok_or("aucun écart")?.id;
    let seen = revision(&pool).await?;
    assert_eq!(confirm(&pool, KB, mark, seen, NOW).await?, Err(BotStoreError::KeyRequired));
    sign(&pool, KB, ReauthPurpose::BotConfirm { mark, revision: seen }, NOW).await?;
    assert_eq!(confirm(&pool, KB, mark, seen, NOW).await?, Ok(()));
    assert_eq!(resume(&pool).await?, Err(BotStoreError::KeyRequired));
    assert_eq!(bot::live(&mut *pool.acquire().await?).await?, Live::Stopped { version: Some(3) });
    sign(&pool, ADMIN, ReauthPurpose::BotResume(one), NOW).await?;
    assert_eq!(resume(&pool).await?, Ok(Live::Running { version: 3 }));
    // Arrêter reste possible sans clé (V4).
    let note = domain::authz::can_stop_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::Agent)?)?;
    let stopped = bot_live::stop(&mut *pool.acquire().await?, &note, None, StopReason::Other, at(NOW)?).await;
    assert_eq!(stopped, Ok(Live::Stopped { version: Some(3) }));
    Ok(())
}

/// Un jeton signé pour un autre geste, un autre contenu, un autre écart, une autre révision ou par un autre compte est
/// refusé ; périmé aussi.
#[tokio::test]
async fn ac_p5_t3_token_bound_to_gesture_and_digest() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let (one, two) = (digest(&pool, 1).await?, reviewed(&pool).await?);
    let confirming = ReauthPurpose::BotConfirm { mark: 1, revision: 1 };
    for wrong in [
        ReauthPurpose::BotPublish(one),
        ReauthPurpose::BotRollback(two),
        ReauthPurpose::BotResume(two),
        ReauthPurpose::BotStop(two),
        ReauthPurpose::ManageTeam,
        confirming,
    ] {
        sign(&pool, KB, wrong, NOW).await?;
        assert_eq!(publish(&pool, 10).await?, Err(BotStoreError::KeyRequired), "{wrong:?}");
    }
    let old = NOW - i64::try_from(limits::REAUTH_VALIDITY.as_micros())?;
    sign(&pool, KB, ReauthPurpose::BotPublish(two), old).await?;
    assert_eq!(publish(&pool, 10).await?, Err(BotStoreError::KeyRequired), "périmé");
    sign(&pool, ADMIN, ReauthPurpose::BotPublish(two), NOW).await?;
    assert_eq!(publish(&pool, 10).await?, Err(BotStoreError::KeyRequired), "autre compte");
    sign(&pool, KB, ReauthPurpose::BotPublish(two), NOW).await?;
    assert_eq!(publish(&pool, 10).await?, Ok(2));
    for wrong in
        [ReauthPurpose::BotRollback(two), ReauthPurpose::BotPublish(one), ReauthPurpose::BotResume(one), confirming]
    {
        sign(&pool, KB, wrong, NOW).await?;
        assert_eq!(rollback(&pool, 11, one).await?, Err(BotStoreError::KeyRequired), "{wrong:?}");
        sign(&pool, ADMIN, wrong, NOW).await?;
        assert_eq!(resume(&pool).await?, Err(BotStoreError::KeyRequired), "{wrong:?}");
    }
    let seen = revision(&pool).await?;
    for (mark, revision) in [(7, seen), (8, seen + 1)] {
        sign(&pool, KB, ReauthPurpose::BotConfirm { mark, revision }, NOW).await?;
        assert_eq!(confirm(&pool, KB, 8, seen, NOW).await?, Err(BotStoreError::KeyRequired));
    }
    // Le bon jeton passe la clé : l'écart 8 n'existe pas, et c'est cela qui est dit.
    sign(&pool, KB, ReauthPurpose::BotConfirm { mark: 8, revision: seen }, NOW).await?;
    assert_eq!(confirm(&pool, KB, 8, seen, NOW).await?, Err(BotStoreError::Conflict));
    Ok(())
}

/// Résultat d'un geste à clé, signé à `when`, sans autre effet : `Conflict` (écart absent) veut dire que la clé passe.
async fn probe(pool: &PgPool, agent: &str, when: i64) -> R<BotStoreError> {
    let seen = revision(pool).await?;
    sign(pool, agent, ReauthPurpose::BotConfirm { mark: 99, revision: seen }, when).await?;
    Ok(confirm(pool, agent, 99, seen, when).await?.err().ok_or("écart absent confirmé")?)
}

async fn lift(pool: &PgPool) -> R {
    sqlx::query("UPDATE agents SET security_changed_at = to_timestamp(0)").execute(pool).await?;
    Ok(())
}

/// P5-T17b : sans délai coché, un compte tout neuf, une clé ajoutée ou un changement daté de plus tard ne bloque rien ; la
/// clé d'accès reste demandée.
#[tokio::test]
async fn ac_p5_t17_changed_account_does_not_wait_by_default() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let agent = AgentId::parse(KB)?;
    let mut conn = pool.acquire().await?;
    let changed = "UPDATE agents SET security_changed_at = to_timestamp(0) + $1 * interval '1 microsecond'";
    for micros in [NOW - 1, NOW, NOW + DAY] {
        sqlx::query(changed).bind(micros).execute(&pool).await?;
        assert_eq!(probe(&pool, KB, NOW).await?, BotStoreError::Conflict, "la clé passe");
        assert_eq!(bot_key::locked_until(&mut conn, agent, at(NOW)?).await?, None);
    }
    let seen = revision(&pool).await?;
    sign(&pool, KB, ReauthPurpose::BotConfirm { mark: 8, revision: seen }, NOW).await?;
    assert_eq!(confirm(&pool, KB, 99, seen, NOW).await?, Err(BotStoreError::KeyRequired), "signée pour un autre geste");
    Ok(())
}

/// AC-BOT-7 : création, clé ajoutée et code de secours utilisé bloquent les gestes à clé si le délai est coché, même si leur trace disparaît.
#[tokio::test]
async fn ac_p5_t3_quarantine_all_triggers() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    testkit::bot::delay(&pool, 24, "risky").await?;
    let agent = AgentId::parse(KB)?;
    assert_eq!(probe(&pool, KB, NOW).await?, BotStoreError::Conflict);

    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let mut tx = conn.begin().await?;
    assert!(passkeys::add(&mut tx, agent, &[1; 16], "{}", at(NOW)?, PasskeyCap::Enforced).await?);
    tx.commit().await?;
    sqlx::query("DELETE FROM agent_passkeys").execute(&mut *pool.acquire().await?).await?;
    assert_eq!(probe(&pool, KB, NOW).await?, BotStoreError::KeyLocked);
    assert_eq!(probe(&pool, ADMIN, NOW).await?, BotStoreError::Conflict, "les autres comptes ne sont pas bloqués");
    lift(&pool).await?;

    let code = RecoveryCodeHash::of_code(&[3; 16]);
    sqlx::query("INSERT INTO agent_recovery_codes (agent_id, code_hash) VALUES ($1::uuid, sha256($2))")
        .bind(KB)
        .bind([3_u8; 16].as_slice())
        .execute(&pool)
        .await?;
    let email = EmailAddress::parse(&format!("{KB}@example.org"))?;
    let new_session = SessionHash::of_token(&[4; 32]);
    let login = RecoveryLogin {
        email: &email,
        code: &code,
        new_session: &new_session,
        old_session: None,
        ip_hash: IpHash::from_bytes([0; 32]),
    };
    let mut tx = conn.begin().await?;
    assert_eq!(recovery::consume(&mut tx, login, at(NOW)?).await?, Some(agent));
    tx.commit().await?;
    sqlx::query("DELETE FROM agent_recovery_codes").execute(&mut *pool.acquire().await?).await?;
    assert_eq!(probe(&pool, KB, NOW).await?, BotStoreError::KeyLocked);

    // Compte neuf : la colonne prend l'heure de sa création.
    let new = "0190a8f0-0000-7000-8000-0000000000ff";
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'n@example.org', 'N', 'agent')")
        .bind(new)
        .execute(&pool)
        .await?;
    sqlx::query(
        "INSERT INTO agent_grants (agent_id, grant_name, granted_at)
         VALUES ($1::uuid, 'bot_edit', now()), ($1::uuid, 'bot_publish', now())",
    )
    .bind(new)
    .execute(&pool)
    .await?;
    let created: i64 =
        sqlx::query_scalar("SELECT (extract(epoch FROM created_at) * 1000000)::bigint FROM agents WHERE id = $1::uuid")
            .bind(new)
            .fetch_one(&pool)
            .await?;
    assert_eq!(probe(&pool, new, created).await?, BotStoreError::KeyLocked);
    assert_eq!(probe(&pool, new, created + DAY).await?, BotStoreError::Conflict);
    Ok(())
}

/// AC-RBAC-5-2 : un rôle changé (écran Équipe, commande du serveur) ou un droit en plus coché bloque aussi.
#[tokio::test]
async fn ac_p5_t14_lockout_after_grant_and_role_change() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    testkit::bot::delay(&pool, 24, "risky").await?;
    let agent = AgentId::parse(KB)?;
    let manager = can_manage_team(&testkit::active_principal(AgentId::parse(OWNER)?, Role::Owner)?)?;
    let email = EmailAddress::parse(&format!("{KB}@example.org"))?;
    let mut conn = pool.acquire().await?;
    let give = [(Extra::EditBot, GrantLength::FOREVER)];
    // Rien de coché : rien ne change, pas de blocage.
    team::grant(&mut conn, &manager, agent, &[], at(NOW)?).await?;
    assert_eq!(probe(&pool, KB, NOW).await?, BotStoreError::Conflict);
    team::grant(&mut conn, &manager, agent, &give, at(NOW)?).await?;
    assert_eq!(probe(&pool, KB, NOW).await?, BotStoreError::KeyLocked);
    let spared = "SELECT count(*) FROM agents WHERE security_changed_at > to_timestamp(0) AND id <> $1::uuid";
    let others: i64 = sqlx::query_scalar(spared).bind(KB).fetch_one(&pool).await?;
    assert_eq!(others, 0, "les collègues ne sont pas bloqués");
    lift(&pool).await?;
    team::set_role(&mut conn, &manager, agent, Role::Admin, at(NOW)?).await?;
    assert_eq!(probe(&pool, KB, NOW).await?, BotStoreError::KeyLocked);
    lift(&pool).await?;
    owners::name(&mut conn, &email, at(NOW)?).await?;
    assert_eq!(probe(&pool, KB, NOW).await?, BotStoreError::KeyLocked);
    lift(&pool).await?;
    owners::remove(&mut conn, &email, at(NOW)?).await?;
    assert_eq!(probe(&pool, KB, NOW).await?, BotStoreError::KeyLocked);
    Ok(())
}

/// Bloqué jusqu'à la dernière microseconde des 24 heures écoulées ; un événement plus ancien n'avance pas la fin ; un
/// compte désactivé n'a plus aucun geste.
#[tokio::test]
async fn ac_p5_t3_quarantine_boundaries() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    testkit::bot::delay(&pool, 24, "risky").await?;
    let agent = AgentId::parse(KB)?;
    for (n, when) in [(1, NOW), (2, NOW - DAY)] {
        let mut tx = pool.begin().await?;
        assert!(passkeys::add(&mut tx, agent, &[n; 16], "{}", at(when)?, PasskeyCap::Enforced).await?);
        tx.commit().await?;
        assert_eq!(probe(&pool, KB, NOW + DAY - 1).await?, BotStoreError::KeyLocked);
        assert_eq!(probe(&pool, KB, NOW + DAY).await?, BotStoreError::Conflict);
    }
    sqlx::query("UPDATE agents SET disabled_at = now() WHERE id = $1::uuid").bind(KB).execute(&pool).await?;
    assert_eq!(probe(&pool, KB, NOW + DAY).await?, BotStoreError::Denied);
    Ok(())
}

/// Le blocage vaut pour la mise en ligne, le retour et la relance ; un refus garde la signature.
#[tokio::test]
async fn ac_p5_t3_quarantine_covers_every_gesture() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    testkit::bot::delay(&pool, 24, "risky").await?;
    let (one, two) = (digest(&pool, 1).await?, reviewed(&pool).await?);
    let block = "UPDATE agents SET security_changed_at = to_timestamp(0) + $1 * interval '1 microsecond'";
    sqlx::query(block).bind(NOW).execute(&pool).await?;
    sign(&pool, KB, ReauthPurpose::BotPublish(two), NOW).await?;
    assert_eq!(publish(&pool, 10).await?, Err(BotStoreError::KeyLocked));
    lift(&pool).await?;
    assert_eq!(publish(&pool, 10).await?, Ok(2));
    sqlx::query(block).bind(NOW).execute(&pool).await?;
    sign(&pool, KB, ReauthPurpose::BotRollback(one), NOW).await?;
    assert_eq!(rollback(&pool, 11, one).await?, Err(BotStoreError::KeyLocked));
    sign(&pool, ADMIN, ReauthPurpose::BotResume(two), NOW).await?;
    assert_eq!(resume(&pool).await?, Err(BotStoreError::KeyLocked));
    assert_eq!(bot::live(&mut *pool.acquire().await?).await?, Live::Stopped { version: Some(2) });
    Ok(())
}

/// Un droit retiré pendant que la mise en ligne attend est vu : elle est refusée, rien n'est écrit.
#[tokio::test]
async fn ac_p5_t3_right_revoked_meanwhile_refused() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    sign(&pool, KB, ReauthPurpose::BotPublish(reviewed(&pool).await?), NOW).await?;
    let manager = can_manage_team(&testkit::active_principal(AgentId::parse(OWNER)?, Role::Owner)?)?;
    // La mise en ligne prend son instantané puis attend le brouillon ; le retrait est validé pendant ce temps.
    let mut hold = pool.begin().await?;
    sqlx::query("SELECT id FROM bot_draft FOR UPDATE").execute(&mut *hold).await?;
    let withdraw = async {
        testkit::db::wait_for_locks(&pool, 1).await?;
        let mut conn = pool.acquire().await?;
        team::revoke(&mut conn, &manager, AgentId::parse(KB)?, Extra::PublishBot, at(NOW)?).await?;
        hold.commit().await?;
        R::Ok(())
    };
    let (published, withdrawn) = tokio::join!(publish(&pool, 10), withdraw);
    withdrawn?;
    assert_eq!(published?, Err(BotStoreError::Denied));
    let versions: i64 = sqlx::query_scalar("SELECT count(*) FROM bot_versions").fetch_one(&pool).await?;
    assert_eq!(versions, 1);
    Ok(())
}

/// Une erreur de la base pendant la lecture de la clé garde son code : ni « clé absente », ni un rejeu.
#[tokio::test]
async fn ac_p5_t3_key_database_error_keeps_code() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    sqlx::query("REVOKE UPDATE ON sessions FROM app_rw").execute(&pool).await?;
    assert_eq!(probe(&pool, KB, NOW).await?, BotStoreError::Database { code: Some("42501".to_owned()) });
    Ok(())
}

/// La session touchée par une autre requête pendant que la mise en ligne attend : tout est rejoué, la clé reste bonne.
#[tokio::test]
async fn ac_p5_t3_session_touched_meanwhile_replayed() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    sign(&pool, KB, ReauthPurpose::BotPublish(reviewed(&pool).await?), NOW).await?;
    let mut hold = pool.begin().await?;
    sqlx::query("SELECT id FROM bot_draft FOR UPDATE").execute(&mut *hold).await?;
    let touch = async {
        testkit::db::wait_for_locks(&pool, 1).await?;
        sqlx::query("UPDATE sessions SET last_seen_at = last_seen_at").execute(&pool).await?;
        hold.commit().await?;
        R::Ok(())
    };
    let (published, touched) = tokio::join!(publish(&pool, 10), touch);
    touched?;
    assert_eq!(published?, Ok(2));
    Ok(())
}

/// L'heure annoncée est la première minute entière où un geste passe : jamais plus tôt, et rien une fois le délai fini.
#[tokio::test]
async fn ac_p5_t6_lock_end_is_the_first_minute_that_works() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    testkit::bot::delay(&pool, 24, "risky").await?;
    let agent = AgentId::parse(KB)?;
    lift(&pool).await?;
    let mut conn = pool.acquire().await?;
    assert_eq!(bot_key::locked_until(&mut conn, agent, at(NOW)?).await?, None);
    let block = "UPDATE agents SET security_changed_at = $1::text::timestamptz";
    let start = Timestamp::from_unix_micros(1_796_000_400_000_000)?;
    // Pile sur la minute, puis une microseconde après, puis juste avant la suivante.
    for (changed, end) in [
        ("2026-11-29 21:00:00Z", "2026-11-30 21:00"),
        ("2026-11-29 21:00:00.000001Z", "2026-11-30 21:01"),
        ("2026-11-29 21:00:59.999999Z", "2026-11-30 21:01"),
    ] {
        sqlx::query(block).bind(changed).execute(&pool).await?;
        assert_eq!(bot_key::locked_until(&mut conn, agent, start).await?.as_deref(), Some(end), "{changed}");
    }
    let add = "UPDATE agents SET security_changed_at = to_timestamp(0) + $1 * interval '1 microsecond'";
    sqlx::query(add).bind(NOW).execute(&pool).await?;
    assert!(bot_key::locked_until(&mut conn, agent, at(NOW + DAY - 1)?).await?.is_some());
    assert_eq!(bot_key::locked_until(&mut conn, agent, at(NOW + DAY)?).await?, None);
    Ok(())
}

/// P5-T17 : la durée réglée vaut pour chaque geste et pour l'heure affichée, à la microseconde près ; une
/// durée plus courte qui attend ne vaut qu'à sa date.
#[tokio::test]
async fn ac_p5_t17_lockout_follows_the_setting() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let agent = AgentId::parse(KB)?;
    let hour = DAY / 24;
    let changed = "UPDATE agents SET security_changed_at = to_timestamp(0) + $1 * interval '1 microsecond'";
    let mut conn = pool.acquire().await?;
    for hours in [2, 72] {
        sqlx::query(
            "UPDATE service_settings SET bot_lockout_on = true, bot_lockout_hours = $1, bot_second_person = 'risky'",
        )
        .bind(i32::try_from(hours)?)
        .execute(&pool)
        .await?;
        sqlx::query(changed).bind(NOW - hours * hour + 1).execute(&pool).await?;
        assert_eq!(probe(&pool, KB, NOW).await?, BotStoreError::KeyLocked, "{hours} h");
        assert!(bot_key::locked_until(&mut conn, agent, at(NOW)?).await?.is_some());
        sqlx::query(changed).bind(NOW - hours * hour).execute(&pool).await?;
        assert_eq!(probe(&pool, KB, NOW).await?, BotStoreError::Conflict, "{hours} h");
        assert_eq!(bot_key::locked_until(&mut conn, agent, at(NOW)?).await?, None);
    }
    sqlx::query(changed).bind(NOW - hour).execute(&pool).await?;
    let next = "UPDATE service_settings SET bot_next_lockout_on = true, bot_next_lockout_hours = 1, bot_next_second_person = 'risky',
                       bot_next_at = to_timestamp(0) + $1 * interval '1 microsecond'";
    sqlx::query(next).bind(NOW + 1).execute(&pool).await?;
    assert_eq!(probe(&pool, KB, NOW).await?, BotStoreError::KeyLocked);
    sqlx::query(next).bind(NOW).execute(&pool).await?;
    assert_eq!(probe(&pool, KB, NOW).await?, BotStoreError::Conflict);
    Ok(())
}
