//! File des annonces par email (P5-T14e, SECURITY §4 G5, SPEC F-AUTH-6, EMAIL §4.5). Les lignes `notify_agent` de
//! l'outbox sont écrites dans la transaction du changement : équipe et propriétaires (`team`, `owners`, `agents`),
//! alertes du compte (`sessions`, `passkeys`, `recovery`), bot (`bot_live`, `bot_review`). Une ligne se réserve à
//! bail, comme une réponse (`send::claim`) : tentative comptée, bail posé, envoi sans transaction ouverte, puis issue
//! inscrite. Seules les annonces de `domain::notice::Notice::ALL` sont prises ; une ligne au nom inconnu reste intacte.
//!
//! `sweep` clôt ou abandonne ce qui ne partira pas (bail échu, tentatives épuisées, trop ancienne, lecteur qui n'a plus
//! à la recevoir) et en rend le compte ; `claim` ne prend jamais ces lignes.
//!
//! `gather` (P2-T12d) réunit, à l'heure choisie par un agent, ses mentions et assignations en attente : il écrit une seule
//! annonce, le résumé, et annule celles qu'elle remplace, dans la même transaction. Le résumé suit ensuite la même file.
//!
//! Un avis de demande est gardé le temps réglé par l'organisation (`notice_keep_hours`, P2-T40a), sans limite au départ : après
//! une longue panne, `gather` réunit aussi tous les avis en retard d'un agent, et ce qui ne sert plus n'est pas envoyé.

use domain::AgentId;
use domain::authz::CanRecordSend;
use domain::conversation::Priority;
use domain::limits;
use domain::notice::{MutedNotices, Notice, Reader};
use domain::quiet_hours::{DailyDigest, QuietHours, Schedule};
use domain::sla::{SlaPolicy, warning_lead};
use domain::timestamp::Timestamp;
use sqlx::PgPool;

use crate::conversation::RepoError;
use crate::send::MailboxSmtp;

/// Une annonce réservée, prête à composer : à qui elle part, dans quelle langue, et de quoi elle parle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedNotice {
    pub outbox_id: String,
    pub notice: Notice,
    pub reader: Reader,
    /// Adresse du compte qui lit, relue au moment d'envoyer.
    pub to: String,
    /// La langue par défaut de l'organisation (P2-T41), ou celle du compte (`agents.locale`) si elle est proposée ; `fr`, sa valeur
    /// de départ, n'est pas un choix.
    pub locale: String,
    /// Numéro de cette tentative (1 à `OUTBOX_MAX_ATTEMPTS`).
    pub attempts: u32,
    /// Numéro de la demande d'une mention ou d'une assignation (P1-T10c) ; `None` ailleurs, ou charge utile abîmée.
    pub conversation: Option<i64>,
    /// Les demandes du résumé quotidien (P2-T12d) ; vide pour toute autre annonce.
    pub digest: Digest,
    /// Quand le fait a eu lieu, au fuseau de l'organisation : `2026-12-28 21:00 (Europe/Paris)`.
    pub happened: String,
}

/// Numéros des demandes d'un résumé : une note y nomme l'agent, ou elles lui sont assignées. `more` : il y en a d'autres.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Digest {
    pub mentioned: Vec<i64>,
    pub assigned: Vec<i64>,
    /// Une réponse n'y est pas partie : seulement après une longue panne.
    pub failed: Vec<i64>,
    pub more: bool,
}

#[derive(sqlx::FromRow)]
struct ClaimRow {
    outbox_id: String,
    template: String,
    reader: String,
    about: Option<String>,
    to: String,
    locale: String,
    attempts: i32,
    conversation: Option<i64>,
    mentioned: Vec<i64>,
    assigned: Vec<i64>,
    failed: Vec<i64>,
    more: bool,
    happened: String,
}

/// Ce qu'un balayage a clos ou abandonné (`sweep`). Ni adresse ni contenu : des nombres, que le travailleur journalise.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Swept {
    /// Bail échu sans issue : close en `unknown_result`, jamais renvoyée (l'email est peut-être parti).
    pub lost: u64,
    /// Tentatives épuisées sans issue définitive : close, avec la dernière erreur.
    pub exhausted: u64,
    /// Pas partie dans le délai de `Ages` : avis de demande au-delà du délai réglé, rappel de relecture d'hier, ou alerte d'avant le premier email parti.
    pub stale: u64,
    /// Le compte qui la lit n'a plus à la recevoir (ni concerné, ni administrateur ou propriétaire actif) : annulée.
    pub ineligible: u64,
    /// Le compte a décoché ce type d'avis (F-NOTIF-2) : annulée, sans alerte.
    pub muted: u64,
    /// Avis de demande devenu faux avant de partir (demande répondue, passée à un autre, compte désactivé) : annulée, sans
    /// alerte. C'est courant après des heures calmes, et aucune annonce de sécurité n'est perdue.
    pub outdated: u64,
}

impl Swept {
    /// Des annonces ne partiront jamais : à signaler (G5 n'est pas tenu pour elles).
    #[must_use]
    pub fn alert(&self) -> bool {
        self.lost + self.exhausted + self.stale + self.ineligible > 0
    }
}

/// Met en file, pour l'agent assigné (actif, pas lecteur), les avis « délai de première réponse proche » (P2-T12a) des
/// demandes ouvertes sans réponse : il reste au plus `domain::sla::warning_lead` du délai, et l'échéance n'est pas
/// atteinte. La règle de l'échéance reste celle de `conversation_sla` (migration 0212), résolution mise hors de portée :
/// échues avec le délai raccourci de la marge, moins celles déjà en retard. Au plus `SLA_WARNING_BATCH_MAX` par appel.
///
/// Une seule fois par échéance et par agent, même à deux processus : la clé d'idempotence, unique en base, nomme la
/// demande, l'agent, la dernière résolution (une réouverture donne une nouvelle échéance) et le délai de la priorité.
pub async fn warn_sla(pool: &PgPool, policy: &SlaPolicy, now: Timestamp) -> Result<u64, RepoError> {
    let micros = |d: std::time::Duration| i64::try_from(d.as_micros()).map_err(|_| RepoError::Corrupt);
    let priorities = Priority::ALL.map(Priority::as_str).to_vec();
    let (mut delays, mut shortened) = (Vec::new(), Vec::new());
    for priority in Priority::ALL {
        let delay = policy.targets(priority).first_response();
        delays.push(micros(delay)?);
        shortened.push(micros(delay.saturating_sub(warning_lead(delay)))?);
    }
    // La résolution n'est pas annoncée : plus loin que le plus grand objectif réglable, elle n'est jamais atteinte.
    let never = vec![micros(std::time::Duration::from_hours(u64::from(limits::SLA_TARGET_MAX_HOURS) * 100))?; 4];
    let done = sqlx::query(
        "WITH due AS (
             SELECT conversation_id FROM conversation_sla($1, $2, $4, $5, $5) WHERE sla = 'late'
             EXCEPT SELECT conversation_id FROM conversation_sla($1, $3, $4, $5, $5) WHERE sla = 'late')
         INSERT INTO outbox (kind, idempotency_key, payload)
         SELECT 'notify_agent', k.key,
                jsonb_build_object('template', 'conversation_sla_warning', 'agent_id', a.id::text, 'about', a.id::text,
                                   'at_us', $5::bigint, 'conversation', c.number)
         FROM due JOIN conversations c ON c.id = due.conversation_id
         JOIN agents a ON a.id = c.assignee_id AND a.disabled_at IS NULL AND a.role <> 'viewer'
             AND NOT 'conversation_sla_warning' = ANY(a.muted_notices)
         JOIN unnest($1, $3) AS t(priority, delay_us) ON t.priority = c.priority::text
         CROSS JOIN LATERAL (SELECT 'conversation_sla_warning:' || c.id || ':' || a.id || ':' || t.delay_us || '-' ||
             coalesce((SELECT (extract(epoch FROM max(e.at)) * 1000000)::bigint FROM conversation_events e
                       WHERE e.conversation_id = c.id AND e.type = 'StatusChanged'
                         AND e.payload->>'status' = 'resolved'), 0) AS key) k
         WHERE NOT EXISTS (SELECT 1 FROM outbox o WHERE o.idempotency_key = k.key)
         LIMIT $6
         ON CONFLICT (idempotency_key) DO NOTHING",
    )
    .bind(&priorities)
    .bind(&shortened)
    .bind(&delays)
    .bind(&never)
    .bind(now.as_unix_micros())
    .bind(i64::from(limits::SLA_WARNING_BATCH_MAX))
    .execute(pool)
    .await?;
    Ok(done.rows_affected())
}

/// Met en file le rappel « articles à relire » (P4-T5, F-KB-3) pour les administrateurs et propriétaires actifs, quand
/// un article en ligne est à relire (`due`, règle de `domain::article::review_due` ; `None` : jamais). La clé
/// d'idempotence nomme la personne et la période : un rappel au plus par `KB_REVIEW_REMINDER_EVERY`, même à deux
/// processus. L'email ne nomme aucun article : la liste les marque.
pub async fn queue_article_reviews(pool: &PgPool, now: Timestamp, due: Option<Timestamp>) -> Result<u64, RepoError> {
    let Some(due) = due else { return Ok(0) };
    let micros = |d: std::time::Duration| i64::try_from(d.as_micros()).map_err(|_| RepoError::Corrupt);
    let done = sqlx::query(
        "INSERT INTO outbox (kind, idempotency_key, payload)
         SELECT 'notify_agent', 'kb_review_due:' || a.id || ':' || ($1::bigint / $3::bigint),
                jsonb_build_object('template', 'kb_review_due', 'agent_id', a.id::text, 'at_us', $1::bigint)
         FROM agents a
         WHERE a.disabled_at IS NULL AND a.role IN ('admin', 'owner')
           AND EXISTS (SELECT 1 FROM articles k WHERE k.live_version IS NOT NULL
                 AND k.last_reviewed_at <= 'epoch'::timestamptz + $2::bigint * interval '1 microsecond')
         ON CONFLICT (idempotency_key) DO NOTHING",
    )
    .bind(now.as_unix_micros())
    .bind(due.as_unix_micros())
    .bind(micros(limits::KB_REVIEW_REMINDER_EVERY)?)
    .execute(pool)
    .await?;
    Ok(done.rows_affected())
}

/// Les avis que cet agent refuse par email (F-NOTIF-2).
pub async fn muted(pool: &PgPool, agent: AgentId) -> Result<MutedNotices, RepoError> {
    let names: Vec<String> = sqlx::query_scalar("SELECT muted_notices FROM agents WHERE id = $1::uuid")
        .bind(agent.to_string())
        .fetch_one(pool)
        .await?;
    MutedNotices::parse(names.iter().map(String::as_str)).ok_or(RepoError::Corrupt)
}

/// Remplace d'un bloc les refus de cet agent ; la ligne d'un autre n'est jamais touchée.
pub async fn set_muted(pool: &PgPool, agent: AgentId, muted: &MutedNotices) -> Result<(), RepoError> {
    sqlx::query("UPDATE agents SET muted_notices = $2 WHERE id = $1::uuid")
        .bind(agent.to_string())
        .bind(muted.names())
        .execute(pool)
        .await?;
    Ok(())
}

/// Quand cet agent reçoit ses avis de demande : heures calmes (P2-T12f2) et résumé quotidien (P2-T12d).
pub async fn schedule(pool: &PgPool, agent: AgentId) -> Result<Schedule, RepoError> {
    type Row = (Option<String>, Option<String>, Option<String>, Option<String>, Option<String>);
    let (from, until, quiet_zone, at, digest_zone): Row = sqlx::query_as(
        "SELECT to_char(quiet_from, 'HH24:MI'), to_char(quiet_until, 'HH24:MI'), quiet_zone, to_char(digest_at, 'HH24:MI'), digest_zone
         FROM agents WHERE id = $1::uuid",
    )
    .bind(agent.to_string())
    .fetch_one(pool)
    .await?;
    let quiet = match (from, until, quiet_zone) {
        (Some(from), Some(until), Some(zone)) => {
            Some(QuietHours::parse(&from, &until, &zone).map_err(|_| RepoError::Corrupt)?)
        }
        _ => None,
    };
    let digest = match (at, digest_zone) {
        (Some(at), Some(zone)) => Some(DailyDigest::parse(&at, &zone).map_err(|_| RepoError::Corrupt)?),
        _ => None,
    };
    Ok(Schedule { quiet, digest })
}

/// Remplace d'un bloc ces choix. `false` : un fuseau n'existe pas en base, rien n'est écrit. Ils valent aussi pour les avis
/// déjà en file : `claim` et `gather` les relisent.
pub async fn set_schedule(pool: &PgPool, agent: AgentId, schedule: &Schedule) -> Result<bool, RepoError> {
    let (quiet, digest) = (schedule.quiet.as_ref(), schedule.digest.as_ref());
    let done = sqlx::query(
        "UPDATE agents SET quiet_from = $2::time, quiet_until = $3::time, quiet_zone = $4, digest_at = $5::time, digest_zone = $6
         WHERE id = $1::uuid AND ($4 IS NULL OR EXISTS (SELECT 1 FROM pg_timezone_names WHERE name = $4))
           AND ($6 IS NULL OR EXISTS (SELECT 1 FROM pg_timezone_names WHERE name = $6))",
    )
    .bind(agent.to_string())
    .bind(quiet.map(|h| h.from().to_string()))
    .bind(quiet.map(|h| h.until().to_string()))
    .bind(quiet.map(QuietHours::zone))
    .bind(digest.map(|d| d.at().to_string()))
    .bind(digest.map(DailyDigest::zone))
    .execute(pool)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// Les fuseaux à proposer, dans l'ordre : ceux que la base connaît, nommés d'après une ville, et `UTC`.
pub async fn time_zones(pool: &PgPool) -> Result<Vec<String>, RepoError> {
    Ok(sqlx::query_scalar(
        "SELECT name FROM pg_timezone_names WHERE name = 'UTC' OR name ~ '^[A-Z][A-Za-z]+/' AND name !~ '^Etc/' ORDER BY name",
    )
    .fetch_all(pool)
    .await?)
}

/// Âge, en secondes, où une annonce pas encore partie est abandonnée. `None` : jamais.
struct Ages {
    /// Annonces de l'équipe, du compte et du bot : jamais réglable. Seules celles qui avaient déjà
    /// `NOTICE_MAX_AGE` quand la toute première annonce est partie (l'installation) sont abandonnées : l'allumage de l'envoi ne les
    /// envoie pas toutes d'un coup, même s'il faut plusieurs balayages pour les clore. Leur âge grandit donc avec le temps.
    other: i64,
    /// Rappel de relecture : une fois par mois, faux s'il arrive tard. `NOTICE_MAX_AGE`.
    reminder: i64,
    /// Avis de demande (`Notice::FOR_AGENT`), réglé par l'organisation (P2-T40a).
    request: Option<i64>,
    /// Mention ou assignation (`Notice::GROUPED`) : au moins `NOTICE_LATE_AFTER`, le temps du résumé quotidien.
    grouped: Option<i64>,
}

async fn ages(pool: &PgPool, now: Timestamp) -> Result<Ages, RepoError> {
    let secs = |age: std::time::Duration| i64::try_from(age.as_secs()).map_err(|_| RepoError::Corrupt);
    // Secondes depuis la toute première annonce partie ; 0 : aucune, ou à l'instant.
    let (hours, sending): (i32, i64) = sqlx::query_as(
        "SELECT notice_keep_hours, greatest(0, coalesce((SELECT extract(epoch FROM 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' - min(sent_at))
             FROM outbox WHERE kind = 'notify_agent'), 0))::bigint FROM service_settings",
    )
    .bind(now.as_unix_micros())
    .fetch_one(pool)
    .await?;
    let request = (hours > 0).then(|| i64::from(hours) * 3_600);
    let (floor, reminder) = (secs(limits::NOTICE_LATE_AFTER)?, secs(limits::NOTICE_MAX_AGE)?);
    Ok(Ages { other: reminder.saturating_add(sending), reminder, request, grouped: request.map(|age| age.max(floor)) })
}

/// Clôt les annonces perdues ou épuisées et abandonne les trop anciennes ou sans lecteur, au plus
/// `NOTICE_SWEEP_MAX` de chaque sorte par appel. `claim` ne prend jamais ces lignes, balayées ou non.
///
/// L'âge se compte depuis l'instant du changement (`at_us`), sinon depuis la mise en file. Le compte qui lit doit
/// encore la lire : c'est lui qu'elle concerne (`about`), ou il est administrateur ou propriétaire actif (annonces de
/// l'équipe et du bot, sans `about` pour le bot) ; un administrateur désactivé ou rétrogradé après la mise en file ne
/// la reçoit plus ; une annonce de demande ou un résumé (`Notice::FOR_AGENT`) ne part qu'à l'agent lui-même, encore
/// actif et pas lecteur, et seulement si elle sert encore (`notice_still_useful`, migration 0170 : mention pas lue, demande
/// toujours à lui et à traiter, délai proche encore sans réponse). Un avis de demande écarté par
/// ces règles (`outdated`), ou que le compte a décoché (`muted`, F-NOTIF-2), est annulé et compté à part, sans alerte.
/// Mêmes règles dans `claim`, à ceci près : une réponse seulement en file peut encore échouer ou être annulée, l'avis attend.
pub async fn sweep(pool: &PgPool, _cap: &CanRecordSend, now: Timestamp) -> Result<Swept, RepoError> {
    let known: Vec<&str> = Notice::ALL.iter().map(|notice| notice.as_str()).collect();
    let personal: Vec<&str> = Notice::FOR_AGENT.iter().map(|notice| notice.as_str()).collect();
    let grouped: Vec<&str> = Notice::GROUPED.iter().map(|notice| notice.as_str()).collect();
    let ages = ages(pool, now).await?;
    let max = i32::try_from(limits::OUTBOX_MAX_ATTEMPTS).map_err(|_| RepoError::Corrupt)?;
    let bound = i64::from(limits::NOTICE_SWEEP_MAX);
    let mut tx = pool.begin().await?;
    let lost = sqlx::query(
        "UPDATE outbox SET dead_at = 'epoch'::timestamptz + $1::bigint * interval '1 microsecond', send_error = 'unknown_result', lease_until = NULL
         WHERE id IN (SELECT o.id FROM outbox o WHERE o.kind = 'notify_agent' AND o.payload->>'template' = ANY($2) AND o.sent_at IS NULL
             AND o.cancelled_at IS NULL AND o.dead_at IS NULL
             AND o.lease_until <= 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' LIMIT $3 FOR UPDATE SKIP LOCKED)",
    )
    .bind(now.as_unix_micros())
    .bind(&known)
    .bind(bound)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let exhausted = sqlx::query(
        "UPDATE outbox SET dead_at = 'epoch'::timestamptz + $1::bigint * interval '1 microsecond'
         WHERE id IN (SELECT o.id FROM outbox o WHERE o.kind = 'notify_agent' AND o.payload->>'template' = ANY($2) AND o.sent_at IS NULL
             AND o.cancelled_at IS NULL AND o.dead_at IS NULL
             AND o.lease_until IS NULL AND o.attempts >= $3 LIMIT $4 FOR UPDATE SKIP LOCKED)",
    )
    .bind(now.as_unix_micros())
    .bind(&known)
    .bind(max)
    .bind(bound)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let stale = sqlx::query(
        "UPDATE outbox SET cancelled_at = 'epoch'::timestamptz + $1::bigint * interval '1 microsecond'
         WHERE id IN (SELECT o.id FROM outbox o WHERE o.kind = 'notify_agent' AND o.payload->>'template' = ANY($2) AND o.sent_at IS NULL
             AND o.cancelled_at IS NULL AND o.dead_at IS NULL AND o.lease_until IS NULL
             AND coalesce(CASE WHEN o.payload->>'at_us' ~ '^[0-9]{1,18}$'
                          THEN 'epoch'::timestamptz + (o.payload->>'at_us')::bigint * interval '1 microsecond' END, o.created_at) <= 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' - CASE WHEN o.payload->>'template' = ANY($5) THEN $6::bigint
                 WHEN o.payload->>'template' = ANY($7) THEN $8::bigint WHEN o.payload->>'template' = $9 THEN $10::bigint ELSE $3::bigint END * interval '1 second'
             LIMIT $4 FOR UPDATE SKIP LOCKED)",
    )
    .bind(now.as_unix_micros())
    .bind(&known)
    .bind(ages.other)
    .bind(bound)
    .bind(&grouped)
    .bind(ages.grouped)
    .bind(&personal)
    .bind(ages.request)
    .bind(Notice::ArticlesToReview.as_str())
    .bind(ages.reminder)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    // Avant les autres lecteurs écartés : un refus n'est pas une panne, il est compté à part.
    let muted = sqlx::query(
        "UPDATE outbox SET cancelled_at = 'epoch'::timestamptz + $1::bigint * interval '1 microsecond'
         WHERE id IN (SELECT o.id FROM outbox o JOIN agents a ON a.id::text = o.payload->>'agent_id'
             WHERE o.kind = 'notify_agent' AND o.payload->>'template' = ANY(a.muted_notices) AND o.sent_at IS NULL
             AND o.cancelled_at IS NULL AND o.dead_at IS NULL AND o.lease_until IS NULL
             LIMIT $2 FOR UPDATE OF o SKIP LOCKED)",
    )
    .bind(now.as_unix_micros())
    .bind(bound)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let unread: Vec<bool> = sqlx::query_scalar(
        "UPDATE outbox SET cancelled_at = 'epoch'::timestamptz + $1::bigint * interval '1 microsecond'
         WHERE id IN (SELECT o.id FROM outbox o LEFT JOIN agents a ON a.id::text = o.payload->>'agent_id'
             WHERE o.kind = 'notify_agent' AND o.payload->>'template' = ANY($2) AND o.sent_at IS NULL
             AND o.cancelled_at IS NULL AND o.dead_at IS NULL AND o.lease_until IS NULL
             AND (a.id IS NULL OR NOT ((a.id::text IS NOT DISTINCT FROM o.payload->>'about' AND (NOT o.payload->>'template' = ANY($4)
                  OR (a.disabled_at IS NULL AND a.role <> 'viewer' AND notice_still_useful(o.payload, a.id))))
                 OR (a.disabled_at IS NULL AND a.role IN ('admin', 'owner') AND NOT o.payload->>'template' = ANY($4))))
             LIMIT $3 FOR UPDATE OF o SKIP LOCKED)
         RETURNING payload->>'template' = ANY($4)",
    )
    .bind(now.as_unix_micros())
    .bind(&known)
    .bind(bound)
    .bind(&personal)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let count = |request: bool| unread.iter().filter(|about| **about == request).count() as u64;
    Ok(Swept { lost, exhausted, stale, ineligible: count(false), muted, outdated: count(true) })
}

/// Écrit le résumé quotidien du prochain agent dont l'heure est venue (P2-T12d). `false` : rien à réunir, ou un autre
/// travailleur s'en charge.
///
/// Rattrapage (P2-T40a) : dès qu'un avis de demande attend depuis `NOTICE_LATE_AFTER` (longue panne, envoi coupé), ou qu'un résumé
/// n'a pas pu partir, tous ceux de l'agent, réponses en échec et délais proches compris, sont réunis tout de suite, qu'il ait
/// choisi un résumé ou non. Le résumé qui attendait est refondu dans le neuf : dix jours de panne finissent en un email. S'il
/// était refusé définitivement (`refused`), le neuf garde son compte et l'heure de son essai : sinon chaque nouvel avis relancerait
/// sans fin une adresse disparue.
///
/// L'heure est la dernière `digest_at` passée, à l'heure de son fuseau : ses mentions et assignations écrites jusque-là
/// (`Notice::GROUPED`) sont réunies dans une annonce `Notice::Digest`, et annulées dans la même transaction. Pas pendant ses
/// heures calmes, pas deux fois pour la même heure (clé d'idempotence), pas pour un compte désactivé ou lecteur, ni pour un
/// avis décoché. N'y figurent que les demandes encore utiles : une mention non lue, une demande qu'il a toujours, ni
/// résolue ni indésirable ; sans aucune, rien n'est écrit. Un fuseau que PostgreSQL ne connaît plus : pas de résumé, `claim` envoie les
/// avis un par un (la liste des fuseaux se lit sur le disque : une fois par appel, `zones`). Les avis sont choisis avant d'être
/// verrouillés (`picked`) : joindre toute la file à elle-même prenait 25 secondes pour 20 000 avis en retard. Une nuit de changement d'heure, une heure qui n'existe pas est la suivante, une heure double la seconde.
pub async fn gather(pool: &PgPool, _cap: &CanRecordSend, now: Timestamp) -> Result<bool, RepoError> {
    let grouped: Vec<&str> = Notice::GROUPED.iter().map(|notice| notice.as_str()).collect();
    let max = i32::try_from(limits::OUTBOX_MAX_ATTEMPTS).map_err(|_| RepoError::Corrupt)?;
    let about: Vec<&str> = Notice::ABOUT_CONVERSATION.iter().map(|notice| notice.as_str()).collect();
    let late = i64::try_from(limits::NOTICE_LATE_AFTER.as_secs()).map_err(|_| RepoError::Corrupt)?;
    let closed: i64 = sqlx::query_scalar(
        "WITH clock AS (SELECT 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' AS now),
         zones AS MATERIALIZED (SELECT name FROM pg_timezone_names),
         queued AS (
             SELECT o.id, o.payload->>'template' AS template, o.payload->>'agent_id' AS agent,
                    CASE WHEN o.payload->>'conversation' ~ '^[0-9]{1,18}$' THEN (o.payload->>'conversation')::bigint END AS number,
                    coalesce(CASE WHEN o.payload->>'at_us' ~ '^[0-9]{1,18}$'
                             THEN 'epoch'::timestamptz + (o.payload->>'at_us')::bigint * interval '1 microsecond' END, o.created_at) AS at
             FROM outbox o WHERE o.kind = 'notify_agent' AND o.payload->>'template' = ANY($6) AND o.sent_at IS NULL
             AND o.cancelled_at IS NULL AND o.dead_at IS NULL AND o.lease_until IS NULL AND o.attempts < $3),
         held AS (
             SELECT o.id, o.payload, o.payload->>'agent_id' AS agent FROM outbox o
             WHERE o.kind = 'notify_agent' AND o.payload->>'template' = 'conversation_digest'
             AND o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL AND o.lease_until IS NULL AND o.attempts < $3),
         late AS (
             SELECT q.agent FROM clock, queued q JOIN agents a ON a.id::text = q.agent
             WHERE q.at <= clock.now - $7::bigint * interval '1 second' AND NOT q.template = ANY(a.muted_notices)
             UNION SELECT agent FROM held),
         waiting AS (SELECT * FROM queued WHERE template = ANY($2) OR agent IN (SELECT agent FROM late)),
         ready AS (
             SELECT a.id, a.muted_notices, d.at, 'conversation_digest:' || a.id || ':' || (extract(epoch FROM d.at) * 1000000)::bigint AS key
             FROM clock, agents a
             CROSS JOIN LATERAL (SELECT CASE WHEN a.digest_zone IN (SELECT name FROM zones) THEN a.digest_zone END AS zone) z
             CROSS JOIN LATERAL (SELECT clock.now AT TIME ZONE z.zone AS local) l
             CROSS JOIN LATERAL (SELECT CASE WHEN a.id::text IN (SELECT agent FROM late)
                 THEN clock.now
                 ELSE (l.local::date - CASE WHEN l.local::time < a.digest_at THEN 1 ELSE 0 END + a.digest_at) AT TIME ZONE z.zone END AS at) d
             WHERE a.disabled_at IS NULL AND a.role <> 'viewer' AND d.at <= clock.now
               AND NOT CASE WHEN a.quiet_zone IN (SELECT name FROM zones)
                    THEN ((clock.now AT TIME ZONE a.quiet_zone)::time - a.quiet_from)::time < (a.quiet_until - a.quiet_from)::time ELSE false END
               AND EXISTS (SELECT 1 FROM waiting w WHERE w.agent = a.id::text AND w.at <= d.at AND NOT w.template = ANY(a.muted_notices))
               AND NOT EXISTS (SELECT 1 FROM outbox o WHERE o.kind = 'notify_agent' AND o.payload->>'template' = 'conversation_digest'
                   AND o.payload->>'agent_id' = a.id::text AND o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL AND o.lease_until IS NOT NULL)
               AND NOT EXISTS (SELECT 1 FROM outbox o WHERE o.idempotency_key = 'conversation_digest:' || a.id || ':' || (extract(epoch FROM d.at) * 1000000)::bigint)
             ORDER BY a.id LIMIT 1),
         picked AS MATERIALIZED (
             SELECT w.id, w.template, w.number, r.id AS reader FROM ready r JOIN waiting w ON w.agent = r.id::text
             WHERE w.at <= r.at AND NOT w.template = ANY(r.muted_notices) ORDER BY w.at, w.id LIMIT $4),
         due AS (
             SELECT o.id, p.template, p.number, coalesce(request_notice_useful(p.template, p.reader, p.number), false) AS useful
             FROM picked p JOIN outbox o ON o.id = p.id
             WHERE o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL AND o.lease_until IS NULL
             FOR UPDATE OF o SKIP LOCKED),
         merged AS (
             SELECT o.id, o.payload, o.attempts, o.send_error, o.next_attempt_at, o.created_at FROM ready r JOIN held h ON h.agent = r.id::text JOIN outbox o ON o.id = h.id
             WHERE o.sent_at IS NULL AND o.cancelled_at IS NULL AND o.dead_at IS NULL AND o.lease_until IS NULL AND EXISTS (SELECT 1 FROM due)
             FOR UPDATE OF o SKIP LOCKED),
         listed AS (
             SELECT template, number, row_number() OVER (PARTITION BY template ORDER BY number) AS place
             FROM (SELECT template, number FROM due WHERE useful
                   UNION SELECT t.template, unnest(digest_requests(m.payload, r.id, substr(t.template, 14)))
                   FROM ready r, merged m, unnest($6::text[]) t (template) WHERE NOT t.template = ANY(r.muted_notices)) u),
         more AS (
             SELECT EXISTS (SELECT 1 FROM listed WHERE place > $5) OR (SELECT count(*) FROM due) >= $4
                 OR EXISTS (SELECT 1 FROM merged WHERE payload->>'more' = 'true') AS more),
         written AS (
             INSERT INTO outbox (kind, idempotency_key, attempts, send_error, next_attempt_at, created_at, payload)
             SELECT 'notify_agent', r.key, coalesce(refused.attempts, 0), refused.send_error, coalesce(refused.next_attempt_at, now()),
                 coalesce(refused.created_at, now()), jsonb_build_object('template', 'conversation_digest', 'agent_id', r.id::text,
                 'about', r.id::text, 'at_us', $1::bigint,
                 'mentioned', coalesce((SELECT jsonb_agg(number ORDER BY number) FROM listed WHERE template = 'conversation_mentioned' AND place <= $5), '[]'),
                 'assigned', coalesce((SELECT jsonb_agg(number ORDER BY number) FROM listed WHERE template = 'conversation_assigned' AND place <= $5), '[]'),
                 'reply_failed', coalesce((SELECT jsonb_agg(number ORDER BY number) FROM listed WHERE template = 'conversation_reply_failed' AND place <= $5), '[]'),
                 'sla_warning', coalesce((SELECT jsonb_agg(number ORDER BY number) FROM listed WHERE template = 'conversation_sla_warning' AND place <= $5), '[]'),
                 'more', more.more)
             FROM ready r CROSS JOIN more LEFT JOIN (SELECT * FROM merged WHERE starts_with(send_error, 'smtp_permanent') LIMIT 1) refused ON true
             WHERE EXISTS (SELECT 1 FROM listed) OR EXISTS (SELECT 1 FROM merged WHERE payload->>'more' = 'true')
             ON CONFLICT (idempotency_key) DO NOTHING RETURNING id),
         closed AS (
             UPDATE outbox SET cancelled_at = clock.now FROM clock WHERE id IN (SELECT id FROM due UNION ALL SELECT id FROM merged)
               AND (EXISTS (SELECT 1 FROM written) OR NOT (EXISTS (SELECT 1 FROM listed) OR EXISTS (SELECT 1 FROM merged WHERE payload->>'more' = 'true')))
             RETURNING id)
         SELECT count(*) FROM closed",
    )
    .bind(now.as_unix_micros())
    .bind(&grouped)
    .bind(max)
    .bind(i64::from(limits::DIGEST_NOTICES_MAX))
    .bind(i64::from(limits::DIGEST_LISTED_MAX))
    .bind(&about)
    .bind(late)
    .fetch_one(pool)
    .await?;
    Ok(closed > 0)
}

/// Réserve la prochaine annonce à envoyer : de la liste fermée, ni trop ancienne, pour un compte qui doit encore la
/// lire (règles de `sweep`), sans bail en cours, tentatives non épuisées. Une première tentative part tout de suite ;
/// une reprise, ou une ligne rendue par `release`, attend `next_attempt_at`. Un avis de demande attend la fin des heures
/// calmes de son lecteur (P2-T12f2), relues ici ; une alerte de sécurité ne les regarde pas, et un fuseau que PostgreSQL ne
/// connaît plus ne retient rien (l'évaluer arrêterait toute la file). Une mention ou une assignation d'un agent qui a choisi
/// un résumé quotidien, un avis de demande en retard, ou d'un agent dont un résumé attend, n'est jamais pris ici : `gather` le réunit. Plage : le temps écoulé depuis son début, sur un jour,
/// est plus court qu'elle. Une réponse encore en file fait attendre l'avis « délai proche » ; partie, elle l'annule (`sweep`).
pub async fn claim(pool: &PgPool, _cap: &CanRecordSend, now: Timestamp) -> Result<Option<ClaimedNotice>, RepoError> {
    let known: Vec<&str> = Notice::ALL.iter().map(|notice| notice.as_str()).collect();
    let personal: Vec<&str> = Notice::FOR_AGENT.iter().map(|notice| notice.as_str()).collect();
    let grouped: Vec<&str> = Notice::GROUPED.iter().map(|notice| notice.as_str()).collect();
    let ages = ages(pool, now).await?;
    let max = i32::try_from(limits::OUTBOX_MAX_ATTEMPTS).map_err(|_| RepoError::Corrupt)?;
    let about: Vec<&str> = Notice::ABOUT_CONVERSATION.iter().map(|notice| notice.as_str()).collect();
    let late = i64::try_from(limits::NOTICE_LATE_AFTER.as_secs()).map_err(|_| RepoError::Corrupt)?;
    let lease = i64::try_from(limits::OUTBOX_LEASE_SECS).map_err(|_| RepoError::Corrupt)?;
    let row: Option<ClaimRow> = sqlx::query_as(
        "WITH next AS (SELECT o.id FROM outbox o JOIN agents a ON a.id::text = o.payload->>'agent_id'
             WHERE o.kind = 'notify_agent' AND o.payload->>'template' = ANY($2) AND o.sent_at IS NULL
             AND o.cancelled_at IS NULL AND o.dead_at IS NULL AND o.lease_until IS NULL AND o.attempts < $3
             AND ((o.attempts = 0 AND o.send_error IS NULL) OR o.next_attempt_at <= 'epoch'::timestamptz + $1::bigint * interval '1 microsecond')
             AND (coalesce(CASE WHEN o.payload->>'at_us' ~ '^[0-9]{1,18}$'
                          THEN 'epoch'::timestamptz + (o.payload->>'at_us')::bigint * interval '1 microsecond' END, o.created_at) <= 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' - CASE WHEN o.payload->>'template' = ANY($7) THEN $8::bigint
                 WHEN o.payload->>'template' = ANY($6) THEN $9::bigint WHEN o.payload->>'template' = $12 THEN $13::bigint ELSE $5::bigint END * interval '1 second') IS NOT TRUE
             AND NOT (o.payload->>'template' = ANY($10) AND coalesce(CASE WHEN o.payload->>'at_us' ~ '^[0-9]{1,18}$'
                          THEN 'epoch'::timestamptz + (o.payload->>'at_us')::bigint * interval '1 microsecond' END, o.created_at) <= 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' - $11::bigint * interval '1 second')
             AND NOT (o.payload->>'template' = ANY($10) AND a.id::text IN (SELECT d.payload->>'agent_id' FROM outbox d WHERE d.kind = 'notify_agent'
                  AND d.payload->>'template' = 'conversation_digest' AND d.sent_at IS NULL AND d.cancelled_at IS NULL AND d.dead_at IS NULL))
             AND NOT o.payload->>'template' = ANY(a.muted_notices)
             AND NOT (o.payload->>'template' = ANY($7) AND a.digest_at IS NOT NULL AND a.digest_zone IN (SELECT name FROM pg_timezone_names))
             AND NOT CASE WHEN o.payload->>'template' = ANY($6) AND a.quiet_zone IN (SELECT name FROM pg_timezone_names)
                  THEN ((('epoch'::timestamptz + $1::bigint * interval '1 microsecond') AT TIME ZONE a.quiet_zone)::time - a.quiet_from)::time
                       < (a.quiet_until - a.quiet_from)::time ELSE false END
             AND ((a.id::text IS NOT DISTINCT FROM o.payload->>'about' AND (NOT o.payload->>'template' = ANY($6)
                  OR (a.disabled_at IS NULL AND a.role <> 'viewer' AND notice_still_useful(o.payload, a.id)
                      AND NOT (o.payload->>'template' = 'conversation_sla_warning' AND EXISTS (SELECT 1 FROM messages m JOIN conversations c ON c.id = m.conversation_id
                          WHERE c.number::text = o.payload->>'conversation' AND m.kind = 'public_reply' AND m.delivery = 'queued')))))
                  OR (a.disabled_at IS NULL AND a.role IN ('admin', 'owner') AND NOT o.payload->>'template' = ANY($6)))
             ORDER BY o.next_attempt_at, o.id LIMIT 1 FOR UPDATE OF o SKIP LOCKED)
         UPDATE outbox o SET attempts = o.attempts + 1, lease_until = 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' + $4::bigint * interval '1 second'
         FROM next, agents a WHERE o.id = next.id AND a.id::text = o.payload->>'agent_id'
         RETURNING o.id::text AS outbox_id, o.payload->>'template' AS template, a.id::text AS reader, o.payload->>'about' AS about,
                   a.email::text AS to, o.attempts,
                   (SELECT CASE WHEN a.locale <> 'fr' AND a.locale = ANY(s.languages) THEN a.locale ELSE s.default_language END
                    FROM service_settings s) AS locale,
                   CASE WHEN o.payload->>'conversation' ~ '^[0-9]{1,18}$' THEN (o.payload->>'conversation')::bigint END AS conversation,
                   digest_requests(o.payload, a.id, 'mentioned') AS mentioned,
                   ARRAY(SELECT unnest(digest_requests(o.payload, a.id, 'assigned')) UNION SELECT unnest(digest_requests(o.payload, a.id, 'sla_warning')) ORDER BY 1) AS assigned,
                   digest_requests(o.payload, a.id, 'reply_failed') AS failed,
                   coalesce(o.payload->>'more' = 'true', false) AS more,
                   (SELECT to_char(coalesce(CASE WHEN o.payload->>'at_us' ~ '^[0-9]{1,18}$'
                               THEN 'epoch'::timestamptz + (o.payload->>'at_us')::bigint * interval '1 microsecond' END, o.created_at) AT TIME ZONE z.name, 'YYYY-MM-DD HH24:MI')
                           || ' (' || z.name || ')'
                    FROM (SELECT coalesce((SELECT t.name FROM pg_timezone_names t JOIN service_settings s ON s.time_zone = t.name LIMIT 1), 'UTC') AS name) z) AS happened",
    )
    .bind(now.as_unix_micros())
    .bind(&known)
    .bind(max)
    .bind(lease)
    .bind(ages.other)
    .bind(&personal)
    .bind(&grouped)
    .bind(ages.grouped)
    .bind(ages.request)
    .bind(&about)
    .bind(late)
    .bind(Notice::ArticlesToReview.as_str())
    .bind(ages.reminder)
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        Ok(ClaimedNotice {
            outbox_id: row.outbox_id,
            notice: Notice::parse(&row.template).ok_or(RepoError::Corrupt)?,
            reader: Reader::of(&row.reader, row.about.as_deref()),
            to: row.to,
            locale: row.locale,
            attempts: u32::try_from(row.attempts).map_err(|_| RepoError::Corrupt)?,
            conversation: row.conversation,
            digest: Digest { mentioned: row.mentioned, assigned: row.assigned, failed: row.failed, more: row.more },
            happened: row.happened,
        })
    })
    .transpose()
}

/// Partie : la ligne est close et son bail retiré. `false` : la ligne était déjà close (bail échu entre-temps, puis
/// balayée en `unknown_result`) ; rien n'est modifié.
pub async fn finish_sent(
    pool: &PgPool,
    _cap: &CanRecordSend,
    claimed: &ClaimedNotice,
    now: Timestamp,
) -> Result<bool, RepoError> {
    let done = sqlx::query(
        "UPDATE outbox SET sent_at = 'epoch'::timestamptz + $1::bigint * interval '1 microsecond', send_error = NULL, lease_until = NULL
         WHERE id = $2::uuid AND kind = 'notify_agent' AND sent_at IS NULL AND dead_at IS NULL AND cancelled_at IS NULL",
    )
    .bind(now.as_unix_micros())
    .bind(&claimed.outbox_id)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(done == 1)
}

/// Échec : `code` est une valeur de `outbox.send_error` ; `retry_after` `None` clôt la ligne, sinon elle est reprise
/// après ce délai. `false` : la ligne était déjà close.
pub async fn finish_failed(
    pool: &PgPool,
    _cap: &CanRecordSend,
    claimed: &ClaimedNotice,
    code: &str,
    retry_after: Option<std::time::Duration>,
    now: Timestamp,
) -> Result<bool, RepoError> {
    let delay = retry_after.map(|d| i64::try_from(d.as_secs())).transpose().map_err(|_| RepoError::Corrupt)?;
    let done = sqlx::query(
        "UPDATE outbox SET send_error = $3, lease_until = NULL,
                           dead_at = CASE WHEN $4::bigint IS NULL THEN 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' END,
                           next_attempt_at = CASE WHEN $4::bigint IS NULL THEN next_attempt_at
                                                  ELSE 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' + $4::bigint * interval '1 second' END
         WHERE id = $2::uuid AND kind = 'notify_agent' AND sent_at IS NULL AND dead_at IS NULL AND cancelled_at IS NULL",
    )
    .bind(now.as_unix_micros())
    .bind(&claimed.outbox_id)
    .bind(code)
    .bind(delay)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(done == 1)
}

/// Refus définitif du serveur d'envoi (5xx, P2-T40a6). Rien ne dit s'il vise l'expéditeur, donc toute la boîte, ou la seule
/// adresse du compte : certains serveurs refusent l'expéditeur à `RCPT TO` ou après le contenu. L'annonce attend donc
/// `NOTICE_REFUSED_RETRY` et réessaie. Le refus ne compte que si un autre email (annonce, réponse ou accusé) est parti de la
/// boîte depuis le refus précédent : la boîte marche, c'est l'annonce qui ne passe pas. Au `OUTBOX_MAX_ATTEMPTS`-ième refus
/// compté, elle est close (`Some(false)`) ; un refus sans rien de parti entre-temps ne change pas le compte. `None` : elle l'était déjà.
pub async fn refused(
    pool: &PgPool,
    _cap: &CanRecordSend,
    claimed: &ClaimedNotice,
    code: &str,
    now: Timestamp,
) -> Result<Option<bool>, RepoError> {
    // Entre deux essais, `next_attempt_at` garde l'heure du refus précédent, plus le délai.
    Ok(sqlx::query_scalar(
        "WITH proof AS (
             SELECT EXISTS (SELECT 1 FROM outbox r JOIN outbox s ON s.id <> r.id AND s.sent_at > r.next_attempt_at - $4::bigint * interval '1 second'
                 LEFT JOIN messages m ON m.id = s.message_id LEFT JOIN conversations c ON c.id = m.conversation_id
                 WHERE r.id = $2::uuid AND starts_with(r.send_error, 'smtp_permanent')
                   AND (s.kind = 'notify_agent' OR (s.kind IN ('send_email', 'ack_email')
                        AND c.mailbox_id = (SELECT id FROM mailboxes WHERE enabled ORDER BY id LIMIT 1)))) AS works)
         UPDATE outbox o SET send_error = $3, lease_until = NULL,
                attempts = CASE WHEN proof.works THEN o.attempts WHEN starts_with(o.send_error, 'smtp_permanent') THEN greatest(o.attempts - 1, 0) ELSE 0 END,
                dead_at = CASE WHEN proof.works AND o.attempts >= $5 THEN 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' END,
                next_attempt_at = 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' + $4::bigint * interval '1 second'
         FROM proof WHERE o.id = $2::uuid AND o.kind = 'notify_agent' AND o.sent_at IS NULL AND o.dead_at IS NULL AND o.cancelled_at IS NULL
         RETURNING o.dead_at IS NULL",
    )
    .bind(now.as_unix_micros())
    .bind(&claimed.outbox_id)
    .bind(code)
    .bind(i64::try_from(limits::NOTICE_REFUSED_RETRY.as_secs()).map_err(|_| RepoError::Corrupt)?)
    .bind(i32::try_from(limits::OUTBOX_MAX_ATTEMPTS).map_err(|_| RepoError::Corrupt)?)
    .fetch_optional(pool)
    .await?)
}

/// Rend une annonce réservée sans la compter : rien n'a été tenté vers son destinataire (serveur de la boîte
/// injoignable, secret illisible). Une panne de la boîte n'épuise donc pas les tentatives ; seul son âge (`sweep`)
/// borne l'attente. `refusals` : mot de passe refusé, nombre d'essais refusés de la boîte ; il est gardé sur la ligne pour
/// espacer les suivants, sans approcher de la fin : une fois le mot de passe corrigé, il reste à l'annonce deux tentatives. Même
/// compte pour un avis de demande que le serveur refuse pour l'instant (4xx) : il attend, il n'est pas perdu (P2-T40a). `false` : la ligne était déjà close.
pub async fn release(
    pool: &PgPool,
    _cap: &CanRecordSend,
    claimed: &ClaimedNotice,
    code: &str,
    delay: std::time::Duration,
    refusals: Option<u32>,
    now: Timestamp,
) -> Result<bool, RepoError> {
    let delay = i64::try_from(delay.as_secs()).map_err(|_| RepoError::Corrupt)?;
    let done = sqlx::query(
        "UPDATE outbox SET attempts = CASE WHEN $5::int IS NULL THEN greatest(attempts - 1, 0) ELSE least($5::int, $6 - 2) END, send_error = $3, lease_until = NULL,
                           next_attempt_at = 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' + $4::bigint * interval '1 second'
         WHERE id = $2::uuid AND kind = 'notify_agent' AND sent_at IS NULL AND dead_at IS NULL AND cancelled_at IS NULL",
    )
    .bind(now.as_unix_micros())
    .bind(&claimed.outbox_id)
    .bind(code)
    .bind(delay)
    .bind(refusals.map(i32::try_from).transpose().map_err(|_| RepoError::Corrupt)?)
    .bind(i32::try_from(limits::OUTBOX_MAX_ATTEMPTS).map_err(|_| RepoError::Corrupt)?)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(done == 1)
}

type SenderRow = (String, String, String, i32, String, String, bool);

/// La boîte qui envoie les annonces : la première boîte activée, comme l'empreinte d'audit. `None` : aucune boîte,
/// les annonces attendent (âge : `Ages`).
pub async fn sender(pool: &PgPool) -> Result<Option<MailboxSmtp>, RepoError> {
    let row: Option<SenderRow> = sqlx::query_as(
        "SELECT address::text, reply_domain, smtp_host, smtp_port, coalesce(smtp_user, address::text),
                coalesce(smtp_secret_ref, secret_ref), plus_addressing
         FROM mailboxes WHERE enabled ORDER BY id LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;
    row.map(|(address, reply_domain, host, port, user, secret_ref, plus_addressing)| {
        let port = u16::try_from(port).map_err(|_| RepoError::Corrupt)?;
        Ok(MailboxSmtp { address, reply_domain, host, port, user, secret_ref, plus_addressing })
    })
    .transpose()
}
