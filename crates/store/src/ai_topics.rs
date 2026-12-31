//! Sujets réservés par l'organisation (P6-T10, migration 0203) : lus à chaque passage de l'IA, changés par qui a le droit
//! « Réglages ». Le journal dit combien de lignes changent, jamais lesquelles.

use domain::ai_topics::Topics;
use domain::audit::{AuditActor, AuditCode, AuditValue};
use domain::authz::CanChangeSettings;
use sqlx::{Connection, PgConnection};

use crate::bot::BotStoreError;
use crate::bot_live::record;
use crate::service_settings::Saved;

#[derive(Debug, thiserror::Error)]
pub enum TopicsSaveError {
    /// Un collègue a enregistré la liste depuis l'affichage de la page.
    #[error("sujets modifiés depuis l'affichage")]
    Stale,
    #[error(transparent)]
    Store(#[from] BotStoreError),
}

impl From<sqlx::Error> for TopicsSaveError {
    fn from(error: sqlx::Error) -> Self {
        Self::Store(error.into())
    }
}

/// Les lignes enregistrées et leur version, sans les lire : l'écran montre même une liste que le code n'accepte plus.
pub async fn stored(conn: &mut PgConnection) -> Result<(Vec<String>, i64), BotStoreError> {
    Ok(sqlx::query_as("SELECT ai_topics, ai_topics_version FROM service_settings").fetch_one(conn).await?)
}

/// La liste en vigueur et sa version. Illisible, elle arrête le geste : jamais lue comme « rien n'est réservé ».
pub async fn load(conn: &mut PgConnection) -> Result<(Topics, i64), BotStoreError> {
    let (lines, version) = stored(conn).await?;
    Ok((Topics::parse(&lines.join("\n")).map_err(|_| BotStoreError::Corrupt)?, version))
}

/// Enregistre `new`, si la page montrait encore la version en vigueur (`seen`).
pub async fn save(
    conn: &mut PgConnection,
    cap: &CanChangeSettings,
    new: &Topics,
    seen: i64,
) -> Result<Saved, TopicsSaveError> {
    let mut tx = conn.begin().await?;
    sqlx::query("SELECT 1 FROM service_settings FOR UPDATE").execute(&mut *tx).await?;
    let (from, version) = stored(&mut tx).await?;
    if version != seen {
        return Err(TopicsSaveError::Stale);
    }
    let to = new.lines();
    if from == to {
        return Ok(Saved::Unchanged);
    }
    sqlx::query("UPDATE service_settings SET ai_topics_version = ai_topics_version + 1, ai_topics = $1")
        .bind(&to)
        .execute(&mut *tx)
        .await?;
    let missing = |list: &[String], other: &[String]| {
        i64::try_from(list.iter().filter(|line| !other.contains(line)).count()).unwrap_or(i64::MAX)
    };
    let setting = AuditCode::from_static("ai_topics").map_err(|_| BotStoreError::Corrupt)?;
    let details = vec![
        ("setting", AuditValue::Code(setting)),
        ("topics_added", AuditValue::Int(missing(&to, &from))),
        ("topics_removed", AuditValue::Int(missing(&from, &to))),
    ];
    record(&mut tx, AuditActor::Agent(cap.agent()), "settings.changed", details).await?;
    tx.commit().await?;
    Ok(Saved::Changed)
}
