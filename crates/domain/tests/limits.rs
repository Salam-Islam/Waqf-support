//! P0-T2a : les constantes de `domain::limits` valent ce que disent les docs.

use std::time::Duration;

use domain::limits;

#[test]
fn ac_p0_t2_limits_match_docs() {
    assert_eq!(limits::KIB, 1024);
    assert_eq!(limits::MIB, 1_048_576);
    assert_eq!(limits::MAX_RAW_EMAIL_BYTES, 26_214_400); // 25 Mio, DATA_MODEL.md
    assert_eq!(limits::ERASURE_LIST_MAX_BYTES, 4_194_304); // 4 Mio, P2-T8b
    assert_eq!(limits::ERASURE_BATCH_MAX, 100);
    assert_eq!((limits::BOT_HISTORY_PAGE, limits::BOT_GESTURE_MAX_BYTES), (50, 1_024)); // P5-T5c
    // Export d'un contact (P2-T8b3) : 20 000 messages, 64 Mio de texte, 10 000 fichiers, 2 Gio en tout.
    assert_eq!((limits::CONTACT_EXPORT_MESSAGES_MAX, limits::CONTACT_EXPORT_FILES_MAX), (20_000, 10_000));
    assert_eq!(limits::CONTACT_EXPORT_TEXT_MAX_BYTES, 67_108_864);
    assert_eq!(limits::CONTACT_EXPORT_MAX_BYTES, 2_147_483_648);
    assert_eq!((limits::ERASURE_BUSY_ALERT_PASSES, limits::ERASURE_RELIST_ALERT_PASSES), (60, 60));
    // version, body, confirm, 5 étiquettes, assignation, statut (P1-T12e2), 5 fichiers joints (P1-T7d2)
    assert_eq!(limits::REPLY_FORM_MAX_FIELDS, 15);
    assert_eq!((limits::MAX_MIME_DEPTH, limits::MAX_MIME_PARTS), (20, 200));
    assert_eq!(limits::MAX_HEADERS_BYTES, limits::MIB);
    assert_eq!(limits::OUTBOX_MAX_ATTEMPTS, 5);
    assert_eq!(limits::EVENT_PAYLOAD_MAX_BYTES, 16_384); // 16 Kio, DATA_MODEL.md
    assert_eq!(limits::WIDGET_MAX_ATTACHMENTS, 3);
    assert_eq!((limits::RENDER_THUMBNAIL_WIDTH, limits::RENDER_THUMBNAIL_HEIGHT), (320, 240));
    assert_eq!(limits::RENDER_THUMBNAIL_MAX_BYTES, 262_144); // 256 Kio, CHECK de la migration 0105
    assert_eq!(limits::WIDGET_MAX_ATTACHMENTS_BYTES, 10 * limits::MIB);
    assert_eq!(limits::WIDGET_MAX_MESSAGE_CHARS, 5000);
    // P3-T1a : preuve de travail et défis utilisés
    assert_eq!((limits::WIDGET_POW_MIN_BITS, limits::WIDGET_POW_BITS, limits::WIDGET_POW_MAX_BITS), (8, 16, 24));
    assert_eq!(limits::WIDGET_POW_VALIDITY, Duration::from_secs(600));
    assert_eq!(limits::IDEMPOTENCY_KEEP, Duration::from_hours(24)); // PLAN P3-T1
    assert_eq!(limits::WIDGET_SPENT_GRACE, limits::DB_STATEMENT_TIMEOUT * 120); // aucune requête ne dure autant
    const { assert!(limits::WIDGET_MESSAGE_RAW_MAX_BYTES > limits::WIDGET_MAX_MESSAGE_CHARS * 4) };
    assert_eq!(limits::ATTACHMENT_NAME_MAX_BYTES, 200); // P1-T7
    assert_eq!(limits::ATTACHMENT_SNIFF_BYTES, 64);
    assert_eq!(limits::ATTACHMENTS_SHOWN_MAX, 400); // P1-T7c1 : pièces jointes lues pour une page
    assert_eq!(limits::MESSAGE_BODY_MAX_CHARS, 200_000);
    assert_eq!(limits::EMAIL_MAX_BYTES, 254);
    assert_eq!(limits::EMAIL_LOCAL_PART_MAX_BYTES, 64);
    assert_eq!(limits::EMAIL_DOMAIN_MAX_BYTES, 253);
    assert_eq!(limits::EMAIL_LABEL_MAX_BYTES, 63);
    assert_eq!(limits::EMAIL_HTML_MAX_COPIED_KIB, 65_536); // 64 Mio, EMAIL.md §6
    assert_eq!(limits::MAX_TAGS_PER_CONVERSATION, 20); // SPEC F-COLLAB-3
    assert_eq!(limits::MAX_EVENTS_PER_COMMAND, 2); // VERIFICATION §2 (K3)
    assert_eq!(limits::CONVERSATION_NUMBER_MAX, 9_223_372_036_854_775_807); // bigint
    assert_eq!(limits::CONVERSATION_PREFIX_MAX_CHARS, 5); // ADR 0014
    assert_eq!(limits::VERSION_MAX, 9_223_372_036_854_775_807);
    assert_eq!(limits::TIMESTAMP_MIN_UNIX_MICROS, 0);
    assert_eq!(limits::TIMESTAMP_MAX_UNIX_MICROS, 253_402_300_799 * 1_000_000 + 999_999);
    assert_eq!(limits::LOCALE_MAX_BYTES, 35);
    assert_eq!(limits::TEAM_PAGE_MAX, 500); // P5-T14d2a
    assert_eq!(limits::LOCALE_SUBTAG_MAX_BYTES, 8);
    assert_eq!(limits::HTTP_BODY_MAX_BYTES, limits::MIB);
    assert_eq!(limits::AUTH_BODY_MAX_BYTES, 65_536); // audit du 22 déc. 2026 (10-W10)
    assert_eq!(limits::REPLY_FORM_MAX_BYTES, 244_096); // PLAN P1-T9a2
    assert_eq!(
        (limits::REPLY_QUOTE_MAX_CHARS, limits::REPLY_REFERENCES_MAX, limits::REPLY_SUBJECT_MAX_CHARS),
        (2_000, 20, 200)
    ); // PLAN P1-T9b1
    assert_eq!(limits::REPLY_CANCEL_WINDOW_SECS, 10); // PLAN P1-T9c3
    assert_eq!(limits::AI_REPLY_MAX_BYTES, 262_144); // 256 Kio, AI §8 (P6-T1c)
    assert_eq!((limits::REPLY_RESEND_MAX, limits::RESEND_FORM_MAX_BYTES), (3, 1_024)); // PLAN P1-T9c2
    assert_eq!(limits::FORM_MAX_FIELDS, 8);
    assert_eq!((limits::NOTE_MAX_CHARS, limits::NOTE_FORM_MAX_BYTES), (5_000, 61_024)); // PLAN P1-T10
    assert_eq!(limits::NOTE_MENTIONS_MAX, 10); // PLAN P1-T10b
    assert_eq!(limits::AUDIT_CODE_MAX_SEGMENTS, 4); // contraintes SQL d'audit_log (migration 0003)
    assert_eq!(limits::AUDIT_CODE_SEGMENT_MAX_BYTES, 32);
    assert_eq!(limits::AUDIT_DETAILS_MAX_ENTRIES, 16);
    assert_eq!(limits::AUDIT_DETAILS_MAX_BYTES, 4096);
    assert_eq!((limits::AUDIT_EXPORT_MAX_ROWS, limits::AUDIT_EXPORT_PAGE_ROWS), (100_000, 1_000));
    assert_eq!((limits::AUDIT_EXPORT_MAX_BYTES, limits::AUDIT_EXPORTS_AT_ONCE), (32 * 1024 * 1024, 1));
    assert_eq!((limits::AUDIT_EXPORT_MAX_PER_WINDOW, limits::AUDIT_EXPORT_WINDOW.as_secs()), (10, 3600)); // PLAN P2-T24
    assert_eq!(limits::SECRET_FILE_MAX_BYTES, 4 * limits::KIB);
    assert_eq!(limits::INVITATION_VALIDITY.as_secs(), 48 * 3600);
    // `/readyz` répond vite quand la base ne répond pas ; attente du compteur des retards (PLAN P2-T56e).
    assert_eq!((limits::DB_ACQUIRE_TIMEOUT.as_secs(), limits::LATE_COUNTS_WAIT.as_secs()), (2, 5));
    assert_eq!(limits::ENROLMENT_VALIDITY.as_secs(), 5 * 60);
    assert_eq!(limits::ENROLMENT_PENDING_MAX, 64);
    assert_eq!(limits::AGENT_DISPLAY_NAME_MAX_CHARS, 80);
    assert_eq!(limits::TOOL_NAME_MAX_CHARS, 40);
    assert_eq!(limits::DB_MAX_CONNECTIONS, 10);
    assert_eq!(limits::DB_JOBS_MAX_CONNECTIONS, 10);
    assert_eq!(limits::DB_STATEMENT_TIMEOUT.as_secs(), 30);
    assert_eq!(limits::DB_LOCK_TIMEOUT.as_secs(), 5);
    assert_eq!(limits::DB_IDLE_IN_TRANSACTION_TIMEOUT.as_secs(), 60);
    assert_eq!((limits::RESPONSE_TEXT_MAX_CHARS, limits::RESPONSE_EMAIL_TEXT_MAX_CHARS), (1_200, 5_000)); // BOT §4, PLAN P1-T12a
    let links = (limits::RESPONSE_LINKS_MAX, limits::RESPONSE_EMAIL_LINKS_MAX, limits::AI_DRAFT_LINKS_MAX);
    assert_eq!(links, (10, 3, 3)); // BOT §4, PLAN P5-T9a
    assert_eq!((limits::RESPONSE_MARKS_MAX, limits::RESPONSE_DIGITS_MAX), (4, 6)); // BOT §4
    assert_eq!(
        (limits::RESPONSE_ALLOWED_LINKS_MAX, limits::RESPONSE_TITLE_MAX_CHARS, limits::RESPONSE_LANGUAGES_MAX),
        (50, 80, 30)
    ); // PLAN P1-T12
    assert_eq!((limits::RESPONSE_LIST_MAX, limits::RESPONSE_FORM_MAX_BYTES), (500, 96 * 1024)); // PLAN P1-T12c
    assert_eq!((limits::PAROLE_MAX_CHARS, limits::PAROLE_MAX_WORDS, limits::PAROLE_FORM_MAX_BYTES), (200, 24, 3_424)); // P1-T21d2
    assert_eq!(
        (limits::BULK_PICKS_MAX, limits::BULK_FORM_MAX_FIELDS, limits::BULK_FORM_MAX_BYTES),
        (50, 58, 16 * 1024)
    ); // P1-T21e2
    assert_eq!((limits::RESPONSE_PASSAGES_MAX, limits::RESPONSE_ONLINE_LOOKBACK_MAX), (20, 200)); // ADR 0022, P5-T3h
    assert_eq!(
        (limits::CHANGES_BUFFER, limits::EVENTS_STREAMS_MAX, limits::EVENTS_STREAMS_PER_AGENT_MAX),
        (256, 200, 8)
    ); // P1-T8c
    assert_eq!((limits::EVENTS_STREAM_MAX_SECS, limits::EVENTS_KEEPALIVE_SECS), (300, 25)); // P1-T8c
    assert_eq!(
        (limits::EVENTS_SESSION_RECHECK, limits::EVENTS_SESSION_SPREAD),
        (Duration::from_secs(30), Duration::from_millis(250))
    ); // P2-T21b
}

/// P1-T7d1 : fichiers joints à une réponse. Une fois encodés en base64 (4 octets pour 3, lignes de 76 caractères et
/// leur fin CRLF), avec le texte et le HTML de la réponse, le message cité et les en-têtes, ils tiennent dans un email reçu au plus.
#[test]
fn ac_p1_t7_reply_files_fit_in_one_email() {
    assert_eq!(limits::REPLY_FILES_MAX, 5);
    assert_eq!(limits::RESPONSE_IMAGES_MAX, 3); // P1-T21f6
    assert_eq!(limits::REPLY_FILE_MAX_BYTES, 10 * limits::MIB);
    assert_eq!(limits::REPLY_FILES_TOTAL_MAX_BYTES, 15 * limits::MIB);
    assert_eq!(limits::REPLY_FILE_NAME_HEADER_MAX_BYTES, limits::KIB);
    assert_eq!(limits::REPLY_FILE_UPLOADS_MAX, 3);
    let encoded = limits::REPLY_FILES_TOTAL_MAX_BYTES.div_ceil(3) * 4 * 78 / 76;
    // Texte et HTML de la réponse (formulaire au plus, deux fois de marge pour l'échappement), message cité en texte et
    // en HTML (4 octets par caractère), en-têtes.
    let text = 4 * limits::REPLY_FORM_MAX_BYTES + 2 * 4 * limits::MESSAGE_BODY_MAX_CHARS + limits::MAX_HEADERS_BYTES;
    assert!(encoded + text <= limits::MAX_RAW_EMAIL_BYTES, "{encoded} + {text}");
}

/// P1-T7d2 : un fichier joint jamais envoyé est effacé après 7 jours ; un contenu rangé sans ligne (échec entre le
/// rangement et l'écriture) est vérifié une heure après, quand aucun ajout ne peut plus être en cours.
#[test]
fn ac_p1_t7_reply_file_purge_delays() {
    assert_eq!(limits::REPLY_FILE_DRAFT_RETENTION, std::time::Duration::from_hours(7 * 24));
    assert_eq!(limits::REPLY_FILE_ORPHAN_GRACE, std::time::Duration::from_hours(1));
}

/// P1-T7d2 : la session SMTP a 120 s, plus une seconde par `SMTP_MIN_BYTES_PER_SEC` octets du message (un débit de
/// 256 Kio/s au moins), jusqu'à `SMTP_SESSION_MAX_SECS` ; ce plafond laisse une minute de bail pour noter l'issue.
#[test]
fn ac_p1_t7_smtp_session_grows_with_message_size() {
    assert_eq!(limits::SMTP_SESSION_TIMEOUT_SECS, 120);
    assert_eq!(limits::SMTP_MIN_BYTES_PER_SEC, 256 * limits::KIB);
    assert_eq!(limits::SMTP_SESSION_MAX_SECS, 240);
    assert_eq!(limits::smtp_session_secs(0), 120);
    assert_eq!(limits::smtp_session_secs(limits::SMTP_MIN_BYTES_PER_SEC - 1), 120);
    assert_eq!(limits::smtp_session_secs(limits::SMTP_MIN_BYTES_PER_SEC), 121);
    assert_eq!(limits::smtp_session_secs(20 * limits::MIB), 200);
    assert_eq!(limits::smtp_session_secs(limits::MAX_RAW_EMAIL_BYTES), 220);
    assert_eq!(limits::smtp_session_secs(usize::MAX), limits::SMTP_SESSION_MAX_SECS);
    const { assert!(limits::SMTP_SESSION_MAX_SECS + 60 <= limits::OUTBOX_LEASE_SECS) };
}

/// Export d'une personne depuis l'écran (P2-T8b6), dans un conteneur de 1 Gio.
#[test]
fn ac_p2_t8b_export_screen_limits() {
    let screen = (limits::CONTACT_EXPORT_SCREEN_MESSAGES_MAX, limits::CONTACT_EXPORT_SCREEN_FILES_MAX);
    assert_eq!(screen, (5_000, 1_000));
    assert_eq!(limits::CONTACT_EXPORT_SCREEN_TEXT_MAX_BYTES, 8_388_608);
    assert_eq!(limits::CONTACT_EXPORT_SCREEN_MAX_BYTES, 67_108_864);
    assert_eq!(limits::CONTACT_EXPORT_SCREENS_AT_ONCE, 1);
}

/// P2-T10a : la retenue des réponses (marche parallèle) est bornée : par passage du travailleur d'envoi, et pour un
/// changement de mode (au-delà, la commande refuse sans rien écrire).
#[test]
fn ac_p2_t10_hold_limits() {
    assert_eq!(limits::HOLD_BATCH_MAX, 50);
    assert_eq!(limits::SEND_MODE_HOLD_MAX, 1000);
}

/// P2-T10b : bornes du rapprochement (EMAIL §4.7).
#[test]
fn ac_p2_t10_reconcile_limits() {
    assert_eq!(limits::RECONCILE_PERIOD, std::time::Duration::from_hours(24));
    assert_eq!(limits::RECONCILE_POLL_INTERVAL, std::time::Duration::from_hours(1));
    assert_eq!(limits::DATABASE_RETRY_INTERVAL, std::time::Duration::from_mins(1));
    assert_eq!(limits::RECONCILE_MAX_UIDS, 2_000);
    assert_eq!(limits::RECONCILE_MAX_GAPS, 200);
    assert_eq!(limits::GAP_BOARD_DAYS, 14);
    assert_eq!(limits::GAP_BOARD_ROWS, 200);
    assert_eq!(limits::RECONCILE_UNPROCESSED_GRACE, std::time::Duration::from_hours(1));
    assert_eq!(limits::RECONCILE_KEEP, std::time::Duration::from_hours(90 * 24));
    assert_eq!(limits::RECONCILE_OVERLAP, std::time::Duration::from_hours(2));
    assert_eq!(limits::RECONCILE_MAX_SPAN, std::time::Duration::from_hours(72));
    assert_eq!(limits::RECONCILE_FETCH_BATCH, 200);
    assert_eq!(limits::RECONCILE_PASS_BUDGET, std::time::Duration::from_mins(20));
    // Archivage de la boîte (P2-T16).
    assert_eq!(limits::MAILBOX_ARCHIVE_PERIOD, std::time::Duration::from_hours(1));
    assert_eq!((limits::MAILBOX_ARCHIVE_BATCH, limits::MAILBOX_ARCHIVE_PASS_MAX), (100, 2_000));
    assert_eq!(limits::MAILBOX_ARCHIVE_MIN_MONTHS, 3);
    assert_eq!(
        (limits::ANONYMISE_MIN_MONTHS, limits::ANONYMISE_USUAL_MONTHS, limits::ANONYMISE_BATCH_MAX),
        (6, 24, 20)
    );
    assert_eq!(limits::MAILBOX_ARCHIVE_BUDGET, std::time::Duration::from_mins(20));
    assert_eq!(limits::RECONCILE_OVERDUE, std::time::Duration::from_hours(26));
    assert!(limits::RECONCILE_OVERDUE > limits::RECONCILE_PERIOD, "le retard laisse passer une période");
    assert!(limits::RECONCILE_OVERLAP > limits::RECONCILE_UNPROCESSED_GRACE, "la marge couvre la grâce");
    assert!(limits::RECONCILE_PASS_BUDGET < limits::TASK_STALL_GRACE, "un passage tient dans le battement");
}

/// P2-T4c1 (F-SLA-1, F-CONV-4) : objectifs SLA, marge « bientôt », bornes des délais réglables.
#[test]
fn ac_p2_t4_sla_limits_match_spec() {
    assert_eq!(limits::SLA_FIRST_RESPONSE_DEFAULT, std::time::Duration::from_hours(24));
    assert_eq!(limits::SLA_RESOLUTION_DEFAULT, std::time::Duration::from_hours(72));
    assert_eq!(limits::SLA_TARGET_MAX_HOURS, 8_760);
    assert_eq!(limits::AUTO_RESOLVE_MIN_HOURS, 24);
    assert_eq!(limits::AUTO_CLOSE_MIN_HOURS, 168);
    assert_eq!(limits::AUTO_DELAY_MAX_HOURS, 8_760);
}

/// P2-T4 (F-CONV-4) : délais de l'auto-résolution et de l'auto-clôture, en durées écoulées.
#[test]
fn ac_p2_t4_auto_delays_match_spec() {
    // Traces d'accès (audit du 22 déc. 2026, C1) : DATA_MODEL.md.
    assert_eq!(limits::ACCESS_TRACE_KEEP, std::time::Duration::from_hours(720));
    assert_eq!(limits::AUTO_RESOLVE_AFTER, std::time::Duration::from_hours(168));
    assert_eq!(limits::AUTO_CLOSE_AFTER, std::time::Duration::from_hours(720));
}

/// P2-T6a (F-REPORT-1, AC-REPORT-2) : 13 semaines au plus, tendance sur les 13 précédentes, stock par âge à 3 et 7 jours,
/// réouverture comptée jusqu'à 7 jours pile, lecture bornée.
#[test]
fn ac_p2_t6a_report_limits_match_spec() {
    assert_eq!(limits::REPORT_WEEKS_MAX, 13);
    assert_eq!(limits::REPORT_TREND_WEEKS, 13);
    assert_eq!(limits::REPORT_STOCK_YOUNG, std::time::Duration::from_hours(72));
    assert_eq!(limits::REPORT_STOCK_OLD, std::time::Duration::from_hours(168));
    assert_eq!(limits::REPORT_RETURN_WINDOW, std::time::Duration::from_hours(168));
    assert_eq!(limits::REPORT_CONVERSATIONS_MAX, 250_000);
    assert_eq!((limits::REPORT_SMALL_COUNT, limits::REPORT_PERCENT_MIN), (5, 20));
    assert_eq!(limits::REPORT_PERIODS, [4, 13]);
}

/// Audit du 22 déc. 2026 (T3) : à l'arrêt, la tâche d'envoi a la plus longue session SMTP et 10 s pour noter l'issue,
/// sans atteindre la fin du bail.
#[test]
fn ac_p1_t9b_send_shutdown_grace_covers_the_longest_session() {
    assert_eq!(limits::SEND_SHUTDOWN_GRACE.as_secs(), limits::SMTP_SESSION_MAX_SECS + 10);
    assert!(limits::SEND_SHUTDOWN_GRACE.as_secs() < limits::OUTBOX_LEASE_SECS);
}

/// P2-T8b1-suite : fiches « ombres » effacées par passage, attente du premier passage de la tâche `effacement`.
#[test]
fn ac_p2_t8b_erasure_follow_up_limits() {
    assert_eq!(limits::ERASURE_FOLLOWUPS_MAX, 500);
    assert_eq!(limits::ERASURE_GATE_POLL_INTERVAL.as_secs(), 1);
    assert_eq!(limits::ERASURE_GATE_MAX_FAILURES, 5);
}

/// P6-T5 (AI §4) : contrat de sortie du modèle.
#[test]
fn ac_p6_t5_output_limits_match_doc() {
    assert_eq!((limits::AI_ANSWER_MAX_CHARS, limits::AI_CLARIFY_MAX_CHARS), (1_200, 500));
    assert_eq!((limits::AI_QUOTE_MIN_CHARS, limits::AI_QUOTE_MAX_CHARS, limits::AI_CITATIONS_MAX), (12, 200, 10));
    assert_eq!((limits::AI_CONFIDENCE_MIN_PERCENT, limits::AI_LANGUAGE_SURE_LETTERS), (60, 40));
}

/// P6-T2a (AI §3) : sources, mots cherchés, et place de la requête dans le contexte du modèle local, sommaire des fiches.
#[test]
fn ac_p6_t2_context_limits_match_doc() {
    assert_eq!((limits::AI_CONTEXT_TOKENS, limits::AI_TOKEN_WEIGHT), (24_000, 3));
    assert_eq!((limits::AI_CHOICE_MAX, limits::AI_DRAFT_SOURCES_MAX, limits::AI_CHOICE_OUTPUT_TOKENS), (5, 3, 60));
    assert_eq!(limits::AI_OPINION_OUTPUT_TOKENS, 40);
    assert_eq!((limits::AI_SUMMARY_EXCERPT_CHARS, limits::AI_SUMMARY_LINE_MIN_CHARS), (80, 25));
    assert_eq!((limits::AI_RULES_ECHO_WORDS, limits::AI_INPUT_TOKENS_MIN), (8, 10_000));
    assert_eq!((limits::AI_SOURCES_MAX, limits::AI_SOURCES_SCANNED_MAX), (5, 500));
    assert_eq!((limits::AI_ARTICLE_WHOLE_MAX_CHARS, limits::AI_SECTION_MAX_CHARS), (3_000, 6_000));
    assert_eq!((limits::AI_ARTICLE_SECTIONS_MAX, limits::AI_SECTION_HEADING_MAX_CHARS), (50, 200));
    assert_eq!((limits::AI_QUESTION_WORDS_MAX, limits::AI_QUESTION_WORD_MIN_CHARS), (24, 3));
    let question = (limits::AI_QUESTION_MAX_BYTES, limits::AI_QUESTION_UNSURE_TAIL_CHARS, limits::AI_SUBJECT_MAX_CHARS);
    assert_eq!(question, (2_000, 200, 200));
    assert_eq!(limits::AI_REDACT_REACH, 5);
    assert_eq!((limits::AI_SOURCE_MIN_SHARE_PERCENT, limits::AI_SOURCE_WORDS_ENOUGH), (30, 3));
    assert_eq!(limits::AI_SOURCE_WORDS_MIN_SHARE_PERCENT, 15);
}

/// P1-T9b3 (EMAIL §4.4) : copie dans « Envoyés ». Un dépôt finit avant la fin de son bail, et un passage entier reste loin
/// des 60 min de silence qui font passer la tâche pour bloquée.
#[test]
fn ac_p1_t9b_sent_copy_limits_match_doc() {
    assert_eq!(limits::SENT_COPY_DELAY, std::time::Duration::from_secs(60));
    assert_eq!(limits::SENT_COPY_MAX_AGE, std::time::Duration::from_hours(72));
    assert_eq!(limits::SENT_COPY_BATCH_MAX, 10);
    assert!(limits::SENT_COPY_SESSION_MAX.as_secs() + 60 <= limits::OUTBOX_LEASE_SECS);
    assert!(limits::SENT_COPY_SESSION_MAX * limits::SENT_COPY_BATCH_MAX < std::time::Duration::from_mins(60));
}

/// P1-T16a (EMAIL §4.2) : accusés de réception, borne globale et âge.
#[test]
fn ac_p1_t16_ack_limits_match_spec() {
    assert_eq!(limits::ACK_MAX_PER_HOUR, 60);
    assert_eq!(limits::ACK_MAX_AGE, std::time::Duration::from_hours(24));
    assert_eq!(limits::ROUTING_MAX_AGE, std::time::Duration::from_hours(168));
    assert_eq!(limits::ACK_CLOCK_SKEW, std::time::Duration::from_hours(1));
}

/// P4-T1f : le plus long article admis tient dans son formulaire (saut de ligne envoyé `%0D%0A`), sous la borne commune.
#[test]
fn ac_p4_t1f_editor_limits() {
    assert_eq!((limits::ARTICLE_FORM_MAX_BYTES, limits::ARTICLE_PREVIEWS_MAX), (405_504, 4));
    assert_eq!(limits::COLLECTION_FORM_MAX_BYTES, 4_096);
    let short_fields = limits::ARTICLE_TITLE_MAX_CHARS * 4 * 3 + limits::ARTICLE_SLUG_MAX_BYTES + 256;
    assert!(limits::COLLECTION_FORM_MAX_BYTES >= short_fields);
    // Un titre par langue ; l'ordre de toutes les collections ; les informations envoyées et celles qu'on avait lues.
    let title = limits::ARTICLE_TITLE_MAX_CHARS * 4 * 3 + 16;
    assert_eq!(limits::COLLECTION_TITLES_FORM_MAX_BYTES, 65_536);
    const { assert!(limits::COLLECTION_TITLES_FORM_MAX_BYTES < limits::HTTP_BODY_MAX_BYTES) };
    assert!(limits::COLLECTION_TITLES_FORM_MAX_BYTES >= limits::ARTICLE_LANGUAGES_MAX * title + 256);
    let codes = 2 * limits::ARTICLE_CODES_MAX * (limits::ARTICLE_CODE_MAX_BYTES + 6);
    assert_eq!((limits::ARTICLE_INFO_FORM_MAX_BYTES, limits::ARTICLE_FORM_MAX_FIELDS), (8_192, 16));
    let info = 2 * (codes + limits::ARTICLE_SLUG_MAX_BYTES + 256) + 256;
    assert!(limits::ARTICLE_INFO_FORM_MAX_BYTES >= info);
    const { assert!(limits::COLLECTION_FORM_MAX_BYTES >= limits::KB_COLLECTIONS_MAX * 37 + 16) };
    assert!(limits::ARTICLE_FORM_MAX_BYTES >= 6 * limits::ARTICLE_BODY_MAX_BYTES + short_fields + info);
    const { assert!(limits::ARTICLE_FORM_MAX_BYTES < limits::HTTP_BODY_MAX_BYTES) };
}

/// P4-T1e : images du centre d'aide.
#[test]
fn ac_p4_t1e_image_limits_match_brief() {
    const MIB: usize = 1024 * 1024;
    assert_eq!((limits::ARTICLE_IMAGE_MAX_BYTES, limits::ARTICLE_IMAGE_COPY_MAX_BYTES), (10 * MIB, 8 * MIB));
    assert_eq!(limits::ARTICLE_IMAGES_MAX, 20);
    assert_eq!((limits::ARTICLE_IMAGES_STORED_USUAL, limits::ARTICLE_IMAGES_STORED_MAX), (1_000, 3_000));
    assert_eq!(limits::ARTICLE_IMAGE_TEXT_MAX_CHARS, 300);
    assert_eq!(limits::ARTICLE_IMAGES_STORED_MAX_BYTES, 2_147_483_648);
    assert_eq!(limits::ARTICLE_IMAGE_UNUSED_AFTER, std::time::Duration::from_hours(720));
    assert_eq!((limits::LOGO_FILE_MAX_BYTES, limits::LOGO_MAX_BYTES), (2 * MIB, MIB / 2));
    assert_eq!((limits::ARTICLE_IMAGE_PURGE_BATCH_MAX, limits::ARTICLE_DROPPED_MAX), (100, 50));
}

/// P4-T1g : historique d'un article.
#[test]
fn ac_p4_t1g_history_limits_exact() {
    assert_eq!(limits::ARTICLE_VERSIONS_PAGE_SIZE, 50);
    assert_eq!(limits::ARTICLE_DIFF_MAX_CELLS, 4_000_000);
    assert_eq!(limits::ARTICLE_DIFF_CONTEXT_LINES, 3);
    assert_eq!(limits::ARTICLE_DIFF_ROWS_MAX, 2_000);
}

/// P4-T2a : centre d'aide public.
#[test]
fn ac_p4_t2_public_limits_match_brief() {
    assert_eq!((limits::HELP_PAGES_MAX_PER_IP, limits::HELP_IMAGES_MAX_PER_IP), (120, 600));
    assert_eq!((limits::HELP_PAGES_MAX_PER_PREFIX, limits::HELP_IMAGES_MAX_PER_PREFIX), (1_200, 6_000));
    assert_eq!((limits::HELP_READS_MAX, limits::HELP_IMAGES_SENT_MAX), (4, 8));
    assert_eq!(limits::HELP_IMAGE_SEND_MAX, std::time::Duration::from_secs(30));
    assert_eq!((limits::HELP_IMAGE_CHUNKS_MAX, limits::HELP_IMAGE_CHUNK_BYTES), (4, 65_536));
    assert_eq!(limits::HELP_WINDOW, std::time::Duration::from_secs(60));
    assert_eq!((limits::HELP_CACHE_MAX_PAGES, limits::HELP_CACHE_MAX_BYTES), (200, 16_777_216));
    assert_eq!((limits::HELP_RENDERS_MAX, limits::HELP_PLACE_WAIT), (2, std::time::Duration::from_secs(2)));
    assert_eq!(limits::HELP_DESCRIPTION_MAX_CHARS, 160);
}

/// P4-T2b : recherche, plan du site, places d'envoi des images.
#[test]
fn ac_p4_t2b_public_limits_exact() {
    assert_eq!((limits::HELP_IMAGES_SENT_MAX_PER_PREFIX, limits::HELP_DRAFT_IMAGES_SENT_MAX), (4, 4));
    assert_eq!(limits::BOT_SCREEN_IMAGES_MAX, 4);
    assert_eq!(limits::HELP_READ_TIMEOUT, std::time::Duration::from_secs(5));
    assert_eq!(limits::HELP_LISTS_KEPT, std::time::Duration::from_secs(10));
    assert_eq!(limits::WIDGET_HOME_WAIT, std::time::Duration::from_secs(2));
    assert_eq!(limits::WIDGET_HOME_BOT_WAIT.as_millis(), 500);
    assert_eq!(limits::BOT_TRAIL_KEPT.as_secs(), 86_400);
    assert_eq!((limits::BOT_LOAD_TIMEOUT.as_secs(), limits::BOT_LOAD_RETRY.as_secs()), (10, 30));
    assert_eq!((limits::HELP_SEARCHES_MAX, limits::HELP_SEARCH_RESULTS_MAX), (2, 20));
    assert_eq!((limits::HELP_EXCERPT_WORDS_BEFORE, limits::HELP_SITEMAP_MAX_BYTES), (6, 8_388_608));
}

/// P2-T8a : formulaire des réglages.
#[test]
fn ac_p2_t8a_settings_form_limit() {
    assert_eq!(limits::SETTINGS_FORM_MAX_BYTES, 1_024);
}

#[test]
fn ac_p2_t42_settings_file_limits() {
    assert_eq!((limits::SETTINGS_FILE_MAX_BYTES, limits::SETTINGS_FILE_FORM_MAX_BYTES), (32_768, 99_328));
}

#[test]
fn ac_p4_t2c_feedback_limits_match_brief() {
    let hour = std::time::Duration::from_secs(3_600);
    assert_eq!((limits::ARTICLE_FEEDBACK_COMMENT_MAX_CHARS, limits::ARTICLE_FEEDBACK_FORM_MAX_BYTES), (500, 8_192));
    assert_eq!(limits::ARTICLE_FEEDBACK_WINDOW, hour);
    assert_eq!((limits::ARTICLE_FEEDBACK_MAX_PER_IP, limits::ARTICLE_FEEDBACK_MAX_PER_PREFIX), (10, 100));
    assert_eq!((limits::ARTICLE_FEEDBACK_MAX, limits::ARTICLE_FEEDBACK_SHOWN), (100_000, 20));
    // BOT §17 « Listes sans demande » (P5-T16) : 24 et 36 mois, jamais moins.
    assert_eq!((limits::BOT_LISTS_MAX, limits::BOT_LISTS_TOTAL_MAX, limits::BOT_LIST_NAME_MAX_CHARS), (20, 200, 60));
    assert_eq!((limits::BOT_LIST_PAGE, limits::BOT_LIST_EXPORT_MAX), (50, 10_000));
    assert_eq!((limits::BOT_LIST_EXPORT_BATCH, limits::BOT_LIST_EXPORT_MAX_BYTES), (500, 8_388_608));
    assert_eq!(limits::BOT_LIST_EXPORTS_AT_ONCE, 1);
    assert_eq!((limits::BOT_REPORT_COMMENT_MAX_CHARS, limits::BOT_REPORTS_OPEN_MAX), (500, 200)); // P5-T5d
    assert_eq!((limits::BOT_REPORTS_OPEN_PER_AUTHOR, limits::BOT_REPORT_FORM_MAX_BYTES), (50, 8 * 1_024));
    assert_eq!(limits::BOT_REPORT_ANSWER_SHOWN, hour * 24 * 30);
    assert_eq!((limits::BOT_EVENTS_MAX, limits::BOT_EVENTS_MAX_BYTES), (20, 4_096)); // P5-T8a, BOT §11
    assert_eq!((limits::BOT_GAPS_MAX, limits::BOT_GAP_REQUESTS_MAX), (20, 3)); // P6-T8
    assert_eq!((limits::BOT_EVENTS_PER_IP, limits::BOT_EVENTS_PER_NETWORK), (60, 600));
    assert_eq!((limits::BOT_COUNT_DAY_MAX, limits::BOT_COUNTED_VERSIONS_MAX), (5_000, 64));
    assert_eq!(limits::BOT_COUNTS_AT_ONCE, 1);
    assert_eq!((limits::BOT_WATCH_MAX, limits::BOT_WATCH_PERCENT_MIN), (5, 20)); // P5-T8b
    assert_eq!(limits::BOT_FIGURES_NEXT_MAX, 3); // P5-T8b2
    assert_eq!(limits::BOT_FIGURES_WAIT, std::time::Duration::from_secs(2)); // P5-T8b5
    assert_eq!(limits::BOT_FIGURES_VERSIONS_MAX, 1_000);
    assert_eq!(limits::BOT_COUNT_KEEP, hour * 24 * 757, "25 mois au plus");
    assert_eq!((limits::BOT_LIST_ENTRIES_MAX, limits::BOT_LIST_NEARLY_FULL), (50_000, 45_000));
}

/// P2-T26a : formulaire de modification d'une étiquette.
#[test]
fn ac_p2_t26_tag_form_limit() {
    assert_eq!(limits::TAG_FORM_MAX_BYTES, 8_192);
}

/// P2-T26b : propositions d'étiquettes en attente.
#[test]
fn ac_p2_t26_proposal_limits() {
    assert_eq!((limits::TAG_PROPOSALS_PER_AGENT, limits::TAG_PROPOSALS_MAX), (5, 100));
}

/// P1-T13e : règles de répartition des nouvelles demandes.
#[test]
fn ac_p1_t13e_routing_limits() {
    assert_eq!((limits::ROUTING_RULES_MAX, limits::ROUTING_SHARES_MAX, limits::TEAMS_MAX), (50, 10, 50));
}

/// P2-T25a : formulaires de la page « Répartition ».
#[test]
fn ac_p2_t25_team_form_limits() {
    assert_eq!((limits::ROUTING_NAME_MAX_CHARS, limits::ROUTING_FORM_MAX_FIELDS), (60, 202));
    assert_eq!(limits::ROUTING_FORM_MAX_BYTES, 16_384);
}

/// P5-T15a : un chemin du bot, en écrans et en blocs (ADR 0027 §10).
#[test]
fn ac_p5_t15_path_limits() {
    assert_eq!(
        (limits::BOT_PATH_SCREENS_MAX, limits::BOT_PATH_BLOCKS_MAX, limits::BOT_PATH_SCREENS_ADVICE),
        (12, 40, 6)
    );
    assert_eq!(limits::BOT_PATH_TAPS_MAX, 13);
}

/// P2-T34 : l'association de la politique de confidentialité.
#[test]
fn ac_p2_t34_organisation_limits() {
    assert_eq!(limits::ORGANISATION_FORM_MAX_BYTES, 16_384);
    assert_eq!(limits::TOOL_NAME_FORM_MAX_BYTES, 1_024);
    assert_eq!(limits::PUBLIC_FORM_MAX_BYTES, 524_288);
    assert_eq!((limits::ORGANISATION_LINE_MAX_CHARS, limits::BACKUP_DAYS_MAX), (120, 3_650));
}

/// P6-T9c (ADR 0026) : fiche à choix fermés.
#[test]
fn ac_p6_t9_form_limits_match_doc() {
    assert_eq!((limits::AI_FORM_CHOICES_MAX, limits::AI_FORM_CODE_MAX_BYTES), (100, 40));
}

/// G6, AC-BOT-7 : blocage des gestes du bot à clé d'accès.
#[test]
fn ac_p5_t3_file_ids_leave_room() {
    assert_eq!(limits::BOT_FILE_ID_MAX, 1_000_000);
}

#[test]
fn ac_p5_t3_key_lockout_offers_24_hours() {
    let lockout = (limits::BOT_KEY_LOCKOUT_MIN_HOURS, limits::BOT_KEY_LOCKOUT_HOURS, limits::BOT_KEY_LOCKOUT_MAX_HOURS);
    assert_eq!(lockout, (1, 24, 168));
    assert_eq!(limits::BOT_APPROVAL_VALIDITY, Duration::from_hours(7 * 24));
    assert_eq!(limits::BOT_STOP_WITHOUT_KEY_EVERY, Duration::from_hours(24));
}

/// P4-T4c : réponse groupée d'un bulletin.
#[test]
fn ac_p4_t4_group_reply_limits() {
    assert_eq!((limits::BULLETIN_REPLY_BATCH_MAX, limits::BULLETIN_REPLY_FORM_MAX_FIELDS), (50, 104));
    assert_eq!(limits::BULLETIN_REPLY_FORM_MAX_BYTES, 524_288);
    assert_eq!(limits::BULLETIN_FORM_MAX_FIELDS, 164, "chaque produit du catalogue a sa case");
}

#[test]
fn ac_p5_t5_preview_images_limit() {
    assert_eq!((limits::BOT_PREVIEWS_MAX, limits::BOT_PREVIEW_IMAGES_MAX_BYTES), (4, 8_388_608));
}

/// Un geste de l'éditeur porte au plus deux textes : celui d'avant et le nouveau.
#[test]
fn ac_p5_t7_edit_limit_matches_docs() {
    assert_eq!(limits::BOT_EDIT_MAX_BYTES, 65_536); // 64 Kio, BOT §17
}

#[test]
fn ac_p5_t6_publish_limit() {
    assert_eq!(limits::BOT_PUBLISH_MAX_BYTES, 4_096); // 4 Kio, P5-T6c
}

/// La longueur d'une note est aussi celle de la base (migration 0196).
#[test]
fn ac_p5_t7_note_limit_matches_migration() {
    let sql = include_str!("../../store/migrations/0196_bot_notes.sql");
    assert_eq!(sql.matches(&format!("BETWEEN 1 AND {})", limits::BOT_NOTE_MAX_CHARS)).count(), 1);
}

/// La borne d'un bloc déplacé est aussi celle de la base (migration 0149).
#[test]
fn ac_p5_t7_layout_limit_matches_migration() {
    let sql = include_str!("../../store/migrations/0149_bot_layout.sql");
    let bounds = format!("BETWEEN -{0} AND {0}", limits::BOT_LAYOUT_OFFSET_MAX);
    assert_eq!(sql.matches(&bounds).count(), 2);
}

/// Un nom, des cases et dix pages, encodés, tiennent.
#[test]
fn ac_p5_t12_flow_form_limit() {
    assert_eq!(limits::BOT_FLOW_FORM_MAX_BYTES, 16_384); // 16 Kio, P5-T12a
}

/// Sujets retirés : autant que les mises en ligne, comptés à part (BOT §6).
#[test]
fn ac_p5_t6_withdrawals_have_their_own_limit() {
    assert_eq!((limits::BOT_PUBLISH_PER_DAY_MAX, limits::BOT_WITHDRAW_PER_DAY_MAX), (20, 20));
}

/// P2-T13c : une image d'article (16 Mio) écrite en hexadécimal tient dans une ligne de l'import.
#[test]
fn ac_p2_t13_import_line_holds_the_largest_row() {
    assert_eq!(domain::limits::FULL_IMPORT_LINE_MAX_BYTES, 268_435_456);
    assert_eq!(domain::limits::FULL_IMPORT_MANIFEST_MAX_BYTES, 1_048_576);
}

/// P2-T13d : bornes d'une copie complète, et la place qui reste à PostgreSQL.
#[test]
fn ac_p2_t13_full_copy_limits() {
    const GIB: u64 = 1_073_741_824;
    assert_eq!(limits::FULL_EXPORT_MAX_BYTES, 200 * GIB);
    assert_eq!(limits::FULL_EXPORT_FREE_MIN_BYTES, 2 * GIB);
    assert_eq!(limits::FULL_EXPORT_FREE_CHECK_BYTES, GIB / 16);
    assert_eq!(limits::FULL_EXPORT_UNREADABLE_MAX, 100);
    assert_eq!(limits::FULL_EXPORT_KEEP.as_secs(), 604_800);
    assert_eq!(limits::FULL_EXPORT_SWEEP_INTERVAL.as_secs(), 60);
    assert_eq!(limits::FULL_EXPORT_ORPHAN_AFTER.as_secs(), 120);
}

/// P2-T12f2 : un avis retenu par des heures calmes, même la nuit où l'heure change, part avant d'être abandonné.
#[test]
fn ac_p2_t12_quiet_hours_end_before_a_notice_expires() {
    assert_eq!((limits::QUIET_HOURS_MAX.as_secs(), limits::TIME_ZONE_MAX_BYTES), (57_600, 64));
    assert!(limits::QUIET_HOURS_MAX + std::time::Duration::from_hours(4) <= limits::NOTICE_MAX_AGE);
}

/// P2-T12d : un avis réuni attend au plus un jour de 25 h puis des heures calmes, et part avant d'être abandonné.
#[test]
fn ac_p2_t12_digest_leaves_before_its_notices_expire() {
    let longest = std::time::Duration::from_hours(25) + limits::QUIET_HOURS_MAX;
    assert!(longest + std::time::Duration::from_hours(4) <= limits::NOTICE_LATE_AFTER);
    assert_eq!(limits::NOTICE_LATE_AFTER.as_secs(), 172_800);
    assert_eq!((limits::NOTICE_REFUSED_RETRY.as_secs(), limits::REFUSED_RECIPIENTS_ALERT), (3_600, 3));
    assert_eq!((limits::DIGEST_LISTED_MAX, limits::DIGEST_NOTICES_MAX, limits::DIGEST_BATCH_MAX), (50, 1_000, 50));
}

/// P6-T5b2 : passages de l'IA en attente et durées de garde ; le texte part avec les brouillons, bien avant la trace.
#[test]
fn ac_p6_t5_run_limits() {
    assert_eq!(limits::AI_RUNS_OPEN_MAX, 20);
    assert_eq!((limits::AI_DRAFT_CALLS_MIN, limits::AI_SERVICE_CALLS_MIN), (4, 5));
    assert_eq!((limits::AI_BORROWED_WORDS, limits::AI_BORROWED_DRAFTS_MAX), (8, 10));
    assert_eq!(limits::AI_RUN_OPEN_MAX_AGE.as_secs(), 86_400);
    assert_eq!(limits::AI_TAG_MAX_AGE.as_secs(), 86_400);
    assert_eq!((limits::AI_TAG_CALLS_SHARE, limits::AI_TAG_TIMEOUT.as_secs()), (2, 60));
    assert!(limits::DRAFT_KEEP > limits::AI_TAG_MAX_AGE, "une lecture oubliée ne se refait pas");
    assert_eq!(limits::AI_DRAFT_POLL_INTERVAL.as_secs(), 5);
    assert_eq!(limits::AI_DRAFT_PASS_MAX.as_secs(), 3_900);
    assert_eq!(limits::AI_RUN_KEEP.as_secs(), 31_536_000);
}

/// P6-T7 : un essai reste plus d'un jour, car sa dépense compte dans le budget du jour.
#[test]
fn ac_p6_t7_sandbox_limits() {
    assert_eq!((limits::AI_SANDBOX_QUESTION_MAX_CHARS, limits::AI_SANDBOX_FORM_MAX_BYTES), (2_000, 32_768));
    assert_eq!((limits::AI_SANDBOX_KEEP.as_secs(), limits::AI_SANDBOX_REFRESH_SECS), (172_800, 5));
    assert_eq!(limits::AI_SANDBOX_RAW_MAX_CHARS, 8_000);
}

/// P6-T10 : la liste entière tient dans le formulaire, même encodée au pire (12 octets par caractère, virgule et espace compris).
#[test]
fn ac_p6_t10_topics_limits() {
    let (topics, words) = (limits::AI_TOPICS_MAX, limits::AI_TOPIC_WORDS_MAX);
    assert_eq!((topics, words, limits::AI_TOPIC_WORD_MIN_LETTERS), (20, 20, 3));
    assert_eq!((limits::AI_TOPIC_NAME_MAX_CHARS, limits::AI_TOPIC_WORD_MAX_CHARS), (60, 40));
    assert_eq!(limits::AI_GUARD_WORD_MAX_BYTES, 100);
    let most = limits::AI_TOPIC_NAME_MAX_CHARS + 4 + words * (limits::AI_TOPIC_WORD_MAX_CHARS + 2);
    assert!(most * topics * 12 < limits::AI_TOPICS_FORM_MAX_BYTES);
}

/// P1-T23c : le HTML des emails mis en page, 2 Mio par page.
#[test]
fn ac_p1_t23_letters_budget_is_two_mebibytes() {
    assert_eq!(limits::CONVERSATION_LETTERS_MAX_KIB, 2_048);
}

/// P2-T52b : numéros de version, et vérification quotidienne des mises à jour (un jour manqué, plus deux heures).
#[test]
fn ac_p2_t52_update_limits() {
    assert_eq!(limits::RELEASE_PART_MAX_DIGITS, 6);
    assert_eq!(limits::UPDATE_CHECK_LATE_AFTER.as_secs(), 180_000);
}

/// P2-T53e : fichier de la vérification dans un cluster.
#[test]
fn ac_p2_t53_update_list_limits() {
    assert_eq!(limits::UPDATE_LIST_INTERVAL.as_secs(), 600);
    assert_eq!(limits::UPDATE_LIST_MAX_BYTES, 1_048_640);
}

/// P4-T3a : reprise des articles d'un ancien outil.
#[test]
fn ac_p4_t3_import_limits() {
    assert_eq!((limits::IMPORT_KEY_MAX_BYTES, limits::HELP_IMPORT_MAX_BYTES), (100, 67_108_864));
    assert_eq!(limits::RESPONSE_IMPORT_MAX_BYTES, 16_777_216);
    assert_eq!((limits::OLD_PATH_MAX_BYTES, limits::ARTICLE_OLD_PATHS_MAX), (500, 10));
}

#[test]
fn ac_p2_t37_links_form_limit() {
    assert_eq!((limits::RESPONSE_ALLOWED_LINKS_MAX, limits::LINKS_FORM_MAX_BYTES), (50, 65_536));
}

/// P1-T7c2 : bornes du contrôle antivirus.
#[test]
fn ac_p1_t7_antivirus_limits() {
    assert_eq!((limits::ANTIVIRUS_BATCH_MAX, limits::ANTIVIRUS_MAX_ATTEMPTS), (20, 3));
    assert_eq!(limits::ANTIVIRUS_CHUNK_BYTES, 65_536);
    assert_eq!(limits::ANTIVIRUS_REPLY_MAX_BYTES, 4096);
    assert_eq!(limits::ANTIVIRUS_SIGNATURES_MAX_AGE.as_secs(), 604_800); // 7 jours
}

/// P1-T16d : bornes d'une fiche contact corrigée à la main.
#[test]
fn ac_p1_t16_card_limits() {
    assert_eq!((limits::CONTACT_NOTES_MAX_CHARS, limits::CONTACT_FORMER_NAMES_MAX), (2_000, 10));
    assert_eq!(limits::CONTACT_CARD_FORM_MAX_BYTES, 131_072);
}

/// P1-T16b : bornes d'une fusion de deux fiches contact, faite en une transaction.
#[test]
fn ac_p1_t16_merge_limits() {
    assert_eq!((limits::CONTACT_MERGE_MAX_CONVERSATIONS, limits::CONTACT_MERGE_MAX_ADDRESSES), (1_000, 20));
    assert_eq!(limits::CONTACT_MERGE_FIELD_MAX_CHARS, 254);
}

/// P1-T7b3 : la page d'un PDF a moins de temps qu'une image.
#[test]
fn ac_p1_t7_pdf_page_time_limit() {
    assert_eq!((limits::RENDER_PDF_TIMEOUT.as_secs(), limits::RENDER_TIMEOUT.as_secs()), (10, 30));
}

#[test]
fn ac_p2_t38_mailbox_setup_limits() {
    assert_eq!((limits::MAX_MAILBOXES, limits::MAILBOX_LIST_MAX), (50, 200));
    assert_eq!(limits::MAILBOX_RELOAD_INTERVAL.as_secs(), 30);
    assert_eq!((limits::MAILBOX_TESTS_PER_WINDOW, limits::MAILBOX_TEST_WINDOW.as_secs()), (5, 900));
    assert_eq!((limits::MAILBOX_FORM_FIELDS_MAX, limits::MAILBOX_FORM_MAX_BYTES), (20, 8_192));
}

/// Relais vers les services d'IA (P6-T11c, ADR 0031) : un passage dure plus longtemps que l'appel le plus long.
#[test]
fn ac_p6_t11_service_and_relay_limits() {
    assert_eq!((limits::AI_ADDRESS_MAX_BYTES, limits::AI_KEY_MAX_BYTES), (300, 512));
    assert_eq!((limits::AI_TESTS_MAX, limits::AI_TESTS_WINDOW.as_secs()), (10, 900));
    assert_eq!((limits::AI_TEST_OUTPUT_TOKENS, limits::AI_TEST_TIMEOUT.as_secs()), (1_000, 40));
    assert_eq!(limits::AI_SERVICE_FORM_MAX_BYTES, 2_048);
    assert_eq!((limits::AI_RELAY_HEAD_MAX_BYTES, limits::AI_RELAY_HELLO_MAX_BYTES), (1_024, 16_384));
    assert_eq!((limits::AI_RELAY_TUNNELS_MAX, limits::AI_RELAY_EXTRA_HOSTS_MAX), (16, 20));
    assert_eq!((limits::AI_RELAY_OPEN_TIMEOUT.as_secs(), limits::AI_RELAY_ACCEPT_PAUSE.as_millis()), (20, 100));
    assert_eq!(limits::AI_RELAY_ANSWER_TIMEOUT.as_secs(), limits::AI_RELAY_OPEN_TIMEOUT.as_secs() + 5);
    assert_eq!(limits::AI_RELAY_TUNNEL_MAX.as_secs(), limits::AI_CALL_TIMEOUT_MAX.as_secs() + 60);
}

#[test]
fn ac_p5_t3_exports_at_once_limit() {
    assert_eq!(limits::BOT_EXPORTS_AT_ONCE, 2);
}

/// Traduction par l'IA (P6-T3) : au-delà, le modèle a ajouté du texte.
#[test]
fn ac_p6_t3_translation_limits() {
    assert_eq!((limits::AI_TRANSLATION_GROWTH, limits::AI_TRANSLATION_SPARE_CHARS), (3, 100));
    assert_eq!((limits::AI_RECAP_MIN_MESSAGES, limits::AI_RECAP_MESSAGES_MAX), (4, 40));
    assert_eq!((limits::AI_RECAP_MESSAGE_MAX_CHARS, limits::AI_RECAP_MAX_BYTES), (2_000, 12_000));
    assert_eq!((limits::AI_RECAP_OUTPUT_TOKENS, limits::AI_RECAP_MAX_CHARS), (600, 2_000));
    assert_eq!(limits::AI_TRANSLATION_SHRINK, 6);
}

#[test]
fn ac_p1_t22_phone_limits() {
    assert_eq!((limits::PHONE_MIN_DIGITS, limits::PHONE_MAX_DIGITS), (8, 18));
    assert_eq!((limits::PHONE_MAX_GAP, limits::PHONE_FULL_DIGITS), (2, 10));
}

/// P1-T25d, ADR 0021 : 15 secondes au plus.
#[test]
fn ac_p1_t25_voice_limits_match_docs() {
    assert_eq!((limits::VOICE_SAMPLES_PER_SEC, limits::VOICE_CLIP_SECS, limits::VOICE_HEADER_BYTES), (16_000, 15, 44));
    assert_eq!((limits::VOICE_CLIP_MIN_BYTES, limits::VOICE_CLIP_MAX_BYTES), (9_644, 480_044));
    assert_eq!((limits::VOICE_SILENCE_PEAK, limits::VOICE_HINTS_MAX_CHARS), (300, 400));
    assert_eq!(limits::VOICE_TIMEOUT, std::time::Duration::from_secs(30));
}

#[test]
fn ac_p1_t30_greeting_limits() {
    assert_eq!((limits::GREETING_MAX_PARTS, limits::GREETING_MAX_WORDS), (3, 8));
}

/// P2-T12g : une demande n'est « nouvelle » pour le navigateur que dix minutes, et la réponse est bornée.
#[test]
fn ac_p2_t12_arrivals_limits() {
    assert_eq!((limits::ARRIVALS_WINDOW, limits::ARRIVALS_MAX), (Duration::from_mins(10), 50)); // P2-T12g
}
