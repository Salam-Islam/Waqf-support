//! Lignes « envoi » du journal (P2-T19e), lues par l'abonné de `capture`. Inclus par les essais des trois sortes d'email.

use std::collections::BTreeMap;

type Line = BTreeMap<String, String>;

/// Les lignes « envoi » (P2-T19e) parmi `lines`, la durée remplacée par `ms` si c'est un nombre entier.
pub fn sendings(lines: &[Line]) -> Vec<Line> {
    let sendings = lines.iter().filter(|line| line.get("message").is_some_and(|m| m == "envoi"));
    sendings
        .cloned()
        .map(|mut line| {
            if let Some(ms) = line.get_mut("duration_ms").filter(|ms| ms.parse::<u64>().is_ok()) {
                "ms".clone_into(ms);
            }
            line
        })
        .collect()
}

/// La ligne attendue d'une tentative d'envoi, et rien d'autre ; `code` : celui de l'échec.
pub fn sending_line(level: &str, kind: &str, outbox_id: &str, attempts: u32, code: Option<&str>) -> Line {
    let outcome = if code.is_some() { "failed" } else { "ok" };
    let mut line = Line::from(
        [
            ("level", level.to_owned()),
            ("message", "envoi".to_owned()),
            ("kind", format!("{kind:?}")),
            ("outbox_id", format!("{outbox_id:?}")),
            ("attempts", attempts.to_string()),
            ("outcome", format!("{outcome:?}")),
            ("duration_ms", "ms".to_owned()),
        ]
        .map(|(name, value)| (name.to_owned(), value)),
    );
    if let Some(code) = code {
        line.insert("code".to_owned(), format!("{code:?}"));
    }
    line
}
