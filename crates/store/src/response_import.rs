//! Reprise des réponses types d'un ancien outil (P4-T3c, MIGRATION §2), par la commande du serveur `app responses-import`.
//! Le fichier est préparé hors de ce dépôt (`kb::response_import`).
//!
//! Tout arrive « à relire » : ni les agents ni le bot ne s'en servent avant qu'une personne la mette en service. Chaque
//! réponse est une transaction à elle. Une réponse déjà reprise n'est jamais réécrite : relancer ne reprend que ce qui manque.

use std::collections::HashSet;
use std::fmt;

use domain::authz::CanImportContent;
use domain::rights::Right;
use domain::{Timestamp, limits};
use kb::help_import::{Fault, Refused};
use kb::response_import::SavedReply;
use sqlx::{Connection, PgConnection};

use crate::articles::{ArticlesError, still_allowed};
use crate::responses::{self, Editor, ResponsesError};

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error(transparent)]
    File(#[from] Fault),
    #[error("la bibliothèque est pleine")]
    Full,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub imported: usize,
    pub already_there: usize,
    /// Ce dont il s'agit, par sa place ou son identifiant, et pourquoi.
    pub refused: Vec<(String, Refusal)>,
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (about, why) in &self.refused {
            writeln!(f, "refusé : réponse {about} : {why}")?;
        }
        write!(f, "{} repris, {} déjà là, {} refusé(s)", self.imported, self.already_there, self.refused.len())
    }
}

impl From<ArticlesError> for ResponsesError {
    fn from(error: ArticlesError) -> Self {
        match error {
            ArticlesError::Denied => Self::Denied,
            ArticlesError::Busy => Self::Busy,
            ArticlesError::Database { code } => Self::Database { code },
            _ => Self::Corrupt,
        }
    }
}

/// Reprend ce qui manque, au nom d'un compte actif qui a D5, relu sous verrou. Une erreur arrête tout : ce qui était déjà
/// repris le reste, et le rapport le dit quand même.
pub async fn import(
    conn: &mut PgConnection,
    cap: &CanImportContent,
    file: &[Result<SavedReply, Refused>],
    now: Timestamp,
) -> (Report, Result<(), ResponsesError>) {
    let mut report = Report::default();
    let done = run(conn, cap, file, now, &mut report).await;
    (report, done)
}

async fn run(
    conn: &mut PgConnection,
    cap: &CanImportContent,
    file: &[Result<SavedReply, Refused>],
    now: Timestamp,
    report: &mut Report,
) -> Result<(), ResponsesError> {
    let mut tx = conn.begin().await?;
    still_allowed(&mut tx, cap.agent(), Right::SharedMacros, now).await?;
    let known: HashSet<String> = sqlx::query_scalar("SELECT import_key FROM responses WHERE import_key IS NOT NULL")
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .collect();
    // Au-delà, l'écran ne montrerait pas toutes les réponses : une réponse à relire s'y perdrait.
    let mut stored: i64 = sqlx::query_scalar("SELECT count(*) FROM responses").fetch_one(&mut *tx).await?;
    tx.rollback().await?;
    let editor = cap.edit_shared_responses();
    for reply in file {
        let reply = match reply {
            Ok(reply) => reply,
            Err(refused) => {
                let key = refused.key.as_ref().map(|key| format!(" ({})", key.as_str())).unwrap_or_default();
                report.refused.push((format!("n° {}{key}", refused.place), refused.fault.into()));
                continue;
            }
        };
        if known.contains(reply.key.as_str()) {
            report.already_there += 1;
        } else if usize::try_from(stored).map_or(true, |stored| stored >= limits::RESPONSE_LIST_MAX) {
            report.refused.push((reply.key.as_str().to_owned(), Refusal::Full));
        } else {
            let mut tx = conn.begin().await?;
            still_allowed(&mut tx, cap.agent(), Right::SharedMacros, now).await?;
            responses::create_to_review(&mut tx, Editor::Kb(&editor), reply, now).await?;
            tx.commit().await?;
            stored += 1;
            report.imported += 1;
        }
    }
    Ok(())
}
