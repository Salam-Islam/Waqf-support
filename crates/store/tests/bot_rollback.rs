//! P5-T3b4b1 : retour à la version précédente (BOT §6.5, X40) : copie à l'identique sous un nouveau numéro, liens et
//! coordonnées relus avec la liste du jour, pointeur déplacé sans changer l'état, audit et alerte ; les écarts entre la
//! version quittée et la version remise restent en attente, marqués, et bloquent la mise en ligne suivante. Hors quota.
//! P5-T3d2 : caviarder une version (BOT §6.7), et ce que deviennent alors retours, écarts marqués et mises en ligne.
//! Une autre version que la précédente attend l'accord d'une deuxième personne (V1, P5-T3c). Textes inventés.

mod common;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role};
use domain::authz::{
    CanEditBot, CanPublishBot, can_administer_bot, can_edit_bot, can_edit_shared_responses, can_follow_bot,
    can_publish_bot,
};
use domain::bot::graph::{
    BlockId, BlockKind, Button, FlowId, FlowKind, GraphChange, GraphDraft, GraphOp, Part, compare,
};
use domain::bot::{Label, Message};
use domain::response::AllowedLinks;
use domain::role::Role;
use domain::{AgentId, BotOpId, Locale, ResponseId, Timestamp, limits};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use store::bot::{self, BotStoreError, Live};
use store::bot_approval::{self, SecondPersonPolicy};
use store::bot_exchange::{self, ExportOf};
use store::bot_history::Kept as Shown;
use store::bot_key::BotKey;
use store::bot_live::{self, Loaded};
use store::bot_proposal;
use store::bot_redact;
use store::bot_review::{self, ContentDigest, Rules};
use store::bot_rollback::{self, Rollback};
use store::bot_take_back;
use store::bot_undo::{self, Way};
use store::responses::{self, Editor, Listed, Response, ResponseState, ResponsesError};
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

fn plan() -> R<GraphDraft> {
    testkit::bot::small(R1)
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

/// Renomme le bouton de rang `rank` dans les changements en attente (geste `n`).
async fn rename(pool: &PgPool, n: u32, rank: usize, text: &str) -> R {
    let mut conn = pool.acquire().await?;
    let draft = bot::draft(&mut conn).await?.ok_or("aucun changement")?;
    let edit = testkit::bot::relabel(&draft, 2, rank, text)?;
    bot::apply(&mut conn, &editor()?, op(n)?, draft.revision(), edit, now()?).await?;
    Ok(())
}

async fn publish(pool: &PgPool, n: u32) -> Result<u64, BotStoreError> {
    publish_in(pool, n, &[fr().map_err(|_| BotStoreError::Corrupt)?]).await
}

/// Sans deuxième personne : ces tests portent sur le reste (voir `bot_approval.rs`).
fn rules(allowed: &AllowedLinks) -> Rules<'_> {
    Rules { allowed, second: SecondPersonPolicy::Never }
}

/// Met en ligne les changements en attente dans ces langues.
async fn publish_in(pool: &PgPool, n: u32, served: &[Locale]) -> Result<u64, BotStoreError> {
    let mut conn = pool.acquire().await.map_err(BotStoreError::from)?;
    let fail = |_| BotStoreError::Corrupt;
    let allowed = allowed().map_err(fail)?;
    let seen = bot_review::review(&mut conn, served, &allowed).await?;
    let ask = bot_review::Publish {
        op: op(n).map_err(fail)?,
        served: served.to_vec(),
        seen,
        note: Message::parse("Mise en ligne.").map_err(|_| BotStoreError::Corrupt)?,
    };
    let content = ask.seen.digest.unwrap_or(ContentDigest::parse_hex(&"00".repeat(32))?);
    let session = sign(pool, KB, ReauthPurpose::BotPublish(content)).await?;
    let key = BotKey { session: &session, token: &TOKEN };
    bot_review::publish(&mut conn, &publisher().map_err(fail)?, key, ask, rules(&allowed), now().map_err(fail)?).await
}

/// Comptes, réponse citée, version 1 (commande du serveur), puis version 2 : sujet 2 renommé et texte de R1 changé.
async fn setup(pool: &PgPool) -> R {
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
    revise(pool, 1, "Voir [l'aide](lien:1).").await?;
    let seen = bot_review::review(&mut conn, &[fr()?], &allowed()?).await?.digest.ok_or("pas prêt")?;
    assert_eq!(bot_review::first_version(&mut conn, &[fr()?], &seen, &allowed()?, now()?).await?, 1);
    rename(pool, 2, 0, "Mot de passe").await?;
    revise(pool, 2, "Lisez [la page](lien:1).").await?;
    assert_eq!(publish(pool, 3).await?, 2);
    Ok(())
}

async fn digest_of(pool: &PgPool, number: i64) -> R<ContentDigest> {
    let bytes: Vec<u8> = sqlx::query_scalar("SELECT content_digest FROM bot_versions WHERE number = $1")
        .bind(number)
        .fetch_one(pool)
        .await?;
    Ok(ContentDigest::parse_hex(&bytes.iter().map(|b| format!("{b:02x}")).collect::<String>())?)
}

/// La version en ligne ; 0 sans version.
async fn live(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let live: i64 = sqlx::query_scalar("SELECT coalesce(version, 0) FROM bot_live").fetch_one(pool).await?;
    Ok(u64::try_from(live).unwrap_or(0))
}

async fn rollback_with(
    pool: &PgPool,
    n: u32,
    target: u64,
    seen: ContentDigest,
    allowed: &AllowedLinks,
) -> Result<u64, BotStoreError> {
    let fail = |_| BotStoreError::Corrupt;
    let mut conn = pool.acquire().await.map_err(BotStoreError::from)?;
    let mut reader = pool.acquire().await.map_err(BotStoreError::from)?;
    let ask = Rollback {
        op: op(n).map_err(fail)?,
        target,
        live: live(pool).await?,
        seen,
        note: Message::parse("Retour.").map_err(|_| BotStoreError::Corrupt)?,
    };
    let session = sign(pool, KB, ReauthPurpose::BotRollback(seen)).await?;
    bot_rollback::rollback(
        &mut conn,
        Some(&mut reader),
        &publisher().map_err(fail)?,
        BotKey { session: &session, token: &TOKEN },
        ask,
        Rules { allowed, second: SecondPersonPolicy::Risky },
        now().map_err(fail)?,
    )
    .await
}

async fn rollback(pool: &PgPool, n: u32, target: u64) -> Result<u64, BotStoreError> {
    let seen = match i64::try_from(target) {
        Ok(number) => digest_of(pool, number).await.unwrap_or(ContentDigest::parse_hex(&"00".repeat(32))?),
        Err(_) => ContentDigest::parse_hex(&"00".repeat(32))?,
    };
    rollback_with(pool, n, target, seen, &allowed().map_err(|_| BotStoreError::Corrupt)?).await
}

type Kept = (Vec<String>, String, Vec<u8>);

async fn copy_of(pool: &PgPool, number: i64) -> R<Kept> {
    Ok(sqlx::query_as("SELECT languages, texts, content_digest FROM bot_versions WHERE number = $1")
        .bind(number)
        .fetch_one(pool)
        .await?)
}

/// Le retour copie l'ancienne version à l'identique sous un nouveau numéro, déplace le pointeur sans arrêter ni relancer,
/// garde les changements en attente (plan et auteurs) et signe l'audit et l'alerte ; le contrôle au chargement l'accepte.
#[tokio::test]
async fn ac_p5_t3_rollback_exact_copy() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    rename(&pool, 4, 1, "Divers").await?;
    sqlx::query("UPDATE bot_live SET state = 'running'").execute(&pool).await?;
    let (plan_before, revision_before): (String, i64) =
        sqlx::query_as("SELECT plan, revision FROM bot_draft").fetch_one(&pool).await?;
    assert_eq!(rollback(&pool, 5, 1).await?, 3);
    assert_eq!(copy_of(&pool, 3).await?, copy_of(&pool, 1).await?);
    let (origin, author, note): (String, String, String) =
        sqlx::query_as("SELECT origin, author_id::text, note FROM bot_versions WHERE number = 3")
            .fetch_one(&pool)
            .await?;
    assert_eq!((origin.as_str(), author.as_str(), note.as_str()), ("rollback", KB, "Retour."));
    let mut conn = pool.acquire().await?;
    assert_eq!(bot::live(&mut conn).await?, Live::Running { version: 3 });
    // Changements en attente intacts : même plan, révision suivante (une relecture d'avant est périmée), geste gardé.
    let (plan_after, revision_after, base): (String, i64, i64) =
        sqlx::query_as("SELECT plan, revision, base_version FROM bot_draft").fetch_one(&pool).await?;
    assert_eq!((plan_after, revision_after, base), (plan_before, revision_before + 1, 3));
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_draft_ops").await?, 1);
    let details: serde_json::Value = sqlx::query_scalar(
        "SELECT details FROM audit.audit_log WHERE action = 'bot.version.rollback' AND actor_id = $1::uuid",
    )
    .bind(KB)
    .fetch_one(&pool)
    .await?;
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    assert_eq!(details["version"], 3);
    assert_eq!(details["content"], hex(&copy_of(&pool, 1).await?.2));
    let alerts: Vec<String> = sqlx::query_scalar(
        "SELECT payload->>'agent_id' FROM outbox WHERE payload->>'template' = 'bot_rolled_back' AND payload->>'version' = '3'",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(alerts, [ADMIN]);
    let mut reader = pool.acquire().await?;
    assert_eq!(
        bot_live::check_on_load(&mut conn, Some(&mut reader), &allowed()?, now()?).await?,
        Loaded::Fine { version: 3 }
    );
    // Arrêté, il le reste.
    sqlx::query("UPDATE bot_live SET state = 'stopped'").execute(&pool).await?;
    assert_eq!(rollback(&pool, 6, 2).await?, 4);
    assert_eq!(bot::live(&mut conn).await?, Live::Stopped { version: Some(4) });
    assert_eq!(copy_of(&pool, 4).await?, copy_of(&pool, 2).await?);
    Ok(())
}

/// Un lien sorti de la liste du jour, ou une ancienne version réécrite en base : refusé, rien n'est écrit.
#[tokio::test]
async fn ac_p5_t3_rollback_with_delisted_link_refused() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let other = AllowedLinks::parse(&["autre.example.org/page"])?;
    assert_eq!(rollback_with(&pool, 5, 1, digest_of(&pool, 1).await?, &other).await, Err(BotStoreError::LinkRefused));
    sqlx::query("UPDATE bot_versions SET note = 'x' WHERE number = 1").execute(&pool).await?;
    assert_eq!(rollback(&pool, 6, 1).await, Err(BotStoreError::Corrupt));
    sqlx::query(
        "UPDATE bot_versions SET note = '', texts = replace(texts, 'Connexion', 'Connexions') WHERE number = 1",
    )
    .execute(&pool)
    .await?;
    assert_eq!(rollback(&pool, 7, 1).await, Err(BotStoreError::Corrupt));
    // Même avec des empreintes recalculées, l'audit de la mise en ligne garde les vraies.
    let texts: String = sqlx::query_scalar("SELECT texts FROM bot_versions WHERE number = 1").fetch_one(&pool).await?;
    let mut hash = Sha256::new();
    hash.update(b"waqf-bot-content/format-2\nfr,\n");
    hash.update(texts.as_bytes());
    let content = hash.finalize().to_vec();
    let mut hash = Sha256::new();
    hash.update(b"waqf-bot-version/1\n1\nfirst\n");
    hash.update(&content);
    let record = hash.finalize().to_vec();
    sqlx::query("UPDATE bot_versions SET content_digest = $1, record_digest = $2 WHERE number = 1")
        .bind(&content)
        .bind(&record)
        .execute(&pool)
        .await?;
    assert_eq!(rollback(&pool, 8, 1).await, Err(BotStoreError::Corrupt));
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions").await?, 2);
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_discarded").await?, 0);
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.version.rollback'").await?, 0);
    Ok(())
}

/// Les écarts entre la version quittée et la version remise sont marqués, et la mise en ligne suivante est refusée tant
/// qu'il en reste. Un geste fait après la version quittée n'est pas un écart. Un second retour remplace les marques.
#[tokio::test]
async fn ac_p5_t3_discarded_changes_block_next_publish() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    rename(&pool, 4, 1, "Divers").await?;
    assert_eq!(rollback(&pool, 5, 1).await?, 3);
    type Mark = (i64, String, Option<i64>, Option<String>, Option<i16>, Option<String>, Option<String>);
    let marks = |pool: PgPool| async move {
        sqlx::query_as::<_, Mark>(
            "SELECT version, change, block, place, button, response_id::text, lang FROM bot_discarded ORDER BY id",
        )
        .fetch_all(&pool)
        .await
    };
    let expected = |version: i64| {
        vec![
            (version, "text".to_owned(), Some(2), Some("button".to_owned()), Some(0), None, Some("fr".to_owned())),
            (version, "response".to_owned(), None, None, None, Some(R1.to_owned()), Some("fr".to_owned())),
        ]
    };
    assert_eq!(marks(pool.clone()).await?, expected(3));
    assert_eq!(publish(&pool, 6).await, Err(BotStoreError::Discarded));
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions").await?, 3);
    // Revenir à la dernière mise en ligne : plus aucun écart (les changements en attente la valent déjà), la mise en
    // ligne reprend. Les marques comparent toujours à la dernière mise en ligne, pas à la version quittée.
    assert_eq!(rollback(&pool, 7, 2).await?, 4);
    assert_eq!(marks(pool.clone()).await?, []);
    assert_eq!(publish(&pool, 8).await, Ok(5));
    // Après la mise en ligne de « Divers », revenir à la version d'avant ne marque que lui.
    assert_eq!(rollback(&pool, 9, 4).await?, 6);
    let divers = (6, "text".to_owned(), Some(2), Some("button".to_owned()), Some(1), None, Some("fr".to_owned()));
    assert_eq!(marks(pool.clone()).await?, [divers]);
    Ok(())
}

/// Identifiants des écarts encore marqués, dans l'ordre.
async fn marked(pool: &PgPool) -> R<Vec<i64>> {
    let mut conn = pool.acquire().await?;
    Ok(bot_rollback::discarded(&mut conn).await?.into_iter().map(|d| d.id).collect())
}

/// Confirme un écart, changements en attente lus à l'instant.
async fn confirm(pool: &PgPool, id: i64) -> Result<(), BotStoreError> {
    let mut conn = pool.acquire().await.map_err(BotStoreError::from)?;
    let seen = bot::draft(&mut conn).await?.ok_or(BotStoreError::NoDraft)?.revision();
    confirm_seen(pool, id, seen).await
}

/// Confirme un écart vu à la révision `seen`, avec les droits SQL de l'application.
async fn confirm_seen(pool: &PgPool, id: i64, seen: u64) -> Result<(), BotStoreError> {
    let mut conn = pool.acquire().await.map_err(BotStoreError::from)?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await.map_err(BotStoreError::from)?;
    let session = sign(pool, KB, ReauthPurpose::BotConfirm { mark: id, revision: seen }).await?;
    let (by, at) = (publisher().map_err(|_| BotStoreError::Corrupt)?, now().map_err(|_| BotStoreError::Corrupt)?);
    let key = BotKey { session: &session, token: &TOKEN };
    let done = bot_rollback::confirm(&mut conn, &by, key, id, seen, at).await;
    sqlx::query("RESET ROLE").execute(&mut *conn).await.map_err(BotStoreError::from)?;
    done
}

/// Un écart dont l'élément a retrouvé la valeur en ligne ne bloque plus ; un seul écart qui reste suffit à bloquer. Une
/// fois en ligne, les marques sont levées et la correction passe à la mise en ligne suivante.
#[tokio::test]
async fn ac_p5_t3_discarded_change_undone_unblocks_publish() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    assert_eq!(rollback(&pool, 4, 1).await?, 3);
    rename(&pool, 5, 0, "Connexion").await?;
    assert_eq!(publish(&pool, 6).await, Err(BotStoreError::Discarded));
    // Un autre texte que celui en ligne n'annule pas l'écart : personne n'a dit que la faute n'y est plus.
    revise(&pool, 3, "Lisez [la page corrigée](lien:1).").await?;
    assert_eq!(publish(&pool, 7).await, Err(BotStoreError::Discarded));
    assert_eq!(marked(&pool).await?.len(), 2);
    revise(&pool, 4, "Voir [l'aide](lien:1).").await?;
    // Un changement sans rapport avec les écarts part en ligne avec le reste.
    rename(&pool, 11, 1, "Divers").await?;
    assert_eq!(publish(&pool, 8).await, Ok(4));
    assert_eq!(marked(&pool).await?, Vec::<i64>::new());
    rename(&pool, 9, 0, "Mot de passe").await?;
    assert_eq!(publish(&pool, 10).await, Ok(5));
    Ok(())
}

/// « Annuler » remet la valeur en ligne d'un geste et débloque la mise en ligne, avec les droits de l'application ; le
/// texte d'une réponse, un écart inconnu et une révision périmée sont refusés sans rien changer.
#[tokio::test]
async fn ac_p5_t3_discarded_change_undone_by_one_gesture() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    assert_eq!(rollback(&pool, 4, 1).await?, 3);
    let mut conn = pool.acquire().await?;
    let marks = bot_rollback::discarded(&mut conn).await?;
    let find = |change: &str| marks.iter().find(|d| d.change == change).map(|d| d.id).ok_or("écart absent");
    let (text, response) = (find("text")?, find("response")?);
    let seen = bot::draft(&mut conn).await?.ok_or("aucun brouillon")?.revision();
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let undo = async |conn: &mut sqlx::PgConnection, n, id, seen| {
        Ok::<_, Box<dyn std::error::Error>>(
            bot_rollback::undo(conn, &editor()?, op(n)?, id, seen, now()?).await.map(|d| d.revision()),
        )
    };
    assert_eq!(undo(&mut conn, 20, text, seen + 1).await?, Err(BotStoreError::Conflict));
    assert_eq!(undo(&mut conn, 20, text + 1000, seen).await?, Err(BotStoreError::Conflict));
    assert_eq!(undo(&mut conn, 20, response, seen).await?, Err(BotStoreError::NoUndo));
    assert_eq!(undo(&mut conn, 20, text, seen).await?, Ok(seen + 1));
    // Rejoué : l'état actuel, sans second effet ; le même identifiant pour une autre demande est refusé.
    assert_eq!(undo(&mut conn, 20, text, seen).await?, Ok(seen + 1));
    assert_eq!(undo(&mut conn, 20, text, seen + 1).await?, Err(BotStoreError::Conflict));
    // Déjà revenu à la valeur en ligne : plus rien à annuler.
    assert_eq!(undo(&mut conn, 21, text, seen + 1).await?, Err(BotStoreError::NoUndo));
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    drop(conn);
    assert_eq!(publish(&pool, 22).await, Err(BotStoreError::Discarded));
    revise(&pool, 3, "Voir [l'aide](lien:1).").await?;
    assert_eq!(publish(&pool, 23).await, Ok(4));
    Ok(())
}

/// « Annuler ce changement » : un geste de l'application, qui s'annule à son tour ; une page périmée, d'un côté ou de l'autre, et
/// une ligne sans rien à annuler ne changent rien.
#[tokio::test]
async fn ac_p5_t6_one_change_taken_back_by_one_gesture() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    let Live::Stopped { version: Some(live) } = bot::live(&mut conn).await? else { return Err("lancé".into()) };
    let before = bot::draft(&mut conn).await?.ok_or("aucun brouillon")?;
    rename(&pool, 30, 0, "Un autre nom").await?;
    let renamed = bot::draft(&mut conn).await?.ok_or("aucun brouillon")?;
    let revision = renamed.revision();
    let changed = compare(before.graph(), renamed.graph());
    let Some(GraphChange::Text { block, .. }) = changed.first().copied() else { return Err("pas un texte".into()) };
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let take = async |conn: &mut sqlx::PgConnection, n, live, revision| {
        let asked = (Part::Block(block), bot_take_back::Shown { live, revision });
        Ok::<_, Box<dyn std::error::Error>>(bot_take_back::take(conn, &editor()?, op(n)?, asked, now()?).await)
    };
    assert_eq!(take(&mut conn, 31, live + 1, revision).await?, Err(BotStoreError::Conflict));
    assert_eq!(take(&mut conn, 31, live, revision + 1).await?, Err(BotStoreError::Conflict));
    assert_eq!(bot::draft(&mut conn).await?.as_ref(), Some(&renamed));
    assert_eq!(take(&mut conn, 31, live, revision).await?, Ok(()));
    let after = bot::draft(&mut conn).await?.ok_or("aucun brouillon")?;
    assert_eq!((after.graph(), after.revision()), (before.graph(), revision + 1));
    assert_eq!(take(&mut conn, 32, live, revision + 1).await?, Err(BotStoreError::NoUndo));
    // Le journal garde un code et un numéro, et le geste s'annule comme un autre.
    let last: (String, Option<i64>) =
        sqlx::query_as("SELECT gesture, target FROM bot_draft_ops ORDER BY id DESC LIMIT 1")
            .fetch_one(&mut *conn)
            .await?;
    assert_eq!(last, ("set_block".to_owned(), Some(i64::from(block.get()))));
    bot_undo::step(&mut conn, &editor()?, op(33)?, (Way::Undo, revision + 1), now()?).await?;
    let again = bot::draft(&mut conn).await?.ok_or("aucun brouillon")?;
    assert_eq!(again.graph(), renamed.graph());
    // Bot lancé : le geste marche pareil.
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    let running = "UPDATE bot_live SET state = 'running', stop_reason = NULL WHERE id = 1";
    sqlx::query(running).execute(&mut *conn).await?;
    assert_eq!(take(&mut conn, 34, live, revision + 2).await?, Ok(()));
    Ok(())
}

/// Un geste sur les changements en attente lus à l'instant.
async fn edit(pool: &PgPool, n: u32, id: u32, kind: BlockKind) -> R {
    let mut conn = pool.acquire().await?;
    let seen = bot::draft(&mut conn).await?.ok_or("aucun changement")?.revision();
    let edit = GraphOp::SetBlock { id: BlockId::new(id)?, kind };
    bot::apply(&mut conn, &editor()?, op(n)?, seen, edit, now()?).await?;
    Ok(())
}

/// Annule l'écart d'une réponse, avec les droits SQL de l'application.
async fn undo_response(pool: &PgPool, id: i64, seen: u32, allowed: &AllowedLinks) -> R<Result<u32, BotStoreError>> {
    let kb = can_edit_shared_responses(&testkit::active_principal(AgentId::parse(KB)?, Role::KbEditor)?)?;
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let done = bot_rollback::undo_response(&mut conn, Editor::Kb(&kb), id, seen, allowed, now()?).await;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(done)
}

/// Numéro du seul écart de cette sorte.
async fn mark_of(pool: &PgPool, change: &str) -> R<i64> {
    let sql = "SELECT id FROM bot_discarded WHERE change = $1";
    Ok(sqlx::query_scalar(sql).bind(change).fetch_one(pool).await?)
}

/// « Annuler » le texte d'une réponse remet celui de la version en ligne dans la bibliothèque, par une nouvelle révision.
#[tokio::test]
async fn ac_p5_t3_discarded_response_undone_in_library() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    assert_eq!(rollback(&pool, 4, 1).await?, 3);
    let (label, response) = (mark_of(&pool, "text").await?, mark_of(&pool, "response").await?);
    let allowed = allowed()?;
    assert_eq!(undo_response(&pool, label, 2, &allowed).await?, Err(BotStoreError::NoUndo));
    assert_eq!(undo_response(&pool, response + 1000, 2, &allowed).await?, Err(BotStoreError::Conflict));
    let none = AllowedLinks::default();
    assert_eq!(undo_response(&pool, response, 2, &none).await?, Err(BotStoreError::LinkRefused));
    assert_eq!(undo_response(&pool, response, 2, &allowed).await?, Ok(3));
    // Une correction faite depuis l'affichage n'est pas recouverte.
    revise(&pool, 4, "Lisez [la suite](lien:1).").await?;
    let stale = Err(BotStoreError::Response(ResponsesError::Conflict));
    assert_eq!(undo_response(&pool, response, 3, &allowed).await?, stale);
    assert_eq!(undo_response(&pool, response, 4, &allowed).await?, Ok(5));
    // Rejoué : le texte y est déjà, aucune révision de plus.
    assert_eq!(undo_response(&pool, response, 2, &allowed).await?, Err(BotStoreError::NoUndo));
    let body: String = sqlx::query_scalar("SELECT body FROM response_revisions ORDER BY revision DESC LIMIT 1")
        .fetch_one(&pool)
        .await?;
    assert_eq!(body, "Voir [l'aide](lien:1).");
    assert_eq!(confirm(&pool, label).await, Ok(()));
    assert_eq!(publish(&pool, 5).await, Ok(4));
    assert_eq!(marked(&pool).await?, Vec::<i64>::new());
    Ok(())
}

/// Une réponse déliée puis publiée garde sa marque : reliée, son texte fautif ne repart pas sans confirmation. Remis à la
/// valeur de la version du retour, il passe.
#[tokio::test]
async fn ac_p5_t3_discarded_response_waits_for_relink() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    assert_eq!(rollback(&pool, 4, 1).await?, 3);
    let response = mark_of(&pool, "response").await?;
    assert_eq!(confirm(&pool, mark_of(&pool, "text").await?).await, Ok(()));
    let message =
        BlockKind::Message { text: testkit::bot::message(&[fr()?], "Bientôt.")?, next: BlockId::new(4).ok() };
    edit(&pool, 5, 3, message).await?;
    assert_eq!(publish(&pool, 6).await, Ok(4));
    assert_eq!(marked(&pool).await?, [response]);
    // Un second retour ne recrée pas cette marque (la version quittée ne cite plus la réponse) : il la garde.
    assert_eq!(rollback(&pool, 10, 3).await?, 5);
    assert_eq!(marked(&pool).await?.first(), Some(&response));
    for id in marked(&pool).await?.into_iter().filter(|id| *id != response) {
        assert_eq!(confirm(&pool, id).await, Ok(()));
    }
    let pause = BlockKind::Message { text: testkit::bot::message(&[fr()?], "Pause.")?, next: BlockId::new(4).ok() };
    edit(&pool, 11, 3, pause).await?;
    assert_eq!(publish(&pool, 12).await, Ok(6));
    edit(&pool, 7, 3, BlockKind::Answer(ResponseId::parse(R1)?)).await?;
    assert_eq!(publish(&pool, 8).await, Err(BotStoreError::Discarded));
    assert_eq!(undo_response(&pool, response, 2, &allowed()?).await?, Ok(3));
    assert_eq!(publish(&pool, 9).await, Ok(7));
    assert_eq!(marked(&pool).await?, Vec::<i64>::new());
    Ok(())
}

/// Un texte gardé en attente parce que sa langue n'est plus servie est remarqué par un second retour : une seule marque.
#[tokio::test]
async fn ac_p5_t3_discarded_response_marked_once() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let both = [fr()?, Locale::parse("en")?];
    let button = |text, next| {
        Ok::<_, Box<dyn std::error::Error>>(Button {
            label: testkit::bot::label(&both, text)?,
            next: Some(BlockId::new(next)?),
        })
    };
    let buttons = vec![button("Mot de passe", 3)?, button("Autre", 4)?];
    edit(&pool, 4, 2, BlockKind::Buttons { text: testkit::bot::message(&both, "Quel souci ?")?, buttons }).await?;
    for (revision, version) in [(1_i16, 3), (2, 4)] {
        sqlx::query(
            "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, source_fr_revision, author_id, created_at)
             VALUES ($1::uuid, 'en', $3, 'Read page ' || $3, '[]', 2, $2::uuid, now())",
        )
        .bind(R1)
        .bind(KB)
        .bind(revision)
        .execute(&pool)
        .await?;
        assert_eq!(publish_in(&pool, 4 + u32::try_from(revision)?, &both).await, Ok(version));
    }
    assert_eq!(rollback(&pool, 7, 3).await?, 5);
    let old = mark_of(&pool, "response").await?;
    assert_eq!(marked(&pool).await?, [old]);
    // Sans l'anglais, la marque attend ; le second retour remet un contenu anglais et la remplace.
    assert_eq!(publish(&pool, 8).await, Ok(6));
    assert_eq!(marked(&pool).await?, [old]);
    assert_eq!(rollback(&pool, 9, 5).await?, 7);
    assert_eq!(marked(&pool).await?, [mark_of(&pool, "language").await?, mark_of(&pool, "response").await?]);
    assert!(!marked(&pool).await?.contains(&old));
    Ok(())
}

/// Après [`setup`], le même bot servi aussi en anglais, en ligne sous le numéro 3.
async fn served_in_english(pool: &PgPool) -> R<[Locale; 2]> {
    let (fr, en) = (fr()?, Locale::parse("en")?);
    let both = [fr, en];
    let button = |text, next| {
        Ok::<_, Box<dyn std::error::Error>>(Button {
            label: testkit::bot::label(&both, text)?,
            next: Some(BlockId::new(next)?),
        })
    };
    let buttons = vec![button("Mot de passe", 3)?, button("Autre", 4)?];
    edit(pool, 4, 2, BlockKind::Buttons { text: testkit::bot::message(&both, "Quel souci ?")?, buttons }).await?;
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, source_fr_revision, author_id, created_at)
         VALUES ($1::uuid, 'en', 1, 'Read the page.', '[]', 2, $2::uuid, now())",
    )
    .bind(R1)
    .bind(KB)
    .execute(pool)
    .await?;
    assert_eq!(publish_in(pool, 5, &both).await, Ok(3));
    Ok(both)
}

/// AC-BOT-3, F-MACRO-4 : chaque langue citée garde, pour les macros, la révision que montre la version en ligne, et la règle
/// « à revoir » se lit entre ces textes-là ; un lien changé seul attend aussi. Un retour arrière rend l'ancien texte aux macros.
#[tokio::test]
async fn ac_p5_t3_macros_keep_each_language_online() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    served_in_english(&pool).await?;
    // Une autre réponse, que le bot ne cite pas.
    let other = "0193b5f0-0000-7000-8000-0000000000a9";
    for sql in [
        "INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at)
         SELECT $2::uuid, 'Autre', 'public', owner_id, now(), now() FROM responses WHERE id = $1::uuid",
        // Même texte que la version en ligne, autre adresse.
        "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, author_id, created_at)
         SELECT CASE WHEN v.n = 3 THEN $1::uuid ELSE $2::uuid END, 'fr', v.n, 'Lisez [la page](lien:1).',
                jsonb_build_array(jsonb_build_object('host', 'aide.example.org', 'path', '/' || v.n)), r.owner_id, now()
         FROM responses r, (VALUES (1), (2), (3)) AS v(n) WHERE r.id = $1::uuid",
    ] {
        sqlx::query(sql).bind(R1).bind(other).execute(&pool).await?;
    }
    let mut conn = pool.acquire().await?;
    let (cited, other) = (ResponseId::parse(R1)?, ResponseId::parse(other)?);
    let read = |r: &Response| r.revisions.iter().map(|v| (v.lang.as_str().to_owned(), v.revision, r.late(v))).collect();
    let said = |lang: &str, revision, late| (lang.to_owned(), revision, late);
    let used = |(r, late): &(Response, Vec<Locale>)| {
        r.revisions.iter().map(|v| (v.lang.as_str().to_owned(), v.revision, late.contains(&v.lang))).collect::<Vec<_>>()
    };
    let links = allowed()?;
    let mut rows: Vec<(String, u32, bool)> = read(&responses::get(&mut conn, cited).await?);
    assert_eq!(rows, [said("en", 1, true), said("fr", 3, false)], "la bibliothèque");
    rows = used(&responses::macro_of(&mut conn, cited, &links).await?);
    assert_eq!(rows, [said("en", 1, false), said("fr", 2, false)], "la macro");
    rows = used(&responses::macro_of(&mut conn, other, &links).await?);
    assert_eq!(rows, [said("fr", 2, false)], "pas citée");
    let late = |listed: &Listed| listed.rows.iter().map(|r| (r.id, r.late.len())).collect::<Vec<_>>();
    assert_eq!(late(&responses::list(&mut conn).await?), [(other, 0), (cited, 1)]);
    assert_eq!(late(&responses::macros(&mut conn, &links).await?), [(other, 0), (cited, 0)]);
    // Le lien du texte en ligne retiré de la liste : le bot ne peut plus le montrer, la macro non plus.
    rows = used(&responses::macro_of(&mut conn, cited, &AllowedLinks::default()).await?);
    assert_eq!(rows, [said("en", 1, true), said("fr", 3, false)], "lien retiré");
    // L'anglais change aussi : chaque langue garde la sienne.
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, source_fr_revision, author_id, created_at)
         VALUES ($1::uuid, 'en', 2, 'See the page.', '[]', 3, $2::uuid, now())",
    )
    .bind(R1)
    .bind(KB)
    .execute(&pool)
    .await?;
    rows = used(&responses::macro_of(&mut conn, cited, &links).await?);
    assert_eq!(rows, [said("en", 1, false), said("fr", 2, false)]);
    // Retour à la version 2, en français seulement : l'anglais n'est plus cité ; à jour, puisqu'il traduit le dernier français.
    assert_eq!(rollback_with(&pool, 6, 2, digest_of(&pool, 2).await?, &allowed()?).await?, 4);
    rows = used(&responses::macro_of(&mut conn, cited, &links).await?);
    assert_eq!(rows, [said("en", 2, false), said("fr", 2, false)]);
    assert_eq!(late(&responses::macros(&mut conn, &links).await?), [(other, 0), (cited, 0)]);
    Ok(())
}

/// Une nouvelle version qui ne cite plus une réponse rend sa macro à la bibliothèque : dernier texte, et archivée pour de bon.
#[tokio::test]
async fn ac_p5_t3_macro_freed_by_a_version_without_it() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    // Même texte que la version en ligne (un email changé, par exemple) : la macro prend la plus récente des deux.
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, author_id, created_at)
         SELECT response_id, lang, 3, body, body_links, author_id, now() FROM response_revisions WHERE revision = 2",
    )
    .execute(&pool)
    .await?;
    revise(&pool, 4, "Lisez [la nouvelle page](lien:1).").await?;
    sqlx::query("UPDATE responses SET archived_at = now()").execute(&pool).await?;
    let mut conn = pool.acquire().await?;
    let (id, links) = (ResponseId::parse(R1)?, allowed()?);
    let shape = |(r, _): (Response, Vec<Locale>)| (r.state, r.revisions.iter().map(|v| v.revision).collect::<Vec<_>>());
    assert_eq!(shape(responses::macro_of(&mut conn, id, &links).await?), (ResponseState::Active, vec![3]));
    edit(&pool, 4, 3, BlockKind::Team).await?;
    assert_eq!(publish(&pool, 5).await, Ok(3));
    assert_eq!(shape(responses::macro_of(&mut conn, id, &links).await?), (ResponseState::Archived, vec![4]));
    // Une panne de la base reste une panne, pas un contenu abîmé.
    sqlx::query("ALTER TABLE bot_live RENAME TO bot_live_gone").execute(&pool).await?;
    let failed = responses::macro_of(&mut conn, id, &links).await;
    assert!(matches!(&failed, Err(ResponsesError::Database { code: Some(code) }) if code == "42P01"), "{failed:?}");
    Ok(())
}

/// Une langue ajoutée par la version quittée est marquée : elle ne repart que confirmée, et ne plus la servir l'annule.
/// Le texte d'une réponse dans cette langue attend de même.
#[tokio::test]
async fn ac_p5_t3_discarded_language_marked() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let both = served_in_english(&pool).await?;
    assert_eq!(rollback(&pool, 6, 2).await?, 4);
    let mut conn = pool.acquire().await?;
    let marks = bot_rollback::discarded(&mut conn).await?;
    let language = marks.iter().find(|d| d.change == "language").ok_or("langue non marquée")?;
    assert_eq!((language.lang.as_deref(), language.block, language.flow), (Some("en"), None, None));
    for d in marks.iter().filter(|d| d.change == "text") {
        assert_eq!(confirm(&pool, d.id).await, Ok(()));
    }
    let response = mark_of(&pool, "response").await?;
    assert_eq!(marked(&pool).await?, [language.id, response]);
    // Sans l'anglais : l'écart de langue est annulé ; le texte anglais, pas montré, attend.
    assert_eq!(publish(&pool, 7).await, Ok(5));
    assert_eq!(marked(&pool).await?, [response]);
    assert_eq!(publish_in(&pool, 8, &both).await, Err(BotStoreError::Discarded));
    assert_eq!(undo_response(&pool, response, 2, &allowed()?).await?, Err(BotStoreError::NoUndo));
    // La page le dit d'avance : ni la version en ligne ni celle du retour n'ont ce texte.
    let reader = can_follow_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::Agent)?)?;
    let page =
        bot_proposal::propose(&mut conn, &reader, (Some(&both), &[]), &allowed()?, now()?).await?.ok_or("rien")?;
    let shown: Vec<(i64, bool)> = page.discarded.iter().map(|w| (w.mark.id, w.undo)).collect();
    assert_eq!(shown, [(response, false)]);
    assert_eq!(confirm(&pool, response).await, Ok(()));
    assert_eq!(publish_in(&pool, 9, &both).await, Ok(6));
    // Retour de nouveau : la langue seule suffit à bloquer, puis se confirme avec une ligne d'audit.
    assert_eq!(rollback(&pool, 10, 5).await?, 7);
    let language = mark_of(&pool, "language").await?;
    for id in marked(&pool).await?.into_iter().filter(|id| *id != language) {
        assert_eq!(confirm(&pool, id).await, Ok(()));
    }
    assert_eq!(publish_in(&pool, 11, &both).await, Err(BotStoreError::Discarded));
    assert_eq!(confirm(&pool, language).await, Ok(()));
    let details: serde_json::Value = sqlx::query_scalar(
        "SELECT details FROM audit.audit_log WHERE action = 'bot.discarded.confirmed' ORDER BY seq DESC LIMIT 1",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(details, serde_json::json!({ "version": 7, "mark": language, "change": "language", "lang": "en" }));
    assert_eq!(publish_in(&pool, 12, &both).await, Ok(8));
    Ok(())
}

/// Chaque écart se confirme un par un, une seule fois, avec une ligne d'audit sans texte ; la mise en ligne reprend
/// quand il n'en reste plus. Un nouveau retour redemande tout.
#[tokio::test]
async fn ac_p5_t3_discarded_changes_confirmed_one_by_one() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    assert_eq!(rollback(&pool, 4, 1).await?, 3);
    let mut conn = pool.acquire().await?;
    let list = bot_rollback::discarded(&mut conn).await?;
    let seen: Vec<_> = list
        .iter()
        .map(|d| (d.change.as_str(), d.block, d.place.as_deref(), d.button, d.response.as_deref(), d.lang.as_deref()))
        .collect();
    assert_eq!(
        seen,
        [
            ("text", Some(2), Some("button"), Some(0), None, Some("fr")),
            ("response", None, None, None, Some(R1), Some("fr"))
        ]
    );
    let ids = marked(&pool).await?;
    let (first, second) = (*ids.first().ok_or("aucun écart")?, *ids.last().ok_or("aucun écart")?);
    assert_eq!(confirm(&pool, first).await, Ok(()));
    assert_eq!(confirm(&pool, first).await, Err(BotStoreError::Conflict));
    assert_eq!(marked(&pool).await?, [second]);
    assert_eq!(publish(&pool, 5).await, Err(BotStoreError::Discarded));
    assert_eq!(confirm(&pool, second).await, Ok(()));
    let audit: Vec<(Option<String>, serde_json::Value)> = sqlx::query_as(
        "SELECT actor_id::text, details FROM audit.audit_log WHERE action = 'bot.discarded.confirmed' ORDER BY seq",
    )
    .fetch_all(&pool)
    .await?;
    // Quel écart, en codes et identifiants, jamais de texte.
    let line = |details: serde_json::Value| (Some(KB.to_owned()), details);
    let label = serde_json::json!({ "version": 3, "mark": first, "change": "text", "block": 2, "place": "button", "button": 0, "lang": "fr" });
    let answer =
        serde_json::json!({ "version": 3, "mark": second, "change": "response", "response": R1, "lang": "fr" });
    assert_eq!(audit, [line(label), line(answer)]);
    // Le contenu quitté revient en ligne, confirmé : c'est celui de la version 2.
    assert_eq!(publish(&pool, 6).await, Ok(4));
    assert_eq!(digest_of(&pool, 4).await?, digest_of(&pool, 2).await?);
    // Un nouveau retour marque de nouveau, sous d'autres numéros : une ancienne confirmation ne vaut plus.
    assert_eq!(rollback(&pool, 7, 3).await?, 5);
    assert_eq!(confirm(&pool, first).await, Err(BotStoreError::Conflict));
    assert_eq!(publish(&pool, 8).await, Err(BotStoreError::Discarded));
    Ok(())
}

/// Une confirmation ne vaut que pour les changements en attente vus : un geste fait entre-temps la refuse, sans effet.
#[tokio::test]
async fn ac_p5_t3_discarded_confirm_refused_on_stale_draft() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    assert_eq!(rollback(&pool, 4, 1).await?, 3);
    let mut conn = pool.acquire().await?;
    let seen = bot::draft(&mut conn).await?.ok_or("aucun changement")?.revision();
    let ids = marked(&pool).await?;
    let first = *ids.first().ok_or("aucun écart")?;
    rename(&pool, 5, 0, "Tout autre texte").await?;
    assert_eq!(confirm_seen(&pool, first, seen).await, Err(BotStoreError::Conflict));
    assert_eq!(confirm_seen(&pool, first, seen + 2).await, Err(BotStoreError::Conflict));
    assert_eq!(marked(&pool).await?, ids);
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.discarded.confirmed'").await?, 0);
    assert_eq!(confirm_seen(&pool, first, seen + 1).await, Ok(()));
    Ok(())
}

/// Un bloc retiré par la version quittée ne peut pas revenir (identifiant jamais repris) : confirmer est la sortie.
#[tokio::test]
async fn ac_p5_t3_discarded_removal_can_be_confirmed() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    for (n, edit) in [
        (4, GraphOp::NewBlock { flow: FlowId::new(1)?, kind: BlockKind::Team }),
        (5, GraphOp::RemoveBlock { id: BlockId::new(4)? }),
        (10, GraphOp::Link { from: BlockId::new(2)?, exit: 1, to: Some(BlockId::new(5)?) }),
    ] {
        let revision = bot::draft(&mut conn).await?.ok_or("aucun changement")?.revision();
        bot::apply(&mut conn, &editor()?, op(n)?, revision, edit, now()?).await?;
    }
    assert_eq!(publish(&pool, 6).await?, 3);
    assert_eq!(rollback(&pool, 7, 2).await?, 4);
    assert_eq!(publish(&pool, 8).await, Err(BotStoreError::Discarded));
    for id in marked(&pool).await? {
        confirm(&pool, id).await?;
    }
    assert_eq!(publish(&pool, 9).await, Ok(5));
    Ok(())
}

/// Seule la version précédente se remet sans accord ; un numéro hors des versions d'avant n'est pas une version à
/// remettre ; l'empreinte doit être celle montrée.
#[tokio::test]
async fn ac_p5_t3_rollback_only_to_previous_version() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    for target in [0, 2, 3, u64::MAX] {
        assert_eq!(rollback(&pool, 5, target).await, Err(BotStoreError::NoVersion));
    }
    assert_eq!(rollback_with(&pool, 5, 1, digest_of(&pool, 2).await?, &allowed()?).await, Err(BotStoreError::Changed));
    rename(&pool, 6, 1, "Divers").await?;
    assert_eq!(publish(&pool, 7).await?, 3);
    assert_eq!(rollback(&pool, 8, 1).await, Err(BotStoreError::NeedsApproval));
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions").await?, 3);
    assert_eq!(rollback(&pool, 8, 2).await, Ok(4));
    Ok(())
}

/// Sans version, rien à remettre.
#[tokio::test]
async fn ac_p5_t3_rollback_needs_a_version() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    for (id, role) in [(KB, "agent")] {
        sqlx::query(
            "INSERT INTO agents (id, email, display_name, role, security_changed_at)
             VALUES ($1::uuid, $1 || '@example.org', 'A', $2::agent_role, to_timestamp(0))",
        )
        .bind(id)
        .bind(role)
        .execute(&pool)
        .await?;
    }
    assert_eq!(rollback(&pool, 1, 1).await, Err(BotStoreError::NoVersion));
    Ok(())
}

/// Le même retour rejoué rend le même numéro sans second effet ; le même identifiant pour un autre contenu est refusé.
#[tokio::test]
async fn ac_p5_t3_rollback_replayed_once() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let seen = digest_of(&pool, 1).await?;
    assert_eq!(rollback_with(&pool, 5, 1, seen, &allowed()?).await, Ok(3));
    assert_eq!(rollback_with(&pool, 5, 1, seen, &allowed()?).await, Ok(3));
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions").await?, 3);
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.version.rollback'").await?, 1);
    assert_eq!(rollback_with(&pool, 5, 2, digest_of(&pool, 2).await?, &allowed()?).await, Err(BotStoreError::Conflict));
    Ok(())
}

/// Un retour et une mise en ligne en même temps : l'un passe, l'autre voit les changements en attente changés et refuse.
#[tokio::test]
async fn ac_p5_t3_rollback_and_publish_one_wins() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    rename(&pool, 4, 1, "Divers").await?;
    let seen = digest_of(&pool, 1).await?;
    let mut hold = pool.begin().await?;
    sqlx::query("SELECT id FROM bot_live WHERE id = 1 FOR UPDATE").execute(&mut *hold).await?;
    let (p1, p2) = (pool.clone(), pool.clone());
    let back = tokio::spawn(async move {
        rollback_with(&p1, 5, 1, seen, &allowed().map_err(|e| e.to_string())?).await.map_err(|e| e.to_string())
    });
    let forward = tokio::spawn(async move { publish(&p2, 6).await });
    testkit::db::wait_for_locks(&pool, 2).await?;
    hold.commit().await?;
    let (back, forward) = (back.await?, forward.await?);
    assert!(matches!((&back, &forward), (Ok(3), Err(_)) | (Err(_), Ok(3))), "{back:?} {forward:?}");
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions").await?, 3);
    Ok(())
}

/// Le retour arrière a son propre quota par compte sur 24 heures écoulées (relecture de sécurité du 17 déc. 2026, M3) :
/// au-delà, refus sans rien écrire ; les retours de plus de 24 heures ne comptent plus.
#[tokio::test]
async fn ac_p5_t3_rollback_quota_per_account() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let max = u32::try_from(limits::BOT_ROLLBACK_PER_DAY_MAX)?;
    for i in 0..max {
        let live = u64::from(i) + 2;
        assert_eq!(rollback(&pool, 10 + i, live - 1).await, Ok(live + 1));
    }
    let live = u64::from(max) + 2;
    assert_eq!(rollback(&pool, 10 + max, live - 1).await, Err(BotStoreError::Quota));
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions").await?, i64::from(max) + 2);
    sqlx::query("UPDATE bot_versions SET created_at = created_at - interval '24 hours' WHERE number = 3")
        .execute(&pool)
        .await?;
    assert_eq!(rollback(&pool, 10 + max, live - 1).await, Ok(live + 1));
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

/// Une ligne d'audit écrite par une autre transaction pendant le retour : le retour est rejoué au lieu d'échouer.
#[tokio::test]
async fn ac_p5_t3_rollback_survives_concurrent_audit() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let mut other = pool.begin().await?;
    sqlx::query("SELECT audit.audit_append('system', NULL, 'test.other', NULL, NULL, '{}'::jsonb)")
        .execute(&mut *other)
        .await?;
    let p = pool.clone();
    let returning = tokio::spawn(async move { rollback(&p, 5, 1).await });
    blocked_on_audit(&pool).await?;
    other.commit().await?;
    assert_eq!(returning.await?, Ok(3));
    assert_eq!(count(&pool, "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.version.rollback'").await?, 1);
    let broken: Option<i64> = sqlx::query_scalar("SELECT audit.verify_chain()").fetch_one(&pool).await?;
    assert_eq!(broken, None);
    Ok(())
}

/// Mise en ligne puis retour au format 2 : la version garde le graphe relu à l'identique, le retour remet l'ancien, et
/// chaque sorte d'écart du graphe (parcours, bloc, lien, texte) passe les CHECK de la base et l'audit.
#[tokio::test]
async fn ac_p5_t3_graph_publish_and_rollback() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    let name = |t: &str| domain::bot::Label::parse(t);
    let one = FlowId::new(1)?;
    let sub = |t: &str| Ok::<_, domain::bot::BotError>(FlowKind::Sub { exits: vec![name(t)?] });
    let say =
        BlockKind::Message { text: testkit::bot::message(&[fr()?], "Un instant.")?, next: Some(BlockId::new(2)?) };
    // Version 3 : deux sous-parcours (2 et 3, blocs 5 à 8) et un message avant les boutons (bloc 9).
    let grown = vec![
        GraphOp::NewFlow { name: name("Aide")?, kind: sub("Fin")? },
        GraphOp::NewBlock { flow: FlowId::new(2)?, kind: BlockKind::SubEnd { exit: 0 } },
        GraphOp::Link { from: BlockId::new(5)?, exit: 0, to: Some(BlockId::new(6)?) },
        GraphOp::NewFlow { name: name("Compte")?, kind: sub("Fin")? },
        GraphOp::NewBlock { flow: FlowId::new(3)?, kind: BlockKind::SubEnd { exit: 0 } },
        GraphOp::Link { from: BlockId::new(7)?, exit: 0, to: Some(BlockId::new(8)?) },
        GraphOp::NewBlock { flow: one, kind: say },
        GraphOp::Link { from: BlockId::new(1)?, exit: 0, to: Some(BlockId::new(9)?) },
    ];
    // Version 4 : parcours échangés, l'un renommé et sa sortie aussi, message retiré, équipe remplacée.
    let changed = vec![
        GraphOp::MoveFlow { id: FlowId::new(3)?, to: 1 },
        GraphOp::SetFlow { id: FlowId::new(3)?, name: name("Mon compte")?, kind: sub("Terminé")? },
        GraphOp::Link { from: BlockId::new(1)?, exit: 0, to: Some(BlockId::new(2)?) },
        GraphOp::RemoveBlock { id: BlockId::new(9)? },
        GraphOp::SetBlock { id: BlockId::new(4)?, kind: BlockKind::Answer(domain::ResponseId::parse(R1)?) },
        GraphOp::NewFlow { name: name("Autre")?, kind: sub("Fin")? },
        GraphOp::NewBlock { flow: FlowId::new(4)?, kind: BlockKind::SubEnd { exit: 0 } },
        GraphOp::Link { from: BlockId::new(10)?, exit: 0, to: Some(BlockId::new(11)?) },
    ];
    let mut n = 100;
    for (number, gestures) in [(3, grown), (4, changed)] {
        for gesture in gestures {
            let revision = bot::draft(&mut conn).await?.ok_or("aucun changement")?.revision();
            bot::apply(&mut conn, &editor()?, op(n)?, revision, gesture, now()?).await?;
            n += 1;
        }
        assert_eq!(publish(&pool, n).await, Ok(number));
        n += 1;
        let (_, texts, _) = copy_of(&pool, i64::try_from(number)?).await?;
        let kept = kb::bot_format::read_graph_file(texts.as_bytes(), &allowed()?)?;
        assert_eq!(Some(kept.draft().graph()), bot::draft(&mut conn).await?.as_ref().map(|d| d.graph()));
    }
    assert_eq!(rollback(&pool, 200, 3).await?, 5);
    assert_eq!(copy_of(&pool, 5).await?, copy_of(&pool, 3).await?);
    let marks = bot_rollback::discarded(&mut conn).await?;
    let seen: Vec<_> = marks.iter().map(|m| (m.change.as_str(), m.flow, m.block)).collect();
    assert_eq!(
        seen,
        [
            ("links", None, Some(1)),
            ("kind", None, Some(4)),
            ("block_removed", None, Some(9)),
            ("flow_moved", Some(3), None),
            ("flow_name", Some(3), None),
            ("flow_kind", Some(3), None),
            ("flow_moved", Some(2), None),
            ("flow_added", Some(4), None),
        ]
    );
    assert_eq!(publish(&pool, 201).await, Err(BotStoreError::Discarded));
    for mark in marks {
        confirm(&pool, mark.id).await?;
    }
    assert_eq!(publish(&pool, 202).await, Ok(6));
    assert_eq!(copy_of(&pool, 6).await?, copy_of(&pool, 4).await?);
    Ok(())
}

/// Relecture de sécurité de P5-T3e : un texte fautif ne repart pas en ligne parce que le bloc a changé de sorte ou que
/// le bouton a changé de rang depuis le retour ; retirer le bloc fautif, lui, lève la marque.
#[tokio::test]
async fn ac_p5_t3_discarded_text_survives_reshaped_block() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    let id = BlockId::new;
    let text = |t: &str| testkit::bot::message(&[fr()?], t);
    let tap = |t: &str, to: u32| -> R<Button> {
        Ok(Button { label: testkit::bot::label(&[fr()?], t)?, next: Some(BlockId::new(to)?) })
    };
    let say = |t: &str| -> R<BlockKind> { Ok(BlockKind::Message { text: text(t)?, next: Some(BlockId::new(2)?) }) };
    let ask = |t: &str| -> R<BlockKind> {
        Ok(BlockKind::Buttons { text: text(t)?, buttons: vec![tap("Oui", 2)?, tap("Non", 4)?] })
    };
    let mut n = 100;
    let mut act = async |gestures: Vec<GraphOp>| -> R<u32> {
        for gesture in gestures {
            let revision = bot::draft(&mut conn).await?.ok_or("aucun changement")?.revision();
            bot::apply(&mut conn, &editor()?, op(n)?, revision, gesture, now()?).await?;
            n += 1;
        }
        n += 1;
        Ok(n - 1)
    };
    let set = |block: u32, kind: BlockKind| -> R<Vec<GraphOp>> { Ok(vec![GraphOp::SetBlock { id: id(block)?, kind }]) };
    // Version 3 : un message (bloc 5) avant les boutons. Version 4 : son texte est fautif, puis retour à la 3.
    let link = |to: u32| -> R<GraphOp> { Ok(GraphOp::Link { from: id(1)?, exit: 0, to: Some(id(to)?) }) };
    let added = vec![GraphOp::NewBlock { flow: FlowId::new(1)?, kind: say("Bon.")? }, link(5)?];
    assert_eq!(publish(&pool, act(added).await?).await, Ok(3));
    assert_eq!(publish(&pool, act(set(5, say("Fautif.")?)?).await?).await, Ok(4));
    assert_eq!(rollback(&pool, 10, 3).await, Ok(5));
    // Le bloc devient des boutons et garde le texte fautif (`kind` et `links`, sans `text`) : toujours bloqué.
    let refused = Err(BotStoreError::Discarded);
    assert_eq!(publish(&pool, act(set(5, ask("Fautif.")?)?).await?).await, refused);
    // Le bloc fautif retiré : la mise en ligne reprend.
    let removed = vec![link(2)?, GraphOp::RemoveBlock { id: id(5)? }];
    assert_eq!(publish(&pool, act(removed).await?).await, Ok(6));

    // Sens inverse : la sorte est marquée, puis le bloc reprend sa sorte avec un autre texte.
    let added = vec![GraphOp::NewBlock { flow: FlowId::new(1)?, kind: say("Bon.")? }, link(6)?];
    assert_eq!(publish(&pool, act(added).await?).await, Ok(7));
    assert_eq!(publish(&pool, act(set(6, ask("Bon.")?)?).await?).await, Ok(8));
    assert_eq!(rollback(&pool, 11, 7).await, Ok(9));
    assert_eq!(publish(&pool, act(set(6, say("Autre faute.")?)?).await?).await, refused);
    assert_eq!(publish(&pool, act(set(6, say("Bon.")?)?).await?).await, Ok(10));

    // Rang : le libellé fautif, marqué au rang 1, passe au rang 2 derrière le bon.
    let menu = |labels: &[&str]| -> R<BlockKind> {
        let buttons = labels.iter().map(|l| tap(l, 4)).collect::<R<_>>()?;
        Ok(BlockKind::Buttons { text: text("Quel souci ?")?, buttons })
    };
    let answer = vec![GraphOp::RemoveBlock { id: id(3)? }, set(2, menu(&["Compte", "Bon"])?)?.remove(0)];
    assert_eq!(publish(&pool, act(answer).await?).await, Ok(11));
    assert_eq!(publish(&pool, act(set(2, menu(&["Compte", "Fautif"])?)?).await?).await, Ok(12));
    assert_eq!(rollback(&pool, 12, 11).await, Ok(13));
    assert_eq!(publish(&pool, act(set(2, menu(&["Compte", "Bon", "Fautif"])?)?).await?).await, refused);
    assert_eq!(publish(&pool, act(set(2, menu(&["Compte", "Bon"])?)?).await?).await, Ok(14));
    Ok(())
}

/// Un bouton retiré au milieu, puis retour : un seul changement écarté, pas un par bouton suivant. Un libellé réécrit en même
/// temps garde sa marque au rang du bouton en ligne : le bouton remis, la faute bloque encore, même la suite déjà gardée.
#[tokio::test]
async fn ac_p5_t18_removed_button_leaves_one_mark() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    let tap = |t: &&str| -> R<Button> {
        Ok(Button { label: testkit::bot::label(&[fr()?], t)?, next: Some(BlockId::new(4)?) })
    };
    let menu = |labels: &[&str]| -> R<Vec<GraphOp>> {
        let buttons = labels.iter().map(tap).collect::<R<_>>()?;
        let kind = BlockKind::Buttons { text: testkit::bot::message(&[fr()?], "Quel souci ?")?, buttons };
        Ok(vec![GraphOp::SetBlock { id: BlockId::new(2)?, kind }])
    };
    let mut n = 100;
    let mut act = async |gestures: Vec<GraphOp>| -> R<u32> {
        for gesture in gestures {
            let revision = bot::draft(&mut conn).await?.ok_or("aucun changement")?.revision();
            bot::apply(&mut conn, &editor()?, op(n)?, revision, gesture, now()?).await?;
            n += 1;
        }
        n += 1;
        Ok(n - 1)
    };
    let marked = async || -> R<Vec<(String, Option<i16>)>> {
        Ok(sqlx::query_as("SELECT change, button FROM bot_discarded ORDER BY id").fetch_all(&pool).await?)
    };
    let (links, said) = (("links".to_owned(), None), |rank| ("text".to_owned(), Some(rank)));
    let mut first = menu(&["Compte", "Horaires", "Son", "Autre"])?;
    first.insert(0, GraphOp::RemoveBlock { id: BlockId::new(3)? });
    assert_eq!(publish(&pool, act(first).await?).await, Ok(3));
    assert_eq!(publish(&pool, act(menu(&["Compte", "Son", "Autre"])?).await?).await, Ok(4));
    assert_eq!(rollback(&pool, 10, 3).await, Ok(5));
    assert_eq!(marked().await?, std::slice::from_ref(&links));
    assert_eq!(publish(&pool, act(menu(&["Compte", "Horaires", "Son", "Autre"])?).await?).await, Ok(6));

    assert_eq!(publish(&pool, act(menu(&["Compte", "Son", "Fautif"])?).await?).await, Ok(7));
    assert_eq!(rollback(&pool, 11, 6).await, Ok(8));
    assert_eq!(marked().await?, [links, said(3)]);
    confirm(&pool, mark_of(&pool, "links").await?).await?;
    let back = act(menu(&["Compte", "Horaires", "Son", "Fautif"])?).await?;
    assert_eq!(publish(&pool, back).await, Err(BotStoreError::Discarded));
    assert_eq!(publish(&pool, act(menu(&["Compte", "Horaires", "Son", "Autre"])?).await?).await, Ok(9));

    // Le bouton retiré touchait le bouton réécrit : rien ne dit lequel des deux l'a été. La faute, revenue à l'autre rang,
    // bloque encore.
    assert_eq!(publish(&pool, act(menu(&["Compte", "Fautif", "Autre"])?).await?).await, Ok(10));
    assert_eq!(rollback(&pool, 12, 9).await, Ok(11));
    assert_eq!(marked().await?.len(), 2);
    confirm(&pool, mark_of(&pool, "links").await?).await?;
    for wrong in ["Fautif", "Presque fautif"] {
        let back = act(menu(&["Compte", "Horaires", wrong, "Autre"])?).await?;
        assert_eq!(publish(&pool, back).await, Err(BotStoreError::Discarded), "{wrong}");
    }
    assert_eq!(publish(&pool, act(menu(&["Compte", "Horaires", "Son", "Autre"])?).await?).await, Ok(12));

    // Autant de boutons : la faute passée d'un bouton à l'autre, le premier remis, bloque aussi.
    assert_eq!(publish(&pool, act(menu(&["Compte", "Horaires", "Son", "Fautif"])?).await?).await, Ok(13));
    assert_eq!(rollback(&pool, 13, 12).await, Ok(14));
    let moved = act(menu(&["Compte", "Fautif", "Son", "Autre"])?).await?;
    assert_eq!(publish(&pool, moved).await, Err(BotStoreError::Discarded));
    // Un autre bouton récrit autrement n'a rien à voir avec la marque.
    assert_eq!(publish(&pool, act(menu(&["Compte", "Heures", "Son", "Autre"])?).await?).await, Ok(15));

    // Le contenu écarté caviardé : plus rien ne dit quel était le libellé fautif, donc tout libellé différent attend.
    assert_eq!(publish(&pool, act(menu(&["Compte", "Heures", "Son", "Fautif"])?).await?).await, Ok(16));
    assert_eq!(rollback(&pool, 14, 15).await, Ok(17));
    redact(&pool, 16).await??;
    let other = act(menu(&["Compte", "Horaires", "Son", "Autre"])?).await?;
    assert_eq!(publish(&pool, other).await, Err(BotStoreError::Discarded));
    assert_eq!(publish(&pool, act(menu(&["Compte", "Heures", "Son", "Autre"])?).await?).await, Ok(18));

    // Un bouton fautif ajouté a sa marque, à part de la suite du bloc : confirmer celle-ci ne dit rien de lui.
    let added = ["Fautif", "Compte", "Heures", "Son", "Autre"];
    assert_eq!(publish(&pool, act(menu(&added)?).await?).await, Ok(19));
    assert_eq!(rollback(&pool, 15, 18).await, Ok(20));
    assert_eq!(marked().await?, [("links".to_owned(), None), said(0)]);
    confirm(&pool, mark_of(&pool, "links").await?).await?;
    for wrong in [&["Compte", "Heures", "Son", "Fautif"][..], &added] {
        let back = act(menu(wrong)?).await?;
        assert_eq!(publish(&pool, back).await, Err(BotStoreError::Discarded), "{wrong:?}");
    }
    assert_eq!(publish(&pool, act(menu(&["Compte", "Heures", "Son", "Autre"])?).await?).await, Ok(21));
    Ok(())
}

/// Deux retours de suite : le libellé que le second a quitté, remis en ligne par le premier, retient lui aussi la mise en
/// ligne quand il passe à un autre bouton.
#[tokio::test]
async fn ac_p5_t18_label_left_by_a_second_rollback_is_held() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    // Plus aucun bouton ne mène à la réponse.
    let revision = bot::draft(&mut conn).await?.ok_or("aucun changement")?.revision();
    let away = GraphOp::RemoveBlock { id: BlockId::new(3)? };
    bot::apply(&mut conn, &editor()?, op(99)?, revision, away, now()?).await?;
    let mut n = 100;
    let mut put = async |labels: [&str; 2]| -> R<u32> {
        let tap = |t: &str| -> R<Button> {
            Ok(Button { label: testkit::bot::label(&[fr()?], t)?, next: Some(BlockId::new(4)?) })
        };
        let buttons = labels.into_iter().map(tap).collect::<R<_>>()?;
        let kind = BlockKind::Buttons { text: testkit::bot::message(&[fr()?], "Quel souci ?")?, buttons };
        let revision = bot::draft(&mut conn).await?.ok_or("aucun changement")?.revision();
        let set = GraphOp::SetBlock { id: BlockId::new(2)?, kind };
        bot::apply(&mut conn, &editor()?, op(n)?, revision, set, now()?).await?;
        n += 2;
        Ok(n - 1)
    };
    for (version, labels) in [(3, ["Compte", "Horaires"]), (4, ["Compte", "Heures"]), (5, ["Compte", "Fautif"])] {
        assert_eq!(publish(&pool, put(labels).await?).await, Ok(version));
    }
    assert_eq!(rollback(&pool, 10, 4).await, Ok(6));
    // Ce second retour vise plus loin que la version juste avant : une deuxième personne l'approuve.
    let approver = can_publish_bot(&testkit::active_principal(AgentId::parse(ADMIN)?, Role::Admin)?)?;
    let seen = digest_of(&pool, 3).await?;
    let session = sign(&pool, ADMIN, ReauthPurpose::BotApprove(seen)).await?;
    let key = BotKey { session: &session, token: &TOKEN };
    bot_approval::approve(&mut *pool.acquire().await?, &approver, key, (seen, live(&pool).await?), now()?).await?;
    assert_eq!(rollback(&pool, 11, 3).await, Ok(7));
    assert_eq!(publish(&pool, put(["Heures", "Horaires"]).await?).await, Err(BotStoreError::Discarded));
    assert_eq!(publish(&pool, put(["Mon compte", "Horaires"]).await?).await, Ok(8));
    Ok(())
}

/// Un bloc passé dans un sous-parcours garde son numéro, mais plus rien ne dit ce qui change en lui : sa marque attend une
/// décision, qu'il soit écarté pour son texte ou pour avoir été ajouté.
#[tokio::test]
async fn ac_p5_t7_discarded_block_stays_marked_in_a_sub_flow() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    let id = BlockId::new;
    let say =
        |t: &str, next| -> R<BlockKind> { Ok(BlockKind::Message { text: testkit::bot::message(&[fr()?], t)?, next }) };
    let into = |block: u32| -> R<GraphOp> {
        let (ids, exits) = ([id(block)?].into(), vec![Label::parse("Suite")?]);
        Ok(GraphOp::IntoSub { ids, name: Label::parse("Accueil")?, exits })
    };
    let mut n = 100;
    let mut act = async |gestures: Vec<GraphOp>| -> R<u32> {
        for gesture in gestures {
            let revision = bot::draft(&mut conn).await?.ok_or("aucun changement")?.revision();
            bot::apply(&mut conn, &editor()?, op(n)?, revision, gesture, now()?).await?;
            n += 1;
        }
        n += 1;
        Ok(n - 1)
    };
    let refused = Err(BotStoreError::Discarded);
    let add = |t: &str| -> R<GraphOp> { Ok(GraphOp::InsertBlock { from: id(1)?, exit: 0, kind: say(t, None)? }) };
    // Un texte fautif, puis retour : le bloc 5 passe dans un sous-parcours avec ce texte.
    assert_eq!(publish(&pool, act(vec![add("Bon.")?]).await?).await, Ok(3));
    let wrong = GraphOp::SetBlock { id: id(5)?, kind: say("Fautif.", Some(id(2)?))? };
    assert_eq!(publish(&pool, act(vec![wrong]).await?).await, Ok(4));
    assert_eq!(rollback(&pool, 10, 3).await, Ok(5));
    assert_eq!(publish(&pool, act(vec![into(5)?]).await?).await, refused);
    // Gardé après signature : il part, et rien ne bloque ensuite.
    let mark = mark_of(&pool, "text").await?;
    confirm(&pool, mark).await?;
    assert_eq!(publish(&pool, act(vec![]).await?).await, Ok(6));

    // Un bloc ajouté, puis retour : même règle.
    let next = bot::draft(&mut *pool.acquire().await?).await?.ok_or("aucun changement")?.next_block();
    assert_eq!(publish(&pool, act(vec![add("Ajouté.")?]).await?).await, Ok(7));
    assert_eq!(rollback(&pool, 11, 6).await, Ok(8));
    assert_eq!(publish(&pool, act(vec![into(next)?]).await?).await, refused);
    // Le lien du Début, écarté lui aussi, est gardé : la marque du bloc suffit à retenir la mise en ligne.
    let others = "SELECT id FROM bot_discarded WHERE change <> 'block_added'";
    let others: Vec<i64> = sqlx::query_scalar(others).fetch_all(&pool).await?;
    assert!(!others.is_empty());
    for other in others {
        confirm(&pool, other).await?;
    }
    assert_eq!(publish(&pool, act(vec![]).await?).await, refused);
    // Retiré avec son sous-parcours : la marque ne compte plus.
    let undone = act(vec![]).await?;
    let mut own = pool.acquire().await?;
    let revision = bot::draft(&mut own).await?.ok_or("aucun changement")?.revision();
    bot_undo::step(&mut own, &editor()?, op(900)?, (Way::Undo, revision), now()?).await?;
    let away = GraphOp::RemoveBlocks { ids: [id(next)?].into() };
    bot::apply(&mut own, &editor()?, op(901)?, revision + 1, away, now()?).await?;
    assert_ne!(publish(&pool, undone).await, refused);
    Ok(())
}

/// Caviarde `version` comme l'application (`app_rw`), avec la signature donnée ; `None` : la session n'a rien signé.
async fn redact_as(pool: &PgPool, signed: Option<ReauthPurpose>, version: u64) -> R<Result<(), BotStoreError>> {
    let admin = can_administer_bot(&testkit::active_principal(AgentId::parse(ADMIN)?, Role::Admin)?)?;
    let session = match signed {
        Some(purpose) => sign(pool, ADMIN, purpose).await?,
        None => SessionHash::of_token(&[0; 32]),
    };
    let key = BotKey { session: &session, token: &TOKEN };
    let mut conn = pool.acquire().await?;
    sqlx::query("SET ROLE app_rw").execute(&mut *conn).await?;
    let done = bot_redact::redact(&mut conn, &admin, key, version, now()?).await;
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    Ok(done)
}

async fn redact(pool: &PgPool, version: u64) -> R<Result<(), BotStoreError>> {
    redact_as(pool, Some(ReauthPurpose::BotRedact(version)), version).await
}

/// Toute la ligne d'une version sauf ce que le caviardage change.
async fn rest_of(pool: &PgPool, number: i64) -> R<String> {
    let sql =
        "SELECT (to_jsonb(v) - '{texts,plan,note,redacted_at}'::text[])::text FROM bot_versions v WHERE number = $1";
    Ok(sqlx::query_scalar(sql).bind(number).fetch_one(pool).await?)
}

const REDACTED: &str = "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.version.redacted'";

/// AC-BOT-5 : le texte et la note partent pour de bon ; numéro, langues, auteur, date et empreintes restent, avec une
/// ligne d'audit. La version ne revient plus en ligne et ne s'exporte plus. Rejoué : sans effet, sans clé.
#[tokio::test]
async fn ac_p5_t3_redaction_keeps_digest_blocks_restore() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    assert_eq!(rollback(&pool, 4, 1).await?, 3);
    let (rest, others) = (rest_of(&pool, 2).await?, (copy_of(&pool, 1).await?, copy_of(&pool, 3).await?));
    assert_eq!(redact(&pool, 2).await?, Ok(()));
    let (texts, plan, note, at): (String, String, String, i64) = sqlx::query_as(
        "SELECT texts, plan, note, (extract(epoch FROM redacted_at) * 1000000)::bigint FROM bot_versions WHERE number = 2",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((texts.as_str(), plan.as_str(), note.as_str(), at), ("", "", "", NOW));
    assert_eq!(rest_of(&pool, 2).await?, rest);
    assert_eq!((copy_of(&pool, 1).await?, copy_of(&pool, 3).await?), others);
    let sql = "SELECT count(*) FROM audit.audit_log WHERE action = 'bot.version.redacted' AND actor_id = $1::uuid
               AND details = jsonb_build_object('version', 2, 'content',
                   (SELECT encode(content_digest, 'hex') FROM bot_versions WHERE number = 2))";
    assert_eq!(sqlx::query_scalar::<_, i64>(sql).bind(ADMIN).fetch_one(&pool).await?, 1);

    assert_eq!(rollback(&pool, 5, 2).await, Err(BotStoreError::Redacted));
    let of = ExportOf::Version(2);
    let session = sign(&pool, ADMIN, ReauthPurpose::BotExport(of)).await?;
    let admin = can_administer_bot(&testkit::active_principal(AgentId::parse(ADMIN)?, Role::Admin)?)?;
    let key = BotKey { session: &session, token: &TOKEN };
    let sent = bot_exchange::export(&mut *pool.acquire().await?, &admin, key, of, now()?).await;
    assert_eq!(sent, Err(BotStoreError::Redacted));

    assert_eq!(redact_as(&pool, None, 2).await?, Ok(()));
    assert_eq!(count(&pool, REDACTED).await?, 1);
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions").await?, 3);
    Ok(())
}

/// Refus sans rien effacer : version désignée (en marche ou arrêtée), version inconnue, clé absente ou signée pour une
/// autre version, compte qui n'est plus administrateur.
#[tokio::test]
async fn ac_p5_t3_redaction_refused() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let kept = (copy_of(&pool, 1).await?, copy_of(&pool, 2).await?);
    for state in ["running", "stopped"] {
        sqlx::query("UPDATE bot_live SET state = $1").bind(state).execute(&pool).await?;
        assert_eq!(redact(&pool, 2).await?, Err(BotStoreError::StillLive), "{state}");
    }
    for unknown in [0, 3, u64::MAX] {
        assert_eq!(redact(&pool, unknown).await?, Err(BotStoreError::NoVersion), "{unknown}");
    }
    let other = Some(ReauthPurpose::BotRedact(2));
    let export = Some(ReauthPurpose::BotExport(ExportOf::Version(1)));
    for signed in [None, other, export] {
        assert_eq!(redact_as(&pool, signed, 1).await?, Err(BotStoreError::KeyRequired), "{signed:?}");
    }
    sqlx::query("UPDATE agents SET role = 'agent' WHERE id = $1::uuid").bind(ADMIN).execute(&pool).await?;
    assert_eq!(redact(&pool, 1).await?, Err(BotStoreError::Denied));
    assert_eq!((copy_of(&pool, 1).await?, copy_of(&pool, 2).await?), kept);
    assert_eq!(count(&pool, REDACTED).await?, 0);
    Ok(())
}

/// AC-BOT-5 : le rôle SQL de l'application n'a que le caviardage. Ni un autre texte, ni la version désignée, ni une
/// version déjà caviardée, ni un retour en arrière du caviardage, ni une autre colonne.
#[tokio::test]
async fn ac_p5_t3_version_changes_only_by_redaction() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let mut conn = pool.acquire().await?;
    let refused = Some(INSUFFICIENT_PRIVILEGE.to_owned());
    for sql in [
        "UPDATE bot_versions SET texts = '{}' WHERE number = 1",
        "UPDATE bot_versions SET note = '' WHERE number = 1",
        "UPDATE bot_versions SET texts = '', plan = '', note = '' WHERE number = 1",
        "UPDATE bot_versions SET texts = '', plan = '', note = '', redacted_at = now() WHERE number = 2",
        "UPDATE bot_versions SET content_digest = sha256('x') WHERE number = 1",
        "UPDATE bot_versions SET created_at = now() WHERE number = 1",
        "DELETE FROM bot_versions WHERE number = 1",
    ] {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, refused, "{sql}");
    }
    // Une date de caviardage sans effacer chaque texte : la table la refuse, quel que soit le rôle.
    for sql in [
        "UPDATE bot_versions SET plan = '', note = '', redacted_at = now() WHERE number = 1",
        "UPDATE bot_versions SET texts = '', plan = 'x', note = '', redacted_at = now() WHERE number = 1",
        "UPDATE bot_versions SET texts = '', plan = '', note = 'x', redacted_at = now() WHERE number = 1",
    ] {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, Some(CHECK_VIOLATION.to_owned()), "{sql}");
    }
    drop(conn);
    assert_eq!(redact(&pool, 1).await?, Ok(()));
    let mut conn = pool.acquire().await?;
    for sql in [
        "UPDATE bot_versions SET redacted_at = now() + interval '1 day' WHERE number = 1",
        "UPDATE bot_versions SET texts = '{}', redacted_at = NULL WHERE number = 1",
    ] {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, refused, "{sql}");
    }
    Ok(())
}

/// La dernière mise en ligne caviardée ne bloque ni le retour ni ses marques : les changements en attente la remplacent,
/// et un geste fait depuis est marqué lui aussi, rien ne repart sans être vu.
#[tokio::test]
async fn ac_p5_t3_rollback_after_last_publication_redacted() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    assert_eq!(rollback(&pool, 4, 1).await?, 3);
    assert_eq!(rollback(&pool, 5, 2).await?, 4);
    assert_eq!(marked(&pool).await?, Vec::<i64>::new());
    rename(&pool, 6, 1, "Divers").await?;
    assert_eq!(redact(&pool, 2).await?, Ok(()));
    assert_eq!(rollback(&pool, 7, 3).await?, 5);
    let marks: Vec<(i64, String, Option<i16>)> =
        sqlx::query_as("SELECT version, change, button FROM bot_discarded ORDER BY id").fetch_all(&pool).await?;
    let button = |rank| (5, "text".to_owned(), Some(rank));
    assert_eq!(marks, [button(0), button(1), (5, "response".to_owned(), None)]);
    assert_eq!(publish(&pool, 8).await, Err(BotStoreError::Discarded));
    for id in marked(&pool).await? {
        assert_eq!(confirm(&pool, id).await, Ok(()));
    }
    assert_eq!(publish(&pool, 9).await, Ok(6));
    Ok(())
}

/// La version d'un retour caviardée depuis : son texte ne sert plus à « annuler », la marque se confirme et la mise en
/// ligne reprend.
#[tokio::test]
async fn ac_p5_t3_marks_survive_redacted_return() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    assert_eq!(rollback(&pool, 4, 1).await?, 3);
    let response = mark_of(&pool, "response").await?;
    assert_eq!(confirm(&pool, mark_of(&pool, "text").await?).await, Ok(()));
    let soon = BlockKind::Message { text: testkit::bot::message(&[fr()?], "Bientôt.")?, next: BlockId::new(4).ok() };
    edit(&pool, 5, 3, soon).await?;
    assert_eq!(publish(&pool, 6).await, Ok(4));
    assert_eq!(redact(&pool, 3).await?, Ok(()));
    edit(&pool, 7, 3, BlockKind::Answer(ResponseId::parse(R1)?)).await?;
    assert_eq!(publish(&pool, 8).await, Err(BotStoreError::Discarded));
    assert_eq!(undo_response(&pool, response, 2, &allowed()?).await?, Err(BotStoreError::NoUndo));
    assert_eq!(confirm(&pool, response).await, Ok(()));
    assert_eq!(publish(&pool, 9).await, Ok(5));
    Ok(())
}

/// Une réponse retirée des changements en attente, mais citée par la version remise, reste marquée quand la dernière mise
/// en ligne est caviardée : la relier ne remet pas en ligne son texte de la bibliothèque sans qu'on le voie.
#[tokio::test]
async fn ac_p5_t3_unlinked_response_marked_after_redaction() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    assert_eq!(rollback(&pool, 4, 1).await?, 3);
    assert_eq!(rollback(&pool, 5, 2).await?, 4);
    let soon = BlockKind::Message { text: testkit::bot::message(&[fr()?], "Bientôt.")?, next: BlockId::new(4).ok() };
    edit(&pool, 6, 3, soon).await?;
    assert_eq!(redact(&pool, 2).await?, Ok(()));
    assert_eq!(rollback(&pool, 7, 3).await?, 5);
    let response = mark_of(&pool, "response").await?;
    for id in marked(&pool).await?.into_iter().filter(|id| *id != response) {
        assert_eq!(confirm(&pool, id).await, Ok(()));
    }
    edit(&pool, 8, 3, BlockKind::Answer(ResponseId::parse(R1)?)).await?;
    assert_eq!(publish(&pool, 9).await, Err(BotStoreError::Discarded));
    Ok(())
}

/// Un retour arrière en attente pendant le caviardage de sa version la voit caviardée : il ne recopie pas les textes
/// lus avant.
#[tokio::test]
async fn ac_p5_t3_rollback_waits_for_redaction() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let admin = can_administer_bot(&testkit::active_principal(AgentId::parse(ADMIN)?, Role::Admin)?)?;
    let session = sign(&pool, ADMIN, ReauthPurpose::BotRedact(1)).await?;
    let mut hold = pool.begin().await?;
    sqlx::query("SELECT id FROM bot_live WHERE id = 1 FOR UPDATE").execute(&mut *hold).await?;
    let p = pool.clone();
    let returning = tokio::spawn(async move { rollback(&p, 4, 1).await });
    testkit::db::wait_for_locks(&pool, 1).await?;
    let key = BotKey { session: &session, token: &TOKEN };
    assert_eq!(bot_redact::redact(&mut hold, &admin, key, 1, now()?).await, Ok(()));
    hold.commit().await?;
    assert_eq!(returning.await?, Err(BotStoreError::Redacted));
    assert_eq!(count(&pool, "SELECT count(*) FROM bot_versions").await?, 2);
    Ok(())
}

/// Dernière mise en ligne caviardée : une réponse dont la bibliothèque a déjà le texte remis n'est pas marquée, ni sa
/// traduction dans une langue que le bot ne sert pas.
#[tokio::test]
async fn ac_p5_t3_redacted_publication_marks_served_languages() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    assert_eq!(rollback(&pool, 4, 1).await?, 3);
    assert_eq!(rollback(&pool, 5, 2).await?, 4);
    revise(&pool, 3, "Voir [l'aide](lien:1).").await?;
    sqlx::query(
        "INSERT INTO response_revisions (response_id, lang, revision, body, body_links, author_id, created_at,
                                         source_fr_revision)
         VALUES ($1::uuid, 'ar', 1, 'نص.', '[]', $2::uuid, now(), 3)",
    )
    .bind(R1)
    .bind(KB)
    .execute(&pool)
    .await?;
    assert_eq!(redact(&pool, 2).await?, Ok(()));
    assert_eq!(rollback(&pool, 6, 3).await?, 5);
    let changes: Vec<String> = sqlx::query_scalar("SELECT change FROM bot_discarded").fetch_all(&pool).await?;
    assert_eq!(changes, ["text"]);
    Ok(())
}

const IMAGE: &str = "0193b5f0-0000-7000-8000-0000000000e1";

/// F-BOT-15 : une image reste tant qu'une version la montre, même plus en ligne ; un retour arrière la relie à la version
/// qu'il crée. Le caviardage de la dernière qui la montre la libère.
#[tokio::test]
async fn ac_p5_t15_image_kept_while_version_cites_it() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    testkit::bot::stored_image(&pool, IMAGE, KB, b"copie", NOW).await?;
    let due = now()?.checked_add(limits::ARTICLE_IMAGE_UNUSED_AFTER)?;
    let purged = async || store::article_images::purge_unused(&pool, due).await;
    let linked = async || -> R<Vec<i64>> {
        let sql = "SELECT version FROM bot_version_images WHERE image_id = $1::uuid ORDER BY version";
        Ok(sqlx::query_scalar(sql).bind(IMAGE).fetch_all(&pool).await?)
    };
    let act = async |n: u32, gesture: GraphOp| -> R {
        let mut conn = pool.acquire().await?;
        let draft = bot::draft(&mut conn).await?.ok_or("aucun changement")?;
        bot::apply(&mut conn, &editor()?, op(n)?, draft.revision(), gesture, now()?).await?;
        Ok(())
    };
    let image = testkit::bot::image(&[fr()?], IMAGE, "Écran d'accueil", 2)?;
    act(50, GraphOp::NewBlock { flow: FlowId::new(1)?, kind: image }).await?;
    let start = |to| {
        Ok::<_, Box<dyn std::error::Error>>(GraphOp::Link {
            from: BlockId::new(1)?,
            exit: 0,
            to: Some(BlockId::new(to)?),
        })
    };
    act(51, start(5)?).await?;
    assert_eq!(publish(&pool, 52).await, Ok(3));
    act(53, start(2)?).await?;
    act(54, GraphOp::RemoveBlock { id: BlockId::new(5)? }).await?;
    assert_eq!(publish(&pool, 55).await, Ok(4));
    assert_eq!((purged().await?, linked().await?), (0, vec![3]), "ancienne version");
    assert_eq!(rollback(&pool, 56, 3).await, Ok(5));
    assert_eq!(redact(&pool, 3).await?, Ok(()));
    assert_eq!((purged().await?, linked().await?), (0, vec![5]), "version remise en ligne");
    assert_eq!(rollback(&pool, 57, 4).await, Ok(6));
    assert_eq!(purged().await?, 0);
    let mut conn = pool.acquire().await?;
    for sql in ["DELETE FROM bot_version_images", "DELETE FROM article_images"] {
        assert!(as_role(&mut conn, "app_rw", sql).await?.is_some(), "{sql}");
    }
    drop(conn);
    assert_eq!(redact(&pool, 5).await?, Ok(()));
    assert_eq!((linked().await?, purged().await?), (vec![], 1), "plus aucune version");
    Ok(())
}

/// La page qui propose un retour montre les deux contenus, l'empreinte à signer et si une deuxième personne est demandée,
/// comme le retour lui-même.
#[tokio::test]
async fn ac_p5_t6_rollback_page_shows_both_versions() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let reader = can_follow_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::Agent)?)?;
    let links = allowed()?;
    let look = async |target: u64, second, links: &AllowedLinks| -> R<Option<bot_rollback::Proposal>> {
        let mut conn = pool.acquire().await?;
        Ok(bot_rollback::propose(&mut conn, &reader, target, Rules { allowed: links, second }, now()?).await?)
    };
    use SecondPersonPolicy::{Always, Never, Risky};
    for none in [0, 2, 3, u64::MAX] {
        assert_eq!(look(none, Risky, &links).await?, None, "{none}");
    }
    let found = look(1, Risky, &links).await?.ok_or("rien")?;
    assert_eq!((found.live, found.second, found.link_refused, found.approvals.len()), (2, false, false, 0));
    let (Shown::Content(before), Shown::Content(after)) = (&found.before, &found.after) else {
        return Err("illisible".into());
    };
    assert_eq!(after.digest, digest_of(&pool, 1).await?);
    assert_eq!(before.digest, digest_of(&pool, 2).await?);
    for (policy, asked) in [(Never, false), (Always, true)] {
        assert_eq!(look(1, policy, &links).await?.ok_or("rien")?.second, asked, "{policy:?}");
    }
    assert!(look(1, Risky, &AllowedLinks::default()).await?.ok_or("rien")?.link_refused);

    // Une version de plus : la première n'est plus celle juste avant.
    assert_eq!(rollback(&pool, 5, 1).await?, 3);
    assert_eq!(look(1, Risky, &links).await?.map(|p| (p.live, p.second)), Some((3, true)));
    assert_eq!(look(1, Never, &links).await?.map(|p| p.second), Some(false));
    assert_eq!(look(2, Risky, &links).await?.map(|p| p.second), Some(false));
    let approver = can_publish_bot(&testkit::active_principal(AgentId::parse(ADMIN)?, Role::Admin)?)?;
    let seen = digest_of(&pool, 1).await?;
    let session = sign(&pool, ADMIN, ReauthPurpose::BotApprove(seen)).await?;
    let key = BotKey { session: &session, token: &TOKEN };
    bot_approval::approve(&mut *pool.acquire().await?, &approver, key, (seen, live(&pool).await?), now()?).await?;
    let given = look(1, Risky, &links).await?.ok_or("rien")?.approvals;
    assert_eq!(given.iter().map(|a| (a.by.to_string(), a.counts)).collect::<Vec<_>>(), [(ADMIN.to_owned(), true)]);

    // Textes réécrits en base : dit illisible, sans empreinte à signer.
    sqlx::raw_sql("ALTER TABLE bot_versions DISABLE TRIGGER USER; UPDATE bot_versions SET note = 'x' WHERE number = 1")
        .execute(&pool)
        .await?;
    let found = look(1, Risky, &links).await?.ok_or("rien")?;
    assert_eq!((found.after, found.approvals), (Shown::Unreadable, vec![]));
    Ok(())
}

/// La page de relecture liste exactement les écarts que la mise en ligne refuserait dans ces langues : ni ceux déjà
/// annulés, ni le texte d'une réponse que ce contenu ne montre pas.
#[tokio::test]
async fn ac_p5_t6_page_lists_what_blocks_after_a_return() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let reader = can_follow_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::Agent)?)?;
    let listed = async |served: &[Locale]| -> R<Vec<(String, Option<u32>)>> {
        let mut conn = pool.acquire().await?;
        let links = allowed()?;
        let found =
            bot_proposal::propose(&mut conn, &reader, (Some(served), &[]), &links, now()?).await?.ok_or("rien")?;
        assert!(found.discarded.iter().all(|w| w.undo), "tout se reprend");
        Ok(found.discarded.into_iter().map(|w| (w.mark.change, w.revision)).collect())
    };
    let (fr, en) = (fr()?, Locale::parse("en")?);
    assert_eq!(listed(&[fr]).await?, []);
    assert_eq!(rollback(&pool, 5, 1).await?, 3);
    let (text, response) = (("text".to_owned(), None), ("response".to_owned(), Some(2)));
    assert_eq!(listed(&[fr]).await?, [text.clone(), response.clone()]);
    // Sans le français, le texte de la réponse ne se montre pas ; celui du bot reste.
    assert_eq!(listed(&[en]).await?, [text]);
    rename(&pool, 6, 0, "Mot de passe oublié").await?;
    assert_eq!(listed(&[fr]).await?.len(), 2, "corrigé n'est pas annulé");
    let mark = mark_of(&pool, "text").await?;
    let revision = bot::draft(&mut *pool.acquire().await?).await?.ok_or("rien")?.revision();
    bot_rollback::undo(&mut *pool.acquire().await?, &editor()?, op(7)?, mark, revision, now()?).await?;
    assert_eq!(listed(&[fr]).await?, [response]);
    assert_eq!(undo_response(&pool, mark_of(&pool, "response").await?, 2, &allowed()?).await?, Ok(3));
    assert_eq!(listed(&[fr]).await?, []);
    assert_eq!(publish(&pool, 8).await?, 4);
    Ok(())
}

/// Une autre version mise en ligne depuis la page : le retour l'effacerait sans que personne l'ait vu, il est refusé.
#[tokio::test]
async fn ac_p5_t6_rollback_needs_the_version_shown() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    let seen = digest_of(&pool, 1).await?;
    let links = allowed()?;
    for (shown, said) in [(3, Err(BotStoreError::Changed)), (2, Ok(3))] {
        let ask = Rollback { op: op(20)?, target: 1, live: shown, seen, note: Message::parse("Retour.")? };
        let session = sign(&pool, KB, ReauthPurpose::BotRollback(seen)).await?;
        let key = BotKey { session: &session, token: &TOKEN };
        let mut conn = pool.acquire().await?;
        let done = bot_rollback::rollback(&mut conn, None, &publisher()?, key, ask, rules(&links), now()?).await;
        assert_eq!(done, said, "{shown}");
    }
    Ok(())
}

/// Un texte écarté puis repris, dont le bloc est remanié ensuite : il bloque de nouveau, sans rien à reprendre.
#[tokio::test]
async fn ac_p5_t6_reshaped_block_has_nothing_to_take_back() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    setup(&pool).await?;
    assert_eq!(rollback(&pool, 5, 1).await?, 3);
    let text = mark_of(&pool, "text").await?;
    let revision = bot::draft(&mut *pool.acquire().await?).await?.ok_or("rien")?.revision();
    bot_rollback::undo(&mut *pool.acquire().await?, &editor()?, op(7)?, text, revision, now()?).await?;
    let block: i64 =
        sqlx::query_scalar("SELECT block FROM bot_discarded WHERE id = $1").bind(text).fetch_one(&pool).await?;
    edit(&pool, 8, u32::try_from(block)?, BlockKind::Team).await?;
    let reader = can_follow_bot(&testkit::active_principal(AgentId::parse(KB)?, Role::Agent)?)?;
    let (served, links) = ([fr()?], allowed()?);
    let mut conn = pool.acquire().await?;
    let page = bot_proposal::propose(&mut conn, &reader, (Some(&served), &[]), &links, now()?).await?.ok_or("rien")?;
    assert_eq!(page.discarded.iter().find(|w| w.mark.id == text).map(|w| w.undo), Some(false));

    // La version en ligne ne se lit plus : la page le dit, au lieu d'une panne.
    sqlx::raw_sql(
        "ALTER TABLE bot_versions DISABLE TRIGGER USER; UPDATE bot_versions SET texts = '{}' WHERE number = 3",
    )
    .execute(&pool)
    .await?;
    let page = bot_proposal::propose(&mut conn, &reader, (Some(&served), &[]), &links, now()?).await?.ok_or("rien")?;
    assert_eq!((page.ready, page.discarded), (bot_proposal::Ready::Unreadable, vec![]));
    Ok(())
}
