//! Liens permis dans les réponses et le bot (P2-T37c, SECURITY §4bis) : relus en base à chaque contrôle, changés par un
//! propriétaire avec sa clé d'accès, jamais depuis un compte bloqué. Un changement vaut tout de suite, laisse une ligne au
//! journal et prévient par email chaque administrateur et propriétaire.

use domain::Timestamp;
use domain::audit::{AuditActor, AuditCode, AuditValue};
use domain::authz::CanChangeSensitiveSettings;
use domain::response::{AllowedLinks, LinkParts};
use sqlx::{Connection, PgConnection};

use crate::bot::BotStoreError;
use crate::bot_key;
use crate::bot_live::{alert, record};
use crate::bot_rules::{RulesError, owner_confirmed};
use crate::service_settings::{Saved, SettingsReauth};

/// La liste en vigueur et sa version ; 0 : jamais enregistrée, celle du serveur (`server`).
pub async fn stored(conn: &mut PgConnection, server: &AllowedLinks) -> Result<(AllowedLinks, i64), BotStoreError> {
    let (entries, version): (Option<Vec<String>>, i64) =
        sqlx::query_as("SELECT allowed_links, links_version FROM service_settings").fetch_one(conn).await?;
    let Some(entries) = entries else { return Ok((server.clone(), version)) };
    let entries: Vec<&str> = entries.iter().map(String::as_str).collect();
    // Une liste illisible arrête le geste : jamais lue comme « tout est permis ».
    Ok((AllowedLinks::parse(&entries).map_err(|_| BotStoreError::Corrupt)?, version))
}

/// La liste qui vaut à cet instant.
pub async fn in_force(conn: &mut PgConnection, server: &AllowedLinks) -> Result<AllowedLinks, BotStoreError> {
    Ok(stored(conn, server).await?.0)
}

/// Réponses types en service dont la dernière révision d'une langue porte un lien que `links` ne permet pas.
pub async fn responses_outside(conn: &mut PgConnection, links: &AllowedLinks) -> Result<usize, BotStoreError> {
    let cited: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT DISTINCT v.response_id::text, l->>'host', l->>'path'
         FROM (SELECT DISTINCT ON (r.id, v.lang) r.id AS response_id, v.body_links, v.email_links
               FROM responses r JOIN response_revisions v ON v.response_id = r.id
               WHERE r.archived_at IS NULL ORDER BY r.id, v.lang, v.revision DESC) v,
              LATERAL jsonb_array_elements(coalesce(v.body_links, '[]') || coalesce(v.email_links, '[]')) AS l
         ORDER BY 1",
    )
    .fetch_all(conn)
    .await?;
    let outside = |(_, host, path): &(String, String, String)| {
        !LinkParts::parse(&format!("https://{host}{path}")).is_ok_and(|link| links.admits(&link))
    };
    let mut found: Vec<String> = cited.into_iter().filter(outside).map(|(id, ..)| id).collect();
    found.dedup();
    Ok(found.len())
}

/// Enregistre `new` (D20), si la page montrait encore la version en vigueur (`seen`). La même liste n'écrit rien, sauf la
/// première fois : elle cesse alors de suivre la configuration du serveur.
pub async fn save(
    conn: &mut PgConnection,
    cap: &CanChangeSensitiveSettings,
    reauth: SettingsReauth<'_>,
    (server, new): (&AllowedLinks, &AllowedLinks),
    seen: i64,
    now: Timestamp,
) -> Result<Saved, RulesError> {
    let mut tx = conn.begin().await?;
    owner_confirmed(&mut tx, cap, reauth, now).await?;
    if bot_key::locked_until(&mut tx, cap.agent(), now).await?.is_some() {
        return Err(RulesError::Locked);
    }
    sqlx::query("SELECT 1 FROM service_settings FOR UPDATE").execute(&mut *tx).await?;
    let (old, version) = stored(&mut tx, server).await?;
    if version != seen {
        return Err(RulesError::Stale);
    }
    let (from, to) = (old.entries(), new.entries());
    if version > 0 && from == to {
        // Le geste a été confirmé : sa ré-authentification est consommée quand même.
        tx.commit().await?;
        return Ok(Saved::Unchanged);
    }
    sqlx::query("UPDATE service_settings SET links_version = links_version + 1, allowed_links = $1")
        .bind(&to)
        .execute(&mut *tx)
        .await?;
    let missing = |list: &[String], other: &[String]| {
        i64::try_from(list.iter().filter(|entry| !other.contains(entry)).count()).unwrap_or(i64::MAX)
    };
    let details = vec![
        ("setting", AuditValue::Code(AuditCode::from_static("allowed_links")?)),
        ("links_added", AuditValue::Int(missing(&to, &from))),
        ("links_removed", AuditValue::Int(missing(&from, &to))),
    ];
    let event = record(&mut tx, AuditActor::Agent(cap.agent()), "settings.changed", details).await?;
    alert(&mut tx, "allowed_links_changed", event).await?;
    tx.commit().await?;
    Ok(Saved::Changed)
}
