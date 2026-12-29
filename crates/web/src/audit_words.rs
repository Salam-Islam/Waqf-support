//! Détails du journal d'audit en mots (P2-T24) : la clé, la valeur et la cible prennent la phrase de la langue lue
//! (`audit-k-…`, `audit-v-…`, `audit-t-…`). Ce qui n'a pas de phrase est montré tel quel, jamais caché.

use domain::inbox::{neutralize_bidi, utc_date};
use domain::{Locale, Timestamp, rights::Extra};
use serde_json::Value;

use crate::i18n;
use crate::response_list::language_name;

/// Caractères gardés d'une empreinte de contenu (64 en hexadécimal, les premiers) ou d'un identifiant sans nom connu
/// (les derniers : le début d'un UUID v7 n'est que l'heure, le même pour deux fiches créées à la même minute).
const SHORT: usize = 8;

/// Un détail ou une cible : en mots, ou le code tel qu'il est écrit (à afficher de gauche à droite).
pub(crate) struct Words {
    pub text: String,
    pub raw: bool,
}

/// La phrase `prefixe-code`, si elle existe.
fn known(tr: &i18n::Tr<'_>, prefix: &str, code: &str) -> Option<String> {
    let key = format!("{prefix}-{code}");
    Some(tr.msg(&key)).filter(|text| *text != key)
}

fn tail(id: &str) -> &str {
    id.get(id.len().saturating_sub(SHORT)..).unwrap_or(id)
}

/// Un identifiant : le nom du compte s'il est connu, sinon une courte référence.
fn reference(tr: &i18n::Tr<'_>, id: &str, names: &[(String, String)]) -> String {
    let name = names.iter().find(|(known, _)| known == id).map(|(_, name)| neutralize_bidi(name));
    name.unwrap_or_else(|| tr.with("audit-ref", tail(id)))
}

fn is_id(text: &str) -> bool {
    text.len() == 36 && uuid::Uuid::try_parse(text).is_ok()
}

fn day(tr: &i18n::Tr<'_>, unix_micros: i64) -> Option<String> {
    let (year, month, day) = utc_date(Timestamp::from_unix_micros(unix_micros).ok()?.as_unix_micros());
    Some(tr.day(&format!("{year:04}-{month:02}-{day:02}")))
}

fn value(tr: &i18n::Tr<'_>, key: &str, value: &Value, names: &[(String, String)]) -> Words {
    let word = |text| Words { text, raw: false };
    let raw = |text: &str| Words { text: neutralize_bidi(text), raw: true };
    match value {
        Value::Bool(true) => word(tr.msg("audit-yes")),
        Value::Bool(false) => word(tr.msg("audit-no")),
        // « Équipe renommée » est écrit 0 ou 1.
        Value::Number(n) if key == "renamed" => {
            word(tr.msg(if n.as_i64() == Some(0) { "audit-no" } else { "audit-yes" }))
        }
        // La fin d'un droit donné (microsecondes) et celle d'une période de chiffres (secondes, borne exclue : le
        // dernier jour compté est la veille) sont des dates.
        Value::Number(n) => {
            let micros = match n.as_i64() {
                Some(at) if Extra::parse(key).is_some() => Some(at),
                Some(at) if key == "end" => at.checked_mul(1_000_000).and_then(|end| end.checked_sub(1)),
                _ => None,
            };
            micros.and_then(|at| day(tr, at)).map_or_else(|| word(n.to_string()), word)
        }
        Value::String(text) if is_id(text) => word(reference(tr, text, names)),
        Value::String(text) if text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()) => {
            raw(&format!("{}…", text.get(..SHORT).unwrap_or(text)))
        }
        Value::String(text) if matches!(key, "lang" | "language") => {
            Locale::parse(text).map_or_else(|_| raw(text), |lang| word(language_name(tr, lang.as_str())))
        }
        Value::String(text) => known(tr, "audit-v", text).map_or_else(|| raw(text), word),
        other => raw(&other.to_string()),
    }
}

/// Un détail : son nom et sa valeur.
pub(crate) fn detail(
    tr: &i18n::Tr<'_>,
    action: &str,
    key: &str,
    found: &Value,
    names: &[(String, String)],
) -> (Words, Words) {
    let name = match key {
        // Les parts d'une règle (`to_a`, `to_b`…) : un destinataire chacune.
        _ if key.starts_with("to_") => "share",
        // Le même code compte des fiches à l'effacement, des langues au changement d'original.
        "kept" if action == "response.origin_changed" => "kept_languages",
        _ => key,
    };
    let label = known(tr, "audit-k", name)
        .map_or_else(|| Words { text: neutralize_bidi(key), raw: true }, |text| Words { text, raw: false });
    (label, value(tr, key, found, names))
}

/// La cible (`genre:identifiant`) : son genre en mots et sa référence. Une cible illisible reste telle quelle.
pub(crate) fn target(tr: &i18n::Tr<'_>, target: &str) -> Words {
    let words = target
        .split_once(':')
        .filter(|(_, id)| is_id(id))
        .and_then(|(kind, id)| Some(format!("{} ({})", known(tr, "audit-t", kind)?, tr.with("audit-ref", tail(id)))));
    match words {
        Some(text) => Words { text, raw: false },
        None => Words { text: neutralize_bidi(target), raw: true },
    }
}
