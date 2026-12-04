-- P1-T1a — Boîtes mail : réglages et curseurs de reprise resserrés (EMAIL §1 et §2, DATA_MODEL).
-- La table existe depuis 0002 ; aucune boîte réelle n'y est encore enregistrée.

-- Nom du secret (`domain::mailbox::SecretName`) : toujours « mailbox-… », pour qu'une boîte ne désigne jamais un secret
-- du serveur (csrf_key, db_password…) que la relève enverrait à son serveur IMAP ; après le préfixe, jamais de point en
-- premier (ni « . », ni « .. », ni fichier caché). 64 caractères au plus.
ALTER TABLE public.mailboxes DROP CONSTRAINT mailboxes_secret_ref_check;
ALTER TABLE public.mailboxes ADD CONSTRAINT mailboxes_secret_ref_check
  CHECK (secret_ref ~ '^mailbox-[a-z0-9_-][a-z0-9_.-]{0,55}$');

-- Méthode d'authentification IMAP/SMTP, réglage de la boîte (EMAIL §1) ; XOAUTH2 seulement si une boîte l'exige.
ALTER TABLE public.mailboxes ADD COLUMN imap_auth text NOT NULL DEFAULT 'password'
  CHECK (imap_auth IN ('password', 'xoauth2'));

-- Dossier des indésirables configuré : nom IMAP borné, sans caractère de contrôle.
ALTER TABLE public.mailboxes ADD CONSTRAINT mailboxes_junk_folder_check
  CHECK (char_length(junk_folder) BETWEEN 1 AND 255 AND junk_folder !~ '[[:cntrl:]]');

-- Curseurs IMAP : UIDVALIDITY et UID sont des entiers de 32 bits (UIDVALIDITY jamais nulle, dernier UID 0 si aucun) ;
-- un curseur est complet ou absent. Deux colonnes NULL rendent le CHECK inconnu, donc admis ; une seule le rend faux.
ALTER TABLE public.mailboxes
  ADD CONSTRAINT mailboxes_inbox_cursor_check CHECK (
    (uid_validity IS NULL) = (last_uid IS NULL)
    AND uid_validity BETWEEN 1 AND 4294967295 AND last_uid BETWEEN 0 AND 4294967295),
  ADD CONSTRAINT mailboxes_junk_cursor_check CHECK (
    (junk_uid_validity IS NULL) = (junk_last_uid IS NULL)
    AND junk_uid_validity BETWEEN 1 AND 4294967295 AND junk_last_uid BETWEEN 0 AND 4294967295);

-- app_rw : l'identifiant et l'adresse d'une boîte ne changent jamais (une autre adresse est une autre boîte) ;
-- les curseurs ne s'écrivent qu'à la relève, jamais à la création. Toujours aucun DELETE.
REVOKE INSERT, UPDATE ON public.mailboxes FROM app_rw;
GRANT INSERT (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled, junk_folder,
              sent_copy, plus_addressing, imap_auth) ON public.mailboxes TO app_rw;
GRANT UPDATE (reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled, junk_folder, sent_copy,
              plus_addressing, imap_auth, last_uid, uid_validity, junk_last_uid, junk_uid_validity)
  ON public.mailboxes TO app_rw;
