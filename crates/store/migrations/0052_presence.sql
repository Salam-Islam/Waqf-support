-- P1-T11c — Présence sur une demande (DATA_MODEL « Présence », SPEC F-COLLAB-4) : « X consulte », « X écrit… ».
-- Purement informative : la sécurité contre deux réponses vient du verrou optimiste (`conversations.version`).
-- Une ligne par agent et par demande, remplacée à chaque battement ; une ligne expirée ne vaut plus rien et est effacée
-- par les battements suivants (au plus `limits::PRESENCE_PURGE_MAX` par battement), sans tâche de fond.
CREATE TYPE public.presence_kind AS ENUM ('viewing', 'composing');

CREATE TABLE public.presence (
  conversation_id uuid NOT NULL REFERENCES public.conversations(id) ON DELETE CASCADE,
  agent_id        uuid NOT NULL REFERENCES public.agents(id) ON DELETE CASCADE,
  kind            public.presence_kind NOT NULL,
  expires_at      timestamptz NOT NULL,
  PRIMARY KEY (conversation_id, agent_id)
);
CREATE INDEX presence_expires_at_idx ON public.presence (expires_at);

ALTER TYPE public.presence_kind OWNER TO migrator;
ALTER TABLE public.presence OWNER TO migrator;

-- app_rw : battement (ajout ou remplacement), lecture, effacement des lignes expirées. app_ro : lecture seule.
GRANT SELECT, INSERT, DELETE ON public.presence TO app_rw;
GRANT UPDATE (kind, expires_at) ON public.presence TO app_rw;
GRANT SELECT ON public.presence TO app_ro;
