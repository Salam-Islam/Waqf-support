//! Chiffres de l'équipe, priorité 1 (P2-T6a, SPEC F-REPORT-1, F-REPORT-5) : lecture seule, pool au rôle `app_ro`.
//! Ne lit que des colonnes permises à `app_ro` (migration 0002) : jamais d'objet, de texte ni de donnée de contact.
//! Le calcul est dans `domain::report`, le masquage dans `domain::report_mask` ; ici, trois requêtes bornées :
//! - les faits de chaque demande ouverte dans la période ou qui a pu y changer de statut : au plus
//!   `limits::REPORT_CONVERSATIONS_MAX`, sinon refus plutôt qu'un chiffre faux ;
//! - les demandes ouvertes par semaine pendant les 13 semaines d'avant (tendance), comptées par la base ;
//! - le stock au dimanche 24:00 de chaque semaine, compté par statut et tranche d'âge (au plus 13 × 3 × 3 lignes).
//!
//! Les chiffres par agent (F-REPORT-4) lisent le journal des mêmes demandes en une passe, les réponses parties comptées par
//! la base et le nom des agents.
//! Les semaines suivent le fuseau de l'organisation (P2-T40a) : leurs débuts sont calculés une fois (`period`), jamais d'après le
//! fuseau de la session.
//! Le statut d'une demande à un instant est celui de son dernier `StatusChanged` d'avant, « ouverte » avant le
//! premier (une demande naît ouverte, `store::ingest`).

use domain::authz::{CanSeeAgentFigures, CanSeeReports};
use domain::conversation::Priority;
use domain::report::{
    AgeBand, AgentFacts, AgentReplies, AgentWeek, AssignedAt, Channel, ConversationFacts, Period, Resolution,
    StockCount, StockStatus, Week, WeekCount, WeekFigures,
};
use domain::report_improve::{self, Exchange, ImproveWeek};
use domain::report_mask::{self, ShownWeek};
use domain::sla::SlaPolicy;
use domain::time_zone::TimeZone;
use domain::{AgentId, Timestamp, limits};
use std::future::poll_fn;
use std::pin::pin;
use std::task::Poll;

use sqlx::{PgPool, Row};

#[derive(Debug, thiserror::Error)]
pub enum ReportError {
    #[error("base de données : {0}")]
    Db(#[source] sqlx::Error),
    #[error("donnée illisible en base")]
    Corrupt,
    #[error("trop de demandes ou d'agents pour un calcul")]
    TooMany,
}

impl From<sqlx::Error> for ReportError {
    fn from(error: sqlx::Error) -> Self {
        crate::tally::note_error(&error);
        Self::Db(error)
    }
}

/// `invalid_parameter_value` : ce que dit PostgreSQL d'un fuseau inconnu.
const INVALID_PARAMETER: &str = "22023";

/// Les `weeks` dernières semaines entières, dans le fuseau de l'organisation (`pool` au rôle `app_rw`, qui lit les réglages).
pub async fn period(pool: &PgPool, now: Timestamp, weeks: u8) -> Result<Period, ReportError> {
    let read: Result<(String, i64, Vec<i64>), sqlx::Error> = sqlx::query_as(
        "WITH z AS (SELECT time_zone AS zone, date_trunc('week', ('epoch'::timestamptz + $1 * interval '1 microsecond')
                                                                  AT TIME ZONE time_zone) AS monday
                    FROM service_settings)
         SELECT zone, (extract(epoch FROM monday) * 1000000)::bigint,
                ARRAY(SELECT (extract(epoch FROM (monday - n * interval '7 days') AT TIME ZONE zone) * 1000000)::bigint
                      FROM generate_series($2::int, 0, -1) AS n ORDER BY n DESC)
         FROM z",
    )
    .bind(now.as_unix_micros())
    .bind(i32::from(limits::REPORT_TREND_WEEKS) + i32::from(weeks))
    .fetch_one(pool)
    .await;
    let (zone, monday, starts) = match read {
        // Un fuseau que la base ne connaît plus (autre image, restauration) : en UTC, que la page nomme.
        Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some(INVALID_PARAMETER) => {
            return Period::ending_before(now, weeks).map_err(|_| ReportError::Corrupt);
        }
        read => read?,
    };
    let zone = TimeZone::parse(&zone).map_err(|_| ReportError::Corrupt)?;
    let current = Week::containing(micros(Some(monday))?.ok_or(ReportError::Corrupt)?);
    Period::in_zone(zone, current, weeks, starts).map_err(|_| ReportError::Corrupt)
}

/// Faits lus pour une période.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dataset {
    /// Demandes ouvertes dans la période, ou qui ont pu y changer de statut.
    pub facts: Vec<ConversationFacts>,
    /// Demandes ouvertes par semaine avant la période, pour la tendance.
    pub opened_before: Vec<WeekCount>,
    pub stock: Vec<StockCount>,
}

/// Chiffres bruts de chaque semaine de `period` (`ro` : pool au rôle `app_ro`), avec les objectifs de `policy`.
pub async fn weekly(ro: &PgPool, period: &Period, policy: &SlaPolicy) -> Result<Vec<WeekFigures>, ReportError> {
    let data = read_capped(ro, period, limits::REPORT_CONVERSATIONS_MAX).await?;
    Ok(domain::report::weekly(period, &data.facts, &data.opened_before, &data.stock, policy))
}

/// Les mêmes, petits nombres masqués : ce que montrent l'écran et l'export.
pub async fn shown(
    ro: &PgPool,
    _cap: &CanSeeReports,
    period: &Period,
    policy: &SlaPolicy,
) -> Result<Vec<ShownWeek>, ReportError> {
    Ok(weekly(ro, period, policy).await?.iter().map(report_mask::shown).collect())
}

/// Un agent et ses chiffres masqués, une valeur par semaine de la période.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentFigures {
    pub agent: AgentId,
    pub name: String,
    pub weeks: Vec<AgentWeek>,
}

/// Chiffres des agents que `cap` laisse voir (F-REPORT-4), par ordre alphabétique : les comptes actifs qui traitent des
/// demandes, et tout autre compte qui a un fait dans la période.
pub async fn agents(ro: &PgPool, cap: &CanSeeAgentFigures, period: &Period) -> Result<Vec<AgentFigures>, ReportError> {
    let (facts, replies) = join(agent_facts(ro, period, limits::REPORT_CONVERSATIONS_MAX), replies(ro, period)).await;
    let mut figures = domain::report::agents(period, &facts?, &replies?);
    let known: Vec<String> = figures.keys().map(ToString::to_string).collect();
    let max = usize::from(limits::TEAM_PAGE_MAX);
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT id::text, display_name FROM agents
         WHERE ((disabled_at IS NULL AND role <> 'viewer') OR id = ANY($1::uuid[])) AND ($2::uuid IS NULL OR id = $2::uuid)
         ORDER BY display_name COLLATE \"und-x-icu\", id LIMIT $3",
    )
    .bind(known)
    .bind(cap.only().map(|id| id.to_string()))
    .bind(one_more(max)?)
    .fetch_all(ro)
    .await?;
    let rows = bounded(rows, max)?;
    let mut found = Vec::with_capacity(rows.len());
    for (id, name) in rows {
        let agent = AgentId::parse(&id).map_err(|_| ReportError::Corrupt)?;
        let weeks = figures.remove(&agent).unwrap_or_else(|| vec![AgentWeek::default(); usize::from(period.weeks())]);
        found.push(AgentFigures { agent, name, weeks });
    }
    Ok(found)
}

/// Transaction sans compilation à la volée (JIT) : sur ces requêtes, PostgreSQL y passe plus de temps qu'il n'en gagne.
async fn plain(ro: &PgPool) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, sqlx::Error> {
    let mut tx = ro.begin().await?;
    sqlx::query("SELECT set_config('jit', 'off', true)").execute(&mut *tx).await?;
    Ok(tx)
}

/// Les faits de chaque agent dans les demandes de la période, au plus `cap` : une seule lecture du journal par demande,
/// qui rend ses assignations dans l'ordre ; celle en cours à un instant se cherche ici.
async fn agent_facts(ro: &PgPool, period: &Period, cap: usize) -> Result<Vec<AgentFacts>, ReportError> {
    let rows = sqlx::query(
        "SELECT (extract(epoch FROM c.created_at) * 1000000)::bigint AS opened_us, ev.*
         FROM conversations c CROSS JOIN LATERAL (
           SELECT (extract(epoch FROM min(e.at) FILTER (WHERE e.type = 'PublicReplySent')) * 1000000)::bigint AS reply_us,
                  (extract(epoch FROM min(e.at) FILTER (WHERE x.resolved)) * 1000000)::bigint AS team_us,
                  (array_agg(e.payload->>'by_id' ORDER BY e.at, e.id) FILTER (WHERE x.resolved))[1] AS team_by,
                  array_agg((extract(epoch FROM e.at) * 1000000)::bigint ORDER BY e.at, e.id)
                    FILTER (WHERE e.type IN ('Assigned', 'Unassigned')) AS assigned_us,
                  array_agg(CASE WHEN e.type = 'Assigned' THEN e.payload->>'agent_id' END ORDER BY e.at, e.id)
                    FILTER (WHERE e.type IN ('Assigned', 'Unassigned')) AS assigned
           FROM conversation_events e
             CROSS JOIN LATERAL (SELECT e.type = 'StatusChanged' AND e.payload->>'status' = 'resolved'
                                        AND e.payload->>'by_kind' = 'agent' AS resolved) AS x
           WHERE e.conversation_id = c.id AND e.at < 'epoch'::timestamptz + $2 * interval '1 microsecond'
             AND e.type IN ('PublicReplySent', 'StatusChanged', 'Assigned', 'Unassigned')) AS ev
         WHERE c.created_at < 'epoch'::timestamptz + $2 * interval '1 microsecond'
           AND (c.created_at >= 'epoch'::timestamptz + $1 * interval '1 microsecond'
                OR c.status_since >= 'epoch'::timestamptz + $1 * interval '1 microsecond'
                OR c.status IN ('open', 'pending', 'snoozed'))
         LIMIT $3",
    )
    .bind(period.start_micros())
    .bind(period.end_micros())
    .bind(one_more(cap)?)
    .fetch_all(&mut *plain(ro).await?)
    .await?;
    let rows = bounded(rows, cap)?;
    let mut facts = Vec::with_capacity(rows.len());
    for row in rows {
        let times: Vec<i64> = row.try_get::<Option<_>, _>("assigned_us")?.unwrap_or_default();
        let to: Vec<Option<String>> = row.try_get::<Option<_>, _>("assigned")?.unwrap_or_default();
        let assigned = |us: i64| -> Result<AssignedAt, ReportError> {
            let last = times.iter().zip(&to).take_while(|(at, _)| **at <= us).last();
            let at = micros(Some(us))?.ok_or(ReportError::Corrupt)?;
            Ok(AssignedAt { at, agent: agent(last.and_then(|(_, to)| to.clone()))? })
        };
        let resolved: Option<i64> = row.try_get("team_us")?;
        let by = agent(row.try_get("team_by")?)?;
        facts.push(AgentFacts {
            opened: micros(row.try_get("opened_us")?)?.ok_or(ReportError::Corrupt)?,
            first_reply: row.try_get::<Option<i64>, _>("reply_us")?.map(assigned).transpose()?,
            resolution: resolved.map(assigned).transpose()?.map(|at| (at, by)),
        });
    }
    Ok(facts)
}

/// Réponses publiques parties pendant chaque semaine de la période, par auteur (celui qui l'a mise en file). Une réponse
/// sans auteur connu ne compte pour personne. Une ligne par agent et par semaine : au-delà de la borne, refus.
async fn replies(ro: &PgPool, period: &Period) -> Result<Vec<AgentReplies>, ReportError> {
    let max = usize::from(limits::TEAM_PAGE_MAX) * usize::from(period.weeks());
    let rows = sqlx::query(
        "SELECT q.author,
                ($4::bigint[])[width_bucket((extract(epoch FROM s.at) * 1000000)::bigint, $4::bigint[])] AS start_us, count(*) AS n
         FROM conversation_events s
         CROSS JOIN LATERAL (
           SELECT q.payload->>'author_id' AS author FROM conversation_events q
           WHERE q.conversation_id = s.conversation_id AND q.type = 'PublicReplyQueued'
             AND q.payload->>'message_id' = s.payload->>'message_id'
           LIMIT 1) AS q
         WHERE s.type = 'PublicReplySent' AND q.author IS NOT NULL
           AND s.at >= 'epoch'::timestamptz + $1 * interval '1 microsecond'
           AND s.at < 'epoch'::timestamptz + $2 * interval '1 microsecond'
         GROUP BY 1, 2
         LIMIT $3",
    )
    .bind(period.start_micros())
    .bind(period.end_micros())
    .bind(one_more(max)?)
    .bind(period.starts(period.weeks()))
    .fetch_all(&mut *plain(ro).await?)
    .await?;
    let rows = bounded(rows, max)?;
    let mut found = Vec::with_capacity(rows.len());
    for row in rows {
        let start = micros(Some(row.try_get("start_us")?))?.ok_or(ReportError::Corrupt)?;
        found.push(AgentReplies {
            agent: agent(row.try_get("author")?)?.ok_or(ReportError::Corrupt)?,
            week: period.week_of(start).ok_or(ReportError::Corrupt)?,
            count: u64::try_from(row.try_get::<i64, _>("n")?).map_err(|_| ReportError::Corrupt)?,
        });
    }
    Ok(found)
}

/// Borne d'une lecture : une ligne de plus que `max`, pour voir qu'il y en a trop (`bounded`).
fn one_more(max: usize) -> Result<i64, ReportError> {
    Ok(i64::try_from(max).map_err(|_| ReportError::TooMany)?.saturating_add(1))
}

fn bounded<T>(rows: Vec<T>, max: usize) -> Result<Vec<T>, ReportError> {
    if rows.len() > max { Err(ReportError::TooMany) } else { Ok(rows) }
}

fn agent(value: Option<String>) -> Result<Option<AgentId>, ReportError> {
    value.map(|id| AgentId::parse(&id).map_err(|_| ReportError::Corrupt)).transpose()
}

fn micros(value: Option<i64>) -> Result<Option<Timestamp>, ReportError> {
    value.map(|m| Timestamp::from_unix_micros(m).map_err(|_| ReportError::Corrupt)).transpose()
}

fn duration_micros(d: std::time::Duration) -> Result<i64, ReportError> {
    i64::try_from(d.as_micros()).map_err(|_| ReportError::Corrupt)
}

/// Faits et stock de `period`, au plus `cap` demandes lues. La première résolution par un agent n'est lue (avec son
/// retour) que si elle tombe dans la période : hors période, elle ne compte nulle part. Le retour est le premier message
/// du client (`MessageReceived`) après elle, quel que soit le statut à ce moment ; la réception ne l'écrit ni pour un
/// rebond, ni pour un indésirable, ni pour une auto-réponse reconnue à ses en-têtes (`domain::classify`).
pub async fn read_capped(ro: &PgPool, period: &Period, cap: usize) -> Result<Dataset, ReportError> {
    let query = sqlx::query(
        "WITH c AS (
           SELECT id, created_at, channel::text AS channel, priority::text AS priority, language, product, topic, bot_version IS NOT NULL AS via_bot
           FROM conversations
           WHERE created_at < 'epoch'::timestamptz + $2 * interval '1 microsecond'
             AND (created_at >= 'epoch'::timestamptz + $1 * interval '1 microsecond'
                  OR status_since >= 'epoch'::timestamptz + $1 * interval '1 microsecond'
                  OR status IN ('open', 'pending', 'snoozed'))
           LIMIT $3),
         ev AS (
           SELECT c.id AS conversation_id,
                  (SELECT min(e.at) FROM conversation_events e
                   WHERE e.conversation_id = c.id AND e.type = 'PublicReplySent') AS reply_at,
                  (SELECT min(e.at) FROM conversation_events e
                   WHERE e.conversation_id = c.id AND e.type = 'StatusChanged'
                     AND e.payload->>'status' = 'resolved' AND e.payload->>'by_kind' = 'agent') AS team_at,
                  (SELECT min(e.at) FROM conversation_events e
                   WHERE e.conversation_id = c.id AND e.type = 'StatusChanged'
                     AND e.payload->>'status' = 'resolved' AND e.payload->>'by_kind' = 'system') AS system_at
           FROM c),
         follow AS (
           SELECT ev.conversation_id, min(n.created_at) AS at
           FROM ev JOIN conversations n ON n.previous_conversation_id = ev.conversation_id AND n.created_at > ev.team_at
           WHERE n.created_at >= 'epoch'::timestamptz + $1 * interval '1 microsecond'
           GROUP BY ev.conversation_id)
         SELECT (extract(epoch FROM c.created_at) * 1000000)::bigint AS opened_us, c.channel, c.priority, c.language,
                c.product, c.topic, c.via_bot,
                (extract(epoch FROM ev.reply_at) * 1000000)::bigint AS reply_us,
                (extract(epoch FROM ev.system_at) * 1000000)::bigint AS system_us,
                (extract(epoch FROM x.team_at) * 1000000)::bigint AS team_us,
                (extract(epoch FROM x.reopened) * 1000000)::bigint AS reopened_us,
                (extract(epoch FROM follow.at) * 1000000)::bigint AS follow_us
         FROM c LEFT JOIN ev ON ev.conversation_id = c.id
                LEFT JOIN follow ON follow.conversation_id = c.id
                LEFT JOIN LATERAL (
                  SELECT ev.team_at,
                         (SELECT min(e.at) FROM conversation_events e
                          WHERE e.conversation_id = c.id AND e.type = 'MessageReceived' AND e.at > ev.team_at) AS reopened
                  WHERE ev.team_at >= 'epoch'::timestamptz + $1 * interval '1 microsecond'
                    AND ev.team_at < 'epoch'::timestamptz + $2 * interval '1 microsecond') AS x ON true",
    )
    .bind(period.start_micros())
    .bind(period.end_micros())
    .bind(one_more(cap)?);
    let facts = async { query.fetch_all(&mut *plain(ro).await?).await };
    let counts = async { Ok::<_, ReportError>((opened_before(ro, period).await?, stock(ro, period).await?)) };
    let (rows, counts) = join(facts, counts).await;
    let (rows, (opened_before, stock)) = (rows?, counts?);
    let rows = bounded(rows, cap)?;
    let mut facts = Vec::with_capacity(rows.len());
    for row in rows {
        facts.push(ConversationFacts {
            opened: micros(row.try_get("opened_us")?)?.ok_or(ReportError::Corrupt)?,
            channel: Channel::parse(row.try_get("channel")?).map_err(|_| ReportError::Corrupt)?,
            via_bot: row.try_get("via_bot")?,
            priority: Priority::parse(row.try_get("priority")?).ok_or(ReportError::Corrupt)?,
            language: row.try_get("language")?,
            product: row.try_get("product")?,
            topic: row.try_get("topic")?,
            first_reply: micros(row.try_get("reply_us")?)?,
            team_resolution: match micros(row.try_get("team_us")?)? {
                Some(at) => Some(Resolution {
                    at,
                    reopened: micros(row.try_get("reopened_us")?)?,
                    follow_up: micros(row.try_get("follow_us")?)?,
                }),
                None => None,
            },
            system_resolution: micros(row.try_get("system_us")?)?,
        });
    }
    Ok(Dataset { facts, opened_before, stock })
}

/// Attend deux lectures à la fois (le pool `app_ro` des chiffres a deux connexions, à part de celui de l'empreinte d'audit), sans dépendance de plus.
async fn join<A: Future, B: Future>(a: A, b: B) -> (A::Output, B::Output) {
    let (mut a, mut b) = (pin!(a), pin!(b));
    let (mut done_a, mut done_b) = (None, None);
    poll_fn(|cx| {
        if done_a.is_none()
            && let Poll::Ready(v) = a.as_mut().poll(cx)
        {
            done_a = Some(v);
        }
        if done_b.is_none()
            && let Poll::Ready(v) = b.as_mut().poll(cx)
        {
            done_b = Some(v);
        }
        match (done_a.take(), done_b.take()) {
            (Some(x), Some(y)) => Poll::Ready((x, y)),
            (x, y) => {
                (done_a, done_b) = (x, y);
                Poll::Pending
            }
        }
    })
    .await
}

/// Demandes ouvertes chaque semaine des `limits::REPORT_TREND_WEEKS` semaines d'avant la période (au plus 13 lignes).
async fn opened_before(ro: &PgPool, period: &Period) -> Result<Vec<WeekCount>, ReportError> {
    let rows = sqlx::query(
        "SELECT ($3::bigint[])[width_bucket((extract(epoch FROM created_at) * 1000000)::bigint, $3::bigint[])] AS start_us, count(*) AS n
         FROM conversations
         WHERE created_at >= 'epoch'::timestamptz + $1 * interval '1 microsecond'
           AND created_at < 'epoch'::timestamptz + $2 * interval '1 microsecond'
         GROUP BY 1",
    )
    .bind(period.trend_starts().first())
    .bind(period.start_micros())
    .bind(period.trend_starts())
    .fetch_all(ro)
    .await?;
    let mut counts = Vec::with_capacity(rows.len());
    for row in rows {
        let start = micros(Some(row.try_get("start_us")?))?.ok_or(ReportError::Corrupt)?;
        let count = u64::try_from(row.try_get::<i64, _>("n")?).map_err(|_| ReportError::Corrupt)?;
        counts.push(WeekCount { week: period.week_of(start).ok_or(ReportError::Corrupt)?, count });
    }
    Ok(counts)
}

/// Stock à la fin de chaque semaine : intervalles de statut (« ouverte » à la création, puis chaque `StatusChanged`,
/// chacun jusqu'au suivant) qui couvrent l'instant juste avant le lundi suivant 0 h.
async fn stock(ro: &PgPool, period: &Period) -> Result<Vec<StockCount>, ReportError> {
    let rows = sqlx::query(
        "WITH c AS (
           SELECT id, created_at FROM conversations
           WHERE created_at < 'epoch'::timestamptz + $2 * interval '1 microsecond'
             AND (status_since >= 'epoch'::timestamptz + $1 * interval '1 microsecond'
                  OR status IN ('open', 'pending', 'snoozed'))),
         pts AS (
           SELECT c.id, c.created_at, c.created_at AS at, 'open' AS status, 0 AS ord, NULL::uuid AS eid FROM c
           UNION ALL
           SELECT c.id, c.created_at, e.at, e.payload->>'status', 1, e.id
           FROM c JOIN conversation_events e ON e.conversation_id = c.id AND e.type = 'StatusChanged'),
         iv AS (
           SELECT created_at, at AS from_at, status, lead(at) OVER (PARTITION BY id ORDER BY at, ord, eid) AS to_at
           FROM pts),
         w AS (
           SELECT start_us, 'epoch'::timestamptz + next_us * interval '1 microsecond' AS t
           FROM (SELECT u, lead(u) OVER (ORDER BY u) FROM unnest($5::bigint[]) AS u) AS s (start_us, next_us)
           WHERE next_us IS NOT NULL)
         SELECT w.start_us, iv.status,
                CASE WHEN w.t - iv.created_at < $3 * interval '1 microsecond' THEN 0
                     WHEN w.t - iv.created_at <= $4 * interval '1 microsecond' THEN 1
                     ELSE 2 END AS band,
                count(*) AS n
         FROM w JOIN (SELECT * FROM iv WHERE status IN ('open', 'pending', 'snoozed')) AS iv
           ON iv.created_at < w.t AND iv.from_at < w.t AND (iv.to_at IS NULL OR iv.to_at >= w.t)
         GROUP BY 1, 2, 3",
    )
    .bind(period.start_micros())
    .bind(period.end_micros())
    .bind(duration_micros(limits::REPORT_STOCK_YOUNG)?)
    .bind(duration_micros(limits::REPORT_STOCK_OLD)?)
    .bind(period.starts(period.weeks()))
    .fetch_all(ro)
    .await?;
    let mut stock = Vec::with_capacity(rows.len());
    for row in rows {
        let start = micros(Some(row.try_get("start_us")?))?.ok_or(ReportError::Corrupt)?;
        let status = match row.try_get::<String, _>("status")?.as_str() {
            "open" => StockStatus::Open,
            "pending" => StockStatus::Pending,
            "snoozed" => StockStatus::Snoozed,
            _ => return Err(ReportError::Corrupt),
        };
        let age = match row.try_get::<i32, _>("band")? {
            0 => AgeBand::UnderThreeDays,
            1 => AgeBand::ThreeToSevenDays,
            _ => AgeBand::OverSevenDays,
        };
        let count = u64::try_from(row.try_get::<i64, _>("n")?).map_err(|_| ReportError::Corrupt)?;
        stock.push(StockCount { week: period.week_of(start).ok_or(ReportError::Corrupt)?, status, age, count });
    }
    Ok(stock)
}

/// Une réponse type active et ses insertions (F-REPORT-3.2), déjà masquées.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseUse {
    pub title: String,
    /// Une valeur par semaine de la période, dans l'ordre ; `None` : moins de `limits::REPORT_SMALL_COUNT`.
    pub weeks: Vec<Option<u64>>,
    /// Insérée au moins une fois pendant les `limits::REPORT_WEEKS_MAX` semaines qui finissent avec la période.
    pub used_recently: bool,
}

/// Les réponses actives par titre (au plus `limits::RESPONSE_LIST_MAX`), avec leurs insertions par semaine.
pub async fn responses(ro: &PgPool, _cap: &CanSeeReports, period: &Period) -> Result<Vec<ResponseUse>, ReportError> {
    let weeks = i64::from(limits::REPORT_WEEKS_MAX);
    let starts = period.starts(limits::REPORT_WEEKS_MAX);
    let rows: Vec<(String, String, Option<i64>, i64)> = sqlx::query_as(
        "WITH r AS (SELECT id::text AS id, title FROM responses WHERE archived_at IS NULL
                    ORDER BY lower(title), title, id LIMIT $4),
              u AS (SELECT payload->>'response_id' AS id,
                           width_bucket((extract(epoch FROM at) * 1000000)::bigint, $3::bigint[])::bigint - 1 AS slot
                    FROM conversation_events WHERE type = 'ResponseInserted'
                      AND at >= 'epoch'::timestamptz + $1 * interval '1 microsecond'
                      AND at < 'epoch'::timestamptz + $2 * interval '1 microsecond')
         SELECT r.id, r.title, u.slot, count(u.id) FROM r LEFT JOIN u ON u.id = r.id
         GROUP BY r.id, r.title, u.slot ORDER BY lower(r.title), r.title, r.id",
    )
    .bind(starts.first())
    .bind(period.end_micros())
    .bind(starts)
    .bind(i64::try_from(limits::RESPONSE_LIST_MAX).map_err(|_| ReportError::Corrupt)?)
    .fetch_all(ro)
    .await?;
    let first = weeks - i64::from(period.weeks());
    let mut found: Vec<(String, ResponseUse)> = Vec::new();
    for (id, title, slot, count) in rows {
        if found.last().is_none_or(|(last, _)| *last != id) {
            let empty = vec![None; usize::from(period.weeks())];
            found.push((id, ResponseUse { title, weeks: empty, used_recently: false }));
        }
        let (Some((_, response)), Some(slot)) = (found.last_mut(), slot) else { continue };
        response.used_recently = true;
        let count = u64::try_from(count).map_err(|_| ReportError::Corrupt)?;
        if let Some(cell) = usize::try_from(slot - first).ok().and_then(|i| response.weeks.get_mut(i)) {
            *cell = report_mask::count(count);
        }
    }
    Ok(found.into_iter().map(|(_, response)| response).collect())
}

/// Chiffres de priorité 2 (F-REPORT-3.1, 3.3 et 3.4), déjà masqués : par semaine, et les thèmes à proposer au bot sur
/// toute la période.
pub async fn improve(
    ro: &PgPool,
    _cap: &CanSeeReports,
    period: &Period,
) -> Result<(Vec<ImproveWeek>, Vec<String>), ReportError> {
    let max = limits::REPORT_CONVERSATIONS_MAX;
    let mut tx = plain(ro).await?;
    // Demandes dont la première résolution par un agent tombe dans la période. Une réponse compte si elle a été mise en
    // file avant cette résolution et qu'elle est partie, même après (« répondre et résoudre »).
    let rows: Vec<(i64, Option<String>, i64, bool)> = sqlx::query_as(
        // Parties des demandes qui ont changé de statut depuis le début (index sur `status_since`), jamais de tout le
        // journal : le coût ne grandit pas avec l'ancienneté de la base.
        "WITH r AS (SELECT c.id, c.topic, f.at FROM conversations c
                    CROSS JOIN LATERAL (
                      SELECT min(e.at) AS at FROM conversation_events e
                      WHERE e.conversation_id = c.id AND e.type = 'StatusChanged' AND e.payload->>'status' = 'resolved'
                        AND e.payload->>'by_kind' = 'agent') f
                    WHERE c.status_since >= 'epoch'::timestamptz + $1 * interval '1 microsecond'
                      AND c.created_at < 'epoch'::timestamptz + $2 * interval '1 microsecond'
                      AND f.at >= 'epoch'::timestamptz + $1 * interval '1 microsecond'
                      AND f.at < 'epoch'::timestamptz + $2 * interval '1 microsecond')
         SELECT (extract(epoch FROM r.at) * 1000000)::bigint, r.topic,
                (SELECT count(*) FROM conversation_events q
                 WHERE q.conversation_id = r.id AND q.type = 'PublicReplyQueued' AND q.at <= r.at
                   AND EXISTS (SELECT 1 FROM conversation_events s
                               WHERE s.conversation_id = r.id AND s.type = 'PublicReplySent'
                                 AND s.payload->>'message_id' = q.payload->>'message_id')),
                EXISTS (SELECT 1 FROM conversation_events i
                        WHERE i.conversation_id = r.id AND i.type = 'ResponseInserted' AND i.at <= r.at)
         FROM r
         LIMIT $3",
    )
    .bind(period.start_micros())
    .bind(period.end_micros())
    .bind(one_more(max)?)
    .fetch_all(&mut *tx)
    .await?;
    let mut resolved = Vec::with_capacity(rows.len());
    for (at, topic, replies, from_library) in bounded(rows, max)? {
        let at = micros(Some(at))?.ok_or(ReportError::Corrupt)?;
        let replies = u64::try_from(replies).map_err(|_| ReportError::Corrupt)?;
        resolved.push((at, Exchange { topic, replies, from_library }));
    }
    let rows: Vec<(i64, i32)> = sqlx::query_as(
        "SELECT (extract(epoch FROM created_at) * 1000000)::bigint,
                extract(epoch FROM (created_at AT TIME ZONE $4) - (created_at AT TIME ZONE 'UTC'))::int
         FROM conversations
         WHERE created_at >= 'epoch'::timestamptz + $1 * interval '1 microsecond'
           AND created_at < 'epoch'::timestamptz + $2 * interval '1 microsecond'
         LIMIT $3",
    )
    .bind(period.start_micros())
    .bind(period.end_micros())
    .bind(one_more(max)?)
    .bind(period.zone().as_str())
    .fetch_all(&mut *tx)
    .await?;
    let mut opened = Vec::with_capacity(rows.len());
    for (at, offset) in bounded(rows, max)? {
        opened.push((micros(Some(at))?.ok_or(ReportError::Corrupt)?, offset));
    }
    let exchanges: Vec<Exchange> = resolved.iter().map(|(_, e)| e.clone()).collect();
    let candidates = report_improve::automation_candidates(&exchanges);
    Ok((report_improve::weekly(period, &resolved, &opened), candidates))
}
