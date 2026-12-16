-- P1-T12f — Brouillons d'une réponse (SPEC F-COLLAB-5) : un par agent et par demande, remplacé à chaque enregistrement,
-- oublié après `domain::limits::DRAFT_KEEP` (30 jours). Quand la réponse part en file, le texte est effacé et la ligne
-- garde la version de la demande après l'envoi (`body` NULL) : un enregistrement parti avant l'envoi et arrivé après
-- (version vue plus ancienne) ne fait pas revenir le texte envoyé.
CREATE TABLE public.drafts (
  conversation_id uuid NOT NULL REFERENCES public.conversations(id) ON DELETE CASCADE,
  agent_id        uuid NOT NULL REFERENCES public.agents(id) ON DELETE CASCADE,
  body            text CHECK (char_length(body) BETWEEN 1 AND 20000),  -- limits::REPLY_MAX_CHARS ; NULL : envoyé
  base_version    bigint NOT NULL CHECK (base_version >= 0),  -- version vue par l'agent ; après l'envoi, version écrite
  updated_at      timestamptz NOT NULL,
  PRIMARY KEY (conversation_id, agent_id)
);
CREATE INDEX drafts_updated_at ON public.drafts (updated_at);

ALTER TABLE public.drafts OWNER TO migrator;

-- app_rw : un brouillon s'écrit, se remplace, se lit et s'efface. app_ro : aucun droit (texte en cours d'écriture).
GRANT SELECT, INSERT, DELETE ON public.drafts TO app_rw;
GRANT UPDATE (body, base_version, updated_at) ON public.drafts TO app_rw;
