//! Abonné de test minimal pour le journal : garde, pour chaque ligne écrite, son niveau, puis le nom et la valeur de
//! chacun de ses champs. Écrit à la main pour ne dépendre d'aucune bibliothèque en plus.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::DefaultGuard;
use tracing::{Event, Metadata, Subscriber};

pub type Line = BTreeMap<String, String>;

#[derive(Clone, Default)]
pub struct Capture(Arc<Mutex<Vec<Line>>>);

struct Fields<'a>(&'a mut Line);

impl Visit for Fields<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.0.insert(field.name().to_owned(), format!("{value:?}"));
    }
}

impl Subscriber for Capture {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn event(&self, event: &Event<'_>) {
        let mut line = Line::from([("level".to_owned(), event.metadata().level().to_string())]);
        event.record(&mut Fields(&mut line));
        // Comme le journal de production : chaque requête SQL finie est signalée au passage en cours.
        if event.metadata().target() == "sqlx::query" {
            store::tally::note_query(std::time::Duration::ZERO);
        }
        if let Ok(mut lines) = self.0.lock() {
            lines.push(line);
        }
    }
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

impl Capture {
    /// Installe l'abonné pour le fil courant, jusqu'à la fin de vie de la garde rendue.
    pub fn install() -> (Self, DefaultGuard) {
        let capture = Self::default();
        let guard = tracing::subscriber::set_default(capture.clone());
        (capture, guard)
    }

    /// Les lignes « passage » écrites depuis le dernier appel : chaque ligne est la liste de ses champs, dans l'ordre
    /// alphabétique. Les durées dépendent de la machine : un nombre entier de millisecondes y est remplacé par `ms`, et un
    /// nombre entier de requêtes SQL par `n` (leur compte exact a ses propres tests).
    pub fn passes(&self) -> Vec<Vec<(String, String)>> {
        let passes = self.messages("passage").into_iter();
        let whole = |name: &str, value: String| match value.parse::<u64>() {
            Ok(_) if name == "duration_ms" || name == "db_ms" => "ms".to_owned(),
            Ok(_) if name == "queries" => "n".to_owned(),
            _ => value,
        };
        passes
            .map(|line| {
                line.into_iter()
                    .map(|(name, value)| {
                        let value = whole(&name, value);
                        (name, value)
                    })
                    .collect()
            })
            .collect()
    }

    /// Toutes les lignes écrites depuis le dernier appel ; celles de message `message` sont rendues, les autres oubliées.
    pub fn messages(&self, message: &str) -> Vec<Line> {
        let Ok(mut lines) = self.0.lock() else { return Vec::new() };
        let taken = std::mem::take(&mut *lines);
        taken.into_iter().filter(|line| line.get("message").is_some_and(|m| m == message)).collect()
    }
}

/// La ligne attendue d'un passage, et rien d'autre : temps en base, durée, éléments traités, niveau, issue, requêtes
/// SQL, tâche.
pub fn pass_line(level: &str, outcome: &str, items: u64, task: &str) -> Vec<(String, String)> {
    [
        ("db_ms", "ms".to_owned()),
        ("duration_ms", "ms".to_owned()),
        ("items", items.to_string()),
        ("level", level.to_owned()),
    ]
    .into_iter()
    .chain([("message", "passage".to_owned()), ("outcome", format!("{outcome:?}"))])
    .chain([("queries", "n".to_owned()), ("task", format!("{task:?}"))])
    .map(|(name, value)| (name.to_owned(), value))
    .collect()
}
