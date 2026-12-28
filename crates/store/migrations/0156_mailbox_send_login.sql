-- P2-T38a — Envoi par un autre fournisseur que la réception (F-ADMIN-5, EMAIL §1) : identifiant et secret d'envoi propres à
-- la boîte. Vides (toute boîte existante) : l'envoi prend l'adresse de la boîte et `secret_ref`, comme avant.
--
-- `smtp_user` : l'identifiant donné par le fournisseur d'envoi, pas toujours une adresse (« apikey », un identifiant de
-- projet) ; caractères ASCII visibles, sans espace. `smtp_secret_ref` : nom du secret, même règle que `secret_ref` (0012).
ALTER TABLE public.mailboxes
  ADD COLUMN smtp_user text CHECK (smtp_user ~ '^[!-~]{1,255}$'),
  ADD COLUMN smtp_secret_ref text CHECK (smtp_secret_ref ~ '^mailbox-[a-z0-9_-][a-z0-9_.-]{0,55}$');

-- Les deux ou aucun : un identifiant seul enverrait au fournisseur d'envoi le mot de passe de la réception.
ALTER TABLE public.mailboxes ADD CONSTRAINT mailboxes_smtp_login_check
  CHECK ((smtp_user IS NULL) = (smtp_secret_ref IS NULL));

-- Aucun droit d'écriture pour `app_rw` (0020) : un web compromis ne change ni le serveur d'envoi ni ses identifiants.
