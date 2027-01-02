//! Fichier des réglages (P2-T42b, SPEC F-ADMIN-6) : `SettingsCopy` en JSON, pour copier une installation. Lu en bloc ou refusé en
//! bloc : taille bornée, clé inconnue ou en double, valeur hors des règles du domaine. Un réglage absent du fichier garde sa
//! valeur en vigueur. Une erreur nomme au plus un réglage de l'outil, jamais une valeur ni une clé du fichier.

use std::fmt;
use std::marker::PhantomData;

use domain::accent::Accent;
use domain::bot::review::ReviewEvery;
use domain::languages::Languages;
use domain::limits;
use domain::organisation::{Organisation, Typed};
use domain::pause::Pauses;
use domain::routing::{FollowUps, Routing};
use domain::service_settings::{Everyday, Field, ImageRoom, Lasting, Reminders, SessionRule, SettingError};
use domain::settings_copy::SettingsCopy;
use domain::signature::Signatures;
use domain::team_hours::TeamHours;
use domain::time_zone::TimeZone;
use domain::tool_name::ToolName;
use serde::de::{MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Ce qui distingue ce fichier des autres fichiers JSON de l'outil.
const KIND: &str = "waqf-settings";
const FORMAT: u32 = 1;
const DAYS: [&str; 7] = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];
const SIGNATURES: [(&str, &str); 3] = [("fr", "signature_fr"), ("ar", "signature_ar"), ("en", "signature_en")];

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FileError {
    #[error("fichier trop gros")]
    TooLarge,
    /// JSON mal formé, autre sorte de fichier, clé inconnue ou en double, mauvais type.
    #[error("fichier de réglages illisible (ligne {line}, colonne {column})")]
    Unreadable { line: usize, column: usize },
    #[error("autre sorte de fichier")]
    OtherKind,
    #[error("format plus récent que cette version")]
    Newer,
    /// Le réglage nommé n'a pas une valeur permise.
    #[error("réglage {0} refusé")]
    Refused(&'static str),
}

impl From<serde_json::Error> for FileError {
    fn from(error: serde_json::Error) -> Self {
        Self::Unreadable { line: error.line(), column: error.column() }
    }
}

impl From<SettingError> for FileError {
    fn from(error: SettingError) -> Self {
        match error {
            SettingError::OutOfRange(name) | SettingError::FirstAfterResolution(name) => Self::Refused(name),
            SettingError::Refused => Self::Refused("settings"),
        }
    }
}

/// Un objet JSON gardé dans l'ordre, doublons compris : une table ordinaire garderait le dernier sans rien dire.
struct Pairs<V>(Vec<(String, V)>);

impl<V: Serialize> Serialize for Pairs<V> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

struct PairsVisitor<V>(PhantomData<V>);

impl<'de, V: Deserialize<'de>> Visitor<'de> for PairsVisitor<V> {
    type Value = Pairs<V>;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("un objet de réglages")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Pairs<V>, A::Error> {
        let mut pairs = Vec::new();
        while let Some(entry) = map.next_entry()? {
            pairs.push(entry);
        }
        Ok(Pairs(pairs))
    }
}

impl<'de, V: Deserialize<'de>> Deserialize<'de> for Pairs<V> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(PairsVisitor(PhantomData))
    }
}

/// Lue d'abord : un format plus récent peut avoir d'autres clés.
#[derive(Deserialize)]
struct Head {
    kind: String,
    format: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    kind: String,
    format: u32,
    tool_name: Option<String>,
    accent: Option<String>,
    languages: Option<LanguagesFile>,
    time_zone: Option<String>,
    team_hours: Option<Pairs<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    organisation: Option<OrganisationFile>,
    signatures: Option<Pairs<String>>,
    routing: Option<String>,
    follow_ups: Option<String>,
    everyday: Option<Pairs<i64>>,
    reminders: Option<Pairs<i64>>,
    pauses: Option<Pairs<i64>>,
    bot_review_days: Option<i64>,
    images: Option<Pairs<i64>>,
    lasting: Option<Pairs<i64>>,
    sessions: Option<Pairs<i64>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LanguagesFile {
    offered: Vec<String>,
    default: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OrganisationFile {
    name: String,
    address: String,
    contact: String,
    host: String,
    mail_host: String,
    backup_days: i64,
    outside_eu: bool,
}

fn numbers(fields: &'static [Field], values: &[u32]) -> Option<Pairs<i64>> {
    Some(Pairs(fields.iter().map(|field| field.name.to_owned()).zip(values.iter().copied().map(i64::from)).collect()))
}

/// Les valeurs en vigueur, remplacées par celles du fichier. Une clé inconnue ou en double refuse le groupe (`name`).
fn merged<T, const N: usize>(
    (name, keys): (&'static str, [&'static str; N]),
    mut values: [T; N],
    file: Option<Pairs<T>>,
) -> Result<[T; N], FileError> {
    let mut seen = [false; N];
    for (key, value) in file.map(|pairs| pairs.0).unwrap_or_default() {
        let slot = keys.iter().zip(values.iter_mut().zip(&mut seen)).find(|(known, _)| **known == key);
        match slot {
            Some((_, (held, seen))) if !*seen => (*held, *seen) = (value, true),
            _ => return Err(FileError::Refused(name)),
        }
    }
    Ok(values)
}

fn names<const N: usize>(fields: &'static [Field; N]) -> [&'static str; N] {
    fields.each_ref().map(|field| field.name)
}

/// Un nombre du fichier. Négatif ou démesuré, il devient le plus grand, hors de toutes les bornes : le domaine le refuse et le
/// refus nomme le réglage.
fn count(number: i64) -> u32 {
    u32::try_from(number).unwrap_or(u32::MAX)
}

/// `merged` pour un groupe de nombres.
fn counts<const N: usize>(
    name: &'static str,
    fields: &'static [Field; N],
    values: [u32; N],
    file: Option<Pairs<i64>>,
) -> Result<[u32; N], FileError> {
    let file = file.map(|pairs| Pairs(pairs.0.into_iter().map(|(key, number)| (key, count(number))).collect()));
    merged((name, names(fields)), values, file)
}

/// Le fichier de ces réglages.
pub fn write(copy: &SettingsCopy) -> Result<String, FileError> {
    let organisation = copy.organisation.as_ref().map(|organisation| {
        let backup_days = organisation.backup_days().into();
        let Typed { name, address, contact, host, mail_host, outside_eu, .. } = organisation.typed();
        OrganisationFile { name, address, contact, host, mail_host, backup_days, outside_eu }
    });
    let signatures = SIGNATURES.into_iter().zip(copy.signatures.texts());
    let file = File {
        kind: KIND.to_owned(),
        format: FORMAT,
        tool_name: Some(copy.tool.chosen().unwrap_or_default().to_owned()),
        accent: Some(copy.accent.map(Accent::hex).unwrap_or_default()),
        languages: Some(LanguagesFile {
            offered: copy.languages.codes().into_iter().map(str::to_owned).collect(),
            default: copy.languages.default_code().to_owned(),
        }),
        time_zone: Some(copy.zone.as_str().to_owned()),
        team_hours: Some(Pairs(DAYS.map(str::to_owned).into_iter().zip(copy.hours.texts()).collect())),
        organisation,
        signatures: Some(Pairs(
            signatures.map(|((lang, _), text)| (lang.to_owned(), text.unwrap_or_default().to_owned())).collect(),
        )),
        routing: Some(copy.routing.as_str().to_owned()),
        follow_ups: Some(copy.follow_ups.as_str().to_owned()),
        everyday: numbers(&Everyday::FIELDS, &copy.everyday.values()),
        reminders: numbers(&Reminders::FIELDS, &copy.reminders.values()),
        pauses: numbers(&Pauses::FIELDS, &copy.pauses.values()),
        bot_review_days: Some(copy.bot_review.days().into()),
        images: numbers(&ImageRoom::FIELDS, &copy.images.values()),
        lasting: numbers(&Lasting::FIELDS, &copy.lasting.values()),
        sessions: numbers(&SessionRule::FIELDS, &copy.sessions.values()),
    };
    Ok(serde_json::to_string_pretty(&file)? + "\n")
}

fn organisation(file: OrganisationFile) -> Result<Organisation, FileError> {
    let OrganisationFile { name, address, contact, host, mail_host, backup_days, outside_eu } = file;
    let typed = Typed { name, address, contact, host, mail_host, backup_days: backup_days.to_string(), outside_eu };
    match Organisation::parse(&typed) {
        Ok(Some(organisation)) => Ok(organisation),
        // `parse` ne rend rien quand tout est vide ; le nombre de jours ne l'est jamais ici.
        Ok(None) => Err(FileError::Refused("name")),
        Err((field, _)) => Err(FileError::Refused(field)),
    }
}

fn signatures(old: &Signatures, file: Option<Pairs<String>>) -> Result<Signatures, FileError> {
    let old = old.texts().map(|text| text.unwrap_or_default().to_owned());
    let new = merged(("signatures", SIGNATURES.map(|(lang, _)| lang)), old, file)?;
    Signatures::parse(new.each_ref().map(String::as_str))
        .map_err(|(rank, _)| FileError::Refused(SIGNATURES.get(rank).map_or("signatures", |(_, name)| name)))
}

/// Les réglages que donnerait ce fichier, à partir de ceux en vigueur (`now`).
pub fn read(text: &str, now: &SettingsCopy) -> Result<SettingsCopy, FileError> {
    if text.len() > limits::SETTINGS_FILE_MAX_BYTES {
        return Err(FileError::TooLarge);
    }
    let head: Head = serde_json::from_str(text)?;
    if head.kind != KIND {
        return Err(FileError::OtherKind);
    }
    if head.format != FORMAT {
        return Err(FileError::Newer);
    }
    let file: File = serde_json::from_str(text)?;
    let refused = |name| move || FileError::Refused(name);
    let tool = match file.tool_name {
        Some(name) => ToolName::parse(&name).ok().ok_or_else(refused("tool_name"))?,
        None => now.tool.clone(),
    };
    let accent = match file.accent.as_deref() {
        Some("") => None,
        Some(colour) => Some(Accent::parse(colour).ok().ok_or_else(refused("accent"))?),
        None => now.accent,
    };
    let languages = match file.languages {
        Some(new) => Languages::new(&new.offered, &new.default).ok().ok_or_else(refused("languages"))?,
        None => now.languages.clone(),
    };
    let zone = match file.time_zone {
        Some(name) => TimeZone::parse(&name).ok().ok_or_else(refused("time_zone"))?,
        None => now.zone.clone(),
    };
    let hours = merged(("team_hours", DAYS), now.hours.texts(), file.team_hours)?;
    let hours = TeamHours::from_texts(&hours).ok().ok_or_else(refused("team_hours"))?;
    let routing = match file.routing {
        Some(state) => Routing::parse(&state).ok_or_else(refused("routing"))?,
        None => now.routing,
    };
    let follow_ups = match file.follow_ups {
        Some(choice) => FollowUps::parse(&choice).ok_or_else(refused("follow_ups"))?,
        None => now.follow_ups,
    };
    let everyday = counts("everyday", &Everyday::FIELDS, now.everyday.values(), file.everyday)?;
    let reminders = counts("reminders", &Reminders::FIELDS, now.reminders.values(), file.reminders)?;
    let pauses = counts("pauses", &Pauses::FIELDS, now.pauses.values(), file.pauses)?;
    let images = counts("images", &ImageRoom::FIELDS, now.images.values(), file.images)?;
    let lasting = counts("lasting", &Lasting::FIELDS, now.lasting.values(), file.lasting)?;
    let sessions = counts("sessions", &SessionRule::FIELDS, now.sessions.values(), file.sessions)?;
    Ok(SettingsCopy {
        tool,
        accent,
        languages,
        zone,
        hours,
        organisation: file.organisation.map(organisation).transpose()?.or_else(|| now.organisation.clone()),
        signatures: signatures(&now.signatures, file.signatures)?,
        routing,
        follow_ups,
        everyday: Everyday::from_values(everyday)?,
        reminders: Reminders::from_values(reminders)?,
        pauses: Pauses::from_values(pauses)?,
        bot_review: file.bot_review_days.map(count).map(ReviewEvery::from_days).transpose()?.unwrap_or(now.bot_review),
        images: ImageRoom::from_values(images)?,
        lasting: Lasting::from_values(lasting)?,
        sessions: SessionRule::from_values(sessions)?,
    })
}

#[cfg(test)]
mod tests {
    use super::Pairs;

    #[test]
    fn ac_p2_t42_settings_file_group_must_be_an_object() {
        let error = serde_json::from_str::<Pairs<String>>("[]").err().map(|error| error.to_string());
        assert!(error.is_some_and(|error| error.contains("un objet de réglages")));
    }
}
