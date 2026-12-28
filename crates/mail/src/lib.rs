//! Lecture, analyse et envoi des emails.

pub mod ack;
pub mod compose;
pub mod html;
pub mod html_copies;
mod html_nest;
pub mod html_text;
pub mod imap;
pub mod letter;
pub mod memory;
pub mod notice;
pub mod parse;
pub mod reply;
pub mod secret;
pub mod smtp;

pub use imap::{ImapIdleSource, ImapSettings};
pub use memory::MemorySource;
pub use secret::{Secret, SecretRef, SecretRefError};
