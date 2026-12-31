//! Bulletins d'incident (P4-T4, SPEC F-BULLETIN). Écrire exige D13 ; publier, faire avancer, clore ou
//! corriger ce qui est en ligne, D14 (compte et droit relus sous verrou, comme un article). Chaque geste part de la révision lue, est décidé par `domain::bulletin`, puis
//! écrit et audité dans la même transaction.

use std::collections::BTreeSet;

use domain::audit::{AuditTarget, AuditValue};
use domain::authz::{CanEditHelpCenter, CanPublishHelpCenter};
use domain::bulletin::{BulletinError, BulletinState, BulletinText, ExpectedHours, Phase, Severity, symptoms};
use domain::catalogue::labels;
use domain::rights::Right;
use domain::tag::TagLabels;
use domain::{BulletinId, CatalogueItemId, Locale, Timestamp, Version, limits};
use sqlx::postgres::PgRow;
use sqlx::{Connection, PgConnection, Row};

use crate::articles::{ArticlesError, CREATE_LOCK, record, still_allowed, still_publisher};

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

/// Ce que le formulaire remplit, à la création comme à la correction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewBulletin {
    pub severity: Severity,
    pub symptoms: Vec<String>,
    pub lasts: Option<ExpectedHours>,
    /// Une langue au moins.
    pub texts: Vec<(Locale, BulletinText)>,
    /// Produits du catalogue (P4-T4f) ; vide : non précisé.
    pub products: BTreeSet<CatalogueItemId>,
}

/// Un produit concerné, nommé même s'il a été retiré du catalogue depuis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BulletinProduct {
    pub id: CatalogueItemId,
    pub labels: TagLabels,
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
    /// Dans l'ordre du catalogue. Lus par `get`, et par [`name_products`] après `list` ou `served` : la page publique et
    /// l'IA ne s'en servent pas, et n'en dépendent donc pas.
    pub products: Vec<BulletinProduct>,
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

/// Une langue au moins, `ARTICLE_LANGUAGES_MAX` au plus.
fn text_count(new: &NewBulletin) -> Result<AuditValue, BulletinError> {
    match new.texts.len() {
        count @ 1..=limits::ARTICLE_LANGUAGES_MAX => Ok(AuditValue::Int(i64::try_from(count).unwrap_or(i64::MAX))),
        _ => Err(BulletinError::Text),
    }
}

fn hours(lasts: Option<ExpectedHours>) -> Option<i32> {
    lasts.map(|h| i32::try_from(h.get()).unwrap_or(i32::MAX))
}

/// Écrit chaque texte, à la place de celui de sa langue s'il y en a un.
async fn write_texts(tx: &mut PgConnection, id: &str, new: &NewBulletin) -> Result<(), BulletinsError> {
    for (locale, text) in &new.texts {
        sqlx::query(
            "INSERT INTO bulletin_texts (bulletin_id, locale, title, message, workaround)
             VALUES ($1::uuid, $2, $3, $4, $5)
             ON CONFLICT (bulletin_id, locale) DO UPDATE
             SET title = excluded.title, message = excluded.message, workaround = excluded.workaround",
        )
        .bind(id)
        .bind(locale.as_str())
        .bind(text.title.as_str())
        .bind(text.message.as_str())
        .bind(text.workaround.as_ref().map(|w| w.as_str()))
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// Remplace les produits. Chacun doit être un produit en service, ou déjà là : le retrait d'une entrée attend le COMMIT.
async fn write_products(tx: &mut PgConnection, id: &str, new: &NewBulletin) -> Result<(), BulletinsError> {
    let chosen: Vec<String> = new.products.iter().map(|item| item.as_uuid().to_string()).collect();
    let allowed = sqlx::query(
        "SELECT 1 FROM catalogue_items i
         WHERE i.id = ANY($2::uuid[]) AND i.kind = 'product' AND (NOT i.retired
           OR EXISTS (SELECT 1 FROM bulletin_products p WHERE p.bulletin_id = $1::uuid AND p.item_id = i.id))
         FOR SHARE OF i",
    )
    .bind(id)
    .bind(&chosen)
    .fetch_all(&mut *tx)
    .await?;
    if allowed.len() != chosen.len() {
        return Err(BulletinError::Products.into());
    }
    sqlx::query("DELETE FROM bulletin_products WHERE bulletin_id = $1::uuid AND item_id <> ALL($2::uuid[])")
        .bind(id)
        .bind(&chosen)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO bulletin_products (bulletin_id, item_id) SELECT $1::uuid, unnest($2::uuid[]) ON CONFLICT DO NOTHING",
    )
    .bind(id)
    .bind(&chosen)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// Le bulletin, verrouillé jusqu'au COMMIT, si `expected` est toujours sa révision.
async fn lock_at(tx: &mut PgConnection, id: BulletinId, expected: Version) -> Result<PgRow, BulletinsError> {
    let row = sqlx::query(
        "SELECT b.id::text AS id, b.severity, b.status::text AS status, b.symptoms, b.lasts_hours,
                b.published_at IS NOT NULL AS published,
                (extract(epoch FROM b.ends_at) * 1000000)::bigint AS ends_at, b.revision
         FROM bulletins b WHERE b.id = $1::uuid FOR UPDATE OF b",
    )
    .bind(id.as_uuid().to_string())
    .fetch_optional(tx)
    .await?;
    let row = row.ok_or(ArticlesError::Conflict)?;
    if u64::try_from(row.try_get::<i64, _>("revision")?).ok() != Some(expected.get()) {
        return Err(ArticlesError::Conflict.into());
    }
    Ok(row)
}

/// Les écrans ouverts de l'équipe le montrent (F-BULLETIN-2) : au COMMIT, ils relisent tout (`store::realtime`).
async fn announce(tx: &mut PgConnection) -> Result<(), BulletinsError> {
    sqlx::query("SELECT pg_notify('conv_changed', $1)").bind(crate::realtime::REREAD).execute(tx).await?;
    Ok(())
}

/// Crée un brouillon (`bulletin.created`).
pub async fn create(
    conn: &mut PgConnection,
    editor: &CanEditHelpCenter,
    new: &NewBulletin,
    now: Timestamp,
) -> Result<BulletinId, BulletinsError> {
    let texts = text_count(new)?;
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
    .bind(hours(new.lasts))
    .bind(editor.agent().to_string())
    .bind(now.as_unix_micros())
    .fetch_one(&mut *tx)
    .await?;
    write_texts(&mut tx, &id, new).await?;
    write_products(&mut tx, &id, new).await?;
    let id = BulletinId::parse(&id).map_err(corrupt)?;
    let target = Some(AuditTarget::new("bulletin", id.as_uuid()));
    record(&mut tx, editor.agent(), "bulletin.created", target, Some(("count", texts))).await?;
    tx.commit().await?;
    Ok(id)
}

/// Remplace les textes, la gravité, les symptômes et les produits (`bulletin.corrected`), si `expected` est toujours la révision ; une
/// langue absente de `new` est retirée. En ligne, le public lit la correction : il faut D14 en plus, et la durée annoncée
/// ne change pas. Échu ou clos : refusé.
pub async fn correct(
    conn: &mut PgConnection,
    (editor, publisher): (&CanEditHelpCenter, Option<&CanPublishHelpCenter>),
    (id, expected): (BulletinId, Version),
    new: &NewBulletin,
    now: Timestamp,
) -> Result<(), BulletinsError> {
    let texts = text_count(new)?;
    let mut tx = conn.begin().await?;
    still_allowed(&mut tx, editor.agent(), Right::EditHelpCenter, now).await?;
    let before = state(&lock_at(&mut tx, id, expected).await?)?;
    if !before.correctable(now) {
        return Err(BulletinError::State.into());
    }
    let public = before != BulletinState::Draft;
    if public {
        still_publisher(&mut tx, publisher.ok_or(ArticlesError::Denied)?, now).await?;
        announce(&mut tx).await?;
    }
    let key = id.as_uuid().to_string();
    sqlx::query(
        "UPDATE bulletins SET severity = $2, symptoms = $3, revision = revision + 1,
           lasts_hours = CASE WHEN $5 THEN lasts_hours ELSE $4 END
         WHERE id = $1::uuid",
    )
    .bind(&key)
    .bind(i16::from(new.severity.get()))
    .bind(&new.symptoms)
    .bind(hours(new.lasts))
    .bind(public)
    .execute(&mut *tx)
    .await?;
    let kept: Vec<&str> = new.texts.iter().map(|(locale, _)| locale.as_str()).collect();
    sqlx::query("DELETE FROM bulletin_texts WHERE bulletin_id = $1::uuid AND locale <> ALL($2)")
        .bind(&key)
        .bind(&kept)
        .execute(&mut *tx)
        .await?;
    write_texts(&mut tx, &key, new).await?;
    write_products(&mut tx, &key, new).await?;
    let target = Some(AuditTarget::new("bulletin", id.as_uuid()));
    record(&mut tx, editor.agent(), "bulletin.corrected", target, Some(("count", texts))).await?;
    tx.commit().await?;
    Ok(())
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
    let row = lock_at(&mut tx, id, expected).await?;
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
    announce(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}

/// Pour l'équipe : ceux en ligne d'abord (ils ne sortent jamais de la liste), puis les plus récents.
pub async fn list(conn: &mut PgConnection, now: Timestamp) -> Result<Vec<Bulletin>, BulletinsError> {
    read(conn, Which::Every, now).await
}

pub async fn get(conn: &mut PgConnection, id: BulletinId) -> Result<Option<Bulletin>, BulletinsError> {
    let mut found = read(conn, Which::One(id), Timestamp::EPOCH).await?;
    name_products(conn, &mut found).await?;
    Ok(found.pop())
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
            products: Vec::new(),
        });
    }
    Ok(bulletins)
}

/// Ajoute à chaque bulletin ses produits, pour l'équipe ; sans bulletin, aucune requête de plus.
pub async fn name_products(conn: &mut PgConnection, bulletins: &mut [Bulletin]) -> Result<(), BulletinsError> {
    if bulletins.is_empty() {
        return Ok(());
    }
    let ids: Vec<String> = bulletins.iter().map(|b| b.id.as_uuid().to_string()).collect();
    let rows = sqlx::query(
        "SELECT p.bulletin_id::text AS bulletin_id, i.id::text AS id, i.label_fr, i.label_ar, i.label_en
         FROM bulletin_products p JOIN catalogue_items i ON i.id = p.item_id
         WHERE p.bulletin_id = ANY($1::uuid[]) ORDER BY i.position, i.slug",
    )
    .bind(&ids)
    .fetch_all(conn)
    .await?;
    for row in &rows {
        let of = BulletinId::parse(row.try_get("bulletin_id")?).map_err(corrupt)?;
        let product = BulletinProduct {
            id: CatalogueItemId::parse(row.try_get("id")?).map_err(corrupt)?,
            labels: labels(row.try_get("label_fr")?, row.try_get("label_ar")?, row.try_get("label_en")?)
                .map_err(corrupt)?,
        };
        bulletins.iter_mut().filter(|b| b.id == of).for_each(|b| b.products.push(product.clone()));
    }
    Ok(())
}

/// Ceux que le public et l'équipe voient à `now`, les plus graves d'abord (AC-BULLETIN-1, AC-BULLETIN-2).
pub async fn served(conn: &mut PgConnection, now: Timestamp) -> Result<Vec<Bulletin>, BulletinsError> {
    let mut served = read(conn, Which::Served, now).await?;
    // La règle reste celle du domaine ; la base ne fait que choisir avant la borne.
    served.retain(|b| b.state.served(now));
    Ok(served)
}
