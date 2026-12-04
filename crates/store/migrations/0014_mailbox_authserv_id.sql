-- P1-T3a — Serveur de confiance d'une boîte (ADR 0015, EMAIL §2 étape 4) : seul l'`Authentication-Results` portant cet
-- identifiant (le premier en partant du haut) dit si SPF, DKIM et DMARC passent. NULL : aucun serveur de confiance,
-- l'authentification de chaque email est « inconnue » (non vérifiée). Même forme que `domain::auth::AuthservId`.
ALTER TABLE public.mailboxes ADD COLUMN authserv_id text
  CHECK (char_length(authserv_id) BETWEEN 1 AND 255 AND authserv_id ~ '^[A-Za-z0-9.-]+$');

GRANT INSERT (authserv_id), UPDATE (authserv_id) ON public.mailboxes TO app_rw;
