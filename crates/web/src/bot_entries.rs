//! La ligne d'une entrée dans l'écran « Listes » (P5-T16c1, BOT §17).

use store::bot_entries::Entry;

use crate::bot_lists::status_key;
use crate::conversation_page::{Given, given};
use crate::i18n;
use crate::inbox::iso_minute;
use crate::response_list::language_name;

/// Une entrée prête pour l'affichage.
pub(crate) struct Row {
    pub(crate) id: String,
    /// Nom de la liste, si la page en mêle plusieurs.
    pub(crate) list_name: Option<String>,
    pub(crate) language: String,
    pub(crate) at: String,
    pub(crate) datetime: Option<String>,
    pub(crate) status: &'static str,
    pub(crate) note: Option<String>,
    /// C'est un doublon rangé sous une autre entrée.
    pub(crate) grouped: bool,
    pub(crate) duplicates: i64,
    pub(crate) answers: Vec<Given>,
}

pub(crate) fn row(tr: &i18n::Tr<'_>, entry: Entry, mixed: bool) -> Row {
    Row {
        id: entry.seen.id.as_uuid().to_string(),
        list_name: mixed.then(|| entry.list_name.as_str().to_owned()),
        language: language_name(tr, entry.locale.as_str()),
        datetime: iso_minute(&entry.at),
        at: entry.at,
        status: status_key(entry.status),
        note: entry.note,
        grouped: entry.under.is_some(),
        duplicates: entry.duplicates,
        answers: entry.answers.iter().map(|answer| given(tr, answer)).collect(),
    }
}
