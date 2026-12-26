//! P5-T16a (F-BOT-17) : nom d'une liste sans demande et état d'une entrée.

use domain::bot::BotError;
use domain::bot::list::{EntryStatus, ListName};
use domain::{BotListId, IdError, ListEntryId, limits};

#[test]
fn ac_p5_t16_list_name_is_one_short_line() {
    let longest = "é".repeat(limits::BOT_LIST_NAME_MAX_CHARS);
    assert_eq!(ListName::parse("  Idées ").as_ref().map(ListName::as_str), Ok("Idées"));
    assert_eq!(ListName::parse(&longest).map(|name| name.as_str().to_owned()), Ok(longest.clone()));
    assert!(ListName::parse(&format!("{longest}é")).is_err());
    assert_eq!(ListName::parse("Idées\nTraductions"), Err(BotError::NotOneLine));
    assert!(ListName::parse(" ").is_err());
}

#[test]
fn ac_p5_t16_entry_status_codes() {
    assert_eq!(EntryStatus::ALL.map(EntryStatus::as_str), ["new", "selected", "done", "discarded"]);
    for status in EntryStatus::ALL {
        assert_eq!(EntryStatus::parse(status.as_str()), Some(status));
    }
    assert_eq!(EntryStatus::parse("New"), None);
}

#[test]
fn ac_p5_t16_list_ids_keep_their_value() {
    let id = "0190a8f0-0000-7000-8000-000000000401";
    assert_eq!(BotListId::parse(id).map(|id| id.as_uuid().to_string()), Ok(id.to_owned()));
    assert_eq!(ListEntryId::parse(id).map(|id| id.as_uuid().to_string()), Ok(id.to_owned()));
    assert_eq!((BotListId::parse("x"), ListEntryId::parse("x")), (Err(IdError::Malformed), Err(IdError::Malformed)));
}
