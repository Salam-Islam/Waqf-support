//! P5-T3c : accord d'une deuxième personne (V1, SECURITY §4bis) pour les changements du bot à risque.

use domain::authz::{
    can_change_sensitive_settings, can_edit_bot, can_follow_bot, can_manage_team, can_publish_bot, can_resume_bot,
};
use domain::bot::Message;
use domain::profile::Profile;
use domain::response::AllowedLinks;
use domain::rights::{Extra, GrantLength};
use domain::routing::Routing;
use domain::{AgentId, BotOpId, Locale, Role, Timestamp};
use sqlx::PgPool;
use store::bot::{self, BotStoreError, Live};
use store::bot_approval::{self, SecondPersonPolicy};
use store::bot_key::BotKey;
use store::bot_live;
use store::bot_proposal::{Ready, propose};
use store::bot_review::{self, ContentDigest, Publish, Rules};
use store::bot_rollback::{self, Rollback};
use store::profile;
use store::service_settings::SettingsReauth;
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};
use store::team;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Qui met en ligne, deux autres rédacteurs du bot, le propriétaire (qui a donné leurs droits à tous).
const KB: &str = "0190a8f0-0000-7000-8000-00000000000a";
const SECOND: &str = "0190a8f0-0000-7000-8000-00000000000b";
const THIRD: &str = "0190a8f0-0000-7000-8000-00000000000c";
const OWNER: &str = "0190a8f0-0000-7000-8000-00000000000d";
const R1: &str = "0193b5f0-0000-7000-8000-0000000000a1";
const NOW: i64 = 1_796_205_600_000_000;
const DAY: i64 = 86_400_000_000;
const TOKEN: [u8; 32] = [7; 32];
const SESSION: [u8; 32] = [9; 32];
const NEEDED: Result<u64, BotStoreError> = Err(BotStoreError::NeedsApproval);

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

async fn run(pool: &PgPool, sql: &str) -> R {
    sqlx::query(sqlx::AssertSqlSafe(sql.to_owned())).execute(pool).await?;
    Ok(())
}

async fn count(pool: &PgPool, sql: &str) -> R<i64> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned())).fetch_one(pool).await?)
}

/// Comptes, première version, puis un bouton renommé qui attend la mise en ligne (sans risque).
async fn setup(pool: &PgPool) -> R {
    for (id, role) in [(KB, "agent"), (SECOND, "agent"), (THIRD, "agent"), (OWNER, "owner")] {
        sqlx::query(
            "INSERT INTO agents (id, email, display_name, role, security_changed_at)
             VALUES ($1::uuid, $1 || '@example.org', 'A', $2::agent_role, to_timestamp(0))",
        )
        .bind(id)
        .bind(role)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        "INSERT INTO agent_grants (agent_id, grant_name, granted_by, granted_at)
         SELECT a.id, g::agent_grant, $1::uuid, to_timestamp(0)
         FROM agents a, unnest(ARRAY['bot_edit', 'bot_publish']) AS g WHERE a.role = 'agent'",
    )
    .bind(OWNER)
    .execute(pool)
    .await?;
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
    let seen = reviewed(pool).await?;
    bot_review::first_version(&mut conn, &[fr()?], &seen, &allowed()?, at(NOW)?).await?;
    rename(pool, 2, "Mot de passe").await
}

async fn rename(pool: &PgPool, n: u32, text: &str) -> R {
    let editor = can_edit_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::KbEditor)?)?;
    let mut conn = pool.acquire().await?;
    let draft = bot::draft(&mut conn).await?.ok_or("aucun changement")?;
    let edit = testkit::bot::relabel(&draft, 2, 0, text)?;
    bot::apply(&mut conn, &editor, op(n)?, draft.revision(), edit, at(NOW)?).await?;
    Ok(())
}

/// La réponse citée devient une procédure officielle : changement à risque.
async fn risky(pool: &PgPool) -> R {
    run(pool, "UPDATE responses SET official = true").await
}

async fn reviewed(pool: &PgPool) -> R<ContentDigest> {
    let mut conn = pool.acquire().await?;
    Ok(bot_review::review(&mut conn, &[fr()?], &allowed()?).await?.digest.ok_or("pas prêt")?)
}

async fn digest(pool: &PgPool, number: i64) -> R<ContentDigest> {
    let hex: String = sqlx::query_scalar("SELECT encode(content_digest, 'hex') FROM bot_versions WHERE number = $1")
        .bind(number)
        .fetch_one(pool)
        .await?;
    Ok(ContentDigest::parse_hex(&hex)?)
}

async fn sign(pool: &PgPool, agent: &str, purpose: ReauthPurpose, when: i64) -> R {
    let token = ReauthTokenHash::of(&TOKEN, purpose);
    run(pool, "DELETE FROM sessions").await?;
    testkit::bot::signed(pool, agent, SessionHash::of_token(&SESSION).as_bytes(), token.as_bytes(), when).await?;
    Ok(())
}

/// Accord de `agent` à `when`, avec le jeton signé pour `purpose`.
async fn approve_with(
    pool: &PgPool,
    agent: &str,
    seen: ContentDigest,
    purpose: ReauthPurpose,
    when: i64,
) -> R<Result<(), BotStoreError>> {
    sign(pool, agent, purpose, when).await?;
    let by = can_publish_bot(&testkit::active_principal(AgentId::parse(agent)?, Role::KbEditor)?)?;
    let session = SessionHash::of_token(&SESSION);
    let key = BotKey { session: &session, token: &TOKEN };
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let done = bot_approval::approve(&mut conn, &by, key, (seen, live(pool).await?), at(when)?).await;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(done)
}

/// La version en ligne ; 0 sans version.
async fn live(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let live: i64 = sqlx::query_scalar("SELECT coalesce(version, 0) FROM bot_live").fetch_one(pool).await?;
    Ok(u64::try_from(live).unwrap_or(0))
}

async fn approve(pool: &PgPool, agent: &str, seen: ContentDigest, when: i64) -> R {
    Ok(approve_with(pool, agent, seen, ReauthPurpose::BotApprove(seen), when).await??)
}

/// Mise en ligne par `KB`, clé d'accès valable.
async fn publish(pool: &PgPool, n: u32, second: SecondPersonPolicy) -> R<Result<u64, BotStoreError>> {
    sign(pool, KB, ReauthPurpose::BotPublish(reviewed(pool).await?), NOW).await?;
    let by = can_publish_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::KbEditor)?)?;
    let session = SessionHash::of_token(&SESSION);
    let key = BotKey { session: &session, token: &TOKEN };
    let mut conn = pool.acquire().await?;
    let seen = bot_review::review(&mut conn, &[fr()?], &allowed()?).await?;
    let ask = Publish { op: op(n)?, served: vec![fr()?], seen, note: Message::parse("Essai.")? };
    let allowed = allowed()?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let done = bot_review::publish(&mut conn, &by, key, ask, Rules { allowed: &allowed, second }, at(NOW)?).await;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(done)
}

async fn rollback(pool: &PgPool, n: u32, target: i64, second: SecondPersonPolicy) -> R<Result<u64, BotStoreError>> {
    let seen = digest(pool, target).await?;
    sign(pool, KB, ReauthPurpose::BotRollback(seen), NOW).await?;
    let by = can_publish_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::KbEditor)?)?;
    let session = SessionHash::of_token(&SESSION);
    let key = BotKey { session: &session, token: &TOKEN };
    let ask = Rollback {
        op: op(n)?,
        target: u64::try_from(target)?,
        live: live(pool).await?,
        seen,
        note: Message::parse("Retour.")?,
    };
    let allowed = allowed()?;
    let mut conn = pool.acquire().await?;
    Ok(bot_rollback::rollback(&mut conn, None, &by, key, ask, Rules { allowed: &allowed, second }, at(NOW)?).await)
}

/// Un changement à risque attend l'accord d'une autre personne sur ce contenu précis ; il est noté avec la version et
/// à l'audit, puis tous les accords tombent. Un changement sans risque part seul.
#[tokio::test]
async fn ac_p5_t3_risky_change_needs_second_person() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let risky_only = SecondPersonPolicy::Risky;
    let plain = reviewed(&pool).await?;
    risky(&pool).await?;
    let seen = reviewed(&pool).await?;
    assert_eq!(publish(&pool, 10, risky_only).await?, NEEDED);
    approve(&pool, SECOND, plain, NOW).await?;
    assert_eq!(publish(&pool, 10, risky_only).await?, NEEDED, "accord sur un autre contenu");
    approve(&pool, KB, seen, NOW).await?;
    assert_eq!(publish(&pool, 10, risky_only).await?, NEEDED, "son propre accord");
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions").await?, 1);
    approve(&pool, SECOND, seen, NOW).await?;
    assert_eq!(publish(&pool, 10, risky_only).await?, Ok(2));
    let approver: Option<String> =
        sqlx::query_scalar("SELECT approver_id::text FROM bot_versions WHERE number = 2").fetch_one(&pool).await?;
    assert_eq!(approver.as_deref(), Some(SECOND));
    let logged: Option<String> =
        sqlx::query_scalar("SELECT details->>'approver' FROM audit.audit_log WHERE action = 'bot.version.published'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(logged.as_deref(), Some(SECOND));
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.approval.given'").await?, 3);
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_approvals").await?, 0);
    rename(&pool, 11, "Code perdu").await?;
    assert_eq!(publish(&pool, 12, risky_only).await?, Ok(3));
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions WHERE approver_id IS NOT NULL").await?, 1);
    Ok(())
}

/// P5-T17c : tant que personne n'a rien réglé, une personne met en ligne seule, même un changement à risque et même un
/// retour à une ancienne version. Un choix déjà enregistré reste celui de l'organisation.
#[tokio::test]
async fn ac_p5_t17_nobody_else_asked_by_default() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    risky(&pool).await?;
    let server = SecondPersonPolicy::default();
    run(&pool, "UPDATE service_settings SET bot_lockout_hours = 24, bot_second_person = 'risky'").await?;
    assert_eq!(publish(&pool, 10, server).await?, NEEDED, "choix gardé");
    run(&pool, "UPDATE service_settings SET bot_lockout_hours = NULL, bot_second_person = NULL").await?;
    assert_eq!(publish(&pool, 10, server).await?, Ok(2));
    rename(&pool, 11, "Code perdu").await?;
    assert_eq!(publish(&pool, 12, server).await?, Ok(3));
    assert_eq!(rollback(&pool, 13, 1, server).await?, Ok(4));
    Ok(())
}

/// L'accord d'une personne compte selon son état au moment de la mise en ligne, jamais celui du jour de l'accord.
#[tokio::test]
async fn ac_p5_t3_approver_checked_when_publishing() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    testkit::bot::delay(&pool, 24, "risky").await?;
    risky(&pool).await?;
    let seen = reviewed(&pool).await?;
    approve(&pool, SECOND, seen, NOW).await?;
    let only = |set: &str| format!("UPDATE agents SET {set} WHERE id = '{SECOND}'");
    let since = |micros: i64| format!("to_timestamp(0) + {micros} * interval '1 microsecond'");
    let given = |micros: i64| format!("UPDATE bot_approvals SET approved_at = {}", since(micros));
    let sponsored = format!("INSERT INTO agent_sponsors VALUES ('{SECOND}', '{KB}')");
    let ends = |micros: i64| {
        format!(
            "UPDATE agent_grants SET granted_at = {}, ends_at = {} WHERE agent_id = '{SECOND}' AND grant_name = 'bot_publish'",
            since(NOW - 2 * DAY),
            since(micros)
        )
    };
    for (broken, repaired) in [
        (only("disabled_at = now()"), only("disabled_at = NULL")),
        (only("role = 'viewer'"), only("role = 'agent'")),
        (ends(NOW), ends(NOW + DAY)),
        (
            only(&format!("security_changed_at = {}", since(NOW - DAY + 1))),
            only(&format!("security_changed_at = {}", since(NOW - DAY))),
        ),
        // Donné sous un blocage d'une heure, il ne compte plus si le blocage passe à 25 heures.
        (
            "UPDATE service_settings SET bot_lockout_hours = 25".to_owned(),
            "UPDATE service_settings SET bot_lockout_hours = 24".to_owned(),
        ),
        (given(NOW - 7 * DAY), given(NOW - 7 * DAY + 1)),
        (sponsored, "DELETE FROM agent_sponsors".to_owned()),
    ] {
        run(&pool, &broken).await?;
        assert_eq!(publish(&pool, 10, SecondPersonPolicy::Risky).await?, NEEDED, "{broken}");
        run(&pool, &repaired).await?;
    }
    // Un accord écarté n'empêche pas celui d'une troisième personne de compter.
    run(&pool, &only("disabled_at = now()")).await?;
    approve(&pool, THIRD, seen, NOW).await?;
    assert_eq!(publish(&pool, 10, SecondPersonPolicy::Risky).await?, Ok(2));
    // Désactivé puis réactivé par l'écran Équipe : l'accord d'avant ne revit pas.
    approve(&pool, THIRD, seen, NOW).await?;
    let manager = can_manage_team(&testkit::active_principal(AgentId::parse(OWNER)?, Role::Owner)?)?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    for disabled in [true, false] {
        team::set_disabled(&mut conn, &manager, AgentId::parse(THIRD)?, disabled, at(NOW)?).await?;
    }
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_approvals").await?, 0);
    Ok(())
}

/// Désactiver une personne n'efface que son accord : celui d'une autre permet toujours la mise en ligne.
#[tokio::test]
async fn ac_p5_t3_approval_survives_another_disable() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    risky(&pool).await?;
    let seen = reviewed(&pool).await?;
    approve(&pool, SECOND, seen, NOW).await?;
    approve(&pool, THIRD, seen, NOW).await?;
    let manager = can_manage_team(&testkit::active_principal(AgentId::parse(OWNER)?, Role::Owner)?)?;
    team::set_disabled(&mut *pool.acquire().await?, &manager, AgentId::parse(THIRD)?, true, at(NOW)?).await?;
    assert_eq!(publish(&pool, 10, SecondPersonPolicy::Risky).await?, Ok(2));
    Ok(())
}

/// P5-T17b : sans délai coché, un accord reste valable quand son auteur ajoute ensuite une clé d'accès.
#[tokio::test]
async fn ac_p5_t17_approval_survives_an_account_change_without_delay() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    risky(&pool).await?;
    approve(&pool, SECOND, reviewed(&pool).await?, NOW).await?;
    let changed = format!(
        "UPDATE agents SET security_changed_at = to_timestamp(0) + {NOW} * interval '1 microsecond' + interval '1 second' WHERE id = '{SECOND}'"
    );
    run(&pool, &changed).await?;
    assert_eq!(publish(&pool, 10, SecondPersonPolicy::Risky).await?, Ok(2));
    Ok(())
}

/// Donner son accord exige la clé d'accès, signée pour ce geste et ce contenu ; un compte bloqué n'en donne pas.
#[tokio::test]
async fn ac_p5_t3_approval_needs_key() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    testkit::bot::delay(&pool, 24, "risky").await?;
    let (one, seen) = (digest(&pool, 1).await?, reviewed(&pool).await?);
    for wrong in [ReauthPurpose::BotPublish(seen), ReauthPurpose::BotApprove(one)] {
        assert_eq!(approve_with(&pool, SECOND, seen, wrong, NOW).await?, Err(BotStoreError::KeyRequired));
    }
    run(&pool, &format!("UPDATE agents SET security_changed_at = now() WHERE id = '{SECOND}'")).await?;
    let locked = approve_with(&pool, SECOND, seen, ReauthPurpose::BotApprove(seen), NOW).await?;
    assert_eq!(locked, Err(BotStoreError::KeyLocked));
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_approvals").await?, 0);
    Ok(())
}

/// Version précédente remise seul ; une plus ancienne attend l'accord. Le serveur peut l'exiger toujours, ou jamais.
#[tokio::test]
async fn ac_p5_t3_rollback_and_policy() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let (always, risky_only, never) =
        (SecondPersonPolicy::Always, SecondPersonPolicy::Risky, SecondPersonPolicy::Never);
    assert_eq!(publish(&pool, 10, always).await?, NEEDED);
    approve(&pool, SECOND, reviewed(&pool).await?, NOW).await?;
    assert_eq!(publish(&pool, 10, always).await?, Ok(2));
    risky(&pool).await?;
    assert_eq!(publish(&pool, 11, never).await?, Ok(3));
    assert_eq!(rollback(&pool, 12, 2, always).await?, NEEDED);
    assert_eq!(rollback(&pool, 12, 1, risky_only).await?, NEEDED);
    approve(&pool, SECOND, digest(&pool, 1).await?, NOW).await?;
    assert_eq!(rollback(&pool, 12, 1, risky_only).await?, Ok(4));
    assert_eq!(rollback(&pool, 13, 3, risky_only).await?, Ok(5));
    assert_eq!(rollback(&pool, 14, 1, never).await?, Ok(6));
    let approved = "SELECT count(*) FROM bot_versions WHERE approver_id IS NOT NULL AND number IN (2, 4)";
    assert_eq!(count(&pool, approved).await?, 2);
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions WHERE approver_id IS NOT NULL").await?, 2);
    Ok(())
}

/// Une version en ligne illisible ne se compare pas : dans le doute, l'accord est demandé.
#[tokio::test]
async fn ac_p5_t3_unreadable_live_needs_second_person() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    run(&pool, "UPDATE bot_versions SET texts = '{}'").await?;
    assert_eq!(publish(&pool, 10, SecondPersonPolicy::Risky).await?, NEEDED);
    Ok(())
}

/// P2-T39 : un agent peut recevoir « gérer l'équipe ». Des comptes qu'il a fait entrer, à toute profondeur, ne comptent ni pour lui ni
/// entre eux, et il n'approuve pas pour eux. Un administrateur qui a invité tout le monde donne encore son accord.
#[tokio::test]
async fn ac_p2_t39_an_agent_and_its_guests_are_not_two_people() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    risky(&pool).await?;
    approve(&pool, SECOND, reviewed(&pool).await?, NOW).await?;
    let links = async |pairs: &[(&str, &str)]| -> R {
        run(&pool, "DELETE FROM agent_sponsors").await?;
        for (guest, host) in pairs {
            run(&pool, &format!("INSERT INTO agent_sponsors (agent_id, sponsor_id) VALUES ('{guest}', '{host}')"))
                .await?;
        }
        Ok(())
    };
    for pairs in [
        // Invité de son invité ; hôte du demandeur ; même hôte ; une boucle ne tourne pas sans fin.
        &[(SECOND, THIRD), (THIRD, KB)][..],
        &[(KB, SECOND)],
        &[(KB, THIRD), (SECOND, THIRD)],
        &[(KB, THIRD), (THIRD, KB), (SECOND, THIRD)],
    ] {
        links(pairs).await?;
        assert_eq!(publish(&pool, 10, SecondPersonPolicy::Risky).await?, NEEDED, "{pairs:?}");
    }
    for host in ["admin", "owner"] {
        let (pool, _db) = testkit::db::fresh().await?;
        setup(&pool).await?;
        risky(&pool).await?;
        approve(&pool, SECOND, reviewed(&pool).await?, NOW).await?;
        run(&pool, &format!("UPDATE agents SET role = '{host}' WHERE id = '{THIRD}'")).await?;
        run(&pool, &format!("INSERT INTO agent_sponsors VALUES ('{KB}', '{THIRD}'), ('{SECOND}', '{THIRD}')")).await?;
        assert_eq!(publish(&pool, 10, SecondPersonPolicy::Risky).await?, Ok(2), "{host}");
    }
    Ok(())
}

/// L'écran Équipe garde qui a monté qui, une seule fois ; la personne montée ne peut plus approuver pour lui.
#[tokio::test]
async fn ac_p5_t3_sponsor_recorded() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let manager = can_manage_team(&testkit::active_principal(AgentId::parse(OWNER)?, Role::Owner)?)?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let sponsors = "SELECT string_agg(agent_id::text || sponsor_id::text, ',' ORDER BY agent_id) FROM agent_sponsors";
    let give = [(Extra::EditBot, GrantLength::FOREVER)];
    team::grant(&mut conn, &manager, AgentId::parse(SECOND)?, &give, at(NOW)?).await?;
    team::grant(&mut conn, &manager, AgentId::parse(SECOND)?, &give, at(NOW)?).await?;
    let found: Option<String> = sqlx::query_scalar(sponsors).fetch_one(&pool).await?;
    assert_eq!(found, Some(format!("{SECOND}{OWNER}")));
    team::set_role(&mut conn, &manager, AgentId::parse(THIRD)?, Role::Admin, at(NOW)?).await?;
    let found: Option<String> = sqlx::query_scalar(sponsors).fetch_one(&pool).await?;
    assert_eq!(found, Some(format!("{SECOND}{OWNER},{THIRD}{OWNER}")));
    Ok(())
}

/// La page montre les accords encore valables, et dit pour qui ils comptent : exactement ceux que la mise en ligne accepte.
#[tokio::test]
async fn ac_p5_t6_page_shows_the_approvals_that_count() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    risky(&pool).await?;
    let shown = async |reader: &str, when: i64| -> R<Vec<(String, String, bool)>> {
        let cap = can_follow_bot(&testkit::active_principal(AgentId::parse(reader)?, Role::Agent)?)?;
        let mut conn = pool.acquire().await?;
        let found = propose(&mut conn, &cap, (None, &[]), &allowed()?, at(when)?).await?.ok_or("brouillon")?;
        let Ready::Yes { approvals, .. } = found.ready else { return Err("pas prêt".into()) };
        Ok(approvals.into_iter().map(|a| (a.by.to_string(), a.at, a.counts)).collect())
    };
    assert_eq!(shown(KB, NOW).await?, []);
    let seen = reviewed(&pool).await?;
    approve(&pool, KB, seen, NOW).await?;
    approve(&pool, SECOND, seen, NOW).await?;
    let day: String =
        sqlx::query_scalar("SELECT to_char(to_timestamp($1 / 1000000) AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI')")
            .bind(NOW)
            .fetch_one(&pool)
            .await?;
    let line = |by: &str, counts| (by.to_owned(), day.clone(), counts);
    assert_eq!(shown(KB, NOW).await?, [line(KB, false), line(SECOND, true)]);
    assert_eq!(shown(THIRD, NOW).await?, [line(KB, true), line(SECOND, true)]);
    // `KB` a invité `SECOND` : son accord se montre, sans compter pour `KB`.
    run(&pool, &format!("INSERT INTO agent_sponsors (agent_id, sponsor_id) VALUES ('{SECOND}', '{KB}')")).await?;
    assert_eq!(shown(KB, NOW).await?, [line(KB, false), line(SECOND, false)]);
    assert_eq!(publish(&pool, 10, SecondPersonPolicy::Risky).await?, NEEDED);
    // Droit retiré, compte désactivé, accord trop vieux ou contenu changé : plus rien à montrer.
    run(&pool, &format!("DELETE FROM agent_grants WHERE agent_id = '{SECOND}'")).await?;
    assert_eq!(shown(THIRD, NOW).await?, [line(KB, true)]);
    assert_eq!(shown(THIRD, NOW + 7 * DAY - 1).await?, [line(KB, true)]);
    assert_eq!(shown(THIRD, NOW + 7 * DAY).await?, []);
    run(&pool, &format!("UPDATE agents SET disabled_at = now() WHERE id = '{KB}'")).await?;
    assert_eq!(shown(THIRD, NOW).await?, []);
    run(&pool, &format!("UPDATE agents SET disabled_at = NULL WHERE id = '{KB}'")).await?;
    rename(&pool, 11, "Code perdu").await?;
    assert_eq!(shown(THIRD, NOW).await?, []);
    Ok(())
}

#[test]
fn ac_p5_t6_second_person_values() {
    use SecondPersonPolicy::{Always, Never, Risky};
    for (value, read) in
        [("risky", Some(Risky)), ("always", Some(Always)), ("never", Some(Never)), ("", None), ("Never", None)]
    {
        assert_eq!(SecondPersonPolicy::parse(value), read, "{value}");
    }
}

/// L'accord vaut pour la différence montrée : une autre version en ligne depuis, il n'est pas gardé.
#[tokio::test]
async fn ac_p5_t6_approval_needs_the_version_shown() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    risky(&pool).await?;
    let (seen, before) = (reviewed(&pool).await?, live(&pool).await?);
    sign(&pool, SECOND, ReauthPurpose::BotApprove(seen), NOW).await?;
    let by = can_publish_bot(&testkit::active_principal(AgentId::parse(SECOND)?, Role::KbEditor)?)?;
    let session = SessionHash::of_token(&SESSION);
    let key = BotKey { session: &session, token: &TOKEN };
    let mut conn = pool.acquire().await?;
    for other in [before + 1, before - 1] {
        let done = bot_approval::approve(&mut conn, &by, key, (seen, other), at(NOW)?).await;
        assert_eq!(done, Err(BotStoreError::Changed), "{other}");
    }
    assert_eq!(bot_approval::approve(&mut conn, &by, key, (seen, before), at(NOW)?).await, Ok(()));
    Ok(())
}

/// P5-T17 : le réglage enregistré l'emporte sur celui du serveur. « Sauf un administrateur » suit le rôle en base de qui
/// met en ligne ou revient en arrière, jamais celui de sa session.
#[tokio::test]
async fn ac_p5_t17_saved_rule_decides_who_publishes_alone() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    risky(&pool).await?;
    let set = async |policy: &str| {
        run(&pool, &format!("UPDATE service_settings SET bot_lockout_hours = 24, bot_second_person = '{policy}'")).await
    };
    set("risky").await?;
    assert_eq!(publish(&pool, 10, SecondPersonPolicy::Never).await?, NEEDED);
    set("risky_agents").await?;
    assert_eq!(publish(&pool, 10, SecondPersonPolicy::Never).await?, NEEDED, "un agent");
    run(&pool, &format!("DELETE FROM agent_grants WHERE agent_id = '{KB}'")).await?;
    run(&pool, &format!("UPDATE agents SET role = 'admin' WHERE id = '{KB}'")).await?;
    assert_eq!(publish(&pool, 10, SecondPersonPolicy::Always).await?, Ok(2), "un administrateur");
    rename(&pool, 11, "Code perdu").await?;
    assert_eq!(publish(&pool, 12, SecondPersonPolicy::Always).await?, Ok(3));
    set("risky").await?;
    assert_eq!(rollback(&pool, 13, 1, SecondPersonPolicy::Never).await?, NEEDED);
    set("risky_agents").await?;
    assert_eq!(rollback(&pool, 13, 1, SecondPersonPolicy::Always).await?, Ok(4));
    set("always").await?;
    assert_eq!(rollback(&pool, 14, 3, SecondPersonPolicy::Never).await?, NEEDED, "même la version précédente");
    Ok(())
}

/// P2-T36b : le profil « seul » appliqué, un propriétaire sans autre compte met en ligne un changement à risque, revient en
/// arrière et relance un bot arrêté, sans l'accord de personne. Avec un délai coché, la règle d'avant vaut jusqu'à sa fin.
#[tokio::test]
async fn ac_p2_t36_solo_never_needs_a_second_person() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    testkit::bot::delay(&pool, 24, "always").await?;
    risky(&pool).await?;
    run(&pool, &format!("DELETE FROM agent_grants WHERE agent_id = '{KB}'")).await?;
    run(&pool, &format!("UPDATE agents SET role = 'owner' WHERE id = '{KB}'")).await?;
    run(&pool, &format!("UPDATE agents SET disabled_at = now() WHERE id <> '{KB}'")).await?;
    run(&pool, "UPDATE agents SET security_changed_at = to_timestamp(0)").await?;
    let owner = can_change_sensitive_settings(&testkit::active_principal(AgentId::parse(KB)?, Role::Owner)?)?;
    let solo = async |when: i64| -> R {
        sign(&pool, KB, ReauthPurpose::SensitiveSettings, when).await?;
        let session = SessionHash::of_token(&SESSION);
        let token = ReauthTokenHash::of(&TOKEN, ReauthPurpose::SensitiveSettings);
        let reauth = SettingsReauth { session: &session, token: &token };
        let mut conn = pool.acquire().await?;
        let asked = (SecondPersonPolicy::Always, Profile::Solo);
        profile::apply(&mut conn, &owner, reauth, asked, (0, Routing::On), at(when)?).await?;
        Ok(())
    };
    solo(NOW - DAY + 1).await?;
    assert_eq!(publish(&pool, 10, SecondPersonPolicy::Always).await?, NEEDED, "l'attente protège encore");
    run(&pool, "UPDATE service_settings SET bot_next_at = bot_next_at - interval '1 microsecond'").await?;
    assert_eq!(publish(&pool, 10, SecondPersonPolicy::Always).await?, Ok(2));
    assert_eq!(rollback(&pool, 11, 1, SecondPersonPolicy::Always).await?, Ok(3));
    run(&pool, "UPDATE bot_live SET state = 'stopped', stop_reason = 'account_at_risk'").await?;
    sign(&pool, KB, ReauthPurpose::BotResume(digest(&pool, 3).await?), NOW).await?;
    let by = can_resume_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::Owner)?)?;
    let session = SessionHash::of_token(&SESSION);
    let key = BotKey { session: &session, token: &TOKEN };
    let allowed = allowed()?;
    let rules = Rules { allowed: &allowed, second: SecondPersonPolicy::Always };
    let stopped: i64 =
        sqlx::query_scalar("SELECT coalesce((extract(epoch FROM changed_at) * 1000000)::bigint, 0) FROM bot_live")
            .fetch_one(&pool)
            .await?;
    let mut conn = pool.acquire().await?;
    let running = bot_live::resume(&mut conn, None, &by, (key, stopped), rules, at(NOW)?).await;
    assert_eq!(running, Ok(Live::Running { version: 3 }));
    Ok(())
}
