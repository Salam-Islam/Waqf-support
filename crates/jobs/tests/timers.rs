//! P2-T4a : réveil des demandes reportées. Avant, « Reporter » n'avait aucun réveil : sans nouveau message du
//! demandeur, la demande restait reportée pour toujours. Base jetable, connexions en `app_rw` comme l'application.

use domain::authz::can_assign;
use domain::decide::{Command, State, decide};
use domain::role::Role;
use domain::{AgentId, ConversationId, Timestamp, limits};
use jobs::timers::{Woken, wake_batch};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::conversation::{Change, PgRepo};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const AGENT: &str = "0190a8f0-0000-7000-8000-00000000000a";
const NOW: i64 = 1_796_205_600_000_000; // 2026-12-02 10:00 UTC

fn at(offset_s: i64) -> TestResult<Timestamp> {
    Ok(Timestamp::from_unix_micros(NOW + offset_s * 1_000_000)?)
}

/// Le dépôt tel que l'application le voit : chaque connexion agit en `app_rw`.
async fn app_repo(pool: &PgPool) -> TestResult<PgRepo> {
    let app = PgPoolOptions::new()
        .after_connect(|conn, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE app_rw").execute(conn).await?;
                Ok(())
            })
        })
        .connect_with((*pool.connect_options()).clone())
        .await?;
    Ok(PgRepo::new(app))
}

async fn agent(pool: &PgPool) -> TestResult<AgentId> {
    sqlx::query(
        "INSERT INTO agents (id, email, display_name, role) VALUES ($1::uuid, 'a@example.org', 'Agent', 'agent')",
    )
    .bind(AGENT)
    .execute(pool)
    .await?;
    Ok(AgentId::parse(AGENT)?)
}

/// Une conversation ouverte, reportée par l'agent jusqu'à `until_s` secondes après `NOW`.
async fn snoozed(pool: &PgPool, repo: &PgRepo, agent: AgentId, until_s: i64) -> TestResult<ConversationId> {
    let id: String = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since)
         SELECT id, 'email', 'open', now() FROM c RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    let id = ConversationId::parse(&id)?;
    let state = State::Opened(Box::new(repo.load(id).await?.ok_or("conversation absente")?));
    let cap = can_assign(&testkit::active_principal(agent, Role::Agent)?)?;
    let decided = decide(&state, Command::Snooze { cap, until: at(until_s)? }, at(0)?)?;
    repo.commit(Change { decided: &decided, now: at(0)?, outbox: &[], audit: None }).await?;
    Ok(id)
}

async fn status(pool: &PgPool, id: ConversationId) -> TestResult<String> {
    Ok(sqlx::query_scalar("SELECT status::text FROM conversations WHERE id = $1::uuid")
        .bind(id.to_string())
        .fetch_one(pool)
        .await?)
}

/// Fait échouer toute écriture de la conversation `id` avec le code d'erreur `sqlstate` (déclencheur d'essai).
async fn break_updates(pool: &PgPool, id: ConversationId, sqlstate: &str) -> TestResult {
    for statement in [
        "CREATE TABLE test_broken (id uuid PRIMARY KEY, code text NOT NULL)",
        "GRANT SELECT ON test_broken TO app_rw",
        "CREATE FUNCTION refuse_update() RETURNS trigger LANGUAGE plpgsql AS $$
         DECLARE refused text;
         BEGIN
             SELECT code INTO refused FROM test_broken WHERE id = OLD.id;
             IF refused IS NOT NULL THEN RAISE EXCEPTION 'essai' USING ERRCODE = refused; END IF;
             RETURN NEW;
         END $$",
        "CREATE TRIGGER refuse_update BEFORE UPDATE ON conversations FOR EACH ROW EXECUTE FUNCTION refuse_update()",
    ] {
        sqlx::query(statement).execute(pool).await?;
    }
    sqlx::query("INSERT INTO test_broken (id, code) VALUES ($1::uuid, $2)")
        .bind(id.to_string())
        .bind(sqlstate)
        .execute(pool)
        .await?;
    Ok(())
}

#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p2_t4_snoozed_conversation_reopens_when_due(pool: PgPool) -> TestResult {
    let repo = app_repo(&pool).await?;
    let agent = agent(&pool).await?;
    let id = snoozed(&pool, &repo, agent, 3600).await?;

    assert_eq!(wake_batch(&repo, at(3599)?).await?, Woken::default(), "une seconde avant l'échéance : rien");
    assert_eq!(status(&pool, id).await?, "snoozed");

    assert_eq!(wake_batch(&repo, at(3600)?).await?, Woken { woken: 1, failed: 0 });
    assert_eq!(status(&pool, id).await?, "open");
    let (kind, actor, version): (String, String, i64) = sqlx::query_as(
        "SELECT e.type, e.actor_kind, c.version FROM conversation_events e JOIN conversations c ON c.id = e.conversation_id
         ORDER BY e.at DESC, e.id DESC LIMIT 1",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((kind.as_str(), actor.as_str(), version), ("StatusChanged", "system", 2), "réveil au nom du système");

    assert_eq!(wake_batch(&repo, at(7200)?).await?, Woken::default(), "déjà réveillée : rien à refaire");
    Ok(())
}

/// Une demande reportée, puis réveillée à la main, résolue ou reportée plus loin avant l'échéance d'origine n'est pas
/// touchée ; le lot est borné et commence par l'échéance la plus ancienne.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p2_t4_wake_takes_only_due_snoozed_oldest_first(pool: PgPool) -> TestResult {
    let repo = app_repo(&pool).await?;
    let agent = agent(&pool).await?;
    let later = snoozed(&pool, &repo, agent, 200).await?;
    let first = snoozed(&pool, &repo, agent, 100).await?;
    let not_due = snoozed(&pool, &repo, agent, 900).await?;
    let unsnoozed = snoozed(&pool, &repo, agent, 50).await?;
    let state = State::Opened(Box::new(repo.load(unsnoozed).await?.ok_or("conversation absente")?));
    let cap = can_assign(&testkit::active_principal(agent, Role::Agent)?)?;
    let decided = decide(&state, Command::Unsnooze { cap }, at(10)?)?;
    repo.commit(Change { decided: &decided, now: at(10)?, outbox: &[], audit: None }).await?;

    assert_eq!(repo.due_snoozed(at(300)?, 1).await?, [first], "borné, la plus ancienne échéance d'abord");
    assert_eq!(repo.due_snoozed(at(300)?, 10).await?, [first, later]);
    assert_eq!(wake_batch(&repo, at(300)?).await?, Woken { woken: 2, failed: 0 });
    assert_eq!(status(&pool, not_due).await?, "snoozed");
    Ok(())
}

/// Une conversation que la base refuse d'écrire ne bloque pas le réveil des suivantes.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p2_t4_wake_continues_after_one_refused_write(pool: PgPool) -> TestResult {
    let repo = app_repo(&pool).await?;
    let agent = agent(&pool).await?;
    let broken = snoozed(&pool, &repo, agent, 100).await?;
    let healthy = snoozed(&pool, &repo, agent, 200).await?;
    break_updates(&pool, broken, "P0001").await?;
    assert_eq!(wake_batch(&repo, at(300)?).await?, Woken { woken: 1, failed: 1 });
    assert_eq!((status(&pool, broken).await?, status(&pool, healthy).await?), ("snoozed".into(), "open".into()));
    Ok(())
}

/// Base en panne au milieu du lot (classe 08, connexion) : le lot s'arrête au lieu d'attendre un délai par conversation.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p2_t4_wake_stops_on_database_outage(pool: PgPool) -> TestResult {
    let repo = app_repo(&pool).await?;
    let agent = agent(&pool).await?;
    let broken = snoozed(&pool, &repo, agent, 100).await?;
    let healthy = snoozed(&pool, &repo, agent, 200).await?;
    break_updates(&pool, broken, "08006").await?;
    let stopped = wake_batch(&repo, at(300)?).await;
    assert!(stopped.as_ref().is_err_and(store::conversation::RepoError::is_outage), "{stopped:?}");
    assert_eq!(status(&pool, healthy).await?, "snoozed", "rien n'est tenté après la panne");
    Ok(())
}

/// Pause simulée : note les délais demandés et demande l'arrêt à la première.
struct StopAtFirst(Vec<std::time::Duration>);

impl jobs::reception::Pause for StopAtFirst {
    fn pause(&mut self, delay: std::time::Duration) -> impl std::future::Future<Output = bool> + Send {
        self.0.push(delay);
        std::future::ready(false)
    }
}

/// La boucle lit l'heure de l'horloge injectée, réveille, puis attend `WAKE_POLL_INTERVAL` et s'arrête sur demande.
#[sqlx::test(migrations = "../store/migrations")]
async fn ac_p2_t4_wake_worker_runs_until_stop(pool: PgPool) -> TestResult {
    let repo = app_repo(&pool).await?;
    let agent = agent(&pool).await?;
    let id = snoozed(&pool, &repo, agent, 3600).await?;
    let clock = testkit::FakeClock::new(at(3600)?);
    let mut pause = StopAtFirst(Vec::new());
    jobs::timers::run(&repo, &clock, &mut pause).await;
    assert_eq!(status(&pool, id).await?, "open");
    assert_eq!(pause.0, [limits::WAKE_POLL_INTERVAL]);
    Ok(())
}
