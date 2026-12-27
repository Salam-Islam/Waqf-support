//! P5-T3b2 : mise en ligne (BOT §6.1) : une seule transaction (relecture refaite, empreinte comparée, version avec
//! copie des textes, pointeur, gestes vidés, audit, alerte), quota par compte, rejeu sans second effet, une seule de
//! deux mises en ligne simultanées. Textes inventés.

use domain::authz::{
    CanEditBot, CanFollowBot, CanPublishBot, can_administer_bot, can_edit_bot, can_follow_bot, can_publish_bot,
    can_resume_bot, can_see_bot,
};
use domain::bot::Message;
use domain::bot::graph::second_person::SecondPerson;
use domain::bot::graph::{BlockId, BlockKind, Button, FlowId, GraphDraft};
use domain::response::{AllowedLinks, ResponseText, ResponseTitle, TextKind};
use domain::role::Role;
use domain::{AgentId, BotOpId, Locale, ResponseId, Timestamp, limits};
use kb::bot_format::{CitedResponse, GraphExchange};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use store::bot::{self, BotStoreError, Live};
use store::bot_approval::SecondPersonPolicy;
use store::bot_exchange::{self, ExportOf};
use store::bot_key::BotKey;
use store::bot_live::{self, LoadCause, Loaded, Online};
use store::bot_proposal::{Proposal, Ready, propose};
use store::bot_review::{self, ContentDigest, Review, Rules};
use store::sessions::{ReauthPurpose, ReauthTokenHash, SessionHash};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Jeton brut des signatures de ces tests.
const TOKEN: [u8; 32] = [7; 32];

/// Session de `agent`, dont la clé d'accès vient de signer pour `purpose`.
async fn sign(pool: &PgPool, agent: &str, purpose: ReauthPurpose) -> Result<SessionHash, BotStoreError> {
    let session = SessionHash::of_token(&Sha256::digest(agent).into());
    let token = ReauthTokenHash::of(&TOKEN, purpose);
    testkit::bot::signed(pool, agent, session.as_bytes(), token.as_bytes(), NOW).await?;
    Ok(session)
}

const KB: &str = "0190a8f0-0000-7000-8000-00000000000a";
const ADMIN: &str = "0190a8f0-0000-7000-8000-00000000000c";
const R1: &str = "0193b5f0-0000-7000-8000-0000000000a1";
const NOW: i64 = 1_796_205_600_000_000;

fn fr() -> R<Locale> {
    Ok(Locale::parse("fr")?)
}

fn now() -> R<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW)?)
}

fn op(n: u32) -> R<BotOpId> {
    Ok(BotOpId::parse(&format!("0193b5f0-0000-7000-8000-{n:012}"))?)
}

fn editor() -> R<CanEditBot> {
    Ok(can_edit_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::KbEditor)?)?)
}

fn publisher() -> R<CanPublishBot> {
    Ok(can_publish_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::KbEditor)?)?)
}

fn allowed() -> R<AllowedLinks> {
    Ok(AllowedLinks::parse(&["aide.example.org/compte"])?)
}

fn note(text: &str) -> R<Message> {
    Ok(Message::parse(text)?)
}

fn plan() -> R<GraphDraft> {
    testkit::bot::small(R1)
}

/// Un graphe prêt qui cite ces réponses, dans ces langues : deux étages de boutons « Sujet » (au plus 72 réponses), un
/// sujet « équipe » en plus à l'accueil. Textes d'une langue : « Choix » par bloc Boutons, « Sujet » par bouton.
fn answers(langs: &[Locale], ids: &[String]) -> R<GraphDraft> {
    let tap = |n: usize| {
        Ok::<_, Box<dyn std::error::Error>>(Button {
            label: testkit::bot::label(langs, "Sujet")?,
            next: Some(BlockId::new(u32::try_from(n)?)?),
        })
    };
    let ask = |buttons| {
        Ok::<_, Box<dyn std::error::Error>>(BlockKind::Buttons {
            text: testkit::bot::message(langs, "Choix")?,
            buttons,
        })
    };
    // Bloc 1 : Début ; 2 : accueil ; 3 : équipe ; puis les groupes ; puis les réponses. Chaque groupe finit par l'équipe.
    let groups: Vec<_> = ids.chunks(limits::BOT_BUTTONS_MAX - 1).collect();
    let mut home = (0..groups.len()).map(|g| tap(4 + g)).collect::<R<Vec<_>>>()?;
    if home.len() < limits::BOT_BUTTONS_MAX {
        home.push(tap(3)?);
    }
    let mut kinds = vec![BlockKind::Start { next: Some(BlockId::new(2)?) }, ask(home)?, BlockKind::Team];
    let mut next = 4 + groups.len();
    for group in &groups {
        let mut buttons = (next..next + group.len()).map(tap).collect::<R<Vec<_>>>()?;
        buttons.push(tap(3)?);
        next += group.len();
        kinds.push(ask(buttons)?);
    }
    for id in ids {
        kinds.push(BlockKind::Answer(ResponseId::parse(id)?));
    }
    testkit::bot::single_flow(kinds)
}

/// Comptes, changements en attente, réponse citée : prêt pour la première version.
async fn prepare(pool: &PgPool) -> R {
    for (id, role) in [(KB, "agent"), (ADMIN, "admin")] {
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
    let mut conn = pool.acquire().await?;
    bot::start(&mut conn, &editor()?, op(1)?, &plan()?, now()?).await?;
    sqlx::query(
        "INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at)
         VALUES ($1::uuid, 'Connexion', 'public', $2::uuid, now(), now())",
    )
    .bind(R1)
    .bind(KB)
    .execute(pool)
    .await?;
    revise(pool, 1, "Voir [l'aide](lien:1).").await
}

/// Comme `prepare`, puis la première version (commande du serveur) : les mises en ligne la suivent.
async fn setup(pool: &PgPool) -> R {
    prepare(pool).await?;
    assert_eq!(first(pool).await, Ok(1));
    Ok(())
}

/// Première version du contenu relu à l'instant (sans relecture prête, une empreinte quelconque).
async fn first(pool: &PgPool) -> Result<u64, BotStoreError> {
    let seen = review(pool).await.map_err(|_| BotStoreError::Corrupt)?.digest;
    let seen = seen.unwrap_or(ContentDigest::parse_hex(&"00".repeat(32))?);
    let mut conn = pool.acquire().await.map_err(BotStoreError::from)?;
    let (fr, allowed) = (fr().map_err(|_| BotStoreError::Corrupt)?, allowed().map_err(|_| BotStoreError::Corrupt)?);
    bot_review::first_version(&mut conn, &[fr], &seen, &allowed, now().map_err(|_| BotStoreError::Corrupt)?).await
}

async fn revise(pool: &PgPool, revision: i32, body: &str) -> R {
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, author_id, created_at)
         VALUES ($1::uuid, 'fr', $2, $3, '[{\"host\":\"aide.example.org\",\"path\":\"/compte\"}]', $4::uuid, now())",
    )
    .bind(R1)
    .bind(revision)
    .bind(body)
    .bind(KB)
    .execute(pool)
    .await?;
    Ok(())
}

async fn count(pool: &PgPool, sql: &'static str) -> R<i64> {
    Ok(sqlx::query_scalar(sql).fetch_one(pool).await?)
}

async fn review(pool: &PgPool) -> R<Review> {
    let mut conn = pool.acquire().await?;
    Ok(bot_review::review(&mut conn, &[fr()?], &allowed()?).await?)
}

/// Sans deuxième personne : ces tests portent sur le reste (voir `bot_approval.rs`).
fn rules(allowed: &AllowedLinks) -> Rules<'_> {
    Rules { allowed, second: SecondPersonPolicy::Never }
}

/// Empreinte relue ; quelconque quand la relecture n'est pas prête.
fn content_of(seen: &Review) -> Result<ContentDigest, BotStoreError> {
    Ok(seen.digest.unwrap_or(ContentDigest::parse_hex(&"00".repeat(32))?))
}

async fn publish(pool: &PgPool, n: u32, seen: &Review) -> Result<u64, BotStoreError> {
    let mut conn = pool.acquire().await.map_err(BotStoreError::from)?;
    let ask = bot_review::Publish {
        op: op(n).map_err(|_| BotStoreError::Corrupt)?,
        served: vec![fr().map_err(|_| BotStoreError::Corrupt)?],
        seen: seen.clone(),
        note: note("Première mise en ligne.").map_err(|_| BotStoreError::Corrupt)?,
    };
    let session = sign(pool, KB, ReauthPurpose::BotPublish(content_of(seen)?)).await?;
    bot_review::publish(
        &mut conn,
        &publisher().map_err(|_| BotStoreError::Corrupt)?,
        BotKey { session: &session, token: &TOKEN },
        ask,
        rules(&allowed().map_err(|_| BotStoreError::Corrupt)?),
        now().map_err(|_| BotStoreError::Corrupt)?,
    )
    .await
}

#[tokio::test]
async fn ac_p5_t3_publish_atomic_with_audit() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let seen = review(&pool).await?;
    // Tout ou rien : un échec au déplacement du pointeur n'écrit ni version, ni audit, ni alerte.
    sqlx::query("CREATE FUNCTION fail() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'échec'; END $$")
        .execute(&pool)
        .await?;
    // Puis un échec à l'écriture de l'audit, en dernier : rien non plus.
    for (create, drop) in [
        (
            "CREATE TRIGGER fail BEFORE UPDATE ON bot_live FOR EACH ROW EXECUTE FUNCTION fail()",
            "DROP TRIGGER fail ON bot_live",
        ),
        (
            "CREATE TRIGGER fail BEFORE INSERT ON audit.audit_log FOR EACH ROW EXECUTE FUNCTION fail()",
            "DROP TRIGGER fail ON audit.audit_log",
        ),
    ] {
        sqlx::query(create).execute(&pool).await?;
        assert_eq!(publish(&pool, 2, &seen).await, Err(BotStoreError::Database { code: Some("P0001".to_owned()) }));
        assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions").await?, 1);
        assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action LIKE 'bot.%'").await?, 1);
        assert_eq!(count(&pool, "SELECT count(*) FROM outbox").await?, 1);
        sqlx::query(drop).execute(&pool).await?;
    }
    // Réussite : version 2 avec copie des textes, pointeur déplacé, bot toujours arrêté (X36), gestes vidés.
    assert_eq!(publish(&pool, 2, &seen).await?, 2);
    let (origin, digest, author, texts): (String, Vec<u8>, String, String) =
        sqlx::query_as("SELECT origin, content_digest, author_id::text, texts FROM bot_versions WHERE number = 2")
            .fetch_one(&pool)
            .await?;
    assert_eq!((origin.as_str(), author.as_str()), ("publish", KB));
    assert_eq!(Some(digest.as_slice()), seen.digest.as_ref().map(|d| d.as_bytes().as_slice()));
    assert!(texts.contains("Voir [l'aide](https://aide.example.org/compte)."));
    // Empreinte de l'enregistrement : numéro, origine, empreinte du contenu, puis la note.
    let record: Vec<u8> =
        sqlx::query_scalar("SELECT record_digest FROM bot_versions WHERE number = 2").fetch_one(&pool).await?;
    let mut hash = Sha256::new();
    hash.update(b"waqf-bot-version/1\n2\npublish\n");
    hash.update(&digest);
    hash.update("Première mise en ligne.".as_bytes());
    assert_eq!(record, hash.finalize().to_vec());
    let mut conn = pool.acquire().await?;
    assert_eq!(bot::live(&mut conn).await?, Live::Stopped { version: Some(2) });
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_draft_ops").await?, 0);
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_draft WHERE base_version = 2").await?, 1);
    // Audit sans texte : numéro et empreintes (contenu, enregistrement) ; alerte pour chaque administrateur, sans texte du bot.
    let details: String =
        sqlx::query_scalar("SELECT details::text FROM audit.audit_log WHERE action = 'bot.version.published'")
            .fetch_one(&pool)
            .await?;
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let expected = format!(r#"{{"record": "{}", "content": "{}", "version": 2}}"#, hex(&record), hex(&digest));
    assert_eq!(details, expected);
    let alerts: Vec<String> = sqlx::query_scalar(
        "SELECT payload->>'agent_id' FROM outbox WHERE kind = 'notify_agent' AND payload->>'version' = '2'",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(alerts, [ADMIN]);
    Ok(())
}

#[tokio::test]
async fn ac_p5_t3_library_edit_after_review_refuses_publish() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let seen = review(&pool).await?;
    revise(&pool, 2, "Lisez [l'aide](lien:1).").await?;
    assert_eq!(publish(&pool, 2, &seen).await, Err(BotStoreError::Changed));
    // Relu de nouveau, le contenu passe.
    assert_eq!(publish(&pool, 3, &review(&pool).await?).await, Ok(2));
    Ok(())
}

#[tokio::test]
async fn ac_p5_t3_publish_revalidates() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let seen = review(&pool).await?;
    sqlx::query("UPDATE responses SET archived_at = now() WHERE id = $1::uuid").bind(R1).execute(&pool).await?;
    assert_eq!(publish(&pool, 2, &seen).await, Err(BotStoreError::NotReady));
    // Trop de langues servies : refusé avant toute lecture ; à la limite, la relecture refaite décide.
    let codes: Vec<String> =
        (b'a'..=b'z').flat_map(|c| [format!("{}x", c as char), format!("{}y", c as char)]).collect();
    let mut served = codes.iter().map(|c| Locale::parse(c)).collect::<Result<Vec<_>, _>>()?;
    served.truncate(limits::BOT_LANGUAGES_MAX + 1);
    let mut conn = pool.acquire().await?;
    for (n, expected) in [(3, BotStoreError::TooLarge), (4, BotStoreError::NotReady)] {
        let ask = bot_review::Publish { op: op(n)?, served: served.clone(), seen: seen.clone(), note: note("Essai.")? };
        let session = sign(&pool, KB, ReauthPurpose::BotPublish(content_of(&seen)?)).await?;
        let key = BotKey { session: &session, token: &TOKEN };
        assert_eq!(
            bot_review::publish(&mut conn, &publisher()?, key, ask, rules(&allowed()?), now()?).await,
            Err(expected)
        );
        served.pop();
    }
    let versions: i64 = sqlx::query_scalar("SELECT count(*) FROM bot_versions").fetch_one(&pool).await?;
    assert_eq!(versions, 1);
    Ok(())
}

#[tokio::test]
async fn ac_p5_t3_concurrent_publish_one_wins() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let seen = review(&pool).await?;
    // Le pointeur est tenu ailleurs : les deux mises en ligne attendent ensemble, puis passent l'une après l'autre.
    let mut hold = pool.begin().await?;
    sqlx::query("SELECT id FROM bot_live WHERE id = 1 FOR UPDATE").execute(&mut *hold).await?;
    let (p1, p2, s1, s2) = (pool.clone(), pool.clone(), seen.clone(), seen.clone());
    let a = tokio::spawn(async move { publish(&p1, 2, &s1).await });
    let b = tokio::spawn(async move { publish(&p2, 3, &s2).await });
    testkit::db::wait_for_locks(&pool, 2).await?;
    hold.commit().await?;
    let mut outcomes = [a.await?, b.await?];
    outcomes.sort_by_key(Result::is_err);
    assert_eq!(outcomes, [Ok(2), Err(BotStoreError::Conflict)]);
    Ok(())
}

/// Double clic : la même opération envoyée deux fois en même temps donne une seule version, et les deux reçoivent son
/// numéro.
#[tokio::test]
async fn ac_p5_t3_publish_double_click_same_version() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let seen = review(&pool).await?;
    let mut hold = pool.begin().await?;
    sqlx::query("SELECT id FROM bot_live WHERE id = 1 FOR UPDATE").execute(&mut *hold).await?;
    let (p1, p2, s1, s2) = (pool.clone(), pool.clone(), seen.clone(), seen.clone());
    let a = tokio::spawn(async move { publish(&p1, 2, &s1).await });
    let b = tokio::spawn(async move { publish(&p2, 2, &s2).await });
    testkit::db::wait_for_locks(&pool, 2).await?;
    hold.commit().await?;
    assert_eq!([a.await?, b.await?], [Ok(2), Ok(2)]);
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions").await?, 2);
    Ok(())
}

#[tokio::test]
async fn ac_p5_t3_publish_replayed_once() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let seen = review(&pool).await?;
    assert_eq!(publish(&pool, 2, &seen).await, Ok(2));
    assert_eq!(publish(&pool, 2, &seen).await, Ok(2));
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions").await?, 2);
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action LIKE 'bot.%'").await?, 2);
    assert_eq!(count(&pool, "SELECT count(*) FROM outbox").await?, 2);
    // Le même identifiant pour une autre relecture n'est pas un rejeu.
    revise(&pool, 2, "Lisez [l'aide](lien:1).").await?;
    assert_eq!(publish(&pool, 2, &review(&pool).await?).await, Err(BotStoreError::Conflict));
    Ok(())
}

#[tokio::test]
async fn ac_p5_t3_publish_conflicts_with_pending_gesture() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let seen = review(&pool).await?;
    // Un geste en cours sur les changements en attente : la mise en ligne l'attend, puis refuse, sans rien écrire.
    let mut gesture = pool.begin().await?;
    sqlx::query("UPDATE bot_draft SET revision = revision + 1").execute(&mut *gesture).await?;
    let (p, s) = (pool.clone(), seen.clone());
    let publishing = tokio::spawn(async move { publish(&p, 2, &s).await });
    testkit::db::wait_for_locks(&pool, 1).await?;
    gesture.commit().await?;
    assert_eq!(publishing.await?, Err(BotStoreError::Conflict));
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions").await?, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.version.published'").await?, 0);
    Ok(())
}

#[tokio::test]
async fn ac_p5_t3_publish_quota_per_account() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    // Mises en ligne déjà faites par ce compte : la plus ancienne juste au-delà des 24 heures écoulées.
    let max = i64::try_from(limits::BOT_PUBLISH_PER_DAY_MAX)?;
    sqlx::query(
        "INSERT INTO bot_versions (number, origin, languages, plan, texts, content_digest, record_digest, author_id, created_at)
         SELECT n, 'publish', '{fr}'::text[], '{}', '{}', sha256('a'), sha256('b'), $1::uuid,
                to_timestamp($2::bigint / 1000000.0) - CASE WHEN n = 2 THEN interval '24 hours 1 second' ELSE interval '1 hour' END
         FROM generate_series(2, $3 + 1) AS n
         UNION ALL
         SELECT $3 + 2, 'rollback', '{fr}', '{}', '{}', sha256('a'), sha256('b'), $1::uuid, to_timestamp($2::bigint / 1000000.0)",
    )
    .bind(KB)
    .bind(NOW)
    .bind(max)
    .execute(&pool)
    .await?;
    // Le retour à une version d'avant ne compte pas dans le quota.
    assert_eq!(publish(&pool, 2, &review(&pool).await?).await, Ok(u64::try_from(max)? + 3));
    assert_eq!(publish(&pool, 3, &review(&pool).await?).await, Err(BotStoreError::Quota));
    Ok(())
}

#[tokio::test]
async fn ac_p5_t3_publish_while_stopped_stays_stopped() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    assert_eq!(publish(&pool, 2, &review(&pool).await?).await, Ok(2));
    assert_eq!(bot::live(&mut conn).await?, Live::Stopped { version: Some(2) });
    // En marche, la mise en ligne déplace le pointeur sans arrêter ; arrêté, elle ne relance pas.
    sqlx::query("UPDATE bot_live SET state = 'running'").execute(&pool).await?;
    assert_eq!(publish(&pool, 3, &review(&pool).await?).await, Ok(3));
    assert_eq!(bot::live(&mut conn).await?, Live::Running { version: 3 });
    sqlx::query("UPDATE bot_live SET state = 'stopped'").execute(&pool).await?;
    assert_eq!(publish(&pool, 4, &review(&pool).await?).await, Ok(4));
    assert_eq!(bot::live(&mut conn).await?, Live::Stopped { version: Some(4) });
    Ok(())
}

/// Première mise en service (BOT §6) : la commande du serveur crée la version 1, sans auteur, à partir des changements en
/// attente prêts ; le bot reste arrêté ; l'audit la signe « système ». Une seconde exécution est refusée.
#[tokio::test]
async fn ac_p5_t3_first_version_by_server_command() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    prepare(&pool).await?;
    // Sans première version, aucune mise en ligne.
    assert_eq!(publish(&pool, 2, &review(&pool).await?).await, Err(BotStoreError::NoVersion));
    let seen = review(&pool).await?;
    // Une empreinte autre que celle du contenu relu : refusée, rien n'est écrit.
    let mut conn = pool.acquire().await?;
    let stale = ContentDigest::parse_hex(&"00".repeat(32))?;
    assert_eq!(
        bot_review::first_version(&mut conn, &[fr()?], &stale, &allowed()?, now()?).await,
        Err(BotStoreError::Changed)
    );
    conn.close().await?;
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions").await?, 0);
    assert_eq!(first(&pool).await, Ok(1));
    let (origin, author, op, digest): (String, Option<String>, Option<String>, Vec<u8>) = sqlx::query_as(
        "SELECT origin, author_id::text, op_id::text, content_digest FROM bot_versions WHERE number = 1",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((origin.as_str(), author, op), ("first", None, None));
    assert_eq!(Some(digest.as_slice()), seen.digest.as_ref().map(|d| d.as_bytes().as_slice()));
    assert_eq!(seen.digest.map(|d| d.to_hex()), Some(data_encoding::HEXLOWER.encode(&digest)));
    let mut conn = pool.acquire().await?;
    assert_eq!(bot::live(&mut conn).await?, Live::Stopped { version: Some(1) });
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_draft_ops").await?, 0);
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_draft WHERE base_version = 1").await?, 1);
    let actor: String =
        sqlx::query_scalar("SELECT actor_kind::text FROM audit.audit_log WHERE action = 'bot.version.first'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(actor, "system");
    assert_eq!(first(&pool).await, Err(BotStoreError::HasVersion));
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions").await?, 1);
    Ok(())
}

/// La première version suit les mêmes règles qu'une mise en ligne : rien n'est écrit si le bot n'est pas prêt.
#[tokio::test]
async fn ac_p5_t3_first_version_needs_ready() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    prepare(&pool).await?;
    // Trop de langues servies : refusé avant toute lecture ; à la limite, la relecture décide (langues sans texte).
    let codes: Vec<String> =
        (b'a'..=b'z').flat_map(|c| [format!("{}x", c as char), format!("{}y", c as char)]).collect();
    let mut served = codes.iter().map(|c| Locale::parse(c)).collect::<Result<Vec<_>, _>>()?;
    served.truncate(limits::BOT_LANGUAGES_MAX + 1);
    // Une connexion par essai : une transaction abandonnée par une erreur garde ses verrous jusqu'au retour au pool.
    for expected in [BotStoreError::TooLarge, BotStoreError::NotReady] {
        let mut conn = pool.acquire().await?;
        let any = ContentDigest::parse_hex(&"00".repeat(32))?;
        assert_eq!(bot_review::first_version(&mut conn, &served, &any, &allowed()?, now()?).await, Err(expected));
        conn.close().await?;
        served.pop();
    }
    sqlx::query("UPDATE responses SET archived_at = now()").execute(&pool).await?;
    assert_eq!(first(&pool).await, Err(BotStoreError::NotReady));
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions").await?, 0);
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action LIKE 'bot.%'").await?, 0);
    Ok(())
}

/// Seule la version 1 a l'origine « première » : l'application ne peut pas en créer une autre sans auteur.
#[tokio::test]
async fn ac_p5_t3_first_origin_only_number_one() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    prepare(&pool).await?;
    for (number, origin, author) in [(2, "first", None), (1, "publish", Some(KB))] {
        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL ROLE app_rw").execute(&mut *tx).await?;
        let refused = sqlx::query(
            "INSERT INTO bot_versions (number, origin, languages, plan, texts, content_digest, record_digest, author_id, created_at)
             VALUES ($1, $2, '{fr}', '{}', '{}', sha256('a'), sha256('b'), $3::uuid, now())",
        )
        .bind(number)
        .bind(origin)
        .bind(author)
        .execute(&mut *tx)
        .await;
        let code = refused.err().and_then(|e| e.as_database_error().and_then(|d| d.code()).map(|c| c.into_owned()));
        assert_eq!(code.as_deref(), Some("23514"), "{number} {origin}");
    }
    Ok(())
}

/// Contrôle au chargement (X38), avec le lecteur du journal d'audit (rôle `app_ro` en service).
async fn load(pool: &PgPool, allowed: &AllowedLinks) -> Result<Loaded, BotStoreError> {
    let mut conn = pool.acquire().await.map_err(BotStoreError::from)?;
    let mut reader = pool.acquire().await.map_err(BotStoreError::from)?;
    bot_live::check_on_load(&mut conn, Some(&mut reader), allowed, now().map_err(|_| BotStoreError::Corrupt)?).await
}

async fn refusal(pool: &PgPool) -> R<(Option<String>, serde_json::Value, Vec<String>)> {
    let reason: Option<String> = sqlx::query_scalar("SELECT stop_reason FROM bot_live").fetch_one(pool).await?;
    let details: serde_json::Value = sqlx::query_scalar(
        "SELECT details FROM audit.audit_log WHERE action = 'bot.load.refused' AND actor_kind = 'system'",
    )
    .fetch_one(pool)
    .await?;
    let alerts: Vec<String> =
        sqlx::query_scalar("SELECT payload->>'agent_id' FROM outbox WHERE payload->>'template' = 'bot_load_refused'")
            .fetch_all(pool)
            .await?;
    Ok((reason, details, alerts))
}

/// Version intacte : rien ne change, rien n'est écrit. Sans version : rien à contrôler.
#[tokio::test]
async fn ac_p5_t3_load_accepts_untouched_version() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    prepare(&pool).await?;
    assert_eq!(load(&pool, &allowed()?).await, Ok(Loaded::NoVersion));
    assert_eq!(first(&pool).await, Ok(1));
    assert_eq!(publish(&pool, 2, &review(&pool).await?).await, Ok(2));
    sqlx::query("UPDATE bot_live SET state = 'running'").execute(&pool).await?;
    assert_eq!(load(&pool, &allowed()?).await, Ok(Loaded::Fine { version: 2 }));
    assert_eq!(bot::live(&mut *pool.acquire().await?).await?, Live::Running { version: 2 });
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.load.refused'").await?, 0);
    Ok(())
}

/// P5-T4b : ce que le public reçoit est la version en marche, intacte et au journal ; arrêtée, réécrite ou base restaurée : rien.
#[tokio::test]
async fn ac_p5_t4_only_a_sound_running_version_is_served() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let served = async || {
        let (mut conn, mut reader) = (pool.acquire().await?, pool.acquire().await?);
        R::Ok(bot_live::load_running(&mut conn, &mut reader, &allowed()?, now()?).await?)
    };
    bot_live::check_instance(&mut *pool.acquire().await?, now()?).await?;
    assert!(served().await?.is_none(), "arrêté");
    sqlx::query("UPDATE bot_live SET state = 'running'").execute(&pool).await?;
    let found = served().await?.ok_or("rien de servi")?;
    assert_eq!(found.languages, [fr()?]);
    assert_eq!(found.exchange.draft().graph().flows().len(), 1);
    assert_eq!(bot_live::pointer(&mut *pool.acquire().await?).await?, Some(found.pointer));
    sqlx::query("UPDATE bot_live SET instance = '1/1/1'").execute(&pool).await?;
    assert!(served().await?.is_none(), "base restaurée");
    bot_live::check_instance(&mut *pool.acquire().await?, now()?).await?;
    sqlx::query("UPDATE bot_live SET state = 'running', stop_reason = NULL").execute(&pool).await?;
    sqlx::query("UPDATE bot_versions SET texts = replace(texts, 'Voir', 'Fuir')").execute(&pool).await?;
    assert!(served().await?.is_none(), "réécrite");
    assert_eq!(bot::live(&mut *pool.acquire().await?).await?, Live::Stopped { version: Some(1) });
    Ok(())
}

/// Une version réécrite en base arrête le bot avec une alerte, même si ses empreintes ont été recalculées : le journal
/// d'audit garde celles de la mise en ligne. Rien n'est retiré en silence.
#[tokio::test]
async fn ac_p5_t3_tampered_version_stops_bot() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    sqlx::query("UPDATE bot_live SET state = 'running'").execute(&pool).await?;
    sqlx::query("UPDATE bot_versions SET texts = replace(texts, 'Voir', 'Fuir')").execute(&pool).await?;
    assert_eq!(load(&pool, &allowed()?).await, Ok(Loaded::Refused { version: 1, cause: LoadCause::Tampered }));
    assert_eq!(bot::live(&mut *pool.acquire().await?).await?, Live::Stopped { version: Some(1) });
    let (reason, details, alerts) = refusal(&pool).await?;
    assert_eq!(reason.as_deref(), Some("broken"));
    assert_eq!(details, serde_json::json!({"version": 1, "cause": "tampered"}));
    assert_eq!(alerts, [ADMIN]);
    // Empreintes recalculées pour le texte réécrit : seule la comparaison avec le journal le voit.
    sqlx::query(
        "UPDATE bot_versions SET content_digest = sha256(convert_to('waqf-bot-content/format-3' || chr(10) || 'fr,' || chr(10) || texts, 'UTF8')),
                                 record_digest = sha256('x')",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "UPDATE bot_versions SET record_digest = sha256(convert_to('waqf-bot-version/1' || chr(10) || '1' || chr(10) || 'first' || chr(10), 'UTF8') || content_digest)",
    )
    .execute(&pool)
    .await?;
    let mut conn = pool.acquire().await?;
    let alone = bot_live::check_on_load(&mut conn, None, &allowed()?, now()?).await;
    assert_eq!(alone, Ok(Loaded::Fine { version: 1 }), "empreintes cohérentes entre elles, sans le journal");
    drop(conn);
    assert_eq!(load(&pool, &allowed()?).await, Ok(Loaded::Refused { version: 1, cause: LoadCause::Tampered }));
    // Une seule empreinte fausse suffit, même sans le journal : ici celle de l'enregistrement (la note réécrite).
    sqlx::query("UPDATE bot_versions SET note = 'autre'").execute(&pool).await?;
    let mut conn = pool.acquire().await?;
    let alone = bot_live::check_on_load(&mut conn, None, &allowed()?, now()?).await;
    assert_eq!(alone, Ok(Loaded::Refused { version: 1, cause: LoadCause::Tampered }));
    Ok(())
}

/// P5-T5a : la version que l'équipe consulte, en marche ou arrêtée ; réécrite, elle est refusée, et consulter n'arrête pas le bot.
#[tokio::test]
async fn ac_p5_t5_online_version_is_checked_never_stopped() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let sees = can_see_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::Viewer)?)?;
    let online = async || {
        let (mut conn, mut reader) = (pool.acquire().await?, pool.acquire().await?);
        R::Ok(bot_live::online(&mut conn, Some(&mut reader), &sees, &allowed()?).await?)
    };
    prepare(&pool).await?;
    assert!(matches!(online().await?, Online::NoVersion));
    first(&pool).await?;
    assert!(matches!(online().await?, Online::Version { running: false, .. }));
    sqlx::query("UPDATE bot_live SET state = 'running'").execute(&pool).await?;
    let Online::Version { running: true, exchange } = online().await? else { return Err("en marche".into()) };
    assert_eq!(exchange.draft().graph().flows().len(), 1);
    sqlx::query("UPDATE bot_versions SET texts = replace(texts, 'Voir', 'Fuir')").execute(&pool).await?;
    assert!(matches!(online().await?, Online::Refused));
    assert_eq!(bot::live(&mut *pool.acquire().await?).await?, Live::Running { version: 1 });
    Ok(())
}

/// Un site retiré de la liste du jour arrête le bot avec une alerte.
#[tokio::test]
async fn ac_p5_t3_delisted_host_stops_bot() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    sqlx::query("UPDATE bot_live SET state = 'running'").execute(&pool).await?;
    let today = AllowedLinks::parse(&["autre.example.org/aide"])?;
    assert_eq!(load(&pool, &today).await, Ok(Loaded::Refused { version: 1, cause: LoadCause::LinkRefused }));
    assert_eq!(bot::live(&mut *pool.acquire().await?).await?, Live::Stopped { version: Some(1) });
    let (_, details, alerts) = refusal(&pool).await?;
    assert_eq!(details, serde_json::json!({"version": 1, "cause": "link_refused"}));
    assert_eq!(alerts, [ADMIN]);
    Ok(())
}

/// Le journal doit porter exactement une mise en ligne de la version, du même auteur ; sinon la version est refusée. Un
/// bot déjà arrêté le reste tel quel (motif et auteur de l'arrêt gardés), sans nouvelle alerte.
#[tokio::test]
async fn ac_p5_t3_load_checks_audit_author_and_count() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    assert_eq!(publish(&pool, 2, &review(&pool).await?).await, Ok(2));
    sqlx::query("UPDATE bot_live SET stop_reason = 'wrong_answer', changed_by = $1::uuid")
        .bind(ADMIN)
        .execute(&pool)
        .await?;
    // Auteur réécrit : les empreintes ne le couvrent pas, l'audit si.
    sqlx::query("UPDATE bot_versions SET author_id = $1::uuid WHERE number = 2").bind(ADMIN).execute(&pool).await?;
    assert_eq!(load(&pool, &allowed()?).await, Ok(Loaded::Refused { version: 2, cause: LoadCause::Tampered }));
    let (reason, by): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT stop_reason, changed_by::text FROM bot_live").fetch_one(&pool).await?;
    assert_eq!((reason.as_deref(), by.as_deref()), (Some("wrong_answer"), Some(ADMIN)));
    assert_eq!(count(&pool, "SELECT count(*) FROM outbox WHERE payload->>'template' = 'bot_load_refused'").await?, 0);
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.load.refused'").await?, 1);
    // Auteur rétabli, mais une seconde mise en ligne de la même version au journal : ambigu, refusé.
    sqlx::query("UPDATE bot_versions SET author_id = $1::uuid WHERE number = 2").bind(KB).execute(&pool).await?;
    assert_eq!(load(&pool, &allowed()?).await, Ok(Loaded::Fine { version: 2 }));
    sqlx::query(
        "SELECT audit.audit_append('agent', $1::uuid, 'bot.version.published', NULL, NULL,
                (SELECT details FROM audit.audit_log WHERE action = 'bot.version.published'))",
    )
    .bind(KB)
    .execute(&pool)
    .await?;
    assert_eq!(load(&pool, &allowed()?).await, Ok(Loaded::Refused { version: 2, cause: LoadCause::Tampered }));
    Ok(())
}

/// Le pointeur bouge pendant le contrôle (mise en ligne d'une autre version) : la version nouvellement désignée n'est
/// ni arrêtée ni accusée pour la précédente ; elle est contrôlée à son tour (audit du 22 déc. 2026, B12 : le contrôle était
/// abandonné, avec un simple avertissement au démarrage). Rien n'est écrit.
#[tokio::test]
async fn ac_p5_t3_load_ignores_moved_pointer() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    assert_eq!(publish(&pool, 2, &review(&pool).await?).await, Ok(2));
    sqlx::query("UPDATE bot_versions SET note = 'autre' WHERE number = 1").execute(&pool).await?;
    for (state, after) in [("running", Live::Running { version: 2 }), ("stopped", Live::Stopped { version: Some(2) })] {
        sqlx::query("UPDATE bot_live SET version = 1, state = $1").bind(state).execute(&pool).await?;
        let mut hold = pool.begin().await?;
        sqlx::query("SELECT id FROM bot_live WHERE id = 1 FOR UPDATE").execute(&mut *hold).await?;
        let p = pool.clone();
        let checking = tokio::spawn(async move { load(&p, &allowed().map_err(|_| BotStoreError::Corrupt)?).await });
        testkit::db::wait_for_locks(&pool, 1).await?;
        sqlx::query("UPDATE bot_live SET version = 2").execute(&mut *hold).await?;
        hold.commit().await?;
        assert_eq!(checking.await?, Ok(Loaded::Fine { version: 2 }), "{state}");
        assert_eq!(bot::live(&mut *pool.acquire().await?).await?, after);
    }
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.load.refused'").await?, 0);
    Ok(())
}

/// Relance par l'administrateur, avec le journal d'audit et la liste de liens du jour.
async fn resume(pool: &PgPool, allowed: &AllowedLinks) -> Result<Live, BotStoreError> {
    resume_with(pool, allowed, true).await
}

async fn resume_with(pool: &PgPool, allowed: &AllowedLinks, audit: bool) -> Result<Live, BotStoreError> {
    let principal = testkit::active_principal(AgentId::parse(ADMIN).map_err(|_| BotStoreError::Corrupt)?, Role::Admin)
        .map_err(|_| BotStoreError::Corrupt)?;
    let admin = can_resume_bot(&principal).map_err(|_| BotStoreError::Corrupt)?;
    let mut conn = pool.acquire().await.map_err(BotStoreError::from)?;
    let mut reader = pool.acquire().await.map_err(BotStoreError::from)?;
    let now = now().map_err(|_| BotStoreError::Corrupt)?;
    let reader = if audit { Some(&mut *reader) } else { None };
    let content: Vec<u8> =
        sqlx::query_scalar("SELECT v.content_digest FROM bot_live l JOIN bot_versions v ON v.number = l.version")
            .fetch_one(pool)
            .await?;
    let content = ContentDigest::parse_hex(&data_encoding::HEXLOWER.encode(&content))?;
    let session = sign(pool, ADMIN, ReauthPurpose::BotResume(content)).await?;
    let seen: i64 =
        sqlx::query_scalar("SELECT coalesce((extract(epoch FROM changed_at) * 1000000)::bigint, 0) FROM bot_live")
            .fetch_one(pool)
            .await?;
    let key = BotKey { session: &session, token: &TOKEN };
    bot_live::resume(&mut conn, reader, &admin, (key, seen), Rules { allowed, second: SecondPersonPolicy::Risky }, now)
        .await
}

/// Une version écrite au format 2 garde l'empreinte de son format et se relit ; l'étiquette de l'autre format est refusée.
#[tokio::test]
async fn ac_p5_t15_version_of_format_2_still_verifies() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    sqlx::query("UPDATE bot_live SET state = 'running'").execute(&pool).await?;
    sqlx::query("UPDATE bot_versions SET texts = replace(texts, '\"format\": 3', '\"format\": 2')")
        .execute(&pool)
        .await?;
    let fine = Ok(Loaded::Fine { version: 1 });
    let tampered = Ok(Loaded::Refused { version: 1, cause: LoadCause::Tampered });
    for (label, expected) in [("2", fine), ("3", tampered)] {
        sqlx::query(
            "UPDATE bot_versions SET content_digest = sha256(convert_to('waqf-bot-content/format-' || $1 || chr(10) || 'fr,' || chr(10) || texts, 'UTF8'))",
        )
        .bind(label)
        .execute(&pool)
        .await?;
        sqlx::query(
            "UPDATE bot_versions SET record_digest = sha256(convert_to('waqf-bot-version/1' || chr(10) || '1' || chr(10) || 'first' || chr(10), 'UTF8') || content_digest)",
        )
        .execute(&pool)
        .await?;
        let mut conn = pool.acquire().await?;
        assert_eq!(bot_live::check_on_load(&mut conn, None, &allowed()?, now()?).await, expected, "format {label}");
    }
    Ok(())
}

/// La relance refait le contrôle du chargement (relecture de sécurité du 17 déc. 2026, G2) : une version dont un lien
/// est sorti de la liste, ou réécrite en base même avec des empreintes recalculées, ne se relance pas ; le refus est
/// noté à l'audit, le bot reste arrêté avec son motif.
#[tokio::test]
async fn ac_p5_t3_resume_rechecks_version() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'b@example.org', 'B', 'admin')")
        .bind("0190a8f0-0000-7000-8000-00000000000d")
        .execute(&pool)
        .await?;
    assert_eq!(resume(&pool, &allowed()?).await, Ok(Live::Running { version: 1 }));
    sqlx::query("UPDATE bot_live SET state = 'stopped', stop_reason = 'wrong_answer'").execute(&pool).await?;
    let today = AllowedLinks::parse(&["autre.example.org/aide"])?;
    assert_eq!(resume(&pool, &today).await, Err(BotStoreError::LinkRefused));
    sqlx::query(
        "UPDATE bot_versions SET texts = replace(texts, 'Voir', 'Fuir'),
                content_digest = sha256(convert_to('waqf-bot-content/format-3' || chr(10) || 'fr,' || chr(10) || replace(texts, 'Voir', 'Fuir'), 'UTF8'))",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "UPDATE bot_versions SET record_digest = sha256(convert_to('waqf-bot-version/1' || chr(10) || '1' || chr(10) || 'first' || chr(10), 'UTF8') || content_digest)",
    )
    .execute(&pool)
    .await?;
    assert_eq!(resume(&pool, &allowed()?).await, Err(BotStoreError::Corrupt));
    let state: (String, Option<String>) =
        sqlx::query_as("SELECT state, stop_reason FROM bot_live").fetch_one(&pool).await?;
    assert_eq!(state, ("stopped".to_owned(), Some("wrong_answer".to_owned())));
    let refused: Vec<(Option<String>, serde_json::Value)> = sqlx::query_as(
        "SELECT actor_id::text, details FROM audit.audit_log WHERE action = 'bot.resume.refused' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    let line = |cause: &str| (Some(ADMIN.to_owned()), serde_json::json!({"version": 1, "cause": cause}));
    assert_eq!(refused, [line("link_refused"), line("tampered")]);
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.resumed'").await?, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM outbox WHERE payload->>'template' = 'bot_resumed'").await?, 2);
    // Sans le journal, les empreintes recalculées suffisent : c'est bien la comparaison au journal qui a refusé.
    assert_eq!(resume_with(&pool, &allowed()?, false).await, Ok(Live::Running { version: 1 }));
    Ok(())
}

/// Attend qu'une écriture soit bloquée sur la chaîne d'audit tenue par le test (au plus 4 s), pour que son instantané
/// soit pris avant la validation de l'autre transaction : sans cela le test pourrait passer sans rien rejouer.
async fn blocked_on_audit(pool: &PgPool) -> R {
    for _ in 0..200 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await?;
        if waiting > 0 {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    Err("aucune écriture en attente de la chaîne d'audit".into())
}

/// Une ligne d'audit écrite par une autre transaction pendant la mise en ligne (relecture de sécurité du 17 déc. 2026,
/// M2) : l'instantané de la mise en ligne ne la voit pas, l'ajout à la chaîne est refusé, et la mise en ligne est
/// rejouée au lieu d'échouer. Une seule version, une seule ligne d'audit, chaîne intacte.
#[tokio::test]
async fn ac_p5_t3_publish_survives_concurrent_audit() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    prepare(&pool).await?;
    // La première version aussi : la commande du serveur attend la chaîne tenue ailleurs, puis rejoue.
    let mut other = pool.begin().await?;
    sqlx::query("SELECT audit.audit_append('system', NULL, 'test.other', NULL, NULL, '{}'::jsonb)")
        .execute(&mut *other)
        .await?;
    let release = async {
        blocked_on_audit(&pool).await?;
        Ok::<(), Box<dyn std::error::Error>>(other.commit().await?)
    };
    let (started, released) = tokio::join!(first(&pool), release);
    released?;
    assert_eq!(started, Ok(1));
    let seen = review(&pool).await?;
    let mut other = pool.begin().await?;
    sqlx::query("SELECT audit.audit_append('system', NULL, 'test.other', NULL, NULL, '{}'::jsonb)")
        .execute(&mut *other)
        .await?;
    let (p, s) = (pool.clone(), seen.clone());
    let publishing = tokio::spawn(async move { publish(&p, 2, &s).await });
    blocked_on_audit(&pool).await?;
    other.commit().await?;
    assert_eq!(publishing.await?, Ok(2));
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions").await?, 2);
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.version.published'").await?, 1);
    let broken: Option<i64> = sqlx::query_scalar("SELECT audit.verify_chain()").fetch_one(&pool).await?;
    assert_eq!(broken, None);
    Ok(())
}

/// Chaîne d'audit refusée à chaque essai : après `BOT_VERSION_WRITE_TRIES_MAX` essais, la mise en ligne rend « occupé »
/// et n'a rien écrit ; la boucle est bornée.
#[tokio::test]
async fn ac_p5_t3_publish_gives_up_after_bounded_tries() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let seen = review(&pool).await?;
    sqlx::query("CREATE SEQUENCE tries").execute(&pool).await?;
    sqlx::query("GRANT USAGE ON SEQUENCE tries TO PUBLIC").execute(&pool).await?;
    sqlx::query(
        "CREATE FUNCTION taken() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN PERFORM pg_catalog.nextval('public.tries'); RAISE EXCEPTION 'pris' USING ERRCODE = '23505'; END $$",
    )
    .execute(&pool)
    .await?;
    sqlx::query("CREATE TRIGGER taken BEFORE INSERT ON audit.audit_log FOR EACH ROW EXECUTE FUNCTION taken()")
        .execute(&pool)
        .await?;
    assert_eq!(publish(&pool, 2, &seen).await, Err(BotStoreError::Busy));
    // Une séquence ne revient pas en arrière avec la transaction : elle compte les essais.
    let tries = i64::try_from(limits::BOT_VERSION_WRITE_TRIES_MAX)?;
    assert_eq!(count(&pool, "SELECT last_value FROM tries").await?, tries);
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions").await?, 1);
    Ok(())
}

/// Relecture de sécurité du 17 déc. 2026 (G1) : un bot dont le fichier des textes dépasse `BOT_FILE_MAX_BYTES` est
/// refusé comme trop gros dès la relecture et à l'écriture d'une version. Avant, il était mis en ligne puis jugé
/// illisible au chargement (bot arrêté, retour arrière impossible). Soixante-douze réponses de 1 200 caractères en 26 langues.
#[tokio::test]
async fn ac_p5_t3_oversized_bot_refused_before_live() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    for (id, role) in [(KB, "agent"), (ADMIN, "admin")] {
        sqlx::query(
            "INSERT INTO agents (id, email, display_name, role, security_changed_at)
             VALUES ($1::uuid, $1 || '@example.org', 'A', $2::agent_role, to_timestamp(0))",
        )
        .bind(id)
        .bind(role)
        .execute(&pool)
        .await?;
    }
    let codes: Vec<String> = [
        "fr", "en", "es", "de", "it", "pt", "nl", "tr", "id", "ms", "sq", "bs", "sw", "ha", "so", "wo", "ff", "ro",
        "pl", "sv", "da", "no", "fi", "cs", "hr", "sl",
    ]
    .iter()
    .map(|c| (*c).to_owned())
    .collect();
    let served = codes.iter().map(|c| Locale::parse(c)).collect::<Result<Vec<_>, _>>()?;
    let body = "é".repeat(limits::BOT_ANSWER_MAX_CHARS);
    let mut ids = Vec::new();
    for n in 1..=72_u32 {
        let id = format!("0193b5f0-0000-7000-8000-{n:012}");
        ids.push(id.clone());
        sqlx::query(
            "INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at)
             VALUES ($1::uuid, 'Sujet', 'public', $2::uuid, now(), now())",
        )
        .bind(&id)
        .bind(KB)
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO response_revisions
               (response_id, lang, revision, body, body_links, source_fr_revision, author_id, created_at)
             SELECT $1::uuid, lang, 1, $2, '[]', CASE WHEN lang <> 'fr' THEN 1 END, $3::uuid, now()
             FROM unnest($4::text[]) AS lang",
        )
        .bind(&id)
        .bind(&body)
        .bind(KB)
        .bind(&codes)
        .execute(&pool)
        .await?;
    }
    let mut conn = pool.acquire().await?;
    bot::start(&mut conn, &editor()?, op(1)?, &answers(&served, &ids)?, now()?).await?;
    assert_eq!(bot_review::review(&mut conn, &served, &allowed()?).await.err(), Some(BotStoreError::TooLarge));
    let any = ContentDigest::parse_hex(&"00".repeat(32))?;
    assert_eq!(
        bot_review::first_version(&mut conn, &served, &any, &allowed()?, now()?).await,
        Err(BotStoreError::TooLarge)
    );
    // L'export des changements en attente le dit aussi, au lieu de les croire abîmés.
    let of = ExportOf::Pending;
    let session = sign(&pool, ADMIN, ReauthPurpose::BotExport(of)).await?;
    let admin = can_administer_bot(&testkit::active_principal(AgentId::parse(ADMIN)?, Role::Admin)?)?;
    let sent = bot_exchange::export(&mut conn, &admin, BotKey { session: &session, token: &TOKEN }, of, now()?).await;
    assert_eq!(sent, Err(BotStoreError::TooLarge));
    conn.close().await?;
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions").await?, 0);
    Ok(())
}

/// Un parcours dont la page dépasse 256 Kio dans une langue est refusé à la relecture et à la première version, alors que le
/// fichier tient sous sa limite ; à la limite exacte, il passe.
#[tokio::test]
async fn ac_p5_t4_page_over_limit_never_published() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'kb@example.org', 'A', 'agent')")
        .bind(KB)
        .execute(&pool)
        .await?;
    // 39 réponses pleines (caractères de 4 octets), quatre demies, puis une réponse qui complète.
    let (full, rid) =
        ("🕌".repeat(limits::BOT_ANSWER_MAX_CHARS), |n: u32| format!("0193b5f0-0000-7000-8000-{n:012}"));
    let graph = answers(&[fr()?], &(0..44).map(rid).collect::<Vec<_>>())?;
    let half = "🕌".repeat(limits::BOT_ANSWER_MAX_CHARS / 2);
    let body = |n: u32| match n {
        0..39 => full.as_str(),
        39..43 => half.as_str(),
        _ => "a",
    };
    let cited = |n: u32| {
        let text = ResponseText::parse(body(n), TextKind::Common, &allowed()?)?;
        let title = ResponseTitle::parse("Sujet")?;
        R::Ok(CitedResponse { id: ResponseId::parse(&rid(n))?, title, official: false, texts: vec![(fr()?, text)] })
    };
    let exchange = GraphExchange::new(graph.clone(), (0..44).map(cited).collect::<R<_>>()?)?;
    let left = 1 + limits::BOT_TABLE_MAX_BYTES - exchange.screens(FlowId::new(1)?, &fr()?)?.weight();
    let last = format!("{}{}", "🕌".repeat(left / 4), "a".repeat(left % 4));
    let revise = async |id: u32, revision: i32, body: &str| -> R {
        sqlx::query(
            "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, author_id, created_at)
             VALUES ($1::uuid, 'fr', $2, $3, '[]', $4::uuid, now())",
        )
        .bind(rid(id))
        .bind(revision)
        .bind(body)
        .bind(KB)
        .execute(&pool)
        .await?;
        Ok(())
    };
    for n in 0..44_u32 {
        sqlx::query(
            "INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at)
             VALUES ($1::uuid, 'Sujet', 'public', $2::uuid, now(), now())",
        )
        .bind(rid(n))
        .bind(KB)
        .execute(&pool)
        .await?;
        revise(n, 1, if n < 43 { body(n) } else { &last }).await?;
    }
    let mut conn = pool.acquire().await?;
    bot::start(&mut conn, &editor()?, op(1)?, &graph, now()?).await?;
    let fits = bot_review::review(&mut conn, &[fr()?], &allowed()?).await?.digest.ok_or("pas prêt")?;
    revise(43, 2, &format!("{last}a")).await?;
    assert_eq!(bot_review::review(&mut conn, &[fr()?], &allowed()?).await.err(), Some(BotStoreError::TooLarge));
    // La page de relecture le dit et montre quand même le contenu.
    let told = propose(&mut conn, &follower()?, (None, &[fr()?]), &allowed()?, now()?).await?.ok_or("brouillon")?;
    assert_eq!((told.ready, told.cited.len()), (Ready::TooLarge, 44));
    assert_eq!(
        bot_review::first_version(&mut conn, &[fr()?], &fits, &allowed()?, now()?).await,
        Err(BotStoreError::TooLarge)
    );
    revise(43, 3, &last).await?;
    assert_eq!(bot_review::first_version(&mut conn, &[fr()?], &fits, &allowed()?, now()?).await, Ok(1));
    Ok(())
}

/// Audit du 22 déc. 2026 (B11) : un arrêt du bot validé pendant une mise en ligne change la ligne du pointeur que celle-ci
/// attend. Personne n'a touché au brouillon : la mise en ligne est rejouée, au lieu d'annoncer un conflit.
#[tokio::test]
async fn ac_p5_t3_publish_survives_concurrent_stop() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    sqlx::query("UPDATE bot_live SET state = 'running'").execute(&pool).await?;
    let seen = review(&pool).await?;
    let mut stopping = pool.begin().await?;
    sqlx::query("UPDATE bot_live SET state = 'stopped', stop_reason = 'other'").execute(&mut *stopping).await?;
    let (p, s) = (pool.clone(), seen.clone());
    let publishing = tokio::spawn(async move { publish(&p, 2, &s).await });
    testkit::db::wait_for_locks(&pool, 1).await?;
    stopping.commit().await?;
    assert_eq!(publishing.await?, Ok(2));
    assert_eq!(bot::live(&mut *pool.acquire().await?).await?, Live::Stopped { version: Some(2) }, "l'arrêt tient");
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.version.published'").await?, 1);
    Ok(())
}

/// Audit du 22 déc. 2026 : tout le parcours du bot avec les droits de l'application (`app_rw`), et non ceux du propriétaire
/// de la base. Un droit oublié par une migration se voit ici, pas en production.
#[tokio::test]
async fn ac_p5_t3_bot_lifecycle_with_application_rights() -> R {
    // Départ du modèle, dans une base à part : les autres gestes demandent une première version.
    let (pool, _db) = testkit::db::fresh().await?;
    sqlx::query("INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'a@example.org', 'A', 'agent')")
        .bind(KB)
        .execute(&pool)
        .await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    bot::start(&mut conn, &editor()?, op(1)?, &plan()?, now()?).await?;
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let revision = bot::draft(&mut conn).await?.ok_or("brouillon")?.revision();
    let edit = testkit::bot::relabel(&plan()?, 2, 1, "Équipe")?;
    bot::apply(&mut conn, &editor()?, op(10)?, revision, edit, now()?).await?;
    let seen = bot_review::review(&mut conn, &[fr()?], &allowed()?).await?;
    let ask = bot_review::Publish { op: op(11)?, served: vec![fr()?], seen, note: note("Libellé.")? };
    let session = sign(&pool, KB, ReauthPurpose::BotPublish(content_of(&ask.seen)?)).await?;
    let key = BotKey { session: &session, token: &TOKEN };
    assert_eq!(bot_review::publish(&mut conn, &publisher()?, key, ask, rules(&allowed()?), now()?).await, Ok(2));
    let first: String = sqlx::query_scalar("SELECT encode(content_digest, 'hex') FROM bot_versions WHERE number = 1")
        .fetch_one(&pool)
        .await?;
    let ask = store::bot_rollback::Rollback {
        op: op(12)?,
        target: 1,
        live: 2,
        seen: ContentDigest::parse_hex(&first)?,
        note: note("Retour.")?,
    };
    let session = sign(&pool, KB, ReauthPurpose::BotRollback(ask.seen)).await?;
    let key = BotKey { session: &session, token: &TOKEN };
    let back =
        store::bot_rollback::rollback(&mut conn, None, &publisher()?, key, ask, rules(&allowed()?), now()?).await;
    assert_eq!(back, Ok(3));
    Ok(())
}

/// X48 : l'alerte porte les codes de risque et les langues touchées, jamais un texte ; rien quand rien n'a changé.
#[tokio::test]
async fn ac_p5_t3_alert_carries_risk_codes() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let alert = async |version: &str| -> R<(serde_json::Value, serde_json::Value, String)> {
        Ok(sqlx::query_as(
            "SELECT payload->'risks', payload->'languages', payload::text FROM outbox
             WHERE kind = 'notify_agent' AND payload->>'version' = $1",
        )
        .bind(version)
        .fetch_one(&pool)
        .await?)
    };
    // Contenu inchangé : aucun code.
    let seen = review(&pool).await?;
    assert_eq!(publish(&pool, 2, &seen).await, Ok(2));
    let (risks, languages, _) = alert("2").await?;
    assert_eq!((risks, languages), (serde_json::json!([]), serde_json::json!([])));
    // Numéro ajouté, lien gardé.
    revise(&pool, 2, "Voir [l'aide](lien:1), étape 7.").await?;
    let seen = review(&pool).await?;
    assert_eq!(publish(&pool, 3, &seen).await, Ok(3));
    let (risks, languages, whole) = alert("3").await?;
    assert_eq!((risks, languages), (serde_json::json!(["digits"]), serde_json::json!(["fr"])));
    assert!(!whole.contains("étape") && !whole.contains("example.org"));
    // Version en ligne illisible : la remplacer reste possible, l'alerte le dit.
    sqlx::query("ALTER TABLE bot_versions DISABLE TRIGGER USER").execute(&pool).await?;
    sqlx::query("UPDATE bot_versions SET texts = '{}' WHERE number = 3").execute(&pool).await?;
    let seen = review(&pool).await?;
    assert_eq!(publish(&pool, 4, &seen).await, Ok(4));
    let (risks, _, _) = alert("4").await?;
    assert_eq!(risks, serde_json::json!(["digits", "link", "structure", "uncompared"]));
    Ok(())
}

fn follower() -> R<CanFollowBot> {
    Ok(can_follow_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::Agent)?)?)
}

/// La page « Relire et mettre en ligne » (P5-T6c) : même empreinte et mêmes constats que la relecture, langues demandées,
/// sinon celles de la version, sinon les premières ; raisons d'une deuxième personne ; auteurs du brouillon.
#[tokio::test]
async fn ac_p5_t6_proposal_matches_the_review() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let (cap, links, ar) = (follower()?, allowed()?, Locale::parse("ar")?);
    let read = async |asked: Option<&[Locale]>, first: &[Locale]| -> R<Option<Proposal>> {
        let mut conn = pool.acquire().await?;
        Ok(propose(&mut conn, &cap, (asked, first), &links, now()?).await?)
    };
    assert_eq!(read(None, &[fr()?]).await?, None, "rien en préparation");
    prepare(&pool).await?;
    let seen = read(None, &[fr()?]).await?.ok_or("brouillon")?;
    let review_now = review(&pool).await?;
    let digest = content_of(&review_now)?;
    assert_eq!(seen.ready, Ready::Yes { digest, second: None, approvals: vec![] }, "pas de version à comparer");
    assert_eq!(
        (seen.version, seen.languages.as_slice(), seen.draft.revision()),
        (None, [fr()?].as_slice(), review_now.revision)
    );
    assert_eq!((seen.findings, seen.late, seen.authors), (review_now.findings, review_now.late, vec!["A".to_owned()]));
    let shown: Vec<_> = seen.cited.iter().map(|c| (c.id, c.texts.len())).collect();
    assert_eq!(shown, [(ResponseId::parse(R1)?, 1)]);

    assert_eq!(first(&pool).await, Ok(1));
    // Mise en ligne : le brouillon reste, ses gestes sont vidés. Même contenu : une personne suffit.
    let same = read(None, &[ar]).await?.ok_or("brouillon")?;
    assert_eq!((same.version, same.languages.as_slice()), (Some(1), [fr()?].as_slice()), "les langues de la version");
    assert!(matches!(same.ready, Ready::Yes { second: Some(why), .. } if why.is_empty()));
    assert!(same.authors.is_empty());
    sqlx::query("UPDATE responses SET official = true").execute(&pool).await?;
    let official = read(None, &[ar]).await?.ok_or("brouillon")?;
    assert!(matches!(official.ready, Ready::Yes { second: Some(why), .. } if why.contains(&SecondPerson::Official)));
    // Une langue demandée passe devant ; ses textes manquent.
    let other = read(Some(&[ar]), &[fr()?]).await?.ok_or("brouillon")?;
    assert_eq!((other.ready, other.languages.as_slice()), (Ready::No, [ar].as_slice()));
    assert!(!other.findings.is_empty());

    // Une traduction en retard est dite ici comme à la relecture.
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, source_fr_revision, author_id, created_at)
         VALUES ($1::uuid, 'ar', 1, 'نص', '[]', 1, $2::uuid, now())",
    )
    .bind(R1)
    .bind(KB)
    .execute(&pool)
    .await?;
    revise(&pool, 2, "Voir [l'aide](lien:1), puis revenir.").await?;
    let behind = read(Some(&[fr()?, ar]), &[]).await?.ok_or("brouillon")?.late.ok_or("âge illisible")?;
    assert_eq!(behind.iter().map(|late| late.locale).collect::<Vec<_>>(), [ar]);

    let codes = (b'a'..=b'z').flat_map(|c| [format!("{}x", c as char), format!("{}y", c as char)]);
    let mut many = codes.map(|c| Locale::parse(&c)).collect::<Result<Vec<_>, _>>()?;
    many.truncate(limits::BOT_LANGUAGES_MAX);
    assert_eq!(read(Some(&many), &[]).await?.ok_or("brouillon")?.ready, Ready::No);
    many.push(fr()?);
    let mut conn = pool.acquire().await?;
    let refused = propose(&mut conn, &cap, (Some(&many), &[]), &links, now()?).await;
    assert_eq!(refused.err(), Some(BotStoreError::TooLarge));

    // Un texte cité illisible : le bot se montre, sans constat ni empreinte.
    sqlx::query("UPDATE response_revisions SET body = E'\\x01'").execute(&pool).await?;
    let lost = read(None, &[fr()?]).await?.ok_or("brouillon")?;
    assert_eq!((lost.ready, lost.cited.len(), lost.late), (Ready::Unreadable, 0, None));
    Ok(())
}
