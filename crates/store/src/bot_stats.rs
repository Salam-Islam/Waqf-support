//! Chiffres anonymes du bot (P5-T8a, F-BOT-10, BOT §11) : compteurs par jour, version, langue, canal, bloc et événement. L'écriture est
//! publique : rien de ce qui est reçu n'y entre sans avoir été comparé à la version suivie. Ni heure, ni personne, ni texte.

use std::collections::BTreeMap;
use std::sync::Arc;

use domain::authz::{CanFollowBot, CanSeeBot};
use domain::bot::count::{Batch, Event, Subjects};
use domain::bot::figures::{Begun, Count, Origin, Release, Week, entries, numbered_as_draft, same_numbering};
use domain::bot::graph::walk;
use domain::bot::graph::{BlockId, FlowId, Graph};
use domain::report::Period;
use domain::{Locale, Timestamp, limits};
use sqlx::{PgConnection, PgPool};
use tokio::sync::Mutex;

use crate::bot_trail::{in_graph, in_service, texts};
use crate::conversation::RepoError;

/// Ce que chaque version peut compter, gardé en mémoire : une version ne change pas, et son graphe est long à lire. La base dit à chaque
/// envoi si elle est encore en service.
#[derive(Default)]
pub struct Known(Mutex<BTreeMap<i64, Arc<Counted>>>);

struct Counted {
    languages: Vec<Locale>,
    subjects: Subjects,
    entries: BTreeMap<FlowId, BlockId>,
}

impl Known {
    /// Un seul calcul à la fois : les autres envois attendent le sien. `None` : version caviardée depuis, ou illisible.
    async fn of(&self, conn: &mut PgConnection, version: i64) -> Result<Option<Arc<Counted>>, RepoError> {
        let mut known = self.0.lock().await;
        if let Some(counted) = known.get(&version) {
            return Ok(Some(Arc::clone(counted)));
        }
        let Some(texts) = texts(conn, version).await? else { return Ok(None) };
        let languages: Vec<String> = sqlx::query_scalar("SELECT unnest(languages) FROM bot_versions WHERE number = $1")
            .bind(version)
            .fetch_all(conn)
            .await?;
        let languages = languages.iter().filter_map(|code| Locale::parse(code).ok()).collect();
        let read = |graph: &Graph| (Subjects::of(graph), entries(graph));
        let Some((subjects, entries)) = in_graph(texts, read).await else { return Ok(None) };
        let counted = Arc::new(Counted { languages, subjects, entries });
        known.insert(version, Arc::clone(&counted));
        forget_oldest(&mut known);
        Ok(Some(counted))
    }
}

/// Garde les `BOT_COUNTED_VERSIONS_MAX` versions les plus récentes ; une seule entre à la fois.
fn forget_oldest<V>(known: &mut BTreeMap<i64, V>) {
    let oldest = known.keys().rev().nth(limits::BOT_COUNTED_VERSIONS_MAX).copied();
    oldest.and_then(|version| known.remove(&version));
}

/// Compte ce que la version suivie peut compter ; rend le nombre de compteurs changés. Zéro, sans dire pourquoi : version inconnue,
/// remplacée depuis plus de `BOT_TRAIL_KEPT`, bot arrêté, langue non servie, événements impossibles, ou compteurs à leur plafond du
/// jour (`BOT_COUNT_DAY_MAX`). À appeler dans une transaction.
pub async fn record(conn: &mut PgConnection, known: &Known, batch: &Batch, now: Timestamp) -> Result<u64, RepoError> {
    let Some((version, true)) = in_service(conn, batch.version(), now).await? else { return Ok(0) };
    let Some(counted) = known.of(conn, version).await? else { return Ok(0) };
    if !counted.languages.contains(&batch.locale()) {
        return Ok(0);
    }
    let fits = batch.events().iter().filter(|(block, event)| counted.subjects.counts(*block, *event));
    let (blocks, events): (Vec<i64>, Vec<&str>) =
        fits.map(|(block, event)| (i64::from(block.get()), event.code())).unzip();
    if blocks.is_empty() {
        return Ok(0);
    }
    // Toujours dans le même ordre : deux envois simultanés ne s'attendent pas l'un l'autre.
    let done = sqlx::query(
        "INSERT INTO bot_stats_daily AS s (day, version, lang, channel, block, event, count)
         SELECT (('epoch'::timestamptz + $1 * interval '1 microsecond') AT TIME ZONE 'UTC')::date, $2, $3, $4, e.block, e.event, 1
         FROM unnest($5::bigint[], $6::text[]) AS e (block, event) ORDER BY e.block, e.event
         ON CONFLICT (day, version, lang, channel, block, event) DO UPDATE SET count = s.count + 1 WHERE s.count < $7",
    )
    .bind(now.as_unix_micros())
    .bind(version)
    .bind(batch.locale().as_str())
    .bind(batch.channel().code())
    .bind(blocks)
    .bind(events)
    .bind(limits::BOT_COUNT_DAY_MAX)
    .execute(conn)
    .await?;
    Ok(done.rows_affected())
}

/// Chiffres d'une période : les compteurs de chaque bloc, semaine par semaine, et les demandes créées depuis lui.
#[derive(Debug, Default)]
pub struct Read {
    pub weeks: Vec<Week>,
    pub requests: BTreeMap<BlockId, u64>,
    /// Visites commencées dans chaque parcours des versions comptées.
    pub flows: BTreeMap<FlowId, Begun>,
    /// Le bot a été en ligne, mais aucune version n'a les numéros de blocs demandés.
    pub renumbered: bool,
}

/// Les blocs dont on veut les chiffres.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Of {
    /// Ceux de la dernière version.
    Online,
    /// Ceux des changements en attente, à cet instant.
    Draft(Timestamp),
}

/// Une version : numéro, origine, empreinte du contenu, date.
type ReleaseRow = (i64, String, Vec<u8>, i64);

/// Les chiffres du bot sur `period`, versions du même bot confondues ([`same_numbering`]). `journal` : lecteur du journal d'audit
/// (`app_ro`), le seul endroit qui garde la date de chaque import.
pub async fn figures(
    conn: &mut PgConnection,
    journal: &mut PgConnection,
    known: &Known,
    _cap: &CanSeeBot,
    period: &Period,
    of: Of,
) -> Result<Read, RepoError> {
    let (versions, online) = numbered(conn, journal, of).await?;
    let counts: Vec<(i32, i64, String, i64, bool)> = sqlx::query_as(
        "SELECT (day - (('epoch'::timestamptz + $1 * interval '1 microsecond') AT TIME ZONE 'UTC')::date) / 7 AS week, block, event, sum(count)::bigint, bool_or(count >= $4) FROM bot_stats_daily
         WHERE day >= (('epoch'::timestamptz + $1 * interval '1 microsecond') AT TIME ZONE 'UTC')::date
           AND day < (('epoch'::timestamptz + $2 * interval '1 microsecond') AT TIME ZONE 'UTC')::date AND version = ANY($3)
         GROUP BY week, block, event",
    )
    .bind(period.start_micros())
    .bind(period.end_micros())
    .bind(&versions)
    .bind(limits::BOT_COUNT_DAY_MAX)
    .fetch_all(&mut *conn)
    .await?;
    let mut weeks: Vec<Week> = period.each().map(|_| Week::default()).collect();
    for (week, id, event, count, capped) in counts {
        let week = usize::try_from(week).ok().and_then(|week| weeks.get_mut(week)).ok_or(RepoError::Corrupt)?;
        let event = Event::parse(&event).ok_or(RepoError::Corrupt)?;
        week.counts.push(Count { block: block(id)?, event, count: whole(count)?, capped });
    }
    let flows = begun(conn, known, period, &versions, &mut weeks).await?;
    // Le deuxième nombre de `bot_from` (`Origin::code`) est le bloc.
    let requests: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT split_part(bot_from, '.', 2)::bigint AS block, count(*) FROM conversations
         WHERE created_at >= 'epoch'::timestamptz + $1 * interval '1 microsecond'
           AND created_at < 'epoch'::timestamptz + $2 * interval '1 microsecond' AND bot_version = ANY($3)
         GROUP BY block",
    )
    .bind(period.start_micros())
    .bind(period.end_micros())
    .bind(&versions)
    .fetch_all(conn)
    .await?;
    Ok(Read {
        weeks,
        requests: requests.into_iter().map(|(id, n)| Ok((block(id)?, whole(n)?))).collect::<Result<_, RepoError>>()?,
        flows,
        renumbered: versions.is_empty() && online,
    })
}

/// Les versions qui numérotent leurs blocs comme `of`, et `true` si le bot a déjà été en ligne.
async fn numbered(conn: &mut PgConnection, journal: &mut PgConnection, of: Of) -> Result<(Vec<i64>, bool), RepoError> {
    let mut rows: Vec<ReleaseRow> = sqlx::query_as(
        "SELECT number, origin, content_digest, (extract(epoch FROM created_at) * 1000000)::bigint
         FROM bot_versions ORDER BY number DESC LIMIT $1",
    )
    .bind(limits::BOT_FIGURES_VERSIONS_MAX)
    .fetch_all(&mut *conn)
    .await?;
    rows.reverse();
    let releases = rows.into_iter().map(release).collect::<Result<Vec<_>, _>>()?;
    let imports: Vec<i64> = sqlx::query_scalar(
        "SELECT (extract(epoch FROM at) * 1000000)::bigint FROM audit.audit_log WHERE action = 'bot.imported' ORDER BY seq",
    )
    .fetch_all(journal)
    .await?;
    let imports = imports.into_iter().map(instant).collect::<Result<Vec<_>, _>>()?;
    let versions = match of {
        Of::Online => same_numbering(&releases, &imports),
        Of::Draft(now) => numbered_as_draft(&releases, &imports, now),
    };
    Ok((versions.into_iter().collect(), !releases.is_empty()))
}

/// Des demandes qui ont quitté le bot au même endroit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handed {
    pub origin: walk::Origin,
    /// Le bot leur a posé une étiquette en route.
    pub filed: bool,
    pub count: u64,
    /// Les `BOT_GAP_REQUESTS_MAX` dernières, la plus récente d'abord ; celles d'une personne effacée après les autres, sans texte.
    pub latest: Vec<Request>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub number: i64,
    /// Jour UTC, `AAAA-MM-JJ`.
    pub day: String,
    /// Début de son premier message, tel qu'en base.
    pub said: String,
}

/// Origine, classée, combien, puis une demande : numéro, jour, début du message.
type HandedRow = (String, bool, i64, i64, String, String);

/// Les demandes venues du bot en ligne entre ces deux instants (le second exclu), indésirables mises à part, par endroit quitté
/// (P6-T8) : celui qui en a le plus d'abord. Montre des messages : réservé à qui suit le bot (D8), qui lit déjà les demandes (D1).
/// `journal` : comme [`figures`].
pub async fn handed(
    conn: &mut PgConnection,
    journal: &mut PgConnection,
    _cap: &CanFollowBot,
    (since, until): (Timestamp, Timestamp),
) -> Result<Vec<Handed>, RepoError> {
    let (versions, _) = numbered(conn, journal, Of::Online).await?;
    let rows: Vec<HandedRow> = sqlx::query_as(
        "WITH left_bot AS (
           SELECT c.id, c.number, c.created_at, c.bot_from, p.erased_at IS NOT NULL AS erased,
                  EXISTS (SELECT 1 FROM conversation_events e
                          WHERE e.conversation_id = c.id AND e.type = 'Tagged' AND e.actor_kind = 'system') AS filed
           FROM conversations c JOIN contacts p ON p.id = c.contact_id
           WHERE c.created_at >= 'epoch'::timestamptz + $1 * interval '1 microsecond'
             AND c.created_at < 'epoch'::timestamptz + $2 * interval '1 microsecond'
             AND c.bot_version = ANY($3) AND c.status <> 'spam'),
         ranked AS (
           SELECT *, count(*) OVER (PARTITION BY bot_from, filed) AS total,
                  row_number() OVER (PARTITION BY bot_from, filed ORDER BY erased, created_at DESC, id DESC) AS rank
           FROM left_bot)
         SELECT r.bot_from, r.filed, r.total, r.number, to_char(r.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD'),
                coalesce((SELECT left(m.body_text, $5) FROM messages m
                          WHERE m.conversation_id = r.id AND m.kind = 'inbound' AND NOT r.erased ORDER BY m.created_at, m.id LIMIT 1), '')
         FROM ranked r WHERE r.rank <= $4 ORDER BY r.total DESC, r.bot_from, r.filed, r.rank",
    )
    .bind(since.as_unix_micros())
    .bind(until.as_unix_micros())
    .bind(&versions)
    .bind(i64::from(limits::BOT_GAP_REQUESTS_MAX))
    .bind(i32::from(limits::INBOX_PREVIEW_CHARS))
    .fetch_all(conn)
    .await?;
    let mut handed: Vec<Handed> = Vec::new();
    for (from, filed, count, number, day, said) in rows {
        let origin = walk::Origin::parse(&from).ok_or(RepoError::Corrupt)?;
        let request = Request { number, day, said };
        match handed.last_mut().filter(|last| last.origin == origin && last.filed == filed) {
            Some(last) => last.latest.push(request),
            None => handed.push(Handed { origin, filed, count: whole(count)?, latest: vec![request] }),
        }
    }
    Ok(handed)
}

/// Visites commencées chaque semaine, écrites dans `weeks`, et dans chaque parcours : celles du premier écran, qui change d'une version
/// à l'autre.
async fn begun(
    conn: &mut PgConnection,
    known: &Known,
    period: &Period,
    versions: &[i64],
    weeks: &mut [Week],
) -> Result<BTreeMap<FlowId, Begun>, RepoError> {
    let counted: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT version FROM bot_stats_daily
         WHERE day >= (('epoch'::timestamptz + $1 * interval '1 microsecond') AT TIME ZONE 'UTC')::date
           AND day < (('epoch'::timestamptz + $2 * interval '1 microsecond') AT TIME ZONE 'UTC')::date AND version = ANY($3)
         ORDER BY version DESC",
    )
    .bind(period.start_micros())
    .bind(period.end_micros())
    .bind(versions)
    .fetch_all(&mut *conn)
    .await?;
    let (mut firsts, mut last) = (BTreeMap::new(), BTreeMap::new());
    let mut flows: BTreeMap<FlowId, Begun> = BTreeMap::new();
    for version in counted {
        // Une version caviardée ne se lit plus : la suivante dit le mieux où elle commençait.
        if let Some(counted) = known.of(conn, version).await? {
            last.clone_from(&counted.entries);
        }
        flows.extend(last.keys().map(|flow| (*flow, Begun::default())));
        firsts.insert(version, last.clone());
    }
    let asked =
        firsts.iter().flat_map(|(version, flows)| flows.values().map(|block| (*version, i64::from(block.get()))));
    let (versions, blocks): (Vec<i64>, Vec<i64>) = asked.unzip();
    let rows: Vec<(i32, i64, i64, i64, bool)> = sqlx::query_as(
        "SELECT (day - (('epoch'::timestamptz + $1 * interval '1 microsecond') AT TIME ZONE 'UTC')::date) / 7 AS week, version, block,
           sum(count)::bigint, bool_or(count >= $5)
         FROM bot_stats_daily
         WHERE day >= (('epoch'::timestamptz + $1 * interval '1 microsecond') AT TIME ZONE 'UTC')::date
           AND day < (('epoch'::timestamptz + $2 * interval '1 microsecond') AT TIME ZONE 'UTC')::date
           AND event = 'shown' AND (version, block) IN (SELECT * FROM unnest($3::bigint[], $4::bigint[]))
         GROUP BY week, version, block",
    )
    .bind(period.start_micros())
    .bind(period.end_micros())
    .bind(versions)
    .bind(blocks)
    .bind(limits::BOT_COUNT_DAY_MAX)
    .fetch_all(conn)
    .await?;
    for (week, version, id, count, capped) in rows {
        let week = usize::try_from(week).ok().and_then(|week| weeks.get_mut(week)).ok_or(RepoError::Corrupt)?;
        let (id, count) = (block(id)?, whole(count)?);
        week.begun = week.begun.saturating_add(count);
        // Deux parcours peuvent commencer dans le même sous-parcours : ses visites comptent pour chacun.
        for (flow, _) in firsts.get(&version).into_iter().flatten().filter(|(_, first)| **first == id) {
            let begun = flows.entry(*flow).or_default();
            begun.count = begun.count.saturating_add(count);
            begun.capped |= capped;
        }
    }
    Ok(flows)
}

fn release((number, origin, content, at): ReleaseRow) -> Result<Release, RepoError> {
    let origin = match origin.as_str() {
        "first" => Origin::First,
        "publish" => Origin::Publish,
        "fix" | "withdraw" => Origin::Fix,
        "rollback" => Origin::Rollback,
        _ => return Err(RepoError::Corrupt),
    };
    let content = content.try_into().map_err(|_| RepoError::Corrupt)?;
    Ok(Release { number, origin, content, at: instant(at)? })
}

fn instant(micros: i64) -> Result<Timestamp, RepoError> {
    Timestamp::from_unix_micros(micros).map_err(|_| RepoError::Corrupt)
}

fn block(id: i64) -> Result<BlockId, RepoError> {
    u32::try_from(id).ok().and_then(|id| BlockId::new(id).ok()).ok_or(RepoError::Corrupt)
}

fn whole(n: i64) -> Result<u64, RepoError> {
    u64::try_from(n).map_err(|_| RepoError::Corrupt)
}

/// Oublie les jours plus vieux que `BOT_COUNT_KEEP`, au plus `ACCESS_PURGE_BATCH_MAX` compteurs ; rend leur nombre.
pub async fn purge(pool: &PgPool, now: Timestamp) -> Result<u64, RepoError> {
    let Ok(cutoff) = now.checked_sub(limits::BOT_COUNT_KEEP) else { return Ok(0) };
    let done = sqlx::query(
        "DELETE FROM bot_stats_daily WHERE (day, version, lang, channel, block, event) IN (
           SELECT day, version, lang, channel, block, event FROM bot_stats_daily
            WHERE day < (('epoch'::timestamptz + $1 * interval '1 microsecond') AT TIME ZONE 'UTC')::date ORDER BY day LIMIT $2)",
    )
    .bind(cutoff.as_unix_micros())
    .bind(limits::ACCESS_PURGE_BATCH_MAX)
    .execute(pool)
    .await?;
    Ok(done.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ac_p5_t8_memory_keeps_the_latest_versions() {
        let max = i64::try_from(limits::BOT_COUNTED_VERSIONS_MAX).unwrap_or(0);
        let mut known: BTreeMap<i64, ()> = (1..=max).map(|version| (version, ())).collect();
        forget_oldest(&mut known);
        assert!(known.keys().copied().eq(1..=max), "pleine, rien ne sort : {known:?}");
        known.insert(max + 1, ());
        forget_oldest(&mut known);
        assert!(known.keys().copied().eq(2..=max + 1), "la plus ancienne sort : {known:?}");
    }
}
