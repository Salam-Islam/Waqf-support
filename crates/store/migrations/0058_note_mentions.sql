-- P1-T10b — Mentions d'un collègue dans une note interne (SPEC F-COLLAB-2). Une ligne par note et par personne
-- nommée, écrite avec la note ; `seen_at` marque la mention lue (notifications, P1-T10c). Identifiants seulement.
CREATE TABLE public.note_mentions (
  message_id      uuid NOT NULL REFERENCES public.messages(id),
  agent_id        uuid NOT NULL REFERENCES public.agents(id),
  conversation_id uuid NOT NULL REFERENCES public.conversations(id),
  created_at      timestamptz NOT NULL DEFAULT now(),
  seen_at         timestamptz,
  PRIMARY KEY (message_id, agent_id)
);
CREATE INDEX note_mentions_unseen_idx ON public.note_mentions (agent_id, created_at DESC) WHERE seen_at IS NULL;

ALTER TABLE public.note_mentions OWNER TO migrator;

-- app_rw : écrite avec la note, lue ; seule la lecture d'une mention se marque. app_ro : lecture seule.
GRANT SELECT, INSERT ON public.note_mentions TO app_rw;
GRANT UPDATE (seen_at) ON public.note_mentions TO app_rw;
GRANT SELECT ON public.note_mentions TO app_ro;
