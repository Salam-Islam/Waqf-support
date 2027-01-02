//! Cœur pur du produit : règles, états et décisions. Aucune I/O, aucune horloge, aucun aléa.

pub mod accent;
pub mod ack;
pub mod ai_run;
pub mod ai_service;
pub mod ai_topics;
pub mod ai_use;
pub mod antivirus;
pub mod article;
pub mod article_feedback;
pub mod article_image;
pub mod article_info;
pub mod attachment;
pub mod audit;
pub mod auth;
pub mod authz;
pub mod bot;
pub mod bot_flow;
pub mod bot_rules;
pub mod bounce;
pub mod bulletin;
pub mod canary;
pub mod catalogue;
pub mod classify;
pub mod contact_card;
pub mod contact_files;
pub mod contact_form;
pub mod conversation;
pub mod conversation_number;
pub mod decide;
pub mod display_name;
pub mod email;
pub mod first_setup;
pub mod greeting;
pub mod history;
pub mod ids;
pub mod import_key;
pub mod inbox;
pub mod language;
pub mod languages;
pub mod limits;
pub mod locale;
pub mod mailbox;
pub mod mailbox_setup;
pub mod mention;
pub mod note;
pub mod notice;
pub mod old_path;
pub mod organisation;
pub mod outgoing;
pub mod parole;
pub mod parole_menu;
pub mod parsed;
pub mod pause;
pub mod ports;
pub mod presence;
pub mod profile;
pub mod proof_of_work;
pub mod public_site;
pub mod quiet_hours;
pub mod quote;
pub mod reconcile;
pub mod reply;
pub mod reply_token;
pub mod report;
pub mod report_improve;
pub mod report_mask;
pub mod response;
pub mod response_actions;
pub mod response_passage;
pub mod retention;
pub mod richtext;
pub mod rights;
pub mod role;
pub mod role_rights;
pub mod routing;
pub mod script;
pub mod search;
pub mod service_settings;
pub mod settings_copy;
pub mod signature;
pub mod sla;
pub mod source;
pub mod tag;
pub mod team_hours;
pub mod text_diff;
pub mod threading;
pub mod time_zone;
pub mod timestamp;
pub mod tool_name;
pub mod tracking;
pub mod updates;
pub mod version;
pub mod voice;
pub mod youtube;

pub use conversation_number::{
    ConversationNumber, ConversationNumberError, ConversationPrefix, ConversationPrefixError,
};
pub use display_name::{DisplayName, DisplayNameError};
pub use email::{EmailAddress, EmailError};
pub use ids::{
    AckId, AgentId, AiRunId, AiSandboxId, AiTextId, ArticleId, ArticleImageId, BotListId, BotOpId, BotReportId,
    BulletinId, CatalogueItemId, CollectionId, ContactId, ConversationId, IdError, ListEntryId, MailboxId, MessageId,
    ResponseId, RuleId, TagId, TagProposalId, TeamId,
};
pub use locale::{Locale, LocaleError};
pub use role::Role;
pub use timestamp::{Timestamp, TimestampError};
pub use version::{Version, VersionError};

#[cfg(test)]
mod conversation_tests;
#[cfg(kani)]
mod proofs;
#[cfg(any(test, kani))]
mod reference;
