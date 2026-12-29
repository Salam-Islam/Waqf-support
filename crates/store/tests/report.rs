//! P2-T6a : chiffres de priorité 1 (SPEC F-REPORT-1, AC-REPORT-1, AC-REPORT-2, AC-REPORT-7), lus avec le rôle `app_ro`
//! sur un jeu de données construit. Données inventées : aucun texte, aucune adresse.

use std::time::{Duration, Instant};

use domain::authz::{CanSeeAgentFigures, can_see_agent_figures, can_see_reports};
use domain::conversation::Priority;
use domain::report::{Period, WeekFigures};
use domain::report_improve::Slot;
use domain::sla::{SlaPolicy, SlaTargets};
use domain::{AgentId, Role, Timestamp};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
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

/// Les `weeks` semaines entières qui finissent au lundi `M + 7 jours` (exclu).
fn period(weeks: u8) -> R<Period> {
    Ok(Period::ending_before(Timestamp::from_unix_micros(M + 7 * DAY + HOUR)?, weeks)?)
}

/// Une demande ouverte à `created` (microsecondes), par ce canal ; parcours du bot non vide si `via_bot`. Statut
/// courant `open` : `event` le change.
async fn conv(pool: &PgPool, created: i64, channel: &str, via_bot: bool, language: Option<&str>) -> R<String> {
    if via_bot {
        sqlx::query(
            "INSERT INTO bot_versions (number, origin, languages, texts, content_digest, record_digest, created_at)
             VALUES (1, 'first', '{fr}', '', sha256(''), sha256(''), now()) ON CONFLICT DO NOTHING",
        )
        .execute(pool)
        .await?;
    }
    let id: String = sqlx::query_scalar(
        "WITH c AS (INSERT INTO contacts (display_name) VALUES (NULL) RETURNING id)
         INSERT INTO conversations (contact_id, channel, status, status_since, created_at, bot_version, bot_from, language)
         SELECT c.id, $2::conv_channel, 'open', t, t, CASE WHEN $3 THEN 1 END, CASE WHEN $3 THEN '1.1.0.w' END, $4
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
    Ok(report::weekly(&ro, &period(weeks)?, &SlaPolicy::default()).await?)
}

/// Ce que l'écran et l'export lisent : les mêmes semaines, masquées.
#[tokio::test]
async fn ac_p2_t6b_shown_weeks_are_the_masked_ones() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    for hour in 0..6 {
        conv(&pool, M + hour * HOUR, "email", false, None).await?;
    }
    conv(&pool, M - DAY, "email", false, None).await?;
    let cap = can_see_reports(&testkit::active_principal(
        AgentId::parse("0190a8f0-0000-7000-8000-0000000000aa")?,
        Role::Viewer,
    )?)?;
    let weeks = report::shown(&ro(&pool).await?, &cap, &period(2)?, &SlaPolicy::default()).await?;
    assert_eq!(weeks.iter().map(|w| w.received).collect::<Vec<_>>(), [None, Some(6)]);
    Ok(())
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
/// même si le statut était déjà « ouverte ». Par la vraie réception : `jobs/tests/report_reopen.rs`.
#[tokio::test]
async fn ac_p2_t6a_client_writes_after_agent_reopen_counted() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = conv(&pool, M, "email", false, None).await?;
    resolve_by_agent(&pool, &id, M + HOUR).await?;
    moved(&pool, &id, M + DAY, "open", "agent", None).await?;
    writes(&pool, &id, M + 2 * DAY).await?;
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

/// Relecture de la PR 305 : le client écrit au 8e jour après la résolution : hors fenêtre, non compté.
#[tokio::test]
async fn ac_p2_t6a_client_writes_on_8th_day_not_counted() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = conv(&pool, M, "email", false, None).await?;
    resolve_by_agent(&pool, &id, M + HOUR).await?;
    writes(&pool, &id, M + HOUR + 7 * DAY + 1).await?;
    let [week]: [WeekFigures; 1] = figures(&pool, 1).await?.try_into().map_err(|_| "une semaine")?;
    assert_eq!((week.resolution.count, week.reopened), (1, 0));
    Ok(())
}

/// Relecture de la PR 305 : le client écrit avant la résolution, un agent résout, puis le client revient dans les
/// 7 jours : compté. Le message d'avant la résolution ne doit pas cacher le retour.
#[tokio::test]
async fn ac_p2_t6a_client_return_counted_despite_earlier_message() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = conv(&pool, M, "email", false, None).await?;
    writes(&pool, &id, M + HOUR / 2).await?;
    resolve_by_agent(&pool, &id, M + HOUR).await?;
    writes(&pool, &id, M + 2 * DAY).await?;
    let [week]: [WeekFigures; 1] = figures(&pool, 1).await?.try_into().map_err(|_| "une semaine")?;
    assert_eq!((week.resolution.count, week.reopened), (1, 1));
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
        "WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'A', 'agent') RETURNING id)
         INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
         SELECT c.id, 'Assigned', jsonb_build_object('agent_id', a.id), 'agent', created_at + interval '1 hour'
         FROM conversations c, a
         UNION ALL
         SELECT c.id, 'PublicReplyQueued', jsonb_build_object('author_id', a.id, 'message_id', c.id), 'agent',
                created_at + interval '3 hours'
         FROM conversations c, a
         UNION ALL
         SELECT id, 'PublicReplySent', jsonb_build_object('message_id', id), 'system', created_at + interval '3 hours'
         FROM conversations
         UNION ALL
         SELECT id, 'StatusChanged', jsonb_build_object('status', 'resolved', 'by_id', (SELECT id FROM a), 'by_kind',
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
    let (mut times, mut by_agent, mut improved) = (Vec::new(), Vec::new(), Vec::new());
    let mut received = 0;
    for _ in 0..5 {
        let began = Instant::now();
        let weeks = report::weekly(&ro, &period(13)?, &SlaPolicy::default()).await?;
        times.push(began.elapsed());
        let began = Instant::now();
        report::improve(
            &ro,
            &can_see_reports(&testkit::active_principal(
                AgentId::parse("0190a8f0-0000-7000-8000-0000000000aa")?,
                Role::Viewer,
            )?)?,
            &period(13)?,
        )
        .await?;
        improved.push(began.elapsed());
        let began = Instant::now();
        let team = report::agents(&ro, &cap(Role::Admin, None)?, &period(13)?).await?;
        by_agent.push(began.elapsed());
        assert!(team.iter().flat_map(|a| &a.weeks).all(|w| w.resolved.is_some() && w.replies.is_some()));
        received = weeks.iter().map(|w| w.received.total).sum::<u64>();
    }
    times.sort();
    by_agent.sort();
    improved.sort();
    let median = improved.get(2).copied().unwrap_or_default();
    assert!(median < Duration::from_secs(2), "priorité 2 : médiane {median:?} pour une borne de 2 s ({improved:?})");
    eprintln!("13 semaines : {times:?} ; par agent : {by_agent:?}");
    assert!(received == 25_000, "un huitième des demandes tombe dans les 13 semaines : {received}");
    let median = times.get(2).copied().unwrap_or_default();
    assert!(
        median < Duration::from_secs(2),
        "13 semaines : médiane {median:?} pour une borne de 2 s (5 essais triés : {times:?})"
    );
    let median = by_agent.get(2).copied().unwrap_or_default();
    assert!(median < Duration::from_secs(2), "par agent : médiane {median:?} pour une borne de 2 s ({by_agent:?})");
    Ok(())
}

fn cap(role: Role, asked: Option<AgentId>) -> R<CanSeeAgentFigures> {
    let me = AgentId::parse("0190a8f0-0000-7000-8000-0000000000aa")?;
    Ok(can_see_agent_figures(&testkit::active_principal(me, role)?, asked)?)
}

async fn account(pool: &PgPool, name: &str, role: &str, disabled: bool) -> R<String> {
    Ok(sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role, disabled_at)
         VALUES (gen_random_uuid()::text || '@example.org', $1, $2::agent_role, CASE WHEN $3 THEN now() END) RETURNING id::text",
    )
    .bind(name)
    .bind(role)
    .bind(disabled)
    .fetch_one(pool)
    .await?)
}

/// Un fait du journal de la demande `id`, de ce type et avec cette charge.
async fn fact(pool: &PgPool, id: &str, at: i64, kind: &str, payload: serde_json::Value) -> R {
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
    Ok(())
}

/// AC-REPORT-4, F-REPORT-4 : chaque agent par ordre alphabétique ; résolutions de celui qui résout, réponses de celui
/// qui les écrit, délais de celui à qui la demande était assignée **à ce moment**, pas de celui qui l'a aujourd'hui.
#[tokio::test]
async fn ac_p2_t6b_agent_figures_match_dataset() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let zoe = account(&pool, "Zoé", "agent", false).await?;
    let emile = account(&pool, "Émile", "admin", false).await?;
    let gone = account(&pool, "Farid", "agent", true).await?;
    account(&pool, "Parti sans rien", "agent", true).await?;
    account(&pool, "Observatrice", "viewer", false).await?;
    for n in 0..6 {
        let id = conv(&pool, M, "email", false, None).await?;
        let message = format!("0190a8f0-0000-7000-8000-00000000000{n}");
        // Assignée à Émile, puis à personne, puis à Zoé à l'instant même où la réponse part.
        fact(&pool, &id, M + HOUR, "Assigned", serde_json::json!({ "agent_id": emile })).await?;
        fact(&pool, &id, M + 2 * HOUR, "Unassigned", serde_json::json!({})).await?;
        fact(&pool, &id, M + 3 * HOUR, "Assigned", serde_json::json!({ "agent_id": zoe })).await?;
        let queued = serde_json::json!({ "author_id": emile, "message_id": message });
        fact(&pool, &id, M + 2 * HOUR, "PublicReplyQueued", queued).await?;
        // Une réponse sans auteur connu ne compte pour personne, et n'empêche pas de lire les autres.
        let unsigned = format!("0190a8f0-0000-7000-8000-0000000000a{n}");
        let sent = serde_json::json!({ "message_id": unsigned });
        fact(&pool, &id, M + 3 * HOUR, "PublicReplyQueued", sent.clone()).await?;
        fact(&pool, &id, M + 4 * HOUR, "PublicReplySent", sent).await?;
        // Une réponse mise en file et jamais partie ne compte pas.
        let lost = serde_json::json!({ "author_id": zoe, "message_id": "0190a8f0-0000-7000-8000-0000000000ff" });
        fact(&pool, &id, M + 2 * HOUR, "PublicReplyQueued", lost).await?;
        fact(&pool, &id, M + 3 * HOUR, "PublicReplySent", serde_json::json!({ "message_id": message })).await?;
        let resolved = serde_json::json!({ "status": "resolved", "by_kind": "agent", "by_id": gone });
        fact(&pool, &id, M + 10 * HOUR, "StatusChanged", resolved).await?;
        fact(&pool, &id, M + 11 * HOUR, "Assigned", serde_json::json!({ "agent_id": emile })).await?;
    }
    let ro = ro(&pool).await?;
    let read = async |role, asked| -> R<Vec<report::AgentFigures>> {
        Ok(report::agents(&ro, &cap(role, asked)?, &period(1)?).await?)
    };
    let team = read(Role::Admin, None).await?;
    let names: Vec<&str> = team.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["Émile", "Farid", "Zoé"]);
    let weeks: Vec<_> = team.iter().filter_map(|a| a.weeks.first()).collect();
    let hours = |h| Some(Duration::from_hours(h));
    let seen: Vec<_> = weeks.iter().map(|w| (w.resolved, w.replies, w.first_response, w.resolution)).collect();
    assert_eq!(seen, [(None, Some(6), None, None), (Some(6), None, None, None), (None, None, hours(3), hours(10))]);
    let one = read(Role::Owner, Some(AgentId::parse(&zoe)?)).await?;
    assert_eq!(one.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Zoé"]);
    assert!(read(Role::Agent, None).await?.is_empty(), "un agent sans ligne ne voit personne d'autre");
    // Au plus 500 comptes : 501, refus plutôt qu'une liste coupée en silence.
    let more = "INSERT INTO agents (email, display_name, role)
                SELECT 'n' || i || '@example.org', 'N', 'agent' FROM generate_series(1, $1) AS i";
    sqlx::query(more).bind(497).execute(&pool).await?;
    // Une réponse de chacun, chaque semaine : autant de lignes que la borne de lecture des réponses en admet.
    let id = conv(&pool, M, "email", false, None).await?;
    let each = "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
                SELECT $1::uuid, t.type, jsonb_build_object('author_id', a.id, 'message_id', a.id), 'system',
                       'epoch'::timestamptz + $2 * interval '1 microsecond'
                FROM agents a, (VALUES ('PublicReplyQueued'), ('PublicReplySent')) AS t(type)
                WHERE a.role <> 'viewer' AND a.display_name <> 'Parti sans rien'";
    for at in [M + 5 * HOUR, M - DAY] {
        sqlx::query(each).bind(&id).bind(at).execute(&pool).await?;
    }
    assert_eq!(report::agents(&ro, &cap(Role::Admin, None)?, &period(2)?).await?.len(), 500);
    account(&pool, "De trop", "agent", false).await?;
    let refused = report::agents(&ro, &cap(Role::Admin, None)?, &period(1)?).await;
    assert!(matches!(refused, Err(ReportError::TooMany)), "{refused:?}");
    Ok(())
}

/// F-REPORT-1 : aucun objectif n'est figé sur la demande ; c'est celui de sa priorité du moment, même changée après sa
/// résolution, dans la politique donnée à la lecture.
#[tokio::test]
async fn ac_p2_t28_target_follows_current_priority() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let id = conv(&pool, M, "email", false, None).await?;
    event(&pool, &id, M + 5 * HOUR, "", None).await?;
    resolve_by_agent(&pool, &id, M + 10 * HOUR).await?;
    let policy = SlaPolicy::default().with(Priority::Urgent, SlaTargets::from_hours(1, 2)?);
    let ro = ro(&pool).await?;
    let within = async || -> R<(u64, u64)> {
        let weeks = report::weekly(&ro, &period(1)?, &policy).await?;
        let week = weeks.first().ok_or("une semaine")?;
        Ok((week.first_response.within_target, week.resolution.within_target))
    };
    assert_eq!(within().await?, (1, 1), "priorité normale : 24 h et 72 h");
    sqlx::query("UPDATE conversations SET priority = 'urgent' WHERE id = $1::uuid").bind(&id).execute(&pool).await?;
    assert_eq!(within().await?, (0, 0), "devenue urgente : 1 h et 2 h");
    Ok(())
}

/// P2-T6c (F-REPORT-3.2) : chaque insertion tombe dans sa semaine ; hors des semaines montrées mais dans les 13, la
/// réponse a servi ; au-delà, non ; une réponse archivée n'est pas listée.
#[tokio::test]
async fn ac_p2_t6c_response_use_by_week() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    let owner: String = sqlx::query_scalar(
        "INSERT INTO agents (email, display_name, role) VALUES ('a@example.org', 'A', 'agent') RETURNING id::text",
    )
    .fetch_one(&pool)
    .await?;
    let conversation = conv(&pool, M, "email", false, None).await?;
    // Semaine montrée de rang 0 à 3 (la 3 commence à M) ; insertions au lundi 0 h de la semaine.
    for (title, weeks_before, inserted, archived) in [
        ("A premiere", 3, 5, false),
        ("B derniere", 0, 6, false),
        ("C treizieme", 12, 5, false),
        ("D perdue", 13, 5, false),
        ("E archivee", 0, 5, true),
    ] {
        sqlx::query(
            "WITH r AS (INSERT INTO responses (title, scope, owner_id, verified_at, created_at, source_lang, archived_at)
                        VALUES ($1, 'public', $2::uuid, now(), now(), 'fr', CASE WHEN $5 THEN now() END) RETURNING id)
             INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
             SELECT $6::uuid, 'ResponseInserted', jsonb_build_object('response_id', r.id::text, 'language', 'fr'),
                    'agent', 'epoch'::timestamptz + $3 * interval '1 microsecond'
             FROM r, generate_series(1, $4)",
        )
        .bind(title)
        .bind(&owner)
        .bind(M - weeks_before * 7 * DAY)
        .bind(inserted)
        .bind(archived)
        .bind(&conversation)
        .execute(&pool)
        .await?;
    }
    let cap = can_see_reports(&testkit::active_principal(AgentId::parse(&owner)?, Role::Agent)?)?;
    let used = report::responses(&ro(&pool).await?, &cap, &period(4)?).await?;
    let got: Vec<_> = used.iter().map(|r| (r.title.as_str(), r.weeks.clone(), r.used_recently)).collect();
    let none = vec![None; 4];
    assert_eq!(
        got,
        vec![
            ("A premiere", vec![Some(5), None, None, None], true),
            ("B derniere", vec![None, None, None, Some(6)], true),
            ("C treizieme", none.clone(), true),
            ("D perdue", none, false),
        ]
    );
    Ok(())
}

/// P2-T6c (F-REPORT-3) : échanges avant la résolution par un agent, sujet à automatiser et charge, en UTC.
#[tokio::test]
async fn ac_p2_t6c_exchanges_candidates_and_load() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    // 20 demandes du même thème, reçues lundi à M + 5 h, résolues en une réponse tirée de la bibliothèque : la
    // réponse est mise en file avant la résolution et part après. Une deuxième réponse, après, ne compte pas.
    for _ in 0..20 {
        let id = conv(&pool, M + 5 * HOUR, "email", false, None).await?;
        sqlx::query("UPDATE conversations SET topic = 'horaires' WHERE id = $1::uuid").bind(&id).execute(&pool).await?;
        sqlx::query(
            "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
             SELECT $1::uuid, v.type, v.payload::jsonb, 'agent',
                    'epoch'::timestamptz + $2 * interval '1 microsecond' + v.after
             FROM (VALUES ('ResponseInserted', '{}', interval '1 hour'),
                          ('PublicReplyQueued', '{\"message_id\": \"m1\"}', interval '1 hour'),
                          ('StatusChanged', '{\"status\": \"resolved\", \"by_kind\": \"agent\"}', interval '2 hours'),
                          ('PublicReplySent', '{\"message_id\": \"m1\"}', interval '3 hours'),
                          ('PublicReplyQueued', '{\"message_id\": \"m2\"}', interval '4 hours'),
                          ('PublicReplySent', '{\"message_id\": \"m2\"}', interval '5 hours'))
                  AS v(type, payload, after)",
        )
        .bind(&id)
        .bind(M + 5 * HOUR)
        .execute(&pool)
        .await?;
    }
    // Ne comptent pas : 20 demandes résolues avant la période (rouvertes depuis), 20 résolues par le système, et, sur
    // un autre thème, une réponse jamais partie et une insertion après la résolution.
    for (topic, resolved_at, by, inserted_after) in [
        ("ancien", M - 30 * DAY, "agent", "1 hour"),
        ("systeme", M + HOUR, "system", "1 hour"),
        ("apres", M + HOUR, "agent", "3 hours"),
    ] {
        for _ in 0..20 {
            let id = conv(&pool, resolved_at - 3 * HOUR, "email", false, None).await?;
            sqlx::query("UPDATE conversations SET topic = $2, status_since = 'epoch'::timestamptz + $3 * interval '1 microsecond' WHERE id = $1::uuid")
                .bind(&id)
                .bind(topic)
                .bind(M + HOUR)
                .execute(&pool)
                .await?;
            sqlx::query(
                "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
                 SELECT $1::uuid, v.type, v.payload, 'agent', 'epoch'::timestamptz + $2 * interval '1 microsecond' + v.after
                 FROM (VALUES ('PublicReplyQueued', jsonb_build_object('message_id', 'm1'), -interval '1 hour'),
                              ('StatusChanged', jsonb_build_object('status', 'resolved', 'by_kind', $3::text), interval '0'),
                              ('ResponseInserted', '{}'::jsonb, $4::interval - interval '2 hours'))
                      AS v(type, payload, after)",
            )
            .bind(&id)
            .bind(resolved_at)
            .bind(by)
            .bind(inserted_after)
            .execute(&pool)
            .await?;
        }
    }
    let cap = can_see_reports(&testkit::active_principal(
        AgentId::parse("0190a8f0-0000-7000-8000-0000000000aa")?,
        Role::Viewer,
    )?)?;
    let (weeks, candidates) = report::improve(&ro(&pool).await?, &cap, &period(2)?).await?;
    assert_eq!(candidates, vec!["horaires".to_owned()]);
    let [before, last] = weeks.as_slice() else { return Err("deux semaines".into()) };
    assert_eq!(last.medians.get(&Some("apres".to_owned())), Some(&Some(0)), "réponse jamais partie");
    assert!(
        !last.medians.contains_key(&Some("systeme".to_owned()))
            && !last.medians.contains_key(&Some("ancien".to_owned()))
    );
    assert!(before.medians.is_empty());
    assert_eq!(last.medians.get(&Some("horaires".to_owned())), Some(&Some(1)));
    assert_eq!(last.load.get(&Slot { day: 0, band: 1 }), Some(&20));
    Ok(())
}

/// AC-ADMIN-1-7 : les semaines commencent le lundi à 0 h du fuseau réglé, changement d'heure compris, et chaque lecture range
/// ses faits dans ces semaines.
#[tokio::test]
async fn ac_p2_t40_weeks_follow_the_organisation_zone() -> R {
    let (pool, _db) = testkit::db::fresh().await?;
    // À Paris, la semaine du 19 octobre 2026 finit une heure plus tard que 7 jours (heure d'hiver le 25).
    let (start, end) = (M - 49 * DAY - 2 * HOUR, M - 42 * DAY - HOUR);
    let now = Timestamp::from_unix_micros(end + HOUR / 2)?;
    let utc = report::period(&pool, now, 2).await?;
    assert_eq!(utc, Period::ending_before(now, 2)?, "sans réglage, en UTC");
    assert_eq!(utc.end_micros(), M - 49 * DAY, "encore dimanche en UTC");
    sqlx::query("UPDATE service_settings SET time_zone = 'Europe/Paris'").execute(&pool).await?;
    let paris = report::period(&pool, now, 2).await?;
    assert_eq!(paris.zone().as_str(), "Europe/Paris");
    assert_eq!(paris.starts(2), [start - 7 * DAY, start, end]);
    assert_eq!(report::period(&pool, Timestamp::from_unix_micros(end - 1)?, 2).await?.end_micros(), start);
    let east = "UPDATE service_settings SET time_zone = 'Pacific/Kiritimati'";
    sqlx::query(east).execute(&pool).await?;
    assert_eq!(report::period(&pool, now, 1).await?.end_micros(), M - 42 * DAY - 14 * HOUR);
    // Demi-heure d'écart, sans heure d'été.
    sqlx::query("UPDATE service_settings SET time_zone = 'Asia/Kolkata'").execute(&pool).await?;
    assert_eq!(report::period(&pool, now, 1).await?.end_micros(), M - 42 * DAY - 5 * HOUR - HOUR / 2);
    // Heure d'été le dimanche 29 mars 2026 : 167 heures.
    sqlx::query("UPDATE service_settings SET time_zone = 'Europe/Paris'").execute(&pool).await?;
    let spring = report::period(&pool, Timestamp::from_unix_micros(M - 252 * DAY)?, 1).await?;
    assert_eq!(spring.starts(1), [M - 259 * DAY - HOUR, M - 252 * DAY - 2 * HOUR]);
    sqlx::query("UPDATE service_settings SET time_zone = 'Europe/Ancienne'").execute(&pool).await?;
    assert_eq!(report::period(&pool, now, 2).await?, utc, "inconnu de la base : en UTC, et dit tel");

    // Cinq à la dernière microseconde de la semaine, six à la première, sept juste avant.
    let zoe = account(&pool, "Zoé", "agent", false).await?;
    let ro = ro(&pool).await?;
    for (at, count) in [(end - 1, 5), (start, 6), (start - 1, 7)] {
        for n in 0..count {
            let id = conv(&pool, at, "email", false, None).await?;
            let message = format!("0190a8f0-0000-7000-8000-0000000000{n:02}");
            let queued = serde_json::json!({ "author_id": zoe, "message_id": message });
            fact(&pool, &id, at, "PublicReplyQueued", queued).await?;
            fact(&pool, &id, at, "PublicReplySent", serde_json::json!({ "message_id": message })).await?;
        }
    }
    // La tendance va jusqu'à 13 semaines avant chaque semaine : à la première microseconde, et juste avant.
    conv(&pool, start - 14 * DAY, "email", false, None).await?;
    let first_trend = start - (1 + 13) * 7 * DAY;
    conv(&pool, first_trend, "email", false, None).await?;
    conv(&pool, first_trend - 1, "email", false, None).await?;
    let weeks = report::weekly(&ro, &paris, &SlaPolicy::default()).await?;
    assert_eq!(weeks.iter().map(|w| w.received.total).collect::<Vec<_>>(), [7, 11]);
    let before: Vec<_> = weeks.iter().map(|w| w.received.previous_weeks_total).collect();
    assert_eq!(before, [2, 8], "la première microseconde sort de la tendance une semaine plus tard");
    let open: Vec<_> = weeks.iter().map(|w| (w.stock.open_under_3_days, w.stock.open_over_7_days)).collect();
    assert_eq!(open, [(7, 3), (5, 16)], "encore ouvertes à la fin de chaque semaine");
    let replies: Vec<_> = report::agents(&ro, &cap(Role::Admin, None)?, &paris).await?;
    let replies: Vec<_> = replies.iter().flat_map(|a| a.weeks.iter().map(|w| w.replies)).collect();
    assert_eq!(replies, [Some(7), Some(11)]);
    let viewer = can_see_reports(&testkit::active_principal(AgentId::parse(&zoe)?, Role::Viewer)?)?;
    let (weeks, _) = report::improve(&ro, &viewer, &paris).await?;
    let load: Vec<_> = weeks.iter().map(|w| w.load.clone()).collect();
    let slot = |day, band| Slot { day, band };
    assert_eq!(load.first().and_then(|l| l.get(&slot(6, 5))), Some(&7), "dimanche 23 h 59, heure d'été");
    assert_eq!(load.last().and_then(|l| l.get(&slot(0, 0))), Some(&6), "lundi 0 h, heure d'été");
    assert_eq!(load.last().and_then(|l| l.get(&slot(6, 5))), Some(&5), "dimanche 23 h 59, heure d'hiver");
    for (title, at) in [("Premiere", start - 1), ("Seconde", start)] {
        sqlx::query(
            "WITH r AS (INSERT INTO responses (title, scope, owner_id, verified_at, created_at, source_lang)
                        VALUES ($1, 'public', $2::uuid, now(), now(), 'fr') RETURNING id)
             INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
             SELECT (SELECT id FROM conversations LIMIT 1), 'ResponseInserted',
                    jsonb_build_object('response_id', r.id::text, 'language', 'fr'), 'agent',
                    'epoch'::timestamptz + $3 * interval '1 microsecond'
             FROM r, generate_series(1, 5)",
        )
        .bind(title)
        .bind(&zoe)
        .bind(at)
        .execute(&pool)
        .await?;
    }
    let used = report::responses(&ro, &viewer, &paris).await?;
    let used: Vec<_> = used.iter().map(|r| r.weeks.clone()).collect();
    assert_eq!(used, [[Some(5), None], [None, Some(5)]]);
    // Toute autre erreur de la base reste une erreur : jamais des chiffres en UTC à la place.
    sqlx::query("ALTER TABLE service_settings RENAME COLUMN time_zone TO ailleurs").execute(&pool).await?;
    let broken = report::period(&pool, now, 2).await;
    assert!(matches!(broken, Err(ReportError::Db(_))), "{broken:?}");
    Ok(())
}
