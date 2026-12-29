//! Première mise en route (P2-T42a, `domain::first_setup`) : ce que les réglages montrent de chaque étape, les étapes passées et
//! la fermeture du guide. Ce ne sont pas des réglages de l'outil : pas de ligne au journal. Rôle `app_rw`.

use domain::authz::CanChangeSensitiveSettings;
use domain::first_setup::Step;
use domain::routing::Routing;
use sqlx::PgExecutor;

use crate::conversation::RepoError;

/// Ce que dit la base ; le formulaire allumé et les règles du serveur se lisent ailleurs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    pub passed: Vec<Step>,
    pub ended: bool,
    /// Un nom, des langues ou des protections du bot ont été enregistrés.
    pub named: bool,
    pub languages: bool,
    pub protections: bool,
    pub routing: Routing,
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
    protections: bool,
    routing_on: bool,
    mailbox: Option<String>,
    received: bool,
}

pub async fn read(db: impl PgExecutor<'_>) -> Result<Stored, RepoError> {
    let row: Row = sqlx::query_as(
        "SELECT setup_passed, setup_ended, tool_version > 0 AS named, languages_version > 0 AS languages,
                bot_version > 0 AS protections, routing_on,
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
        protections: row.protections,
        routing: if row.routing_on { Routing::On } else { Routing::Off },
        mailbox: row.mailbox,
        received: row.received,
    })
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
