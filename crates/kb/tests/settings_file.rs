//! P2-T42b : le fichier des réglages, écrit puis relu. Données inventées, domaines `example.*`.

use domain::accent::Accent;
use domain::bot::review::ReviewEvery;
use domain::languages::Languages;
use domain::limits;
use domain::organisation::{Organisation, Typed};
use domain::pause::Pauses;
use domain::routing::{FollowUps, Routing};
use domain::service_settings::{Everyday, ImageRoom, Lasting, Reminders, SessionRule};
use domain::settings_copy::SettingsCopy;
use domain::signature::Signatures;
use domain::team_hours::TeamHours;
use domain::time_zone::TimeZone;
use domain::tool_name::ToolName;
use kb::settings_file::{FileError, read, write};
use serde_json::{Value, json};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const EVERYDAY: [u32; 10] = [168, 10, 24, 72, 24, 72, 24, 72, 24, 72];
const LASTING: [u32; 10] = [0, 90, 365, 90, 24, 36, 366, 180, 24, 0];

/// Une installation jamais réglée.
fn plain() -> R<SettingsCopy> {
    Ok(SettingsCopy {
        tool: ToolName::default(),
        accent: None,
        languages: Languages::default(),
        zone: TimeZone::default(),
        hours: TeamHours::default(),
        organisation: None,
        signatures: Signatures::default(),
        routing: Routing::On,
        follow_ups: FollowUps::SamePerson,
        everyday: Everyday::from_values(EVERYDAY)?,
        reminders: Reminders::default(),
        pauses: Pauses::default(),
        bot_review: ReviewEvery::default(),
        images: ImageRoom::default(),
        lasting: Lasting::from_values(LASTING)?,
        sessions: SessionRule::default(),
    })
}

fn hours(days: [&str; 7]) -> R<TeamHours> {
    TeamHours::from_texts(&days.map(str::to_owned)).map_err(|rank| format!("jour {rank}").into())
}

/// Tout y est changé.
fn full() -> R<SettingsCopy> {
    let typed = Typed {
        name: "Association d'exemple".into(),
        address: "1 rue de l'Exemple\nFrance".into(),
        contact: "donnees@example.org".into(),
        host: "Hébergeur, France".into(),
        mail_host: "Messagerie, France".into(),
        backup_days: "30".into(),
        outside_eu: true,
    };
    Ok(SettingsCopy {
        tool: ToolName::parse("Aide « Exemple »")?,
        accent: Some(Accent::parse("#7a1f5c")?),
        languages: Languages::new(&["ar", "en"], "ar")?,
        zone: TimeZone::parse("Europe/Paris")?,
        hours: hours(["09:00-18:00", "", "", "", "", "", "10:00-12:00"])?,
        organisation: Organisation::parse(&typed).map_err(|(_, error)| error)?,
        signatures: Signatures::parse(["L'équipe", "الفريق", ""]).map_err(|(_, error)| error)?,
        routing: Routing::Off,
        follow_ups: FollowUps::AsNew,
        everyday: Everyday::from_values([200, 5, 1, 2, 3, 4, 5, 6, 7, 8])?,
        reminders: Reminders::from_values([2, 0, 40, 20, 48])?,
        pauses: Pauses::from_values([12, 0, 2, 3, 0])?,
        bot_review: ReviewEvery::from_days(0)?,
        images: ImageRoom::from_values([2_000, 50])?,
        lasting: Lasting::from_values([400, 0, 400, 100, 12, 24, 100, 90, 36, 48])?,
        sessions: SessionRule::from_values([8, 2])?,
    })
}

fn file(part: &Value) -> R<String> {
    let mut whole = json!({"kind": "waqf-settings", "format": 1});
    let entries = part.as_object().ok_or("objet")?.clone();
    whole.as_object_mut().ok_or("objet")?.extend(entries);
    Ok(whole.to_string())
}

/// Le fichier d'une installation donne les mêmes réglages à une autre, quels que soient les siens.
#[test]
fn ac_p2_t42_settings_file_copies_an_installation() -> R {
    let (plain, full) = (plain()?, full()?);
    assert_eq!(read(&write(&full)?, &plain)?, full);
    // L'association n'est jamais retirée : sans elle dans le fichier, celle en place reste.
    let back = read(&write(&plain)?, &full)?;
    assert_eq!(back, SettingsCopy { organisation: full.organisation.clone(), ..plain.clone() });
    assert!(!write(&plain)?.contains("organisation"));
    Ok(())
}

/// Un réglage absent garde sa valeur : le fichier d'une version plus ancienne se lit encore, comme un fichier raccourci à la main.
#[test]
fn ac_p2_t42_settings_file_absent_setting_kept() -> R {
    let full = full()?;
    assert_eq!(read(&file(&json!({}))?, &full)?, full);
    let some = json!({"everyday": {"reply_cancel_secs": 30}, "signatures": {"en": "The team"}});
    let expected = SettingsCopy {
        everyday: Everyday::from_values([200, 30, 1, 2, 3, 4, 5, 6, 7, 8])?,
        signatures: Signatures::parse(["L'équipe", "الفريق", "The team"]).map_err(|(_, error)| error)?,
        ..full.clone()
    };
    assert_eq!(read(&file(&some)?, &full)?, expected);
    Ok(())
}

/// Une valeur hors des règles refuse tout le fichier et nomme le réglage, jamais la valeur.
#[test]
fn ac_p2_t42_settings_file_refused_value_named() -> R {
    let now = plain()?;
    let organisation = |name: &str, contact: &str| {
        json!({"organisation": {"name": name, "address": "a", "contact": contact, "host": "h", "mail_host": "m",
               "backup_days": 30, "outside_eu": false}})
    };
    let backup = |days: i64| {
        let mut whole = organisation("A", "a@example.org");
        whole["organisation"]["backup_days"] = days.into();
        whole
    };
    for (part, name) in [
        (json!({"tool_name": "x".repeat(200)}), "tool_name"),
        (json!({"accent": "bleu"}), "accent"),
        (json!({"accent": "#ffd400"}), "accent"),
        (json!({"languages": {"offered": ["fr"], "default": "ar"}}), "languages"),
        (json!({"time_zone": "a b"}), "time_zone"),
        (json!({"team_hours": {"monday": "18:00-09:00"}}), "team_hours"),
        (json!({"team_hours": {"sunday": "9h"}}), "team_hours"),
        (json!({"team_hours": {"lundi": "09:00-18:00"}}), "team_hours"),
        (json!({"routing": "maybe"}), "routing"),
        (json!({"follow_ups": "maybe"}), "follow_ups"),
        (json!({"signatures": {"ar": "x".repeat(301)}}), "signature_ar"),
        (json!({"signatures": {"es": "x"}}), "signatures"),
        (json!({"everyday": {"reply_cancel_secs": 31}}), "reply_cancel_secs"),
        (json!({"everyday": {"sla_low_first_hours": 73}}), "sla_low_first_hours"),
        (json!({"everyday": {"secret": 1}}), "everyday"),
        (json!({"reminders": {"sla_soon_hours": 0}}), "sla_soon_hours"),
        (json!({"pauses": {"pause_usual_hours": 0}}), "pause_usual_hours"),
        (json!({"bot_review_days": 1}), "bot_review_days"),
        (json!({"images": {"library_images": 99}}), "library_images"),
        (json!({"images": {"secret": 1}}), "images"),
        (json!({"lasting": {"raw_days": 1}}), "raw_days"),
        (json!({"sessions": {"signed_in_max_days": 8}}), "signed_in_max_days"),
        (json!({"bot_review_days": -1}), "bot_review_days"),
        (json!({"lasting": {"raw_days": -1}}), "raw_days"),
        (json!({"lasting": {"raw_days": i64::MAX}}), "raw_days"),
        (backup(-1), "backup_days"),
        (backup(70_000), "backup_days"),
        (organisation("", "a@example.org"), "name"),
        (organisation("A", "pas une adresse"), "contact"),
    ] {
        assert_eq!(read(&file(&part)?, &now), Err(FileError::Refused(name)), "{part}");
    }
    let twice = r#"{"kind":"waqf-settings","format":1,"lasting":{"raw_days":90,"raw_days":91}}"#;
    assert_eq!(read(twice, &now), Err(FileError::Refused("lasting")));
    Ok(())
}

/// Un autre fichier, un format plus récent, une clé inconnue ou un fichier trop gros sont refusés en entier.
#[test]
fn ac_p2_t42_settings_file_other_files_refused() -> R {
    let now = plain()?;
    assert_eq!(read(r#"{"kind":"autre","format":1}"#, &now), Err(FileError::OtherKind));
    assert_eq!(read(r#"{"kind":"waqf-settings","format":2,"neuf":1}"#, &now), Err(FileError::Newer));
    for text in ["", "{", r#"{"format":1,"themes":[]}"#, &file(&json!({"mail_sending": "replies"}))?] {
        assert!(matches!(read(text, &now), Err(FileError::Unreadable { .. })), "{text}");
    }
    let padded = |size: usize| file(&json!({})).map(|text| text.clone() + &" ".repeat(size - text.len()));
    assert_eq!(read(&padded(limits::SETTINGS_FILE_MAX_BYTES)?, &now)?, now);
    assert_eq!(read(&padded(limits::SETTINGS_FILE_MAX_BYTES + 1)?, &now), Err(FileError::TooLarge));
    Ok(())
}

/// P2-T32c : un jour du fichier remplace le même jour, les autres restent ; vide, il ferme.
#[test]
fn ac_p2_t32_hours_file_changes_only_its_days() -> R {
    let part = json!({"team_hours": {"monday": "", "friday": "08:00-12:00"}});
    let expected = hours(["", "", "", "", "08:00-12:00", "", "10:00-12:00"])?;
    assert_eq!(read(&file(&part)?, &full()?)?, SettingsCopy { hours: expected, ..full()? });
    Ok(())
}
