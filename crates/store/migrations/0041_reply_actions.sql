-- P1-T12e2 — Actions d'une macro insérée, en attente avec la réponse en file (décision du 16 déc. : « comme Intercom »).
-- Écrites dans la transaction qui met la réponse en file ; exécutées par le travailleur d'envoi à la fin du délai
-- d'annulation (`applied_at`), jamais pour une réponse annulée. Formes lues par `domain::response_actions::MacroActions`.
CREATE TABLE public.reply_actions (
  message_id  uuid PRIMARY KEY REFERENCES public.messages(id) ON DELETE CASCADE,
  agent_id    uuid NOT NULL REFERENCES public.agents(id),
  tags        uuid[] NOT NULL DEFAULT '{}'
    CHECK (cardinality(tags) <= 5 AND array_position(tags, NULL) IS NULL),  -- RESPONSE_ACTION_TAGS_MAX
  assign      text CHECK (assign = 'me' OR assign ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'),
  status      text CHECK (status = 'resolve' OR status ~ '^snooze:[0-9]{1,7}$'),
  applied_at  timestamptz,
  CHECK (cardinality(tags) > 0 OR assign IS NOT NULL OR status IS NOT NULL)
);

ALTER TABLE public.reply_actions OWNER TO migrator;
GRANT SELECT, INSERT ON public.reply_actions TO app_rw;
GRANT UPDATE (applied_at) ON public.reply_actions TO app_rw;
