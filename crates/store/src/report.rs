//! Chiffres de l'équipe, priorité 1 (P2-T6a, SPEC F-REPORT-1, F-REPORT-5) : lecture seule, pool au rôle `app_ro`.
//! Ne lit que des colonnes permises à `app_ro` (migration 0002) : jamais d'objet, de texte ni de donnée de contact.
//! Le calcul est dans `domain::report`, le masquage dans `domain::report_mask` ; ici, trois requêtes bornées :
//! - les faits de chaque demande ouverte dans la période ou qui a pu y changer de statut : au plus
//!   `limits::REPORT_CONVERSATIONS_MAX`, sinon refus plutôt qu'un chiffre faux ;
//! - les demandes ouvertes par semaine pendant les 13 semaines d'avant (tendance), comptées par la base ;
//! - le stock au dimanche 24:00 de chaque semaine, compté par statut et tranche d'âge (au plus 13 × 3 × 3 lignes).
//!
//! Les chiffres par agent (F-REPORT-4) lisent les mêmes faits, les réponses parties comptées par la base et le nom des agents.
//! Une semaine y fait 168 heures écoulées, jamais « 7 jours » (qui suivraient l'heure d'été du fuseau de la session).
//! Le statut d'une demande à un instant est celui de son dernier `StatusChanged` d'avant, « ouverte » avant le
//! premier (une demande naît ouverte, `store::ingest`).

use domain::authz::{CanSeeAgentFigures, CanSeeReports};
use domain::conversation::Priority;
use domain::report::{
    AgeBand, AgentReplies, AgentWeek, Channel, ConversationFacts, Period, Resolution, StockCount, StockStatus, Week,
    WeekCount, WeekFigures,
};
use domain::report_mask::{self, ShownWeek};
use domain::sla::SlaPolicy;
use domain::{AgentId, Timestamp, limits};
use std::future::poll_fn;
use std::pin::pin;
use std::task::Poll;

use sqlx::{PgPool, Row};

#[derive(Debug, thiserror::Error)]
pub enum ReportError {
    #[error("base de données : {0}")]
    Db(#[from] sqlx::Error),
    #[error("donnée illisible en base")]
    Corrupt,
    #[error("trop de demandes ou d'agents pour un calcul")]
    TooMany,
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
    let data = read(ro, period, limits::REPORT_CONVERSATIONS_MAX, true).await?;
    let mut figures = domain::report::agents(period, &data.facts, &replies(ro, period).await?);
    let known: Vec<String> = figures.keys().map(ToString::to_string).collect();
    let max = usize::from(limits::TEAM_PAGE_MAX);
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT id::text, display_name FROM agents
         WHERE ((disabled_at IS NULL AND role <> 'viewer') OR id = ANY($1::uuid[])) AND ($2::uuid IS NULL OR id = $2::uuid)
         ORDER BY display_name COLLATE \"und-x-icu\", id LIMIT $3",
    )
    .bind(known)
    .bind(cap.only().map(|id| id.to_string()))
    .bind(i64::from(limits::TEAM_PAGE_MAX) + 1)
    .fetch_all(ro)
    .await?;
    if rows.len() > max {
        return Err(ReportError::TooMany);
    }
    let mut found = Vec::with_capacity(rows.len());
    for (id, name) in rows {
        let agent = AgentId::parse(&id).map_err(|_| ReportError::Corrupt)?;
        let weeks = figures.remove(&agent).unwrap_or_else(|| vec![AgentWeek::default(); usize::from(period.weeks())]);
        found.push(AgentFigures { agent, name, weeks });
    }
    Ok(found)
}

/// Réponses publiques parties pendant chaque semaine de la période, par auteur (celui qui l'a mise en file).
async fn replies(ro: &PgPool, period: &Period) -> Result<Vec<AgentReplies>, ReportError> {
    let rows = sqlx::query(
        "SELECT q.payload->>'author_id' AS author,
                (extract(epoch FROM date_bin('168 hours', s.at, 'epoch'::timestamptz + $1 * interval '1 microsecond'))
                 * 1000000)::bigint AS start_us, count(*) AS n
         FROM conversation_events s
         JOIN conversation_events q ON q.conversation_id = s.conversation_id AND q.type = 'PublicReplyQueued'
                                   AND q.payload->>'message_id' = s.payload->>'message_id'
         WHERE s.type = 'PublicReplySent'
           AND s.at >= 'epoch'::timestamptz + $1 * interval '1 microsecond'
           AND s.at < 'epoch'::timestamptz + $2 * interval '1 microsecond'
         GROUP BY 1, 2",
    )
    .bind(period.start_micros())
    .bind(period.end_micros())
    .fetch_all(ro)
    .await?;
    let mut found = Vec::with_capacity(rows.len());
    for row in rows {
        let start = micros(Some(row.try_get("start_us")?))?.ok_or(ReportError::Corrupt)?;
        found.push(AgentReplies {
            agent: agent(row.try_get("author")?)?.ok_or(ReportError::Corrupt)?,
            week: Week::containing(start),
            count: u64::try_from(row.try_get::<i64, _>("n")?).map_err(|_| ReportError::Corrupt)?,
        });
    }
    Ok(found)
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
    read(ro, period, cap, false).await
}

/// `by_agent` : lit aussi qui a résolu et à qui la demande était assignée (sinon `None`) ; ces lectures doublent le temps.
async fn read(ro: &PgPool, period: &Period, cap: usize, by_agent: bool) -> Result<Dataset, ReportError> {
    let limit = i64::try_from(cap).map_err(|_| ReportError::TooMany)?.saturating_add(1);
    let facts = sqlx::query(
        "WITH c AS (
           SELECT id, created_at, channel::text AS channel, priority::text AS priority, language, product, topic, cardinality(bot_path) > 0 AS via_bot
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
                c.product, c.topic, c.via_bot, r.reply_assignee, x.team_by, x.team_assignee,
                (extract(epoch FROM ev.reply_at) * 1000000)::bigint AS reply_us,
                (extract(epoch FROM ev.system_at) * 1000000)::bigint AS system_us,
                (extract(epoch FROM x.team_at) * 1000000)::bigint AS team_us,
                (extract(epoch FROM x.reopened) * 1000000)::bigint AS reopened_us,
                (extract(epoch FROM follow.at) * 1000000)::bigint AS follow_us
         FROM c LEFT JOIN ev ON ev.conversation_id = c.id
                LEFT JOIN follow ON follow.conversation_id = c.id
                LEFT JOIN LATERAL (
                  SELECT (SELECT CASE WHEN e.type = 'Assigned' THEN e.payload->>'agent_id' END
                          FROM conversation_events e
                          WHERE e.conversation_id = c.id AND e.type IN ('Assigned', 'Unassigned') AND e.at <= ev.reply_at
                          ORDER BY e.at DESC, e.id DESC LIMIT 1) AS reply_assignee
                  WHERE $4 AND ev.reply_at >= 'epoch'::timestamptz + $1 * interval '1 microsecond'
                    AND ev.reply_at < 'epoch'::timestamptz + $2 * interval '1 microsecond') AS r ON true
                LEFT JOIN LATERAL (
                  SELECT ev.team_at,
                         (SELECT e.payload->>'by_id' FROM conversation_events e
                          WHERE $4 AND e.conversation_id = c.id AND e.type = 'StatusChanged' AND e.at = ev.team_at
                            AND e.payload->>'status' = 'resolved' AND e.payload->>'by_kind' = 'agent'
                          ORDER BY e.id LIMIT 1) AS team_by,
                         (SELECT CASE WHEN e.type = 'Assigned' THEN e.payload->>'agent_id' END
                          FROM conversation_events e
                          WHERE $4 AND e.conversation_id = c.id AND e.type IN ('Assigned', 'Unassigned') AND e.at <= ev.team_at
                          ORDER BY e.at DESC, e.id DESC LIMIT 1) AS team_assignee,
                         (SELECT min(e.at) FROM conversation_events e
                          WHERE e.conversation_id = c.id AND e.type = 'MessageReceived' AND e.at > ev.team_at) AS reopened
                  WHERE ev.team_at >= 'epoch'::timestamptz + $1 * interval '1 microsecond'
                    AND ev.team_at < 'epoch'::timestamptz + $2 * interval '1 microsecond') AS x ON true",
    )
    .bind(period.start_micros())
    .bind(period.end_micros())
    .bind(limit)
    .bind(by_agent)
    .fetch_all(ro);
    let counts = async { Ok::<_, ReportError>((opened_before(ro, period).await?, stock(ro, period).await?)) };
    let (rows, counts) = join(facts, counts).await;
    let (rows, (opened_before, stock)) = (rows?, counts?);
    if rows.len() > cap {
        return Err(ReportError::TooMany);
    }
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
            reply_assignee: agent(row.try_get("reply_assignee")?)?,
            team_resolution: match micros(row.try_get("team_us")?)? {
                Some(at) => Some(Resolution {
                    at,
                    by: agent(row.try_get("team_by")?)?,
                    assignee: agent(row.try_get("team_assignee")?)?,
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

/// Attend deux lectures à la fois (le pool `app_ro` de l'application a deux connexions), sans dépendance de plus.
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
        "SELECT (extract(epoch FROM date_bin('168 hours', created_at, 'epoch'::timestamptz + $1 * interval '1 microsecond'))
                 * 1000000)::bigint AS start_us, count(*) AS n
         FROM conversations
         WHERE created_at >= 'epoch'::timestamptz + $1 * interval '1 microsecond'
           AND created_at < 'epoch'::timestamptz + $2 * interval '1 microsecond'
         GROUP BY 1",
    )
    .bind(period.trend_start_micros())
    .bind(period.start_micros())
    .fetch_all(ro)
    .await?;
    let mut counts = Vec::with_capacity(rows.len());
    for row in rows {
        let start = micros(Some(row.try_get("start_us")?))?.ok_or(ReportError::Corrupt)?;
        let count = u64::try_from(row.try_get::<i64, _>("n")?).map_err(|_| ReportError::Corrupt)?;
        counts.push(WeekCount { week: Week::containing(start), count });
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
           SELECT (extract(epoch FROM s) * 1000000)::bigint AS start_us, s + interval '168 hours' AS t
           FROM generate_series('epoch'::timestamptz + $1 * interval '1 microsecond',
                                'epoch'::timestamptz + $2 * interval '1 microsecond' - interval '168 hours',
                                interval '168 hours') AS s)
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
        stock.push(StockCount { week: Week::containing(start), status, age, count });
    }
    Ok(stock)
}
