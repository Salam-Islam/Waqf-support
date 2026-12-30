//! Mises à jour de l'application (P2-T52b, migration 0187, `domain::updates`) : le choix du propriétaire, et ce que la minuterie du
//! serveur a trouvé. Le serveur demande s'il est l'heure (`due`), dit ce qu'il a vu (`record`) et fait ce qui lui est répondu.

use domain::notice::Notice;
use domain::updates::{Content, Install, Release, Step, UpdateMode, UpdateRule, Waiting};
use sqlx::Connection;

use super::{
    CanChangeSensitiveSettings, PgConnection, RepoError, SaveError, Saved, SettingsReauth, Timestamp, append_switch,
    audit_changes, owner_confirmed,
};

/// Le choix en vigueur, et la version de ce groupe.
pub async fn rule(conn: &mut PgConnection) -> Result<(UpdateRule, i64), RepoError> {
    let (mode, hour, version): (String, i32, i64) =
        sqlx::query_as("SELECT updates_mode, updates_hour, updates_version FROM service_settings")
            .fetch_one(conn)
            .await?;
    let mode = UpdateMode::parse(&mode).ok_or(RepoError::Corrupt)?;
    let hour = u32::try_from(hour).map_err(|_| RepoError::Corrupt)?;
    Ok((UpdateRule::new(mode, hour).map_err(|_| RepoError::Corrupt)?, version))
}

/// Enregistre le choix (D20), si la page montrait encore la version en vigueur (`seen`). Une ligne de journal par réglage changé.
pub async fn save(
    conn: &mut PgConnection,
    cap: &CanChangeSensitiveSettings,
    reauth: SettingsReauth<'_>,
    new: UpdateRule,
    seen: i64,
    now: Timestamp,
) -> Result<Saved, SaveError> {
    let mut tx = conn.begin().await?;
    owner_confirmed(&mut tx, cap, reauth, now).await?;
    sqlx::query("SELECT 1 FROM service_settings FOR UPDATE").execute(&mut *tx).await?;
    let (old, version) = rule(&mut tx).await?;
    if version != seen {
        return Err(SaveError::Stale);
    }
    if old == new {
        // Le geste a été confirmé : sa ré-authentification est consommée quand même.
        tx.commit().await?;
        return Ok(Saved::Unchanged);
    }
    sqlx::query(
        "UPDATE service_settings SET updates_version = updates_version + 1, updates_mode = $1, updates_hour = $2",
    )
    .bind(new.mode().as_str())
    .bind(i32::try_from(new.hour()).map_err(|_| RepoError::Corrupt)?)
    .execute(&mut *tx)
    .await?;
    if old.mode() != new.mode() {
        append_switch(&mut tx, cap.agent(), "updates_mode", [old.mode().as_str(), new.mode().as_str()], &[]).await?;
    }
    audit_changes(&mut tx, cap.agent(), &UpdateRule::FIELDS, false, &[old.hour()], &[new.hour()]).await?;
    tx.commit().await?;
    Ok(Saved::Changed)
}

/// Est-ce l'heure choisie, au fuseau de l'organisation (UTC si PostgreSQL ne le connaît plus) ?
pub async fn due(conn: &mut PgConnection, now: Timestamp) -> Result<bool, RepoError> {
    let due = sqlx::query_scalar(
        "SELECT extract(hour FROM ('epoch'::timestamptz + $1 * interval '1 microsecond') AT TIME ZONE
                  coalesce((SELECT t.name FROM pg_timezone_names t WHERE t.name = s.time_zone LIMIT 1), 'UTC')) = s.updates_hour
         FROM service_settings s",
    )
    .bind(now.as_unix_micros())
    .fetch_one(conn)
    .await?;
    Ok(due)
}

/// Ce que le serveur a trouvé à sa dernière vérification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    /// `None` : le serveur n'a encore jamais vérifié.
    pub checked_at: Option<Timestamp>,
    pub waiting: Option<Waiting>,
}

pub async fn seen(conn: &mut PgConnection) -> Result<Seen, RepoError> {
    type Row = (Option<i64>, Option<String>, Option<bool>, Option<bool>);
    let (at, found, security, by_hand): Row = sqlx::query_as(
        "SELECT (extract(epoch FROM updates_checked_at) * 1000000)::bigint, updates_found, updates_security, updates_by_hand
         FROM service_settings",
    )
    .fetch_one(conn)
    .await?;
    let checked_at = at.map(Timestamp::from_unix_micros).transpose().map_err(|_| RepoError::Corrupt)?;
    let waiting = match found.zip(security).zip(by_hand) {
        None => None,
        Some(((found, security), by_hand)) => Some(Waiting {
            release: Release::parse(&found).map_err(|_| RepoError::Corrupt)?,
            content: if security { Content::Security } else { Content::Ordinary },
            install: if by_hand { Install::ByHand } else { Install::Alone },
        }),
    };
    Ok(Seen { checked_at, waiting })
}

/// Garde ce que le serveur vient de trouver (`None` : à jour) et dit quoi en faire. S'il faut prévenir, chaque propriétaire actif
/// reçoit un seul email par version : la clé d'idempotence nomme la version et la personne, et la ligne des réglages, verrouillée,
/// fait attendre un second passage.
pub async fn record(conn: &mut PgConnection, waiting: Option<Waiting>, now: Timestamp) -> Result<Step, RepoError> {
    let mut tx = conn.begin().await?;
    sqlx::query(
        "UPDATE service_settings SET updates_checked_at = 'epoch'::timestamptz + $1 * interval '1 microsecond',
           updates_found = $2, updates_security = $3, updates_by_hand = $4",
    )
    .bind(now.as_unix_micros())
    .bind(waiting.map(|w| w.release.to_string()))
    .bind(waiting.map(|w| w.content == Content::Security))
    .bind(waiting.map(|w| w.install == Install::ByHand))
    .execute(&mut *tx)
    .await?;
    // Lu après l'écriture, qui tient le verrou : le choix ne change plus d'ici la fin.
    let (rule, _) = rule(&mut tx).await?;
    let step = waiting.map_or(Step::Quiet, |waiting| waiting.step(rule.mode()));
    // La clé n'admet pas de point : « 0.9.1 » y devient « 0-9-1 ».
    let told = waiting.filter(|_| step == Step::Tell).map(|waiting| {
        let notice = match waiting.content {
            Content::Ordinary => Notice::UpdateWaiting,
            Content::Security => Notice::SecurityUpdateWaiting,
        };
        (notice, format!("{}:{}:", notice.as_str(), waiting.release.to_string().replace('.', "-")))
    });
    // Pas encore partie, et plus vraie : version installée, dépassée, ou qui s'installera seule.
    sqlx::query(
        "UPDATE outbox SET cancelled_at = 'epoch'::timestamptz + $1 * interval '1 microsecond'
         WHERE kind = 'notify_agent' AND payload->>'template' = ANY($2) AND NOT starts_with(idempotency_key, $3)
           AND sent_at IS NULL AND cancelled_at IS NULL AND dead_at IS NULL AND lease_until IS NULL",
    )
    .bind(now.as_unix_micros())
    .bind([Notice::UpdateWaiting.as_str(), Notice::SecurityUpdateWaiting.as_str()])
    .bind(told.as_ref().map_or("-", |(_, key)| key))
    .execute(&mut *tx)
    .await?;
    if let Some((notice, key)) = told {
        // Une ligne close sans être partie (envoi éteint, échec) ne compte pas : elle est remplacée, sous une clé qui suit.
        sqlx::query(
            "INSERT INTO outbox (kind, idempotency_key, payload)
             SELECT 'notify_agent', $2 || a.id || ':' || count(o.id),
                    jsonb_build_object('template', $1, 'agent_id', a.id::text, 'at_us', $3::bigint)
             FROM agents a LEFT JOIN outbox o ON starts_with(o.idempotency_key, $2 || a.id || ':')
             WHERE a.role = 'owner' AND a.disabled_at IS NULL GROUP BY a.id
             HAVING count(o.id) = 0
                 OR bool_and(o.sent_at IS NULL AND (o.cancelled_at IS NOT NULL OR o.dead_at IS NOT NULL)
                             AND o.send_error IS DISTINCT FROM 'unknown_result')",
        )
        .bind(notice.as_str())
        .bind(key)
        .bind(now.as_unix_micros())
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(step)
}
