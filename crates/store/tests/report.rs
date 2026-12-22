//! P2-T6a : chiffres de priorité 1 (SPEC F-REPORT-1, AC-REPORT-1, AC-REPORT-2, AC-REPORT-7), lus avec le rôle `app_ro`
//! sur un jeu de données construit. Données inventées : aucun texte, aucune adresse.

use std::time::{Duration, Instant};

use domain::authz::CanIngest;
use domain::decide::{Command, State, decide};
use domain::report::{Period, Targets, WeekFigures};
use domain::{ConversationId, Timestamp};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use store::conversation::{Change, PgRepo};
use store::report::{self, ReportError};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const HOUR: i64 = 3_600_000_000;
const DAY: i64 = 24 * HOUR;
/// Lundi 7 décembre 2026, 0 h UTC.
const M: i64 = 1_796_601_600_000_000;

async fn ro(pool: &PgPool) -> R<PgPool> {
    let options = pool.connect_options().as_ref().clone().options([("role", "app_ro")]);
    Ok(PgPoolOptions::new().max_connections(2).connect_with(options).await?)
}

fn targets() -> Targets {
    Targets { first_response: Duration::from_hours(24), resolution: Duration::from_hours(72) }
}

/// Les `weeks` semaines entières qui finissent au lundi `M + 7 jours` (exclu).
fn period(weeks: u8) -> R<Period> {
    Ok(Period::ending_before(Timestamp::from_unix_micros(M + 7 * DAY + HOUR)?, weeks)?)
}

/// Une demande ouverte à `created` (microsecondes), par ce canal ; parcours du bot non vide si `via_bot`. Statut
/// courant `open` : `event` le change.
async fn conv(pool: &PgPool, created: i64, channel: &str, via_bot: bool, language: Option<&str>) -> R<String> {
    let id: String = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES (NULL) RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since, created_at, bot_path, language)
         SELECT c.id, $2::conv_channel, 'open', t, t, CASE WHEN $3 THEN ARRAY['n1'] ELSE '{}' END, $4
         FROM c, (SELECT 'epoch'::timestamptz + $1 * interval '1 microsecond' AS t) AS s
         RETURNING id::text",
    )
    .bind(created)
    .bind(channel)
    .bind(via_bot)
    .bind(language)
    .fetch_one(pool)
    .await?;
    Ok(id)
}

/// Fait du journal : réponse envoyée (`status` vide) ou changement de statut, et le statut courant qui va avec.
async fn event(pool: &PgPool, id: &str, at: i64, status: &str, by: Option<&str>) -> R {
    change(pool, id, at, status, by, None).await
}

/// `agent` : auteur d'une résolution par un agent (la table exige l'auteur du statut courant).
async fn change(pool: &PgPool, id: &str, at: i64, status: &str, by: Option<&str>, agent: Option<&str>) -> R {
    let (kind, payload) = if status.is_empty() {
        ("PublicReplySent", serde_json::json!({ "message_id": "0190a8f0-0000-7000-8000-000000000001" }))
    } else {
        ("StatusChanged", serde_json::json!({ "status": status, "since_us": at, "by_kind": by }))
    };
    sqlx::query(
        "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
         VALUES ($1::uuid, $2, $3::jsonb, 'system', 'epoch'::timestamptz + $4 * interval '1 microsecond')",
    )
    .bind(id)
    .bind(kind)
    .bind(payload.to_string())
    .bind(at)
    .execute(pool)
    .await?;
    if !status.is_empty() {
        sqlx::query(
            "UPDATE conversations SET status = $2::conv_status,
                    status_since = 'epoch'::timestamptz + $3 * interval '1 microsecond',
                    snoozed_until = CASE WHEN $2 = 'snoozed' THEN now() + interval '7 days' END,
                    status_by_kind = $4, status_by_agent = $5::uuid
             WHERE id = $1::uuid",
        )
        .bind(id)
        .bind(status)
        .bind(at)
        .bind(by)
        .bind(agent)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// Résolution par un agent inventé.
async fn resolve_by_agent(pool: &PgPool, id: &str, at: i64) -> R {
    let agent: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role)
         VALUES (gen_random_uuid()::text || '@example.org', 'A', 'agent') RETURNING id::text",
    )
    .fetch_one(pool)
    .await?;
    change(pool, id, at, "resolved", Some("agent"), Some(&agent)).await
}

/// Passage à « ouverte » ou « reportée » par `actor` (`agent` ou `system`, comme l'écrit l'application) ; `until` :
/// fin du report, dans le journal comme dans la ligne.
async fn moved(pool: &PgPool, id: &str, at: i64, status: &str, actor: &str, until: Option<i64>) -> R {
    let payload = serde_json::json!({ "status": status, "since_us": at, "until_us": until, "by_kind": null });
    sqlx::query(
        "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
         VALUES ($1::uuid, 'StatusChanged', $2::jsonb, $3, 'epoch'::timestamptz + $4 * interval '1 microsecond')",
    )
    .bind(id)
    .bind(payload.to_string())
    .bind(actor)
    .bind(at)
    .execute(pool)
    .await?;
    sqlx::query(
        "UPDATE conversations SET status = $2::conv_status,
                status_since = 'epoch'::timestamptz + $3 * interval '1 microsecond',
                snoozed_until = 'epoch'::timestamptz + $4 * interval '1 microsecond',
                status_by_kind = NULL, status_by_agent = NULL
         WHERE id = $1::uuid",
    )
    .bind(id)
    .bind(status)
    .bind(at)
    .bind(until)
    .execute(pool)
    .await?;
    Ok(())
}

async fn figures(pool: &PgPool, weeks: u8) -> R<Vec<WeekFigures>> {
    let ro = ro(pool).await?;
    Ok(report::weekly(&ro, &period(weeks)?, &targets()).await?)
}

/// AC-REPORT-1 : volume, tendance, stock par âge, délais médian et p90, part dans l'objectif, semaine par semaine.
#[tokio::test]
async fn ac_p2_t6a_weekly_figures_match_dataset() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let w1 = M - 7 * DAY;
    // Semaine 1.
    let a = conv(&pool, w1 + HOUR, "email", false, Some("fr")).await?;
    event(&pool, &a, w1 + 3 * HOUR, "", None).await?;
    resolve_by_agent(&pool, &a, w1 + 31 * HOUR).await?;
    let b = conv(&pool, w1 + 2 * HOUR, "widget", true, None).await?;
    event(&pool, &b, w1 + 32 * HOUR, "", None).await?;
    conv(&pool, M - HOUR, "email", false, None).await?;
    // Avant la période : comptées dans la tendance.
    conv(&pool, M - 20 * DAY, "email", false, None).await?;
    let f = conv(&pool, M - 30 * DAY, "email", false, None).await?;
    event(&pool, &f, M + DAY, "resolved", Some("system")).await?;
    // Semaine 2.
    let c = conv(&pool, M + HOUR, "bot", false, Some("ar")).await?;
    event(&pool, &c, M + 2 * HOUR, "", None).await?;
    event(&pool, &c, M + 2 * HOUR, "pending", None).await?;
    let e = conv(&pool, M + 2 * HOUR, "email", false, None).await?;
    resolve_by_agent(&pool, &e, M + 74 * HOUR).await?;
    let k = conv(&pool, M, "email", false, None).await?;
    resolve_by_agent(&pool, &k, M + 4 * DAY).await?;
    let g = conv(&pool, M + 3 * DAY, "email", false, None).await?;
    event(&pool, &g, M + 3 * DAY + HOUR, "snoozed", None).await?;
    conv(&pool, M + 6 * DAY, "email", false, None).await?;
    conv(&pool, M + 2 * DAY, "email", false, None).await?;
    // Après la période : ignorée.
    conv(&pool, M + 7 * DAY, "email", false, None).await?;

    let [one, two]: [WeekFigures; 2] = figures(&pool, 2).await?.try_into().map_err(|_| "deux semaines")?;
    let h = Duration::from_hours;
    let r = &one.received;
    assert_eq!((r.total, r.previous_weeks_total, r.from_bot), (3, 2, 1));
    assert_eq!(r.by_language.get(&Some("fr".into())), Some(&1));
    let s = one.stock;
    assert_eq!((s.open_under_3_days, s.open_3_to_7_days, s.open_over_7_days, s.pending, s.snoozed), (1, 1, 2, 0, 0));
    let d = one.first_response;
    assert_eq!((d.count, d.median, d.p90, d.within_target), (2, Some(h(2)), Some(h(30)), 1));
    let d = one.resolution;
    assert_eq!((d.count, d.median, d.p90, d.within_target), (1, Some(h(30)), Some(h(30)), 1));
    assert_eq!((one.resolved_by_system, one.reopened), (0, 0));

    let r = &two.received;
    assert_eq!((r.total, r.previous_weeks_total, r.from_bot), (6, 5, 1));
    assert_eq!(r.by_language.get(&Some("ar".into())), Some(&1));
    let s = two.stock;
    assert_eq!((s.open_under_3_days, s.open_3_to_7_days, s.open_over_7_days, s.pending, s.snoozed), (1, 1, 3, 1, 1));
    let d = two.first_response;
    assert_eq!((d.count, d.median, d.p90, d.within_target), (1, Some(h(1)), Some(h(1)), 1));
    let d = two.resolution;
    assert_eq!((d.count, d.median, d.p90, d.within_target), (2, Some(h(72)), Some(h(96)), 1));
    assert_eq!((two.resolved_by_system, two.reopened), (1, 0));
    Ok(())
}

/// AC-REPORT-2 : une demande résolue par le système est comptée à part, hors du délai de résolution.
#[tokio::test]
async fn ac_p2_t6a_auto_resolved_counted_apart() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let auto = conv(&pool, M - 8 * DAY, "email", false, None).await?;
    event(&pool, &auto, M + HOUR, "resolved", Some("system")).await?;
    let team = conv(&pool, M, "email", false, None).await?;
    resolve_by_agent(&pool, &team, M + 5 * HOUR).await?;
    let [week]: [WeekFigures; 1] = figures(&pool, 1).await?.try_into().map_err(|_| "une semaine")?;
    assert_eq!((week.resolution.count, week.resolved_by_system), (1, 1));
    assert_eq!(
        (week.resolution.median, week.resolution.p90),
        (Some(Duration::from_hours(5)), Some(Duration::from_hours(5)))
    );
    Ok(())
}

/// AC-REPORT-2 : rouverte deux fois dans les 7 jours, une seule réouverture ; rouverte au 8ᵉ jour, aucune ; une nouvelle
/// demande liée par `previous_conversation_id` dans les 7 jours en est une.
#[tokio::test]
async fn ac_p2_t6a_reopen_within_7_days_counted_once() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let twice = conv(&pool, M, "email", false, None).await?;
    resolve_by_agent(&pool, &twice, M + HOUR).await?;
    writes(&pool, &twice, M + DAY).await?;
    resolve_by_agent(&pool, &twice, M + 2 * DAY).await?;
    writes(&pool, &twice, M + 3 * DAY).await?;
    let late = conv(&pool, M, "email", false, None).await?;
    resolve_by_agent(&pool, &late, M + HOUR).await?;
    writes(&pool, &late, M + HOUR + 7 * DAY + 1).await?;
    let linked = conv(&pool, M, "email", false, None).await?;
    resolve_by_agent(&pool, &linked, M + HOUR).await?;
    let next = conv(&pool, M + 2 * DAY, "email", false, None).await?;
    sqlx::query("UPDATE conversations SET previous_conversation_id = $1::uuid WHERE id = $2::uuid")
        .bind(&linked)
        .bind(&next)
        .execute(&pool)
        .await?;
    let [week]: [WeekFigures; 1] = figures(&pool, 1).await?.try_into().map_err(|_| "une semaine")?;
    assert_eq!((week.resolution.count, week.reopened), (3, 2));
    Ok(())
}

/// Relecture de la PR 305 : résolue par le système avant la période, revenue, puis résolue par un agent dans la
/// période : la résolution de l'agent compte, depuis l'ouverture. Résolue par le système dans la période après une
/// résolution par un agent la semaine d'avant : comptée à part, sans délai.
#[tokio::test]
async fn ac_p2_t6a_team_resolution_after_auto_resolution_counted() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let back = conv(&pool, M - 5 * DAY, "email", false, None).await?;
    event(&pool, &back, M - 2 * DAY, "resolved", Some("system")).await?;
    moved(&pool, &back, M - DAY, "open", "system", None).await?;
    resolve_by_agent(&pool, &back, M + DAY).await?;
    let auto = conv(&pool, M - 9 * DAY, "email", false, None).await?;
    resolve_by_agent(&pool, &auto, M - 8 * DAY).await?;
    moved(&pool, &auto, M - 7 * DAY, "open", "system", None).await?;
    event(&pool, &auto, M + HOUR, "resolved", Some("system")).await?;
    let [week]: [WeekFigures; 1] = figures(&pool, 1).await?.try_into().map_err(|_| "une semaine")?;
    assert_eq!((week.resolution.count, week.resolved_by_system), (1, 1));
    assert_eq!(week.resolution.median, Some(Duration::from_hours(6 * 24)));
    Ok(())
}

/// Un message du client, tel que la réception l'écrit dans le journal (`MessageReceived`, charge vide, par le système).
async fn writes(pool: &PgPool, id: &str, at: i64) -> R {
    sqlx::query(
        "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
         VALUES ($1::uuid, 'MessageReceived', '{}'::jsonb, 'system', 'epoch'::timestamptz + $2 * interval '1 microsecond')",
    )
    .bind(id)
    .bind(at)
    .execute(pool)
    .await?;
    Ok(())
}

/// Échec définitif d'une réponse (PR 304) : `PublicReplyFailed` et passage à « ouverte » au même instant, par le système.
async fn send_failed(pool: &PgPool, id: &str, at: i64) -> R {
    sqlx::query(
        "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
         VALUES ($1::uuid, 'PublicReplyFailed', '{}'::jsonb, 'system', 'epoch'::timestamptz + $2 * interval '1 microsecond')",
    )
    .bind(id)
    .bind(at)
    .execute(pool)
    .await?;
    moved(pool, id, at, "open", "system", None).await
}

/// Relecture de la PR 305 (règle de l'architecte) : la demande rouverte par un agent, puis le client écrit : compté,
/// même si le statut était déjà « ouverte ». Message reçu par le vrai chemin (`decide`, puis `PgRepo::commit`).
#[tokio::test]
async fn ac_p2_t6a_client_writes_after_agent_reopen_counted() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = conv(&pool, M, "email", false, None).await?;
    resolve_by_agent(&pool, &id, M + HOUR).await?;
    moved(&pool, &id, M + DAY, "open", "agent", None).await?;
    let app = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(pool.connect_options().as_ref().clone().options([("role", "app_rw")]))
        .await?;
    let repo = PgRepo::new(app);
    let state = State::Opened(Box::new(repo.load(ConversationId::parse(&id)?).await?.ok_or("demande absente")?));
    let now = Timestamp::from_unix_micros(M + 2 * DAY)?;
    let decided = decide(&state, Command::ReceiveMessage { cap: CanIngest::for_reception_job() }, now)?;
    repo.commit(Change { decided: &decided, now, outbox: &[], audit: None }).await?;
    let [week]: [WeekFigures; 1] = figures(&pool, 1).await?.try_into().map_err(|_| "une semaine")?;
    assert_eq!((week.resolution.count, week.reopened), (1, 1));
    Ok(())
}

/// Relecture de la PR 305 : l'envoi d'une réponse échoue (la demande redevient « ouverte »), puis le client écrit :
/// compté.
#[tokio::test]
async fn ac_p2_t6a_client_writes_after_send_failure_counted() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = conv(&pool, M, "email", false, None).await?;
    resolve_by_agent(&pool, &id, M + HOUR).await?;
    send_failed(&pool, &id, M + DAY).await?;
    writes(&pool, &id, M + 2 * DAY).await?;
    let [week]: [WeekFigures; 1] = figures(&pool, 1).await?.try_into().map_err(|_| "une semaine")?;
    assert_eq!((week.resolution.count, week.reopened), (1, 1));
    Ok(())
}

/// Relecture de la PR 305 : sans message du client, rien n'est un retour, ni un agent qui rouvre, ni le réveil d'une
/// demande reportée, ni l'échec d'un envoi.
#[tokio::test]
async fn ac_p2_t6a_reopen_without_client_message_not_counted() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let reopened = conv(&pool, M, "email", false, None).await?;
    resolve_by_agent(&pool, &reopened, M + HOUR).await?;
    moved(&pool, &reopened, M + DAY, "open", "agent", None).await?;
    let woken = conv(&pool, M, "email", false, None).await?;
    resolve_by_agent(&pool, &woken, M + HOUR).await?;
    moved(&pool, &woken, M + 2 * HOUR, "open", "agent", None).await?;
    moved(&pool, &woken, M + 3 * HOUR, "snoozed", "agent", Some(M + DAY)).await?;
    moved(&pool, &woken, M + DAY, "open", "system", None).await?;
    let failed = conv(&pool, M, "email", false, None).await?;
    resolve_by_agent(&pool, &failed, M + HOUR).await?;
    send_failed(&pool, &failed, M + DAY).await?;
    let [week]: [WeekFigures; 1] = figures(&pool, 1).await?.try_into().map_err(|_| "une semaine")?;
    assert_eq!((week.resolution.count, week.reopened), (3, 0));
    Ok(())
}

/// Relecture de la PR 305 : le client écrit au 8e jour après la résolution : hors fenêtre, non compté ; le client qui
/// avait écrit avant la résolution ne compte pas non plus.
#[tokio::test]
async fn ac_p2_t6a_client_writes_on_8th_day_not_counted() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = conv(&pool, M, "email", false, None).await?;
    writes(&pool, &id, M + HOUR / 2).await?;
    resolve_by_agent(&pool, &id, M + HOUR).await?;
    writes(&pool, &id, M + HOUR + 7 * DAY + 1).await?;
    let [week]: [WeekFigures; 1] = figures(&pool, 1).await?.try_into().map_err(|_| "une semaine")?;
    assert_eq!((week.resolution.count, week.reopened), (1, 0));
    Ok(())
}

/// Au-delà de la borne de lecture, le calcul est refusé plutôt que faux ; à la borne, il passe.
#[tokio::test]
async fn ac_p2_t6a_too_many_conversations_refused() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    for hours in 1..=3 {
        conv(&pool, M + hours * HOUR, "email", false, None).await?;
    }
    let ro = ro(&pool).await?;
    let read = report::read_capped(&ro, &period(1)?, 2).await;
    assert!(matches!(read, Err(ReportError::TooMany)), "{read:?}");
    assert_eq!(report::read_capped(&ro, &period(1)?, 3).await?.facts.len(), 3);
    Ok(())
}

/// AC-REPORT-7 : 13 semaines de chiffres en moins de 2 s sur 200 000 demandes synthétiques réparties sur deux ans
/// (104 semaines, près de 2 000 par semaine), avec réponses, résolutions par l'équipe ou le système, clôtures, réouvertures et demandes liées.
#[tokio::test]
async fn ac_p2_t6a_thirteen_weeks_under_2s() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let start = M - 103 * 7 * DAY;
    sqlx::query(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES (NULL) RETURNING id),
              n AS (SELECT i, 'epoch'::timestamptz + ($1 + i::bigint * 314496000) * interval '1 microsecond' AS t
                    FROM generate_series(0, 199999) AS i)
         INSERT INTO conversations (contact_id, channel, status, status_since, status_by_kind, created_at, language, topic)
         SELECT c.id, (ARRAY['email','widget','bot'])[1 + i % 3]::conv_channel,
                CASE WHEN i % 50 = 0 THEN 'open' ELSE 'resolved' END::conv_status, n.t + interval '30 hours',
                CASE WHEN i % 50 = 0 THEN NULL ELSE 'system' END, n.t,
                (ARRAY['fr','ar','en'])[1 + i % 3], 'sujet-' || (i % 7)
         FROM n, c",
    )
    .bind(start)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
         SELECT id, 'PublicReplySent', '{}'::jsonb, 'system', created_at + interval '3 hours' FROM conversations
         UNION ALL
         SELECT id, 'StatusChanged', jsonb_build_object('status', 'resolved', 'by_kind',
                CASE WHEN number % 4 = 0 THEN 'system' ELSE 'agent' END), 'system', created_at + interval '30 hours'
         FROM conversations WHERE status = 'resolved'
         UNION ALL
         SELECT id, 'MessageReceived', '{}'::jsonb, 'system', created_at + interval '50 hours'
         FROM conversations WHERE number % 25 = 1
         UNION ALL
         SELECT id, 'StatusChanged', '{\"status\": \"closed\"}'::jsonb, 'system', created_at + interval '40 days'
         FROM conversations WHERE status = 'resolved' AND number % 2 = 0",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "UPDATE conversations n SET previous_conversation_id = p.id FROM conversations p
         WHERE n.number % 100 = 7 AND p.number = n.number - 1000",
    )
    .execute(&pool)
    .await?;
    sqlx::query("ANALYZE").execute(&pool).await?;
    let ro = ro(&pool).await?;
    let mut times = Vec::new();
    let mut received = 0;
    for _ in 0..5 {
        let began = Instant::now();
        let weeks = report::weekly(&ro, &period(13)?, &targets()).await?;
        times.push(began.elapsed());
        received = weeks.iter().map(|w| w.received.total).sum::<u64>();
    }
    times.sort();
    eprintln!("13 semaines : {times:?}");
    assert!(received == 25_000, "un huitième des demandes tombe dans les 13 semaines : {received}");
    let median = times.get(2).copied().unwrap_or_default();
    assert!(
        median < Duration::from_secs(2),
        "13 semaines : médiane {median:?} pour une borne de 2 s (5 essais triés : {times:?})"
    );
    Ok(())
}
