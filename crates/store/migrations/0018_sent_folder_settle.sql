-- P1-T9c4b — Contrôle de « Envoyés » après un résultat d'envoi inconnu (EMAIL §4.4, `sent_copy = server`).
--  * `mailboxes.sent_folder` : nom IMAP du dossier « Envoyés ». NULL = contrôle impossible (jamais « absent »). Aucun
--    défaut : aucune boîte existante ne change de comportement. Même validation que `junk_folder` (0012).
--  * `outbox.settle_checks` : contrôles déjà faits pour une ligne `unknown_result` (3 au plus, EMAIL §4.4).
-- Droits : `app_rw` peut écrire `sent_folder` (réglage de la boîte) ; `settle_checks` suit les droits de la table (0002).
ALTER TABLE public.mailboxes ADD COLUMN sent_folder text;
ALTER TABLE public.mailboxes ADD CONSTRAINT mailboxes_sent_folder_check
  CHECK (char_length(sent_folder) BETWEEN 1 AND 255 AND sent_folder !~ '[[:cntrl:]]');
GRANT INSERT (sent_folder), UPDATE (sent_folder) ON public.mailboxes TO app_rw;

ALTER TABLE public.outbox ADD COLUMN settle_checks smallint NOT NULL DEFAULT 0
  CHECK (settle_checks BETWEEN 0 AND 3);  -- limits::SETTLE_CHECK_DELAYS_SECS
