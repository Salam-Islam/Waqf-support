//! Première mise en route (P2-T42a, `domain::first_setup`) : ce que les réglages montrent de chaque étape, les étapes passées et
//! la fermeture du guide. Ce ne sont pas des réglages de l'outil : pas de ligne au journal. Rôle `app_rw`.

use domain::authz::CanChangeSensitiveSettings;
use domain::first_setup::Step;
use sqlx::{PgConnection, PgExecutor};

use crate::conversation::RepoError;

/// Ce que dit la base ; le formulaire allumé se lit ailleurs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    pub passed: Vec<Step>,
    pub ended: bool,
    /// Un nom, des langues ont été enregistrés ; un profil a été appliqué.
    pub named: bool,
    pub languages: bool,
    pub profile: bool,
    /// La première boîte en service, dans l'ordre alphabétique.
    pub mailbox: Option<String>,
    /// Une boîte en service a déjà apporté une demande.
    pub received: bool,
}

#[derive(sqlx::FromRow)]
struct Row {
    setup_passed: Vec<String>,
    setup_ended: bool,
    named: bool,
    languages: bool,
    profile: bool,
    mailbox: Option<String>,
    received: bool,
}

pub async fn read(db: impl PgExecutor<'_>) -> Result<Stored, RepoError> {
    let row: Row = sqlx::query_as(
        "SELECT setup_passed, setup_ended, tool_version > 0 AS named, languages_version > 0 AS languages,
                setup_profile AS profile,
                (SELECT address::text FROM mailboxes WHERE enabled ORDER BY address LIMIT 1) AS mailbox,
                EXISTS (SELECT 1 FROM conversations c JOIN mailboxes b ON b.id = c.mailbox_id
                        WHERE b.enabled AND c.channel = 'email') AS received
         FROM service_settings",
    )
    .fetch_one(db)
    .await?;
    Ok(Stored {
        // Une étape qu'une version plus récente a ajoutée ne compte pas ici.
        passed: row.setup_passed.iter().filter_map(|step| Step::parse(step)).collect(),
        ended: row.setup_ended,
        named: row.named,
        languages: row.languages,
        profile: row.profile,
        mailbox: row.mailbox,
        received: row.received,
    })
}

/// Guide fermé : la navigation n'a rien d'autre à lire.
pub async fn is_ended(db: impl PgExecutor<'_>) -> Result<bool, RepoError> {
    Ok(sqlx::query_scalar("SELECT setup_ended FROM service_settings").fetch_one(db).await?)
}

/// Un profil a déjà été appliqué.
pub async fn profile_applied(db: impl PgExecutor<'_>) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT setup_profile FROM service_settings").fetch_one(db).await
}

/// Un profil vient d'être appliqué, même s'il n'avait rien à changer.
pub(crate) async fn profile_chosen(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE service_settings SET setup_profile = true WHERE NOT setup_profile").execute(conn).await?;
    Ok(())
}

/// Un geste du guide ; le refaire ne change rien.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gesture {
    Pass(Step),
    /// Rouvre aussi le guide.
    Resume(Step),
    End,
}

pub async fn apply(db: impl PgExecutor<'_>, _: &CanChangeSensitiveSettings, gesture: Gesture) -> Result<(), RepoError> {
    let query = match gesture {
        Gesture::Pass(step) => {
            sqlx::query("UPDATE service_settings SET setup_passed = array_append(array_remove(setup_passed, $1), $1)")
                .bind(step.as_str())
        }
        Gesture::Resume(step) => sqlx::query(
            "UPDATE service_settings SET setup_passed = array_remove(setup_passed, $1), setup_ended = false",
        )
        .bind(step.as_str()),
        Gesture::End => sqlx::query("UPDATE service_settings SET setup_ended = true"),
    };
    query.execute(db).await?;
    Ok(())
}
