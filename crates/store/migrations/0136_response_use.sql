-- P2-T6c (F-REPORT-3.2) : l'écran « Chiffres » (rôle app_ro) montre l'usage des réponses types : leur titre (texte écrit
-- par l'équipe, aucune donnée de contact) et leurs insertions. Jamais le texte d'une réponse.
GRANT SELECT (id, title, archived_at) ON public.responses TO app_ro;
CREATE INDEX conversation_events_response_inserted ON public.conversation_events (at) WHERE type = 'ResponseInserted';
