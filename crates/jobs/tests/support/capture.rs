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

    /// Toutes les lignes écrites depuis le dernier appel, tous niveaux et toutes bibliothèques.
    pub fn all(&self) -> Vec<Line> {
        self.0.lock().map(|mut lines| std::mem::take(&mut *lines)).unwrap_or_default()
    }

    /// Lignes écrites depuis le dernier appel ; celles de message `message` sont rendues, les autres oubliées.
    pub fn messages(&self, message: &str) -> Vec<Line> {
        self.all().into_iter().filter(|line| line.get("message").is_some_and(|m| m == message)).collect()
    }
}
