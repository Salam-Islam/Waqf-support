//! Effacement d'un contact (P2-T8b) : jeu de données inventé et vérification de l'invariant INV-7 (DATA_MODEL), que la
//! simulation (P2-T1) appellera aussi après chaque pas.
//!
//! Chaque donnée personnelle du jeu porte un marqueur : `nadia-…` pour la personne effacée, `karim-…` pour l'autre, qui
//! doit rester. `personal_data_left` cherche un marqueur dans **toutes** les colonnes de **toutes** les tables du
//! schéma `public` (tables à venir comprises) et dans le journal d'audit, puis dans les fichiers du stockage.

use std::path::Path;

use sqlx::PgPool;

pub const ADMIN: &str = "0190a8f0-0000-7000-8000-0000000000a1";
pub const NADIA: &str = "0190a8f0-0000-7000-8000-0000000000c1";
pub const KARIM: &str = "0190a8f0-0000-7000-8000-0000000000c2";
/// Conversations de Nadia et de Karim.
pub const NADIA_CONV: &str = "0190a8f0-0000-7000-8000-0000000000d1";
pub const KARIM_CONV: &str = "0190a8f0-0000-7000-8000-0000000000d2";
/// Empreintes des contenus rangés (fichiers du stockage) : brut de Nadia (01), refusé de Nadia (02), pièce jointe de
/// Nadia (a1) et sa copie (a2), pièce jointe partagée avec Karim (a3), brut de Karim (04), fichier joint à la réponse (f1).
pub const SHAS: [&str; 7] = ["01", "02", "a1", "a2", "a3", "04", "f1"];

/// Nadia : fiche complète, deux adresses (dont une non vérifiée), une demande avec un message reçu, une réponse, une
/// note, un brouillon, un brouillon de l'IA, un fichier joint, une pièce jointe (et sa copie), métadonnées email, outbox et registre d'envoi ;
/// un brut refusé de son adresse ; une idée dans une liste sans demande, avec son adresse ; un message écrit par elle dans la demande de Karim. Karim : même chose, en plus court.
pub const SEED: &str = "
INSERT INTO agents (id, email, display_name, role) VALUES ('0190a8f0-0000-7000-8000-0000000000a1', 'admin@example.org', 'Admin', 'admin');
INSERT INTO contacts (id, display_name, notes, mosque_ref, unverified_email) VALUES
  ('0190a8f0-0000-7000-8000-0000000000c1', 'nadia-nom', 'nadia-note', 'nadia-mosquee', 'nadia-pro@example.org'),
  ('0190a8f0-0000-7000-8000-0000000000c2', 'karim-nom', 'karim-note', NULL, NULL);
INSERT INTO contact_emails (email, contact_id) VALUES ('nadia-perso@example.net', '0190a8f0-0000-7000-8000-0000000000c1'),
  ('karim-perso@example.net', '0190a8f0-0000-7000-8000-0000000000c2');
INSERT INTO mailboxes (id, address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
  VALUES ('0190a8f0-0000-7000-8000-0000000000b1', 'support@example.org', 'example.org', 'imap', 993, 'smtp', 465, 'mailbox-support');
INSERT INTO conversations (id, contact_id, mailbox_id, channel, status, status_since, subject, attributes) VALUES
  ('0190a8f0-0000-7000-8000-0000000000d1', '0190a8f0-0000-7000-8000-0000000000c1', '0190a8f0-0000-7000-8000-0000000000b1',
   'email', 'open', now(), 'nadia-sujet', '{\"ville\": \"nadia-ville\"}'),
  ('0190a8f0-0000-7000-8000-0000000000d2', '0190a8f0-0000-7000-8000-0000000000c2', '0190a8f0-0000-7000-8000-0000000000b1',
   'email', 'open', now(), 'karim-sujet', '{}');
INSERT INTO bot_answers (conversation_id, rank, question, verified, value) VALUES
  ('0190a8f0-0000-7000-8000-0000000000d1', 1, 2, false, 'nadia-prenom'), ('0190a8f0-0000-7000-8000-0000000000d2', 1, 2, false, 'karim-prenom');
INSERT INTO bot_versions (number, origin, author_id, languages, texts, content_digest, record_digest, created_at)
  VALUES (7, 'publish', '0190a8f0-0000-7000-8000-0000000000a1', '{fr}', '{}', sha256('contenu-7'), sha256('version-7'), to_timestamp(0));
INSERT INTO bot_lists (id, name, created_at) VALUES ('0190a8f0-0000-7000-8000-000000000401', 'Idées', to_timestamp(0));
INSERT INTO bot_list_entries (id, list_id, bot_version, bot_at, locale, created_at, status_since) VALUES
  ('0190a8f0-0000-7000-8000-000000000411', '0190a8f0-0000-7000-8000-000000000401', 7, '1.3.0', 'fr', now(), now()),
  ('0190a8f0-0000-7000-8000-000000000412', '0190a8f0-0000-7000-8000-000000000401', 7, '1.3.0', 'fr', now(), now());
INSERT INTO bot_list_answers (entry_id, rank, question, is_email, value) VALUES
  ('0190a8f0-0000-7000-8000-000000000411', 1, 2, false, 'nadia-idee'), ('0190a8f0-0000-7000-8000-000000000411', 2, 3, true, 'nadia-perso@example.net'),
  ('0190a8f0-0000-7000-8000-000000000412', 1, 2, false, 'karim-idee'), ('0190a8f0-0000-7000-8000-000000000412', 2, 3, true, 'karim-perso@example.net');
UPDATE conversations SET confirmed_email = 'nadia-perso@example.net' WHERE id = '0190a8f0-0000-7000-8000-0000000000d1';
INSERT INTO inbound_emails (id, mailbox_id, folder, uid_validity, uid, status, raw_sha256, size_bytes) VALUES
  ('0190a8f0-0000-7000-8000-000000000101', '0190a8f0-0000-7000-8000-0000000000b1', 'inbox', 1, 1, 'stored', decode(repeat('01', 32), 'hex'), 100),
  ('0190a8f0-0000-7000-8000-000000000102', '0190a8f0-0000-7000-8000-0000000000b1', 'inbox', 1, 2, 'stored', decode(repeat('02', 32), 'hex'), 100),
  ('0190a8f0-0000-7000-8000-000000000104', '0190a8f0-0000-7000-8000-0000000000b1', 'inbox', 1, 4, 'stored', decode(repeat('04', 32), 'hex'), 100);
INSERT INTO messages (id, conversation_id, kind, author_contact_id, body_text, body_new_text, body_html_clean, raw_blob_sha256) VALUES
  ('0190a8f0-0000-7000-8000-0000000002e1', '0190a8f0-0000-7000-8000-0000000000d1', 'inbound', '0190a8f0-0000-7000-8000-0000000000c1',
   'nadia-texte', 'nadia-nouveau', '<p>nadia-html</p>', decode(repeat('01', 32), 'hex')),
  ('0190a8f0-0000-7000-8000-0000000002e4', '0190a8f0-0000-7000-8000-0000000000d2', 'inbound', '0190a8f0-0000-7000-8000-0000000000c2',
   'karim-texte', NULL, NULL, decode(repeat('04', 32), 'hex')),
  ('0190a8f0-0000-7000-8000-0000000002e8', '0190a8f0-0000-7000-8000-0000000000d2', 'inbound', '0190a8f0-0000-7000-8000-0000000000c1',
   'nadia-chez-karim', NULL, NULL, NULL);
INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery) VALUES
  ('0190a8f0-0000-7000-8000-0000000002f1', '0190a8f0-0000-7000-8000-0000000000d1', 'public_reply', '0190a8f0-0000-7000-8000-0000000000a1', 'nadia-reponse', 'sent'),
  ('0190a8f0-0000-7000-8000-0000000002f2', '0190a8f0-0000-7000-8000-0000000000d1', 'internal_note', '0190a8f0-0000-7000-8000-0000000000a1', 'nadia-dans-la-note', 'none'),
  ('0190a8f0-0000-7000-8000-0000000002f4', '0190a8f0-0000-7000-8000-0000000000d2', 'public_reply', '0190a8f0-0000-7000-8000-0000000000a1', 'karim-reponse', 'sent');
INSERT INTO email_meta (message_id_pk, rfc_message_id, message_id_hash, raw_sha256, in_reply_to, references_ids, from_address,
                        to_addresses, auth_results, category) VALUES
  ('0190a8f0-0000-7000-8000-0000000002e1', '<nadia-id@example.net>', decode(repeat('e1', 32), 'hex'), decode(repeat('01', 32), 'hex'),
   '<nadia-avant@example.net>', '{<nadia-ref@example.net>}', 'nadia-perso@example.net', '{support@example.org}',
   '{\"smtp.mailfrom\": \"nadia-perso@example.net\"}', 'human'),
  ('0190a8f0-0000-7000-8000-0000000002e4', '<karim-id@example.net>', decode(repeat('e4', 32), 'hex'), decode(repeat('04', 32), 'hex'),
   NULL, '{}', 'karim-perso@example.net', '{support@example.org}', '{}', 'human');
INSERT INTO inbound_outcomes (inbound_id, outcome, refuse_reason, message_id, sender_sha256) VALUES
  ('0190a8f0-0000-7000-8000-000000000101', 'ingested', NULL, '0190a8f0-0000-7000-8000-0000000002e1', sha256(convert_to('nadia-perso@example.net', 'UTF8'))),
  ('0190a8f0-0000-7000-8000-000000000102', 'refused', 'too_many_parts', NULL, sha256(convert_to('nadia-pro@example.org', 'UTF8'))),
  ('0190a8f0-0000-7000-8000-000000000104', 'ingested', NULL, '0190a8f0-0000-7000-8000-0000000002e4', sha256(convert_to('karim-perso@example.net', 'UTF8')));
INSERT INTO attachments (message_id, blob_sha256, filename, sniffed_mime, size_bytes, scan, expires_at, rendered_sha256) VALUES
  ('0190a8f0-0000-7000-8000-0000000002e1', decode(repeat('a1', 32), 'hex'), 'nadia-photo.png', 'image/png', 10, 'clean', now() + interval '90 days', decode(repeat('a2', 32), 'hex')),
  ('0190a8f0-0000-7000-8000-0000000002e1', decode(repeat('a3', 32), 'hex'), 'nadia-commun.pdf', 'application/pdf', 10, 'clean', now() + interval '90 days', NULL),
  ('0190a8f0-0000-7000-8000-0000000002e4', decode(repeat('a3', 32), 'hex'), 'karim-commun.pdf', 'application/pdf', 10, 'clean', now() + interval '90 days', NULL);
INSERT INTO drafts (conversation_id, agent_id, body, base_version, updated_at) VALUES
  ('0190a8f0-0000-7000-8000-0000000000d1', '0190a8f0-0000-7000-8000-0000000000a1', 'nadia-brouillon', 0, now()),
  ('0190a8f0-0000-7000-8000-0000000000d2', '0190a8f0-0000-7000-8000-0000000000a1', 'karim-brouillon', 0, now());
INSERT INTO ai_runs (id, conversation_id, message_id, requested_by, requested_at, lang, started_at, finished_at, model, rules_version, proposal)
  SELECT id, conversation_id, message_id, '0190a8f0-0000-7000-8000-0000000000a1', now(), 'fr', now(), now(), 'm', 1, 'answer' FROM (VALUES
    ('0190a8f0-0000-7000-8000-000000000501'::uuid, '0190a8f0-0000-7000-8000-0000000000d1'::uuid, '0190a8f0-0000-7000-8000-0000000002e1'::uuid),
    ('0190a8f0-0000-7000-8000-000000000502', '0190a8f0-0000-7000-8000-0000000000d2', '0190a8f0-0000-7000-8000-0000000002e8'),
    ('0190a8f0-0000-7000-8000-000000000503', '0190a8f0-0000-7000-8000-0000000000d2', '0190a8f0-0000-7000-8000-0000000002e4')) AS run (id, conversation_id, message_id);
INSERT INTO ai_drafts (run_id, body) VALUES ('0190a8f0-0000-7000-8000-000000000501', 'nadia-ia'),
  ('0190a8f0-0000-7000-8000-000000000502', 'nadia-ia-chez-karim'), ('0190a8f0-0000-7000-8000-000000000503', 'karim-ia');
INSERT INTO ai_texts (kind, conversation_id, message_id, requested_by, requested_at, lang, started_at, finished_at, model, rules_version, body)
  SELECT kind, conversation_id, message_id, '0190a8f0-0000-7000-8000-0000000000a1', now(), 'en', now(), now(), 'm', 1, body FROM (VALUES
    ('0190a8f0-0000-7000-8000-0000000000d1'::uuid, '0190a8f0-0000-7000-8000-0000000002e1'::uuid, 'message', 'nadia-traduite'),
    ('0190a8f0-0000-7000-8000-0000000000d2', '0190a8f0-0000-7000-8000-0000000002e8', 'message', 'nadia-traduite-chez-karim'),
    ('0190a8f0-0000-7000-8000-0000000000d2', '0190a8f0-0000-7000-8000-0000000002e4', 'message', 'karim-traduite'),
    ('0190a8f0-0000-7000-8000-0000000000d2', '0190a8f0-0000-7000-8000-0000000002e4', 'summary', 'nadia-resumee-chez-karim')) AS text (conversation_id, message_id, kind, body);
INSERT INTO ai_tags (conversation_id, message_id, started_at, finished_at, calls, input_used, output_used, model, rules_version) VALUES
  ('0190a8f0-0000-7000-8000-0000000000d1', '0190a8f0-0000-7000-8000-0000000002e1', now(), now(), 1, 1, 1, 'm', 1),
  ('0190a8f0-0000-7000-8000-0000000000d2', '0190a8f0-0000-7000-8000-0000000002e4', now(), now(), 1, 1, 1, 'm', 1);
INSERT INTO reply_files (conversation_id, agent_id, message_id, blob_sha256, filename, sniffed_mime, size_bytes, created_at) VALUES
  ('0190a8f0-0000-7000-8000-0000000000d1', '0190a8f0-0000-7000-8000-0000000000a1', '0190a8f0-0000-7000-8000-0000000002f1',
   decode(repeat('f1', 32), 'hex'), 'nadia-facture.pdf', 'application/pdf', 10, now());
INSERT INTO outbox (id, kind, idempotency_key, payload, message_id, recipient, sent_at) VALUES
  ('0190a8f0-0000-7000-8000-0000000003a1', 'send_email', 'send_email:f1', '{\"to\": \"nadia-perso@example.net\"}', '0190a8f0-0000-7000-8000-0000000002f1', 'nadia-perso@example.net', now()),
  ('0190a8f0-0000-7000-8000-0000000003a4', 'send_email', 'send_email:f4', '{}', '0190a8f0-0000-7000-8000-0000000002f4', 'karim-perso@example.net', now());
INSERT INTO outbound_emails (outbox_id, message_id, recipient, raw_sha256, size_bytes, attempt, handed_at) VALUES
  ('0190a8f0-0000-7000-8000-0000000003a1', '0190a8f0-0000-7000-8000-0000000002f1', 'nadia-perso@example.net', decode(repeat('bb', 32), 'hex'), 10, 1, now()),
  ('0190a8f0-0000-7000-8000-0000000003a4', '0190a8f0-0000-7000-8000-0000000002f4', 'karim-perso@example.net', decode(repeat('cc', 32), 'hex'), 10, 1, now());
";

/// La capacité de la commande du serveur `app contact-export` (P2-T8b3), pour les tests de l'export.
#[must_use]
pub fn export_capability() -> domain::authz::CanExportPerson {
    domain::authz::CanExportPerson::for_server_command()
}

/// La capacité de la commande du serveur `app import-all` (P2-T13c), pour les tests de l'import.
#[must_use]
pub fn import_capability() -> domain::authz::CanImportEverything {
    domain::authz::CanImportEverything::for_server_command()
}

/// La capacité de la commande du serveur `app articles-import` (P4-T3a), au nom de ce compte, pour les tests de l'import.
#[must_use]
pub fn content_capability(agent: domain::AgentId) -> domain::authz::CanImportContent {
    domain::authz::CanImportContent::for_server_command(agent)
}

/// La capacité de la tâche `effacement`, pour les tests de `store`.
#[must_use]
pub fn replay_capability() -> domain::authz::CanErasePerson {
    domain::authz::CanErasePerson::for_erasure_replay()
}

/// La capacité de la tâche `anonymisation` (P2-T8b5), pour les tests de `store`.
#[must_use]
pub fn age_capability() -> domain::authz::CanErasePerson {
    domain::authz::CanErasePerson::for_aged_requests()
}

/// Jeton de la session complète de l'administrateur, et jeton de sa ré-authentification pour l'effacement.
pub const ADMIN_SESSION: [u8; 32] = [0xa1; 32];
pub const ERASE_TOKEN: [u8; 32] = [0xe1; 32];

/// L'administrateur vient de se ré-authentifier pour effacer `contact` (`at`, en microsecondes) : sa session
/// complète porte le jeton `ERASE_TOKEN` pour ce geste (`store::sessions::ReauthPurpose::ErasePerson`).
pub async fn reauthenticate_admin(pool: &PgPool, contact: &str, at: i64) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO sessions (id_hash, agent_id, created_at, last_seen_at, expires_at, kind, reauth_at, reauth_token_hash)
         SELECT sha256($1), $2::uuid, t, t, t + interval '1 day', 'full', t, 
                sha256('waqf:reauth:erase_person:'::bytea || uuid_send($5::uuid) || $3)
         FROM (SELECT 'epoch'::timestamptz + $4 * interval '1 microsecond' AS t) AS now
         ON CONFLICT (id_hash) DO UPDATE SET reauth_at = EXCLUDED.reauth_at, reauth_token_hash = EXCLUDED.reauth_token_hash",
    )
    .bind(ADMIN_SESSION.as_slice())
    .bind(ADMIN)
    .bind(ERASE_TOKEN.as_slice())
    .bind(at)
    .bind(contact)
    .execute(pool)
    .await
    .map(drop)
}

/// Le jeu de données dans une base neuve.
pub async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(SEED).execute(pool).await.map(drop)
}

/// Contenu d'un fichier du jeu, tel qu'il est rangé : il porte le marqueur de son propriétaire.
#[must_use]
pub fn content(sha: &str) -> String {
    let owner = if matches!(sha, "04" | "a3") { "karim" } else { "nadia" };
    format!("{owner}-fichier-{sha}")
}

/// Range chaque fichier du jeu sous son empreinte du jeu (`<dir>/sha256/ab/cd/<64 hex>`, la forme du stockage).
pub fn store_files(dir: &Path) -> std::io::Result<()> {
    for sha in SHAS {
        let hex = sha.repeat(32);
        let folder = dir.join("sha256").join(hex.get(..2).unwrap_or_default()).join(hex.get(2..4).unwrap_or_default());
        std::fs::create_dir_all(&folder)?;
        std::fs::write(folder.join(&hex), content(sha))?;
    }
    Ok(())
}

/// INV-7 : où le marqueur `marker` se trouve encore, en base (`schéma.table`) et dans les fichiers sous `dir` (chemin
/// relatif). Vide : plus aucune trace. Toutes les tables de `public` et le journal d'audit sont lus, ligne entière ; la
/// casse est ignorée, en base comme dans les fichiers.
pub async fn personal_data_left(pool: &PgPool, dir: Option<&Path>, marker: &str) -> Result<Vec<String>, sqlx::Error> {
    let mut found: Vec<String> = sqlx::query_scalar(
        "SELECT n.nspname || '.' || c.relname FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE c.relkind = 'r' AND n.nspname IN ('public', 'audit')
           AND strpos(lower(query_to_xml(format('SELECT to_jsonb(t)::text FROM %I.%I AS t', n.nspname, c.relname), true, false, '')::text),
                      lower($1)) > 0
         ORDER BY 1",
    )
    .bind(marker)
    .fetch_all(pool)
    .await?;
    if let Some(dir) = dir {
        files_with(dir, dir, &marker.to_lowercase(), &mut found).map_err(sqlx::Error::Io)?;
    }
    Ok(found)
}

fn files_with(root: &Path, dir: &Path, marker: &str, found: &mut Vec<String>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            files_with(root, &path, marker, found)?;
        } else if String::from_utf8_lossy(&std::fs::read(&path)?).to_lowercase().contains(marker) {
            found.push(path.strip_prefix(root).unwrap_or(&path).display().to_string());
        }
    }
    Ok(())
}
