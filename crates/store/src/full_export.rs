//! Export complet de portabilité (P2-T13, SPEC F-GDPR-3, D21) : les tables de l'outil, une par fichier JSONL, lues dans un
//! seul instantané, les contenus rangés (emails bruts, fichiers), puis un manifeste. L'import est `store::full_import` ;
//! l'écran du
//! propriétaire (`store::full_copies`) le lance en tâche de fond, avec le journal d'audit signé.
//!
//! Chaque table de la base est soit dans `TABLES`, soit dans `LEFT_OUT` avec sa raison : un test compare ces listes au
//! catalogue de PostgreSQL, pour qu'une table ajoutée plus tard ne soit jamais oubliée en silence.

use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{BufWriter, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use domain::audit::{AuditActor, AuditCode, AuditDetails, AuditEntry, AuditValue};
use domain::authz::CanExportEverything;
use domain::ports::{BlobError, BlobStore, RawSha256};
use domain::{Timestamp, limits};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection};

use crate::attachments::sha_of;
use crate::audit::{self, AuditExportKey};
use crate::contact_export::{Bounds, ExportError, Folder, Output, Target};
use crate::conversation::RepoError;
use crate::setup::MIGRATOR;

#[derive(Debug, thiserror::Error)]
pub enum FullExportError {
    #[error("écriture d'un fichier impossible ({0})")]
    Files(ErrorKind),
    #[error("stockage des contenus illisible")]
    Blobs,
    #[error("trop de contenus, ou trop gros, pour un export : rien n'est écrit")]
    TooLarge,
    #[error("plus assez de place libre sur le disque : rien n'est écrit")]
    NoRoom,
    #[error("export arrêté avec le service : rien n'est écrit, à relancer")]
    Stopped,
    #[error("une personne a été effacée pendant l'export : rien n'est écrit, à relancer")]
    ErasedMeanwhile,
    #[error(transparent)]
    Folder(#[from] ExportError),
    #[error(transparent)]
    Store(#[from] RepoError),
    #[error(transparent)]
    Audit(#[from] audit::AuditStoreError),
}

impl From<sqlx::Error> for FullExportError {
    fn from(error: sqlx::Error) -> Self {
        Self::Store(error.into())
    }
}

impl From<std::io::Error> for FullExportError {
    fn from(error: std::io::Error) -> Self {
        Self::Files(error.kind())
    }
}

/// Une table exportée. La requête est écrite en entier ici : aucun nom n'est jamais collé dans du SQL.
#[derive(Debug, Clone, Copy)]
pub struct Table {
    pub name: &'static str,
    open: &'static str,
    /// Remet une ligne exportée (`store::full_import`), et rend si la base la relit à l'identique, colonnes calculées à part.
    pub insert: &'static str,
}

/// Tables laissées de côté, et pourquoi.
pub const LEFT_OUT: &[(&str, &str)] = &[
    ("agent_invitations", "secret : lien d'invitation, propre à cette adresse du service"),
    ("agent_passkeys", "clé d'accès liée au domaine du service : à refaire après un déménagement"),
    ("agent_recovery_codes", "secret : codes de secours"),
    (
        "ai_texts",
        "éphémère : traductions faites par l'IA, oubliées en trente jours ; l'original est gardé avec son message",
    ),
    (
        "ai_tags",
        "éphémère : étiquettes proposées par l'IA, oubliées en trente jours ; celles que l'équipe a posées sont gardées",
    ),
    ("ai_orders", "éphémère : dépense des phrases lues par l'IA, sans leur texte, oubliée en deux jours"),
    ("ai_sandbox", "éphémère : essais de l'IA sur des questions inventées, oubliés en deux jours"),
    ("ai_service", "secret : clé d'API d'un service payant, chiffrée pour ce serveur ; à saisir de nouveau ailleurs"),
    ("audit_anchors", "propre au journal d'audit de ce serveur, qui a son export signé : ailleurs, fausse alerte"),
    ("bot_approvals", "éphémère : accords en attente de la version suivante"),
    ("bot_presence", "éphémère : qui regarde quel bloc du bot"),
    ("canary_probes", "éphémère : sondes de l'email canari"),
    ("contact_form_challenges", "éphémère : défis du formulaire"),
    ("contact_form_replies", "éphémère : anti-doublon du formulaire"),
    ("full_exports", "propre à ce serveur : l'état de ses copies complètes"),
    ("presence", "éphémère : qui regarde quelle demande"),
    ("sessions", "secret : sessions ouvertes"),
    ("tracking_tokens", "secret : liens de suivi, propres à cette adresse du service"),
];

/// Ordre : une table vient après celles qu'elle cite, autant que possible.
pub const TABLES: &[Table] = &[
    Table {
        name: "agents",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.agents t",
        insert: "INSERT INTO public.agents AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.agents, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "agent_sponsors",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.agent_sponsors t",
        insert: "INSERT INTO public.agent_sponsors AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.agent_sponsors, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "agent_grants",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.agent_grants t",
        insert: "INSERT INTO public.agent_grants AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.agent_grants, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "teams",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.teams t",
        insert: "INSERT INTO public.teams AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.teams, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "team_members",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.team_members t",
        insert: "INSERT INTO public.team_members AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.team_members, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "team_settings",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.team_settings t",
        insert: "INSERT INTO public.team_settings AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.team_settings, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "role_rights",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.role_rights t",
        insert: "INSERT INTO public.role_rights AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.role_rights, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "service_settings",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.service_settings t",
        insert: "INSERT INTO public.service_settings AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.service_settings, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "settings",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.settings t",
        insert: "INSERT INTO public.settings AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.settings, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "mailbox_servers",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.mailbox_servers t",
        insert: "INSERT INTO public.mailbox_servers AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.mailbox_servers, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "mailboxes",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.mailboxes t",
        insert: "INSERT INTO public.mailboxes AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.mailboxes, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "contacts",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.contacts t",
        insert: "INSERT INTO public.contacts AS t (id, display_name, locale, mosque_ref, notes, merged_into, unverified_email, erased_at, created_at, former_names) OVERRIDING SYSTEM VALUE SELECT id, display_name, locale, mosque_ref, notes, merged_into, unverified_email, erased_at, created_at, former_names FROM jsonb_populate_record(NULL::public.contacts, $1::jsonb) RETURNING to_jsonb(t) - 'name_search' = $1::jsonb - 'name_search'",
    },
    Table {
        name: "contact_emails",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.contact_emails t",
        insert: "INSERT INTO public.contact_emails AS t (email, contact_id, status, created_at, bounced_at, bounced_was_verified) OVERRIDING SYSTEM VALUE SELECT email, contact_id, status, created_at, bounced_at, bounced_was_verified FROM jsonb_populate_record(NULL::public.contact_emails, $1::jsonb) RETURNING to_jsonb(t) - 'email_search' = $1::jsonb - 'email_search'",
    },
    Table {
        name: "contact_erasures",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.contact_erasures t",
        insert: "INSERT INTO public.contact_erasures AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.contact_erasures, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "erased_raws",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.erased_raws t",
        insert: "INSERT INTO public.erased_raws AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.erased_raws, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "erasure_blobs",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.erasure_blobs t",
        insert: "INSERT INTO public.erasure_blobs AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.erasure_blobs, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "erasure_followups",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.erasure_followups t",
        insert: "INSERT INTO public.erasure_followups AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.erasure_followups, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "conversations",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.conversations t",
        insert: "INSERT INTO public.conversations AS t (id, number, contact_id, mailbox_id, channel, subject, status, status_since, snoozed_until, status_by_kind, status_by_agent, priority, assignee_id, team_id, language, product, topic, attributes, bot_path, first_response_due_at, resolution_due_at, first_responded_at, previous_conversation_id, merged_into, bulletin_id, version, created_at, updated_at, confirmed_email, disowned_at, bot_version, bot_from, bot_answers_lost, reply_email) OVERRIDING SYSTEM VALUE SELECT id, number, contact_id, mailbox_id, channel, subject, status, status_since, snoozed_until, status_by_kind, status_by_agent, priority, assignee_id, team_id, language, product, topic, attributes, bot_path, first_response_due_at, resolution_due_at, first_responded_at, previous_conversation_id, merged_into, bulletin_id, version, created_at, updated_at, confirmed_email, disowned_at, bot_version, bot_from, bot_answers_lost, reply_email FROM jsonb_populate_record(NULL::public.conversations, $1::jsonb) RETURNING to_jsonb(t) - 'subject_search' = $1::jsonb - 'subject_search'",
    },
    Table {
        name: "tags",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.tags t",
        insert: "INSERT INTO public.tags AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.tags, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "conversation_tags",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.conversation_tags t",
        insert: "INSERT INTO public.conversation_tags AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.conversation_tags, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "tag_proposals",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.tag_proposals t",
        insert: "INSERT INTO public.tag_proposals AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.tag_proposals, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "catalogue_items",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.catalogue_items t",
        insert: "INSERT INTO public.catalogue_items AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.catalogue_items, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "routing_rules",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.routing_rules t",
        insert: "INSERT INTO public.routing_rules AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.routing_rules, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "routing_shares",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.routing_shares t",
        insert: "INSERT INTO public.routing_shares AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.routing_shares, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "messages",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.messages t",
        insert: "INSERT INTO public.messages AS t (id, conversation_id, kind, author_agent_id, author_contact_id, body_text, body_new_text, body_html_clean, language, raw_blob_sha256, delivery, ai_draft_run_id, created_at, bulletin_id) OVERRIDING SYSTEM VALUE SELECT id, conversation_id, kind, author_agent_id, author_contact_id, body_text, body_new_text, body_html_clean, language, raw_blob_sha256, delivery, ai_draft_run_id, created_at, bulletin_id FROM jsonb_populate_record(NULL::public.messages, $1::jsonb) RETURNING to_jsonb(t) - 'body_search' = $1::jsonb - 'body_search'",
    },
    Table {
        name: "note_mentions",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.note_mentions t",
        insert: "INSERT INTO public.note_mentions AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.note_mentions, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "conversation_events",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.conversation_events t",
        insert: "INSERT INTO public.conversation_events AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.conversation_events, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "email_meta",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.email_meta t",
        insert: "INSERT INTO public.email_meta AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.email_meta, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "attachments",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.attachments t",
        insert: "INSERT INTO public.attachments AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.attachments, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "drafts",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.drafts t",
        insert: "INSERT INTO public.drafts AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.drafts, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "ai_runs",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.ai_runs t",
        insert: "INSERT INTO public.ai_runs AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.ai_runs, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "ai_drafts",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.ai_drafts t",
        insert: "INSERT INTO public.ai_drafts AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.ai_drafts, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "ai_run_sources",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.ai_run_sources t",
        insert: "INSERT INTO public.ai_run_sources AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.ai_run_sources, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "responses",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.responses t",
        insert: "INSERT INTO public.responses AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.responses, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "response_revisions",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.response_revisions t",
        insert: "INSERT INTO public.response_revisions AS t (response_id, lang, revision, body, body_links, email_body, email_links, source_fr_revision, author_id, created_at, origin_lang, origin_revision, body_sources, email_sources, title) OVERRIDING SYSTEM VALUE SELECT response_id, lang, revision, body, body_links, email_body, email_links, source_fr_revision, author_id, created_at, origin_lang, origin_revision, body_sources, email_sources, title FROM jsonb_populate_record(NULL::public.response_revisions, $1::jsonb) RETURNING to_jsonb(t) - 'source_lang' = $1::jsonb - 'source_lang'",
    },
    Table {
        name: "reply_files",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.reply_files t",
        insert: "INSERT INTO public.reply_files AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.reply_files, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "reply_file_cleanups",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.reply_file_cleanups t",
        insert: "INSERT INTO public.reply_file_cleanups AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.reply_file_cleanups, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "reply_actions",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.reply_actions t",
        insert: "INSERT INTO public.reply_actions AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.reply_actions, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "outbox",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.outbox t",
        insert: "INSERT INTO public.outbox AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.outbox, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "mailbox_last_sent",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.mailbox_last_sent t",
        insert: "INSERT INTO public.mailbox_last_sent AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.mailbox_last_sent, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "outbound_emails",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.outbound_emails t",
        insert: "INSERT INTO public.outbound_emails AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.outbound_emails, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "inbound_emails",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.inbound_emails t",
        insert: "INSERT INTO public.inbound_emails AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.inbound_emails, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "inbound_copies",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.inbound_copies t",
        insert: "INSERT INTO public.inbound_copies AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.inbound_copies, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "inbound_outcomes",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.inbound_outcomes t",
        insert: "INSERT INTO public.inbound_outcomes AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.inbound_outcomes, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "inbound_purges",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.inbound_purges t",
        insert: "INSERT INTO public.inbound_purges AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.inbound_purges, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "inbound_queue",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.inbound_queue t",
        insert: "INSERT INTO public.inbound_queue AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.inbound_queue, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "inbound_starts",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.inbound_starts t",
        insert: "INSERT INTO public.inbound_starts AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.inbound_starts, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "bulletins",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bulletins t",
        insert: "INSERT INTO public.bulletins AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.bulletins, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "bulletin_texts",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bulletin_texts t",
        insert: "INSERT INTO public.bulletin_texts AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.bulletin_texts, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "bulletin_products",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bulletin_products t",
        insert: "INSERT INTO public.bulletin_products AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.bulletin_products, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "kb_collections",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.kb_collections t",
        insert: "INSERT INTO public.kb_collections AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.kb_collections, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "articles",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.articles t",
        insert: "INSERT INTO public.articles AS t (id, collection_id, translation_group, locale, slug, title, body_md, source_version, author_id, status, live_version, revision, updated_at, products, platforms, app_version_range, authority, valid_from, valid_until, last_reviewed_at, import_key) OVERRIDING SYSTEM VALUE SELECT id, collection_id, translation_group, locale, slug, title, body_md, source_version, author_id, status, live_version, revision, updated_at, products, platforms, app_version_range, authority, valid_from, valid_until, last_reviewed_at, import_key FROM jsonb_populate_record(NULL::public.articles, $1::jsonb) RETURNING to_jsonb(t) - 'original_id' = $1::jsonb - 'original_id'",
    },
    Table {
        name: "redirects",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.redirects t",
        insert: "INSERT INTO public.redirects AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.redirects, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "article_versions",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.article_versions t",
        insert: "INSERT INTO public.article_versions AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.article_versions, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "article_images",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.article_images t",
        insert: "INSERT INTO public.article_images AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.article_images, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "response_images",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.response_images t",
        insert: "INSERT INTO public.response_images AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.response_images, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "article_version_images",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.article_version_images t",
        insert: "INSERT INTO public.article_version_images AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.article_version_images, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "article_feedback",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.article_feedback t",
        insert: "INSERT INTO public.article_feedback AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.article_feedback, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "bot_versions",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_versions t",
        insert: "INSERT INTO public.bot_versions AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.bot_versions, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "bot_version_images",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_version_images t",
        insert: "INSERT INTO public.bot_version_images AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.bot_version_images, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "bot_answers",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_answers t",
        insert: "INSERT INTO public.bot_answers AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.bot_answers, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "bot_reports",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_reports t",
        insert: "INSERT INTO public.bot_reports AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.bot_reports, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "bot_reviews",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_reviews t",
        insert: "INSERT INTO public.bot_reviews AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.bot_reviews, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "bot_stats_daily",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_stats_daily t",
        insert: "INSERT INTO public.bot_stats_daily AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.bot_stats_daily, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "bot_lists",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_lists t",
        insert: "INSERT INTO public.bot_lists AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.bot_lists, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "bot_list_entries",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_list_entries t",
        insert: "INSERT INTO public.bot_list_entries AS t (id, list_id, bot_version, bot_at, locale, created_at, status, status_since, note, revision, merged_into, conversation_id) OVERRIDING SYSTEM VALUE SELECT id, list_id, bot_version, bot_at, locale, created_at, status, status_since, note, revision, merged_into, conversation_id FROM jsonb_populate_record(NULL::public.bot_list_entries, $1::jsonb) RETURNING to_jsonb(t) - 'note_search' = $1::jsonb - 'note_search'",
    },
    Table {
        name: "bot_list_answers",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_list_answers t",
        insert: "INSERT INTO public.bot_list_answers AS t (entry_id, rank, question, is_email, value) OVERRIDING SYSTEM VALUE SELECT entry_id, rank, question, is_email, value FROM jsonb_populate_record(NULL::public.bot_list_answers, $1::jsonb) RETURNING to_jsonb(t) - 'value_search' = $1::jsonb - 'value_search'",
    },
    Table {
        name: "bot_draft",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_draft t",
        insert: "INSERT INTO public.bot_draft AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.bot_draft, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "bot_draft_ops",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_draft_ops t",
        insert: "INSERT INTO public.bot_draft_ops AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.bot_draft_ops, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "bot_layout",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_layout t",
        insert: "INSERT INTO public.bot_layout AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.bot_layout, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "bot_notes",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_notes t",
        insert: "INSERT INTO public.bot_notes AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.bot_notes, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "bot_discarded",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_discarded t",
        insert: "INSERT INTO public.bot_discarded AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.bot_discarded, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "bot_live",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.bot_live t",
        insert: "INSERT INTO public.bot_live AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.bot_live, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "reconcile_reports",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.reconcile_reports t",
        insert: "INSERT INTO public.reconcile_reports AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.reconcile_reports, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "reconcile_gaps",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.reconcile_gaps t",
        insert: "INSERT INTO public.reconcile_gaps AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.reconcile_gaps, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
    Table {
        name: "reconcile_pending",
        open: "DECLARE export_rows NO SCROLL CURSOR FOR SELECT to_jsonb(t)::text FROM public.reconcile_pending t",
        insert: "INSERT INTO public.reconcile_pending AS t OVERRIDING SYSTEM VALUE SELECT * FROM jsonb_populate_record(NULL::public.reconcile_pending, $1::jsonb) RETURNING to_jsonb(t) = $1::jsonb",
    },
];

/// Ce qui a été écrit pour une table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Written {
    pub table: &'static str,
    pub rows: u64,
    pub sha256: RawSha256,
}

/// Bilan d'un export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exported {
    pub tables: Vec<Written>,
    /// Contenus copiés.
    pub files: usize,
    /// Contenus que la base cite encore mais que le stockage n'a plus, ou a abîmés : dits dans `files.jsonl`.
    pub missing: usize,
    /// Octets écrits, manifeste à part.
    pub bytes: u64,
    /// Lignes du journal d'audit signé ; `None` : pas de journal joint.
    pub audit: Option<u64>,
    /// Personnes déjà effacées quand les tables ont été lues.
    pub erasures: i64,
}

/// Le journal d'audit, lu au rôle `app_ro`, et la clé qui signe son export.
pub struct Journal<'a> {
    pub conn: &'a mut PgConnection,
    pub key: &'a AuditExportKey,
    /// Taille d'un fichier du journal, au plus (`AUDIT_EXPORT_MAX_BYTES` en service).
    pub part_bytes: usize,
}

/// Ce qui arrête un export en cours : l'arrêt du service, ou le manque de place.
#[derive(Clone, Copy)]
pub struct Guard<'a> {
    pub stop: &'a AtomicBool,
    /// Octets libres du disque où est ce dossier.
    pub free: fn(&Path) -> std::io::Result<u64>,
}

/// Octets que ce compte peut encore écrire sur le disque de `dir`.
pub fn free_bytes(dir: &Path) -> std::io::Result<u64> {
    let disk = rustix::fs::statvfs(dir)?;
    Ok(disk.f_bavail.saturating_mul(disk.f_frsize))
}

/// Compte ce qui s'écrit, et refuse avant d'écrire : trop gros, plus assez de place, service qui s'arrête.
struct Meter<'a> {
    guard: Guard<'a>,
    dir: &'a Path,
    written: u64,
    /// Ce qui était écrit quand la place libre a été lue.
    checked: Option<u64>,
}

impl Meter<'_> {
    fn spend(&mut self, bytes: usize) -> Result<(), FullExportError> {
        if self.guard.stop.load(Ordering::Relaxed) {
            return Err(FullExportError::Stopped);
        }
        let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        let written = self.written.saturating_add(bytes);
        if written > limits::FULL_EXPORT_MAX_BYTES {
            return Err(FullExportError::TooLarge);
        }
        if self.checked.is_none_or(|at| written.saturating_sub(at) >= limits::FULL_EXPORT_FREE_CHECK_BYTES) {
            if (self.guard.free)(self.dir)? < limits::FULL_EXPORT_FREE_MIN_BYTES.saturating_add(bytes) {
                return Err(FullExportError::NoRoom);
            }
            self.checked = Some(self.written);
        }
        self.written = written;
        Ok(())
    }
}

/// Nom du format, dans `manifest.json`.
pub const FORMAT: &str = "full-export-v1";

/// Une ligne à la fois : une seule image d'article fait jusqu'à 16 Mio une fois écrite en hexadécimal.
const FETCH: &str = "FETCH 1 FROM export_rows";

/// Contenus encore gardés : la même règle que `erasure::clean_blob`, qui supprime les autres. Un contenu purgé ou effacé,
/// même encore sur le disque, n'en est pas ; ni un brut effacé que la base a retrouvé après une restauration (`erased_raws`).
const KEPT: &str = "SELECT blob_sha256 FROM attachments WHERE purged_at IS NULL
     UNION SELECT rendered_sha256 FROM attachments WHERE purged_at IS NULL AND rendered_sha256 IS NOT NULL
     UNION SELECT blob_sha256 FROM reply_files WHERE purged_at IS NULL
     UNION SELECT raw_sha256 FROM inbound_emails i WHERE raw_sha256 IS NOT NULL
              AND NOT EXISTS (SELECT 1 FROM inbound_purges p WHERE p.inbound_id = i.id)
              AND (NOT EXISTS (SELECT 1 FROM erased_raws e WHERE e.raw_sha256 = i.raw_sha256)
                   OR EXISTS (SELECT 1 FROM messages m WHERE m.raw_blob_sha256 = i.raw_sha256 AND NOT message_of_erased(m.id)))
     UNION SELECT raw_blob_sha256 FROM messages m WHERE raw_blob_sha256 IS NOT NULL AND NOT message_of_erased(m.id)
              AND NOT EXISTS (SELECT 1 FROM inbound_emails i WHERE i.raw_sha256 = m.raw_blob_sha256)
     ORDER BY 1 LIMIT $1";

/// Exporte tout dans `dir`, qui ne doit pas exister et dont le parent est fermé (0700). Le dossier paraît entier sous son
/// nom, une fois la ligne d'audit validée, ou pas du tout. L'appelant a déjà vérifié la clé d'accès (D21, « clé »).
/// `journal` : le journal d'audit signé, joint s'il est lisible (`None` : pas de rôle de lecture).
/// Les lectures et écritures de fichiers bloquent le fil : à lancer hors de la boucle des requêtes.
pub async fn export<B: BlobStore + ?Sized>(
    conn: &mut PgConnection,
    blobs: &B,
    cap: &CanExportEverything,
    dir: &Path,
    (journal, guard): (Option<Journal<'_>>, Guard<'_>),
    now: Timestamp,
) -> Result<Exported, FullExportError> {
    let mut folder = Folder::create(Target { dir, bounds: Bounds::default() })?;
    let temp = folder.temp.clone();
    let mut meter = Meter { guard, dir: &temp, written: 0, checked: None };
    let Snapshot { tables, kept, erasures } = read_tables(conn, &mut meter).await?;
    let (files, missing) = copy_files(blobs, &mut folder, &mut meter, &kept)?;
    let (kid, audit) = match journal {
        Some(journal) => {
            (Some(journal.key.kid().to_owned()), Some(copy_journal(journal, &mut folder, &mut meter).await?))
        }
        None => (None, None),
    };
    let done = Exported { tables, files, missing, bytes: meter.written, audit, erasures };
    folder.file("manifest.json", format!("{:#}\n", manifest(&done, kid.as_deref(), now)).as_bytes())?;
    record(conn, cap, &done).await?;
    folder.publish(dir)?;
    Ok(done)
}

/// L'instantané lu en base.
struct Snapshot {
    tables: Vec<Written>,
    kept: Vec<RawSha256>,
    /// Personnes déjà effacées : revérifié avant que l'export paraisse.
    erasures: i64,
}

/// Personnes effacées et versions du bot caviardées : une de plus, et une copie faite avant garde ce qui devait disparaître.
pub(crate) const ERASURES: &str = "SELECT (SELECT count(*) FROM contact_erasures)
        + (SELECT count(*) FROM bot_versions WHERE redacted_at IS NOT NULL)";

/// Écrit `<table>.jsonl` pour chaque table, une ligne JSON par ligne de la base, et rend les empreintes des contenus gardés.
/// Tout est lu dans une transaction `REPEATABLE READ` en lecture seule, ligne par ligne : la mémoire ne dépend pas de la
/// taille des tables.
async fn read_tables(conn: &mut PgConnection, meter: &mut Meter<'_>) -> Result<Snapshot, FullExportError> {
    let mut tx = conn.begin().await?;
    sqlx::raw_sql("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await?;
    let (mut done, mut written) = (Vec::with_capacity(TABLES.len()), Vec::with_capacity(TABLES.len()));
    for table in TABLES {
        let mut out = BufWriter::new(create(meter.dir, &format!("{}.jsonl", table.name))?);
        let (mut hash, mut rows) = (Sha256::new(), 0_u64);
        sqlx::raw_sql(table.open).execute(&mut *tx).await?;
        loop {
            let line: Option<String> = sqlx::query_scalar(FETCH).persistent(false).fetch_optional(&mut *tx).await?;
            let Some(mut line) = line else { break };
            line.push('\n');
            meter.spend(line.len())?;
            hash.update(line.as_bytes());
            out.write_all(line.as_bytes())?;
            rows = rows.saturating_add(1);
        }
        sqlx::raw_sql("CLOSE export_rows").execute(&mut *tx).await?;
        out.flush()?;
        written.push(out);
        done.push(Written { table: table.name, rows, sha256: RawSha256::from_bytes(hash.finalize().into()) });
    }
    let most = i64::try_from(limits::FULL_EXPORT_FILES_MAX).map_err(|_| FullExportError::TooLarge)?;
    let kept: Vec<Vec<u8>> = sqlx::query_scalar(KEPT).bind(most.saturating_add(1)).fetch_all(&mut *tx).await?;
    let erasures: i64 = sqlx::query_scalar(ERASURES).fetch_one(&mut *tx).await?;
    tx.rollback().await?;
    // Après la transaction : sur un disque lent, PostgreSQL la couperait pour inactivité.
    for file in written {
        file.get_ref().sync_all()?;
    }
    within_bounds(kept.len())?;
    let kept = kept.into_iter().map(sha_of).collect::<Result<_, _>>()?;
    Ok(Snapshot { tables: done, kept, erasures })
}

fn within_bounds(files: usize) -> Result<(), FullExportError> {
    if files > limits::FULL_EXPORT_FILES_MAX { Err(FullExportError::TooLarge) } else { Ok(()) }
}

/// Trop de contenus illisibles : c'est le stockage qui est en panne, pas un fichier.
fn too_many(unreadable: usize) -> bool {
    unreadable > limits::FULL_EXPORT_UNREADABLE_MAX
}

/// Copie chaque contenu dans `files/<empreinte>`, et dit son état dans `files.jsonl`. Un contenu absent ou abîmé n'arrête
/// pas l'export : il serait impossible de partir à cause d'un seul fichier. Un stockage en panne, si : aucun contenu lu,
/// ou trop de contenus illisibles.
fn copy_files<B: BlobStore + ?Sized>(
    blobs: &B,
    folder: &mut Folder,
    meter: &mut Meter<'_>,
    kept: &[RawSha256],
) -> Result<(usize, usize), FullExportError> {
    DirBuilder::new().mode(0o700).create(folder.temp.join("files"))?;
    let mut list = BufWriter::new(create(&folder.temp, "files.jsonl")?);
    let (mut files, mut missing, mut unreadable) = (0_usize, 0_usize, 0_usize);
    for sha in kept {
        let name = sha.to_hex();
        let (state, bytes) = match blobs.get(*sha) {
            Ok(Some(content)) => {
                meter.spend(content.len())?;
                folder.file(&format!("files/{name}"), &content)?;
                files = files.saturating_add(1);
                ("present", Some(content.len()))
            }
            Ok(None) => ("absent", None),
            Err(BlobError::Corrupted | BlobError::TooLarge) => ("damaged", None),
            Err(BlobError::Unavailable) => {
                unreadable = unreadable.saturating_add(1);
                if too_many(unreadable) {
                    return Err(FullExportError::Blobs);
                }
                ("unreadable", None)
            }
        };
        if bytes.is_none() {
            missing = missing.saturating_add(1);
        }
        let line = format!("{}\n", json!({ "sha256": name, "state": state, "bytes": bytes }));
        meter.spend(line.len())?;
        list.write_all(line.as_bytes())?;
    }
    if unreadable > 0 && files == 0 {
        return Err(FullExportError::Blobs);
    }
    list.flush()?;
    list.get_ref().sync_all()?;
    File::open(folder.temp.join("files"))?.sync_all()?;
    Ok((files, missing))
}

/// Le journal d'audit entier en fichiers signés qui se suivent (`audit-000001.jsonl`…, DATA_MODEL « audit_log ») : chacun
/// part de la dernière empreinte du précédent. Rend le nombre de lignes.
async fn copy_journal(
    journal: Journal<'_>,
    folder: &mut Folder,
    meter: &mut Meter<'_>,
) -> Result<u64, FullExportError> {
    let (mut after, mut rows, mut number) = (0_i64, 0_u64, 1_u32);
    loop {
        let part = audit::export_after(journal.conn, after, journal.part_bytes, journal.key).await?;
        meter.spend(part.jsonl.len())?;
        folder.file(&format!("audit-{number:06}.jsonl"), part.jsonl.as_bytes())?;
        rows = rows.saturating_add(u64::try_from(part.rows).unwrap_or(u64::MAX));
        if part.complete {
            return Ok(rows);
        }
        // Aucune ligne n'est plus grosse qu'un fichier : chaque tour avance, et la taille totale borne la boucle.
        if part.rows == 0 {
            return Err(RepoError::Corrupt.into());
        }
        (after, number) = (part.last_seq, number.saturating_add(1));
    }
}

fn manifest(done: &Exported, kid: Option<&str>, now: Timestamp) -> Value {
    let tables: Vec<_> = done
        .tables
        .iter()
        .map(|table| json!({ "table": table.table, "rows": table.rows, "sha256": table.sha256.to_hex() }))
        .collect();
    let left_out: Vec<_> = LEFT_OUT.iter().map(|(table, reason)| json!({ "table": table, "reason": reason })).collect();
    json!({
        "format": FORMAT,
        "exported_at_unix_micros": now.as_unix_micros(),
        "schema_version": MIGRATOR.iter().map(|migration| migration.version).max(),
        "tables": tables,
        "left_out": left_out,
        "files": { "present": done.files, "missing": done.missing },
        "audit": done.audit.map(|rows| json!({ "rows": rows, "kid": kid })),
    })
}

/// La ligne d'audit, validée avant que l'export paraisse : l'auteur et des nombres. Une personne effacée depuis l'instantané
/// fait échouer l'export : ses données y seraient encore.
async fn record(conn: &mut PgConnection, cap: &CanExportEverything, done: &Exported) -> Result<(), FullExportError> {
    let corrupt = |_| RepoError::Corrupt;
    let mut details = AuditDetails::new();
    let audit = done.audit.map(|rows| ("audit_rows", usize::try_from(rows).unwrap_or(usize::MAX)));
    for (name, count) in [("files", done.files), ("missing", done.missing)].into_iter().chain(audit) {
        let count = i64::try_from(count).map_err(|_| RepoError::Corrupt)?;
        details.insert(AuditCode::from_static(name).map_err(corrupt)?, AuditValue::Int(count)).map_err(corrupt)?;
    }
    let entry = AuditEntry {
        actor: AuditActor::Agent(cap.agent()),
        action: AuditCode::from_static("data.exported").map_err(corrupt)?,
        target: None,
        ip_hash: None,
        details,
    };
    let mut tx = conn.begin().await?;
    if sqlx::query_scalar::<_, i64>(ERASURES).fetch_one(&mut *tx).await? != done.erasures {
        return Err(FullExportError::ErasedMeanwhile);
    }
    audit::append(&mut tx, &entry).await?;
    Ok(tx.commit().await?)
}

/// Un fichier neuf en 0600 ; `create_new` refuse ce qui existe et ne suit aucun lien.
fn create(dir: &Path, name: &str) -> std::io::Result<File> {
    OpenOptions::new().write(true).create_new(true).mode(0o600).open(dir.join(name))
}

#[cfg(test)]
mod tests {
    use domain::limits::FULL_EXPORT_FILES_MAX;

    use std::cell::Cell;
    use std::path::Path;
    use std::sync::atomic::AtomicBool;

    use super::{FullExportError, Guard, Meter, TABLES, too_many, within_bounds};

    /// Chaque fichier porte bien la table de son nom.
    #[test]
    fn ac_p2_t13_each_file_reads_its_own_table() {
        for table in TABLES {
            let from = format!(" SELECT to_jsonb(t)::text FROM public.{} t", table.name);
            assert!(table.open.ends_with(&from), "{} : {}", table.name, table.open);
        }
    }

    #[test]
    fn ac_p2_t13_files_bound_is_exact() {
        assert!(within_bounds(FULL_EXPORT_FILES_MAX).is_ok());
        assert!(matches!(within_bounds(FULL_EXPORT_FILES_MAX + 1), Err(FullExportError::TooLarge)));
    }
    thread_local! {
        /// Ce que le disque d'essai dit avoir de libre, et combien de fois on le lui a demandé.
        static DISK: Cell<(u64, u32)> = const { Cell::new((0, 0)) };
    }

    fn disk(_: &Path) -> std::io::Result<u64> {
        let (free, asked) = DISK.get();
        DISK.set((free, asked + 1));
        Ok(free)
    }

    #[test]
    fn ac_p2_t13_one_hundred_unreadable_files_are_told_not_more() {
        assert!(!too_many(100) && too_many(101));
    }

    /// La place est relue tous les 64 Mio, avec ce qui va s'écrire ; la taille totale est bornée à l'octet près.
    #[test]
    fn ac_p2_t13_export_measures_the_disk_as_it_writes() {
        const MIN: u64 = domain::limits::FULL_EXPORT_FREE_MIN_BYTES;
        const STEP: usize = 64 * 1024 * 1024;
        let stop = AtomicBool::new(false);
        let mut meter =
            Meter { guard: Guard { stop: &stop, free: disk }, dir: Path::new("/"), written: 0, checked: None };
        DISK.set((MIN + 9, 0));
        assert!(matches!(meter.spend(10), Err(FullExportError::NoRoom)));
        assert_eq!(meter.written, 0);
        DISK.set((MIN + 10, 0));
        assert!(meter.spend(10).is_ok());
        DISK.set((0, 0));
        assert!(meter.spend(STEP - 11).is_ok());
        assert_eq!(DISK.get().1, 0, "pas encore 64 Mio");
        assert!(matches!(meter.spend(1), Err(FullExportError::NoRoom)));
        DISK.set((u64::MAX, 0));
        assert!(meter.spend(1).is_ok());
        assert_eq!(DISK.get().1, 1);
        meter.written = domain::limits::FULL_EXPORT_MAX_BYTES - 1;
        assert!(meter.spend(1).is_ok());
        assert!(matches!(meter.spend(1), Err(FullExportError::TooLarge)));
    }
}
