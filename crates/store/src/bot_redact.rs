//! Caviarder une version (P5-T3d, BOT §6.7) : un administrateur (D22), avec sa clé d'accès signée pour cette version,
//! efface pour de bon le texte et la note d'une version qui n'est plus désignée. Numéro, auteur, dates et empreintes
//! restent, avec une ligne d'audit ; ses images redeviennent effaçables ; la version ne se remet plus en ligne et ne s'exporte plus. Le déclencheur de la
//! migration 0140 refuse toute autre modification. Le même texte peut rester ailleurs : dans une autre version (copie
//! d'un retour arrière), les changements en attente et leurs gestes, la bibliothèque, les sauvegardes.

use domain::Timestamp;
use domain::audit::{AuditActor, AuditValue};
use domain::authz::CanAdministerBot;
use domain::rights::Right;
use sqlx::{Connection, PgConnection};

use crate::bot::{BotStoreError, Live};
use crate::bot_key::{self, BotKey};
use crate::bot_live::{locked, record};
use crate::sessions::ReauthPurpose;

/// Efface les textes de `version`. Déjà caviardée : rien ne se passe, sans clé (double clic). `StillLive` pour la version
/// désignée, même bot arrêté. Un retour arrière en cours sur cette version est rejoué : la ligne d'audit écrite ici
/// allonge la chaîne qu'il a lue.
pub async fn redact(
    conn: &mut PgConnection,
    admin: &CanAdministerBot,
    key: BotKey<'_>,
    version: u64,
    now: Timestamp,
) -> Result<(), BotStoreError> {
    let number = i64::try_from(version).map_err(|_| BotStoreError::NoVersion)?;
    let mut tx = conn.begin().await?;
    // Le pointeur sert de verrou : la version ne redevient pas désignée pendant le geste.
    let live = locked(&mut tx).await?;
    let row: Option<(Vec<u8>, bool)> =
        sqlx::query_as("SELECT content_digest, redacted_at IS NOT NULL FROM bot_versions WHERE number = $1")
            .bind(number)
            .fetch_optional(&mut *tx)
            .await?;
    let (content, gone) = row.ok_or(BotStoreError::NoVersion)?;
    if gone {
        return Ok(());
    }
    if matches!(live, Live::Running { version: v } | Live::Stopped { version: Some(v) } if v == version) {
        return Err(BotStoreError::StillLive);
    }
    let signed = (Right::AdministerBot, ReauthPurpose::BotRedact(version));
    bot_key::require(&mut tx, admin.agent(), key, signed, now).await?;
    sqlx::query(
        "UPDATE bot_versions SET texts = '', plan = '', note = '',
                redacted_at = to_timestamp(0) + ($2 / 1000000) * interval '1 second' + ($2 % 1000000) * interval '1 microsecond'
         WHERE number = $1",
    )
    .bind(number)
    .bind(now.as_unix_micros())
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM bot_version_images WHERE version = $1").bind(number).execute(&mut *tx).await?;
    let content = <[u8; 32]>::try_from(content).map_err(|_| BotStoreError::Corrupt)?;
    let details = vec![("version", AuditValue::Int(number)), ("content", AuditValue::Digest(content))];
    record(&mut tx, AuditActor::Agent(admin.agent()), "bot.version.redacted", details).await?;
    tx.commit().await?;
    Ok(())
}
