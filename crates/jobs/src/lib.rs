//! Tâches de fond (réception des emails ; plus tard outbox, SLA, nettoyage).

pub mod access_purge;
pub mod ack;
pub mod ai_drafts;
pub mod article_images;
pub mod attachments;
pub mod audit_anchor;
pub mod canary;
pub mod drafts;
pub mod erasure;
pub mod full_export;
pub mod health;
pub mod heartbeat;
pub mod macro_actions;
pub mod mail_archive;
pub mod notices;
pub mod outbox;
pub mod pass_log;
pub mod processing;
pub mod queue_check;
pub mod reception;
pub mod reconcile;
pub mod render;
pub mod retention;
pub mod sent_copy;
pub mod supervise;
pub mod timers;
