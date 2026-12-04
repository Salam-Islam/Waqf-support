-- P1-T9b2b — Code d'échec `compose_failed` : le message n'a pas pu être composé (adresse de la boîte ou domaine de réponse
-- refusés par la construction MIME). Aucun SMTP n'a eu lieu : ce n'est ni un refus (`smtp_*`) ni un problème réseau.
ALTER TABLE public.outbox DROP CONSTRAINT outbox_send_error_check;
ALTER TABLE public.outbox ADD CONSTRAINT outbox_send_error_check
  CHECK (send_error ~ '^(smtp_permanent|smtp_transient|network|tls|unknown_result|no_recipient|compose_failed)(:[245][0-9]{2})?$');
