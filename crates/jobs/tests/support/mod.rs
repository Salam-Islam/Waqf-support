//! Outils partagés des essais : lignes « passage » du journal, lues par l'abonné de `capture`.

pub mod capture;

pub use capture::Capture;

impl Capture {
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
