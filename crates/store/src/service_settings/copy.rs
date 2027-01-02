//! Copier les réglages d'une installation à une autre (P2-T42b, SPEC F-ADMIN-6, `domain::settings_copy`) : lus d'un coup pour le
//! fichier, repris dans une seule transaction, par les mêmes écritures que leurs propres pages (journal, versions, politique).

use kb::settings_file::{self, FileError};
use sha2::{Digest, Sha256};

use super::team_hours::{team_hours, write_team_hours};
use super::{
    CanChangeSensitiveSettings, Live, Loaded, PgConnection, RepoError, SaveError, Saved, SettingsReauth, Timestamp,
    accent, image_room, languages, load, load_locked, organisation, owner_confirmed, session_rule, signatures,
    time_zone, tool_name, write_accent, write_bot_review, write_everyday, write_follow_ups, write_image_room,
    write_languages, write_lasting, write_organisation, write_pauses, write_reminders, write_routing,
    write_session_rule, write_signatures, write_time_zone, write_tool_name,
};
use domain::settings_copy::SettingsCopy;
use domain::time_zone::TimeZone;
use sqlx::{Connection, PgExecutor};

#[derive(Debug, thiserror::Error)]
pub enum CopyError {
    #[error(transparent)]
    File(#[from] FileError),
    #[error(transparent)]
    Save(#[from] SaveError),
}

impl From<sqlx::Error> for CopyError {
    fn from(error: sqlx::Error) -> Self {
        Self::Save(error.into())
    }
}

/// Les réglages en vigueur.
pub async fn current(conn: &mut PgConnection, live: &Live) -> Result<SettingsCopy, RepoError> {
    let loaded = load(&mut *conn, &live.server).await?;
    beside(conn, &loaded).await
}

/// `loaded`, et les réglages rangés à côté.
async fn beside(conn: &mut PgConnection, loaded: &Loaded) -> Result<SettingsCopy, RepoError> {
    let settings = loaded.settings;
    Ok(SettingsCopy {
        tool: tool_name(&mut *conn).await?.0,
        accent: accent(&mut *conn).await?.0,
        languages: languages(&mut *conn).await?.0,
        zone: time_zone(&mut *conn).await?.0,
        hours: team_hours(&mut *conn).await?.0.0,
        organisation: organisation(conn).await?.organisation,
        signatures: signatures(conn).await?.0,
        routing: crate::routing::state(conn).await?,
        follow_ups: crate::routing::follow_ups(conn).await?,
        everyday: settings.everyday(),
        reminders: settings.reminders,
        pauses: settings.pauses,
        bot_review: crate::bot_reviews::every(conn).await?,
        images: image_room(&mut *conn).await?.0,
        lasting: settings.lasting(),
        sessions: session_rule(conn).await?.0,
    })
}

/// Empreinte de ces réglages : la page la renvoie, pour refuser une reprise montrée à partir d'autres valeurs.
pub fn mark(copy: &SettingsCopy) -> Result<String, FileError> {
    Ok(data_encoding::HEXLOWER.encode(&Sha256::digest(settings_file::write(copy)?)))
}

/// La base connaît-elle ce fuseau ?
pub async fn zone_known(db: impl PgExecutor<'_>, zone: &TimeZone) -> Result<bool, RepoError> {
    let known = "SELECT EXISTS (SELECT 1 FROM pg_timezone_names WHERE name = $1)";
    Ok(sqlx::query_scalar(known).bind(zone.as_str()).fetch_one(db).await?)
}

/// Reprend les réglages de `file` (D20), si la page montrait encore ceux en vigueur (`seen`, voir `mark`). Tout ou rien ; ce qui
/// ne change pas n'est pas écrit. L'appelant relit ensuite `live`.
pub async fn apply(
    conn: &mut PgConnection,
    cap: &CanChangeSensitiveSettings,
    reauth: SettingsReauth<'_>,
    live: &Live,
    (file, seen): (&str, &str),
    now: Timestamp,
) -> Result<Saved, CopyError> {
    let mut tx = conn.begin().await?;
    owner_confirmed(&mut tx, cap, reauth, now).await?;
    let loaded = load_locked(&mut tx, &live.server).await.map_err(SaveError::from)?;
    let old = beside(&mut tx, &loaded).await.map_err(SaveError::from)?;
    if mark(&old)? != seen {
        return Err(SaveError::Stale.into());
    }
    let new = settings_file::read(file, &old)?;
    let agent = cap.agent();
    if new.tool != old.tool {
        write_tool_name(&mut tx, agent, &new.tool).await?;
    }
    if new.accent != old.accent {
        write_accent(&mut tx, agent, new.accent).await?;
    }
    if new.languages != old.languages {
        write_languages(&mut tx, agent, &new.languages).await?;
    }
    if new.zone != old.zone {
        write_time_zone(&mut tx, agent, &new.zone).await?;
    }
    if new.hours != old.hours {
        write_team_hours(&mut tx, agent, &new.hours).await?;
    }
    if new.organisation != old.organisation {
        write_organisation(&mut tx, agent, new.organisation.as_ref(), now).await?;
    }
    if new.signatures != old.signatures {
        write_signatures(&mut tx, agent, (&old.signatures, &new.signatures)).await?;
    }
    write_routing(&mut tx, agent, new.routing).await?;
    write_follow_ups(&mut tx, agent, new.follow_ups).await?;
    if new.everyday != old.everyday {
        let first = loaded.versions.0 == 0;
        write_everyday(&mut tx, agent, first, (old.everyday.values(), new.everyday.values())).await?;
    }
    if new.reminders != old.reminders {
        write_reminders(&mut tx, agent, (old.reminders.values(), new.reminders.values())).await?;
    }
    if new.pauses != old.pauses {
        write_pauses(&mut tx, agent, (old.pauses.values(), new.pauses.values())).await?;
    }
    if new.bot_review != old.bot_review {
        write_bot_review(&mut tx, agent, (old.bot_review, new.bot_review)).await?;
    }
    if new.images != old.images {
        write_image_room(&mut tx, agent, (old.images, new.images)).await?;
    }
    if new.lasting != old.lasting {
        let first = loaded.versions.1 == 0;
        write_lasting(&mut tx, agent, first, (old.lasting.values(), new.lasting.values()), now).await?;
    }
    if new.sessions != old.sessions {
        write_session_rule(&mut tx, agent, (old.sessions, new.sessions), now).await?;
    }
    tx.commit().await?;
    Ok(if new == old { Saved::Unchanged } else { Saved::Changed })
}
