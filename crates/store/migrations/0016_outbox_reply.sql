-- P1-T9a — Réponse publique mise en file (EMAIL §4, DATA_MODEL `outbox`).
-- Bascule de `last_error` vers `send_error` en une seule migration : aucune ligne de code n'écrit `last_error`
-- (vérifié par recherche dans tout le dépôt le 4 décembre 2026). Nom `send_error` plutôt que `error_code` : le contrôle
-- des colonnes suspectes (P0-T5a) vise `code`. Une réponse SMTP peut citer l'adresse du destinataire :
-- on ne garde qu'un code catégorisé, suivi du code SMTP à trois chiffres s'il existe (`smtp_permanent:550`).
ALTER TABLE public.outbox DROP COLUMN last_error;
ALTER TABLE public.outbox ADD COLUMN send_error text
  CHECK (send_error ~ '^(smtp_permanent|smtp_transient|network|tls|unknown_result|no_recipient)(:[245][0-9]{2})?$');
-- Clé d'idempotence : un préfixe, puis de un à trois segments hexadécimaux (identifiants, empreintes, instants).
-- Jamais une adresse ni un `Message-ID` : ni `@`, ni `<`, ni majuscule.
ALTER TABLE public.outbox ADD CONSTRAINT outbox_idempotency_key_format
  CHECK (idempotency_key ~ '^[a-z][a-z_.]{0,40}(:[0-9a-f-]{1,80}){1,3}$');
