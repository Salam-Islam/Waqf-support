//! File des annonces par email (P5-T14e, SECURITY §4 G5, SPEC F-AUTH-6, EMAIL §4.5). Les lignes `notify_agent` de
//! l'outbox sont écrites dans la transaction du changement : équipe et propriétaires (`team`, `owners`, `agents`),
//! alertes du compte (`sessions`, `passkeys`, `recovery`), bot (`bot_live`, `bot_review`). Une ligne se réserve à
//! bail, comme une réponse (`send::claim`) : tentative comptée, bail posé, envoi sans transaction ouverte, puis issue
//! inscrite. Seules les annonces de `domain::notice::Notice::ALL` sont prises ; une ligne au nom inconnu reste intacte.
//!
//! `sweep` clôt ou abandonne ce qui ne partira pas (bail échu, tentatives épuisées, trop ancienne, lecteur qui n'a plus
//! à la recevoir) et en rend le compte ; `claim` ne prend jamais ces lignes.

use domain::AgentId;
use domain::authz::CanRecordSend;
use domain::conversation::Priority;
use domain::limits;
use domain::notice::{MutedNotices, Notice, Reader};
use domain::quiet_hours::QuietHours;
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
    /// Langue de l'interface de ce compte (`agents.locale`).
    pub locale: String,
    /// Numéro de cette tentative (1 à `OUTBOX_MAX_ATTEMPTS`).
    pub attempts: u32,
    /// Numéro de la demande d'une mention ou d'une assignation (P1-T10c) ; `None` ailleurs, ou charge utile abîmée.
    pub conversation: Option<i64>,
}

type ClaimRow = (String, String, String, Option<String>, String, String, i32, Option<i64>);

/// Ce qu'un balayage a clos ou abandonné (`sweep`). Ni adresse ni contenu : des nombres, que le travailleur journalise.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Swept {
    /// Bail échu sans issue : close en `unknown_result`, jamais renvoyée (l'email est peut-être parti).
    pub lost: u64,
    /// Tentatives épuisées sans issue définitive : close, avec la dernière erreur.
    pub exhausted: u64,
    /// Pas partie `NOTICE_MAX_AGE` après le changement : annulée, elle tromperait en arrivant.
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
/// atteinte. La règle de l'échéance reste celle de `conversation_sla` (migration 0090), résolution mise hors de portée :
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

/// Les heures calmes de cet agent (P2-T12f2) ; `None` : aucune.
pub async fn quiet_hours(pool: &PgPool, agent: AgentId) -> Result<Option<QuietHours>, RepoError> {
    let row: Option<(String, String, String)> = sqlx::query_as(
        "SELECT to_char(quiet_from, 'HH24:MI'), to_char(quiet_until, 'HH24:MI'), quiet_zone FROM agents
         WHERE id = $1::uuid AND quiet_zone IS NOT NULL",
    )
    .bind(agent.to_string())
    .fetch_optional(pool)
    .await?;
    row.map(|(from, until, zone)| QuietHours::parse(&from, &until, &zone).map_err(|_| RepoError::Corrupt)).transpose()
}

/// Remplace les heures calmes de cet agent, ou les retire (`None`). `false` : ce fuseau n'existe pas en base, rien n'est
/// écrit. Elles valent aussi pour les avis déjà en file : `claim` les relit.
pub async fn set_quiet_hours(pool: &PgPool, agent: AgentId, hours: Option<&QuietHours>) -> Result<bool, RepoError> {
    let done = sqlx::query(
        "UPDATE agents SET quiet_from = $2::time, quiet_until = $3::time, quiet_zone = $4
         WHERE id = $1::uuid AND ($4 IS NULL OR EXISTS (SELECT 1 FROM pg_timezone_names WHERE name = $4))",
    )
    .bind(agent.to_string())
    .bind(hours.map(|h| h.from().to_string()))
    .bind(hours.map(|h| h.until().to_string()))
    .bind(hours.map(QuietHours::zone))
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

/// Clôt les annonces perdues ou épuisées et abandonne les trop anciennes ou sans lecteur, au plus
/// `NOTICE_SWEEP_MAX` de chaque sorte par appel. `claim` ne prend jamais ces lignes, balayées ou non.
///
/// L'âge se compte depuis l'instant du changement (`at_us`), sinon depuis la mise en file. Le compte qui lit doit
/// encore la lire : c'est lui qu'elle concerne (`about`), ou il est administrateur ou propriétaire actif (annonces de
/// l'équipe et du bot, sans `about` pour le bot) ; un administrateur désactivé ou rétrogradé après la mise en file ne
/// la reçoit plus ; une mention ou une assignation (`Notice::ABOUT_CONVERSATION`) ne part qu'à l'agent lui-même, encore
/// actif et pas lecteur, et une assignation seulement s'il a toujours la demande (sinon elle tromperait) ; un avis de
/// délai proche, seulement s'il l'a toujours et qu'elle est encore ouverte et sans réponse. Un avis de demande écarté par
/// ces règles (`outdated`), ou que le compte a décoché (`muted`, F-NOTIF-2), est annulé et compté à part, sans alerte.
/// Mêmes règles dans `claim`, à ceci près : une réponse seulement en file peut encore échouer ou être annulée, l'avis attend.
pub async fn sweep(pool: &PgPool, _cap: &CanRecordSend, now: Timestamp) -> Result<Swept, RepoError> {
    let known: Vec<&str> = Notice::ALL.iter().map(|notice| notice.as_str()).collect();
    let personal: Vec<&str> = Notice::ABOUT_CONVERSATION.iter().map(|notice| notice.as_str()).collect();
    let max_age = i64::try_from(limits::NOTICE_MAX_AGE.as_secs()).map_err(|_| RepoError::Corrupt)?;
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
                          THEN 'epoch'::timestamptz + (o.payload->>'at_us')::bigint * interval '1 microsecond' END, o.created_at) <= 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' - $3::bigint * interval '1 second'
             LIMIT $4 FOR UPDATE SKIP LOCKED)",
    )
    .bind(now.as_unix_micros())
    .bind(&known)
    .bind(max_age)
    .bind(bound)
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
                  OR (a.disabled_at IS NULL AND a.role <> 'viewer' AND (o.payload->>'template' NOT IN ('conversation_assigned', 'conversation_sla_warning')
                      OR EXISTS (SELECT 1 FROM conversations c WHERE c.assignee_id = a.id AND c.number::text = o.payload->>'conversation'
                          AND (o.payload->>'template' = 'conversation_assigned' OR (c.status = 'open' AND NOT EXISTS (SELECT 1 FROM messages m
                              WHERE m.conversation_id = c.id AND m.kind = 'public_reply' AND m.delivery IN ('sent', 'held')))))))))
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

/// Réserve la prochaine annonce à envoyer : de la liste fermée, ni trop ancienne, pour un compte qui doit encore la
/// lire (règles de `sweep`), sans bail en cours, tentatives non épuisées. Une première tentative part tout de suite ;
/// une reprise, ou une ligne rendue par `release`, attend `next_attempt_at`. Un avis de demande attend la fin des heures
/// calmes de son lecteur (P2-T12f2), relues ici ; une alerte de sécurité ne les regarde pas, et un fuseau que PostgreSQL ne
/// connaît plus ne retient rien (l'évaluer arrêterait toute la file). Plage : le temps écoulé depuis son début, sur un jour,
/// est plus court qu'elle. Une réponse encore en file fait attendre l'avis « délai proche » ; partie, elle l'annule (`sweep`).
pub async fn claim(pool: &PgPool, _cap: &CanRecordSend, now: Timestamp) -> Result<Option<ClaimedNotice>, RepoError> {
    let known: Vec<&str> = Notice::ALL.iter().map(|notice| notice.as_str()).collect();
    let personal: Vec<&str> = Notice::ABOUT_CONVERSATION.iter().map(|notice| notice.as_str()).collect();
    let max_age = i64::try_from(limits::NOTICE_MAX_AGE.as_secs()).map_err(|_| RepoError::Corrupt)?;
    let max = i32::try_from(limits::OUTBOX_MAX_ATTEMPTS).map_err(|_| RepoError::Corrupt)?;
    let lease = i64::try_from(limits::OUTBOX_LEASE_SECS).map_err(|_| RepoError::Corrupt)?;
    let row: Option<ClaimRow> = sqlx::query_as(
        "WITH next AS (SELECT o.id FROM outbox o JOIN agents a ON a.id::text = o.payload->>'agent_id'
             WHERE o.kind = 'notify_agent' AND o.payload->>'template' = ANY($2) AND o.sent_at IS NULL
             AND o.cancelled_at IS NULL AND o.dead_at IS NULL AND o.lease_until IS NULL AND o.attempts < $3
             AND ((o.attempts = 0 AND o.send_error IS NULL) OR o.next_attempt_at <= 'epoch'::timestamptz + $1::bigint * interval '1 microsecond')
             AND coalesce(CASE WHEN o.payload->>'at_us' ~ '^[0-9]{1,18}$'
                          THEN 'epoch'::timestamptz + (o.payload->>'at_us')::bigint * interval '1 microsecond' END, o.created_at) > 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' - $5::bigint * interval '1 second'
             AND NOT o.payload->>'template' = ANY(a.muted_notices)
             AND NOT CASE WHEN o.payload->>'template' = ANY($6) AND a.quiet_zone IN (SELECT name FROM pg_timezone_names)
                  THEN ((('epoch'::timestamptz + $1::bigint * interval '1 microsecond') AT TIME ZONE a.quiet_zone)::time - a.quiet_from)::time
                       < (a.quiet_until - a.quiet_from)::time ELSE false END
             AND ((a.id::text IS NOT DISTINCT FROM o.payload->>'about' AND (NOT o.payload->>'template' = ANY($6)
                  OR (a.disabled_at IS NULL AND a.role <> 'viewer' AND (o.payload->>'template' NOT IN ('conversation_assigned', 'conversation_sla_warning')
                      OR EXISTS (SELECT 1 FROM conversations c WHERE c.assignee_id = a.id AND c.number::text = o.payload->>'conversation'
                          AND (o.payload->>'template' = 'conversation_assigned' OR (c.status = 'open' AND NOT EXISTS (SELECT 1 FROM messages m
                              WHERE m.conversation_id = c.id AND m.kind = 'public_reply' AND m.delivery IN ('queued', 'sent', 'held')))))))))
                  OR (a.disabled_at IS NULL AND a.role IN ('admin', 'owner') AND NOT o.payload->>'template' = ANY($6)))
             ORDER BY o.next_attempt_at, o.id LIMIT 1 FOR UPDATE OF o SKIP LOCKED)
         UPDATE outbox o SET attempts = o.attempts + 1, lease_until = 'epoch'::timestamptz + $1::bigint * interval '1 microsecond' + $4::bigint * interval '1 second'
         FROM next, agents a WHERE o.id = next.id AND a.id::text = o.payload->>'agent_id'
         RETURNING o.id::text, o.payload->>'template', a.id::text, o.payload->>'about', a.email::text, a.locale, o.attempts,
                   CASE WHEN o.payload->>'conversation' ~ '^[0-9]{1,18}$' THEN (o.payload->>'conversation')::bigint END",
    )
    .bind(now.as_unix_micros())
    .bind(&known)
    .bind(max)
    .bind(lease)
    .bind(max_age)
    .bind(&personal)
    .fetch_optional(pool)
    .await?;
    row.map(|(outbox_id, template, reader, about, to, locale, attempts, conversation)| {
        Ok(ClaimedNotice {
            outbox_id,
            notice: Notice::parse(&template).ok_or(RepoError::Corrupt)?,
            reader: Reader::of(&reader, about.as_deref()),
            to,
            locale,
            attempts: u32::try_from(attempts).map_err(|_| RepoError::Corrupt)?,
            conversation,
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

/// Rend une annonce réservée sans la compter : rien n'a été tenté vers son destinataire (serveur de la boîte
/// injoignable, secret illisible). Une panne de la boîte n'épuise donc pas les tentatives ; seul `NOTICE_MAX_AGE`
/// borne l'attente. `refusals` : mot de passe refusé, nombre d'essais refusés de la boîte ; il est gardé sur la ligne pour
/// espacer les suivants, sans approcher de la fin : une fois le mot de passe corrigé, il reste à l'annonce deux tentatives. `false` : la ligne était déjà close.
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
/// les annonces attendent (et sont abandonnées au bout de `NOTICE_MAX_AGE`).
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
