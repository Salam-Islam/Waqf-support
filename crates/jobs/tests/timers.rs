//! P2-T4a : réveil des demandes reportées. Avant, « Reporter » n'avait aucun réveil : sans nouveau message du
//! demandeur, la demande restait reportée pour toujours. Base jetable, connexions en `app_rw` comme l'application.

mod support;

use domain::authz::can_assign;
use domain::decide::{Command, State, decide};
use domain::role::Role;
use domain::service_settings::ServiceSettings;
use domain::sla::{AutoClose, AutoDelays};
use domain::{AgentId, ConversationId, Timestamp, limits};
use jobs::timers::{Aged, Woken, auto_status_pass, wake_pass};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::conversation::{Change, PgRepo};
use store::service_settings::Live;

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

#[tokio::test]
async fn ac_p2_t4_snoozed_conversation_reopens_when_due() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let agent = agent(&pool).await?;
    let id = snoozed(&pool, &repo, agent, 3600).await?;

    assert_eq!(wake_pass(&repo, at(3599)?, 100).await?, Woken::default(), "une seconde avant l'échéance : rien");
    assert_eq!(status(&pool, id).await?, "snoozed");

    assert_eq!(wake_pass(&repo, at(3600)?, 100).await?, Woken { woken: 1, failed: 0 });
    assert_eq!(status(&pool, id).await?, "open");
    let (kind, actor, version): (String, String, i64) = sqlx::query_as(
        "SELECT e.type, e.actor_kind, c.version FROM conversation_events e JOIN conversations c ON c.id = e.conversation_id
         ORDER BY e.at DESC, e.id DESC LIMIT 1",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((kind.as_str(), actor.as_str(), version), ("StatusChanged", "system", 2), "réveil au nom du système");

    assert_eq!(wake_pass(&repo, at(7200)?, 100).await?, Woken::default(), "déjà réveillée : rien à refaire");
    Ok(())
}

/// Une demande reportée puis réveillée à la main, ou dont l'échéance n'est pas passée, n'est pas touchée
/// (l'ordre et les pages de la lecture sont testés dans `store`, `ac_p2_t4_due_snoozed_pages_oldest_first`).
#[tokio::test]
async fn ac_p2_t4_wake_leaves_undue_and_unsnoozed_alone() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let agent = agent(&pool).await?;
    snoozed(&pool, &repo, agent, 200).await?;
    snoozed(&pool, &repo, agent, 100).await?;
    let not_due = snoozed(&pool, &repo, agent, 900).await?;
    let unsnoozed = snoozed(&pool, &repo, agent, 50).await?;
    let state = State::Opened(Box::new(repo.load(unsnoozed).await?.ok_or("conversation absente")?));
    let cap = can_assign(&testkit::active_principal(agent, Role::Agent)?)?;
    let decided = decide(&state, Command::Unsnooze { cap }, at(10)?)?;
    repo.commit(Change { decided: &decided, now: at(10)?, outbox: &[], audit: None }).await?;

    assert_eq!(wake_pass(&repo, at(300)?, 100).await?, Woken { woken: 2, failed: 0 });
    assert_eq!(status(&pool, not_due).await?, "snoozed");
    Ok(())
}

/// Une conversation que la base refuse d'écrire ne bloque pas le réveil des suivantes.
#[tokio::test]
async fn ac_p2_t4_wake_continues_after_one_refused_write() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let agent = agent(&pool).await?;
    let broken = snoozed(&pool, &repo, agent, 100).await?;
    let healthy = snoozed(&pool, &repo, agent, 200).await?;
    break_updates(&pool, broken, "P0001").await?;
    assert_eq!(wake_pass(&repo, at(300)?, 100).await?, Woken { woken: 1, failed: 1 });
    assert_eq!((status(&pool, broken).await?, status(&pool, healthy).await?), ("snoozed".into(), "open".into()));
    Ok(())
}

/// Base en panne au milieu du lot (classe 08, connexion) : le lot s'arrête au lieu d'attendre un délai par conversation.
#[tokio::test]
async fn ac_p2_t4_wake_stops_on_database_outage() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let agent = agent(&pool).await?;
    let broken = snoozed(&pool, &repo, agent, 100).await?;
    let healthy = snoozed(&pool, &repo, agent, 200).await?;
    break_updates(&pool, broken, "08006").await?;
    let stopped = wake_pass(&repo, at(300)?, 100).await;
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
#[tokio::test]
async fn ac_p2_t4_wake_worker_runs_until_stop() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let agent = agent(&pool).await?;
    let id = snoozed(&pool, &repo, agent, 3600).await?;
    // L'heure vient de l'horloge injectée, pas de la machine (dont l'heure réelle est bien après l'échéance).
    let early = testkit::FakeClock::new(at(3599)?);
    jobs::timers::run(&repo, &early, &mut StopAtFirst(Vec::new())).await;
    assert_eq!(status(&pool, id).await?, "snoozed");
    let clock = testkit::FakeClock::new(at(3600)?);
    let mut pause = StopAtFirst(Vec::new());
    jobs::timers::run(&repo, &clock, &mut pause).await;
    assert_eq!(status(&pool, id).await?, "open");
    assert_eq!(pause.0, [limits::WAKE_POLL_INTERVAL]);
    Ok(())
}

/// P2-T19 : le passage qui réveille une demande écrit sa ligne, avec le nombre de demandes réveillées ; le passage
/// d'après, qui n'a plus rien à réveiller, n'écrit rien.
#[tokio::test]
async fn ac_p2_t19_wake_pass_writes_its_line() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let agent = agent(&pool).await?;
    snoozed(&pool, &repo, agent, 3600).await?;
    let clock = testkit::FakeClock::new(at(3600)?);
    let (capture, _guard) = support::Capture::install();
    jobs::timers::run(&repo, &clock, &mut StopAtSecond(0)).await;
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 1, "reveil")]);
    Ok(())
}

/// Audit du 22 déc. 2026 (D-4, S1) : dans la minute, les demandes d'un compte désactivé ou passé observateur reviennent
/// dans « Non assignées », au nom du système ; une demande résolue y revient si elle se rouvre. Celles d'un agent actif
/// ne bougent pas. Compté dans la ligne « passage ».
#[tokio::test]
async fn ac_p1_t11_orphaned_requests_released() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let assigned = |role: &'static str, status: &'static str| {
        let pool = pool.clone();
        async move {
            let id: String = sqlx::query_scalar(
                "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id),
                      a AS (INSERT INTO agents (email, display_name, role)
                            VALUES (gen_random_uuid() || '@example.org', 'X', $1::agent_role) RETURNING id)
                 INSERT INTO conversations (contact_id, channel, status, status_since, status_by_kind, assignee_id)
                 SELECT c.id, 'email', $2::conv_status, now(), CASE WHEN $2 = 'resolved' THEN 'system' END, a.id
                 FROM c, a RETURNING id::text",
            )
            .bind(role)
            .bind(status)
            .fetch_one(&pool)
            .await?;
            Ok::<_, Box<dyn std::error::Error>>(id)
        }
    };
    let assignee = |id: String| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Option<String>>("SELECT assignee_id::text FROM conversations WHERE id = $1::uuid")
                .bind(id)
                .fetch_one(&pool)
                .await
        }
    };
    let (gone, viewer) = (assigned("agent", "open").await?, assigned("viewer", "open").await?);
    let (kept, resolved) = (assigned("agent", "open").await?, assigned("agent", "resolved").await?);
    let disable = "UPDATE agents SET disabled_at = now() WHERE id IN
                     (SELECT assignee_id FROM conversations WHERE id = ANY($1::uuid[]))";
    sqlx::query(disable).bind(vec![gone.clone(), resolved.clone()]).execute(&pool).await?;
    let clock = testkit::FakeClock::new(at(0)?);
    let (capture, _guard) = support::Capture::install();
    jobs::timers::run(&repo, &clock, &mut StopAtSecond(0)).await;
    assert_eq!((assignee(gone.clone()).await?, assignee(viewer).await?), (None, None));
    assert!(assignee(kept).await?.is_some() && assignee(resolved.clone()).await?.is_some());
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 2, "reveil")]);
    let (kind, actor): (String, String) =
        sqlx::query_as("SELECT type, actor_kind FROM conversation_events WHERE conversation_id = $1::uuid")
            .bind(gone)
            .fetch_one(&pool)
            .await?;
    assert_eq!((kind.as_str(), actor.as_str()), ("Unassigned", "system"));
    // Le demandeur réécrit : la demande résolue se rouvre, puis est libérée au passage suivant.
    sqlx::query("UPDATE conversations SET status = 'open', status_by_kind = NULL WHERE id = $1::uuid")
        .bind(&resolved)
        .execute(&pool)
        .await?;
    jobs::timers::run(&repo, &clock, &mut StopAtFirst(Vec::new())).await;
    assert_eq!(assignee(resolved).await?, None);
    Ok(())
}

/// Pause simulée : compte les passages, laisse faire le premier et arrête au second.
struct StopAtSecond(u8);

impl jobs::reception::Pause for StopAtSecond {
    fn pause(&mut self, _delay: std::time::Duration) -> impl std::future::Future<Output = bool> + Send {
        self.0 += 1;
        std::future::ready(self.0 < 2)
    }
}

/// Une panne de base ne tue pas la boucle : elle attend, puis refait un passage.
#[tokio::test]
async fn ac_p2_t4_wake_worker_survives_database_outage() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let agent = agent(&pool).await?;
    let id = snoozed(&pool, &repo, agent, 100).await?;
    break_updates(&pool, id, "08006").await?;
    let mut pause = StopAtSecond(0);
    jobs::timers::run(&repo, &testkit::FakeClock::new(at(300)?), &mut pause).await;
    assert_eq!((pause.0, status(&pool, id).await?), (2, "snoozed".into()), "deux passages malgré la panne");
    Ok(())
}

/// Une ligne que l'application ne sait plus lire (ici : plus d'étiquettes que la limite) est comptée en échec et ne
/// retient pas les suivantes, même quand les demandes en échec remplissent toute une page en tête de liste.
#[tokio::test]
async fn ac_p2_t4_wake_unreadable_or_refused_never_starve_the_next() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let agent = agent(&pool).await?;
    let unreadable = snoozed(&pool, &repo, agent, 100).await?;
    let refused = snoozed(&pool, &repo, agent, 110).await?;
    let healthy = snoozed(&pool, &repo, agent, 200).await?;
    for n in 0..=limits::MAX_TAGS_PER_CONVERSATION {
        sqlx::query(
            "WITH t AS (INSERT INTO tags (slug, label, color)
                        VALUES ('t' || $2::text, '{\"fr\":\"a\",\"ar\":\"a\",\"en\":\"a\"}', '#000000') RETURNING id)
             INSERT INTO conversation_tags (conversation_id, tag_id) SELECT $1::uuid, id FROM t",
        )
        .bind(unreadable.to_string())
        .bind(i64::try_from(n)?)
        .execute(&pool)
        .await?;
    }
    break_updates(&pool, refused, "P0001").await?;
    // Page de 2 : les deux demandes en échec la remplissent ; la troisième vient à la page suivante du même passage.
    assert_eq!(wake_pass(&repo, at(300)?, 2).await?, Woken { woken: 1, failed: 2 });
    assert_eq!(status(&pool, healthy).await?, "open");
    assert_eq!(wake_pass(&repo, at(300)?, 2).await?, Woken { woken: 0, failed: 2 }, "retentées au passage suivant");
    Ok(())
}

/// Verrou occupé (55P03) : ce n'est pas un échec, la demande sera revue au passage suivant.
#[tokio::test]
async fn ac_p2_t4_wake_skips_busy_conversation_without_failure() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let agent = agent(&pool).await?;
    let busy = snoozed(&pool, &repo, agent, 100).await?;
    let healthy = snoozed(&pool, &repo, agent, 200).await?;
    break_updates(&pool, busy, "55P03").await?;
    assert_eq!(wake_pass(&repo, at(300)?, 100).await?, Woken { woken: 1, failed: 0 });
    assert_eq!((status(&pool, busy).await?, status(&pool, healthy).await?), ("snoozed".into(), "open".into()));
    Ok(())
}

/// Un agent écrit sur la demande entre la lecture et l'écriture du réveil : sa décision l'emporte, sans échec compté.
#[tokio::test]
async fn ac_p2_t4_wake_yields_to_concurrent_agent_write() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let agent = agent(&pool).await?;
    let id = snoozed(&pool, &repo, agent, 100).await?;
    // L'« agent » tient le verrou de la ligne ; le réveil lit la version, puis attend ce verrou pour écrire.
    let mut held = pool.begin().await?;
    sqlx::query("SELECT 1 FROM conversations WHERE id = $1::uuid FOR UPDATE")
        .bind(id.to_string())
        .execute(&mut *held)
        .await?;
    let waker = {
        let (repo, now) = (repo.clone(), at(300)?);
        tokio::spawn(async move { wake_pass(&repo, now, 100).await })
    };
    // Attendre que le réveil soit vraiment bloqué sur ce verrou, dans **cette** base (chaque test a la sienne ; un
    // compte sur tout le serveur verrait les verrous des tests voisins et lâcherait trop tôt).
    let mut blocked = false;
    for _ in 0..500 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(&pool)
        .await?;
        if waiting > 0 {
            blocked = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(blocked, "le réveil n'a jamais attendu le verrou de la ligne");
    sqlx::query("UPDATE conversations SET version = version + 1 WHERE id = $1::uuid")
        .bind(id.to_string())
        .execute(&mut *held)
        .await?;
    held.commit().await?;
    assert_eq!(waker.await??, Woken::default(), "version périmée : ni réveil ni échec");
    assert_eq!(status(&pool, id).await?, "snoozed");
    Ok(())
}

/// P2-T4 : une demande dans le statut `status` (`pending`, ou `resolved` par le système) depuis `since_s` secondes après
/// `NOW`, insérée par le superutilisateur (version 0).
async fn aged(pool: &PgPool, status: &str, since_s: i64) -> TestResult<ConversationId> {
    let id: String = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since, status_by_kind)
         SELECT id, 'email', $1::conv_status, 'epoch'::timestamptz + $2 * interval '1 microsecond',
                CASE WHEN $1 = 'resolved' THEN 'system' END
         FROM c RETURNING id::text",
    )
    .bind(status)
    .bind(at(since_s)?.as_unix_micros())
    .fetch_one(pool)
    .await?;
    Ok(ConversationId::parse(&id)?)
}

const HOUR_S: i64 = 3600;

/// Le dernier événement écrit (type, auteur) et la version de la demande.
async fn last_event(pool: &PgPool) -> TestResult<(String, String, i64)> {
    Ok(sqlx::query_as(
        "SELECT e.type, e.actor_kind, c.version FROM conversation_events e JOIN conversations c ON c.id = e.conversation_id
         ORDER BY e.at DESC, e.id DESC LIMIT 1",
    )
    .fetch_one(pool)
    .await?)
}

/// AC-CONV-2 : avec une horloge simulée, une seconde avant les 168 h rien ne change ; à 168 h la demande en attente
/// passe à Résolue au nom du système, sans rien envoyer ; le passage suivant n'a plus rien à faire.
#[tokio::test]
async fn ac_p2_t4_pending_resolved_after_168_hours() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let id = aged(&pool, "pending", 0).await?;

    assert_eq!(
        auto_status_pass(&repo, at(168 * HOUR_S - 1)?, 100, AutoClose::On, AutoDelays::default()).await?,
        Aged::default(),
        "juste avant"
    );
    assert_eq!(status(&pool, id).await?, "pending");

    assert_eq!(
        auto_status_pass(&repo, at(168 * HOUR_S)?, 100, AutoClose::On, AutoDelays::default()).await?,
        Aged { resolved: 1, closed: 0, failed: 0 }
    );
    assert_eq!(status(&pool, id).await?, "resolved");
    assert_eq!(last_event(&pool).await?, ("StatusChanged".into(), "system".into(), 1), "au nom du système");
    let outbox: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox").fetch_one(&pool).await?;
    assert_eq!(outbox, 0, "aucun email ne part à l'auto-résolution");

    assert_eq!(
        auto_status_pass(&repo, at(169 * HOUR_S)?, 100, AutoClose::On, AutoDelays::default()).await?,
        Aged::default(),
        "rejoué : rien à refaire"
    );
    Ok(())
}

/// F-CONV-4 : une demande résolue passe à Fermée à 720 h, pas une seconde avant.
#[tokio::test]
async fn ac_p2_t4_resolved_closed_after_720_hours() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let id = aged(&pool, "resolved", 0).await?;

    assert_eq!(
        auto_status_pass(&repo, at(720 * HOUR_S - 1)?, 100, AutoClose::On, AutoDelays::default()).await?,
        Aged::default(),
        "juste avant"
    );
    assert_eq!(status(&pool, id).await?, "resolved");

    assert_eq!(
        auto_status_pass(&repo, at(720 * HOUR_S)?, 100, AutoClose::On, AutoDelays::default()).await?,
        Aged { resolved: 0, closed: 1, failed: 0 }
    );
    assert_eq!(status(&pool, id).await?, "closed");
    assert_eq!(last_event(&pool).await?, ("StatusChanged".into(), "system".into(), 1), "au nom du système");
    Ok(())
}

/// Une demande en attente et une résolue, toutes deux dues, dans le même passage ; une demande ouverte n'est pas touchée.
#[tokio::test]
async fn ac_p2_t4_auto_status_leaves_open_alone() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let pending = aged(&pool, "pending", 0).await?;
    let resolved = aged(&pool, "resolved", 0).await?;
    let open = aged(&pool, "open", 0).await?;

    let done = auto_status_pass(&repo, at(720 * HOUR_S)?, 100, AutoClose::On, AutoDelays::default()).await?;
    assert_eq!(done, Aged { resolved: 1, closed: 1, failed: 0 });
    assert_eq!(
        (status(&pool, pending).await?, status(&pool, resolved).await?, status(&pool, open).await?),
        ("resolved".into(), "closed".into(), "open".into())
    );
    Ok(())
}

/// Une demande que la base refuse d'écrire est comptée en échec et ne retient pas les suivantes.
#[tokio::test]
async fn ac_p2_t4_auto_status_continues_after_one_refused_write() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let broken = aged(&pool, "pending", 0).await?;
    let healthy = aged(&pool, "pending", 10).await?;
    let broken_resolved = aged(&pool, "resolved", 0).await?;
    break_updates(&pool, broken, "P0001").await?;
    sqlx::query("INSERT INTO test_broken (id, code) VALUES ($1::uuid, 'P0001')")
        .bind(broken_resolved.to_string())
        .execute(&pool)
        .await?;
    let done = auto_status_pass(&repo, at(720 * HOUR_S)?, 100, AutoClose::On, AutoDelays::default()).await?;
    assert_eq!(done, Aged { resolved: 1, closed: 0, failed: 2 }, "un échec par phase, les deux comptés");
    assert_eq!((status(&pool, broken).await?, status(&pool, healthy).await?), ("pending".into(), "resolved".into()));
    assert_eq!(status(&pool, broken_resolved).await?, "resolved");
    Ok(())
}

/// Base en panne : le passage s'arrête et le dit.
#[tokio::test]
async fn ac_p2_t4_auto_status_stops_on_database_outage() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let broken = aged(&pool, "resolved", 0).await?;
    break_updates(&pool, broken, "08006").await?;
    let stopped = auto_status_pass(&repo, at(800 * HOUR_S)?, 100, AutoClose::On, AutoDelays::default()).await;
    assert!(stopped.as_ref().is_err_and(store::conversation::RepoError::is_outage), "{stopped:?}");
    Ok(())
}

/// Le contact répond entre la lecture et l'écriture de l'auto-résolution : son message (nouvelle version, demande
/// rouverte) l'emporte, sans échec compté.
#[tokio::test]
async fn ac_p2_t4_auto_resolve_yields_to_contact_message() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let id = aged(&pool, "pending", 0).await?;
    let mut held = pool.begin().await?;
    sqlx::query("SELECT 1 FROM conversations WHERE id = $1::uuid FOR UPDATE")
        .bind(id.to_string())
        .execute(&mut *held)
        .await?;
    let resolver = {
        let (repo, now) = (repo.clone(), at(168 * HOUR_S)?);
        tokio::spawn(async move { auto_status_pass(&repo, now, 100, AutoClose::On, AutoDelays::default()).await })
    };
    let mut blocked = false;
    for _ in 0..500 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(&pool)
        .await?;
        if waiting > 0 {
            blocked = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(blocked, "l'auto-résolution n'a jamais attendu le verrou de la ligne");
    sqlx::query("UPDATE conversations SET status = 'open', version = version + 1 WHERE id = $1::uuid")
        .bind(id.to_string())
        .execute(&mut *held)
        .await?;
    held.commit().await?;
    assert_eq!(resolver.await??, Aged::default(), "version périmée : ni résolution ni échec");
    assert_eq!(status(&pool, id).await?, "open");
    Ok(())
}

/// La boucle `echeances` lit l'heure de l'horloge injectée, applique les échéances, écrit sa ligne de passage (une
/// demande résolue et une fermée : 2), puis attend `WAKE_POLL_INTERVAL` et s'arrête sur demande.
#[tokio::test]
async fn ac_p2_t4_auto_status_worker_runs_until_stop() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let pending = aged(&pool, "pending", 0).await?;
    let resolved = aged(&pool, "resolved", 0).await?;
    let early = testkit::FakeClock::new(at(168 * HOUR_S - 1)?);
    // Clôture allumée par la configuration du serveur : rien n'est enregistré dans l'application.
    let live = Live::new(ServiceSettings { close: AutoClose::On, ..ServiceSettings::default() });
    jobs::timers::run_auto_status(&repo, &pool, &live, &early, &mut StopAtFirst(Vec::new())).await;
    assert_eq!(status(&pool, pending).await?, "pending");
    let clock = testkit::FakeClock::new(at(720 * HOUR_S)?);
    let mut pause = StopAtFirst(Vec::new());
    let (capture, _guard) = support::Capture::install();
    jobs::timers::run_auto_status(&repo, &pool, &live, &clock, &mut pause).await;
    assert_eq!((status(&pool, pending).await?, status(&pool, resolved).await?), ("resolved".into(), "closed".into()));
    assert_eq!(pause.0, [limits::WAKE_POLL_INTERVAL]);
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 2, "echeances")]);
    Ok(())
}

/// P2-T12a : la tâche `echeances` met en file l'avis « délai proche » (objectif par défaut 24 h, avis à 6 h de la fin),
/// avec les objectifs des réglages, et le compte dans sa ligne de passage.
#[tokio::test]
async fn ac_p2_t12_deadline_task_enqueues_the_warning() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let agent = agent(&pool).await?;
    sqlx::query(
        "WITH c AS (INSERT INTO contacts DEFAULT VALUES RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since, assignee_id, created_at)
         SELECT id, 'email', 'open', now(), $1::uuid, 'epoch'::timestamptz + $2 * interval '1 microsecond' FROM c",
    )
    .bind(agent.to_string())
    .bind(NOW)
    .execute(&pool)
    .await?;
    let live = Live::new(ServiceSettings::default());
    let clock = testkit::FakeClock::new(at(18 * HOUR_S)?);
    let (capture, _guard) = support::Capture::install();
    jobs::timers::run_auto_status(&repo, &pool, &live, &clock, &mut StopAtFirst(Vec::new())).await;
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 1, "echeances")]);
    let queued: i64 =
        sqlx::query_scalar("SELECT count(*) FROM outbox WHERE kind = 'notify_agent'").fetch_one(&pool).await?;
    assert_eq!(queued, 1);
    Ok(())
}

/// P2-T8a : chaque passage relit les réglages. Ceux de l'application remplacent ceux du serveur, et les écrans les
/// reçoivent ; illisibles, rien n'est fermé ni résolu.
#[tokio::test]
async fn ac_p2_t8a_deadlines_follow_the_saved_settings() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let pending = aged(&pool, "pending", 0).await?;
    let resolved = aged(&pool, "resolved", 0).await?;
    let server = ServiceSettings { close: AutoClose::On, ..ServiceSettings::default() };
    let clock = testkit::FakeClock::new(at(721 * HOUR_S)?);
    let closed = testkit::db::fresh().await?;
    closed.0.close().await;
    let live = Live::new(server);
    let (capture, _guard) = support::Capture::install();
    jobs::timers::run_auto_status(&repo, &closed.0, &live, &clock, &mut StopAtFirst(Vec::new())).await;
    assert_eq!(capture.passes(), [support::pass_line("WARN", "failed", 0, "echeances")]);
    let both =
        async || Ok::<_, Box<dyn std::error::Error>>((status(&pool, pending).await?, status(&pool, resolved).await?));
    assert_eq!(both().await?, ("pending".into(), "resolved".into()));

    sqlx::query("UPDATE service_settings SET auto_close_hours = 0, raw_days = 0, sent_file_days = 0")
        .execute(&pool)
        .await?;
    jobs::timers::run_auto_status(&repo, &pool, &live, &clock, &mut StopAtFirst(Vec::new())).await;
    assert_eq!(both().await?, ("resolved".into(), "resolved".into()), "clôture éteinte dans l'application");
    assert_eq!(live.get().close, AutoClose::Off, "relu pour les écrans");
    sqlx::query("UPDATE service_settings SET auto_close_hours = 168").execute(&pool).await?;
    jobs::timers::run_auto_status(&repo, &pool, &live, &clock, &mut StopAtFirst(Vec::new())).await;
    assert_eq!(status(&pool, resolved).await?, "closed");
    Ok(())
}

/// P2-T8a : « jamais » enregistré pendant un passage arrête les clôtures à la page suivante ; un réglage illisible
/// (sous le plancher) ne ferme et ne résout rien.
#[tokio::test]
async fn ac_p2_t8a_closing_stops_within_a_pass_and_on_unreadable_settings() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    for _ in 0..=limits::WAKE_BATCH_MAX {
        aged(&pool, "resolved", 0).await?;
    }
    let closed = async || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM conversations WHERE status = 'closed'")
            .fetch_one(&pool)
            .await
    };
    for sql in [
        "ALTER TABLE service_settings DROP CONSTRAINT service_settings_auto_close_hours_check",
        "UPDATE service_settings SET auto_close_hours = 1, raw_days = 0, sent_file_days = 0",
        "CREATE FUNCTION never() RETURNS trigger LANGUAGE plpgsql AS
         'BEGIN UPDATE service_settings SET auto_close_hours = 0; RETURN NEW; END'",
        "CREATE TRIGGER never AFTER UPDATE ON conversations FOR EACH ROW EXECUTE FUNCTION never()",
    ] {
        sqlx::query(sql).execute(&pool).await?;
    }
    let live = Live::new(ServiceSettings { close: AutoClose::On, ..ServiceSettings::default() });
    let clock = testkit::FakeClock::new(at(721 * HOUR_S)?);
    let (capture, _guard) = support::Capture::install();
    jobs::timers::run_auto_status(&repo, &pool, &live, &clock, &mut StopAtFirst(Vec::new())).await;
    assert_eq!(capture.passes(), [support::pass_line("WARN", "failed", 0, "echeances")]);
    assert_eq!(closed().await?, 0);
    sqlx::query("UPDATE service_settings SET auto_close_hours = 168").execute(&pool).await?;
    jobs::timers::run_auto_status(&repo, &pool, &live, &clock, &mut StopAtFirst(Vec::new())).await;
    assert_eq!(closed().await?, i64::from(limits::WAKE_BATCH_MAX), "une page, puis plus rien");
    Ok(())
}

/// Un message reçu dans la demande `id`, `at_s` secondes après `NOW`, classé `category` (`email_meta`, rangé en
/// indésirable s'il est `spam`).
async fn inbound(pool: &PgPool, id: ConversationId, at_s: i64, category: &str) -> TestResult {
    sqlx::query(
        "WITH m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
                    SELECT id, 'inbound', contact_id, 'x', 'epoch'::timestamptz + $2 * interval '1 microsecond'
                    FROM conversations WHERE id = $1::uuid RETURNING id)
         INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category, from_junk)
         SELECT id, sha256(convert_to(id::text, 'UTF8')), sha256(convert_to(id::text || 'brut', 'UTF8')),
                'contact@example.org', '{}', $3, $3 = 'spam'
         FROM m",
    )
    .bind(id.to_string())
    .bind(at(at_s)?.as_unix_micros())
    .bind(category)
    .execute(pool)
    .await?;
    Ok(())
}

/// Revue de la PR 275 : un message du contact entré sans rouvrir (vrai retour rangé en indésirable, rebond de notre
/// réponse) après le début de « en attente » ou de « résolue » empêche l'échéance : un agent doit le voir. Une
/// auto-réponse reconnue à ses en-têtes ne compte pas (AC-MAIL-IN-3), ni un message plus ancien que le statut.
#[tokio::test]
async fn ac_p2_t4_auto_resolve_skips_when_inbound_since_pending() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let junk = aged(&pool, "pending", 0).await?;
    inbound(&pool, junk, 3600, "spam").await?;
    let bounced = aged(&pool, "pending", 0).await?;
    inbound(&pool, bounced, 60, "bounce").await?;
    let away = aged(&pool, "pending", 0).await?;
    inbound(&pool, away, -60, "human").await?;
    inbound(&pool, away, 60, "auto_reply_header").await?;
    // Avis de non-remise d'un accusé : aucun geste attendu (P1-T16c).
    inbound(&pool, away, 90, "ack_bounce").await?;
    let resolved_junk = aged(&pool, "resolved", 0).await?;
    inbound(&pool, resolved_junk, 60, "spam").await?;

    let done = auto_status_pass(&repo, at(720 * HOUR_S)?, 100, AutoClose::On, AutoDelays::default()).await?;
    assert_eq!(done, Aged { resolved: 1, closed: 0, failed: 0 });
    assert_eq!((status(&pool, junk).await?, status(&pool, bounced).await?), ("pending".into(), "pending".into()));
    assert_eq!(status(&pool, away).await?, "resolved", "auto-réponse et message ancien ne retiennent pas");
    assert_eq!(status(&pool, resolved_junk).await?, "resolved", "pas de clôture non plus");
    Ok(())
}

/// Revue de la PR 275 : l'auto-clôture (irréversible) est éteinte tant que la configuration ne l'allume pas ; une
/// demande résolue depuis 721 h reste résolue, l'auto-résolution marche toujours.
#[tokio::test]
async fn ac_p2_t4_auto_close_off_keeps_resolved() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let resolved = aged(&pool, "resolved", 0).await?;
    let pending = aged(&pool, "pending", 0).await?;
    let done = auto_status_pass(&repo, at(721 * HOUR_S)?, 100, AutoClose::Off, AutoDelays::default()).await?;
    assert_eq!(done, Aged { resolved: 1, closed: 0, failed: 0 });
    assert_eq!((status(&pool, resolved).await?, status(&pool, pending).await?), ("resolved".into(), "resolved".into()));
    Ok(())
}

/// Sens inverse de la course : l'auto-résolution passe d'abord, puis la réception rattache un message du contact à la
/// demande résolue, qui redevient Ouverte.
#[tokio::test]
async fn ac_p2_t4_contact_message_reopens_after_auto_resolve() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let id = aged(&pool, "pending", 0).await?;
    auto_status_pass(&repo, at(168 * HOUR_S)?, 100, AutoClose::On, AutoDelays::default()).await?;
    assert_eq!(status(&pool, id).await?, "resolved");
    let state = State::Opened(Box::new(repo.load(id).await?.ok_or("conversation absente")?));
    let cap = domain::authz::CanIngest::for_reception_job();
    let decided = decide(&state, Command::ReceiveMessage { cap }, at(169 * HOUR_S)?)?;
    repo.commit(Change { decided: &decided, now: at(169 * HOUR_S)?, outbox: &[], audit: None }).await?;
    assert_eq!(status(&pool, id).await?, "open");
    Ok(())
}

/// P2-T4c (F-CONV-4 « configurable ») : avec 48 h et 336 h réglées, la tâche suit le réglage et non les défauts.
#[tokio::test]
async fn ac_p2_t4_auto_status_uses_configured_delays() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    let pending = aged(&pool, "pending", 0).await?;
    let resolved = aged(&pool, "resolved", 0).await?;
    let delays = AutoDelays::from_hours(48, 336)?;
    let early = auto_status_pass(&repo, at(48 * HOUR_S - 1)?, 100, AutoClose::On, delays).await?;
    assert_eq!(early, Aged::default(), "juste avant les 48 h réglées");
    let done = auto_status_pass(&repo, at(48 * HOUR_S)?, 100, AutoClose::On, delays).await?;
    assert_eq!(done, Aged { resolved: 1, closed: 0, failed: 0 });
    assert_eq!(status(&pool, pending).await?, "resolved");
    let done = auto_status_pass(&repo, at(336 * HOUR_S)?, 100, AutoClose::On, delays).await?;
    assert_eq!(done, Aged { resolved: 0, closed: 1, failed: 0 }, "336 h réglées, bien avant les 720 h par défaut");
    assert_eq!(status(&pool, resolved).await?, "closed");
    Ok(())
}

/// P4-T5 (F-KB-3) : le passage met en file le rappel des articles à relire et le compte.
#[tokio::test]
async fn ac_p4_t5_deadlines_pass_queues_the_review_reminder() -> TestResult {
    let (pool, _db) = testkit::db::fresh().await?;
    let repo = app_repo(&pool).await?;
    sqlx::raw_sql(
        "INSERT INTO agents (id, email, display_name, role) VALUES
           ('0190a8f0-0000-7000-8000-00000000000b', 'admin@example.org', 'Admin', 'admin'),
           ('0190a8f0-0000-7000-8000-00000000000c', 'owner@example.org', 'Owner', 'owner');
         INSERT INTO kb_collections (id, slug, titles, position)
           VALUES ('018f0000-0000-7000-8000-0000000000c1', 'debuter', '{\"fr\": \"Débuter\"}', 1);
         INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, author_id, updated_at)
           VALUES ('018f0000-0000-7000-8000-0000000000a1', '018f0000-0000-7000-8000-0000000000c1',
                   '018f0000-0000-7000-8000-0000000000a1', 'fr', 'heure', 'Heure', 'Texte',
                   '0190a8f0-0000-7000-8000-00000000000b', now());
         INSERT INTO article_versions (article_id, number, title, body_md, author_id, created_at)
           VALUES ('018f0000-0000-7000-8000-0000000000a1', 1, 'Heure', 'Texte', '0190a8f0-0000-7000-8000-00000000000b', now());
         UPDATE articles SET live_version = 1, last_reviewed_at = to_timestamp(0);",
    )
    .execute(&pool)
    .await?;
    let clock = testkit::FakeClock::new(at(0)?);
    let live = Live::new(ServiceSettings::default());
    let (capture, _guard) = support::Capture::install();
    jobs::timers::run_auto_status(&repo, &pool, &live, &clock, &mut StopAtFirst(Vec::new())).await;
    assert_eq!(capture.passes(), [support::pass_line("INFO", "ok", 2, "echeances")]);
    // P2-T40a : la tâche relit le réglage. « Jamais » : plus aucun rappel, même à la période suivante.
    let queued = async || sqlx::query_scalar::<_, i64>("SELECT count(*) FROM outbox").fetch_one(&pool).await;
    let later = testkit::FakeClock::new(at(0)?.checked_add(domain::limits::KB_REVIEW_REMINDER_EVERY)?);
    for (days, total) in [(0, 2), (182, 4)] {
        sqlx::query("UPDATE service_settings SET article_review_days = $1").bind(days).execute(&pool).await?;
        jobs::timers::run_auto_status(&repo, &pool, &live, &later, &mut StopAtFirst(Vec::new())).await;
        assert_eq!(queued().await?, total, "{days} jours");
    }
    Ok(())
}
