//! P2-T2b : couleur d'un tag et tags d'une conversation relue, sans base de données (le contrat avec la base est testé
//! dans `crates/store/tests/tags.rs`).

use domain::conversation::{ConversationStatus, Priority};
use domain::decide::Conversation;
use domain::tag::{TagColor, TagError};
use domain::{ConversationId, TagId, Version};
use uuid::Uuid;

#[test]
fn ac_p2_t2b_tag_color_is_six_lowercase_hex_digits() {
    for color in ["#0a9f3c", "#012345", "#abcdef"] {
        assert_eq!(TagColor::parse(color).map(|c| c.as_str().to_owned()), Ok(color.to_owned()));
    }
    for refused in ["", "0a9f3c", "#0a9f3", "#0a9f3c0", "#0A9F3C", "#0a9f3g", "#0a9f3 "] {
        assert_eq!(TagColor::parse(refused), Err(TagError::Color), "{refused:?}");
    }
}

#[test]
fn ac_p2_t2b_restored_conversation_keeps_its_tags() -> Result<(), Box<dyn std::error::Error>> {
    let id = ConversationId::from_uuid(Uuid::from_u128(7))?;
    let tags = [TagId::from_uuid(Uuid::from_u128(1))?, TagId::from_uuid(Uuid::from_u128(2))?];
    let status = ConversationStatus::Open;
    let conversation = Conversation::restore(id, status, None, Priority::Normal, &tags, None, Version::INITIAL)?;
    assert_eq!(conversation.tags().collect::<Vec<_>>(), tags);
    Ok(())
}
