-- P1-T15c — Confirmation avant envoi : la page d'une demande et l'envoi d'une réponse demandent, pour chaque autre
-- demande de la même personne, si une réponse y attend son envoi. Index partiel : très peu de messages sont en file.

CREATE INDEX messages_queued_reply_idx ON public.messages (conversation_id) WHERE delivery = 'queued';
