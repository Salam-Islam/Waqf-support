//! Chiffres de l'équipe, priorité 1 (P2-T6a, SPEC F-REPORT-1, F-REPORT-5) : lecture seule, pool au rôle `app_ro`.
//! Ne lit que des colonnes permises à `app_ro` (migration 0002) : jamais d'objet, de texte ni de donnée de contact.
//! Le calcul est dans `domain::report` ; ici, trois requêtes bornées :
//! - les faits de chaque demande ouverte dans la période ou qui a pu y changer de statut : au plus
//!   `limits::REPORT_CONVERSATIONS_MAX`, sinon refus plutôt qu'un chiffre faux ;
//! - les demandes ouvertes par semaine pendant les 13 semaines d'avant (tendance), comptées par la base ;
//! - le stock au dimanche 24:00 de chaque semaine, compté par statut et tranche d'âge (au plus 13 × 3 × 3 lignes).
//!
//! Une semaine y fait 168 heures écoulées, jamais « 7 jours » (qui suivraient l'heure d'été du fuseau de la session).
//! Le statut d'une demande à un instant est celui de son dernier `StatusChanged` d'avant, « ouverte » avant le
//! premier (une demande naît ouverte, `store::ingest`).

use domain::report::{
    AgeBand, Channel, ConversationFacts, Period, Resolution, StockCount, StockStatus, Targets, Week, WeekCount,
    WeekFigures,
};
use domain::{Timestamp, limits};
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
    #[error("trop de demandes pour un calcul")]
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

/// Chiffres de chaque semaine de `period` (`ro` : pool au rôle `app_ro`).
pub async fn weekly(ro: &PgPool, period: &Period, targets: &Targets) -> Result<Vec<WeekFigures>, ReportError> {
    let data = read_capped(ro, period, limits::REPORT_CONVERSATIONS_MAX).await?;
    Ok(domain::report::weekly(period, &data.facts, &data.opened_before, &data.stock, targets))
}

fn micros(value: Option<i64>) -> Result<Option<Timestamp>, ReportError> {
    value.map(|m| Timestamp::from_unix_micros(m).map_err(|_| ReportError::Corrupt)).transpose()
}

fn duration_micros(d: std::time::Duration) -> Result<i64, ReportError> {
    i64::try_from(d.as_micros()).map_err(|_| ReportError::Corrupt)
}

/// Faits et stock de `period`, au plus `cap` demandes lues. La première résolution par un agent n'est lue (avec ses
/// retours) que si elle tombe dans la période : hors période, elle ne compte nulle part. Un retour du client est un
/// passage à « ouverte » qui n'est pas d'un agent, qui n'est pas le réveil d'une demande reportée (passage depuis
/// « reportée » à son échéance ou après) et qui n'accompagne pas un échec d'envoi (`PublicReplyFailed` au même
/// instant) : le journal ne dit pas l'auteur d'une réception, écrite par le système.
pub async fn read_capped(ro: &PgPool, period: &Period, cap: usize) -> Result<Dataset, ReportError> {
    let limit = i64::try_from(cap).map_err(|_| ReportError::TooMany)?.saturating_add(1);
    let facts = sqlx::query(
        "WITH c AS (
           SELECT id, created_at, channel::text AS channel, language, product, topic, cardinality(bot_path) > 0 AS via_bot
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
         SELECT (extract(epoch FROM c.created_at) * 1000000)::bigint AS opened_us, c.channel, c.language, c.product,
                c.topic, c.via_bot,
                (extract(epoch FROM ev.reply_at) * 1000000)::bigint AS reply_us,
                (extract(epoch FROM ev.system_at) * 1000000)::bigint AS system_us,
                (extract(epoch FROM x.team_at) * 1000000)::bigint AS team_us,
                (extract(epoch FROM x.reopened) * 1000000)::bigint AS reopened_us,
                (extract(epoch FROM follow.at) * 1000000)::bigint AS follow_us
         FROM c LEFT JOIN ev ON ev.conversation_id = c.id
                LEFT JOIN follow ON follow.conversation_id = c.id
                LEFT JOIN LATERAL (
                  SELECT ev.team_at,
                         (SELECT min(o.at) FROM (
                            SELECT e.at, e.actor_kind, e.payload->>'status' AS status,
                                   lag(e.payload->>'status') OVER (ORDER BY e.at, e.id) AS before,
                                   lag(e.payload->>'until_us') OVER (ORDER BY e.at, e.id) AS before_until
                            FROM conversation_events e WHERE e.conversation_id = c.id AND e.type = 'StatusChanged') AS o
                          WHERE o.status = 'open' AND o.at > ev.team_at AND o.actor_kind <> 'agent'
                            AND NOT EXISTS (SELECT 1 FROM conversation_events f
                                            WHERE f.conversation_id = c.id AND f.type = 'PublicReplyFailed' AND f.at = o.at)
                            AND (o.before IS DISTINCT FROM 'snoozed'
                                 OR (extract(epoch FROM o.at) * 1000000)::bigint < (o.before_until)::bigint)) AS reopened
                  WHERE ev.team_at >= 'epoch'::timestamptz + $1 * interval '1 microsecond'
                    AND ev.team_at < 'epoch'::timestamptz + $2 * interval '1 microsecond') AS x ON true",
    )
    .bind(period.start_micros())
    .bind(period.end_micros())
    .bind(limit)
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
