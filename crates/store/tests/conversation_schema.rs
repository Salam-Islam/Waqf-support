//! Schéma des contacts, conversations, messages, événements et outbox (P0-T5b).

mod common;

use std::collections::BTreeSet;

use common::{CHECK_VIOLATION, INSUFFICIENT_PRIVILEGE, as_role, sqlstate};
use domain::limits;
use sqlx::PgPool;

/// Tables créées par P0-T5b.
const TABLES: [&str; 8] = [
    "contacts",
    "contact_emails",
    "mailboxes",
    "conversations",
    "messages",
    "conversation_events",
    "outbox",
    "outbound_emails",
];

async fn insert_agent_and_contact(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO agents (email, display_name, role) VALUES ('agent@example.org', 'Agent', 'agent')")
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO contacts (display_name) VALUES ('Contact')").execute(pool).await?;
    Ok(())
}

#[tokio::test]
async fn ac_p0_t5b_events_append_only() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    for table in TABLES {
        let owner: String =
            sqlx::query_scalar("SELECT tableowner::text FROM pg_tables WHERE schemaname = 'public' AND tablename = $1")
                .bind(table)
                .fetch_one(&pool)
                .await?;
        assert_eq!(owner, "migrator", "propriétaire de {table}");
    }

    let mut conn = pool.acquire().await?;
    let denied = Some(INSUFFICIENT_PRIVILEGE.to_string());

    // app_rw ouvre une conversation (numéro tiré de la séquence) et ajoute un événement…
    let writes = [
        "INSERT INTO contacts (display_name) VALUES ('Contact')",
        "INSERT INTO conversations (contact_id, channel, status, status_since) SELECT id, 'email', 'open', now() FROM contacts",
        "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind)
         SELECT id, 'ConversationOpened', '{}', 'system' FROM conversations",
        "SELECT * FROM conversation_events",
        "UPDATE conversations SET status = 'pending', version = version + 1",
    ];
    for sql in writes {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, None, "app_rw : {sql}");
    }
    // … mais le journal ne se réécrit ni ne s'efface, et aucune conversation ni aucun message ne se supprime.
    for sql in [
        "UPDATE conversation_events SET type = 'falsifié'",
        "DELETE FROM conversation_events",
        "TRUNCATE conversation_events",
        "DELETE FROM conversations",
        "DELETE FROM messages",
        "DELETE FROM contacts",
        // Numéro toujours tiré de la séquence, jamais choisi ni changé ; nature et auteurs d'un message immuables.
        "INSERT INTO conversations (number, contact_id, channel, status, status_since) SELECT 7, id, 'email', 'open', now() FROM contacts",
        "UPDATE conversations SET number = 7",
        "UPDATE messages SET kind = 'public_reply'",
        "UPDATE messages SET author_agent_id = NULL",
    ] {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, denied, "app_rw : {sql}");
    }

    // app_ro (rapports) lit le journal et une liste blanche de colonnes des conversations : aucune donnée personnelle.
    assert_eq!(as_role(&mut conn, "app_ro", "SELECT * FROM conversation_events").await?, None);
    assert_eq!(as_role(&mut conn, "app_ro", "SELECT number, status, created_at FROM conversations").await?, None);
    for sql in [
        "SELECT subject FROM conversations",
        "SELECT attributes FROM conversations",
        "SELECT * FROM conversations",
        "SELECT * FROM contacts",
        "SELECT * FROM contact_emails",
        "SELECT * FROM messages",
        "SELECT * FROM outbox",
        "SELECT * FROM mailboxes",
    ] {
        assert_eq!(as_role(&mut conn, "app_ro", sql).await?, denied, "app_ro : {sql}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p0_t5b_status_author_constraints() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    insert_agent_and_contact(&pool).await?;
    let insert = "INSERT INTO conversations (contact_id, channel, status, status_since, snoozed_until, status_by_kind, status_by_agent)
                  SELECT c.id, 'email', $1::conv_status, now(), CASE WHEN $2 THEN now() + interval '1 day' END, $3,
                         CASE WHEN $4 THEN a.id END
                  FROM contacts c, agents a";
    // (statut, date de réveil ?, auteur du statut, agent renseigné ?, accepté ?)
    let cases: [(&str, bool, Option<&str>, bool, bool); 16] = [
        ("open", false, None, false, true),
        ("pending", false, None, false, true),
        ("closed", false, None, false, true),
        ("snoozed", true, None, false, true),
        ("resolved", false, Some("system"), false, true),
        ("resolved", false, Some("agent"), true, true),
        ("spam", false, Some("system"), false, true),
        ("spam", false, Some("agent"), true, true),
        // Mise en attente si et seulement si une date de réveil existe.
        ("snoozed", false, None, false, false),
        ("open", true, None, false, false),
        // Auteur connu si et seulement si Resolved ou Spam.
        ("resolved", false, None, false, false),
        ("spam", false, None, false, false),
        ("open", false, Some("system"), false, false),
        ("closed", false, Some("agent"), true, false),
        // Un agent seulement si l'auteur est un agent, et alors obligatoirement.
        ("resolved", false, Some("system"), true, false),
        ("resolved", false, Some("agent"), false, false),
    ];
    for (status, snoozed, kind, by_agent, accepted) in cases {
        let result = sqlx::query(insert).bind(status).bind(snoozed).bind(kind).bind(by_agent).execute(&pool).await;
        let expected = if accepted { None } else { Some(CHECK_VIOLATION.to_string()) };
        assert_eq!(sqlstate(result)?, expected, "{status}, réveil {snoozed}, auteur {kind:?}, agent {by_agent}");
    }
    // Seuls « agent » et « system » sont des auteurs possibles.
    let result = sqlx::query(insert).bind("resolved").bind(false).bind("bot").bind(false).execute(&pool).await;
    assert_eq!(sqlstate(result)?, Some(CHECK_VIOLATION.to_string()));
    Ok(())
}

/// Matrice exacte des droits du schéma `public` (hors propriétaire) : tout droit absent ou en trop fait échouer le test.
/// Une migration qui ajoute un objet ou un droit met cette matrice à jour, donc la fait relire.
#[tokio::test]
async fn ac_p0_t5b_grants_match_matrix() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    // (bénéficiaire, objet, privilèges) sur le schéma, les tables et les séquences.
    let objects: [(&str, &str, &str); 22] = [
        ("PUBLIC", "schema:public", "USAGE"),
        ("app_rw", "schema:public", "USAGE"),
        ("app_ro", "schema:public", "USAGE"),
        ("migrator", "schema:public", "CREATE USAGE"),
        ("app_rw", "agents", "INSERT SELECT UPDATE"),
        ("app_ro", "agents", "SELECT"),
        ("app_rw", "agent_invitations", "DELETE INSERT SELECT"),
        ("app_rw", "agent_passkeys", "DELETE INSERT SELECT"),
        ("app_rw", "agent_recovery_codes", "DELETE INSERT SELECT"),
        ("app_rw", "sessions", "DELETE INSERT SELECT"),
        ("app_rw", "teams", "DELETE INSERT SELECT UPDATE"),
        ("app_ro", "teams", "SELECT"),
        ("app_rw", "team_members", "DELETE INSERT SELECT UPDATE"),
        ("app_ro", "team_members", "SELECT"),
        ("app_rw", "settings", "DELETE INSERT SELECT UPDATE"),
        ("app_ro", "settings", "SELECT"),
        ("app_rw", "contacts", "INSERT SELECT UPDATE"),
        ("app_rw", "contact_emails", "DELETE INSERT SELECT UPDATE"),
        ("app_rw", "mailboxes", "SELECT"),
        ("app_rw", "outbox", "INSERT SELECT UPDATE"),
        ("app_rw", "conversation_number_seq", "USAGE"),
        ("app_ro", "conversation_events", "SELECT"),
    ];
    let more_objects: [(&str, &str, &str); 100] = [
        // Dernière réponse partie de chaque boîte (P2-T56e, 0217) : écrite par un déclencheur, sous le rôle de l'appelant.
        ("app_rw", "mailbox_last_sent", "INSERT SELECT"),
        ("app_ro", "mailbox_last_sent", "SELECT"),
        // Le premier serveur de chaque secret (P2-T38c, 0193) : ajouté, jamais changé ni supprimé.
        ("app_rw", "mailbox_servers", "INSERT SELECT"),
        // Centre d'aide (P4-T1b, 0096) : rien ne se supprime, une version publiée s'ajoute et ne se modifie jamais.
        ("app_rw", "kb_collections", "INSERT SELECT"),
        ("app_rw", "bulletins", "INSERT SELECT"),
        ("app_rw", "bulletin_texts", "DELETE INSERT SELECT"),
        ("app_rw", "bulletin_products", "DELETE INSERT SELECT"),
        ("app_rw", "bulletin_answered", "SELECT"),
        ("app_rw", "bulletin_waiting", "SELECT"),
        ("app_rw", "articles", "INSERT SELECT"),
        ("app_rw", "article_versions", "INSERT SELECT"),
        // Images d'un article (P4-T1e, 0107) : effacées si aucune version ne les cite ; le lien avec une version est figé.
        ("app_rw", "article_images", "DELETE INSERT SELECT"),
        ("app_rw", "article_version_images", "INSERT SELECT"),
        // Anciennes adresses (P4-T3b, 0177) : ajoutées par l'import, jamais modifiées.
        ("app_rw", "redirects", "INSERT SELECT"),
        // Avis des visiteurs (P4-T2c, 0116) : ajoutés et effacés (plafond, 180 jours), jamais modifiés.
        ("app_rw", "article_feedback", "DELETE INSERT SELECT"),
        // Droits en plus d'un agent (P5-T14b, 0049) : donnés et retirés, jamais modifiés.
        ("app_rw", "agent_grants", "DELETE INSERT SELECT"),
        // Bot (P5-T3a, 0040) : versions en ajout seul, pointeur unique jamais créé ni supprimé par l'application,
        // changements en attente sur une ligne, gestes vidés à la mise en ligne.
        ("app_rw", "bot_versions", "INSERT SELECT"),
        // Images d'une version (P5-T15f, 0143) : le lien ne part qu'avec le caviardage.
        ("app_rw", "bot_version_images", "DELETE INSERT SELECT"),
        ("app_rw", "bot_live", "SELECT"),
        ("app_rw", "bot_draft", "INSERT SELECT"),
        ("app_rw", "bot_draft_ops", "DELETE INSERT SELECT"),
        // Blocs déplacés à la main (P5-T7, 0149).
        ("app_rw", "bot_layout", "DELETE INSERT SELECT"),
        // Notes de l'équipe sur les blocs (P5-T7, 0196).
        ("app_rw", "bot_notes", "DELETE INSERT SELECT"),
        // Présence dans l'éditeur du bot (P5-T12, 0202).
        ("app_rw", "bot_presence", "DELETE INSERT SELECT"),
        // Service d'IA extérieur (P6-T11, 0197) : retiré quand il est oublié ou que son adresse change.
        ("app_rw", "ai_service", "DELETE INSERT SELECT"),
        // Essais de l'IA (P6-T7, 0201) : demandés, pris, finis, puis oubliés. Rien pour `app_ro`.
        ("app_rw", "ai_sandbox", "DELETE INSERT SELECT"),
        // Phrases de « Demander » lues par l'IA (P1-T25b, 0216) : leur dépense seulement.
        ("app_rw", "ai_orders", "DELETE INSERT SELECT"),
        // Écarts d'un retour arrière (P5-T3b4b, 0046) : remplacés à chaque retour.
        ("app_rw", "bot_discarded", "DELETE INSERT SELECT"),
        // Accords d'une deuxième personne (P5-T3c, 0135) : effacés à chaque version ; qui a invité ou promu qui, ajout seul.
        ("app_rw", "bot_approvals", "DELETE INSERT SELECT"),
        ("app_rw", "agent_sponsors", "INSERT SELECT"),
        // Réponses données au bot (P5-T15d, 0142) : jamais modifiées ; suppression limitée à un contact effacé. Rien pour `app_ro`.
        ("app_rw", "bot_answers", "DELETE INSERT SELECT"),
        // Signalements du bot (P5-T5d, 0148) : seule la suite donnée s'écrit ensuite ; supprimés un an après.
        ("app_rw", "bot_reports", "DELETE INSERT SELECT"),
        // Revues du bot (P5-T8b3b, 0160) : ajout seul. Rien pour `app_ro`.
        ("app_rw", "bot_reviews", "INSERT SELECT"),
        // Chiffres du bot (P5-T8a, 0151) : seul le nombre se modifie ; oubliés après 25 mois. Rien pour `app_ro`.
        ("app_rw", "bot_stats_daily", "DELETE INSERT SELECT"),
        // Listes sans demande (P5-T16a, 0145) : une liste s'archive, jamais supprimée ; une réponse ne se modifie pas.
        ("app_rw", "bot_lists", "INSERT SELECT"),
        ("app_rw", "bot_list_entries", "DELETE INSERT SELECT"),
        ("app_rw", "bot_list_answers", "DELETE INSERT SELECT"),
        // Brouillons (P1-T12f, 0038) : écrits, remplacés, lus et effacés par l'application seule.
        ("app_rw", "drafts", "DELETE INSERT SELECT"),
        // Passages de l'IA (P6-T5b2, 0161) : demandés, pris, finis, puis oubliés. Rien pour `app_ro` (brouillon : donnée personnelle).
        ("app_rw", "ai_runs", "DELETE INSERT SELECT"),
        ("app_rw", "ai_drafts", "DELETE INSERT SELECT"),
        // Traductions de l'IA (P6-T3, 0205) : comme un passage.
        ("app_rw", "ai_texts", "DELETE INSERT SELECT"),
        // Étiquettes proposées par l'IA (P6-T4, 0219) : comme un passage.
        ("app_rw", "ai_tags", "DELETE INSERT SELECT"),
        ("app_rw", "ai_run_sources", "INSERT SELECT"),
        ("app_rw", "reply_actions", "INSERT SELECT"),
        // Bibliothèque de réponses (P1-T12b, 0037) : une réponse s'ajoute et s'archive, une révision s'ajoute (immuable).
        ("app_rw", "responses", "INSERT SELECT"),
        ("app_rw", "response_revisions", "INSERT SELECT"),
        // Captures d'une réponse type (P1-T21f6, 0218).
        ("app_rw", "response_images", "DELETE INSERT SELECT"),
        // Réglages de l'équipe (P1-T21f2, 0054) : une ligne unique, lue ; seule la langue d'origine se modifie.
        ("app_rw", "team_settings", "SELECT"),
        // Réglages changés depuis l'application (P2-T8a, 0110) : une ligne unique, lue ; tout s'y modifie sauf sa clé.
        ("app_rw", "service_settings", "SELECT"),
        // Tableau des droits (P2-T39, 0186) : une ligne unique, lue ; tout s'y modifie sauf sa clé.
        ("app_rw", "role_rights", "SELECT"),
        // Règles de répartition (P1-T13e, 0123 ; P1-T13f, 0125) : une règle s'ajoute et se coupe, jamais supprimée ; ses parts
        // sont remplacées à chaque enregistrement.
        ("app_rw", "routing_rules", "INSERT SELECT"),
        ("app_rw", "routing_shares", "DELETE INSERT SELECT"),
        // Tags (P1-T11b, 0019) : le catalogue s'ajoute et s'archive (jamais de DELETE) ; les tags d'une conversation s'ajoutent et se retirent.
        ("app_rw", "tags", "INSERT SELECT"),
        ("app_ro", "tags", "SELECT"),
        ("app_rw", "conversation_tags", "DELETE INSERT SELECT"),
        ("app_ro", "conversation_tags", "SELECT"),
        // Propositions d'étiquettes (P2-T26b, 0119) : ajoutées, lues, supprimées une fois décidées ; jamais modifiées.
        ("app_rw", "tag_proposals", "DELETE INSERT SELECT"),
        ("app_ro", "tag_proposals", "SELECT"),
        // Catalogue (P2-T33, 0126) : jamais de DELETE ; la sorte et le code ne changent pas.
        ("app_rw", "catalogue_items", "INSERT SELECT"),
        ("app_ro", "catalogue_items", "SELECT"),
        // Défis du formulaire de contact déjà utilisés (P3-T1a, 0097) : inscrits, oubliés après échéance, jamais modifiés.
        ("app_rw", "contact_form_challenges", "DELETE INSERT SELECT"),
        // Réponses du formulaire gardées pour une relance (P3-T1b, 0100) : inscrites, lues, oubliées ; jamais modifiées.
        ("app_rw", "contact_form_replies", "DELETE INSERT SELECT"),
        // Jetons de suivi (P3-T1c, 0104) : inscrits et lus ; révoqués ; oubliés une fois échus ou révoqués (P3-T1d2, 0111).
        ("app_rw", "tracking_tokens", "DELETE INSERT SELECT"),
        // Présence (P1-T11c, 0052) : battement (ajout ou remplacement de `kind` et `expires_at`), effacement des expirées.
        ("app_rw", "presence", "DELETE INSERT SELECT"),
        ("app_ro", "presence", "SELECT"),
        // Mentions d'une note (P1-T10b, 0058) : écrites avec la note, lues ; seule `seen_at` se modifie.
        ("app_rw", "note_mentions", "INSERT SELECT"),
        ("app_ro", "note_mentions", "SELECT"),
        // Pièces jointes (P1-T7a, 0022) : rangées et lues ; seule la purge modifie une ligne (colonne `purged_at`).
        // Effacement d'un contact (P2-T8b, 0091) : suppression limitée par `erasure_guard` aux pièces d'un contact effacé.
        ("app_rw", "attachments", "DELETE SELECT"),
        // Fichiers joints à une réponse (P1-T7d1, 0060) : joints (colonnes listées), lus et retirés.
        ("app_rw", "reply_files", "DELETE SELECT"),
        // Contenus de fichiers joints à vérifier (P1-T7d2, 0061) : écrits à l'ajout ou par le déclencheur, lus et
        // effacés par la purge.
        ("app_rw", "reply_file_cleanups", "DELETE INSERT SELECT"),
        // Registre de réception (P1-T2, 0013) : inscrire et lire, jamais modifier ni supprimer.
        ("app_rw", "inbound_emails", "SELECT"),
        // Email reçu et issue de son traitement (P1-T5b, 0015) : écrits une fois.
        ("app_rw", "email_meta", "INSERT SELECT"),
        ("app_rw", "inbound_outcomes", "INSERT SELECT"),
        // Débuts de traitement (P1-T18c, 0029) : comptés et oubliés, jamais supprimés.
        ("app_rw", "inbound_starts", "INSERT SELECT"),
        // File des emails à traiter (audit du 22 déc. 2026, 0093) : tenue par déclencheurs, avec les droits de l'appelant.
        ("app_rw", "inbound_queue", "DELETE INSERT SELECT"),
        // Sondes de l'email canari (P2-T17, 0030) : inscrites, marquées vues, les anciennes supprimées.
        ("app_rw", "canary_probes", "DELETE SELECT"),
        // Relevé des empreintes d'audit parties (P2-T18, 0031) : ajouté et relu, jamais modifié ni supprimé.
        ("app_rw", "audit_anchors", "SELECT"),
        ("app_ro", "audit_anchors", "SELECT"),
        // Rapprochement des boîtes (P2-T10b, 0066) : rapports ajoutés, purgés après 90 jours ;
        // les écarts partent avec leur rapport (ON DELETE CASCADE).
        ("app_rw", "reconcile_reports", "DELETE INSERT SELECT"),
        ("app_ro", "reconcile_reports", "SELECT"),
        ("app_rw", "reconcile_gaps", "INSERT SELECT"),
        ("app_rw", "reconcile_pending", "INSERT SELECT"),
        // Copies déjà connues relevées sous un autre UID (P2-T10b, 0067) : inscrites et lues, jamais modifiées.
        ("app_rw", "inbound_copies", "INSERT SELECT"),
        // Bruts purgés (G7, 0027) : écrits par l'effacement d'un contact ; pour `app_rw`, seulement un brut d'un contact
        // effacé (0091, `erasure_guard`).
        ("app_rw", "inbound_purges", "INSERT SELECT"),
        // Registre des contacts effacés et contenus à supprimer (P2-T8b, 0091) ; rien pour `app_ro`.
        ("app_rw", "contact_erasures", "INSERT SELECT"),
        ("app_rw", "full_exports", "INSERT SELECT"),
        ("app_rw", "erasure_blobs", "DELETE INSERT SELECT"),
        // Empreintes des bruts effacés (P2-T8b1-suite, 0094) : boîte IMAP relue après une restauration.
        ("app_rw", "erased_raws", "INSERT SELECT"),
        // Fiches liées à effacer à la suite d'un effacement (P2-T8b1-suite, 0094).
        ("app_rw", "erasure_followups", "DELETE INSERT SELECT"),
        ("app_ro", "inbound_purges", "SELECT"),
        ("app_rw", "conversation_events", "INSERT SELECT"),
        ("app_rw", "conversations", "SELECT"),
        ("app_rw", "messages", "INSERT SELECT"),
        // Remises au serveur de courrier (G4, 0026) : registre en ajout seul.
        ("app_rw", "outbound_emails", "INSERT SELECT"),
        // Schéma audit (P0-T6a), possédé par audit_owner.
        ("audit_writer", "schema:audit", "USAGE"),
        ("app_rw", "schema:audit", "USAGE"),
        ("app_ro", "schema:audit", "USAGE"),
        ("audit_writer", "audit_log", "INSERT SELECT"),
        ("app_ro", "audit_log", "SELECT"),
        ("audit_writer", "chain_lock", "SELECT UPDATE"),
    ];
    // Colonnes des conversations, sans `subject` ni `attributes` (données personnelles).
    let reportable = "id number contact_id mailbox_id channel status status_since snoozed_until status_by_kind status_by_agent \
        priority assignee_id team_id language product topic bot_path bot_version bot_from first_response_due_at resolution_due_at \
        first_responded_at previous_conversation_id merged_into bulletin_id version created_at updated_at";
    let mutable = "contact_id mailbox_id subject status status_since snoozed_until status_by_kind status_by_agent priority \
        assignee_id team_id language product topic attributes bot_path first_response_due_at resolution_due_at \
        first_responded_at previous_conversation_id merged_into bulletin_id version updated_at";
    // (bénéficiaire, table, privilège, colonnes) : droits par colonne.
    let inbound_insert = "mailbox_id folder uid_validity uid status reject_reason raw_sha256 size_bytes";
    let columns: [(&str, &str, &str, String); 70] = [
        ("app_rw", "mailbox_last_sent", "UPDATE", "sent_at".to_string()),
        // Un jeton de suivi (P3-T1c, 0104) ne se modifie que pour être révoqué.
        ("app_rw", "tracking_tokens", "UPDATE", "revoked_at".to_string()),
        // Titres et ordre d'une collection (P4-T1c, 0099) : son adresse est fixe.
        ("app_rw", "kb_collections", "UPDATE", "titles position revision".to_string()),
        ("app_rw", "bulletins", "UPDATE", "severity status symptoms lasts_hours published_at ends_at resolved_at revision".to_string()),
        ("app_rw", "bulletin_texts", "UPDATE", "title message workaround".to_string()),
        // Copie de travail d'un article (P4-T1b, 0096 ; métadonnées et adresse, 0099) : ni la langue ni le groupe.
        (
            "app_rw",
            "articles",
            "UPDATE",
            "title body_md source_version author_id status live_version revision updated_at products platforms \
                app_version_range authority valid_from valid_until last_reviewed_at slug collection_id"
                .to_string(),
        ),
        // Une image reçoit sa copie ou son refus (P4-T1e, 0107) : ni son auteur ni sa date ne changent.
        ("app_rw", "article_images", "UPDATE", "state source png width height refusal attempts settled_at".to_string()),
        // Ouvrir la demande marque ses mentions lues (P1-T10c, 0059) : seule `seen_at` change.
        ("app_rw", "note_mentions", "UPDATE", "seen_at".to_string()),
        // Un battement ne change que le type et l'échéance de la présence.
        ("app_rw", "presence", "UPDATE", "kind expires_at".to_string()),
        ("app_rw", "bot_live", "UPDATE", "version state changed_by changed_at stop_reason instance stopped_version stopped_by stopped_at".to_string()),
        (
            "app_rw",
            "bot_draft",
            "UPDATE",
            "format revision next_id next_flow base_version plan updated_by updated_at".to_string(),
        ),
        ("app_rw", "bot_draft_ops", "UPDATE", "previous".to_string()),
        (
            "app_rw",
            "role_rights",
            "UPDATE",
            "version agent_rights admin_rights wait_hours next_agent_rights next_admin_rights next_wait_hours next_at"
                .to_string(),
        ),
        ("app_rw", "bot_layout", "UPDATE", "x y".to_string()),
        ("app_rw", "bot_notes", "UPDATE", "text".to_string()),
        ("app_rw", "ai_orders", "UPDATE", "calls input_used output_used".to_string()),
        (
            "app_rw",
            "ai_sandbox",
            "UPDATE",
            "started_at finished_at calls input_used output_used model rules_version proposal reason failed_check masked question_cut body raw cards sent"
                .to_string(),
        ),
        ("app_rw", "bot_presence", "UPDATE", "flow block kind expires_at".to_string()),
        // Ni `id` ni `address`, auxquels la clé chiffrée est liée.
        (
            "app_rw",
            "ai_service",
            "UPDATE",
            "revision model key_version key_nonce key_sealed key_saved_at tested_at tries tries_since contract_at contract_by register_at register_by"
                .to_string(),
        ),
        ("app_rw", "bot_approvals", "UPDATE", "content_digest approved_at".to_string()),
        // Le déclencheur de 0140 n'admet que le caviardage d'une version qui n'est plus désignée.
        ("app_rw", "bot_versions", "UPDATE", "texts plan note redacted_at".to_string()),
        ("app_rw", "bot_reports", "UPDATE", "outcome settled_by settled_at".to_string()),
        ("app_rw", "bot_stats_daily", "UPDATE", "count".to_string()),
        ("app_rw", "bot_lists", "UPDATE", "name archived_at".to_string()),
        ("app_rw", "bot_list_entries", "UPDATE", "status status_since note revision merged_into conversation_id".to_string()),
        ("app_rw", "drafts", "UPDATE", "body base_version updated_at".to_string()),
        (
            "app_rw",
            "ai_runs",
            "UPDATE",
            "started_at finished_at calls input_used output_used model rules_version proposal reason question_cut"
                .to_string(),
        ),
        (
            "app_rw",
            "ai_texts",
            "UPDATE",
            "started_at finished_at calls input_used output_used model rules_version body reason source_cut numbers_differ read_mark"
                .to_string(),
        ),
        (
            "app_rw",
            "ai_tags",
            "UPDATE",
            "finished_at calls input_used output_used tag_id dismissed_at dismissed_by".to_string(),
        ),
        ("app_rw", "reply_actions", "UPDATE", "applied_at".to_string()),
        (
            "app_rw",
            "responses",
            "UPDATE",
            "title scope official owner_id verified_at archived_at action_tags action_assign action_status source_lang to_review after_action"
                .to_string(),
        ),
        ("app_rw", "team_settings", "UPDATE", "responses_source_lang responses_unknown_lang".to_string()),
        ("app_rw", "routing_rules", "UPDATE", "channel enabled language name position priority product_id tag_id version".to_string()),
        (
            "app_rw",
            "service_settings",
            "UPDATE",
            "accent accent_version ai_calls_a_day ai_fresh_days ai_on ai_topics ai_topics_version ai_uses ai_version allowed_links anonymise_months answer_review_days article_feedback_days article_review_days auto_close_hours auto_resolve_hours bot_list_email_months bot_list_settled_months bot_lockout_hours bot_lockout_on bot_next_at bot_next_lockout_hours bot_next_lockout_on bot_next_second_person \
             bot_report_days bot_review_days bot_second_person bot_version default_language everyday_version follow_up_same_person form_disposable form_mailbox form_on form_sites form_version \
             help_center help_version hours_version images_version languages languages_version lasting_version library_images links_version logo logo_version mail_canary mail_origin mail_sending mail_version mailbox_archive_months notice_keep_hours org_address org_backup_days org_contact org_host org_mail_host \
             org_name org_outside_eu org_version pause_2_hours pause_3_hours pause_4_hours pause_5_hours pause_usual_hours pauses_version person_images privacy_updated_at public_bot public_bot_version raw_days received_file_days reminders_version reply_cancel_secs routing_on sent_file_days setup_ended setup_passed setup_profile \
             signature_ar signature_en signature_fr signature_version signed_in_idle_hours signed_in_max_days signed_in_version sla_high_first_hours sla_high_resolution_hours sla_low_first_hours sla_low_resolution_hours \
             sla_normal_first_hours sla_normal_resolution_hours sla_soon_hours sla_urgent_first_hours sla_urgent_resolution_hours team_hours time_zone tool_name tool_version translation_late_days \
             updates_by_hand updates_checked_at updates_found updates_hour updates_mode updates_security updates_version zone_version"
                .to_string(),
        ),
        // Un tag s'archive, se modifie et se fusionne (0114) : jamais son identifiant ni son slug.
        ("app_rw", "tags", "UPDATE", "archived_at color description label merged_into version".to_string()),
        ("app_rw", "attachments", "UPDATE", "antivirus antivirus_attempts expires_at purged_at render_attempts rendered_sha256 scan thumbnail".to_string()),
        // Une réponse emporte les fichiers de son auteur (P1-T7d2, 0061) ; une restitution les rend au brouillon et remet
        // leur date à l'instant : seuls `message_id` et `created_at` se modifient.
        ("app_rw", "reply_files", "UPDATE", "created_at message_id purged_at".to_string()),
        (
            "app_rw",
            "reply_files",
            "INSERT",
            "conversation_id agent_id blob_sha256 filename sniffed_mime size_bytes created_at".to_string(),
        ),
        (
            "app_rw",
            "attachments",
            "INSERT",
            "message_id blob_sha256 filename declared_mime sniffed_mime size_bytes scan expires_at".to_string(),
        ),
        ("app_rw", "inbound_emails", "INSERT", inbound_insert.to_string()),
        ("app_rw", "inbound_starts", "UPDATE", "starts".to_string()),
        ("app_rw", "canary_probes", "UPDATE", "seen_at inbound_id".to_string()),
        ("app_rw", "canary_probes", "INSERT", "mailbox_id token_hash sent_at".to_string()),
        ("app_rw", "audit_anchors", "INSERT", "seq hash sent_at".to_string()),
        // Une boîte ajoutée à l'écran (P2-T38c) : jamais son curseur ni son mode d'envoi.
        (
            "app_rw",
            "mailboxes",
            "INSERT",
            "address authserv_id enabled imap_host imap_port junk_folder plus_addressing reply_domain secret_ref sent_copy sent_folder smtp_host smtp_port smtp_secret_ref smtp_user".to_string(),
        ),
        // Rapports : les heures des sondes, sans l'empreinte du jeton.
        ("app_ro", "canary_probes", "SELECT", "id mailbox_id sent_at seen_at".to_string()),
        // Rapports (P1-T5b) : issues et catégories, sans adresse, sujet ni Message-ID.
        ("app_ro", "inbound_outcomes", "SELECT", "inbound_id outcome refuse_reason decided_at".to_string()),
        ("app_ro", "email_meta", "SELECT", "category sender_mismatch from_junk received_at".to_string()),
        // Rapports : les remises sans le destinataire (donnée personnelle).
        (
            "app_ro",
            "outbound_emails",
            "SELECT",
            "id outbox_id message_id raw_sha256 size_bytes attempt handed_at".to_string(),
        ),
        // Écarts du rapprochement (P2-T10b) : ni l'UID ni la ligne du registre, comme ci-dessous.
        ("app_ro", "reconcile_gaps", "SELECT", "id report_id kind folder".to_string()),
        ("app_ro", "reconcile_pending", "SELECT", "report_id folder arrived".to_string()),
        // Rapports : ni l'empreinte ni l'UID.
        (
            "app_ro",
            "inbound_emails",
            "SELECT",
            "mailbox_id folder status reject_reason size_bytes received_at".to_string(),
        ),
        // Depuis 0020, l'application n'écrit que les curseurs de relève : la configuration est au propriétaire. 0064 (P2-T10a) :
        // plus le mode d'envoi, changé par la seule commande du serveur `mailbox-send-mode`, avec l'audit.
        (
            "app_rw",
            "mailboxes",
            "UPDATE",
            "authserv_id enabled imap_host imap_port junk_folder junk_last_uid junk_uid_validity last_uid plus_addressing secret_ref send_mode sent_copy sent_folder setup_version smtp_host smtp_port smtp_secret_ref smtp_user uid_validity".to_string(),
        ),
        ("app_ro", "conversations", "SELECT", reportable.to_string()),
        // Chiffres (P2-T6c, 0136) : le titre d'une réponse type, écrit par l'équipe ; jamais son texte.
        ("app_ro", "responses", "SELECT", "id title archived_at".to_string()),
        ("app_rw", "conversations", "INSERT", format!("id channel subject attributes created_at bot_version bot_from bot_answers_lost reply_email {mutable}")),
        // `confirmed_email` : adresse du formulaire confirmée par le lien de suivi (P3-T3a, 0112) ; `disowned_at` : reniée par ce lien (0117) ;
        // `reply_email` : où l'on répond quand la fiche a plusieurs adresses (P1-T16b, 0187).
        ("app_rw", "conversations", "UPDATE", format!("{mutable} bot_version bot_from bot_answers_lost confirmed_email disowned_at reply_email")),
        ("app_rw", "messages", "UPDATE", "delivery body_text body_new_text body_html_clean language".to_string()),
        ("app_rw", "agent_invitations", "UPDATE", "used_at".to_string()),
        // Effacement d'un contact (P2-T8b, 0091) : chacun limité par `erasure_guard` aux lignes d'un contact effacé.
        (
            "app_rw",
            "email_meta",
            "UPDATE",
            "rfc_message_id in_reply_to references_ids from_address to_addresses auth_results".to_string(),
        ),
        ("app_rw", "outbound_emails", "UPDATE", "recipient".to_string()),
        ("app_rw", "inbound_outcomes", "UPDATE", "sender_sha256".to_string()),
        ("app_rw", "contact_erasures", "UPDATE", "listed_at".to_string()),
        (
            "app_rw",
            "full_exports",
            "UPDATE",
            "status finished_at failure files missing bytes audit_rows erasures removal removed_at".to_string(),
        ),
        ("app_rw", "erased_raws", "UPDATE", "listed_at".to_string()),
        ("app_rw", "erasure_followups", "UPDATE", "queued_at".to_string()),
        ("app_rw", "sessions", "UPDATE", "last_seen_at reauth_at reauth_token_hash revoked_at".to_string()),
        ("app_rw", "agent_passkeys", "UPDATE", "last_used_at passkey_json".to_string()),
        ("app_rw", "agent_recovery_codes", "UPDATE", "used_at".to_string()),
        ("app_rw", "catalogue_items", "UPDATE", "label_fr label_ar label_en position retired version".to_string()),
    ];

    let mut expected = BTreeSet::new();
    for (grantee, object, privileges) in objects.iter().chain(more_objects.iter()) {
        for privilege in privileges.split_whitespace() {
            expected.insert(format!("{grantee} {object} {privilege}"));
        }
    }
    for (grantee, table, privilege, names) in &columns {
        for column in names.split_whitespace() {
            expected.insert(format!("{grantee} {table}.{column} {privilege}"));
        }
    }

    let actual: BTreeSet<String> = sqlx::query_scalar(
        "WITH acl AS (
           SELECT 'schema:' || n.nspname AS object, n.nspowner AS owner, n.nspacl AS acl
           FROM pg_namespace n WHERE n.nspname IN ('public', 'audit')
           UNION ALL
           SELECT c.relname, c.relowner, c.relacl
           FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname IN ('public', 'audit')
           UNION ALL
           SELECT c.relname || '.' || a.attname, c.relowner, a.attacl
           FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid JOIN pg_namespace n ON n.oid = c.relnamespace
           WHERE n.nspname IN ('public', 'audit') AND a.attacl IS NOT NULL
         )
         SELECT CASE WHEN g.grantee = 0 THEN 'PUBLIC' ELSE pg_get_userbyid(g.grantee) END || ' ' || acl.object || ' ' || g.privilege_type
         FROM acl, aclexplode(acl.acl) g
         WHERE g.grantee <> acl.owner",
    )
    .fetch_all(&pool)
    .await?
    .into_iter()
    .collect();

    let missing: Vec<&String> = expected.difference(&actual).collect();
    let extra: Vec<&String> = actual.difference(&expected).collect();
    assert!(missing.is_empty() && extra.is_empty(), "droits manquants : {missing:#?}\ndroits en trop : {extra:#?}");
    Ok(())
}

/// Ce que la matrice ne voit pas : une fonction `SECURITY DEFINER` agit avec les droits de son propriétaire, et tout le
/// monde peut l'exécuter tant qu'on ne le retire pas. Une seule existe, l'ajout au journal d'audit (P0-T6a).
#[tokio::test]
async fn ac_p0_t5b_only_audit_append_borrows_rights() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    let definers: Vec<String> = sqlx::query_scalar(
        "SELECT oid::regprocedure::text FROM pg_proc WHERE prosecdef AND pronamespace <> 'pg_catalog'::regnamespace",
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(definers, ["audit.audit_append(text,uuid,text,text,bytea,jsonb)"]);
    Ok(())
}

/// Un message a toujours son auteur : le contact pour un message reçu, l'agent pour une réponse ou une note.
#[tokio::test]
async fn ac_p0_t5b_message_always_has_its_author() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    insert_agent_and_contact(&pool).await?;
    sqlx::query("INSERT INTO conversations (contact_id, channel, status, status_since) SELECT id, 'email', 'open', now() FROM contacts")
        .execute(&pool)
        .await?;
    for sql in [
        "INSERT INTO messages (conversation_id, kind, body_text) SELECT id, 'inbound', 'x' FROM conversations",
        "INSERT INTO messages (conversation_id, kind, author_agent_id, body_text) SELECT v.id, 'inbound', a.id, 'x' FROM conversations v, agents a",
        "INSERT INTO messages (conversation_id, kind, body_text) SELECT id, 'public_reply', 'x' FROM conversations",
        "INSERT INTO messages (conversation_id, kind, body_text) SELECT id, 'internal_note', 'x' FROM conversations",
    ] {
        assert_eq!(sqlstate(sqlx::query(sql).execute(&pool).await)?, Some(CHECK_VIOLATION.to_string()), "{sql}");
    }
    Ok(())
}

/// Audit du 9 déc. 2026 (M10) : le lien file d'envoi → message est une colonne avec clé étrangère (vérifiée au COMMIT,
/// car la ligne d'outbox s'écrit avant le message), jamais un champ du JSON. Une ligne `send_email` sans lien, ou vers
/// un message inexistant, est refusée ; les autres genres n'en ont pas besoin.
#[tokio::test]
async fn ac_p0_t5b_outbox_send_email_message_link() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    insert_agent_and_contact(&pool).await?;
    sqlx::query("INSERT INTO conversations (contact_id, channel, status, status_since) SELECT id, 'email', 'open', now() FROM contacts")
        .execute(&pool)
        .await?;
    sqlx::query(
        "INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery)
         SELECT '0190a8f0-0000-7000-8000-0000000000e1', v.id, 'public_reply', a.id, 'Salam', 'queued'
         FROM conversations v, agents a",
    )
    .execute(&pool)
    .await?;
    let insert = |key: &'static str, kind: &'static str, message: Option<&'static str>| {
        sqlx::query("INSERT INTO outbox (kind, idempotency_key, payload, message_id) VALUES ($1::outbox_kind, $2, '{}', $3::uuid)")
            .bind(kind)
            .bind(key)
            .bind(message)
            .execute(&pool)
    };
    assert_eq!(sqlstate(insert("test:01", "send_email", None).await)?, Some(CHECK_VIOLATION.to_string()));
    let unknown = Some("0190a8f0-0000-7000-8000-0000000000ff");
    assert_eq!(sqlstate(insert("test:02", "send_email", unknown).await)?, Some("23503".to_string()), "clé étrangère");
    assert_eq!(sqlstate(insert("test:03", "send_email", Some("0190a8f0-0000-7000-8000-0000000000e1")).await)?, None);
    assert_eq!(sqlstate(insert("test:04", "ack_email", None).await)?, None);
    // Version précédente du code (retour arrière) : elle n'écrit pas la colonne, le lien vient de la charge utile.
    let linked: Option<String> = sqlx::query_scalar(
        "INSERT INTO outbox (kind, idempotency_key, payload)
         VALUES ('send_email', 'test:05', '{\"message_id\": \"0190a8f0-0000-7000-8000-0000000000e1\"}')
         RETURNING message_id::text",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(linked.as_deref(), Some("0190a8f0-0000-7000-8000-0000000000e1"));
    let indexed: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_indexes WHERE tablename = 'outbox' AND indexdef LIKE '%(message_id)%')",
    )
    .fetch_one(&pool)
    .await?;
    assert!(indexed, "index sur outbox (message_id)");
    Ok(())
}

/// Audit du 9 déc. 2026 (G4) : `outbound_emails` est un registre en ajout seul de ce qui a été remis au serveur de courrier
/// (une ligne par tentative, destinataire et empreinte du brut) ; `app_ro` ne lit pas le destinataire. Le destinataire
/// figé de l'outbox a la forme d'une adresse.
#[tokio::test]
async fn ac_p0_t5b_outbound_emails_append_only() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    insert_agent_and_contact(&pool).await?;
    sqlx::raw_sql(
        "INSERT INTO conversations (contact_id, channel, status, status_since) SELECT id, 'email', 'open', now() FROM contacts;
         INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery)
           SELECT '0190a8f0-0000-7000-8000-0000000000e1', v.id, 'public_reply', a.id, 'Salam', 'queued' FROM conversations v, agents a;
         INSERT INTO outbox (kind, idempotency_key, payload, message_id, recipient)
           SELECT 'send_email', 'send_email:0190a8f0-0000-7000-8000-0000000000e1', '{}', id, 'nadia@example.net' FROM messages",
    )
    .execute(&pool)
    .await?;
    let mut conn = pool.acquire().await?;
    let denied = Some(INSUFFICIENT_PRIVILEGE.to_string());
    let check = Some(CHECK_VIOLATION.to_string());
    let frozen = Some("23000".to_string());
    for (sql, expected) in [
        (
            "INSERT INTO outbound_emails (outbox_id, message_id, recipient, raw_sha256, size_bytes, attempt, handed_at)
             SELECT id, message_id, 'nadia@example.net', decode(repeat('ab', 32), 'hex'), 10, 1, now() FROM outbox",
            None,
        ),
        (
            "INSERT INTO outbound_emails (outbox_id, message_id, recipient, raw_sha256, size_bytes, attempt, handed_at)
             SELECT id, message_id, 'nadia@example.net', decode(repeat('ab', 32), 'hex'), 10, 1, now() FROM outbox",
            Some("23505".to_string()),
        ),
        (
            "INSERT INTO outbound_emails (outbox_id, message_id, recipient, raw_sha256, size_bytes, attempt, handed_at)
             SELECT id, message_id, 'nadia@example.net', decode(repeat('ab', 31), 'hex'), 10, 2, now() FROM outbox",
            check.clone(),
        ),
        (
            "INSERT INTO outbound_emails (outbox_id, message_id, recipient, raw_sha256, size_bytes, attempt, handed_at)
             SELECT id, message_id, 'nadia@example.net', decode(repeat('ab', 32), 'hex'), -1, 2, now() FROM outbox",
            check.clone(),
        ),
        (
            "INSERT INTO outbound_emails (outbox_id, message_id, recipient, raw_sha256, size_bytes, attempt, handed_at)
             SELECT id, message_id, 'nadia@example.net', decode(repeat('ab', 32), 'hex'), 10, 0, now() FROM outbox",
            check.clone(),
        ),
        ("UPDATE outbound_emails SET recipient = 'autre@example.net'", denied.clone()),
        ("UPDATE outbound_emails SET size_bytes = 0", denied.clone()),
        ("DELETE FROM outbound_emails", denied.clone()),
        (
            "INSERT INTO outbox (kind, idempotency_key, payload, recipient) VALUES ('ack_email', 'forme:1', '{}', 'nadia example.net')",
            check.clone(),
        ),
        (
            "INSERT INTO outbox (kind, idempotency_key, payload, recipient) VALUES ('ack_email', 'forme:2', '{}', 'nadia@example.net>')",
            check,
        ),
        // Figé par la base : ni autre adresse, ni remise à NULL, ni autre message, ni autre genre.
        ("UPDATE outbox SET recipient = 'autre@example.net' WHERE recipient IS NOT NULL", frozen.clone()),
        ("UPDATE outbox SET recipient = NULL WHERE recipient IS NOT NULL", frozen.clone()),
        ("UPDATE outbox SET message_id = NULL WHERE message_id IS NOT NULL", frozen.clone()),
        ("UPDATE outbox SET kind = 'ack_email' WHERE kind = 'send_email'", frozen),
        // Le reste de la ligne (essais, bail, issue) se met à jour comme avant.
        ("UPDATE outbox SET attempts = attempts + 1", None),
    ] {
        assert_eq!(as_role(&mut conn, "app_rw", sql).await?, expected, "app_rw : {sql}");
    }
    assert_eq!(
        as_role(
            &mut conn,
            "app_ro",
            "SELECT id, outbox_id, message_id, raw_sha256, size_bytes, attempt, handed_at FROM outbound_emails"
        )
        .await?,
        None
    );
    for sql in ["SELECT recipient FROM outbound_emails", "SELECT * FROM outbound_emails"] {
        assert_eq!(as_role(&mut conn, "app_ro", sql).await?, denied, "app_ro : {sql}");
    }
    Ok(())
}

#[tokio::test]
async fn ac_p0_t5b_bounds_and_formats() -> sqlx::Result<()> {
    let (pool, _db) = testkit::db::fresh().await?;
    insert_agent_and_contact(&pool).await?;
    sqlx::query("INSERT INTO conversations (contact_id, channel, status, status_since) SELECT id, 'email', 'open', now() FROM contacts")
        .execute(&pool)
        .await?;
    let check = Some(CHECK_VIOLATION.to_string());
    // (requête, accepté ?)
    let cases: [(&str, bool); 15] = [
        (
            "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
          VALUES ('a@example.org', 'example.org', 'imap', 1, 'smtp', 65535, 'mailbox-support.imap')",
            true,
        ),
        (
            "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
          VALUES ('b@example.org', 'example.org', 'imap', 0, 'smtp', 587, 'mailbox-support.imap')",
            false,
        ),
        (
            "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
          VALUES ('c@example.org', 'example.org', 'imap', 993, 'smtp', 65536, 'mailbox-support.imap')",
            false,
        ),
        // Un mot de passe collé à la place du nom du secret est refusé par sa forme.
        (
            "INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
          VALUES ('d@example.org', 'example.org', 'imap', 993, 'smtp', 587, 'MotDePasseEnClair!')",
            false,
        ),
        (
            "INSERT INTO outbox (kind, idempotency_key, payload, attempts) VALUES ('ack_email', 'test:01', '{}', 5)",
            true,
        ),
        (
            "INSERT INTO outbox (kind, idempotency_key, payload, attempts) VALUES ('ack_email', 'test:02', '{}', 6)",
            false,
        ),
        (
            "INSERT INTO outbox (kind, idempotency_key, payload, attempts) VALUES ('ack_email', 'test:03', '{}', -1)",
            false,
        ),
        // Un nom d'événement en PascalCase, jamais une valeur.
        (
            "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind)
          SELECT id, 'ConversationOpened', '{}', 'system' FROM conversations",
            true,
        ),
        (
            "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind)
          SELECT id, 'opened', '{}', 'system' FROM conversations",
            false,
        ),
        (
            "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind)
          SELECT id, 'email:jean@example.org', '{}', 'system' FROM conversations",
            false,
        ),
        // Un message reçu a un seul auteur, le contact, et ne s'envoie jamais.
        (
            "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
          SELECT v.id, 'inbound', c.id, 'Salam' FROM conversations v, contacts c",
            true,
        ),
        (
            "INSERT INTO messages (conversation_id, kind, author_contact_id, author_agent_id, body_text)
          SELECT v.id, 'inbound', c.id, a.id, 'Salam' FROM conversations v, contacts c, agents a",
            false,
        ),
        (
            "INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, delivery)
          SELECT v.id, 'inbound', c.id, 'Salam', 'queued' FROM conversations v, contacts c",
            false,
        ),
        (
            "INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
          SELECT v.id, 'public_reply', a.id, 'Wa alaykum salam', 'queued' FROM conversations v, agents a",
            true,
        ),
        (
            "INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
          SELECT v.id, 'internal_note', a.id, 'Note', 'queued' FROM conversations v, agents a",
            false,
        ),
    ];
    for (sql, accepted) in cases {
        let expected = if accepted { None } else { check.clone() };
        assert_eq!(sqlstate(sqlx::query(sql).execute(&pool).await)?, expected, "{sql}");
    }

    // Les bornes SQL valent les constantes de `domain::limits`, à l'octet ou au caractère près.
    let event = "INSERT INTO conversation_events (conversation_id, type, payload, actor_kind)
                 SELECT id, 'ConversationOpened', $1::text::jsonb, 'system' FROM conversations";
    // Taille mesurée sur le rendu de `jsonb` : `{"k": "…"}`, soit 9 octets autour de la valeur.
    let payload = |len: usize| format!("{{\"k\":\"{}\"}}", "a".repeat(len - 9));
    let fits = payload(limits::EVENT_PAYLOAD_MAX_BYTES);
    assert_eq!(sqlstate(sqlx::query(event).bind(fits).execute(&pool).await)?, None);
    let too_big = payload(limits::EVENT_PAYLOAD_MAX_BYTES + 1);
    assert_eq!(sqlstate(sqlx::query(event).bind(too_big).execute(&pool).await)?, check);
    Ok(())
}

/// Audit du 9 déc. 2026 (M10, relecture) : les migrations 0025 et suivantes passent sur une base qui contient déjà des
/// réponses en file, y compris une ancienne ligne à la charge utile incomplète. Les tests habituels migrent une base vide
/// et ne le voient pas. Ici : schéma jusqu'à 0024, données, puis la suite.
#[sqlx::test(migrations = false)]
async fn ac_p0_t5b_outbox_link_migration_on_existing_rows(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let mut files: Vec<_> = std::fs::read_dir(&dir)?.filter_map(Result::ok).map(|e| e.path()).collect();
    files.sort();
    let mut seeded = false;
    for file in &files {
        let name = file.file_name().and_then(|n| n.to_str()).ok_or("nom de migration illisible")?;
        if !seeded && name >= "0025" {
            insert_agent_and_contact(&pool).await?;
            sqlx::raw_sql(
                "INSERT INTO conversations (contact_id, channel, status, status_since) SELECT id, 'email', 'open', now() FROM contacts;
                 INSERT INTO messages (id, conversation_id, kind, author_agent_id, body_text, delivery)
                   SELECT '0190a8f0-0000-7000-8000-0000000000e1', v.id, 'public_reply', a.id, 'Salam', 'queued' FROM conversations v, agents a;
                 INSERT INTO outbox (kind, idempotency_key, payload) VALUES
                   ('send_email', 'avant:1', '{\"message_id\": \"0190a8f0-0000-7000-8000-0000000000e1\"}'),
                   ('send_email', 'avant:2', '{}'),
                   ('send_email', 'avant:3', '{\"message_id\": \"pas-un-uuid\"}'),
                   ('send_email', 'avant:4', '{\"message_id\": \"0190a8f0-0000-7000-8000-0000000000ff\"}')",
            )
            .execute(&pool)
            .await?;
            seeded = true;
        }
        let mut tx = pool.begin().await?;
        // Fichiers de migration du dépôt, jamais une saisie.
        sqlx::raw_sql(sqlx::AssertSqlSafe(std::fs::read_to_string(file)?))
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("{name} : {e}"))?;
        tx.commit().await?;
    }
    assert!(seeded, "aucune migration 0025 ou plus trouvée");
    let links: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT idempotency_key, message_id::text FROM outbox ORDER BY idempotency_key")
            .fetch_all(&pool)
            .await?;
    let linked = Some("0190a8f0-0000-7000-8000-0000000000e1".to_owned());
    let wanted = [("avant:1", linked), ("avant:2", None), ("avant:3", None), ("avant:4", None)];
    assert_eq!(links, wanted.map(|(key, link)| (key.to_owned(), link)));
    // Les lignes nouvelles, elles, doivent être liées.
    let unlinked =
        sqlx::query("INSERT INTO outbox (kind, idempotency_key, payload) VALUES ('send_email', 'apres:1', '{}')");
    assert_eq!(sqlstate(unlinked.execute(&pool).await)?, Some(CHECK_VIOLATION.to_string()));
    Ok(())
}
