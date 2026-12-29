//! Fichier des réponses types reprises d'un ancien outil (P4-T3c, MIGRATION §2), écrit hors de ce dépôt. Même méthode que
//! les articles (`help_import`) : l'enveloppe en bloc, puis chaque réponse à part. Une réponse entre entière ou pas du
//! tout : une seule langue refusée la refuse. Aucune erreur ne répète une valeur du fichier, sauf un identifiant.

use domain::import_key::ImportKey;
use domain::response::{AllowedLinks, ResponseScope, ResponseText, ResponseTitle, TextKind, Translation};
use domain::{Locale, limits};
use serde::Deserialize;
use serde_json::Value;

use crate::help_import::{FORMAT, Fault, FileError, Refused, each, language};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedReply {
    pub key: ImportKey,
    pub scope: ResponseScope,
    /// La langue d'origine d'abord. Jamais vide ; chaque langue une fois.
    pub texts: Vec<SavedText>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedText {
    pub locale: Locale,
    pub title: ResponseTitle,
    pub translation: Translation,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    format: u32,
    responses: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawReply {
    id: String,
    scope: String,
    origin: String,
    texts: Vec<RawText>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawText {
    lang: String,
    title: String,
    body: String,
    email: Option<String>,
}

/// `allowed` : les sites autorisés du serveur, comme pour un texte écrit dans l'outil.
pub fn read(json: &[u8], allowed: &AllowedLinks) -> Result<Vec<Result<SavedReply, Refused>>, FileError> {
    if json.len() > limits::RESPONSE_IMPORT_MAX_BYTES {
        return Err(FileError::TooLarge);
    }
    let raw: RawFile =
        serde_json::from_slice(json).map_err(|e| FileError::Json { line: e.line(), column: e.column() })?;
    if raw.format != FORMAT {
        return Err(FileError::Format);
    }
    if raw.responses.len() > limits::RESPONSE_LIST_MAX {
        return Err(FileError::TooMany);
    }
    Ok(each(raw.responses, "id", |value| reply(value, allowed), |r| r.key.as_str().to_owned()))
}

fn reply(value: Value, allowed: &AllowedLinks) -> Result<SavedReply, Fault> {
    let raw: RawReply = serde_json::from_value(value).map_err(|_| Fault::Shape)?;
    let key = ImportKey::parse(&raw.id).map_err(|_| Fault::Key)?;
    let scope = ResponseScope::parse(&raw.scope).map_err(|_| Fault::Shape)?;
    let mut seen = Vec::new();
    let one = |t: &RawText| text(t, language(&t.lang, &mut seen)?, allowed);
    let mut texts: Vec<SavedText> = raw.texts.iter().map(one).collect::<Result<_, _>>()?;
    let origin = Locale::parse(&raw.origin).map_err(|_| Fault::Language)?;
    let origin = texts.iter().position(|t| t.locale == origin).ok_or(Fault::Origin)?;
    texts.get_mut(..=origin).unwrap_or_default().rotate_right(1);
    Ok(SavedReply { key, scope, texts })
}

fn text(raw: &RawText, locale: Locale, allowed: &AllowedLinks) -> Result<SavedText, Fault> {
    let refused = |why| Fault::Response(locale, why);
    let written = |text: &str, kind| ResponseText::parse_input(text, kind, allowed).map_err(refused);
    let common = written(&raw.body, TextKind::Common)?;
    let email = raw.email.as_deref().map(|email| written(email, TextKind::Email)).transpose()?;
    Ok(SavedText {
        locale,
        title: ResponseTitle::parse(&raw.title).map_err(refused)?,
        translation: Translation::new(common, email).map_err(refused)?,
    })
}
