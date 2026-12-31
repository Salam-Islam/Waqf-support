-- P5-T12b — Présence dans l'éditeur du bot (BOT §17, SPEC F-BOT-12) : qui modifie quel bloc. Purement informative, comme `presence` : ce
-- qui empêche d'écraser le texte d'une autre personne, c'est la valeur lue, envoyée avec chaque geste. Une ligne par personne, remplacée à
-- chaque battement ; une ligne expirée ne vaut plus rien, et les battements suivants l'effacent.
CREATE TABLE public.bot_presence (
  agent_id   uuid PRIMARY KEY REFERENCES public.agents(id) ON DELETE CASCADE,
  flow       bigint NOT NULL CHECK (flow BETWEEN 1 AND 4294967295),
  block      bigint CHECK (block BETWEEN 1 AND 4294967295),
  kind       public.presence_kind NOT NULL,
  expires_at timestamptz NOT NULL
);
ALTER TABLE public.bot_presence OWNER TO migrator;
GRANT SELECT, INSERT, DELETE, UPDATE (flow, block, kind, expires_at) ON public.bot_presence TO app_rw;
