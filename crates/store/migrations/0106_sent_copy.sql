-- P1-T9b3 — Copie de chaque réponse envoyée dans « Envoyés » (F-MAIL-OUT-6, EMAIL §4.4, `mailboxes.sent_copy = 'append'`).
-- Une ligne `sent_copy` de l'outbox, écrite dans la transaction qui inscrit le succès de l'envoi, vise le message envoyé
-- (`message_id`). Elle ne porte ni adresse ni contenu : l'email est recomposé au moment du dépôt et comparé à l'empreinte
-- de ce qui est parti (`outbound_emails.raw_sha256`). Droits : ceux de la table (0002), aucun de plus.
ALTER TYPE public.outbox_kind ADD VALUE 'sent_copy';

-- Pourquoi un dépôt attend ou a été abandonné, en plus des codes de 0061 : identifiants IMAP refusés ou secret illisible
-- (`imap_auth`), dossier « Envoyés » introuvable (`folder_missing`), dépôt refusé par le serveur (`copy_failed`).
ALTER TABLE public.outbox DROP CONSTRAINT outbox_send_error_check;
ALTER TABLE public.outbox ADD CONSTRAINT outbox_send_error_check
  CHECK (send_error ~ '^(smtp_permanent|smtp_transient|network|tls|unknown_result|no_recipient|compose_failed|attachment_missing|attachment_unavailable|imap_auth|folder_missing|copy_failed)(:[245][0-9]{2})?$');
