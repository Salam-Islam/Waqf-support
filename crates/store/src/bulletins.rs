//! Bulletins d'incident (P4-T4, SPEC F-BULLETIN). Écrire exige D13, publier, faire avancer ou clore D14 (compte et droit
//! relus sous verrou, comme un article). Chaque geste part de la révision lue, est décidé par `domain::bulletin`, puis
//! écrit et audité dans la même transaction.

use domain::audit::{AuditTarget, AuditValue};
use domain::authz::{CanEditHelpCenter, CanPublishHelpCenter};
use domain::bulletin::{BulletinError, BulletinState, BulletinText, ExpectedHours, Phase, Severity, symptoms};
use domain::{BulletinId, Locale, Timestamp, Version, limits};
use sqlx::postgres::PgRow;
use sqlx::{Connection, PgConnection, Row};

use crate::articles::{ArticlesError, CREATE_LOCK, record, still_publisher};

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum BulletinsError {
    #[error("geste refusé : {0}")]
    Refused(#[from] BulletinError),
    /// Comptes, verrous, audit et pannes : les mêmes que pour le centre d'aide.
    #[error(transparent)]
    Articles(#[from] ArticlesError),
}

impl From<sqlx::Error> for BulletinsError {
    fn from(error: sqlx::Error) -> Self {
        Self::Articles(error.into())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewBulletin {
    pub severity: Severity,
    pub symptoms: Vec<String>,
    pub lasts: Option<ExpectedHours>,
    /// Une langue au moins.
    pub texts: Vec<(Locale, BulletinText)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bulletin {
    pub id: BulletinId,
    pub state: BulletinState,
    pub severity: Severity,
    pub symptoms: Vec<String>,
    pub lasts: Option<ExpectedHours>,
    pub revision: Version,
    pub texts: Vec<(Locale, BulletinText)>,
}

fn corrupt<E>(_: E) -> ArticlesError {
    ArticlesError::Corrupt
}

fn state(row: &PgRow) -> Result<BulletinState, BulletinsError> {
    let status: String = row.try_get("status")?;
    if status == "resolved" {
        return Ok(BulletinState::Resolved);
    }
    if !row.try_get::<bool, _>("published")? {
        return Ok(BulletinState::Draft);
    }
    let ends_at: Option<i64> = row.try_get("ends_at")?;
    let ends_at = ends_at.map(Timestamp::from_unix_micros).transpose().map_err(corrupt)?;
    Ok(BulletinState::Live { phase: Phase::parse(&status).map_err(corrupt)?, ends_at })
}

/// Crée un brouillon (`bulletin.created`).
pub async fn create(
    conn: &mut PgConnection,
    editor: &CanEditHelpCenter,
    new: &NewBulletin,
    now: Timestamp,
) -> Result<BulletinId, BulletinsError> {
    if new.texts.is_empty() || new.texts.len() > limits::ARTICLE_LANGUAGES_MAX {
        return Err(BulletinError::Text.into());
    }
    let mut tx = conn.begin().await?;
    sqlx::query("SET LOCAL lock_timeout = '2s'").execute(&mut *tx).await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(CREATE_LOCK).execute(&mut *tx).await?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM bulletins").fetch_one(&mut *tx).await?;
    if count >= limits::BULLETINS_MAX {
        return Err(ArticlesError::TooMany.into());
    }
    let id: String = sqlx::query_scalar(
        "INSERT INTO bulletins (severity, symptoms, lasts_hours, created_by, created_at)
         VALUES ($1, $2, $3, $4::uuid, to_timestamp(0) + $5 * interval '1 microsecond') RETURNING id::text",
    )
    .bind(i16::from(new.severity.get()))
    .bind(&new.symptoms)
    .bind(new.lasts.map(|h| i32::try_from(h.get()).unwrap_or(i32::MAX)))
    .bind(editor.agent().to_string())
    .bind(now.as_unix_micros())
    .fetch_one(&mut *tx)
    .await?;
    for (locale, text) in &new.texts {
        sqlx::query(
            "INSERT INTO bulletin_texts (bulletin_id, locale, title, message, workaround)
             VALUES ($1::uuid, $2, $3, $4, $5)",
        )
        .bind(&id)
        .bind(locale.as_str())
        .bind(text.title.as_str())
        .bind(text.message.as_str())
        .bind(text.workaround.as_ref().map(|w| w.as_str()))
        .execute(&mut *tx)
        .await?;
    }
    let id = BulletinId::parse(&id).map_err(corrupt)?;
    let target = Some(AuditTarget::new("bulletin", id.as_uuid()));
    let count = ("count", AuditValue::Int(i64::try_from(new.texts.len()).unwrap_or(i64::MAX)));
    record(&mut tx, editor.agent(), "bulletin.created", target, Some(count)).await?;
    tx.commit().await?;
    Ok(id)
}

/// Geste public sur un bulletin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Publish(Phase),
    Advance(Phase),
    Resolve,
}

/// Publie, fait avancer ou clôt, si `expected` est toujours la révision.
pub async fn step(
    conn: &mut PgConnection,
    publisher: &CanPublishHelpCenter,
    (id, expected): (BulletinId, Version),
    step: Step,
    now: Timestamp,
) -> Result<(), BulletinsError> {
    let mut tx = conn.begin().await?;
    still_publisher(&mut tx, publisher, now).await?;
    let row = sqlx::query(
        "SELECT b.id::text AS id, b.severity, b.status::text AS status, b.symptoms, b.lasts_hours,
                b.published_at IS NOT NULL AS published,
                (extract(epoch FROM b.ends_at) * 1000000)::bigint AS ends_at, b.revision
         FROM bulletins b WHERE b.id = $1::uuid FOR UPDATE OF b",
    )
    .bind(id.as_uuid().to_string())
    .fetch_optional(&mut *tx)
    .await?;
    let row = row.ok_or(ArticlesError::Conflict)?;
    if u64::try_from(row.try_get::<i64, _>("revision")?).ok() != Some(expected.get()) {
        return Err(ArticlesError::Conflict.into());
    }
    let before = state(&row)?;
    let (after, action) = match step {
        Step::Publish(phase) => {
            let lasts: Option<i32> = row.try_get("lasts_hours")?;
            let lasts = lasts.map(|h| ExpectedHours::new(h.into())).transpose().map_err(corrupt)?;
            (before.published(phase, lasts, now)?, "bulletin.published")
        }
        Step::Advance(phase) => (before.advanced(phase, now)?, "bulletin.advanced"),
        Step::Resolve => (before.resolved()?, "bulletin.resolved"),
    };
    let (status, ends_at) = match after {
        BulletinState::Live { phase, ends_at } => (phase.as_str(), ends_at),
        BulletinState::Resolved => ("resolved", None),
        BulletinState::Draft => return Err(BulletinError::State.into()),
    };
    // La publication fixe la fin prévue ; la clôture garde celle qui était là.
    sqlx::query(
        "UPDATE bulletins SET status = $2::bulletin_status, revision = revision + 1,
           published_at = coalesce(published_at, to_timestamp(0) + $3 * interval '1 microsecond'),
           ends_at = coalesce(to_timestamp(0) + $4 * interval '1 microsecond', ends_at),
           resolved_at = CASE WHEN $2 = 'resolved' THEN to_timestamp(0) + $3 * interval '1 microsecond' END
         WHERE id = $1::uuid",
    )
    .bind(id.as_uuid().to_string())
    .bind(status)
    .bind(now.as_unix_micros())
    .bind(ends_at.map(|t| t.as_unix_micros()))
    .execute(&mut *tx)
    .await?;
    let target = Some(AuditTarget::new("bulletin", id.as_uuid()));
    record(&mut tx, publisher.agent(), action, target, None).await?;
    // Les écrans ouverts de l'équipe le montrent (F-BULLETIN-2) : au COMMIT, ils relisent tout (`store::realtime`).
    sqlx::query("SELECT pg_notify('conv_changed', $1)").bind(crate::realtime::REREAD).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

/// Pour l'équipe : ceux en ligne d'abord (ils ne sortent jamais de la liste), puis les plus récents.
pub async fn list(conn: &mut PgConnection, now: Timestamp) -> Result<Vec<Bulletin>, BulletinsError> {
    read(conn, Which::Every, now).await
}

pub async fn get(conn: &mut PgConnection, id: BulletinId) -> Result<Option<Bulletin>, BulletinsError> {
    Ok(read(conn, Which::One(id), Timestamp::EPOCH).await?.pop())
}

/// Ce qu'une lecture rend.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Which {
    Every,
    One(BulletinId),
    /// En ligne à cet instant ; les plus graves d'abord, avant la borne de la liste.
    Served,
}

async fn read(conn: &mut PgConnection, which: Which, now: Timestamp) -> Result<Vec<Bulletin>, BulletinsError> {
    let only = match which {
        Which::One(id) => Some(id.as_uuid().to_string()),
        Which::Every | Which::Served => None,
    };
    let rows = sqlx::query(
        "SELECT b.id::text AS id, b.severity, b.status::text AS status, b.symptoms, b.lasts_hours,
                b.published_at IS NOT NULL AS published,
                (extract(epoch FROM b.ends_at) * 1000000)::bigint AS ends_at, b.revision, t.locale, t.title, t.message, t.workaround
         FROM (SELECT *, CASE WHEN $4 THEN severity ELSE 0 END AS weight
               FROM (SELECT *, published_at IS NOT NULL AND status <> 'resolved'
                       AND (ends_at IS NULL OR ends_at > to_timestamp(0) + $2 * interval '1 microsecond') AS live
                     FROM bulletins WHERE $3::uuid IS NULL OR id = $3::uuid) known
               WHERE live OR NOT $4
               ORDER BY live DESC, weight DESC, created_at DESC, id DESC LIMIT $1) b
         JOIN bulletin_texts t ON t.bulletin_id = b.id
         ORDER BY b.live DESC, b.weight DESC, b.created_at DESC, b.id DESC, t.locale",
    )
    .bind(limits::BULLETINS_LISTED_MAX)
    .bind(now.as_unix_micros())
    .bind(only)
    .bind(which == Which::Served)
    .fetch_all(conn)
    .await?;
    let mut bulletins: Vec<Bulletin> = Vec::new();
    for row in &rows {
        let id = BulletinId::parse(row.try_get("id")?).map_err(corrupt)?;
        let workaround: Option<&str> = row.try_get("workaround")?;
        let text = BulletinText::parse(row.try_get("title")?, row.try_get("message")?, workaround.unwrap_or_default())
            .map_err(corrupt)?;
        let locale = Locale::parse(row.try_get("locale")?).map_err(corrupt)?;
        if let Some(last) = bulletins.last_mut().filter(|last| last.id == id) {
            last.texts.push((locale, text));
            continue;
        }
        let kept: Vec<String> = row.try_get("symptoms")?;
        let lasts: Option<i32> = row.try_get("lasts_hours")?;
        bulletins.push(Bulletin {
            id,
            state: state(row)?,
            severity: Severity::new(row.try_get::<i16, _>("severity")?.into()).map_err(corrupt)?,
            symptoms: symptoms(&kept.join(",")).map_err(corrupt)?,
            lasts: lasts.map(|h| ExpectedHours::new(h.into())).transpose().map_err(corrupt)?,
            revision: Version::new(u64::try_from(row.try_get::<i64, _>("revision")?).map_err(corrupt)?)
                .map_err(corrupt)?,
            texts: vec![(locale, text)],
        });
    }
    Ok(bulletins)
}

/// Ceux que le public et l'équipe voient à `now`, les plus graves d'abord (AC-BULLETIN-1, AC-BULLETIN-2).
pub async fn served(conn: &mut PgConnection, now: Timestamp) -> Result<Vec<Bulletin>, BulletinsError> {
    let mut served = read(conn, Which::Served, now).await?;
    // La règle reste celle du domaine ; la base ne fait que choisir avant la borne.
    served.retain(|b| b.state.served(now));
    Ok(served)
}
